//! Hardware bring-up shared by both firmwares: USB port and Wi-Fi chip of the Pico W / Pico 2 W.

use cyw43::{A4, Aligned, Control, NetDriver, SpiBus, aligned_bytes};
use cyw43_pio::{PioSpi, RM2_CLOCK_DIVIDER};
use embassy_rp::gpio::{Level, Output};
use embassy_rp::peripherals::{DMA_CH0, PIO0, USB};
use embassy_rp::{bind_interrupts, dma, pio, usb};

bind_interrupts!(struct Irqs {
    PIO0_IRQ_0 => pio::InterruptHandler<PIO0>;
    DMA_IRQ_0 => dma::InterruptHandler<DMA_CH0>;
    USBCTRL_IRQ => usb::InterruptHandler<USB>;
});

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    cortex_m::peripheral::SCB::sys_reset()
}

/// Restart into the chip's built-in USB bootloader, as if BOOTSEL was held while plugging in.
pub(crate) fn enter_update_mode() {
    embassy_rp::rom_data::reset_to_usb_boot(0, 0);
}

/// Regulatory data for `Control::init`.
pub(crate) static CLM: &Aligned<A4, [u8]> = aligned_bytes!("../firmware/43439A0_clm.bin");

pub(crate) type WifiRunner<'a> = cyw43::Runner<'a, SpiBus<Output<'static>, PioSpi<'static, PIO0, 0>>>;

pub(crate) async fn start(
    state: &mut cyw43::State,
) -> (usb::Driver<'static, USB>, NetDriver<'_>, Control<'_>, WifiRunner<'_>) {
    let p = embassy_rp::init(embassy_rp::config::Config::default());

    let mut pio = pio::Pio::new(p.PIO0, Irqs);
    let spi = PioSpi::new(
        &mut pio.common,
        pio.sm0,
        RM2_CLOCK_DIVIDER, // the faster default is unreliable on Pico 2 W; USB is the bottleneck anyway
        pio.irq0,
        Output::new(p.PIN_25, Level::High),
        p.PIN_24,
        p.PIN_29,
        dma::Channel::new(p.DMA_CH0, Irqs),
    );
    let (wifi, control, runner) = cyw43::new(
        state,
        Output::new(p.PIN_23, Level::Low),
        spi,
        aligned_bytes!("../firmware/43439A0.bin"),
        aligned_bytes!("../firmware/nvram_rp2040.bin"),
    )
    .await;
    (usb::Driver::new(p.USB, Irqs), wifi, control, runner)
}
