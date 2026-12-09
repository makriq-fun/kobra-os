# Root Bootstrap Tools (Stock 3.1.5)

Source-only utilities for obtaining initial root access on stock Anycubic Kobra 2 Pro (`Trigorilla Spe A V1.0.0`, firmware `3.1.5`) without flashing firmware or modifying `/etc/rc.local`.

- `build_update_bin.py` — packs a payload directory into an encrypted Anycubic `update.bin`.
- `rootshell.c` — minimal temporary TCP shell server (port 2323); cross-compile statically for ARMv7 before packaging.
- `payload/` — initial `S99swupdate_autorun` bootstrap + stock backup.
- `marker_payload/` — non-destructive marker test (`ZIP_SLIP_OK.txt` written back to the USB drive).
- `hardened_S99swupdate_autorun` — post-setup init script that starts key-only Dropbear on port 22 (`-R -s`) and closes port 2323.

See the full guides:
- English: [docs/en/root-access.md](../../docs/en/root-access.md)
- Русский: [docs/ru/root-access.md](../../docs/ru/root-access.md)
