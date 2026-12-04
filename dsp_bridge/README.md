# dsp_bridge & автономный стек Klipper v0.14.0

Статический ARMv7 транспортный мост и протокольный адаптер между **немодифицированным Klipper `v0.14.0`** и **заводским DSP HiFi4 (`dsp0A.bin`, Klipper `28f60f7e`)** на Anycubic Kobra 2 Pro (`Trigorilla Spe A V1.0.0`, Allwinner R528, 109 MiB RAM), объединённый в воспроизводимую сборку корневого [`flake.nix`](../flake.nix) вместе с **Moonraker `v0.11.0`**, **Mainsail `v2.19.0`** и **Nginx `1.22.1`**.

## Сборка и проверка (из корня репозитория)

```sh
nix flake check -L
nix develop -c bash -c 'cd dsp_bridge && cargo test --locked'
nix build .#firmware-bundle -o result-bundle
```

`nix flake check` собирает `dsp_bridge` (host + статический ARMv7 musl через `ld.lld`), собирает переносимый ARMv7 Python 3.11 runtime (Debian Bookworm `armhf`, PIE-лаунчер `python3.11`, `c_helper.so`, `streaming_form_data._parser`, `nginx`, `iproute2`), проверяет все компоненты в `qemu-arm -cpu cortex-a7`, прогоняет протокольные тесты симулятора и unit-тесты `safe-firmware`.

## Локальный стенд полного стека

```sh
bridge=$(nix build .#dsp-bridge-host --no-link --print-out-paths)
nix develop -c python3 dsp_bridge/scripts/verify_full_stack.py \
    --local --bridge "$bridge/bin/dsp_bridge" \
    --klipper /path/to/klipper --moonraker /path/to/moonraker --mainsail /path/to/mainsail
```

Для ручной отладки протокола:
- `python3 dsp_bridge/scripts/fake_dsp.py SOCKET DICTIONARY --full-hw`
- `dsp_bridge simulate SOCKET --compat v14-r528` (печатает путь PTY для `[mcu] serial:`)
- `dsp_bridge sim-probe SOCKET` (прямой обмен Rust-клиента без PTY)

## Деплой и запуск на принтере (одноразовый режим с аппаратным watchdog)

В штатном режиме (SSH порт `22`, `/etc/rc.local` совпадает с `/rom/etc/rc.local`):

```sh
python3 safe-firmware/kobra-ctl.py deploy --bundle result-bundle
```

Пассивная квалификация полного стека (без движения и нагрева, с 60-секундным удержанием, проверкой перезапусков Klipper/Moonraker, `emergency_stop` и автоматическим возвратом в `stock`):

```sh
python3 safe-firmware/run-passive-qual.py --hold 60 --limit 420
```

Ручная защищённая сессия с доступом к Mainsail по `http://192.168.3.45/`:

```sh
python3 safe-firmware/kobra-ctl.py boot-once --limit 900
python3 safe-firmware/kobra-ctl.py heartbeat --interval 4 &
python3 safe-firmware/kobra-ctl.py stack-start
python3 safe-firmware/kobra-ctl.py stack-status
# ... по окончании работы:
python3 safe-firmware/kobra-ctl.py restore-stock
```

## Документация

- [Архитектура транспорта и адаптера](docs/ARCHITECTURE.md)
- [Совместимость Klipper v0.14.0 с заводским DSP](docs/KLIPPER_COMPAT.md)
- [Отчёт о проверках и замерах на железе](docs/TEST_REPORT.md)
- [План аппаратных испытаний](docs/HW_TEST_PLAN.md)
- [Восстановление](docs/RECOVERY.md)

GPL-3.0-or-later.
