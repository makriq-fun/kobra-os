# Kobra OS — Open Klipper Firmware for Anycubic Kobra 2 Pro

**English** | [Русский](README.ru.md)

**Kobra OS** is a reproducible, fully local, open-source firmware stack for the **Anycubic Kobra 2 Pro** (`Trigorilla Spe A V1.0.0`, Allwinner R528, 109 MiB RAM). It runs **Klipper v0.14.0** with four small documented patches, **Moonraker v0.11.0**, **Mainsail v2.19.0**, and a native 60 FPS portrait touchscreen UI (**Atelier Dark**) directly on top of the stock unmodified HiFi4 DSP (`dsp0A.bin`) — with no cloud dependency, no bootloader flashing, A/B USB updates, and instant USB rollback to stock Anycubic firmware.

> [!WARNING]
> **Hardware compatibility & disclaimer**
> Supported and hardware-qualified target: **Anycubic Kobra 2 Pro**, board revision **Trigorilla Spe A V1.0.0** (Allwinner R528), factory firmware **3.1.5**, kernel `5.4.61-ab619`.
> Back up your eMMC before making persistent changes (see [Recovery & eMMC Backup](docs/en/recovery.md)). Use at your own risk.

---

## Atelier Dark — Native Touchscreen UI (`272×480` Portrait)

Static ARMv7 musl Rust + Slint `SoftwareRenderer` running directly on `/dev/fb0` + `/dev/input/event0` (~4.3 MiB RSS, zero X11/Wayland/GPU overhead, bidirectional sync with Mainsail, Russian & English localization).

| Home (Ready) | Heating | Printing | Files & Metadata |
|---|---|---|---|
| ![Home](ui/screenshots/atelier/01_home_ready_ru.png) | ![Heating](ui/screenshots/atelier/03_home_heating_en.png) | ![Printing](ui/screenshots/atelier/02_home_printing_ru.png) | ![Files](ui/screenshots/atelier/04_files_ru.png) |

| Heaters & Presets | Menu | 5×5 Bed Mesh | Network |
|---|---|---|---|
| ![Control](ui/screenshots/atelier/05_control_ru.png) | ![Menu](ui/screenshots/atelier/13_menu_ru.png) | ![Mesh](ui/screenshots/atelier/06_calibrate_mesh_ru.png) | ![WiFi QR](ui/screenshots/atelier/07_system_wifi_ru.png) |

Try the interactive desktop simulator on Linux / NixOS:

```bash
nix run .#ui-atelier
# or launch directly in English:
nix run .#ui-atelier -- --scenario printing --lang en
```

---

## Key Features

- **Upstream Klipper `v0.14.0`** (`c9559fa0`) with four small patches in [`nix/klipper-patches/`](nix/klipper-patches/) (startup clock sync, LIS2DW12 polling interval, accelerometer CSV writer, bit-bang TMC2209 UART retry/tolerance); each file explains why. Hardware quirks otherwise live in our own components. + **Klipper Linux MCU** (`klipper_mcu` for the onboard `LIS2DW12` accelerometer on `spidev1.0` + `python3-numpy` for X-axis Input Shaper calibration).
- **`dsp_bridge`** — static ARMv7 musl Rust transport bridge and Klipper v0.14.0 protocol adapter talking to the stock HiFi4 DSP (`dsp0A.bin`) over RPMsg/KBUF. Translates R528 pin/clock definitions, sets `RECEIVE_WINDOW=192`, tunes TMC2209 UART to 14400 baud, counts and logs TMC register reads corrupted by the DSP software UART while forwarding them verbatim so Klipper retries rapidly (~11 ms), strips Klipper's retransmit sync prefix and clamps ring writes to full frames, and routes `FIRMWARE_RESTART` through a clean SoC reset.
- **`kobra-supervisor`** — static ARMv7 musl supervisor owning the hardware `/dev/watchdog` (16 s), A/B slot boot verification & automatic rollback, independent per-service restarts without interrupting active prints, Wi-Fi (`8723du` + `wpa_supplicant` + `udhcpc`), USB hotplug (`/mnt/exUDISK`), and Moonraker `supervisord_cli` IPC.
- **Full local web interface** — **Moonraker `v0.11.0`** + **Mainsail `v2.19.0`** served over **Nginx `1.22.1`** with zero cloud calls.
- **Safe A/B slots & USB emergency recovery** — Kobra OS slots and user data live on UDISK (`/mnt/UDISK/kobra-os/`); the factory squashfs `/rom`, U-Boot, kernel, and DSP partitions are never modified. Plugging in a FAT32 USB stick with an empty `KOBRA_RECOVERY_STOCK` file boots straight back into stock firmware before any printer service starts.
- **Tight resource budget** — ~98 MiB per A/B slot on UDISK, ~29 MiB free RAM (`MemAvailable`) out of 109 MiB at idle, <10% single-core CPU during active extrusion.
- **Single-flake reproducible build** — `nix flake check` cross-compiles all ARMv7 components and runs QEMU `cortex-a7` smoke tests, Rust tests, protocol simulator tests, and firmware unit tests.

