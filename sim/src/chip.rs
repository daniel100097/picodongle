//! The CYW43439 as seen from its SPI bus: enough registers for cyw43 to boot it, then SDPCM packets.

use std::{collections::HashMap, convert::Infallible};

use crate::{Air, Firmware};

const F2_RX_READY: u32 = 0x20;
const F2_PACKET_AVAILABLE: u32 = 0x100;

pub struct Power;

impl embedded_hal::digital::ErrorType for Power {
    type Error = Infallible;
}

impl embedded_hal::digital::OutputPin for Power {
    fn set_low(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
    fn set_high(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}

pub struct Spi<'a> {
    air: &'a Air,
    firmware: Firmware<'a>,
    /// Until the bus is configured, 16-bit halves are swapped.
    configured: bool,
    /// Registers by function and address; backplane ones by full address.
    regs: HashMap<(u32, u32), u8>,
    next_rx_seq: u8,
    tx_seq: u8,
}

impl<'a> Spi<'a> {
    pub fn new(air: &'a Air, firmware: Firmware<'a>) -> Self {
        Self { air, firmware, configured: false, regs: HashMap::new(), next_rx_seq: 0, tx_seq: 0 }
    }

    fn decode(&self, cmd: u32) -> (u32, u32, usize) {
        let cmd = if self.configured { cmd } else { cmd.rotate_left(16) };
        let (func, mut addr) = (cmd >> 28 & 3, cmd >> 11 & 0x1ffff);
        if func == 1 && addr < 0x10000 {
            let window = |i: u32| u32::from(*self.regs.get(&(1, 0x1000a + i)).unwrap_or(&0));
            addr = (addr & 0x7fff) | window(0) << 8 | window(1) << 16 | window(2) << 24;
        }
        (func, addr, cmd as usize & 0x7ff)
    }

    fn read_reg(&self, func: u32, addr: u32) -> u32 {
        let byte = |i: u32| u32::from(*self.regs.get(&(func, addr + i)).unwrap_or(&0));
        match (func, addr) {
            (0, 0x04) => (self.status() & F2_PACKET_AVAILABLE) >> 3,
            (0, 0x08) => self.status(),
            (0, 0x14) => 0xfeed_bead,
            (1, 0x1000e) => 0xc0, // clocks are running
            (1, 0x1800_0000) => 43439,
            _ => byte(0) | byte(1) << 8 | byte(2) << 16 | byte(3) << 24,
        }
    }

    fn status(&self) -> u32 {
        match self.air.frames.borrow().front() {
            Some((_, f)) => F2_RX_READY | F2_PACKET_AVAILABLE | ((f.len() + 14) as u32) << 9,
            None => F2_RX_READY,
        }
    }

    /// A packet from the Pico.
    fn receive(&mut self, p: &[u8]) {
        let len = u16::from_le_bytes([p[0], p[1]]);
        assert_eq!(len, !u16::from_le_bytes([p[2], p[3]]));
        assert_eq!(p[4], self.next_rx_seq, "packet sequence");
        self.next_rx_seq = self.next_rx_seq.wrapping_add(1);
        let payload = &p[p[7] as usize..len as usize];
        match p[5] & 0xf {
            0 => {
                if let Some(r) = self.firmware.command(payload) {
                    self.air.push(0, r);
                }
            }
            2 => {
                assert_eq!(payload[0], 0x20, "BDC version");
                self.air.answer(payload);
                if self.air.frames.borrow().is_empty() {
                    self.air.push(2, vec![0; 8]); // nothing to say, but the Pico needs new credit to go on sending
                }
            }
            c => panic!("packet on channel {c}"),
        }
    }
}

impl cyw43::SpiBusCyw43 for Spi<'_> {
    async fn cmd_write(&mut self, write: &[u32]) -> u32 {
        let (func, addr, len) = self.decode(write[0]);
        let swap = if self.configured { 0 } else { 16 };
        let data: Vec<u8> = write[1..].iter().flat_map(|w| w.rotate_left(swap).to_le_bytes()).collect();
        if func == 2 {
            self.receive(&data[..len]);
        } else {
            for (i, b) in data[..len].iter().enumerate() {
                self.regs.insert((func, addr + i as u32), *b);
            }
            self.configured |= (func, addr) == (0, 0);
        }
        self.status()
    }

    async fn cmd_read(&mut self, cmd: u32, read: &mut [u32]) -> u32 {
        let (func, addr, len) = self.decode(cmd);
        if func == 2 {
            let (channel, payload) = self.air.frames.borrow_mut().pop_front().expect("read without a packet");
            let size = payload.len() as u16 + 14;
            assert_eq!(size as usize, len);
            let credit = self.next_rx_seq.wrapping_add(4);
            let [a, b] = size.to_le_bytes();
            let mut p = vec![a, b, !a, !b, self.tx_seq, channel, 0, 14, 0, credit, 0, 0, 0, 0];
            self.tx_seq = self.tx_seq.wrapping_add(1);
            p.extend(payload);
            p.resize(read.len() * 4, 0xaa);
            for (w, b) in read.iter_mut().zip(p.chunks(4)) {
                *w = u32::from_le_bytes(b.try_into().unwrap());
            }
        } else {
            let swap = if self.configured { 0 } else { 16 };
            *read.last_mut().unwrap() = self.read_reg(func, addr).rotate_left(swap);
        }
        self.status()
    }

    async fn wait_for_event(&mut self) {
        while self.air.frames.borrow().is_empty() {
            self.air.notify.notified().await;
        }
        tokio::task::yield_now().await;
    }
}
