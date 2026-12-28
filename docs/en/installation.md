# Installation, Updates & Operation — Kobra OS

**English** | [Русский](../ru/installation.md) | [← Back to README](../../README.md)

Supported hardware revision: **Anycubic Kobra 2 Pro**, board **Trigorilla Spe A V1.0.0** (Allwinner R528), factory firmware **3.1.5**, Tina Linux kernel `5.4.61-ab619`. During installation, the installer verifies R528 device nodes, kernel version, and the hash of the factory application in `/rom`.

---

## 1. Prerequisites

1. A working **eMMC backup** taken before making persistent changes (see [Recovery & eMMC Backup](recovery.md)).
2. **Root SSH access** to the printer in stock mode (see [Initial Root Access](root-access.md)).
3. The Kobra OS USB update package built from this repository:
   ```bash
   nix flake check -L
   nix build .#update-package -o result-update
   ```
   This produces `result-update/kobra-fw-update.tar.gz`, `result-update/kobra-fw-update.sha256`, `result-update/installer/`, and `result-update/README_USB.txt`.

---

## 2. First-Time Installation

### Using the interactive setup wizard (recommended)

Run the minimalist setup wizard on your computer (uses Python 3 stdlib only):

```bash
python3 tools/kobra-setup.py
# preview commands without making changes:
python3 tools/kobra-setup.py --dry-run
```

The wizard displays a live status overview and lets you run the full guided flow or jump to any step:
- SSH key setup and connection check (`ed25519`, verifies kernel and factory `/rom/app/app` SHA-256, checks that temporary port `2323` is closed);
- firmware package discovery and SHA-256 verification (`kobra-fw-update.tar.gz`, `installer/`);
- verified eMMC backup stored outside the Git repository;
- atomic USB flash drive preparation (`KOBRA_AUTO_UPDATE`, `KOBRA_RECOVERY_STOCK`, or `KOBRA_UNINSTALL`);
- launcher provisioning (checks Moonraker to refuse running during active/paused prints), `kobra-boot once` trial boot, and confirmed switch to persistent `kobra-boot kobra`;
- building `update.bin` for initial root access on stock 3.1.5 (safe marker test or bootstrap).

### Manual steps

1. **Prepare a FAT32 USB flash drive:** copy `kobra-fw-update.tar.gz` and `kobra-fw-update.sha256` to the root of the drive and create an empty file named `KOBRA_AUTO_UPDATE`.
2. **Provision the recoverable Kobra OS launcher** while in stock mode over SSH:
   ```sh
   scp -r result-update/installer root@<printer-ip>:/tmp/installer
   ssh root@<printer-ip> 'sh /tmp/installer/kobra-provision.sh /tmp/installer'
   ```
   The launcher lives in the writable Linux overlay (`/overlay`); the factory boot script remains untouched in `/rom`.
3. **Stage the first Kobra OS slot:** insert the USB drive and power on the printer. The launcher verifies the archive SHA-256, board compatibility, and installed file manifests. The initial installation keeps stock mode active.
4. **Trial boot:**
   ```sh
   kobra-boot once
   reboot
   ```
   The trial flag is consumed before launching Kobra OS, so the next power cycle automatically returns to stock firmware.
5. **Verify emergency USB recovery** (create `KOBRA_RECOVERY_STOCK` on a FAT32 USB drive and confirm stock boot works) and verify Mainsail, Wi-Fi, homing, and sensors.
6. **Switch to persistent mode:**
   ```sh
   kobra-boot kobra
   ```

### Power-off & A/B Trial Semantics
- The physical power switch is the normal way to power off the printer. On a confirmed slot, normal power-off does not increment boot-failure counters.
- A newly installed trial slot gets **two attempts** to reach Klipper + Moonraker readiness. Powering off during an unconfirmed trial consumes an attempt; on automatic rollback, user data remains accessible to the previous slot.

---

## 3. Updates & Rollback

Always update on an idle printer (not printing).

- **From Atelier UI:** copy `kobra-fw-update.tar.gz` and `kobra-fw-update.sha256` to the root of a FAT32 / exFAT / ext4 USB drive, insert it, and tap **Menu → System → Update**.
- **Offline at power-on:** add an empty `KOBRA_AUTO_UPDATE` file alongside the archive and checksum, then power on. The same archive SHA-256 will not be re-applied after a rollback even if the marker remains.
- **How A/B slots work:** updates unpack to an isolated staging directory, verify manifests, write to eMMC, and activate the inactive slot as a trial. Once Klipper and Moonraker report ready, `kobra-supervisor` confirms the slot. The previous slot stays available via `kobra-boot rollback`.
- **Persistent user data:** printer configuration, bed mesh, Wi-Fi credentials, G-code files, print history, and Atelier settings are stored separately in `/mnt/UDISK/kobra-os/data`.