---

## Quick Start

### 1. Build the USB update package (Nix)

```bash
nix flake check -L
nix build .#update-package -o result-update
```

`result-update/` contains `kobra-fw-update.tar.gz`, `kobra-fw-update.sha256`, `installer/`, and `README_USB.txt`.

### 2. First-time installation (from stock 3.1.5)

You can run the minimalist interactive setup wizard (`--dry-run` to preview commands, `--lang en|ru` to choose the language):

```bash
python3 tools/kobra-setup.py
```

It verifies the package, guides you through SSH key setup, eMMC backup, USB preparation, launcher provisioning, and trial boot (and can help build `update.bin` for initial root access).

Or follow the manual steps:

1. **Obtain root SSH access** on stock firmware 3.1.5 and back up eMMC partitions:
   - [Initial Root Access Guide](docs/en/root-access.md)
   - [Recovery & eMMC Backup](docs/en/recovery.md)
2. **Install the recoverable Kobra OS launcher** (in stock mode, via SSH):
   ```sh
   scp -r result-update/installer root@<printer-ip>:/tmp/installer
   ssh root@<printer-ip> 'sh /tmp/installer/kobra-provision.sh /tmp/installer'
   ```
3. **Install Kobra OS from USB**:
   - Copy `kobra-fw-update.tar.gz` and `kobra-fw-update.sha256` to the root of a FAT32 USB drive and create an empty file named `KOBRA_AUTO_UPDATE`.
   - Plug the USB drive into the printer and power it on. The first install verifies SHA-256 checksums, board compatibility, and keeps stock mode enabled by default.
4. **Trial boot & permanent switch**:
   ```sh
   kobra-boot once    # next boot runs Kobra OS once; subsequent boots return to stock
   reboot
   ```
   After verifying Mainsail, Wi-Fi, homing, and USB recovery (`KOBRA_RECOVERY_STOCK`), switch permanently:
   ```sh
   kobra-boot kobra
   ```

For updates, Input Shaper calibration, diagnostics, and full hardware qualification results, see the **[Installation & Operation Guide](docs/en/installation.md)**.

---

## Documentation

| Topic | English | Русский |
|---|---|---|
| Installation, A/B USB updates, Input Shaper & HW qualification | [docs/en/installation.md](docs/en/installation.md) | [docs/ru/installation.md](docs/ru/installation.md) |
| Architecture, DSP bridge & Klipper v0.14.0 compatibility | [docs/en/architecture.md](docs/en/architecture.md) | [docs/ru/architecture.md](docs/ru/architecture.md) |
| USB recovery, eMMC backup, UART & FEL rescue | [docs/en/recovery.md](docs/en/recovery.md) | [docs/ru/recovery.md](docs/ru/recovery.md) |
| Initial root access on stock 3.1.5 & SSH hardening | [docs/en/root-access.md](docs/en/root-access.md) | [docs/ru/root-access.md](docs/ru/root-access.md) |
| `dsp_bridge` development & local simulator | [dsp_bridge/README.md](dsp_bridge/README.md) | [dsp_bridge/docs/ARCHITECTURE.md](dsp_bridge/docs/ARCHITECTURE.md) |
| Atelier Dark UI simulator & design spec | [ui/README.md](ui/README.md) | [ui/README.md](ui/README.md) |
| Deep hardware & reverse-engineering archive | [docs/research/](docs/research/) | [docs/research/](docs/research/) |

---

## Repository Structure

```text
├── flake.nix / flake.lock   # Reproducible ARMv7 cross-build, checks & USB update package
├── nix/                     # Nix derivations (firmware bundle, Debian armhf runtime, UI)
├── dsp_bridge/              # Rust DSP bridge, Klipper v0.14.0 adapter, kobra-supervisor & simulator
├── ui/                      # Atelier Dark portrait (272×480) Rust + Slint touchscreen UI
├── firmware/                # Klipper/Moonraker/Nginx configs, A/B boot/update scripts, eMMC & tests
├── tools/                   # Source-only root bootstrap tools, SWU decryptor, DSP extractor & Ghidra scripts
├── docs/
│   ├── en/                  # English user & developer documentation
│   ├── ru/                  # Russian user & developer documentation
│   └── research/            # Original research reports & hardware metadata dumps (DTS, kconfig, cfg)
├── LICENSE                  # GNU GPL-3.0-or-later
├── README.md                # English overview
└── README.ru.md             # Russian overview
```

---

## License & Third-Party Notices

This project is licensed under the **GNU General Public License v3.0 or later** ([LICENSE](LICENSE)).

- Bundled UI fonts (`IBM Plex Sans` and `JetBrains Mono` in `ui/assets/fonts/`) are licensed under the **SIL Open Font License 1.1**.
- Upstream components built by the Nix flake — **Klipper** (GPL-3.0), **Moonraker** (GPL-3.0), **Mainsail** (GPL-3.0), **Nginx** (BSD-2-Clause), and **Slint** — remain under their respective licenses.
