# Отчёт о локальной валидации

Область — транспорт и протокол Klipper для заводского DSP Anycubic Kobra 2 Pro на Trigorilla Spe A V1.0.0, прошивка 3.1.5. В этом цикле использовались локальные артефакты и исходники Klipper. Соединений с физическим принтером не было.

## Подтверждено

- Полный `identify` через Rust-клиент вернул заводской словарь. Входной zlib-блок занимает 2520 байт, распакованный JSON — 6581 байт. SHA-256 исходного zlib-блока — `df6dc4a90d63e766811692fed1020d7a0945a8f9fb8af7597c8b40e023e66852`. Прямые запросы `get_uptime`, `get_clock`, `get_config` прошли. Словарь и заводской бинарник не входят в опубликованную ветку.
- Неизменённый Klipper `28f60f7ef69847f1514371d1c6788c3c0df98533` на Python 2.7.18.8 достиг `ready` через PTY и тот же Rust pump, который используется в аппаратном режиме. Выход на `ready` проверен по Unix API и удерживался не менее трёх секунд. В одном прогоне зафиксированы 64 `identify`, один `get_uptime`, 12 `get_clock`, по одному `allocate_oids` и `finalize_config`, два `get_config`. Прогон прошёл с потерей первого допустимого кадра и отключёнными уведомлениями в модели, в отдельном сетевом пространстве имён.
- Непатченые `v0.13.0` и upstream `e6c3e65f` получили словарь и синхронизировали часы. Оба остановились на несовпадении полного формата ответа `config`. [Результаты сверки](KLIPPER_COMPAT.md)
- Автотесты проверяют CRC, разбиение и сборку кадров, смену seq через 15 → 0, NAK/повтор, несколько команд в одном кадре, zlib, границы целых, чтение через PTY, wrap-around и переполнение колец, повреждённый заголовок, отключение эмулируемых уведомлений, закрытие сокета и сброс state.
- Сборка Nix использует фиксированные входы и `Cargo.lock`. Статический ARMv7 ELF проверяется QEMU, включая отображение обычного файла по ненулевому смещению для ABI `mmap`.

## Результаты ревью

| Область | Исправление |
|---|---|
| `dsp_debug` | Из декомпиляции `F_0002dc14` перенесён выбор `info[2]` в слове 6 перед RW-mmap и `info[0]` перед RO-mmap. Второй ioctl теперь проверяется. Ошибки частичной инициализации освобождают mmap и fd |
| ARM ABI | `off_t` исправлен на 64 бита. Разбор точного vendor-ядра сузил ioctl KBUF до 52 байт: DMA handle находится по `0x30`. Userspace-хвост фабричной структуры и виртуальный указатель Rust передавать ядру не требуется |
| Кольца и очереди | Проверяются абсолютные индексы с резервом одного байта. Один pump ограничивает поступление по ёмкости и завершает сеанс после пяти секунд без прогресса. При потере состояния DSP старые очереди не переигрываются |
| RPMsg | Одна операция на четырёхбайтовый doorbell, конечный срок записи и обработка ошибок poll. Совпадающее имя уже созданного endpoint блокирует сеанс. `--takeover` больше не останавливает штатное приложение |
| Протокол Klipper | Zlib/JSON, ответы до ACK, seq modulo 16, отбрасывание дублей, монотонные дедлайны, границы полей и поиск ID в словаре. Событие `starting` относится к запуску MCU. Симулятор больше не испускает его при `finalize_config` |

## Предположения и оставшиеся препятствия

- Модель использует страницы по 4 КиБ, bootstrap и реальные операции колец, а вторую сторону соединяет локальным Unix-сокетом. Готовность сокета моделирует уведомление. У модели отсутствуют кэш DSP, DMA, реальный mailbox IRQ и Linux ioctl. Состояние микроконтроллера ограничено идентификацией, часами, конфигурацией, ping и базовыми командами reset/shutdown. Команды актуаторов и периферии модель отклоняет.
- На плате остаётся подтвердить согласованность физических и виртуальных адресов kbuf, область для bootstrap, роль `msync`/cache callback, владение индексами, обработку уведомлений и причину исторического `mmap EINVAL`. Сборка и QEMU проверяют ABI userspace, а точный контракт vendor-драйвера требует отдельного испытания.
- Закрытие endpoint уже сопровождалось oops около `sunxi_rpmsg_destroy_edp`. Ранее сохранённого фрагмента недостаточно для различения ошибки владения и гонки с mailbox IRQ. Сопоставление имени и advisory lock не доказывают уникальность tuple в драйвере. Чистый выход из аппаратного сеанса ещё предстоит проверить.
- Совместимость с периферией и замена современного Klipper остаются отдельными задачами. Следующая физическая проверка требует согласования и [восстановления, рассчитанного на зависание Linux](HW_TEST_PLAN.md).

