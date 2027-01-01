//! Plugs the picodongle-wifi firmware into this machine's kernel, with a pretend Wi-Fi chip on its SPI bus.
//! Needs root and the vhci-hcd module, so it is best run in a VM. The chip's answers are modelled on
//! what brcmfmac asks for; only a real Pico can show whether the real chip agrees.

#[path = "../../src/brcm_usb.rs"]
mod brcm_usb;
#[path = "../../src/bridge.rs"]
mod bridge;
mod chip;
#[path = "../../src/update.rs"]
mod update;
mod usbip;

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
};

use tokio::sync::Notify;

const MAC: [u8; 6] = [0x28, 0xcd, 0xc1, 0x00, 0x00, 0x01];
const AP: [u8; 6] = [0x28, 0xcd, 0xc1, 0xaa, 0x00, 0x00];
/// Enough networks, with enough different sizes, to overrun every queue and hit every packet length.
const NETWORKS: usize = 70;

const UNSUPPORTED: i32 = -23;
const NOT_DOWN: i32 = -5;
const SET_SSID: u32 = 0;
const JOIN: u32 = 1;
const AUTH: u32 = 3;
const ASSOC: u32 = 7;
const LINK: u32 = 16;
const PSK_SUP: u32 = 46;
const ESCAN_RESULT: u32 = 69;

#[derive(Default)]
struct Air {
    /// Waiting in the chip for the Pico: SDPCM channel (0 response, 1 event, 2 data) and payload.
    frames: RefCell<VecDeque<(u8, Vec<u8>)>>,
    notify: Notify,
    scan_requested: Notify,
}

impl Air {
    fn push(&self, channel: u8, payload: Vec<u8>) {
        // Like the real chip, drop network packets when the Pico doesn't keep up. Events are never dropped.
        if channel == 2 && self.frames.borrow().len() >= 32 {
            return;
        }
        self.frames.borrow_mut().push_back((channel, payload));
        self.notify.notify_one();
    }

    /// Queue an Ethernet frame towards the host, with its BDC header.
    fn push_eth(&self, channel: u8, eth: &[u8]) {
        self.push(channel, [&[0x20, 0, 0, 0], eth].concat());
    }

    fn event(&self, code: u32, status: u32, flags: u16, addr: [u8; 6], data: &[u8]) {
        let mut f = [&MAC[..], &MAC, &[0x88, 0x6c]].concat();
        f.extend([0x80, 0x01]);
        f.extend((62 + data.len() as u16).to_be_bytes());
        f.extend([0, 0x00, 0x10, 0x18, 0, 1]);
        f.extend(2u16.to_be_bytes());
        f.extend(flags.to_be_bytes());
        for x in [code, status, 0, 0, data.len() as u32] {
            f.extend(x.to_be_bytes());
        }
        f.extend(addr);
        f.extend(b"wl0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0");
        f.extend(data);
        self.push_eth(1, &f);
    }

    /// Scans take time; `iw` even relies on it and misses the end of one that finishes at once.
    async fn run_scans(&self) {
        loop {
            self.scan_requested.notified().await;
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            self.scan();
        }
    }

    fn scan(&self) {
        for i in 0..NETWORKS {
            let ssid = format!("pico-sim-{i:02}");
            let mut ies = vec![0, ssid.len() as u8];
            ies.extend(ssid.as_bytes());
            ies.extend([1, 4, 0x82, 0x84, 0x8b, 0x96]);
            let locked = i % 2 == 1; // WPA2 with AES
            if locked {
                ies.extend(b"\x30\x14\x01\0\0\x0f\xac\x04\x01\0\0\x0f\xac\x04\x01\0\0\x0f\xac\x02\0\0");
            }
            ies.extend([0xdd, (4 + i) as u8]);
            ies.extend(vec![0xee; 4 + i]);

            let mut bss = vec![0u8; 128];
            let channel = [1, 6, 11][i % 3];
            let mut put = |at: usize, b: &[u8]| bss[at..at + b.len()].copy_from_slice(b);
            put(0, &109u32.to_le_bytes());
            put(4, &(128 + ies.len() as u32).to_le_bytes());
            put(8, &[AP[0], AP[1], AP[2], AP[3], AP[4], i as u8]);
            put(14, &100u16.to_le_bytes());
            put(16, &[if locked { 0x11 } else { 1 }, 0]);
            put(18, &[ssid.len() as u8]);
            put(19, ssid.as_bytes());
            put(72, &(0x1000u16 | u16::from(channel)).to_le_bytes());
            put(78, &(-40 - i as i16 / 2).to_le_bytes());
            put(88, &[channel]);
            put(116, &128u16.to_le_bytes());
            put(120, &(ies.len() as u32).to_le_bytes());
            bss.extend(ies);

            let mut result = (12 + bss.len() as u32).to_le_bytes().to_vec();
            result.extend(109u32.to_le_bytes());
            result.extend([0x34, 0x12, 1, 0]);
            result.extend(bss);
            self.event(ESCAN_RESULT, 8, 0, [0; 6], &result);
        }
        self.event(ESCAN_RESULT, 0, 0, [0; 6], &[]);
    }

