//! An `embassy-usb` driver that plugs the device into this machine's kernel through `vhci-hcd` (USB/IP).
//! Packets are 64 bytes, like on the Pico, so transfers are split and terminated as on the real wire.

use std::{
    cell::RefCell, collections::BTreeMap, collections::VecDeque, fs, io, os::fd::AsRawFd, rc::Rc, time::Duration,
};

use embassy_usb::driver::{self as usb, Direction, EndpointAddress, EndpointError, EndpointInfo, EndpointType};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::{net::UnixStream, sync::Notify};

const PACKET: usize = 64;
const URB_ZERO_PACKET: u32 = 0x40;

struct Urb {
    seq: u32,
    flags: u32,
    len: usize,
    setup: [u8; 8],
    /// Data from the host (OUT), or collected for it (IN).
    data: Vec<u8>,
    pos: usize,
}

#[derive(Default)]
struct Queue {
    enabled: bool,
    urbs: VecDeque<Urb>,
}

#[derive(Default)]
struct Inner {
    queues: BTreeMap<u8, Queue>,
    replies: VecDeque<Vec<u8>>,
    /// Bulk packets moved so far, to keep to the speed of the real bus.
    bulk_packets: u32,
}

#[derive(Clone, Default)]
pub struct Port(Rc<(RefCell<Inner>, Notify)>);

impl Port {
    /// Wait until `f` has something to return. `f` is retried after every change.
    async fn wait<T>(&self, mut f: impl FnMut(&mut Inner) -> Option<T>) -> T {
        loop {
            if let Some(x) = f(&mut self.0.0.borrow_mut()) {
                self.0.1.notify_waiters();
                return x;
            }
            self.0.1.notified().await;
        }
    }

    /// USB full speed has room for 19 bulk packets per millisecond. Without this limit the queues in
    /// the firmware never fill up, which hides bugs that a real Pico has.
    async fn pace(&self) {
        let packets = {
            let mut inner = self.0.0.borrow_mut();
            inner.bulk_packets += 1;
            inner.bulk_packets
        };
        if packets.is_multiple_of(19) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    /// Connect to the kernel and move URBs until it hangs up.
    pub async fn run(&self) -> io::Result<()> {
        let (ours, kernels) = std::os::unix::net::UnixStream::pair()?;
        // port 0, our socket, any device id, 2 = full speed
        fs::write("/sys/devices/platform/vhci_hcd.0/attach", format!("0 {} 65537 2", kernels.as_raw_fd()))?;
        ours.set_nonblocking(true)?;
        let (mut rx, mut tx) = UnixStream::from_std(ours)?.into_split();

        let read = async {
            let mut h = [0; 48];
            while rx.read_exact(&mut h).await.is_ok() {
                let word = |i: usize| u32::from_be_bytes(h[i * 4..][..4].try_into().unwrap());
                let (cmd, seq, dir_in, ep) = (word(0), word(1), word(3) == 1, word(4) as u8);
                if cmd == 2 {
                    // unlink
                    let mut inner = self.0.0.borrow_mut();
                    let mut found = false;
                    for q in inner.queues.values_mut() {
                        let before = q.urbs.len();
                        q.urbs.retain(|u| u.seq != word(5));
                        found |= q.urbs.len() != before;
                    }
                    inner.replies.push_back(reply(4, seq, if found { -104 } else { 0 }, 0, &[]));
                } else {
                    let len = word(6) as usize;
                    let mut data = vec![];
                    if !dir_in {
                        data.resize(len, 0);
                        rx.read_exact(&mut data).await.expect("URB cut short");
                    }
                    let setup = h[40..48].try_into().unwrap();
                    let addr = if ep != 0 && dir_in { ep | 0x80 } else { ep };
                    let urb = Urb { seq, flags: word(5), len, setup, data, pos: 0 };
                    self.0.0.borrow_mut().queues.entry(addr).or_default().urbs.push_back(urb);
                }
                self.0.1.notify_waiters();
            }
        };
        let write = async {
            loop {
                let r = self.wait(|i| i.replies.pop_front()).await;
                if tx.write_all(&r).await.is_err() {
                    break;
                }
            }
        };
        tokio::select! { () = read => (), () = write => () }
        Ok(())
    }
}

fn reply(cmd: u32, seq: u32, status: i32, actual: usize, data: &[u8]) -> Vec<u8> {
    let mut r = vec![];
    for word in [cmd, seq, 0, 0, 0, status as u32, actual as u32, 0, 0, 0, 0, 0] {
        r.extend(word.to_be_bytes());
    }
    r.extend(data);
    r
}

impl usb::Driver<'_> for Port {
    type EndpointOut = Ep;
    type EndpointIn = Ep;
    type ControlPipe = Control;
    type Bus = Bus;

    fn alloc_endpoint_out(
        &mut self,
        ep_type: EndpointType,
        _: Option<EndpointAddress>,
        max_packet_size: u16,
        interval_ms: u8,
    ) -> Result<Ep, usb::EndpointAllocError> {
        let addr = EndpointAddress::from_parts(1, Direction::Out);
        Ok(Ep { port: self.clone(), info: EndpointInfo { addr, ep_type, max_packet_size, interval_ms } })
    }

