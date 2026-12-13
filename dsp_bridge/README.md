# `dsp_bridge` & Autonomous Klipper v0.14.0 Stack

Static ARMv7 musl Rust transport bridge, Klipper `v0.14.0` protocol adapter, and `kobra-supervisor` connecting upstream **Klipper `v0.14.0`** (plus the small patches in `nix/klipper-patches/`) to the stock HiFi4 DSP (`dsp0A.bin`, Klipper `28f60f7e`) on the Anycubic Kobra 2 Pro (`Trigorilla Spe A V1.0.0`, Allwinner R528).

See full documentation: [English Architecture Guide](../docs/en/architecture.md) | [Русское руководство](../docs/ru/architecture.md).

## Build & Check (from repository root)

```sh
nix flake check -L
nix develop -c bash -c 'cd dsp_bridge && cargo test --locked'
nix build .#firmware-bundle -o result-bundle
nix build .#update-package -o result-update
```

`nix flake check` builds `dsp_bridge` and `kobra-supervisor` (host + static ARMv7 musl via `ld.lld`), builds the portable ARMv7 Python 3.11 runtime (Debian Bookworm `armhf`, `c_helper.so`, `klipper_mcu`, `nginx`, `iproute2`), runs QEMU `cortex-a7` smoke checks, protocol simulator tests, and `firmware/` unit tests.

## Local Full-Stack Simulator

```sh
bridge=$(nix build .#dsp-bridge-host --no-link --print-out-paths)
nix develop -c python3 dsp_bridge/scripts/verify_full_stack.py \
    --local --bridge "$bridge/bin/dsp_bridge" \
    --klipper /path/to/klipper --moonraker /path/to/moonraker --mainsail /path/to/mainsail
```

Manual protocol debugging (using the bundled DSP dictionary fixture):

```sh
python3 dsp_bridge/scripts/fake_dsp.py /tmp/dsp.sock dsp_bridge/fixtures/dsp_dictionary.zlib --full-hw
dsp_bridge simulate /tmp/dsp.sock --compat v14-r528
dsp_bridge sim-probe /tmp/dsp.sock
```

## One-Shot Hardware Qualification (Host CLI)

With SSH access in stock mode (`export KOBRA_HOST=<printer-ip> KOBRA_SSH_KEY=~/.ssh/kobra_ed25519`):

```sh
python3 firmware/kobra-ctl.py deploy --bundle result-bundle
python3 firmware/run-passive-qual.py --hold 60 --limit 420
```

## Technical Docs

- [Architecture (RU)](docs/ARCHITECTURE.md) / [Architecture Overview (EN)](../docs/en/architecture.md)
- [Klipper v0.14.0 Compatibility (RU)](docs/KLIPPER_COMPAT.md)
- [Hardware Validation Report (RU)](docs/TEST_REPORT.md)
- [Hardware Test Plan (RU)](docs/HW_TEST_PLAN.md)
- [Recovery (EN)](../docs/en/recovery.md) / [Восстановление (RU)](../docs/ru/recovery.md)

Licensed under **GPL-3.0-or-later** ([LICENSE](../LICENSE)).
