# Anycubic Kobra 2 Pro / Trigorilla Spe A — root research

Main report: [REPORT.md](REPORT.md)

Architecture / DSP / Klipper research: [ARCHITECTURE_REPORT.md](ARCHITECTURE_REPORT.md)

Current firmware work: [safe experimentation report](safe-firmware/REPORT.md) and
[eMMC backup and recovery](safe-firmware/RESTORE.md). See the
[one-shot network trial](safe-firmware/PILOT.md) for the on-device procedure.

[DSP bridge and autonomous Klipper/Moonraker/Mainsail firmware stack](dsp_bridge/README.md)

[Native Touch UI — Atelier Dark (Rust + Slint, 272×480 portrait)](ui/README.md)

```bash
nix run .#ui-atelier
```

## Kobra OS v1.0.0 — Autonomous Open Firmware Stack

Reproducible single-flake Nix build (`flake.nix` at repository root) for **Anycubic Kobra 2 Pro** (`Trigorilla Spe A V1.0.0`, Allwinner R528, 109 MiB RAM, stock unmodified HiFi4 DSP `dsp0A.bin`):

- **`dsp_bridge`** — static ARMv7 musl Rust transport bridge and Klipper `v0.14.0` protocol adapter. It translates R528 commands, configures TMC2209 at 9000 baud and routes `FIRMWARE_RESTART` through a full SoC reset.
- **`kobra-supervisor`** — static ARMv7 musl autonomous supervisor owning `/dev/watchdog` (16 s), boot health confirmation & A/B slot promotion, independent per-service restart without interrupting prints, Wi-Fi (`8723du` + `wpa_supplicant` + `udhcpc`), USB hotplug (`/mnt/exUDISK`), and Moonraker `supervisord_cli` IPC
- **Atelier Dark** (`kobra-ui-atelier`) — static ARMv7 musl Rust + Slint `SoftwareRenderer` portrait (`272×480`) dark-theme touchscreen UI on `/dev/fb0` + `/dev/input/event0` (~4.6 MiB RSS, 64 px tactile dock + horizontal swipe navigation, PWM6 backlight, PWM4 buzzer, 2-way Mainsail sync, full local offline control)
- Unmodified upstream **Klipper `v0.14.0`** (`c9559fa0`) + **Klipper Linux MCU** (`klipper_mcu` for onboard `LIS2DW12` on `spidev1.0` + `python3-numpy`) + **Moonraker `v0.11.0`** (`985c1d0b`) + **Mainsail `v2.19.0`** + **Nginx `1.22.1`**
- **Persistent boot and A/B USB updates** — a launcher in the writable Linux overlay checks USB recovery markers before starting the custom stack. Release slots and user data live separately on UDISK. Installation, recovery and hardware qualification are documented in [Kobra OS operation](safe-firmware/KOBRA-OS.md).

Quick build, check, and USB update package:

```bash
nix flake check -L
nix build .#firmware-bundle -o result-bundle
nix build .#update-package -o result-update   # produces kobra-fw-update.tar.gz + .sha256 + README_USB.txt
```

## Repository scope

Committed: reports, decompilation artifacts, exploit sources, payloads, recovery package, proofs, notes and tooling.

Not committed (large local inputs):

- `firmware/` — factory images and extracted rootfs (~1.5 GB);
- `repos/` — upstream community repositories (~670 MB);
- `backups/` — local eMMC/rootfs backups.

The private SSH key is intentionally not committed. Generate a new key, add its `.pub` to `/root/.ssh/authorized_keys` on the printer, and connect with `ssh -i`. Dropbear host keys in the recovery package are test artifacts; `dropbear -R` regenerates them if missing.

## Key artifacts

- `exploit/update_marker.bin` — non-destructive marker test (writes only `ZIP_SLIP_OK.txt` to the USB).
- `exploit/update.bin` — first USB payload (9,840 bytes, root shell on 2323; does not flash firmware).
- `exploit/recovery_update.bin` — recovery payload (2,780,736 bytes): root shell + dropbear + SSH key.
- `exploit/payload/etc/init.d/S99swupdate_autorun` — first 423-byte bootstrap; stock `/etc/rc.local` untouched.
- `exploit/payload/opt/bin/rootshell` — static ARM shell server.
- `recovery_payload/` — recovery S99 (1,236 bytes), `opt/sbin/dropbear`, glibc 2.27 libs, host keys. The package ships no `authorized_keys`: dropbear runs with `-s`, so add your own public key to `/root/.ssh/authorized_keys` on the printer first.
- `hardened_S99swupdate_autorun` — hardened S99 (1,243 bytes): dropbear only, no rootshell autostart.
- `dropbear_pkg.tar.gz` — dropbear + glibc 2.27 package.
- `exploit/update_rc_local.bin` — older, riskier variant that replaces `/etc/rc.local`.
- `exploit/build_update_bin.py` — builds the encrypted `update.bin`.
- `exploit/rootshell.c` — source of the static shell server.
- `artifacts/proof/` — decompiled functions, logs, extracted files, `recovery_session.txt`, `hardening_session.txt`.
- `firmware/K2P_3.1.5/rootfs-pristine` — clean extracted rootfs 3.1.5.
- `firmware/K2P_3.1.5/rootfs-ext` — test rootfs with extracted payload.

## Reproduction

Build marker (safe first test):

```bash
cd exploit
./build_update_bin.py marker_payload update_marker.bin "../"
```

Build payload:

```bash
cd exploit
./build_update_bin.py payload update.bin
sha256sum update.bin
```

Decrypt/extract a factory image (3.1.5):

```bash
cd ../firmware
tail -c +33 incoming/AC104_K2Pro_1.1.0_3.1.5_update.zip > /tmp/body.enc
openssl enc -d -aes-256-cbc -nopad \
  -K 78B6A614B6B6E361DC84D705B7FDDA33C967DDF2970A689F8156F78EFE0B1FCE \
  -iv 54E37626B9A699403064111F77858049 \
  -in /tmp/body.enc -out /tmp/update.raw
# strip trailing non-ZIP bytes, then unzip update/update.swu, cpio, unsquashfs rootfs
```

The report contains the exact isolated QEMU/GDB harness commands. The final payload does not modify `/etc/rc.local`; the stock app startup path stays intact. It was run on the real printer with the owner's approval; repeat only with approval and run `sync` after changes to the overlay.

## Status

- 2026-11-27: payload applied via USB; root shell on 2323 confirmed (`uid=0`).
- Recovery payload restored access and installed dropbear; SSH ed25519 key auth works.
- Persistence proven by a clean reboot without USB: 22 up, app UI up, tinatest on 8887/8888, 2323 closed, ~54 s with hardened S99.
- `2323` is closed: hardened S99 starts dropbear only; the rootshell binary is kept for manual emergency use.
- `/etc/rc.local` and the stock `S99` backup are untouched.

## Result

Zip Slip in the 3.1.5 `update_firmware.zip` extractor writes arbitrary files as root. The payload appends a root-shell bootstrap to `/etc/init.d/S99swupdate_autorun` and installs `/opt/bin/rootshell`; stock `/etc/rc.local` is untouched. No SWUpdate signature bypass and no firmware flash.

Live status (192.168.3.45): dropbear key-only on 22; `/app/app` runs but has no local TCP API; 8887/8888 belong to `tinatest`; app uses UDP 45783 and outbound cloud; 2323 closed. Recovery artifact: `exploit/recovery_update.bin` (rootshell + dropbear + key).
