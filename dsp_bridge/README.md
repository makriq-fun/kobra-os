# dsp_bridge

Транспортный мост между заводской прошивкой DSP HiFi4 (Klipper MCU) на
Anycubic Kobra 2 Pro / Trigorilla Spe A V1.0.0 и оригинальным Klipper-host.

**Статус:** прототип. Изолированные тесты и кросс-сборка пройдены. Живой
низкоуровневый обмен с DSP ещё не подтверждён: принтер выведен из строя
тестовым режимом без Wi-Fi и ожидает физического восстановления. Подробности —
[`docs/TEST_REPORT.md`](docs/TEST_REPORT.md) и
[`docs/RECOVERY.md`](docs/RECOVERY.md).

## Что делает

```
Klipper host
   │  /dev/pts/N  (serial)
   ▼
dsp_bridge
   ├─ PTY master              (pty.rs)
   ├─ ArmBuf/DspBuf rings     (ring.rs, kbuf.rs)
   ├─ /dev/dsp_debug          (share.rs)
   └─ rpmsg "msgbox_demo"     (rpmsg.rs)
   ▼
заводской DSP (Klipper MCU), без перепрошивки
```

Мост не патчит Klipper: host видит обычный последовательный порт. Байты
перекладываются в разделяемые кольца DSP, doorbell — 4-байтовый rpmsg.

## Сборка

Требуется Nix с flakes.

```bash
nix build .#armv7          # статический ARMv7 musl бинарник
file result/bin/dsp_bridge
```

Хостовые тесты:

```bash
nix develop
cargo test
```

`nix build .#armv7` использует официальный Rust 1.99.1 и официальный
`rust-std` для `armv7-unknown-linux-musleabihf`; линковка — `ld.lld`,
`-C link-self-contained=yes`. Итог — статический ELF без зависимости от
glibc 2.23 заводского rootfs.

## Команды

```bash
dsp_bridge selftest                    # проверка ring/CRC/PTY на самом устройстве
dsp_bridge probe --share-only          # read-only: 0x34-байтовый descriptor
dsp_bridge probe --takeover            # захват DSP, mmap, handshake (только после остановки app)
dsp_bridge lowlevel --takeover         # identify, get_uptime, get_clock, get_config
dsp_bridge bridge --pty-link /tmp/klipper-pty
dsp_bridge bridge --tcp-bind 0.0.0.0:7777   # стенд: сырой поток DSP по TCP
dsp_bridge memdump --share             # дамп share page (если mmap разрешён)
```

Ключевые опции:

| Опция | Назначение |
|---|---|
| `--takeover` | остановить `/app/app` (опасно, см. ниже) |
| `--no-watchdog` | не владеть `/dev/watchdog` |
| `--disarm-on-exit` | magic-close watchdog при штатном выходе |
| `--addr-source info\|kbuf` | какие адреса колец публиковать DSP (по умолчанию `info`, как factory app) |
| `--reconnect-grace-ms` | ждать переподключения Klipper к PTY |
| `--tcp-bind` | тестовый TCP-режим вместо PTY |
| `--log-level` | `error/warn/info/debug/trace` |

## Безопасность

- **Не убивать `/app/app` через SIGTERM.** На этой прошивке это приводит к
  kernel oops в `sunxi_rpmsg_destroy_edp`. Захват DSP — только загрузкой без
  запуска app (флаг в `rc.local`) либо через будущий штатный handover.
- DSP не перепрошивается, ядро/загрузчик/разделы не меняются.
- Нагреватели, двигатели и печать не активируются: для первых тестов
  используется `kinematics: none` и только `identify/get_*`.
- Watchdog: мост забирает `/dev/watchdog` и кормит его; при зависании моста
  плата перезагружается. При потере Klipper мост прекращает обслуживание DSP.
- Один владелец DSP: flock `/tmp/dsp_bridge.lock` + проверка `/app/app`.

## Документация

- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) — транспорт, кольца, handshake, цикл моста.
- [`docs/KLIPPER_COMPAT.md`](docs/KLIPPER_COMPAT.md) — различия с актуальным Klipper.
- [`docs/TEST_REPORT.md`](docs/TEST_REPORT.md) — что проверено и чем закончилось.
- [`docs/RECOVERY.md`](docs/RECOVERY.md) — текущее восстановление и безопасный test-mode.

## Лицензия

GPL-3.0-or-later. Заводская DSP-прошивка не распространяется; мост лишь
общается с уже запущенным DSP.
