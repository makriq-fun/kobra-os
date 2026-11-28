# dsp_bridge: технический отчёт

**Дата:** 2026-11-28  
**Устройство:** Anycubic Kobra 2 Pro, Trigorilla Spe A V1.0.0, прошивка 3.1.5  
**Цель этапа:** практическое подтверждение работы оригинального Klipper с
заводским DSP без перепрошивки DSP.

## 1. Краткий итог

Реализован транспортный мост `dsp_bridge` на Rust:

- PTY для Klipper-host;
- `/dev/dsp_debug` + kbuf-кольца + rpmsg-doorbell;
- без async и внешних зависимостей;
- статическая кросс-сборка ARMv7 musl через Nix;
- unit/integration тесты (ring, CRC, PTY, эмулятор MCU) проходят;
- бинарник проверен под `qemu-arm`.

**Главная цель этапа пока не подтверждена на железе.** Живой обмен с DSP не
завершён: ручной захват DSP через SIGTERM вызвал kernel oops в vendor-драйвере
rpmsg, а test-mode без `/app/app` оставил принтер без Wi-Fi. Принтер ожидает
физического восстановления по USB. DSP, ядро, загрузчик и разделы не
изменялись.

## 2. Что поставлено

| Артефакт | Путь |
|---|---|
| Исходники моста | `dsp_bridge/src/` |
| Тесты | `dsp_bridge/tests/`, unit-тесты в модулях |
| Nix-сборка | `dsp_bridge/flake.nix`, `dsp_bridge/flake.lock` |
| Документация | `dsp_bridge/README.md`, `dsp_bridge/docs/` |
| Стенд Klipper | `dsp_bridge/scripts/fake_dsp.py`, `scripts/pty_tcp_relay.py` |
| Восстановление | `exploit/recovery_network_update.bin` |
| Этот отчёт | `DSP_BRIDGE_REPORT.md` |

Сборка:

```bash
cd dsp_bridge
nix build .#armv7
qemu-arm result/bin/dsp_bridge selftest
```

## 3. Архитектура

```
Klipper host → PTY slave → dsp_bridge → ArmBuf/DspBuf (kbuf 2×4 КиБ)
                                      → /dev/dsp_debug (share page)
                                      → rpmsg "msgbox_demo" (doorbell 4 байта)
                                      → заводской DSP (Klipper MCU)
```

Подробно: [`dsp_bridge/docs/ARCHITECTURE.md`](dsp_bridge/docs/ARCHITECTURE.md).

Ключевые решения:

- **PTY**, а не патч Klipper: host открывает `/dev/pts/N` как `serial:`.
- **Один поток, poll**, без tokio/async: минимум RAM/CPU и предсказуемость.
- **Кольца 4 КиБ** с volatile-заголовками и `DMB`-барьерами; один байт
  резервируется, чтобы отличать пустое кольцо от полного.
- **Doorbell** — 4 байта: low = прочитано из DspBuf, high = записано в
  ArmBuf. Заголовок кольца авторитетен; doorbell — только wakeup.
- **Эксклюзивность**: flock + проверка `/app/app`.
- **Watchdog**: мост забирает `/dev/watchdog`, кормит его; при зависании
  плата перезагружается. При потере Klipper мост не изображает исправную
  работу.
- Все `unsafe` — в `ffi.rs` и `ring.rs`; выше безопасные интерфейсы.

## 4. Результаты испытаний

### 4.1. Изолированные

| Проверка | Результат |
|---|---|
| `cargo test` (ring/CRC/varint/PTY/эмулятор) | PASS, 11 тестов |
| `nix build .#armv7` | PASS, static ARMv7 musl |
| `qemu-arm ... selftest` | PASS |
| Размер бинарника | 489 280 байт |

### 4.2. Живой принтер

| Проверка | Результат |
|---|---|
| read-only descriptor `/dev/dsp_debug` | PASS: base0/base1/base2 и `mmap`-адрес подтверждены |
| SIGTERM `/app/app` | **FAIL**: kernel oops `sunxi_rpmsg_destroy_edp` |
| test-mode без app | **FAIL**: Wi-Fi не поднялся, принтер offline |
| `mmap` share page при app | **EINVAL**, причина не подтверждена |
| handshake/identify/get_* | **не выполнено** (нет доступа) |
| Klipper через мост | **не выполнено** (нет доступа) |
| RAM/CPU/задержки | **не измерены** |

