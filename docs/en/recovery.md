# Backup & Recovery Guide

**English** | [Русский](../ru/recovery.md) | [← Back to README](../../README.md)

Kobra OS provides three independent layers of recovery:
1. **USB emergency markers** (zero disassembly, no network required — works whenever the Kobra OS launcher is installed).
2. **eMMC backups & verification** (`firmware/emmc.py`).
3. **Hardware UART & FEL recovery** (if `/etc/rc.local` or `/overlay` is broken without network access).

---

## 1. USB Emergency Recovery (No Disassembly)

When the Kobra OS launcher is installed in `/overlay`:

| Empty file on FAT32 USB root | Effect at power-on |
|---|---|
| `KOBRA_RECOVERY_STOCK` | Boots directly into stock Anycubic firmware before checking slots or starting printer services (3 short beeps). |
| `KOBRA_UNINSTALL` | Restores factory `/etc/rc.local` from `/rom` and boots stock firmware while preserving `/mnt/UDISK/kobra-os/data`. |

- Remove the marker file from the USB drive before booting Kobra OS again.
- If SSH is reachable, you can also run `kobra-boot stock`, `kobra-boot rollback`, or `kobra-boot uninstall`.

---

## 2. eMMC Backup & Verification

Take a verified backup **outside the Git repository** before making persistent modifications.

### Live Capture (over SSH in stock mode)

```sh
bundle="$HOME/kobra-backups/emmc-$(date +%Y%m%d-%H%M%S)"
private_dir="$HOME/kobra-backups/verify-$(date +%Y%m%d-%H%M%S)"
python3 firmware/emmc.py capture kobra "$bundle" --ssh-config "$HOME/.ssh/config"
(umask 077; python3 firmware/emmc.py verify "$bundle" --scratch "$private_dir" \
  --allow-private-extract)
```

- `capture` backs up MBR/GPT, boot0/boot1, boot/env/rootfs/DSP/overlay/private partitions, and SHA-256 manifests.
- `verify` validates partition geometry, SHA-256 digests, SquashFS integrity, and ext4 filesystem consistency locally.
- Keep `user`, `private`, and `rootfs_data` backups private (`chmod 700`): they contain Wi-Fi credentials, cloud certificates, and SSH keys.
- In rescue mode (when `rootfs_data` and `user` are read-only), pass `--offline` to capture clean offline filesystem images.

---

## 3. Hardware Recovery (UART & FEL)

If stock `/app/app` fails to start (for example, after a broken `/etc/rc.local`), **Wi-Fi will not come up** because `/app/app` is responsible for launching `wpa_supplicant` and `udhcpc`. In addition, the stock `update.bin` unpacker lives inside `/app/app`, and USB ports default to host-only (`usb_port_type = 1`). In this state, the two working recovery channels are **UART** and **FEL BootROM**.

### Plan A: UART Console (Minimal, No Soldering)

- **Hardware needed:** any 3.3 V USB-UART adapter (CH340 / CP2102 / FT232) and 3 Dupont wires.
- **Board header:** remove the mainboard compartment cover (4 screws + clips). The board exposes an unpopulated 1×4 UART pad row (`GND`, `TX`, `RX`, `5V`). Dupont male pins or pogo pins fit frictionally without soldering.
  - **Never connect the 5V/VCC pin** — connect only `GND`, `TX → RX`, `RX → TX` with the adapter set to **3.3 V**.
  - Identify `GND` with a multimeter against chassis ground; swapping `TX`/`RX` is harmless if no output appears.
- **Console settings:** `115200 8N1` (e.g., `tio -b 115200 /dev/ttyUSB0`).
  - Wait 30–90 s after power-on (`loglevel=0` hides kernel boot messages), then press **Enter** to activate `ttyS0::askfirst:/bin/login`.
- **Login note (`root` / `toor`):**
  - On a **pristine stock image** (2.3.9 / 3.0.5 / 3.1.5), the factory `root` password in `/etc/shadow` is unknown — use **Plan B (FEL)** below.
  - If `root_access` from the community `kobra2-fw-tools` guide was previously applied, the serial root login is typically `root` / `toor`.
- **Restore stock boot from shell:**
  ```sh
  cp /rom/etc/rc.local /etc/rc.local
  chmod 755 /etc/rc.local
  sync
  reboot
  ```
  *(Last-resort full overlay reset — wipes SSH keys and overlay edits: `fw_setenv parts_clean rootfs_data && reboot`.)*

### Plan B: Allwinner FEL + U-Boot (Works on Any Password State)

1. Power off the printer and open access to the mainboard.
2. Locate the FEL test via near resistor **R52** next to the Samsung eMMC (`KLM8G1GETF`) and bridge it to the adjacent **GND** pad with tweezers while powering on (**avoid touching nearby 3.3 V pads**). The R528 BootROM enters FEL USB device mode.
3. Connect the host PC to the front OTG USB-A port using a **USB-A to USB-A cable with VBUS (5V) disconnected / power-blocker** to prevent back-powering.
4. Load an unlocked U-Boot (such as `uboot239.bin` from community `kobra2-fw-tools`) into RAM via `xfel`:
   ```sh
   xfel ddr t113-s3
   xfel write 0x43000000 uboot239.bin
   xfel exec 0x43000b50
   ```
   Hold `s` on the UART console (`115200`) to enter the U-Boot prompt.
5. Boot into a passwordless root shell (do **not** `saveenv`):
   ```text
   setenv init /bin/sh
   run setargs_mmc boot_dsp0 boot_normal
   ```
   Then remove or restore `/overlay/upper/etc/rc.local`, run `sync`, and `reboot`. From U-Boot you can also expose eMMC via `ums` or `fastboot` to restore individual partitions from your backup if needed.
