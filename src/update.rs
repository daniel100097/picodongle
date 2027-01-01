//! Lets `picotool load -f` restart the running firmware into update mode, so nobody has to press BOOTSEL.
//!
//! This is the "reset interface" of the Pico SDK: an interface without endpoints and a single request.

use embassy_usb::control::{OutResponse, Recipient, Request, RequestType};
use embassy_usb::driver::Driver;
use embassy_usb::types::InterfaceNumber;
use embassy_usb::{Builder, Handler};

const SUBCLASS: u8 = 0;
const PROTOCOL: u8 = 1;
const REQUEST_BOOTSEL: u8 = 1;

pub(crate) struct UpdateMode {
    interface: Option<InterfaceNumber>,
    enter: fn(),
}

impl UpdateMode {
    pub(crate) const fn new(enter: fn()) -> Self {
        Self { interface: None, enter }
    }

    pub(crate) fn add_to<'d, D: Driver<'d>>(&'d mut self, builder: &mut Builder<'d, D>) {
        let mut function = builder.function(0xff, SUBCLASS, PROTOCOL);
        let mut interface = function.interface();
        self.interface = Some(interface.interface_number());
        interface.alt_setting(0xff, SUBCLASS, PROTOCOL, None);
        drop(function);
        builder.handler(self);
    }
}

impl Handler for UpdateMode {
    fn control_out(&mut self, req: Request, _: &[u8]) -> Option<OutResponse> {
        let ours = self.interface.is_some_and(|i| req.index == u16::from(u8::from(i)));
        if !ours || (req.request_type, req.recipient) != (RequestType::Class, Recipient::Interface) {
            return None;
        }
        if req.request != REQUEST_BOOTSEL {
            return Some(OutResponse::Rejected);
        }
        (self.enter)();
        Some(OutResponse::Accepted)
    }
}
