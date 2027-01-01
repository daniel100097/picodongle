<p align="center"><img src="assets/logo.svg" width="180" alt="picodongle logo"></p>

# picodongle

[![build](https://github.com/daniel100097/picodongle/actions/workflows/build.yml/badge.svg?branch=main)](https://github.com/daniel100097/picodongle/actions/workflows/build.yml)

Turns a Raspberry Pi Pico W or Pico 2 W into a USB Wi-Fi stick. On Linux it shows up as a real Wi-Fi card: you choose
the network in the normal Wi-Fi menu, and there is nothing to install on the PC.

## Install

1. Download the file for your board from the [latest release](https://github.com/daniel100097/picodongle/releases/latest):
   `picodongle-wifi-pico-w.uf2` or `picodongle-wifi-pico2-w.uf2`.
2. Hold BOOTSEL while plugging the Pico in. It shows up as a USB drive.
3. Copy the file onto that drive. The Pico restarts by itself.
4. When the LED turns on, choose a 2.4 GHz network in your Wi-Fi menu.

Not on Linux? See [the other firmware](#two-firmwares).

## Two firmwares

| | `picodongle-wifi` | `picodongle-net` |
|---|---|---|
| The PC sees | a Wi-Fi card | a network adapter |
| Choose the network | in the PC's Wi-Fi menu | when building the firmware |
| Meant for | Linux, with the `brcmfmac` driver (Fedora and Raspberry Pi OS have it) | Linux, macOS, Windows 11, some Android phones |
| IPv6 | yes | no |
| Password | stays on the PC | is inside the firmware |
| LED | on: the Wi-Fi chip has started | on: connected, blinking: can't join |
| Download / upload, measured | about 6 / 7 Mbit/s | about 2.5 / 3.5 Mbit/s |

`picodongle-net` is not in the releases, because it has your network name and password built in. You have to
[build it yourself](#build-from-source). Anyone holding the stick can read the password out, so don't share those builds.

## What has been tested

- **Pico 2 W on Raspberry Pi OS (Linux 6.18):** both firmwares, on a WPA2 network. The speeds above are from there.
- **Fedora (Linux 7.2):** recognizes `picodongle-wifi` and scans. Connecting has not been tried.
- **Not tried yet:** the Pico W, and `picodongle-net` on macOS, Windows and Android. Reports are welcome.

## If something doesn't work

- **No new Wi-Fi card:** check `sudo dmesg | grep brcmfmac`. The kernel needs `CONFIG_BRCMFMAC_USB=y`.
- **Your network is missing:** the Pico only sees 2.4 GHz networks.
- **The PC already has Wi-Fi:** the menu may still show the built-in card. Look for a way to switch adapters, or use
  `nmcli device wifi list ifname wlan1` with the name of the new card.
- **Transfers stall while a cable is plugged into the same network:** replies can come back over the cable. Use only one.
- **`non WLAN interface 1` and `no clm_blob available` in the log** are harmless.

## Update

With [picotool](https://github.com/raspberrypi/pico-sdk-tools/releases) on your `PATH`, v0.1.2 and newer can be updated
without BOOTSEL:

```sh
sudo ./flash.sh picodongle-wifi-pico2-w.uf2
```

`sudo` is needed because normal users can't access USB devices directly. If `sudo` doesn't find picotool, use
`sudo env PATH="$PATH" ./flash.sh ...`.

## Build from source

You need [Rust](https://rustup.rs) and picotool. The first time, hold BOOTSEL while plugging the Pico in.

```sh
cargo pico2-w-wifi   # build picodongle-wifi and flash it onto a Pico 2 W
cargo pico-w-wifi    # the same for a Pico W

export WIFI_SSID='my network' WIFI_PASSWORD='my password'   # empty password = open network
cargo pico2-w-net    # build picodongle-net and flash it onto a Pico 2 W
cargo pico-w-net     # the same for a Pico W
```

If flashing fails for lack of access rights, run `sudo ./flash.sh` with the path that cargo printed.

## How it works

Linux already has a driver for Broadcom USB Wi-Fi sticks, and it speaks the same protocol as the Pico's Wi-Fi chip.
`picodongle-wifi` starts the chip, poses as such a stick whose firmware is already running, and passes messages between
USB and the chip. `picodongle-net` joins the network itself and forwards Ethernet frames over USB (CDC-NCM).

| Path | What it is |
|---|---|
| `src/wifi.rs`, `src/brcm_usb.rs` | `picodongle-wifi` |
| `src/net.rs` | `picodongle-net` |
| `src/board.rs`, `src/bridge.rs`, `src/update.rs` | shared by both |
| `vendor/cyw43` | [cyw43](https://github.com/embassy-rs/embassy) 0.7.0 with a passthrough mode and fixes, marked `picodongle:` |
| `vendor/embassy-net-driver-channel` | 0.4.0 with a receive call that can't deadlock with that mode |
| `firmware/` | the Wi-Fi chip's own firmware, from embassy `cyw43-v0.7.0` |
| `sim/` | runs `picodongle-wifi` against a real Linux kernel with a pretend Wi-Fi chip, no Pico needed |

`sim/` plugs a virtual USB device into the running kernel, so use it in a VM: as root, with the `vhci-hcd` and `brcmfmac`
modules loaded.

GitHub Actions lints and builds every push. To publish a release, set the version in `Cargo.toml`, run `cargo check --bin picodongle-wifi`,
and push a matching tag like `v1.2.3`.

## USB IDs

`picodongle-wifi` uses Broadcom's `0a5c:0bdc`, because that is what the driver looks for, and `picodongle-net` the
pid.codes test ID `1209:0001`. Neither is for devices you give away or sell.

## License

[MIT](LICENSE). Third-party parts have their own licenses, included in their folders: the crates in `vendor/` are MIT or
Apache-2.0, and `firmware/` is under the Infineon Permissive Binary License.

This project is not affiliated with Raspberry Pi, Broadcom or Infineon.