Команды для повторения приведены в [README](../README.md).

## Проверки при подготовке аппаратной квалификации

- `nix flake check` прошёл. Модульные проверки нового допуска отклоняют обычную загрузку, устаревший boot ID и lease. Проверки адресов отклоняют `info[2]` как кольцо, пересечение KBUF с управляющей страницей и несовпадение PA.
- ARMv7 ELF прошёл `selftest` через QEMU, включая mmap со смещением и PTY. В самопроверке slave PTY теперь открывается с `O_NOCTTY`, чтобы его закрытие не посылало SIGHUP лидеру сеанса.
- Klipper `28f60f7e` повторно достиг `ready` в сетевом пространстве имён с отключёнными уведомлениями симулятора и проверкой `SIM_PROBE_OK`. Длины словаря составили 2520 и 6581 байт.
- Синтаксис вспомогательного скрипта heartbeat проверен через `sh -n`. Подставной SSH подтвердил отказ при несовпадении boot ID для status и heartbeat.
- На физическом принтере `probe --share-only` успешно прочитал все 13 слов DSP_DEBUG. В снимке `maps` подтверждены две заводские страницы.
- После проверки обработчика в архивном ядре выполнен первый собственный `probe --map-ro`. Подтверждены `mmap` 4096 байт, `r--s` со смещением VMA `0x42100000`, `munmap` и неизменность всех слов дескриптора. Обе команды запускались с проверкой SHA-256 ELF до и после передачи в tmpfs. Штатный launcher, boot ID и PID Anycubic сохранились. Повторный SSH подтвердил очистку временного каталога и отсутствие признаков oops в доступном `dmesg`. `SET_INFO`, RW-mmap моста, RPMsg и протокольный обмен с DSP не выполнялись. [Регламент и фактические данные](HW_TEST_PLAN.md)

- В согласованной одноразовой загрузке `qualify kbuf` прошёл CREATE, mmap, чтение аллокаторного маркера `0x12345678`, munmap, close и DESTROY. Измерены type 1, minor 1, длина `0x4000`, DMA handle `0x4784c000`. После истечения lease подтверждены новый штатный boot ID, launcher из ROM, Anycubic с `fb0` и watchdog, Wi-Fi, SSH на 22 и завершение сеанса на 2222. Временный ELF удалён и контрольная сумма штатного SSH-обработчика совпала. RPMsg и публикация буферов не выполнялись. [Регламент](HW_TEST_PLAN.md)

## ARM-пакет и бюджет ресурсов

- На Linux принтера `5.4.61-ab619` в штатном режиме прошли импорт Python 2.7.16, PySerial, Jinja2, greenlet, zlib и загрузка собранного Klipper `c_helper.so`. Пакет выполнялся из tmpfs без конфигурации MCU. Подтверждены последующая очистка, доступность SSH и сохранение PID и boot ID.
- У платы два ARMv7 ядра, `MemTotal=111532 kB`, swap отсутствует. Перед проверкой было доступно около 69 МиБ. Импорт и C helper заняли 16,3 МиБ RSS с пиком 25,4 МиБ. Распакованный runtime занимает порядка 31 МиБ в tmpfs, поэтому одновременно учитывать память пакета, приложений и сетевой среды. Эти цифры измерены до запуска Klipper на DSP.
- В QEMU с оригинальным Klipper из ARM-пакета и локальным DSP-моделированием `ready` наблюдался 20 с. За сеанс прошли 29 `get_clock`, потеря первого кадра и отключённые уведомления. Профиль проверяет точный набор команд, нулевое число OID и CRC `0xe9337794`. CPU составил 5,0% одного ядра для Klipper с QEMU и 0,1% для Rust-моста на x86_64. Он характеризует этот стенд. CPU, память и устойчивость физического транспорта при настоящем `ready` пока не измерены.

## Подготовка RPMsg и текущего Klipper

