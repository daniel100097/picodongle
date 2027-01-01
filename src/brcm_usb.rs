//! Presents a Broadcom Wi-Fi chip as a USB Wi-Fi stick that Linux' `brcmfmac` driver knows.
//!
//! The driver and the chip speak the same protocol, so this only moves frames:
//! - bulk endpoints: one BDC frame per transfer (network packets, and events from the chip);
//! - control requests: commands. The host writes a CDC frame, then reads until it gets the response
//!   with the same id. "Not ready yet" is therefore answered with some other id.
//!
//! Nothing here depends on the Pico, so `sim/` can run it against a real Linux driver.

use core::cell::RefCell;

use cyw43::{Control, NetDriver};
use embassy_futures::join::join4;
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, with_timeout};
use embassy_usb::control::{InResponse, OutResponse, Recipient, Request, RequestType};
use embassy_usb::driver::{Driver, Endpoint, EndpointError, EndpointIn, EndpointOut};
use embassy_usb::{Builder, Config, Handler};
use heapless::Vec;

use crate::bridge;
use crate::update::UpdateMode;

const PACKET: usize = 64;
const PACKET_SIZE: u16 = 64;
/// Largest BDC frame, as in brcmfmac (`BRCMF_USB_MAX_PKT_SIZE`).
const MAX_FRAME: usize = 1600;
/// Largest command frame brcmfmac sends (`BRCMF_TX_IOCTL_MAX_MSG_SIZE`); responses are kept to it too.
const MAX_COMMAND: usize = 1518;

/// Header of a command frame: cmd u32, len u32, flags u16, id u16, status u32.
const CDC_HEADER: usize = 16;
const CDC_FLAG_ERROR: u8 = 1;
/// What is left for data: `MAX_COMMAND - CDC_HEADER`.
const MAX_COMMAND_DATA: u32 = 1502;

/// brcmfmac's "what are you" request, and the chip id meaning "firmware is already running".
const DL_GETVER: u8 = 5;
const DL_RESETCFG: u8 = 8;
const POSTBOOT_ID: u32 = 0xa123;

struct Mailbox {
    frame: Vec<u8, MAX_COMMAND>,
    /// `frame` holds the response rather than the request.
    done: bool,
}

struct Commands<'d> {
    mailbox: &'d RefCell<Mailbox>,
    new: &'d Signal<NoopRawMutex, ()>,
}

impl Commands<'_> {
    /// Fill `buf` with the answer to a control request and return its length.
    fn answer(&self, req: Request, buf: &mut [u8]) -> Option<usize> {
        match (req.request_type, req.request) {
            (RequestType::Class, 1) => {
                let m = self.mailbox.borrow();
                if m.done {
                    buf.get_mut(..m.frame.len())?.copy_from_slice(&m.frame);
                    return Some(m.frame.len());
                }
                let header = buf.first_chunk_mut::<CDC_HEADER>()?;
                *header = *m.frame.first_chunk()?;
                header[10] ^= 0xff; // some other id: ask again
                Some(header.len())
            }
            (RequestType::Vendor, DL_GETVER | DL_RESETCFG) => {
                // chip id, then revision, RAM size etc. that are not used once running
                let info = buf.first_chunk_mut::<24>()?;
                *info = [0; 24];
                *info.first_chunk_mut()? = POSTBOOT_ID.to_le_bytes();
                Some(info.len())
            }
            _ => None,
        }
    }
}

impl Handler for Commands<'_> {
    fn control_out(&mut self, req: Request, data: &[u8]) -> Option<OutResponse> {
        if (req.request_type, req.recipient, req.index, req.request) != (RequestType::Class, Recipient::Interface, 0, 0)
        {
            return None;
        }
        let Ok(frame) = Vec::from_slice(data) else { return Some(OutResponse::Rejected) };
        if frame.len() < CDC_HEADER {
            return Some(OutResponse::Rejected);
        }
        *self.mailbox.borrow_mut() = Mailbox { frame, done: false };
        self.new.signal(());
        Some(OutResponse::Accepted)
    }

    fn control_in<'a>(&'a mut self, req: Request, buf: &'a mut [u8]) -> Option<InResponse<'a>> {
        if (req.recipient, req.index) != (Recipient::Interface, 0) {
            return None;
        }
        let len = self.answer(req, buf)?;
        buf.get(..len).map(InResponse::Accepted)
    }
}

pub(crate) struct State<'d> {
    config_desc: [u8; 64],
    bos_desc: [u8; 16],
    control_buf: [u8; MAX_COMMAND],
    mailbox: RefCell<Mailbox>,
    new: Signal<NoopRawMutex, ()>,
    handler: Option<Commands<'d>>,
    update: UpdateMode,
}

