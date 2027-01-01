//! USB Wi-Fi card for Linux: the PC's own Wi-Fi menu scans, connects and holds the passwords.
//!
//! The Pico starts the Wi-Fi chip and then hands it over to the `brcmfmac` driver on the PC.

#![no_std]
#![no_main]

mod board;
mod brcm_usb;
mod bridge;
mod update;

use embassy_executor::Spawner;
use embassy_futures::join::join;

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let _ = spawner; // everything runs in this one task
    let mut wifi_state = cyw43::State::new();
    let (usb_driver, wifi, mut control, wifi_runner) = board::start(&mut wifi_state).await;

    let card = async {
        control.init(board::CLM).await;
        control.gpio_set(0, true).await; // LED: the chip is up. From here on it belongs to the PC.

        let mut state = brcm_usb::State::new(board::enter_update_mode);
        brcm_usb::run(usb_driver, &mut state, wifi, control).await
    };

    join(wifi_runner.run(), card).await;
}
