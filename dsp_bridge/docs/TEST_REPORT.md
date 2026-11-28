# Отчёт об испытаниях (промежуточный)

Дата: 2026-11-28. Устройство: Anycubic Kobra 2 Pro, Trigorilla Spe A V1.0.0,
прошивка 3.1.5, R528, Linux 5.4.61, 128 МБ RAM.

**Главный результат:** мост реализован и прошёл изолированные тесты, но
живой обмен с DSP ещё не подтверждён. Попытка захвата DSP выявила дефект
vendor-драйвера rpmsg и привела к потере сети в test-mode; принтер ожидает
физического восстановления. DSP не перепрошивался.

## 1. Что проверено

### 1.1. Read-only descriptor `/dev/dsp_debug`

Команда:

```bash
dsp_bridge probe --share-only
```

Результат:

```
info base0=0x42100000+0x1000 base1=0x42101000+0x1000 base2=0x42102000+0xe000
extra=[42100000, 00000000, 42102000, 00000000, ...]
```

Это подтверждает три share-space региона и физический адрес `mmap`
(`0x42100000`, слово 6). Factory app использует `base1` (`0x42101000`) как
базу ArmBuf/DspBuf.

### 1.2. Изолированные тесты

```bash
cd dsp_bridge
nix develop
cargo test
```

Проходят:

- `ring`: пустое/полное кольцо, wrap-around, сохранение одного свободного
  байта, нормализация повреждённого заголовка;
- `klipper`: CRC по эталонным кадрам, resync после мусора, varint,
  dictionary lookup;
- `emulated_link`: identify + get_uptime/get_clock/get_config через
  mock-MCU;
- `pty_bridge`: реальная PTY-пара, запрос Klipper → ответ эмулятора.

Итог: 9 unit + 2 integration, 0 failures.

### 1.3. Кросс-сборка

```bash
nix build .#armv7
file result/bin/dsp_bridge
qemu-arm result/bin/dsp_bridge selftest
```

Результат:

```
ELF 32-bit LSB executable, ARM, EABI5, statically linked, stripped
selftest: ring ok; protocol ok; pty ok; PASS
```

Размер 489 280 байт. Сборка использует официальный Rust 1.99.1 + ARMv7 musl
std, `ld.lld`, без glibc 2.23.

### 1.4. Живой захват DSP (неудачный)

Процедура: SIGTERM `/app/app`, затем `probe --takeover`.

Что произошло:

1. App завершился, `/dev/watchdog` освободился и был открыт мостом.
2. rpmsg endpoint `msgbox_demo` создан (`/dev/rpmsg1`).
3. `mmap` share page вернул `EINVAL` (при работающем app / после его
   завершения; причина не подтверждена).
4. В `dmesg` появился kernel oops:

```
Process app (pid: 1554)
sunxi_rpmsg_destroy_edp ← rpmsg_eptdev_release ← __fput
Fixing recursive fault but reboot is needed!
```

После перезагрузки принтер вернулся в штатный режим.

**Вывод:** SIGTERM factory app недопустим на этой прошивке. Нужен захват
DSP без создания/разрушения rpmsg endpoint в работающем app — то есть
загрузка без запуска app.

### 1.5. Test-mode без app

В `/etc/rc.local` добавлена проверка флага
`/mnt/UDISK/dsp_bridge/test_mode`; флаг создан; принтер перезагружен.
Результат:

- `/app/app` не запустился;
- DSP стартовал с U-Boot в чистом состоянии;
- **Wi-Fi не поднялся**, потому что его настраивает само приложение;
- принтер стал недоступен по сети (`192.168.3.45` не отвечает).

Это операционная ошибка процедуры, не дефект моста. Подготовлен USB-пакет
восстановления (см. `docs/RECOVERY.md`).

### 1.6. Klipper 28f60f7e на стенде

- Клон Klipper `28f60f7e`, конфиг `kinematics: none`, без нагревателей и
  двигателей.
- Host запускается под Python 3.14 после небольших py3-правок
  (`Queue`, `ConfigParser`, bytes/str, `readfp`, `os.write`).
- Fake DSP + PTY/TCP-релей: Klipper получал и разбирал чанки словаря
  `identify_response` через PTY, то есть PTY-транспорт и framing рабочие.
- Полный identify не завершён: fake DSP неверно эмулировал ack/seq
  (реальный DSP шлёт ack с другим sequence). Это ограничение стенда, не
  моста.
- По пути найден и исправлен важный баг в нашем клиенте: varint-кодирование
  Klipper избегает однобайтовых значений `0x60..0x7f`; offsets ≥ 96
  кодируются двумя байтами. Без этого `identify` ломался на offset 96.

### 1.7. Сравнение с актуальным Klipper

По `DECL_COMMAND` из `origin/master`:

- 7 изменённых сигнатур (`config_spi`, `config_stepper`, `config_i2c`,
  `query_adxl345`, `query_analog_in`, `query_thermocouple`; см.
  `docs/KLIPPER_COMPAT.md`);
- новый `query_adxl345_status`, отсутствующий в DSP;
- переименование I2C/SPI software API;
- 72 новые команды для датчиков/периферии, не нужных базовому принтеру.

## 2. Измерения

| Параметр | Значение |
|---|---|
| Размер бинарника | 489 280 байт, static ARMv7 musl |
| Время `nix build .#armv7` (после кэша) | ~10–15 с |
| Хостовые тесты | 11 тестов, 0 failures |
| RAM/CPU моста на принтере | **не измерено** (нет доступа) |
| Задержка PTY↔DSP | **не измерена** |
| Стабильность под нагрузкой | **не проверена** |

Оценка по коду: один поток, очереди до 64 КиБ, без async; на R528 2×A7
ожидаемое потребление — единицы мегабайт RSS и минимальный CPU при простоях.
Это оценка, не измерение.

## 3. Найденные дефекты и ограничения

1. **Vendor rpmsg oops** при завершении app. Обход: не убивать app; грузить
   DSP без app.
2. **Wi-Fi зависит от app.** Test-mode должен сначала поднимать сеть
   (wpa_supplicant/udhcpc/dropbear), иначе принтер недоступен.
3. **`mmap` share page `EINVAL`** при работающем/завершающемся app.
   Проверить на чистой загрузке.
4. **Klipper 28f60f7e — Python 2.7.** Для современного host нужен py3-порт
   или Python 2.7; это стендовая, не принтерная проблема.
5. **Актуальный Klipper** требует compatibility-ветки; ADXL status — пробел
   в прошивке DSP.
6. **Нет живого подтверждения** handshake/identify/get_* — главная
   незакрытая задача.

## 4. Что дальше

1. Восстановить сеть USB-пакетом.
2. Сделать безопасный test-mode: Wi-Fi + dropbear **до** пропуска app.
3. Чистая загрузка DSP → `probe` → `lowlevel` (identify, get_uptime,
   get_clock, get_config).
4. Замерить RSS/CPU/задержки, проверить разрывы и reset.
5. Klipper 28f60f7e через TCP/PTY, затем `kinematics: none` и минимальный
   конфиг.
6. Только после этого — compatibility-ветка актуального Klipper.
