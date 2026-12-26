# Architecture & Klipper v0.14.0 DSP Compatibility

**English** | [Русский](../ru/architecture.md) | [← Back to README](../../README.md)

---

## 1. Hardware Platform (`Trigorilla Spe A V1.0.0`)

| Component | Details |
|---|---|
| SoC | Allwinner R528 (`sun8iw20p1`), 2× Cortex-A7 @ 1.008 GHz (ARMv7, NEON/VFPv4) |
| RAM | 128 MiB DDR3 total (~109 MiB usable by Linux, no swap) |
| Storage | ~7.3 GiB eMMC (`mmcblk0`), squashfs `/rom` + ext4 `/overlay` (`rootfs_data`) + `UDISK` |
| Realtime MCU | Integrated **Xtensa HiFi4 DSP** running stock `dsp0A.bin` (based on Klipper `28f60f7e`, 200 MHz) |
| Display & Touch | 4.3″ `480×272` TFT mounted vertically (`272×480` portrait), `/dev/fb0` (32 bpp, no DRM/GPU), 4-wire resistive touch `/dev/input/event0`, PWM6 backlight, PWM4 piezo buzzer |
| Wireless | USB Wi-Fi `RTL8723DU` (`wlan0`) |
| Stepper Drivers & Sensor | 4× TMC2209 (single-wire UART via DSP) + onboard `LIS2DW12` accelerometer on `spidev1.0` |

U-Boot loads `dsp0A` (`bootr`) and Linux `bootA` (`bootm`) on every boot. Kobra OS does **not** reflash BootROM, U-Boot, Linux kernel, `/rom`, or `dsp0A.bin`.

---

## 2. Kobra OS Software Stack

```text
+-------------------------------------------------------------------+
|  Mainsail v2.19.0 (Browser)       Atelier Dark UI (272x480 /fb0)  |
|             |                                   |                 |
|        Nginx 1.22.1                     Slint SoftwareRenderer    |
|             |                                   |                 |
|             +-----------> Moonraker v0.11.0 <---+                 |
|                             |          |                          |
|                    klippy.sock     supervisord_cli IPC            |
|                             |          |                          |
|             +---------------+     kobra-supervisor (Rust musl)    |
|             v                       - /dev/watchdog (16 s)        |
|      Klipper v0.14.0                - A/B slot confirmation       |
| (4 patches, nix/klipper-patches)    - Wi-Fi / USB hotplug         |
|        |         |                                                |
|   /dev/pts/N   klipper_mcu (Linux MCU -> LIS2DW12 spidev1.0)      |
|        |                                                          |
|   dsp_bridge (Rust musl, v0.14 <-> 28f60f7e protocol adapter)     |
|        |                                                          |
|   /dev/dsp_debug + /dev/rpmsg0 + KBUF ring buffers                |
+--------|----------------------------------------------------------+
         v
   Stock HiFi4 DSP (dsp0A.bin, unmodified)
```

### Component Highlights

- **`dsp_bridge`** (`dsp_bridge/`): Static ARMv7 musl Rust binary. Owns exclusive access (`flock`) to `/dev/dsp_debug`, `/dev/rpmsg0`, and shared KBUF rings. Keeps RPMsg open (`ReconnectPolicy::Persist`) across Klipper restarts so the vendor RPMsg kernel driver is never torn down mid-session.
- **`kobra-supervisor`** (`dsp_bridge/src/bin/kobra-supervisor.rs`): Static ARMv7 musl process supervisor. Feeds hardware `/dev/watchdog` (16 s timeout), manages service lifecycles independently (UI or Moonraker crashes never stop an active print), detects stalled Klipper sockets (`klipper-unresponsive`), confirms trial A/B slots, manages Wi-Fi (`wpa_supplicant` + `udhcpc`), and serves Moonraker's `supervisord_cli` shim.
- **Portable ARMv7 Runtime** (`nix/runtime-armv7.nix`, `nix/firmware-bundle.nix`): Self-contained Debian Bookworm `armhf` glibc 2.36 + Python 3.11 + `c_helper.so` + `python3-numpy` + `klipper_mcu` + Nginx + `iproute2`, running cleanly on top of the stock Tina Linux 5.4.61 kernel without modifying system libraries.
- **Atelier Dark UI** (`ui/`): Static ARMv7 musl Rust + Slint `SoftwareRenderer` with pre-rasterized fonts (`IBM Plex Sans`, `JetBrains Mono`) and SVGs, zero-copy `Bgra8Pixel` rotated framebuffer blitting (`Rotate90`), `poll()`-driven input (0% CPU idle), and ~4.3 MiB RSS.

