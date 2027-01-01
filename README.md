<p align="center"><img src="assets/logo.svg" width="180" alt="picodongle logo"></p>

# picodongle

Turns a Raspberry Pi Pico W or Pico 2 W into a USB Wi-Fi stick, in Rust. There are two firmwares:

| | `picodongle-wifi` | `picodongle-net` |
|---|---|---|
| The PC sees | a Wi-Fi card | a network adapter |
| Choose the network | in the PC's Wi-Fi menu | when building the firmware |
| Meant for | Linux, with the `brcmfmac` driver (Fedora has it) | Linux, macOS, Windows 11, some Android phones |
| IPv6 | yes | no |

Both are limited to 2.4 GHz networks and a few Mbit/s (USB full speed is 12 Mbit/s).

## Status

- `picodongle-wifi`: works on a real Pico 2 W. It joined a WPA2 network from Raspberry Pi OS (Linux 6.18), with
  IPv4 and IPv6, at about 3 Mbit/s down and 4 Mbit/s up. Fedora (Linux 7.2) recognizes it and scans. The Pico W
  build has not been tried on hardware yet.
- `picodongle-net`: builds, not tested yet.

Known issue: during uploads the kernel log may show `non-BCDC packet received, flags 0x0`. Linux skips these
packets, and no effect on transfers has been seen.

## Flash

`picodongle-wifi`, without any tools: download the `.uf2` file for your board from the
[releases](https://github.com/daniel100097/picodongle/releases), hold BOOTSEL while plugging the Pico in, and copy
the file onto the drive that appears.

From source, you need Rust and [picotool](https://github.com/raspberrypi/pico-sdk-tools/releases) on your `PATH`.
Hold BOOTSEL while plugging the Pico in, then:

```sh
cargo pico2-w-wifi   # picodongle-wifi on a Pico 2 W
cargo pico-w-wifi    # picodongle-wifi on a Pico W

export WIFI_SSID='my network' WIFI_PASSWORD='my password'   # empty password = open network
cargo pico2-w-net    # picodongle-net on a Pico 2 W
cargo pico-w-net     # picodongle-net on a Pico W
```

`picodongle-net` has the password compiled in, so anyone holding the stick can read it out, and you should not
share those builds. `picodongle-wifi` stores nothing.

LED: on `picodongle-wifi`, on means the Wi-Fi chip has started. On `picodongle-net`, solid means connected and
blinking means it can't join (wrong name or password, out of range).

## How it works

Linux already has a driver for Broadcom USB Wi-Fi sticks, and it speaks the same protocol as the Pico's Wi-Fi
chip. `picodongle-wifi` boots the chip, poses as such a stick whose firmware is already running, and passes
messages between USB and the chip. `picodongle-net` joins the network itself and forwards Ethernet frames
over USB (CDC-NCM).

- `src/wifi.rs`, `src/brcm_usb.rs`: `picodongle-wifi`
- `src/net.rs`: `picodongle-net`
- `src/board.rs`, `src/bridge.rs`: shared by both
- `vendor/cyw43`: [cyw43](https://github.com/embassy-rs/embassy) 0.7.0 plus a passthrough mode; changes are
  marked `picodongle:`
- `vendor/embassy-net-driver-channel`: 0.4.0 plus a receive call that can't deadlock with that mode
- `firmware/`: the Wi-Fi chip's firmware, from embassy `cyw43-v0.7.0`
- `sim/`: plugs the `picodongle-wifi` code into the running kernel with a pretend Wi-Fi chip, no Pico needed.
  Run it in a VM as root, with the `vhci-hcd` and `brcmfmac` modules loaded.

## Release

GitHub Actions builds every push. To publish, set the version in `Cargo.toml` and push a matching tag, such as `v0.1.0`.

## USB IDs

`picodongle-wifi` uses Broadcom's `0a5c:0bdc`, because that is what the driver looks for, and `picodongle-net`
the pid.codes test ID `1209:0001`. Neither is for devices you give away or sell.

## Third-party licenses

The crates in `vendor/` are MIT or Apache-2.0. `firmware/` is under the Infineon Permissive Binary License. The texts are in
those folders. This project is not affiliated with Raspberry Pi, Broadcom or Infineon.