- На штатном принтере `kmsg-capture 4` передал по SSH 215 записей подряд, включая уникальный тестовый маркер, добавленный после начала захвата. SHA-256 временного ELF сверили до запуска. Штатные boot ID, PID Anycubic и launcher совпали. Захват при остановившемся ядре этой проверкой не покрывается.
- Пассивно сверены фактический родитель, tuple и dev-номера RPMsg. Для KBUF сопоставлены рабочие указатели штатного процесса с его KBUF-отображением и измерено изменение кэшированного write index DSP. Нового endpoint и нового буфера во время этой проверки не создавали.
- `nix flake check` охватывает разбор RPMsg-атрибутов и узкий адаптер `config`. ARM ELF прошёл QEMU selftest. Текущий `e6c3e65f` с адаптером оставался в `ready` 10 с с потерей первого пакета и отключёнными уведомлениями в модели. [Адаптер и воспроизведение](KLIPPER_COMPAT.md)

## Аппаратные испытания на физическом принтере (2026-12-04)

Все испытания проводились в одноразовой загрузке (`safe-firmware/boot-once.sh`) без разборки корпуса, без UART, без изменения загрузчика/разделов и без активации двигателей и нагревателей (`kinematics: none`). Перед активными этапами с DSP аппаратный watchdog (`sunxi_wdt`, `/dev/watchdog`) был проверен экспериментально и включён в `boot-once.sh` через `dsp_bridge wdt-guard`.