---

## 3. Klipper v0.14.0 Compatibility with Stock `dsp0A.bin`

Stock `dsp0A.bin` ships a Klipper `28f60f7e`-era protocol dictionary inherited from an STM32F446 template. `dsp_bridge`'s protocol adapter (`dsp_bridge/src/protocol.rs`) transparently bridges all differences without patching Klipper:

1. **R528 Hardware Dictionary Corrections:**
   - `CLOCK_FREQ`: rewritten from `180000000` to actual **200,000,000 Hz**.
   - `RECEIVE_WINDOW`: set to **192 bytes** (omitted in the stock dictionary), capping Klipper's in-flight burst so a transient retransmit cannot trigger a multi-frame NAK cascade on stock `dsp0A.bin` (whose NAK handler dumps both 4 KiB KBUF rings via `printf`, stalling the DSP ~35–45 ms per frame).
   - `enumerations.pin`: rewritten from 16 pins/port (`PA0..PH15`) to **32 pins/port** (`PA0..PG31`, matching R528 GPIO & GPADC numbering `PB13=45`, `PB14=46`).
   - Removed inapplicable STM32 `RESERVE_PINS_crystal` / `RESERVE_PINS_USB`.
2. **Protocol Translation (`28f60f7e` ↔ `v0.14.0`):**
   - Translates `config` response and `config_stepper` command formats between Klipper `v0.14.0` and the stock DSP firmware without faking unsupported capabilities (`STEPPER_STEP_BOTH_EDGE`, `config_pwm_out`).
3. **TMC2209 UART Reliability:**
   - Rewrites `config_tmcuart` `bit_time` to **14400 baud** (`--tmcuart-baud 14400`, default, 2.8× wider bit interval than Klipper's 40 kbaud) and logs telemetry for `tmcuart_response` replies corrupted by step-IRQ jitter while forwarding them unmodified so Klipper retries immediately (~11 ms instead of `RetryAsyncCommand`'s 0.5 s / 5 s timeout loop). Combined with `nix/klipper-patches/0004-tmc-uart-bitbang-retries.patch` (phase-shifted retries in `tmc_uart.py` and transient comm-error tolerance in `TMCErrorCheck`), real driver faults still shut down immediately while transient bit-bang glitches do not abort long prints.
4. **Retransmit & Ring Framing Safety:**
   - Strips Klipper's leading `0x7e` retransmit sync byte before valid frames (working around stock `dsp0A.bin`'s 64-byte frame length overflow bug) and clamps `ArmBuf` writes to complete valid Klipper frames so a frame is never split mid-payload.
5. **Safe `FIRMWARE_RESTART` After Shutdown / `M112`:**
   - Stock `dsp0A.bin` cannot hot-reset in RAM after entering `shutdown`. When Klipper sends `FIRMWARE_RESTART`, `dsp_bridge` sends DSP emergency stop, cleanly closes RPMsg, and signals `kobra-supervisor` to perform a full SoC reboot so U-Boot reloads a clean DSP state.

For lower-level protocol details, ring buffer layout, and local simulation instructions, see [dsp_bridge/docs/ARCHITECTURE.md](../../dsp_bridge/docs/ARCHITECTURE.md) and [dsp_bridge/docs/KLIPPER_COMPAT.md](../../dsp_bridge/docs/KLIPPER_COMPAT.md).
