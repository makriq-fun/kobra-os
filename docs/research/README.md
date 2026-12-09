# Research Archive / Архив исследования

Historical reverse-engineering reports, validation logs, and non-proprietary hardware metadata collected during the development of Kobra OS on **Anycubic Kobra 2 Pro** (`Trigorilla Spe A V1.0.0`, Allwinner R528, stock firmware `3.1.5`).

For up-to-date user and developer documentation, see:
- **English:** [docs/en/installation.md](../en/installation.md), [architecture.md](../en/architecture.md), [recovery.md](../en/recovery.md), [root-access.md](../en/root-access.md)
- **Русский:** [docs/ru/installation.md](../ru/installation.md), [architecture.md](../ru/architecture.md), [recovery.md](../ru/recovery.md), [root-access.md](../ru/root-access.md)

## Contents

- [ARCHITECTURE_REPORT.md](ARCHITECTURE_REPORT.md) — Hardware, Linux kernel, DSP, and Klipper architecture analysis.
- [DSP_BRIDGE_REPORT.md](DSP_BRIDGE_REPORT.md) — Early `dsp_bridge` transport prototype report.
- [REPORT.md](REPORT.md) — Original stock 3.1.5 Zip-Slip root research report.
- [VERIFICATION.md](VERIFICATION.md) — Verification records.
- [SAFE_EXPERIMENT_REPORT.md](SAFE_EXPERIMENT_REPORT.md) — Safe one-shot hardware experimentation & backup report.
- [PILOT.md](PILOT.md) — One-shot network rescue pilot procedure.
- [hardware-dumps/](hardware-dumps/) — Device tree (`k2pro.dts`), kernel config (`kconfig.gz`), stock `printer.cfg` snapshots, and system diagnostics (with SSH banners and proprietary binary string dumps removed).
