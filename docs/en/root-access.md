# Initial Root Access on Stock Firmware 3.1.5

**English** | [Русский](../ru/root-access.md) | [← Back to README](../../README.md)

> [!CAUTION]
> Perform these steps only on a printer you own, on a trusted local network, and close the temporary port `2323` immediately after configuring key-only SSH. This repository intentionally ships **source code only** — no prebuilt `.bin` payloads, no Dropbear binaries, and no SSH keys.

---

## 1. How It Works

The factory 3.1.5 updater inside `/app/app` decrypts `/mnt/exUDISK/update.bin` (32-byte header + AES-256-CBC ZIP body) and extracts ZIP entries into `/mnt/UDISK` without sanitizing `../` path traversal (Zip Slip).

The bootstrap payload in `tools/root-access/` writes only to the writable Linux overlay (`/overlay`) without touching `/etc/rc.local`, U-Boot, kernel, or `/rom`:
- installs a temporary root shell bootstrap in `/etc/init.d/S99swupdate_autorun`;
- leaves `/etc/rc.local` and the stock application startup intact.

---

## 2. Optional Safe Marker Test (Read-Only on Printer)

Verify that your printer processes `update.bin` without writing anything to the system:

```bash
cd tools/root-access
./build_update_bin.py marker_payload update_marker.bin "../"
```

Copy `update_marker.bin` as `update.bin` to a FAT32 USB drive and insert it into the running printer. If successful, `ZIP_SLIP_OK.txt` appears on the USB drive.

---

## 3. Build the Bootstrap Payload

1. Cross-compile `tools/root-access/rootshell.c` as a static ARMv7 binary into `tools/root-access/payload/opt/bin/rootshell` (e.g., with `arm-linux-gnueabihf-gcc -static -O2` or `zig cc -target arm-linux-musleabihf -static`).
2. Build `update.bin`:
   ```bash
   cd tools/root-access
   ./build_update_bin.py payload update.bin
   ```
3. Copy `update.bin` to a FAT32 USB drive, insert it into the running printer, wait for processing, remove the USB drive, and reboot the printer.
4. Connect briefly to the temporary root shell on port `2323`:
   ```bash
   nc <printer-ip> 2323
   ```

---

## 4. Install Key-Only SSH & Harden Immediately

1. Generate your own SSH key pair on your workstation (never commit private keys):
   ```bash
   ssh-keygen -t ed25519 -f ~/.ssh/kobra_ed25519
   ```
2. Install Dropbear (built for ARMv7 with `dropbear -R -s -p 22` — `-R` generates unique host keys on first boot, `-s` disables password logins) into `/opt/sbin/dropbear` and add your `~/.ssh/kobra_ed25519.pub` to `/root/.ssh/authorized_keys` (`chmod 700 /root/.ssh && chmod 600 /root/.ssh/authorized_keys`).
3. Replace `/etc/init.d/S99swupdate_autorun` with `tools/root-access/hardened_S99swupdate_autorun`, which starts **only** key-only Dropbear on port 22 and removes the unauthenticated port `2323` listener.
4. Verify `sh -n /etc/init.d/S99swupdate_autorun`, run `sync && reboot`, and confirm:
   - `ssh -i ~/.ssh/kobra_ed25519 root@<printer-ip>` works;
   - port `2323` is closed.

Once hardened SSH is working, proceed to [eMMC Backup](recovery.md#2-emmc-backup--verification) and [Kobra OS Installation](installation.md).

For full technical details of the original 3.1.5 Zip-Slip analysis, see [docs/research/REPORT.md](../research/REPORT.md).
