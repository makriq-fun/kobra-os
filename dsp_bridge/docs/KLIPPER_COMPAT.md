# Совместимость Klipper v0.14.0 с заводским DSP R528

## Заводской протокол DSP

Неизменяемая заводская прошивка HiFi4 DSP (`dsp0A.bin`) основана на Klipper `v0.9.1-616-g28f60f7e-dirty-20220408_035823-fluiddpi` (65 команд, 24 ответа). В её `identify`-словаре присутствуют две группы несовместимостей с современным upstream Klipper **`v0.14.0`** (`c9559fa04ec6b11fb1a9a1610903546319fcf310`):

### 1. Аппаратные неточности словаря (унаследованы от STM32F446)

| Параметр | В заводском словаре | Реальное железо R528 (`dsp0A.bin`) | Исправление в `protocol.rs` |
|---|---|---|---|
| `CLOCK_FREQ` | `180000000` | **200 000 000 Гц** (`FUN_3201a850(us) = us * 200`) | Замена на `200000000` |
| `enumerations.pin` | 16 пинов/порт (`PA0..PH15`) | **32 пина/порт** (`PA0..PG31`, `max=0xdf`, GPADC `PB13=45`, `PB14=46`) | Замена на `PA0..PG31` по 32 пина |
| `RESERVE_PINS_*` | `RESERVE_PINS_crystal`, `RESERVE_PINS_USB` | Неприменимо к R528 | Удалены из словаря |

### 2. Различия протокола `28f60f7e` vs Klipper `v0.14.0`

Из всех команд и ответов, используемых железом Kobra 2 Pro (4 оси + TMC2209 UART, 2 термистора, 2 нагревателя, 3 вентилятора, концевики X/Y/Z, индуктивный датчик `PG9`), изменились ровно **два** формата:

| Сообщение (ID) | Заводской DSP (`28f60f7e`) | Upstream Klipper `v0.14.0` | Трансляция в `dsp_bridge/src/protocol.rs` |
|---|---|---|---|
| Ответ `config` (ID `72`) | `is_config=%c crc=%u move_count=%hu is_shutdown=%c` | `is_config=%c crc=%u is_shutdown=%c move_count=%hu` | Двусторонняя перестановка последних двух полей (включая упакованные многосообщенческие кадры) с пересчётом CRC16 |
| Команда `config_stepper` (ID `42`) | `oid=%c step_pin=%c dir_pin=%c invert_step=%c` (фиксированный импульс `STEP_DELAY=2`, 2 мкс = 400 тиков) | `oid=%c step_pin=%c dir_pin=%c invert_step=%c step_pulse_ticks=%u` | Отбрасывание `step_pulse_ticks` со строгой проверкой `invert_step <= 1` (нет `STEPPER_STEP_BOTH_EDGE`) и `step_pulse_ticks <= 400` (`<= 2.0 мкс`) |

Все остальные используемые сообщения (`identify`, `get_clock`, `get_uptime`, `allocate_oids`, `finalize_config`, `queue_step`, `set_next_step_dir`, `reset_step_clock`, `stepper_get_position`, `stepper_stop_on_trigger`, `config_digital_out`, `queue_digital_out`, `update_digital_out`, `set_digital_out_pwm_cycle`, `config_analog_in`, `query_analog_in`, `analog_in_state`, `config_endstop`, `endstop_home`, `endstop_query_state`, `config_trsync`, `trsync_*`, `config_tmcuart`, `tmcuart_send`, `tmcuart_response`, `emergency_stop`, `shutdown`, `stats`) проходят побитово без изменений. Для `query_analog_in` / `analog_in_state` в самом Klipper `v0.14.0` (`klippy/mcu.py`) сохранена встроенная обратная совместимость со старым форматом без `bytes_per_report`.

## Честное отражение неподдерживаемых возможностей

`ProtocolAdapter` (`CompatMode::V14R528`) **не подделывает** возможности, отсутствующие или сломанные в стоковом `dsp0A.bin`:

- `STEPPER_STEP_BOTH_EDGE` и `config_pwm_out` не объявляются в словаре;
- команда `reset` (ID `34` → `FUN_3200ee00` → `0x004006a0`) **исключена** из словаря `V14R528`: экспериментально на физическом R528 и по декомпиляции (`F_004006a0.c`, `F_32014b20.c`) установлено, что переход в `0x004006a0` в ОЗУ выполняет `dii` (инвалидацию D-cache без writeback) без перезагрузки секции `.data`/кучи и переинициализирует контроллер `sunxi_msgbox` поверх открытого канала Linux, вызывая недетерминированное зависание DSP (`RPMsg write delivery unknown`). Вместо этого `RESTART`, перезапуски процессов Klipper/Moonraker работают на постоянном PTY без сброса DSP, `emergency_stop` (`M112`) штатно выполняет аппаратный `shutdown` DSP, а полный сброс MCU после `emergency_stop` или смены пинов выполняется перезагрузкой SoC (аналогично штатному `/app/app`).

## Особенность bit-bang TMC2209 UART под Klipper `v0.14.0`

В отличие от `28f60f7e`, Klipper `v0.14.0` запускает периодическую проверку `TMCErrorCheck` (чтение `DRV_STATUS` и `GSTAT` раз в секунду по общему программному bit-bang UART `PE4`/`PE5`, `40 kbaud` = 25 мкс/бит). При нормальных скоростях печати (`45–90 мм/с`, `M220 S100..S200`) опрос проходит без ошибок; при экстремальном разгоне (`M220 S250`, ~10 000 шагов/с) шаговые прерывания DSP с фиксированным `STEP_DELAY=2 мкс` могут вносить джиттер в программный приём UART и вызывать срабатывание `Unable to read tmc uart ... GSTAT`.
