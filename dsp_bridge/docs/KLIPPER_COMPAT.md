# Совместимость с Klipper

## 1. Заводской контракт

DSP отдаёт стандартный словарь Klipper:

```
version   v0.9.1-616-g28f60f7e-dirty-20220408_035823-fluiddpi
MCU       stm32f446xx (унаследованная константа сборки)
CLOCK_FREQ 180000000
commands  65
responses 24
```

Это ровно Klipper commit `28f60f7e` (v0.9.1-616, 2021-07-09). Для него
сигнатуры команд и ответов совпадают, поэтому мост не требует патчей host.
Проверено статически по извлечённому словарю; живой `identify` ещё
предстоит выполнить.

## 2. Актуальный Klipper: фактический diff

Сравнение `DECL_COMMAND` из `origin/master` (133 команды) с DSP-словарём
(65 команд; встроенные `identify/get_*/reset` не входят в `DECL_COMMAND`).
Многострочные объявления склеены, поэтому таблица точнее ранней оценки.

### 2.1. Изменённые сигнатуры (7)

| Команда | DSP | Актуальный Klipper | Влияние |
|---|---|---|---|
| `config_spi` | `oid pin` | `oid pin cs_active_high` | SPI/ADXL/LIS2DW; host шлёт лишний аргумент |
| `config_stepper` | `oid step_pin dir_pin invert_step` | `... step_pulse_ticks` | все stepper'ы; лишний аргумент |
| `config_i2c` | `oid i2c_bus rate address` | `oid` | I2C-периферия; адрес/частота теперь в `i2c_set_bus` |
| `query_adxl345` | `oid clock rest_ticks` | `oid rest_ticks` | ADXL/LIS2DW; плюс нужен новый `query_adxl345_status` |
| `query_analog_in` | 8 аргументов | + `bytes_per_report` (9) | аналоговые датчики |
| `query_thermocouple` | 5 аргументов | + `max_invalid_count` (6) | термопары |
| `config_stepper` | см. выше | см. выше | — |

Остальные 58 общих команд совпадают, включая `queue_step`,
`set_next_step_dir`, `config_tmcuart` (5 аргументов), `tmcuart_send`,
`endstop_home` (8), `trsync_start` (4), `buttons_query`,
`config_digital_out`, `config_neopixel`, `config_st7920`, `config_hd44780`.

### 2.2. Переименования/новый API

| DSP | Актуальный Klipper | Комментарий |
|---|---|---|
| `i2c_modify_bits`, `i2c_read`, `i2c_write` | `i2c_set_bus`, `i2c_transfer` | другой wire-формат |
| `spi_set_software_bus` | `spi_set_sw_bus` | переименование |
| — | `query_adxl345_status oid=%c` | **отсутствует в DSP**; нужен для input shaper |

### 2.3. Новые команды, не относящиеся к базовому принтеру

72 команды: `ads1220/ads131m0x`, `bmi160`, `cs1237`, `ds18b20`, `hx71x`,
`icm20948`, `ldc1612`, `lis2dw`, `mpu9250`, `pca9685`, `pwm_out`, `sdio`,
`sos_filter`, `trigger_analog`, `spi_angle` и т.п. Для движения, TMC2209,
нагревателей, endstop/probe и вентиляторов они не нужны.

## 3. ADXL345/LIS2DW12

Актуальный host использует:

```
config_adxl345 oid=%c spi_oid=%c          # совпадает
query_adxl345 oid=%c rest_ticks=%u        # DSP ждёт + clock
query_adxl345_status oid=%c               # в DSP отсутствует
```

`query_adxl345_status` — не просто другое имя: современный MCU отдаёт
статус/ошибки bulk-сенсора. Без новой команды в DSP input shaper/resonance
на актуальном Klipper работать не будет. Варианты:

1. Отключить `[adxl345]`/`[resonance_tester]` на актуальном Klipper.
2. Оставить Klipper `28f60f7e` для input shaper.
3. Добавить команду в DSP-прошивку — требует Xtensa toolchain и риск для
   единственного экземпляра DSP; не рекомендуется на этом этапе.

## 4. Варианты адаптации

### A. Klipper `28f60f7e` (рекомендуется для первого рабочего этапа)

- Словарь и сигнатуры совпадают.
- Нужен только мост; host не патчится.
- Ограничение: старый Klipper, Python 2.7; для запуска на современном
  Linux нужен Python 2.7 или небольшой py3-порт (см. `docs/TEST_REPORT.md`).

### B. Ветка актуального Klipper с host-патчами (следующий этап)

Минимальный набор правок host:

| Файл | Правка |
|---|---|
| `klippy/stepper.py` | не передавать `step_pulse_ticks` в `config_stepper` |
| `klippy/extras/bus.py` | не передавать `cs_active_high` в `config_spi` |
| `klippy/extras/adxl345.py` | старый `query_adxl345` с `clock`; без `query_adxl345_status`; либо отключить |
| `klippy/extras/thermocouple.py` | убрать `max_invalid_count` |
| `klippy/extras/analog_in.py` | убрать `bytes_per_report` |
| I2C-модули | использовать старые `config_i2c` + `i2c_read/write/modify_bits` |
| `klippy/extras/spi_temperature.py` и др. | проверить `spi_set_sw_bus` |

Это не «две сигнатуры», а поддерживаемая compatibility-ветка. Её проще
сопровождать, чем патчить DSP.

### C. Транслятор в мосте (амбициозно)

Мост может:

- при `identify` подменять словарь: отдавать host сигнатуры актуального
  Klipper, а DSP — родные;
- на лету преобразовывать кадры: добавлять/убирать аргументы, переводить
  `i2c_transfer` в `i2c_read/write`, `spi_set_sw_bus`;
- для `query_adxl345_status` эмулировать ответы — но без реальных данных
  DSP это бессмысленно.

Плюс: host остаётся стоковым. Минус: мост становится stateful-протокольным
шлюзом, растёт сложность и риск ошибок. Для `query_adxl345_status` всё
равно нужна прошивка DSP.

## 5. Рекомендация

1. Для подтверждения транспорта — Klipper `28f60f7e` (вариант A).
2. Для актуального Klipper — отдельная ветка с host-патчами (вариант B),
   начиная с `stepper/bus/adxl`; input shaper временно отключить.
3. Транслятор в мосте (вариант C) рассматривать только если нужен
   неизменённый upstream host и есть ресурс на поддержку.
4. DSP-прошивку не менять до появления безопасного recovery-пути.
