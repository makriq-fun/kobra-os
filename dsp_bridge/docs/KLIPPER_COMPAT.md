# Совместимость с Klipper

## Заводской протокол и подтверждённый host

Заводской `identify` отдаёт словарь версии `v0.9.1-616-g28f60f7e-dirty-20220408_035823-fluiddpi`. Он содержит 65 команд, 24 ответа и `CLOCK_FREQ=180000000`. `MCU=stm32f446xx` — константа словаря, физическая плата использует Allwinner R528.

Непатченый Klipper [28f60f7e](https://github.com/Klipper3d/klipper/commit/28f60f7ef69847f1514371d1c6788c3c0df98533) принимает этот словарь, синхронизирует часы и достигает `ready` через программную модель с `kinematics: none`. Использован зафиксированный Python 2.7 и совместимое окружение PySerial. Реальная периферия этой проверкой не покрывается.

## Релиз и текущий upstream

На [v0.13.0](https://github.com/Klipper3d/klipper/tree/v0.13.0) и [e6c3e65f](https://github.com/Klipper3d/klipper/commit/e6c3e65fd583f2759f60dbec20a559e45d08fbd3) после `identify` и чтения часов проверка точного формата ответа `config` останавливает запуск. Удалённый HEAD на момент повторной сверки по-прежнему `e6c3e65f`. Порядок полей отличается:

| Источник | Формат |
|---|---|
| DSP и host 2021 | `config is_config=%c crc=%u move_count=%hu is_shutdown=%c` |
| Новый host | `config is_config=%c crc=%u is_shutdown=%c move_count=%hu` |

Для воспроизведения замените ревизию в [локальном сценарии](../README.md) на `v0.13.0` или `e6c3e65f`, оставьте Python 3 из devShell и добавьте аргумент:

```sh
--expect-error 'Command format mismatch: config is_config=%c crc=%u is_shutdown=%c move_count=%hu'
```

Статическая сверка литеральных `DECL_COMMAND` и `DECL_COMMAND_FLAGS` показывает на `e6c3e65f` 133 upstream-имени, 61 общее с DSP, 6 изменившихся форматов, 4 уникальных для DSP и 72 для upstream. Подсчёт объединяет декларации разных платформ и пропускает объявления, формируемые макросами. Для воспроизведения используйте `python3 scripts/compare_klipper.py CHECKOUT DICTIONARY`.

| Команда | Изменение в upstream |
|---|---|
| `config_stepper` | Добавлено `step_pulse_ticks` |
| `config_spi` | Добавлено `cs_active_high` |
| `config_i2c` | Настройка шины, скорости и адреса отделена от `config_i2c` |
| `query_adxl345` | Убрано поле `clock`; появился отсутствующий в DSP `query_adxl345_status` |
| `query_analog_in` | Добавлено `bytes_per_report` |
| `query_thermocouple` | Добавлено `max_invalid_count` |

Также отличаются команды I2C read/write/transfer и имя software SPI. Для периферии потребуется отдельная адаптация используемых форматов. У ADXL345 нужно проверить семантику статуса и bulk-данных. Мост передаёт поток без преобразования команд.

## Адаптер минимального профиля

Для `e6c3e65f` стенд умеет адаптировать единственный запрос `get_config`
в отдельной временной копии upstream. Сначала используется точная современная
схема. Если она отсутствует в identify-словаре, Klipper проверяет точную
заводскую схему и штатным декодером возвращает поля по именам. Неизвестная
схема вызывает обычную ошибку, а другой коммит требует ревью. Кадры,
контрольные суммы, словарь DSP и поведение оригинального `28f60f7e`
сохраняются. Дополнения к периферийному протоколу остаются вне минимального
профиля.

```sh
host=$(nix build --no-link --print-out-paths .#host)
nix develop -c unshare -Urn python3 scripts/check_klipper.py \
    /path/to/klipper e6c3e65f /path/to/dsp_dictionary.zlib \
    --bridge "$host/bin/dsp_bridge" --config-compat --drop-doorbells --ready-seconds 10
```

Этот прогон подтвердил 10 секунд `ready`, 64 блока identify, 19 запросов
часов и ожидаемую минимальную конфигурацию. Проверка выполнялась через
заводской словарь и симулятор, с потерей первого пакета и отключёнными
уведомлениями. Для физического испытания остаётся целевой непатченый
`28f60f7e`. [Коммит upstream](https://github.com/Klipper3d/klipper/commit/e6c3e65fd583f2759f60dbec20a559e45d08fbd3)
