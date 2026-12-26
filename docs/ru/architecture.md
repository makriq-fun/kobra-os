# Архитектура и совместимость Klipper v0.14.0 со стоковым DSP

[English](../en/architecture.md) | **Русский** | [← Назад к README](../../README.ru.md)

---

## 1. Аппаратная платформа (`Trigorilla Spe A V1.0.0`)

| Компонент | Характеристики |
|---|---|
| SoC | Allwinner R528 (`sun8iw20p1`), 2× Cortex-A7 @ 1,008 ГГц (ARMv7, NEON/VFPv4) |
| ОЗУ | 128 МиБ DDR3 всего (~109 МиБ доступно Linux, без swap) |
| Память | ~7,3 ГиБ eMMC (`mmcblk0`), squashfs `/rom` + ext4 `/overlay` (`rootfs_data`) + `UDISK` |
| MCU реального времени | Встроенный **Xtensa HiFi4 DSP** со стоковым `dsp0A.bin` (база Klipper `28f60f7e`, 200 МГц) |
| Дисплей и тач | 4,3″ `480×272` TFT в вертикальной ориентации (`272×480`), `/dev/fb0` (32 bpp, без DRM/GPU), 4-проводной резистивный тач `/dev/input/event0`, подсветка PWM6, пьезозуммер PWM4 |
| Сеть | USB Wi-Fi `RTL8723DU` (`wlan0`) |
| Драйверы и датчики | 4× TMC2209 (однопроводной UART через DSP) + встроенный акселерометр `LIS2DW12` на `spidev1.0` |

U-Boot при каждой загрузке запускает `dsp0A` (`bootr`) и ядро Linux `bootA` (`bootm`). Kobra OS **не перепрошивает** BootROM, U-Boot, ядро Linux, `/rom` и `dsp0A.bin`.

---

## 2. Программный стек Kobra OS

```text
+-------------------------------------------------------------------+
|  Mainsail v2.19.0 (Браузер)       Atelier Dark UI (272x480 /fb0)  |
|             |                                   |                 |
|        Nginx 1.22.1                     Slint SoftwareRenderer    |
|             |                                   |                 |
|             +-----------> Moonraker v0.11.0 <---+                 |
|                             |          |                          |
|                    klippy.sock     supervisord_cli IPC            |
|                             |          |                          |
|             +---------------+     kobra-supervisor (Rust musl)    |
|             v                       - /dev/watchdog (16 с)        |
|      Klipper v0.14.0                - подтверждение A/B-слотов    |
| (4 патча, nix/klipper-patches)      - Wi-Fi / USB hotplug         |
|        |         |                                                |
|   /dev/pts/N   klipper_mcu (Linux MCU -> LIS2DW12 spidev1.0)      |
|        |                                                          |
|   dsp_bridge (Rust musl, адаптер протокола v0.14 <-> 28f60f7e)    |
|        |                                                          |
|   /dev/dsp_debug + /dev/rpmsg0 + кольцевые буферы KBUF            |
+--------|----------------------------------------------------------+
         v
   Стоковый HiFi4 DSP (dsp0A.bin, без изменений)
```

### Основные компоненты

- **`dsp_bridge`** (`dsp_bridge/`): статический ARMv7 musl бинарник на Rust. Владеет эксклюзивным доступом (`flock`) к `/dev/dsp_debug`, `/dev/rpmsg0` и разделяемым кольцам KBUF. Держит RPMsg открытым (`ReconnectPolicy::Persist`) при перезапусках Klipper, не вызывая пересоздание endpoint в vendor-драйвере.
- **`kobra-supervisor`** (`dsp_bridge/src/bin/kobra-supervisor.rs`): статический ARMv7 musl супервизор. Обслуживает аппаратный `/dev/watchdog` (16 с), управляет сервисами независимо (перезапуск UI или Moonraker не прерывает печать), отслеживает зависание сокета Klipper (`klipper-unresponsive`), подтверждает пробные A/B-слоты, поднимает Wi-Fi (`wpa_supplicant` + `udhcpc`) и обслуживает IPC `supervisord_cli` для Moonraker.
- **Переносимый ARMv7 Runtime** (`nix/runtime-armv7.nix`, `nix/firmware-bundle.nix`): самодостаточная среда Debian Bookworm `armhf` (glibc 2.36 + Python 3.11 + `c_helper.so` + `python3-numpy` + `klipper_mcu` + Nginx + `iproute2`), работающая поверх заводского ядра Tina Linux 5.4.61 без изменения системных библиотек.
- **Atelier Dark UI** (`ui/`): статический ARMv7 musl Rust + Slint `SoftwareRenderer` с предрастрированными шрифтами (`IBM Plex Sans`, `JetBrains Mono`) и SVG, zero-copy выводом в `/dev/fb0` с поворотом `Rotate90`, событийным `poll()` (0% CPU в простое) и RSS ~4,3 МиБ.