### Emergency USB Recovery
- Create an empty file `KOBRA_RECOVERY_STOCK` on a FAT32 USB drive, plug it into the powered-off printer, and power on. The check runs before slot validation, before printer services, and without networking, booting directly into stock firmware.
- Create an empty file `KOBRA_UNINSTALL` to additionally restore `/etc/rc.local` from `/rom` while preserving `/mnt/UDISK/kobra-os/data`.
- Over SSH: `kobra-boot stock` and `kobra-boot uninstall`.
- Remove recovery marker files from the USB drive before subsequent Kobra OS boots.

---

## 4. Diagnostics

- `kobra-boot status` — shows active/backup slots, boot mode, and running services.
- `/tmp/kobra-boot.log` — boot decision reason and USB check result for the current boot.
- `/mnt/UDISK/kobra-os/data/logs/` — logs for supervisor, Klipper, Moonraker, and `dsp_bridge`.
- `/mnt/UDISK/kobra-os/data/cache/previews/` — rendered G-code previews (at most 400 PNG files, usually 2–4 MiB, about 12 MiB at worst). Safe to delete: the UI renders them again.
- `/tmp/kobra-klipper/atelier-perf.json` — Atelier UI frame count and render time metrics.
- `nix run .#ui-atelier` — run the Atelier Dark desktop simulator on a host PC.

---

## 5. X-Axis Input Shaper Calibration

With an empty build plate and heaters off, launch **Menu → Shaper → Measure X+Y** in Atelier or run via the Mainsail console:

```gcode
G28
TEST_RESONANCES AXIS=X FREQ_END=85 HZ_PER_SEC=2 OUTPUT=raw_data NAME=atelier-x
M84
```

Klipper records accelerometer data to `/tmp/raw_data_x_atelier-x.csv`. Fitting requires ~42 MiB of free RAM, so pause Moonraker during calculation over SSH:

```sh
(
    slot=$(cat /tmp/kobra-klipper/boot-slot)
    firmware=/mnt/UDISK/kobra-os/slots/$slot
    ctl=$firmware/bin/shims/supervisorctl
    trap '"$ctl" start moonraker' EXIT
    "$ctl" stop moonraker
    "$firmware/bin/python-armhf" "$firmware/bin/fit-x-shaper.py" \
        /tmp/raw_data_x_atelier-x.csv --square-corner-velocity 8
)
```

Copy the reported `shaper_type_x` and `shaper_freq_x` into `[input_shaper]` in Mainsail, save, and restart Klipper. Pass your custom `--square-corner-velocity` if changed in `[printer]`. The Y axis uses the factory resonance profile (`62 Hz`).

---

## 6. Hardware Qualification Summary (2026-12-04)

Verified on physical **Anycubic Kobra 2 Pro** (`Trigorilla Spe A V1.0.0`, stock `dsp0A.bin`):

| Test Scenario | Verified Result |
|---|---|
| Forced USB rollback | With `once` boot queued, `KOBRA_RECOVERY_STOCK` booted `/app/app` cleanly (`usb-recovery-stock`) without starting Kobra OS supervisor. |
| Power-on USB A/B update | Archive verified via SHA-256, slot B activated while slot A stayed as backup; ready in **24.6 s**; `printer.cfg` and `atelier.json` hashes preserved. |
| Wi-Fi, Mainsail & display | `RTL8723DU` brought up `wlan0`, imported saved Wi-Fi profile, Moonraker reached `ready`, Nginx served Mainsail, Atelier showed IP. |
| Memory & CPU budget | Slot size **98.3 MiB**; idle free RAM **29.0–29.1 MiB / 108.9 MiB**; Atelier RSS **4.2–4.3 MiB**. Active print CPU (single core): supervisor `0.4%`, bridge `1.0%`, Klipper `2.6%`, Moonraker `3.4%`, Atelier `1.5%`. |
| UI rendering | Idle `0.6 FPS`; active touch window 139 frames / 5 s, average render time **3.29 ms**. |
| Sensors & TMC2209 | `LIS2DW12` responded over `spidev1.0`; all 4 TMC2209 drivers answered `DUMP_TMC ... REGISTER=GSTAT`. |
| Physical print & fault isolation | 20×20×2 mm PETG test print completed in **448.8 s** (with heatup + 5×5 bed mesh, `bytes_invalid=0`, `print_stall=0`, 0 kernel oops). Killing Atelier (`SIGKILL`) or dropping Wi-Fi for 11 s mid-print did not interrupt Klipper; supervisor auto-restarted Atelier and Wi-Fi reconnected. |
| Hardware watchdog & Klipper stall | `SIGSTOP` on supervisor triggered hardware `/dev/watchdog` SoC reboot; `SIGSTOP` on Klipper triggered `klipper-unresponsive` clean reboot and recovery. |
| High-speed motion & X shaper | 24 X/Y passes verified at **500 mm/s** / **15,000 mm/s²** (returned to 10,000 mm/s² working default); X resonance calibration fitted `mzv @ 69.2 Hz`. |
| Cold power-off & rollback | Corrupted trial slot A automatically rolled back to slot B across a hard power toggle with all user configs, mesh, Wi-Fi, and G-code intact. |