impl State<'_> {
    pub(crate) fn new(enter_update_mode: fn()) -> Self {
        Self {
            config_desc: [0; 64],
            bos_desc: [0; 16],
            control_buf: [0; MAX_COMMAND],
            mailbox: RefCell::new(Mailbox { frame: Vec::new(), done: false }),
            new: Signal::new(),
            handler: None,
            update: UpdateMode::new(enter_update_mode),
        }
    }
}

/// Hand the initialized chip over to the PC.
pub(crate) async fn run<'d, D: Driver<'d>>(
    driver: D,
    state: &'d mut State<'d>,
    wifi: NetDriver<'_>,
    mut control: Control<'_>,
) -> ! {
    // Broadcom's id for a stick whose firmware is already running. Fine for your own use, but it is
    // not ours to ship on devices.
    let mut config = Config::new(0x0a5c, 0x0bdc);
    config.manufacturer = Some("picodongle");
    config.product = Some("Pico Wi-Fi card");
    config.max_power = 250;
    config.composite_with_iads = false;
    (config.device_class, config.device_sub_class, config.device_protocol) = (0xff, 0, 0);

    let mut builder =
        Builder::new(driver, config, &mut state.config_desc, &mut state.bos_desc, &mut [], &mut state.control_buf);
    let (mailbox, new) = (&state.mailbox, &state.new);
    builder.handler(state.handler.insert(Commands { mailbox, new }));
    let mut function = builder.function(0xff, 2, 0xff);
    let mut interface = function.interface();
    let mut alt = interface.alt_setting(0xff, 2, 0xff, None);
    let mut from_usb = alt.endpoint_bulk_out(None, PACKET_SIZE);
    let mut to_usb = alt.endpoint_bulk_in(None, PACKET_SIZE);
    drop(function);
    state.update.add_to(&mut builder); // after the Wi-Fi interface, which the driver expects to be the first
    let mut usb = builder.build();

    control.set_passthrough();
    let wifi = RefCell::new(wifi);

    let commands = async {
        loop {
            new.wait().await;
            let mut frame = mailbox.borrow().frame.clone();
            let Some(request) = frame.first_chunk::<CDC_HEADER>().copied() else { continue };
            let response = with_timeout(Duration::from_secs(2), command(&mut control, &mut frame));
            if response.await.is_err() {
                // Without any response the driver would keep asking forever.
                let mut header = request;
                header[8] |= CDC_FLAG_ERROR;
                [header[12], header[13], header[14], header[15]] = (-1_i32).to_le_bytes();
                frame = Vec::from_array(header);
            }
            if !new.signaled() {
                *mailbox.borrow_mut() = Mailbox { frame, done: true };
            }
        }
    };

    let wifi_to_usb = async {
        let mut frame = Vec::<u8, MAX_FRAME>::new();
        loop {
            bridge::receive(&wifi, &mut frame).await;
            let _ = write_frame(&mut to_usb, &frame).await; // no host: drop the frame
        }
    };

    let usb_to_wifi = async {
        let mut frame = Vec::new();
        loop {
            from_usb.wait_enabled().await;
            while let Ok(valid) = read_frame(&mut from_usb, &mut frame).await {
                if valid {
                    bridge::transmit(&wifi, &frame).await;
                }
            }
        }
    };

    join4(usb.run(), commands, wifi_to_usb, usb_to_wifi).await.0
}

/// Run one command on the chip, replacing the request in `frame` with the response.
async fn command(control: &mut Control<'_>, frame: &mut Vec<u8, MAX_COMMAND>) {
    if let Some(header) = frame.first_chunk_mut::<CDC_HEADER>() {
        // The driver may ask for more than one chip packet can hold (its buffers go up to 8 KiB).
        let wanted = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
        [header[4], header[5], header[6], header[7]] = wanted.min(MAX_COMMAND_DATA).to_le_bytes();
    }
    let len = frame.len();
    if frame.resize(MAX_COMMAND, 0).is_ok() {
        let len = control.raw_ioctl(frame, len).await;
        frame.truncate(len);
    }
}

/// Send one frame as one transfer, which ends with the first packet that isn't full.
async fn write_frame(ep: &mut impl EndpointIn, frame: &[u8]) -> Result<(), EndpointError> {
    if frame.is_empty() {
        return Ok(()); // brcmfmac takes an empty transfer for a fault and stops reading
    }
    for packet in frame.chunks(PACKET) {
        ep.write(packet).await?;
    }
    if frame.len().is_multiple_of(PACKET) {
        ep.write(&[]).await?;
    }
    Ok(())
}

/// Read one transfer. False if it was empty or too long for a frame.
async fn read_frame(ep: &mut impl EndpointOut, frame: &mut Vec<u8, MAX_FRAME>) -> Result<bool, EndpointError> {
    frame.clear();
    let mut fits = true;
    loop {
        let mut packet = [0; PACKET];
        let len = ep.read(&mut packet).await?;
        fits &= frame.extend_from_slice(packet.get(..len).unwrap_or_default()).is_ok();
        if len < PACKET {
            return Ok(fits && !frame.is_empty());
        }
    }
}
