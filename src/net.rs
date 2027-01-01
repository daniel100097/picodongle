//! USB Wi-Fi stick: forwards raw Ethernet frames between USB (CDC-NCM) and Wi-Fi.
//!
//! The host gets the Wi-Fi chip's own MAC address, so to the router the host *is* the
//! Wi-Fi client. DHCP, DNS etc. pass straight through; there is no IP stack in here.

#![no_std]
#![no_main]

mod board;
mod bridge;
mod update;

use core::{cell::RefCell, future::poll_fn, task::Poll};

use cyw43::{JoinOptions, NetDriver};
use embassy_executor::Spawner;
use embassy_futures::join::{join, join4};
use embassy_net_driver::{Driver as _, LinkState};
use embassy_time::{Duration, Timer, with_timeout};
use embassy_usb::class::cdc_ncm::{CdcNcmClass, State};
use heapless::Vec;

const SSID: &str = env!("WIFI_SSID", "set WIFI_SSID to your network name");
const PASSWORD: &str = env!("WIFI_PASSWORD", "set WIFI_PASSWORD (empty for an open network)");
const _: () = assert!(!SSID.is_empty() && SSID.len() <= 32, "WIFI_SSID must be 1-32 bytes");
const _: () = assert!(
    PASSWORD.is_empty() || (PASSWORD.len() >= 8 && PASSWORD.len() <= 63),
    "WIFI_PASSWORD must be empty or 8-63 bytes"
);

/// Largest Ethernet frame. The network can't send more, and the host is not allowed to.
const MAX_FRAME: usize = 1514;
/// Largest USB transfer. `read_packet` panics if the host sends more than the buffer holds.
const MAX_USB_TRANSFER: usize = 2048;

async fn wait_link(wifi: &RefCell<NetDriver<'_>>, want: LinkState) {
    poll_fn(|cx| if wifi.borrow_mut().link_state(cx) == want { Poll::Ready(()) } else { Poll::Pending }).await;
}

// Everything runs in this one task: the futures share `wifi` and its single link-state waker.
#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let _ = spawner; // everything runs in this one task
    let mut wifi_state = cyw43::State::new();
    let (usb_driver, wifi, mut control, wifi_runner) = board::start(&mut wifi_state).await;
    let wifi = RefCell::new(wifi);

    let stick = async {
        control.init(board::CLM).await;
        // Even `Performance` naps after 20 ms without traffic, which slows down transfers a lot.
        control.set_power_management(cyw43::PowerManagementMode::None).await;
        let mac = control.address().await;

        let mut config = embassy_usb::Config::new(0x1209, 0x0001); // pid.codes ID for private testing
        config.manufacturer = Some("picodongle");
        config.product = Some("Pico Wi-Fi stick");
        config.max_power = 250;

        let (mut config_desc, mut bos_desc, mut control_buf) = ([0; 256], [0; 64], [0; 64]);
        let mut ncm_state = State::new();
        let mut update_mode = update::UpdateMode::new(board::enter_update_mode);
        let mut builder =
            embassy_usb::Builder::new(usb_driver, config, &mut config_desc, &mut bos_desc, &mut [], &mut control_buf);
        let (mut to_usb, mut from_usb) = CdcNcmClass::new(&mut builder, &mut ncm_state, mac, 64).split();
        update_mode.add_to(&mut builder);
        let mut usb = builder.build();

        // LED: solid = connected, blinking = can't join.
        let keep_joined = async {
            loop {
                control.gpio_set(0, true).await;
                let options =
                    if PASSWORD.is_empty() { JoinOptions::new_open() } else { JoinOptions::new(PASSWORD.as_bytes()) };
                let joined = with_timeout(Duration::from_secs(20), control.join(SSID, options)).await;
                if let Ok(Ok(())) = joined {
                    wait_link(&wifi, LinkState::Down).await;
                }
                control.gpio_set(0, false).await;
                Timer::after_secs(1).await;
            }
        };

        let wifi_to_usb = async {
            let mut frame = Vec::<u8, MAX_FRAME>::new();
            loop {
                bridge::receive(&wifi, &mut frame).await;
                // ponytail: IPv4 only. The Wi-Fi chip filters the multicast IPv6 needs, and half-working
                // IPv6 is worse than none. For IPv6, feed the host's groups to add_multicast_address().
                if frame.is_empty() || frame.get(12..14) == Some(&[0x86, 0xdd]) {
                    continue;
                }
                let _ = to_usb.write_packet(&frame).await; // host not listening: drop the frame
            }
        };

        let usb_to_wifi = async {
            let mut buf = [0; MAX_USB_TRANSFER];
            // Report "cable plugged in" only once Wi-Fi is up, so the host's first DHCP request gets through.
            wait_link(&wifi, LinkState::Up).await;
            loop {
                if from_usb.wait_connection().await.is_err() {
                    continue;
                }
                while let Ok(len) = from_usb.read_packet(&mut buf).await {
                    if let Some(frame) = buf.get(..len).filter(|f| f.len() <= MAX_FRAME) {
                        bridge::transmit(&wifi, frame).await;
                    }
                }
            }
        };

        join4(usb.run(), keep_joined, wifi_to_usb, usb_to_wifi).await
    };

    join(wifi_runner.run(), stick).await;
}