    /// Be the network behind the access point: 192.168.77.1 answers ARP and ping.
    fn answer(&self, bdc: &[u8]) {
        let eth = &bdc[4 + bdc[3] as usize * 4..];
        let ip = [192, 168, 77, 1];
        let mut r = eth.to_vec();
        r[..6].copy_from_slice(&eth[6..12]);
        r[6..12].copy_from_slice(&AP);
        if eth[12..14] == [8, 6] && eth[20..22] == [0, 1] && eth[38..42] == ip {
            r[21] = 2;
            r[22..28].copy_from_slice(&AP);
            r[28..32].copy_from_slice(&ip);
            r[32..42].copy_from_slice(&eth[22..32]);
            self.push_eth(2, &r);
        } else if eth[12..14] == [8, 0] && eth[23] == 1 && eth[30..34] == ip && eth[34] == 8 {
            assert_eq!(checksum(&eth[34..14 + u16::from_be_bytes([eth[16], eth[17]]) as usize]), 0, "damaged ping");
            r[26..30].copy_from_slice(&eth[30..34]);
            r[30..34].copy_from_slice(&eth[26..30]);
            r[34] = 0;
            let (sum, carry) = u16::from_be_bytes([eth[36], eth[37]]).overflowing_add(0x0800);
            r[36..38].copy_from_slice(&(sum + u16::from(carry)).to_be_bytes());
            // A ping with 1000 bytes of data gets a burst of answers, like the packets of a download.
            for _ in 0..if r.len() == 1042 { 25 } else { 1 } {
                self.push_eth(2, &r);
            }
        }
    }
}

fn enter_update_mode() {
    println!("sim: update mode");
    std::process::exit(0);
}

fn hex(data: &[u8]) -> String {
    data.iter().fold(String::new(), |s, b| s + &format!("{b:02x}"))
}

fn checksum(data: &[u8]) -> u16 {
    let sum: u32 = data.chunks(2).map(|c| u32::from(u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)]))).sum();
    let sum = (sum >> 16) + (sum & 0xffff);
    !(((sum >> 16) + sum) as u16)
}

/// Command handling of the chip's firmware.
struct Firmware<'a> {
    air: &'a Air,
    password_set: bool,
    /// The first attempt to join is turned away, like a router does that still has us on its list.
    turned_away: bool,
    /// Settings are remembered and can be read back.
    vars: HashMap<String, Vec<u8>>,
}