| Этап | Команда / сценарий | Boot ID | Фактический результат |
|---|---|---|---|
| Stage 0: WDT reset | `qualify wdt-test-reset 10` (без `/sbin/reboot`, при активном heartbeat) | `3db3fdfc-...` → `f0199a9d-...` | **PASS**: `WDT_TEST_ARMED actual=10`, через ~10 с аппаратный watchdog выполнил жёсткий сброс SoC (`last-result` остался `started`), возврат в штатный stock с `/app/app` и SSH 22 за ~32 с |
| Stage 1: `dsp_debug` | `qualify mmap` под `wdt-armed=timeout=16` | `083070bf-...` → `027b34cd-...` | **PASS**: `SET_INFO` + RW (`0x42101000`) и RO (`0x42100000`) `mmap`, прочитан cold-маркер `(a5a5a5a5, a5a5a5a5, a5a5a5a5)`, штатный возврат |
| Stage 2: RPMsg | `qualify rpmsg` под `wdt-armed=timeout=16` | `90d317c8-...` → `7f32d478-...` | **PASS**: `RPMSG_CREATE_RETURNED`, `RPMSG_OPEN_RETURNED`, `RPMSG_CLOSE_BEGIN` → `RPMSG_CLOSE_RETURNED` за 4 мс, 0 oops в `dmesg`, штатный возврат |
| Stage 3: DSP queries | `qualify queries 0x4784c000 dsp_dictionary.json` | `09747f83-...` → `8d5adc00-...` | **PASS**: handshake за 70 мс, полный `identify` (2520 → 6581 байт) за 13 мс, `dictionary_exact_match=yes`, `clock=4282328->24639928` (`delta=20357600`), `uptime high=0 clock=24985865`, `config={is_config:0, crc:0, move_count:0, is_shutdown:0}`, симметричные кольца (`arm write=0x261/read=0xda4`, `dsp read=0x261/write=0xda4`), `TRANSPORT_CLOSE_RETURNED` за 1 мс, 0 oops |
| Stage 4: Klipper `ready` (#1) | `qualify-klipper` (`dsp_bridge qualify bridge` + оригинальный Klipper `28f60f7e`, `kinematics: none`) | `7fe161e9-...` → `84bd00f7-...` | **PASS**: `Printer is ready` удерживался 15,1 с, `Configured MCU 'mcu' (2048 moves)`, `freq≈200000000 Hz`, `srtt=0.001`, `bytes_invalid=0`, `bytes_write 671→743`, `bytes_read 3624→3842`, `bridge_rss=588 KiB`, `klippy_rss=17316 KiB`, `MemAvailable=61744 KiB`, `TRANSPORT_CLOSE_RETURNED`, 0 oops |
| Stage 5: Klipper `ready` (#2, воспроизводимость) | Повторный `qualify-klipper` на новой загрузке | `17208d6d-...` → `eac44f7e-...` | **PASS**: идентичные метрики (`bytes_to_dsp=777`, `bytes_from_dsp=3922`, `frames_to_dsp=96`, `frames_from_dsp=99`, `doorbells=195`, `invalid=0`, `srtt=0.001`, `freq=199999901 Hz`), чистый возврат в stock |

### Ключевые исправленные дефекты

1. **Асимметричное владение страницами колец (`ring.rs`, `dsp.rs`, `sim.rs`)**: прежняя реализация писала `arm_read` в `DspBuf + 0xff4` и читала `dsp_read` из `ArmBuf + 0xff4`. По коду DSP (`FUN_32009ab8`, `FUN_32009c34`, `FUN_32009d58`) и `/app/app` (`0x2e178`, `FUN_0002e304`) каждая сторона пишет только в свою страницу (`ArmBuf` пишет только ARM, `DspBuf` пишет только DSP).
2. **Граница кадра `0x7e` (`bridge.rs`)**: `FUN_32009d58` отклоняет чтение `ArmBuf`, не заканчивающееся на `0x7e`; очередь `to_dsp` теперь сбрасывается по границам `MESSAGE_SYNC`.
3. **Trailing ACK после ответа DSP (`klipper.rs`)**: `FUN_3200cb34` шлёт 5-байтный ACK после кадра ответа; `KlipperClient::exchange` ранее принимал этот ACK за NAK следующей команды, вызывая шторм повторов к 13-му чанку `identify`.
4. **Аппаратный watchdog-страховщик (`watchdog.rs`, `safe-firmware/boot-once.sh`)**: `dsp_bridge wdt-guard` держит `/dev/watchdog` с таймаутом 16 с и прекращает кормление без закрытия fd при истечении lease/deadline, обеспечивая аппаратный сброс SoC даже при зависании ядра.

## Полная аппаратная квалификация, калибровка и первая физическая печать (2026-12-04)

### Найденные и исправленные несовместимости железа

1. **Несовпадение заводского словаря DSP с реальным железом R528 (`klipper.rs`, `bridge.rs`, `qualify.rs`)**:
   - В `dsp0A.bin` (`FUN_3201a850(us) = us * 200`) и `/app/app` (`0x4e62b0 = 200000000.0`) таймер DSP работает на **200 МГц**, тогда как унаследованный от STM32F446 словарь объявляет `CLOCK_FREQ=180000000` (ошибка 11,1%, ломающая `tmcuart bit_time` и тайминги).
   - GPIO HAL в `dsp0A.bin` (`FUN_3200f2d0`, `FUN_3200f358`, `FUN_3200f4cc`, таблица банков `0x32004130`) использует **32 пина на порт** (`PA0..PG31`, `max=0xdf`, GPADC `PB13=45→ch0`, `PB14=46→ch1`), тогда как словарь STM32F446 объявляет 16 пинов на порт (`PA0..PH15`), из-за чего все пины PB..PG были бы сдвинуты, а `PG17`/`PG18` отклонялись.
   - В `dsp_bridge` добавлен режим `qualify bridge-r528` (`IdentifyRewriter`), который вычитывает и проверяет живой словарь DSP и прозрачно подменяет в `identify_response` только `CLOCK_FREQ=200000000` и карту пинов `PA0..PG31` (без изменения DSP и без патча Klipper `28f60f7e`).
2. **Линковка `c_helper.so` (`nix/klipper-armv7.nix`)**: прежняя сборка с `-nostdlib` не добавляла `DT_NEEDED` для `libc.so.6`/`libm.so.6`/`libpthread.so.0`, что вызывало `undefined symbol: free` при инициализации кинематики и концевиков (`ffi_lib.free`). Добавлена явная линковка против библиотек glibc 2.28 бандла и smoke-тест `trdispatch_alloc`/`free` в `flake.nix`.

### Результаты аппаратных испытаний на физическом принтере

| Этап | Сценарий / конфигурация | Boot ID | Фактический результат |
|---|---|---|---|
| Пассивная квалификация + стабильность 90 с | `safe-firmware/run-passive-qual.py --hold 90` с полным `safe-firmware/configs/kobra2pro.cfg` (без движения и нагрева) | `5785c93a-...` → `acffd204-...` | **PASS**: Klipper `28f60f7e` `ready`, `CLOCK_FREQ=200000000`, `extruder=25.18–25.35 °C`, `heater_bed=24.74–24.87 °C`, `QUERY_ENDSTOPS → x:open y:open z:open`, `QUERY_PROBE → open`, все 4 TMC2209 (`addr=0,3,1,2` на `PE4/PE5`, `bit_time=22222`) ответили на `DUMP_TMC` (`VERSION=0x21`, `MRES=4`), 90 с стабильности (`srtt=0.001 s`, 0 новых ретрансмитов, `invalid=0`, `MemAvailable=61.1 МБ`), `emergency_stop` перевёл DSP и Klipper в `shutdown` (`static_string_id=Command request`), чистый возврат в stock |
| Активная квалификация (оси, датчик, вентиляторы, нагреватели, экструдер) | Одноразовая сессия `boot-once --limit 2400` с присутствием владельца | `bbfde0aa-...` | **PASS**: `M106 S180/S0` (вентилятор обдува), `G28 X` (`-5.0`), `G28 Y` (`-8.0`), `controller_fan` (`PG10` ON), `G28 Z` по индуктивному датчику `PG9`, `PROBE_ACCURACY SAMPLES=5` (**разброс 0.0025 мм, σ=0.001 мм**), стол `25→50→75 °C` (`PG17`/`PB14`), хотэнд `25→65→240 °C` (`PG12`/`PB13`), авто-включение `hotend_cooling_fan` (`PG6`), экструзия 10 мм PETG (`PC1`/`PC0`, направление подтверждено владельцем) |
| Калибровка | `BED_MESH_CALIBRATE` (5×5 при 75 °C) + калибровка `z_offset` по бумаге и live babystep | `bbfde0aa-...` | **PASS**: 25 точек (`min=-0.6225`, `max=+0.7312`, перепад `1.3538 мм` — совпадает с заводской картой `1.3635 мм` с точностью 0.01 мм); итоговый калиброванный `z_offset=0.400 мм` |
| Первая физическая тестовая печать | `gen_test_print.py` — плитка PETG 20×20×3.2 мм (16 слоёв × 0.20 мм, `240/80 °C`, `fan=75/255`), запуск через `[virtual_sdcard]` (`SDCARD_PRINT_FILE`) | `bbfde0aa-...` → `99c4e48d-...` | **PASS**: `PRINT_COMPLETE duration=293.7s filament=337.9mm`, температура хотэнда `239.6–240.2 °C`, стола `79.3–80.1 °C`, за всю 19-минутную сессию (`1150 с`): `bytes_to_dsp=479196`, `bytes_from_dsp=404269`, `frames_to_dsp=15759`, `frames_from_dsp=33958`, `doorbells=52777`, `send_seq=receive_seq=19024`, `srtt=0.001 s`, `crc_errors=0`, `bytes_invalid=0`, `print_stall=0`, `MemAvailable=60.4 МБ`, `TRANSPORT_CLOSE_RETURNED` за 1 мс, 0 kernel oops в `dmesg`; штатная система восстановлена (`rc.local=stock`, `/app/app` PID 1386, порт 2222 закрыт) |

## Автономный стек Klipper v0.14.0 + Moonraker v0.11.0 + Mainsail v2.19.0 + Nginx 1.22.1 (2026-12-04)

После рефакторинга `dsp_bridge v0.2.0` (единый `protocol.rs`, постоянный writer RPMsg, `ReconnectPolicy::Persist`, единый корневой `flake.nix` на Debian Bookworm `armhf` с Python 3.11 PIE и `iproute2`) проведена полная локальная и физическая верификация автономного стека на Kobra 2 Pro (`192.168.3.45`, без внешнего сервера и облака).

### Результаты испытаний автономного стека на физическом принтере

| Этап | Сценарий | Boot ID | Фактический результат |
|---|---|---|---|
| Сборка и QEMU smoke | `nix flake check -L` + `cargo test` (27 Rust-тестов) + `verify_full_stack.py --local` | host / QEMU `cortex-a7` | **PASS**: все 15 Nix-проверок (`dsp_bridge` host+ARMv7 selftest, Klipper `v0.14.0` + `c_helper.so`, Moonraker `v0.11.0` + `streaming_form_data._parser`, `iproute2`, `nginx -t`, Mainsail, симулятор, `safe-firmware`) и локальный full-stack пройдены |
| Пассивная квалификация полного стека (0 движения, 0 нагрева) | `safe-firmware/run-passive-qual.py --hold 60 --limit 420` | `c1de4fb7-...` → `367e05b9-...` | **PASS (`PASSIVE_FULL_STACK_QUAL_PASS`)**: Mainsail `v2.19.0` + Nginx `1.22.1` (`http://192.168.3.45/`), Moonraker `v0.11.0-985c1d0b` (`24` компонента, `warnings=[]`), Klipper `v0.14.0-c9559fa0` `ready`, WebSocket JSON-RPC (`QUERY_ENDSTOPS`, `QUERY_PROBE`, `DUMP_TMC`), multipart-загрузка/список/скачивание/удаление G-code, `POST /printer/restart → ready`, `stack-restart-klipper` (11 с простоя PTY) `→ ready`, `stack-restart-moonraker → ready`, 60 с удержания (`srtt=0.001 s`, `bytes_invalid=0`, `crc_errors=0`, `doorbells=2606`), `POST /printer/emergency_stop → shutdown`, `TRANSPORT_CLOSE_RETURNED` за 5 мс, 0 kernel oops, возврат в stock |
| Активная верификация и тестовая печать PETG через веб-интерфейс | `safe-firmware/run-active-web-print.py --hotend 240 --bed 80 --fan 75 --size 20 --layers 10 --limit 1500` (с живым подключением браузера Firefox к Mainsail `v2.19.0`) | `c34b7393-...` → `706a9206-...` | **PASS (`ACTIVE_WEB_PRINT_QUAL_PASS`)**: (1) безопасная отмена печати `POST /printer/print/cancel → state=cancelled`, парковка `(10, 200, 35)`, обдув `0%`, нагрев `0`; (2) загрузка `kobra2pro_v14_petg_tile.gcode` (`28152` байт) через `POST /server/files/upload` с успешным `metadata.py`, запуск через `POST /printer/print/start`, прогрев `240/80 °C`, калибровка сетки стола 5×5 (`BED_MESH_CALIBRATE`), печать плитки `20×20×2.0 мм` до **`state=complete` (`100%`)**: `print_duration=234.6 s`, `total_duration=430.3 s`, `filament=268.7 mm`, хотэнд `239.6–240.2 °C`, стол `79.9–80.1 °C`, `print_stall=0`, `bytes_invalid=0`, `crc_errors=0`, `bytes_retransmit=18` (0 новых за всю печать), `srtt=0.001 s`, `freq=200000033–200000064 Hz`, `frames_to_dsp=9104`, `frames_from_dsp=19142`, `doorbells=30412`; (3) после завершения печати — `POST /printer/emergency_stop → shutdown`; (4) `TRANSPORT_CLOSE_RETURNED` за 1 мс, 0 kernel oops, штатный возврат (`rc.local=stock`, `/app/app` PID `1369`, порт `2222` закрыт) |

### Измеренное потребление ресурсов на физическом R528 (108.9 MiB RAM, без swap)

| Компонент | Диск (`/mnt/UDISK`) | RSS в простое | Пиковый RSS при печати | Примечания |
|---|---|---|---|---|
| `dsp_bridge v0.2.0` | `0.64 MiB` (`bin/`) | `0.37 MiB` | `0.29–0.61 MiB` | Статический ARMv7 musl |
| `Klipper v0.14.0` | `2.5 MiB` (`klipper/`) | `22.8 MiB` | `22.96 MiB` | Python 3.11 + `c_helper.so`, `MALLOC_ARENA_MAX=2` |
| `Moonraker v0.11.0` | `1.6 MiB` (`moonraker/`) | `29.6 MiB` | `29.60 MiB` | 24 компонента, локальный SQLite + WebSocket |
| `Nginx 1.22.1` | (в `runtime/`) | `6.9 MiB` | `7.36 MiB` | Master + 1 worker, `gzip_static on`, temp на eMMC |
| `Mainsail v2.19.0` | `10.0 MiB` (`mainsail/`) | — | — | Статические `.gz`-ассеты |
| Bookworm `armhf` runtime | `54.2 MiB` (`runtime/`) | — | — | Python 3.11 PIE, glibc 2.36, Nginx, `iproute2`, libs |
| **Итого бандл + данные** | **`68.9 MiB` + `1.2 MiB`** (`1.1%` от `6.5 GiB` UDISK) | **`MemAvailable = 30.1–30.2 MiB`** (до `38.9 MiB` без опроса) | **`MemAvailable min = 29.8 MiB`** (steady `30.1–30.3 MiB`) | CPU: `1.3–1.7%` в простое, `2.2–5.1%` при печати (`load1 = 0.45–0.86`), SoC `47–54 °C` |