    fn alloc_endpoint_in(
        &mut self,
        ep_type: EndpointType,
        _: Option<EndpointAddress>,
        max_packet_size: u16,
        interval_ms: u8,
    ) -> Result<Ep, usb::EndpointAllocError> {
        let addr = EndpointAddress::from_parts(1, Direction::In);
        Ok(Ep { port: self.clone(), info: EndpointInfo { addr, ep_type, max_packet_size, interval_ms } })
    }

    fn start(self, _: u16) -> (Bus, Control) {
        let bus = Bus { port: self.clone(), events: [usb::Event::Reset, usb::Event::PowerDetected].into() };
        (bus, Control { port: self, urb: None })
    }
}

pub struct Bus {
    port: Port,
    events: Vec<usb::Event>,
}

impl usb::Bus for Bus {
    async fn enable(&mut self) {}
    async fn disable(&mut self) {}
    async fn poll(&mut self) -> usb::Event {
        match self.events.pop() {
            Some(e) => e,
            None => std::future::pending().await,
        }
    }
    fn endpoint_set_enabled(&mut self, addr: EndpointAddress, enabled: bool) {
        self.port.0.0.borrow_mut().queues.entry(addr.into()).or_default().enabled = enabled;
        self.port.0.1.notify_waiters();
    }
    fn endpoint_set_stalled(&mut self, _: EndpointAddress, _: bool) {}
    fn endpoint_is_stalled(&mut self, _: EndpointAddress) -> bool {
        false
    }
    async fn remote_wakeup(&mut self) -> Result<(), usb::Unsupported> {
        Err(usb::Unsupported)
    }
}

pub struct Control {
    port: Port,
    urb: Option<Urb>,
}

impl Control {
    async fn finish(&mut self, status: i32) {
        let u = self.urb.take().unwrap();
        let dir_in = u.setup[0] & 0x80 != 0;
        let r = reply(3, u.seq, status, u.data.len(), if dir_in { &u.data } else { &[] });
        self.port.0.0.borrow_mut().replies.push_back(r);
        self.port.0.1.notify_waiters();
    }
}

impl usb::ControlPipe for Control {
    fn max_packet_size(&self) -> usize {
        PACKET
    }
    async fn setup(&mut self) -> [u8; 8] {
        let urb = self.port.wait(|i| i.queues.entry(0).or_default().urbs.pop_front()).await;
        self.urb.insert(urb).setup
    }
    async fn data_out(&mut self, buf: &mut [u8], _: bool, _: bool) -> Result<usize, EndpointError> {
        let u = self.urb.as_mut().unwrap();
        let n = buf.len().min(PACKET).min(u.data.len() - u.pos);
        buf[..n].copy_from_slice(&u.data[u.pos..][..n]);
        u.pos += n;
        Ok(n)
    }
    async fn data_in(&mut self, data: &[u8], _: bool, last: bool) -> Result<(), EndpointError> {
        self.urb.as_mut().unwrap().data.extend(data);
        if last {
            self.finish(0).await;
        }
        Ok(())
    }
    async fn accept(&mut self) {
        self.finish(0).await;
    }
    async fn reject(&mut self) {
        self.finish(-32).await;
    }
    async fn accept_set_address(&mut self, _: u8) {
        self.finish(0).await;
    }
}

pub struct Ep {
    port: Port,
    info: EndpointInfo,
}

impl usb::Endpoint for Ep {
    fn info(&self) -> &EndpointInfo {
        &self.info
    }
    async fn wait_enabled(&mut self) {
        let addr = self.info.addr.into();
        self.port.wait(|i| i.queues.entry(addr).or_default().enabled.then_some(())).await;
    }
}

impl usb::EndpointOut for Ep {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, EndpointError> {
        self.port.pace().await;
        let addr = self.info.addr.into();
        self.port
            .wait(|i| {
                let q = i.queues.entry(addr).or_default();
                if !q.enabled {
                    return Some(Err(EndpointError::Disabled));
                }
                let u = q.urbs.front_mut()?;
                let n = PACKET.min(u.len - u.pos);
                if n > buf.len() {
                    return Some(Err(EndpointError::BufferOverflow));
                }
                buf[..n].copy_from_slice(&u.data[u.pos..][..n]);
                u.pos += n;
                if n < PACKET || (u.pos == u.len && u.flags & URB_ZERO_PACKET == 0) {
                    let r = reply(3, u.seq, 0, u.len, &[]);
                    q.urbs.pop_front();
                    i.replies.push_back(r);
                }
                Some(Ok(n))
            })
            .await
    }
}

impl usb::EndpointIn for Ep {
    async fn write(&mut self, packet: &[u8]) -> Result<(), EndpointError> {
        self.port.pace().await;
        let addr = self.info.addr.into();
        self.port
            .wait(|i| {
                let q = i.queues.entry(addr).or_default();
                if !q.enabled {
                    return Some(Err(EndpointError::Disabled));
                }
                let u = q.urbs.front_mut()?;
                u.data.extend(packet);
                let overflow = u.data.len() > u.len;
                if overflow || packet.len() < PACKET || u.data.len() == u.len {
                    u.data.truncate(u.len);
                    let r = reply(3, u.seq, if overflow { -75 } else { 0 }, u.data.len(), &u.data);
                    q.urbs.pop_front();
                    i.replies.push_back(r);
                }
                Some(Ok(()))
            })
            .await
    }
}