impl Firmware<'_> {
    fn get_var(&self, name: &str, body: &[u8]) -> Result<Vec<u8>, i32> {
        let int = |x: u32| Ok(x.to_le_bytes().to_vec());
        match name {
            "cur_etheraddr" => Ok(MAC.to_vec()),
            "ver" => Ok(b"wl0: Jan  1 2027 version 7.95.49 (simulated) FWID 01-5afc8c1e\0".to_vec()),
            "chanspecs" => {
                // may ask for 40 MHz channels only, of which there are none
                let filter = body.get(name.len() + 1..name.len() + 3).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
                let channels = if filter & 0x3800 == 0x1800 { 0 } else { 11u32 };
                Ok([channels]
                    .into_iter()
                    .chain((1..=channels).map(|c| 0x1000 | c))
                    .flat_map(u32::to_le_bytes)
                    .collect())
            }
            "event_msgs" => Ok(vec![0; 24]),
            "nmode" | "rxchain" | "sup_wpa" | "mpc" => int(1),
            "per_chan_info" | "clmload_status" => int(0),
            _ => self.vars.get(name).cloned().ok_or(UNSUPPORTED),
        }
    }

    /// `frame` is a CDC frame. Returns the response, or `None` to never answer.
    fn command(&mut self, frame: &[u8]) -> Option<Vec<u8>> {
        let word = |i: usize| u32::from_le_bytes(frame[i * 4..][..4].try_into().unwrap());
        let (cmd, wanted, set) = (word(0), word(1) as usize, frame[8] & 2 != 0);
        assert!(frame.len() <= 1518 && wanted <= 1502, "too big for the real chip: {} {wanted}", frame.len());
        let body = &frame[16..];
        let name = match cmd {
            262 | 263 => String::from_utf8_lossy(body.split(|b| *b == 0).next().unwrap()).into_owned(),
            _ => String::new(),
        };
        let result = match (cmd, name.as_str()) {
            (262, "clmver") => return None, // a command that gets lost; the PC must survive that
            (262, name) => self.get_var(name, body),
            (263, "escan") => {
                self.air.scan_requested.notify_one();
                Ok(vec![])
            }
            (268, _) => {
                let key = &body[4..][..body[0] as usize];
                println!("sim: password {}", hex(key));
                self.password_set = true;
                Ok(vec![])
            }
            (26, _) if !self.turned_away => {
                self.turned_away = true;
                self.air.event(SET_SSID, 1, 0, AP, &[]);
                Ok(vec![])
            }
            (263, "ampdu_ba_wsize") if self.turned_away => Err(NOT_DOWN), // cyw43 sets it on every attempt
            (26, _) | (263, "join") => {
                let ssid = body.windows(11).find(|w| w.starts_with(b"pico-sim-")).expect("unknown network");
                let mut ap = AP;
                ap[5] = (ssid[9] - b'0') * 10 + ssid[10] - b'0';
                for (code, flags) in [(AUTH, 0), (ASSOC, 0), (LINK, 1), (JOIN, 0), (SET_SSID, 0)] {
                    self.air.event(code, 0, flags, ap, &[]);
                }
                if std::mem::take(&mut self.password_set) {
                    self.air.event(PSK_SUP, 6, 0, ap, &[]);
                }
                Ok(vec![])
            }
            (52, _) => {
                self.air.event(LINK, 0, 0, AP, &[]);
                Ok(vec![])
            }
            (1, _) => Ok(2u32.to_le_bytes().to_vec()), // 802.11ac style channel numbers
            (98, _) => Ok([0x14e4u32, 0x43e2, 0, 0, 1].into_iter().flat_map(u32::to_le_bytes).collect()),
            (140, _) => Ok([1u32, 2, 0].into_iter().flat_map(u32::to_le_bytes).collect()), // 2.4 GHz only
            (263, name) => {
                self.vars.insert(name.into(), body[name.len() + 1..].to_vec());
                Ok(vec![])
            }
            _ if set => Ok(vec![]),
            _ => Err(UNSUPPORTED),
        };
        println!("sim: {} {cmd} {name} -> {:?}", if set { "set" } else { "get" }, result.as_ref().map(Vec::len));
        let mut r = frame[..16].to_vec();
        match result {
            Ok(mut data) => {
                data.resize(wanted, 0);
                r.extend(data);
            }
            Err(e) => {
                r[8] |= 1;
                r[12..16].copy_from_slice(&e.to_le_bytes());
                r.extend(body);
                r.resize(16 + wanted, 0);
            }
        }
        Some(r)
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let air = Air::default();
    let spi =
        chip::Spi::new(&air, Firmware { air: &air, password_set: false, turned_away: false, vars: HashMap::new() });

    // From here on, the same steps as in src/wifi.rs
    let fw = cyw43::aligned_bytes!("../../firmware/43439A0.bin");
    let nvram = cyw43::aligned_bytes!("../../firmware/nvram_rp2040.bin");
    let clm = cyw43::aligned_bytes!("../../firmware/43439A0_clm.bin");
    let mut wifi_state = cyw43::State::new();
    let (wifi, mut control, runner) = cyw43::new(&mut wifi_state, chip::Power, spi, fw, nvram).await;
    let port = usbip::Port::default();
    let card = async {
        control.init(clm).await;
        control.gpio_set(0, true).await;
        println!("sim: chip is up");
        tokio::select! {
            r = port.run() => println!("sim: kernel side closed: {r:?}"),
            _ = async {
                let mut state = brcm_usb::State::new(enter_update_mode);
                brcm_usb::run(port.clone(), &mut state, wifi, control).await
            } => (),
        }
    };
    tokio::select! { _ = runner.run() => (), () = card => (), () = air.run_scans() => () }
}