---

## 3. Совместимость Klipper v0.14.0 со стоковым `dsp0A.bin`

Стоковый `dsp0A.bin` отдаёт словарь протокола Klipper эпохи `28f60f7e`, унаследованный от шаблона STM32F446. Протокольный адаптер `dsp_bridge/src/protocol.rs` прозрачно устраняет расхождения без патчей Klipper:

1. **Аппаратные поправки словаря для R528:**
   - `CLOCK_FREQ`: замена с `180000000` на реальные **200 000 000 Гц**.
   - `RECEIVE_WINDOW`: задаётся **192 байта** (отсутствует в заводском словаре), ограничивая число кадров «в полёте», чтобы единичный повтор не вызывал лавину NAK в стоковом `dsp0A.bin` (обработчик NAK в DSP печатает дампы обоих 4-КиБ колец KBUF через `printf` и тормозит DSP на ~35–45 мс на каждый кадр).
   - `enumerations.pin`: замена с 16 пинов/порт (`PA0..PH15`) на **32 пина/порт** (`PA0..PG31`, включая GPADC `PB13=45`, `PB14=46`).
   - Удалены неприменимые к R528 `RESERVE_PINS_crystal` / `RESERVE_PINS_USB`.
2. **Трансляция протокола (`28f60f7e` ↔ `v0.14.0`):**
   - Транслирует формат ответа `config` и команды `config_stepper` между Klipper `v0.14.0` и стоковым DSP, не подделывая неподдерживаемые функции (`STEPPER_STEP_BOTH_EDGE`, `config_pwm_out`).
3. **Надёжный UART для TMC2209:**
   - Снижает скорость UART в `config_tmcuart` до **14400 бод** (`--tmcuart-baud 14400` по умолчанию, интервал бита в 2,8 раза шире штатных 40 кбод) и логирует статистику `tmcuart_response`, испорченных джиттером шаговых прерываний, пропуская ответы без изменений для быстрого повтора в Klipper (~11 мс вместо 0,5 с / 5 с таймаута `RetryAsyncCommand`). В паре с патчем `nix/klipper-patches/0004-tmc-uart-bitbang-retries.patch` (повторы со сдвигом фазы в `tmc_uart.py` и терпимость `TMCErrorCheck` к транзиентным ошибкам чтения UART) реальные аварии драйверов по-прежнему немедленно останавливают принтер, а помехи программного UART не срывают многочасовую печать.
4. **Защита кадрирования при ретрансмитах и записи в кольцо:**
   - Убирает ведущий синхробайт `0x7e`, который Klipper добавляет перед ретрансмитом (обход ошибки переполнения длины 64-байтного кадра в стоковом `dsp0A.bin`), и ограничивает записи в `ArmBuf` границами целых кадров Klipper, чтобы кадр никогда не разрывался посередине.
5. **Безопасный `FIRMWARE_RESTART` после `shutdown` / `M112`:**
   - Стоковый `dsp0A.bin` не умеет горячо перезапускаться в ОЗУ после `shutdown`. При получении `FIRMWARE_RESTART` мост отправляет аварийную остановку DSP, закрывает RPMsg и инициирует чистую перезагрузку SoC через `kobra-supervisor`, чтобы U-Boot заново поднял DSP.

Детали транспорта, кольцевых буферов и локального симулятора описаны в [dsp_bridge/docs/ARCHITECTURE.md](../../dsp_bridge/docs/ARCHITECTURE.md) и [dsp_bridge/docs/KLIPPER_COMPAT.md](../../dsp_bridge/docs/KLIPPER_COMPAT.md).
