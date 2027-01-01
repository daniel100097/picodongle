#!/bin/sh
# Flash a program onto the Pico. A running picodongle is restarted into update mode first, so BOOTSEL is only
# needed for the very first time. Used by `cargo run`; also takes .uf2 files.
set -e
if ! picotool info >/dev/null 2>&1; then
    # --vid 0: look at all USB devices, because we don't use Raspberry Pi's vendor ID
    if ! picotool reboot -u --vid 0 -f >/dev/null 2>&1; then
        echo "No Pico found that can be restarted into update mode. Plug it in while holding BOOTSEL," >&2
        echo "or try again as root: USB devices are usually not accessible to normal users." >&2
        exit 1
    fi
    sleep 3
fi
case "$1" in
*.uf2) exec picotool load -v -x "$1" ;;
*) exec picotool load -u -v -x "$1" -t elf ;;
esac
