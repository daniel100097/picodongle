//! Moving frames in and out of the Wi-Fi driver. Shared by both firmwares.

use core::{cell::RefCell, future::poll_fn, task::Poll};

use cyw43::NetDriver;
use embassy_net_driver::{Driver as _, RxToken as _, TxToken as _};
use heapless::Vec;

/// Wait for a frame from the Wi-Fi side. One that doesn't fit is dropped and leaves `frame` empty.
pub(crate) async fn receive<const N: usize>(wifi: &RefCell<NetDriver<'_>>, frame: &mut Vec<u8, N>) {
    frame.clear();
    poll_fn(|cx| {
        let mut wifi = wifi.borrow_mut();
        let Poll::Ready(token) = wifi.poll_receive(cx) else { return Poll::Pending };
        let _ = token.consume(|f| frame.extend_from_slice(f));
        Poll::Ready(())
    })
    .await;
}

/// Wait for room and send a frame to the Wi-Fi side. It must not be larger than the driver's MTU.
pub(crate) async fn transmit(wifi: &RefCell<NetDriver<'_>>, frame: &[u8]) {
    poll_fn(|cx| {
        let mut wifi = wifi.borrow_mut();
        let Some(token) = wifi.transmit(cx) else { return Poll::Pending };
        token.consume(frame.len(), |f| f.copy_from_slice(frame));
        Poll::Ready(())
    })
    .await;
}
