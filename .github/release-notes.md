Makes a Pico W or Pico 2 W show up as a Wi-Fi card on Linux.

1. Hold BOOTSEL while plugging the Pico in. It shows up as a USB drive.
2. Copy the file for your board onto it: `picodongle-wifi-pico-w.uf2` or `picodongle-wifi-pico2-w.uf2`.
3. When the LED turns on, choose a 2.4 GHz network in your PC's Wi-Fi menu.

Updating from v0.1.2 or newer also works [without BOOTSEL](https://github.com/daniel100097/picodongle#update).
The README lists [what has been tested](https://github.com/daniel100097/picodongle#what-has-been-tested).

`picodongle-net`, for other systems, has a network name and password built in, so you have to
[build it yourself](https://github.com/daniel100097/picodongle#build-from-source).