Подробно: [`dsp_bridge/docs/TEST_REPORT.md`](dsp_bridge/docs/TEST_REPORT.md).

### 4.3. Что дал стенд Klipper

Klipper `28f60f7e` запускается под Python 3 после небольших host-правок и
через PTY разбирает чанки `identify_response`. Полный identify не завершён
из-за неверной эмуляции ack/seq в fake DSP; реальный DSP шлёт корректные
ack. По пути найден и исправлен баг нашего клиента: varint Klipper избегает
однобайтовых `0x60..0x7f`, поэтому offsets ≥ 96 кодируются двумя байтами.

## 5. Совместимость с актуальным Klipper

DSP-словарь — `v0.9.1-616-g28f60f7e`; для этого commit сигнатуры совпадают.
Актуальный Klipper требует:

- 7 изменённых сигнатур (`config_spi`, `config_stepper`, `config_i2c`,
  `query_adxl345`, `query_analog_in`, `query_thermocouple`);
- новый `query_adxl345_status`, **отсутствующий в DSP** (input shaper без
  доработки прошивки не заработает);
- старый I2C API (`i2c_read/write/modify_bits`) вместо `i2c_transfer`;
- 72 новые команды для неиспользуемой периферии.

Подробная таблица и варианты адаптации:
[`dsp_bridge/docs/KLIPPER_COMPAT.md`](dsp_bridge/docs/KLIPPER_COMPAT.md).

Рекомендация: для первого рабочего этапа — Klipper `28f60f7e`; для
актуального — отдельная compatibility-ветка host, а не патч DSP.

## 6. Критические ограничения

1. **Нельзя убивать `/app/app`.** Vendor rpmsg-драйвер падает при
   разрушении endpoint. Захват DSP — только загрузкой без app.
2. **Без app нет Wi-Fi.** Test-mode обязан сначала поднимать сеть и
   dropbear, иначе принтер недоступен.
3. **`mmap` share page** не проверен на чистой загрузке; при работающем app
   возвращает `EINVAL`.
4. **Нет живого подтверждения** транспорта; это главный незакрытый риск.
5. **Klipper 28f60f7e** — Python 2.7; для современного host нужен py3-порт
   или Python 2.7.
6. **ADXL345** на актуальном Klipper требует новой команды DSP.

## 7. Текущее состояние и восстановление

Принтер загружен в test-mode без `/app/app`, Wi-Fi не поднят, SSH недоступен.
Изменены только:

- `/etc/rc.local` (проверка флага);
- `/mnt/UDISK/dsp_bridge/test_mode`.

USB-пакет восстановления:

```
exploit/recovery_network_update.bin
sha256 f47094b977a5523b2e98323f48ef85445892b5bab55a929e173fbc2a7804adca
```

Порядок и альтернативы: [`dsp_bridge/docs/RECOVERY.md`](dsp_bridge/docs/RECOVERY.md).
После восстановления проверить `md5sum /etc/rc.local` =
`b31d243c29e449f5e94c1d8f7a406488` и `md5sum /dev/mmcblk0p6` =
`37bad15448faf1541e3d6b3eba08e277`.

## 8. Рекомендуемый следующий шаг

1. **Восстановить сеть** USB-пакетом; убедиться, что stock app и DSP
   работают.
2. **Сделать безопасный test-mode**: скрипт, который при флаге сначала
   поднимает Wi-Fi (`/user/wlan_entry`, `wpa_supplicant`, `udhcpc`) и
   dropbear, затем не запускает app. Без этого повторять test-mode нельзя.
3. **Чистая загрузка DSP** → `dsp_bridge probe` (mmap + handshake) →
   `dsp_bridge lowlevel` (identify, get_uptime, get_clock, get_config).
4. **Измерить** RSS/CPU/задержки, проверить разрыв PTY, reset DSP,
   аварийное завершение.
5. **Klipper 28f60f7e** через TCP/PTY, минимальный конфиг
   `kinematics: none`; затем конфиг без нагревателей/движения.
6. Только после стабильного транспорта — compatibility-ветка актуального
   Klipper и решение по ADXL/input shaper.

Критерий успеха следующего этапа: устойчивый `identify` (полный словарь),
`get_uptime/get_clock/get_config`, отсутствие CRC/seq-ошибок за 10+ минут,
Klipper переходит в `ready` и выполняет `M114`/`M105` без нагрева и
движения.
