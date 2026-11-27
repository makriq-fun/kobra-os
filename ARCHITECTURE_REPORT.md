# Архитектура Anycubic Kobra 2 Pro (Trigorilla Spe A V1.0.0, 3.1.5): Linux, DSP HiFi4 и путь к оригинальному Klipper

**Дата:** 2026-11-27  
**Устройство:** Anycubic Kobra 2 Pro, плата Trigorilla Spe A V1.0.0, заводская прошивка 3.1.5  
**Доступ:** root по SSH на живом принтере (192.168.3.45), без перепрошивки и без активации нагревателей/двигателей  
**Главный вывод:** заводской «движок печати» — это **Klipper-совместимый MCU на DSP HiFi4** плюс C++-порт Klipper-host в `/app/app`. DSP уже понимает стандартный протокол Klipper; для оригинального Klipper не нужно перепрошивать DSP — нужен транспортный мост между Linux и DSP.

---

## 0. Краткий ответ

1. **Заводской движок не является проприетарным планировщиком.** В DSP-прошивке найден сжатый словарь Klipper `v0.9.1-616-g28f60f7e` (65 команд, 24 ответа), стандартный последовательный протокол Klipper (длина, seq, CRC16, `0x7e`) и таблица обработчиков, соответствующая командам Klipper (`queue_step`, `config_stepper`, `set_next_step_dir`, `config_tmcuart`, `endstop_home`, `trsync_*` и т.д.).
2. **Оригинальный Klipper-host совместим с заводским DSP** при использовании версии host, соответствующей словарю: commit `28f60f7e` (Klipper `v0.9.1-616`, 2021-07-09; сборка FluiddPi 2022-04-08). Сигнатуры команд совпадают. Более новый Klipper потребует небольшого патча (`config_spi`, `query_adxl345`; для ADXL345 также другая схема `query_adxl345_status`).
3. **DSP перепрошивать не нужно и не рекомендуется.** Он уже реализует Klipper MCU; порт оригинального Klipper на Xtensa HiFi4 потребовал бы проприетарный toolchain, HAL и риск для железа, не давая функционального выигрыша.
4. **Rinkhals в исходном виде к Spe A неприменим:** он рассчитан на Spe B / RV1106 / uClibc / GoKlipper. Переиспользовать можно Moonraker, Mainsail/Fluidd, идеи app-system и установщика, но не бинарники и не SWU-триггер.
5. **Buildroot возможен, но первый шаг — не он.** Практичный путь: сохранить U-Boot, vendor-kernel и DSP, заменить `/app/app` на `dsp_bridge` + Klipper-host + Moonraker + Mainsail/Fluidd; затем при желании собрать минимальный rootfs на vendor-kernel. Mainline-ядро без vendor-драйверов (`DSP_DEBUG`, `KBUF`, `RPMSG_SUNXI_AMP`, `DISP2_SUNXI`, `TOUCHSCREEN_SUNXI`) рискованно.
6. **Главный дефицит — RAM (128 МБ).** Полный стек Klipper + Moonraker + Mainsail на 128 МБ помещается с трудом; нужно отключить stock app, cloud, camera/WebRTC, Bluetooth, MTP и tinatest, а при необходимости добавить zram или вынести Moonraker на соседнее устройство.

---

## 1. Методика и границы исследования

Использовано:

- чтение живой системы по SSH: `/proc`, `/sys`, Device Tree, разделы eMMC, процессы, сокеты, `dmesg`, конфиги;
- извлечение разделов `boot0`, `bootA`, `env`, `dsp0A/B` и сравнение с заводским SWU;
- декомпиляция `/app/app` (ARM32, Ghidra 12.2) и `dsp0` (Xtensa, Ghidra 12.2);
- извлечение zlib-словаря Klipper из DSP и разбор таблицы команд;
- сравнение сигнатур с исходниками Klipper на commit `28f60f7e` и с текущим Klipper.

Ограничения:

- нагрев и двигатели **не активировались**;
- прошивка не менялась, DSP не перепрошивался;
- живой мост Linux↔DSP не запускался, чтобы не мешать работающему принтеру; выводы о совместимости протокола статические, но опираются на машинный код и извлечённый словарь.

Артефакты: [`notes/live/`](/home/max/Projects/Kobra-root/notes/live), [`artifacts/fw_analysis/`](/home/max/Projects/Kobra-root/artifacts/fw_analysis), [`firmware/K2P_3.1.5/`](/home/max/Projects/Kobra-root/firmware/K2P_3.1.5).

---

## 2. Аппаратная платформа и загрузка

### 2.1. SoC, память, eMMC

| Параметр | Значение | Источник |
|---|---|---|
| SoC | Allwinner R528 (`sun8iw20p1`), 2× Cortex-A7, ARMv7, NEON/VFPv4 | [`system.txt`](/home/max/Projects/Kobra-root/notes/live/system.txt) |
| Тактовая частота CPU | 1.008 ГГц (`cpux`), OPP до ~1.2 ГГц | [`clocks_mem.txt`](/home/max/Projects/Kobra-root/notes/live/clocks_mem.txt) |
| RAM | 128 МБ DRAM; `MemTotal` 111 532 КБ, CMA 8 МБ | `/proc/meminfo` |
| eMMC | 7 634 944 КБ (~7.3 ГиБ), `mmcblk0` | [`system.txt`](/home/max/Projects/Kobra-root/notes/live/system.txt) |
| Wi-Fi/BT | RTL8723DU (USB), модули `8723du.ko`, `rtk_btusb.ko` | [`kernel.txt`](/home/max/Projects/Kobra-root/notes/live/kernel.txt) |
| Экран | RGB LCD 480×272, framebuffer 480×544×32 (двойной буфер) | [`tty_fb.txt`](/home/max/Projects/Kobra-root/notes/live/tty_fb.txt), [`k2pro.dts`](/home/max/Projects/Kobra-root/notes/live/k2pro.dts) |
| Тачскрин | резистивный `sunxi-ts` через RTP, `event0`, tslib | [`tty_fb.txt`](/home/max/Projects/Kobra-root/notes/live/tty_fb.txt) |

### 2.2. Разделы eMMC

| Раздел | Имя | Размер | Назначение |
|---|---|---:|---|
| `mmcblk0p1` | `boot-resource` | 6 300 КБ | bootlogo, magic |
| `p2` | `env` | 252 КБ | U-Boot env |
| `p3` | `env-redund` | 252 КБ | резервный env |
| `p4` | `bootA` | 6 300 КБ | Android bootimg: kernel + ramdisk |
| `p5` | `rootfsA` | 131 166 КБ | squashfs rootfs (read-only) |
| `p6` | `dsp0A` | 1 008 КБ | ELF прошивки DSP |
| `p7` | `bootB` | 6 300 КБ | B-слот |
| `p8` | `rootfsB` | 131 166 КБ | B-слот |
| `p9` | `dsp0B` | 1 008 КБ | B-слот DSP (идентичен p6) |
| `p10` | `rootfs_data` | 131 166 КБ | ext4 overlay (`/overlay`) |
| `p11` | `user` | 131 166 КБ | ext4 `/user` (конфиги, сертификаты, история) |
| `p12` | `private` | 1 008 КБ | приватный раздел |
| `p13` | `UDISK` | 7 067 103 КБ | ext4 `/mnt/UDISK` (G-code, файлы) |

`dsp0A` и `dsp0B` побайтово идентичны (`md5 37bad15448faf1541e3d6b3eba08e277`), см. [`system.txt`](/home/max/Projects/Kobra-root/notes/live/system.txt) и [`dsp_sys.txt`](/home/max/Projects/Kobra-root/notes/live/dsp_sys.txt).

### 2.3. Цепочка загрузки

Подтверждено по U-Boot env ([`env.bin`](/home/max/Projects/Kobra-root/notes/live/env.bin)) и `dmesg`:

```
BROM
  → boot0 (eMMC boot0, 4 МБ)
  → U-Boot 2018.05
      bootcmd = run setargs_mmc boot_dsp0 boot_normal
      boot_dsp0  = sunxi_flash read 43000000 ${dsp0_partition}; bootr 43000000 0 0
      boot_normal= sunxi_flash read 43000000 ${boot_partition};  bootm 43000000
  → DSP: U-Boot загружает ELF dsp0A в 0x43000000 и запускает через bootr
  → Linux: bootA (Android bootimg) → kernel 5.4.61 → /sbin/init (procd)
  → /etc/rc.local → /app/app &
```

Ключевые следствия:

- **DSP запускается U-Boot, а не Linux.** В ядре `CONFIG_REMOTEPROC` не включён; есть только `CONFIG_RPMSG`, `CONFIG_RPMSG_SUNXI_AMP`, `CONFIG_DSP_DEBUG`. Поэтому при замене rootfs нельзя терять `boot_dsp0`/`dsp0A`.
- Kernel command line: `root=/dev/mmcblk0p5`, `init=/sbin/init`, `cma=8M`, `androidboot.dramsize=128`, A/B-разметка.
- `/etc/rc.local` — единственная точка запуска stock-приложения; его замена/отключение — точка перехвата управления.

### 2.4. Device Tree: DSP и разделяемая память

Из [`k2pro.dts`](/home/max/Projects/Kobra-root/notes/live/k2pro.dts):

| Узел | Адрес/размер | Комментарий |
|---|---|---|
| `reserved-memory/dsp0@42000000` | `0x42000000`, 1 МБ, `no-map` | память DSP |
| `reserved-memory/dsp_share_space` | `0x42100000`, 64 КБ | share space |
| `share_space@0x42100000` | регионы `0x42100000+0x1000`, `0x42101000+0x1000`, `0x42102000+0xe000` | три окна share space |
| `soc@3000000/dsp0@0` | `sunxi,sunxi-remote-proc` | remote-proc, без Linux remoteproc |
| `msgbox@3003000` | `0x3003000` | msgbox AMP |
| `dsp0_gpio_int` | PB, PC, PD, PE, PF, PG | GPIO-прерывания DSP→ARM |
| `lcd0@5461000` | 480×272, RGB | `SLM4_3TFT480272_97_F_480x272` |
| `rtp@2009c00` | резистивный тач | `sunxi-ts` |

`dsp` clock в `clk_summary` — 600 МГц (ядро DSP). Словарь Klipper объявляет `CLOCK_FREQ=180000000` — это контракт host↔MCU по таймеру, а не тактовая частота ядра; фактическую таймерную частоту нужно подтвердить через `get_clock`/`get_uptime` (следующий этап).

---

## 3. Заводская Linux-система

### 3.1. Ядро и драйверы

- Linux **5.4.61** (`TinaLinux`, `armv7l`), собран OpenWrt/Linaro GCC 6.4.1.
- `CONFIG_PREEMPTION=y`, SMP, NEON, VFPv3.
- Ключевые vendor-драйверы (встроены, не модули):
  - `CONFIG_DSP_DEBUG=y`, `CONFIG_DSP_LOG_DEBUG=y` — `/dev/dsp_debug`;
  - `CONFIG_KBUF=y`, `CONFIG_KBUF_TYPE_NONCACHE=y` — `/dev/kbuf-mgr-0`, `/dev/kbuf-map-*`;
  - `CONFIG_RPMSG=y`, `CONFIG_RPMSG_CHAR=y`, `CONFIG_RPMSG_SUNXI_AMP=y` — `/dev/rpmsg*`;
  - `CONFIG_ION=y`, `CONFIG_ION_CMA_HEAP=y` — ION-буферы;
  - `CONFIG_DISP2_SUNXI=y` — framebuffer/display;
  - `CONFIG_TOUCHSCREEN_SUNXI=y` — резистивный тач;
  - `CONFIG_RTL8723DU=m`, `CONFIG_BT_HCIBTUSB_RTLBTUSB=m` — Wi-Fi/BT.
- Нет `CONFIG_REMOTEPROC`, нет `CONFIG_DRM`, нет swap/zram, нет `CONFIG_MODULE_SIG`.
- `CONFIG_CMA=8M`; `CmaTotal 8192 кБ`, свободно ~2.2 МБ в момент съёмки.

Полный конфиг: [`kconfig.gz`](/home/max/Projects/Kobra-root/notes/live/kconfig.gz); выжимка: [`kernel.txt`](/home/max/Projects/Kobra-root/notes/live/kernel.txt).

### 3.2. Init, сервисы, файловая система

- Init: OpenWrt `procd`, `ubusd`, `netifd`, `logd`, `askfirst/login`.
- Rootfs: squashfs 46.5 МБ (read-only) + overlay ext4 120 МБ; `/user` 120 МБ; `/mnt/UDISK` 6.5 ГБ.
- В rootfs **нет** Python, gcc, opkg; всё, что нужно для Klipper/Moonraker, придётся добавлять в overlay или собирать в Buildroot.
- Процессы в покое: `/app/app` (RSS ~17 МБ, 24 потока), `tinatest` (`tt`, RSS ~2.5 МБ), `wpa_supplicant`, `ntpd`, `MtpDaemon`, `dropbear` (наш), `logd`, `netifd`.
- `/dev/watchdog` открыт приложением; при замене app нужен свой watchdog-клиент или отключение watchdog.

### 3.3. Сеть и локальные сервисы

Подтверждено [`net.txt`](/home/max/Projects/Kobra-root/notes/live/net.txt) и `netstat`:

| Порт | Процесс | Назначение |
|---|---|---|
| 22/tcp | dropbear (наш) | SSH |
| 8887/tcp | `tinatest` (`tt`) | тестовый фреймворк Tina, **не API принтера** |
| 8888/tcp | `tinatest` (`tt`) | тестовый фреймворк Tina, **не API принтера** |
| 45783/udp | `/app/app` | локальный UDP (вероятно ICE/STUN/WebRTC) |
| исходящие | `/app/app` | MQTT 8883, AWS Kinesis/WebRTC, cloud |

Это важная поправка к предыдущему отчёту: **8887/8888 не принадлежат `/app/app`**. В текущем cloud-режиме у принтера нет локального HTTP/WebSocket API для G-code. Приложение содержит классы `ServerSocket`/`ClientConnection`, но слушающий TCP-сокет не поднят; `/proc/net/unix` показывает только `wpa_supplicant`, `ubus` и `/dev/log`, без управляющего сокета принтера. Это, вероятно, LAN/WebRTC-путь, который активируется только в LAN-режиме и не даёт полноценную консоль G-code.

### 3.4. Экран и тачскрин

- `/dev/fb0`: 480×544, 32 bpp (двойной буфер для 480×272).
- LCD: RGB, 480×272, PWM-подсветка.
- Тачскрин: `sunxi-ts` (RTP), `event0`, tslib-фильтры (`linear`, `dejitter`, `median`, `iir`, `pthres`), калибровка `/tmp/pointercal`.
- Stock UI рисуется самим `/app/app` через framebuffer/FreeType; отдельного Qt/Wayland/X11 нет.

---

## 4. Заводской движок печати `/app/app`

### 4.1. Общие свойства

| Параметр | Значение |
|---|---|
| Файл | `/app/app`, 5 026 100 байт |
| Формат | ELF32 ARM EABI5, hard-float, dynamically linked, interpreter `/lib/ld-linux-armhf.so.3` |
| libc | glibc 2.23 |
| Символы | stripped; C++ RTTI сохранён |
| Потоки | 24 |
| RSS | ~17 МБ |
| Открытые устройства | `/dev/fb0`, `/dev/input/event0`, `/dev/spidev0.0`, `/dev/spidev1.0`, `/dev/dsp_debug`, `/dev/kbuf-mgr-0`, `/dev/kbuf-map-1-test`, `/dev/rpmsg_ctrl0`, `/dev/rpmsg0`, `/dev/watchdog` |

Источники: [`appproc.txt`](/home/max/Projects/Kobra-root/notes/live/appproc.txt), [`appcfg.txt`](/home/max/Projects/Kobra-root/notes/live/appcfg.txt), [`processes.txt`](/home/max/Projects/Kobra-root/notes/live/processes.txt).

### 4.2. Это C++-порт Klipper-host

В бинарнике присутствуют RTTI-имена и строки, соответствующие почти всем модулям Klipper:

- `GCodeDispatch`, `GCodeMove`, `GCodeIO`, `ToolHead`, `CartKinematics`;
- `PrinterHeaters`, `PrinterExtruder`, `PrinterHeaterBed`, `Heater`, `Fan`, `ControllerFan`;
- `PrinterStepperEnable`, `DumpStepper`, `TMCCommandHelper`, `TMCVirtualPinHelper`, `DSP_TMC`, `DSP_TMC_uart`;
- `BedMesh`, `BedMeshCalibrate`, `PrinterProbe`, `Probe`, `SafeZHoming`, `QueryEndstops`;
- `InputShaper`, `ResonanceTester`, `ADXL345`, `lis2dw12`;
- `MCU`, `McuChip`, `ClockSync`, `SecondarySync`;
- `DSP_motor`, `DSP_pwm`, `DSP_gpio`, `DSP_adc`, `DSP_I2C`, `DSP_SPI`, `DSP_counter`, `DSP_event`, `DSP_limit`, `DSP_single_uart`, `DSP_bus_gpio`, `DSP_analog_mux`, `DSP_scaled_adc`.

То есть это не «похожий на Klipper» движок, а **порт Klipper-host на C++** с заменой MCU-транспорта на DSP-интерфейс. Конфиг `printer.cfg` — почти стандартный Klipper-конфиг:

```ini
[mcu]
mem_interface : mem_interface_DSP

[stepper_x]
step_pin : PE1
dir_pin : PE0
enable_pin : !PE14
endstop_pin : !PE8
microsteps : 16
step_distance : 0.01
...
[tmc2209 stepper_x]
tx_pin : PE4
uart_pin : PE5
uart_address : 0
...
[adxl345 X]
spi_bus : spi1
adxl_type : lis2dw12
...
```

Полные конфиги: [`printer.cfg`](/home/max/Projects/Kobra-root/notes/live/printer.cfg), [`user_printer.cfg`](/home/max/Projects/Kobra-root/notes/live/user_printer.cfg), [`unmodifiable.cfg`](/home/max/Projects/Kobra-root/notes/live/unmodifiable.cfg).

### 4.3. Путь G-code и отсутствие внешнего API

- G-code обрабатывается внутри процесса: `GCodeIO` читает файлы с `/mnt/UDISK`, `GCodeDispatch` разбирает команды, `GCodeMove`/`ToolHead` планируют движение, `MCU` отправляет команды в DSP.
- Внешнего API для G-code нет: нет TCP-сервера, нет Unix-сокета, нет файла-очереди, который можно было бы использовать как консоль.
- `ServerSocket`/`ClientConnection`/`WebRequest` в бинарнике относятся к cloud/WebRTC/LAN-инфраструктуре; в текущем режиме слушающий TCP-сокет не поднят.
- Облако: MQTT `mqtt-universe.anycubic.com:8883` с клиентскими сертификатами `/user/client.crt|key`, AWS Kinesis WebRTC, libwebsockets, Mongoose.
- Вывод: **для локального управления stock app нужно либо патчить, либо заменять**. Патч монолитного stripped C++-бинарника сложнее, чем реализовать транспортный мост к DSP.

### 4.4. Что теряется при замене app

Stock app — это одновременно host, UI, cloud-клиент и камера/WebRTC. При замене на Klipper+Moonraker теряются/требуют замены:

- stock touch UI и его экраны;
- Anycubic cloud, удалённая камера, WebRTC;
- фирменные host-модули: `[auto_leveling]`, `[bed_mesh_probe]`, `[flow_calibration]`, `material_breakage_detection`, `[system]`, `printer_para`, `BreakSave` и т.п.;
- OTA Anycubic и привязка к аккаунту (это как раз цель проекта).

Стандартные Klipper-функции (движение, TMC2209, нагреватели, вентиляторы, endstop/probe, bed mesh, input shaper, PID) остаются.

---

## 5. DSP HiFi4: прошивка, протокол и транспорт

### 5.1. Образ DSP

| Параметр | Значение |
|---|---|
| Файл | `dsp0A` / `dsp0B`, 1 032 192 байт (раздел 1 МБ) |
| Формат | ELF32, Tensilica Xtensa, statically linked, stripped |
| Entry | `0x400660` |
| Секции | `.text` @ `0x32008b50` (0x1390c), `.rodata` @ `0x320005a0` (0x430c), `.bss` @ `0x3201c460` (0xcd60) |
| Компилятор | Xtensa XCC 14.04 (RI-2020.4), `-O0 -g2` |
| RTOS | FreeRTOS Xtensa v1.7 |
| Ядро | `aw_axi_cfg0`, `HW_VERSION="LX7.1.4"` |

Исходные пути в `.comment` (подтверждают структуру): `projects/r528/dsp0/src/main.c`, `bus/msgboxx.c`, `bus/share_space.c`, `bus/usb_bulk.c`, `bus/uart.c`, `hal_call/{adc,limit,gpio,i2c,pins,pwm,adxl345,spi_software,spi,temperature,suart}.c`, `printer/{base,cmds,temp,debug,pulse_counter,scheder,motor,event,led}.c`, `ui/{buttons,lcd1,lcd2}.c`, `board/{adc,chip,gpio,hard_pwm,i2c,spi,watchdog}.c`.

Файлы: [`dsp0A.bin`](/home/max/Projects/Kobra-root/notes/live/dsp0A.bin), [`strings_all.txt`](/home/max/Projects/Kobra-root/artifacts/fw_analysis/dsp/strings_all.txt).

### 5.2. DSP — это Klipper MCU

В образе найден сжатый zlib-словарь Klipper. Он извлекается по указателям:

- `0x32008dd0` → `0x32003750` — данные словаря;
- `0x32008dc8` → `0x32004128` — длина `0x9d8` (2 520 байт);
- после zlib: 6 581 байт JSON.

Содержимое:

```
version: v0.9.1-616-g28f60f7e-dirty-20220408_035823-fluiddpi
MCU: stm32f446xx
CLOCK_FREQ: 180000000
commands: 65
responses: 24
enumerations: 5
```

Это **стандартный словарь Klipper**. `MCU=stm32f446xx` —унаследованная константа сборки (Anycubic собрал MCU-код из конфигурации STM32F446 и заменил HAL на Xtensa/FreeRTOS); на протокол она не влияет.

Артефакты:

- [`dsp_dictionary.json`](/home/max/Projects/Kobra-root/artifacts/fw_analysis/dsp/dsp_dictionary.json) — распакованный словарь;
- [`dsp_dictionary.zlib`](/home/max/Projects/Kobra-root/artifacts/fw_analysis/dsp/dsp_dictionary.zlib) — исходные 2 520 байт;
- [`command_table.txt`](/home/max/Projects/Kobra-root/artifacts/fw_analysis/dsp/command_table.txt) — таблица ID → сигнатура → обработчик;
- [`tools/extract_dsp.py`](/home/max/Projects/Kobra-root/tools/extract_dsp.py) — воспроизводимый извлекатель.

### 5.3. Таблица команд

В `.text` @ `0x32003430` лежит массив 66 записей по 12 байт:

```c
struct command_entry {
    uint8_t  id;          // 0..65
    uint8_t  nargs;       // число аргументов
    uint16_t flags;       // тип/упаковка
    uint32_t param_desc;  // указатель на описание типов
    void   (*handler)();  // обработчик
};
```

Запись 0 не используется; записи 1..65 соответствуют словарю. Примеры (полный список — в [`command_table.txt`](/home/max/Projects/Kobra-root/artifacts/fw_analysis/dsp/command_table.txt)):

| ID | Сигнатура | Обработчик |
|---:|---|---|
| 1 | `identify offset=%u count=%c` | `0x3200c20c` |
| 2 | `finalize_config crc=%u` | `0x3200c088` |
| 8 | `endstop_query_state oid=%c` | `0x3200a584` |
| 11 | `config_spi oid=%c pin=%u` | `0x3200b2d0` |
| 13 | `endstop_home oid=%c clock=%u sample_ticks=%u sample_count=%c rest_ticks=%u pin_value=%c trsync_oid=%c trigger_reason=%c` | `0x3200a4d8` |
| 17 | `queue_step oid=%c interval=%u count=%hu add=%hi` | `0x3200dc10` |
| 30 | `trsync_start oid=%c report_clock=%u report_ticks=%u expire_reason=%c` | `0x3200e090` |
| 42 | `config_stepper oid=%c step_pin=%c dir_pin=%c invert_step=%c` | `0x3200db6c` |
| 60 | `set_next_step_dir oid=%c dir=%c` | `0x3200dd0c` |
| 61 | `config_tmcuart oid=%c rx_pin=%u pull_up=%c tx_pin=%u bit_time=%u` | `0x3200ba64` |
| 64 | `config_i2c oid=%c i2c_bus=%u rate=%u address=%u` | `0x3200ab20` |

Декомпиляция подтверждает семантику:

- `F_3200dc10` — `queue_step`: находит stepper по `oid`, добавляет move в очередь, учитывает направление, планирует шаги;
- `F_3200db6c` — `config_stepper`: аллоцирует структуру stepper (0x4c байт), настраивает step/dir/invert;
- `F_3200dd0c` — `set_next_step_dir`: меняет бит направления;
- `F_3200c20c` — `identify`: отдаёт словарь по offset/count через `identify_response`.

См. [`artifacts/fw_analysis/dsp/all/`](/home/max/Projects/Kobra-root/artifacts/fw_analysis/dsp/all).

### 5.4. Последовательный протокол Klipper

В DSP реализован стандартный Klipper serial-протокол. Декомпилированная `F_3200c860` проверяет:

- длина пакета 5..64;
- байт seq с маской `0x0f` и битом `0x10` (destination);
- CRC16-CCITT по `len-3` байтам;
- завершающий `0x7e`;
- ответ `nak` при неверном seq, `error crc` при неверной CRC, `error MESSAGE_SYNC` при неверном sync;
- `F_3200c710` собирает пакет: `[len][seq][payload][crc_hi][crc_lo][0x7e]`.

Это ровно формат Klipper (`MESSAGE_MIN=5`, `MESSAGE_MAX=64`, `MESSAGE_SYNC=0x7e`). Следовательно, DSP можно подключить к стандартному Klipper-host, если обеспечить байтовый транспорт.

### 5.5. Транспорт Linux↔DSP

Транспорт — не UART, а комбинация **share space + kbuf/ION + msgbox/rpmsg**. Восстановлено по декомпиляции `/app/app`:

1. **`/dev/dsp_debug`** (char 248:0, драйвер `debug_dsp_dev_*`):
   - `ioctl(fd, 1, &buf)` и `ioctl(fd, 3, &buf)` выбирают окна share space;
   - `mmap(fd, 0x1000, ...)` даёт 4 КБ страницу управления;
   - в page + `0xff4` / `+0xff8` / `+0xffc` записываются физические адреса ArmBuf/DspBuf и состояние (1/2).

2. **kbuf** (или ION):
   - `open("/dev/kbuf-mgr-0")`, `ioctl(0x100, &buf)` — создать буфер (имя, длина 0x4000, тип 1);
   - `open("/dev/kbuf-map-%d-%s")`, `mmap` — получить виртуальный адрес;
   - 16 КБ делятся на два 4 КБ кольца: ArmBuf (Linux→DSP) и DspBuf (DSP→Linux);
   - данные занимают `0x00c..0xff3`, заголовок кольца — `+0xff4` (write), `+0xff8` (read), `+0xffc` (state).

3. **rpmsg/msgbox**:
   - `open("/dev/rpmsg_ctrl0")`, `ioctl(0x4028b501, ...)` создаёт endpoint с именем `msgbox_demo`;
   - сканируется `/sys/class/rpmsg/rpmsg*`, ищется `name=msgbox_demo`, открывается `/dev/rpmsgN`;
   - doorbell (дверной звонок) — 4 байта: два `uint16` (индексы колец), запись в rpmsg fd;
   - DSP отвечает такими же 4-байтовыми сообщениями; `poll`/`read` в приложении обновляет индексы.

4. **Альтернативный UART**: `/dev/ttyS2` 115200 (`init_dsp_uart`) — отладочный/резервный путь; в нормальном режиме не используется.

Ключевые декомпилированные функции:

- [`F_0002fb1c.c`](/home/max/Projects/Kobra-root/artifacts/fw_analysis/app/at/F_0002fb1c.c) — `init_dsp_kbuf`;
- [`F_0002de04.c`](/home/max/Projects/Kobra-root/artifacts/fw_analysis/app/F_0002de04.c) — mmap/ioctl и запись заголовка;
- [`F_0002e0bc.c`](/home/max/Projects/Kobra-root/artifacts/fw_analysis/app/at/F_0002e0bc.c) — handshake;
- [`F_0002e728.c`](/home/max/Projects/Kobra-root/artifacts/fw_analysis/app/at/F_0002e728.c) — запись в кольцо + doorbell (дверной звонок);
- [`F_0002e688.c`](/home/max/Projects/Kobra-root/artifacts/fw_analysis/app/at/F_0002e688.c) — чтение кольца и проверка Klipper-пакета;
- [`F_000308a8.c`](/home/max/Projects/Kobra-root/artifacts/fw_analysis/app/at/F_000308a8.c) — 4-байтовый doorbell;
- [`F_000309c4.c`](/home/max/Projects/Kobra-root/artifacts/fw_analysis/app/at/F_000309c4.c) — приём doorbell от DSP.

Схема:

```
Klipper serial bytes
        │
        ▼
  dsp_bridge (userspace)
        │  ArmBuf ring (4K) / DspBuf ring (4K)
        ▼
  /dev/dsp_debug page  ──►  DSP share space 0x42100000
        │  rpmsg "msgbox_demo" (4-byte doorbell)
        ▼
  DSP firmware (Klipper MCU)
```

### 5.6. Безопасность и ограничения DSP-протокола

- Словарь и протокол **не подписаны**; подпись SWU защищает обновление, но root может записать `dsp0A/B`. Это риск при экспериментах; перед любыми изменениями — backup.
- DSP не имеет Linux remoteproc; после старта U-Boot его нельзя штатно перезагрузить из Linux (нужен `bootr`/reset GPIO или перезагрузка).
- Watchdog: приложение открывает `/dev/watchdog`; DSP, вероятно, ждёт heartbeat/doorbell (дверной звонок). При замене app нужно реализовать тот же темп обмена, иначе возможен reset.
- `CLOCK_FREQ=180 МГц` — контракт с host; фактическое ядро DSP 600 МГц. Первый безопасный тест — `get_uptime`/`get_clock`, затем `M105`/`M114`, без нагрева/движения.

---

## 6. Совместимость заводского DSP с оригинальным Klipper

### 6.1. Словарь — это контракт

Klipper-host при подключении:

1. отправляет `identify offset=... count=...`;
2. получает `identify_response` с zlib-словарём;
3. строит карту команд и использует ID из словаря;
4. проверяет сигнатуры при `lookup_command`/`add_config_cmd`.

Поскольку DSP отдаёт **стандартный словарь Klipper**, host получает ровно те ID и сигнатуры, которые DSP ожидает. Это доказано извлечением и разбором словаря; протокол — стандартный serial. Проверка статическая: живой обмен host↔DSP ещё не запускался, чтобы не мешать работающему принтеру.

### 6.2. Какая версия Klipper подходит

Словарь собран из Klipper `v0.9.1-616-g28f60f7e` (commit `28f60f7e`, 2021-07-09; дата сборки 2022-04-08, FluiddPi). Именно этот host идеально совместим:

| Команда | DSP-словарь | Klipper `28f60f7e` | Текущий Klipper |
|---|---|---|---|
| `config_spi` | `oid pin` (2) | `oid pin` (2) | `oid pin cs_active_high` (3) |
| `query_adxl345` | `oid clock rest_ticks` (3) | `oid clock rest_ticks` (3) | `oid rest_ticks` (2) |
| `trsync_start` | `oid report_clock report_ticks expire_reason` (4) | 4 | 4 |
| `endstop_home` | 8 аргументов | 8 | 8 |
| `config_stepper` | `oid step_pin dir_pin invert_step` (4) | 4 | 4 |
| `config_tmcuart` | `oid rx_pin pull_up tx_pin bit_time` (5) | 5 | 5 |
| `queue_step` | `oid interval count add` | совпадает | совпадает |

Вывод:

- **Рекомендуемый host:** Klipper на commit `28f60f7e` (или ближайший релиз `v0.9.1+616`). Это оригинальный Klipper, просто версия 2021 года, соответствующая заводскому DSP.
- **Современный Klipper** тоже можно использовать, но потребуется патч на 2 сигнатуры (`config_spi`, `query_adxl345`); для ADXL345 в современном host используется другая схема (`query_adxl345_status`), поэтому input shaper потребует большего патча. Версия 2021 проще для первого запуска.

### 6.3. Архитектура моста

Рекомендуемый вариант — **PTY-мост**, не требующий патча Klipper:

```
OrcaSlicer / Mainsail / Fluidd
        │ HTTP/WebSocket
        ▼
     Moonraker
        │ Klipper API socket (/tmp/printer)
        ▼
 Klipper host 28f60f7e
        │ [mcu] serial=/dev/pts/N
        ▼
   dsp_bridge  (C/C++)
        │ /dev/dsp_debug + /dev/kbuf-* + /dev/rpmsg*
        ▼
 Stock DSP firmware (Klipper MCU)
        │ GPIO/PWM/ADC/SPI/I2C/UART
        ▼
 Trigorilla Spe A
```

`dsp_bridge` должен:

1. инициализировать share page (`/dev/dsp_debug`), kbuf-кольца и rpmsg-endpoint `msgbox_demo`;
2. дождаться handshake DSP (`state=1`);
3. создать PTY-пару; Klipper открывает slave как обычный serial;
4. перекладывать байты PTY ↔ ArmBuf/DspBuf, обновлять индексы и отправлять 4-байтовый doorbell;
5. реализовать watchdog/heartbeat и корректный shutdown;
6. не отправлять команды нагрева/движения до отдельного разрешения.

Почему PTY, а не нативный transport-модуль Klipper:

- Klipper уже умеет работать с последовательным MCU; PTY даёт байтовый поток без изменения host;
- overhead на 128 МБ/2×A7 незначителен по сравнению с Python;
- проще отладка (`socat`, `strace`, `cat /dev/pts/N`);
- нативный модуль быстрее, но глубже встраивается в `serialhdl`.

### 6.4. Что будет работать, а что нет

Будет работать (при совпадении версии host):

- движение, steppers, `queue_step`, endstop/probe, `trsync`, homing;
- TMC2209 через `tmcuart_send` (DSP bit-bang UART на PE4/PE5);
- нагреватели/вентиляторы/ADC/термисторы;
- bed mesh, PID, input shaper (ADXL345/LIS2DW12 при наличии модуля и matching host);
- G-code console, job upload, OrcaSlicer через Moonraker;
- Mainsail/Fluidd на телефоне/ПК.

Не будет работать без доработки:

- Anycubic cloud, камера/WebRTC, stock UI;
- фирменные `[auto_leveling]`, `[flow_calibration]`, `material_breakage_detection`, `[system]` — нужно переписать макросами/модулями;
- OTA Anycubic;
- stock touch UI (нужен новый LVGL UI или внешний браузер).

### 6.5. Ресурсы host

- Python 3.8/3.9 + `cffi` + Klipper 2021 + Moonraker + Mainsail/Fluidd.
- Оценка RSS: Klipper 30–50 МБ, Moonraker 30–45 МБ, nginx/uhttpd + статика 5–10 МБ, bridge <2 МБ, LVGL UI 5–10 МБ, система/Wi-Fi/SSH 10–15 МБ.
- Итого ~80–120 МБ; при 128 МБ это на пределе. Нужно отключить stock app, tinatest, cloud, camera/WebRTC, BT, MTP; при OOM — zram или вынос Moonraker на соседний хост.
- Rinkhals на RV1106 (128 МБ) доказывает, что Moonraker + 1–2 приложения + 1–2 клиента работают, но с оговоркой о слабости железа.

---

## 7. Порт самого Klipper на DSP HiFi4

### 7.1. Техническая возможность

Да, теоретически возможно:

- Klipper MCU — переносимый C (`.c`/`.h`), уже портирован на ARM, AVR, RP2040, STM32 и др.;
- DSP имеет 1 МБ памяти, 600 МГц, FreeRTOS, GPIO/PWM/ADC/SPI/I2C/UART;
- Klipper MCU-код по размеру, вероятно, поместится (сотни КБ).

Но:

- нужен **Xtensa XCC** (проприетарный, RI-2020.4) или открытый xtensa-toolchain с поддержкой HiFi4/LX7; стандартный GCC может не собрать;
- нужен новый HAL: таймеры, прерывания, GPIO, PWM, ADC, SPI, I2C, TMC UART, watchdog, clock;
- нужно восстановить pin mapping и калибровки (шаги, термисторы, TMC);
- прошивка `dsp0A/B` — единственный путь; ошибка = потеря DSP, восстановление через UART/FEL/перепрошивку;
- **функционального выигрыша нет**: заводской DSP уже реализует Klipper MCU и поддерживает нужные команды.

### 7.2. Вывод

Порт Klipper на DSP **не рекомендуется** на текущем этапе. Он оправдан только если понадобятся новые MCU-функции, которых нет в заводской прошивке, и если будет получен безопасный способ восстановления DSP. Для цели «оригинальный Klipper + локальное управление» достаточно host-моста.

---

## 8. Rinkhals: что применимо к Spe A

### 8.1. Архитектура Rinkhals

Rinkhals — overlay-прошивка для K3-семейства (RV1106, uClibc, GoKlipper). Основные элементы:

- установка через SWU/`aGVscF9zb3Nf` (K3) или `update` (K2P Spe B);
- распаковка в `/useremain/rinkhals/<version>`;
- `start-rinkhals.sh` → `start.sh`: проверка модели/прошивки, остановка stock-приложений (`K3SysUi`, `gkapi`, `gklib`, `gkcam`), запуск Moonraker/Mainsail/Fluidd, app-system, web-portal, SSH;
- патчи Moonraker под GoKlipper (методы/уведомления);
- installer с экраном, обновлениями, backup/config-reset.

### 8.2. Почему не подходит к Spe A

| Параметр | Rinkhals (K3/Spe B) | Spe A 3.1.5 |
|---|---|---|
| SoC | Rockchip RV1106 | Allwinner R528 |
| ABI | uClibc, ARMv7 | glibc 2.23, ARMv7 hard-float |
| Движок | GoKlipper (Python/Go-стек K3) | C++ Klipper-host + DSP MCU |
| Установка | SWU + `aGVscF9zb3Nf` | `update.bin` + Zip Slip; триггера нет |
| UI | K3SysUi | монолитный `/app/app` |
| DSP | нет отдельного HiFi4 | DSP HiFi4, Klipper MCU |

Бинарники Rinkhals (uClibc/RV1106) на Spe A не запустятся; installer/SWU-путь не сработает; GoKlipper-патчи Moonraker не нужны.

### 8.3. Что можно переиспользовать

- **Moonraker** (Python) — собрать под glibc/ARMv7, настроить на Klipper API;
- **Mainsail/Fluidd** — статические файлы, отдавать через nginx/uhttpd;
- **app-system** и web-portal (Svelte) — как идею/фронтенд, с адаптацией API;
- **installer/backup/config-reset** — концепции и скрипты, но не SWU-триггер;
- **touch UI** — frontend можно переиспользовать, но нужен новый backend/API.

### 8.4. Интеграция с Moonraker

Moonraker общается с Klipper через Unix-сокет `/tmp/printer` (Klipper API). Ему не важен C++/Python host, важен протокол API. Поэтому:

- Klipper 28f60f7e + Moonraker — стандартная связка;
- OrcaSlicer отправляет задания через Moonraker HTTP API;
- Mainsail/Fluidd работают через Moonraker WebSocket;
- G-code console — через Moonraker `printer.gcode.script`;
- виртуальный SD — `[virtual_sdcard]` в Klipper, файлы на `/mnt/UDISK` или overlay.

---

## 9. Buildroot и собственная минималистичная система

### 9.1. Два пути

**A. Buildroot rootfs на vendor-kernel (рекомендуется первым).**

- Сохранить U-Boot, `bootA` (kernel 5.4.61), DSP `dsp0A/B`, vendor-драйверы.
- Собрать glibc-rootfs: Python 3.9, cffi/libffi, Klipper, Moonraker, Mainsail/Fluidd, nginx/uhttpd, dsp_bridge, dropbear, wpa_supplicant, tslib, LVGL.
- Заменить `rootfsA` (p5) или разместить стек на `UDISK`/overlay.
- Плюсы: минимум риска, все vendor-драйверы и DSP работают.
- Минусы: остаются закрытые vendor-kernel и DSP; rootfs всё равно зависит от vendor-заголовков/ABI.

**B. Полностью своё ядро + Buildroot.**

- Нужны исходники vendor-kernel 5.4.61 и драйверов `DSP_DEBUG`, `KBUF`, `RPMSG_SUNXI_AMP`, `DISP2_SUNXI`, `TOUCHSCREEN_SUNXI`, `ION`.
- Mainline-ядро, вероятно, не имеет этих драйверов и полной поддержки R528/display/touch/DSP.
- Плюсы: контроль над ядром.
- Минусы: высокий риск, много работы, возможна потеря экрана/тача/DSP/Wi-Fi.
- Вывод: mainline — только как отдельный исследовательский проект, не первый путь.

### 9.2. Драйверы и периферия

| Компонент | Драйвер | Статус в mainline | Комментарий |
|---|---|---|---|
| DSP share space/msgbox | `sunxi-msgbox-amp`, `DSP_DEBUG`, `KBUF` | нет | vendor-specific; нужен vendor-kernel |
| Display 480×272 | `DISP2_SUNXI` | нет/частично | vendor framebuffer |
| Тачскрин | `TOUCHSCREEN_SUNXI` (RTP) | нет/частично | tslib |
| Wi-Fi RTL8723DU | `8723du.ko` | есть `rtl8xxxu`, но не гарантировано | firmware/blobs |
| eMMC | `sunxi-mmc` | есть | GPT/A-B |
| USB host | `sunxi-ehci/ohci` | есть | USB-флешка, камера |
| DSP boot | U-Boot `bootr` | нет | сохранить U-Boot/env |
| ION/kbuf | vendor | нет | нужен для bridge |

### 9.3. Загрузка и разделы

- U-Boot `bootcmd` ожидает `bootA` (kernel) и `rootfsA`; DSP загружается отдельно.
- Buildroot-rootfs можно положить в p5 (squashfs) или использовать p13/overlay; при замене p5 сохранить A/B и возможность отката.
- `rootfsA` 128 МБ может быть тесно для Python+Moonraker+Mainsail; лучше использовать p13 (6.5 ГБ) для `/opt`/`/root` или переразметить eMMC после backup.
- Обязательный backup: boot0, bootA, env, rootfsA/B, dsp0A/B, p10/p11.

### 9.4. Что должно быть в rootfs

- Python 3.8/3.9 + `cffi`, `libffi`, `pyserial` (Klipper), `tornado`/`paho-mqtt` (Moonraker);
- Klipper 28f60f7e + `chelper` (ARMv7, hard-float);
- Moonraker (версия, совместимая с Klipper 2021; при необходимости — 2022);
- Mainsail/Fluidd static + nginx/uhttpd;
- `dsp_bridge`;
- LVGL + tslib + evdev для локального UI (опционально);
- dropbear, wpa_supplicant, dhcp client, ntp, watchdog;
- Wi-Fi firmware RTL8723DU;
- `swupdate`/`mtd`/`mmc-utils` для обновлений (осторожно).

---

## 10. Ресурсы: RAM, eMMC, CPU

### 10.1. Фактическое потребление

| Показатель | Значение |
|---|---|
| `MemTotal` | 111 532 КБ |
| `MemAvailable` (в покое) | ~63 812 КБ |
| `CmaTotal/CmaFree` | 8 192 / 2 268 КБ |
| `/app/app` RSS | ~17 088 КБ, 24 потока |
| `tinatest` RSS | ~2 536 КБ, 9 потоков |
| Rootfs squashfs | 46.5 МБ |
| Overlay used | 9.0 МБ из 120 МБ |
| `/user` used | 1.5 МБ из 120 МБ |
| UDISK used | 640 МБ из 6.5 ГБ |
| CPU | 2×A7 1.008 ГГц |

### 10.2. Оценка предлагаемого стека

| Компонент | RSS (оценка) | Комментарий |
|---|---:|---|
| Kernel + drivers + system | 30–40 МБ | baseline, slab/cache |
| Klipper host (Python + chelper) | 30–50 МБ | зависит от числа модулей |
| Moonraker | 30–45 МБ | Python, websocket, file manager |
| nginx/uhttpd + Mainsail/Fluidd | 5–10 МБ | статика, 1–2 клиента |
| dsp_bridge | <2 МБ | C/C++ |
| LVGL UI | 5–10 МБ | локальный экран |
| Wi-Fi/SSH/NTP | 10–15 МБ | wpa_supplicant, dropbear |
| **Итого** | **~80–120 МБ** | без stock app/cloud/camera/BT |

Вывод: **RAM — узкое место**. Стек помещается, но без запаса; нужны оптимизации:

- отключить `/app/app`, `tinatest`, cloud, camera/WebRTC, BT, MTP;
- не держать одновременно Mainsail и Fluidd;
- использовать uhttpd вместо nginx, если возможно;
- добавить zram (потребует kernel-модуль/конфиг) или swap на eMMC (не рекомендуется);
- при OOM — вынести Moonraker на соседний хост, оставив на принтере Klipper+bridge (не полностью локально, но работоспособно).

eMMC: 6.5 ГБ UDISK достаточно для G-code, логов и стека; rootfsA 128 МБ тесен, лучше использовать p13/overlay.

### 10.3. CPU

- Klipper-host планирует движение на CPU; DSP генерирует шаги. Для 220×220×250 и 500 мм/с/20k ускорения 2×A7 1 ГГц должно хватать, но Python-host менее эффективен, чем stock C++.
- Moonraker/Web UI добавляют нагрузку при активных клиентах.
- При проблемах: снизить `max_accel`, отключить input shaper на время печати, ограничить число клиентов.

---

## 11. Сравнение вариантов

| Вариант | Локальное управление | Оригинальный Klipper | Moonraker/Mainsail | OrcaSlicer | G-code console | Независимость от cloud | Замена UI | Изменение DSP | Риск | Трудоёмкость |
|---|---|---|---|---|---|---|---|---|---|---|
| Stock 3.1.5 + cloud | нет | нет (C++ fork) | нет | нет | нет | нет | нет | нет | низкий | — |
| Патч stock app (API) | частично | нет | нет | нет | частично | частично | нет | нет | высокий (монолит) | высокая |
| **Stock Linux + dsp_bridge + Klipper 28f60f7e** | **да** | **да** | **да** | **да** | **да** | **да** | нужен новый UI | нет | средний | средняя |
| Buildroot rootfs + dsp_bridge + Klipper | да | да | да | да | да | да | LVGL | нет | средне-высокий | высокая |
| Замена DSP на Klipper MCU | да | да | да | да | да | да | нужен UI | да | высокий | очень высокая |
| Rinkhals as-is | — | — | — | — | — | — | — | — | несовместим | — |

**Рекомендация:** третий вариант (stock Linux + мост + Klipper 2021), затем четвёртый (Buildroot rootfs) после стабилизации. DSP не трогать.

---

## 12. Рекомендуемая архитектура

```
┌─────────────────────────────────────────────────────────────┐
│ OrcaSlicer        Mainsail / Fluidd        LVGL touch UI     │
│      │                  │                       │           │
│      └──── HTTP/WS ─────┴───────────┬───────────┘           │
│                                     ▼                       │
│                                  Moonraker                  │
│                                     │ Klipper API socket     │
│                                     ▼                       │
│                         Klipper host 28f60f7e               │
│                                     │ [mcu] serial=/dev/pts/N│
│                                     ▼                       │
│                                 dsp_bridge                  │
│                    ┌────────────────┼────────────────┐      │
│                    ▼                ▼                ▼      │
│              /dev/dsp_debug     /dev/kbuf-*     /dev/rpmsg* │
│                    └────────────────┼────────────────┘      │
│                                     ▼                       │
│                    Stock DSP firmware (Klipper MCU)         │
│                    GPIO/PWM/ADC/SPI/I2C/UART/TMC            │
└─────────────────────────────────────────────────────────────┘
```

Ключевые решения:

1. **Один владелец DSP.** Не запускать stock `/app/app` и Klipper одновременно: оба будут писать в share space/ring buffers. Отключить stock app (или его автозапуск) и запускать только bridge+Klipper.
2. **U-Boot и DSP не менять.** `boot_dsp0`/`dsp0A` остаются заводскими; Linux только общается с уже запущенным DSP.
3. **PTY-мост.** Klipper-host не патчится; bridge реализует транспорт.
4. **Klipper 28f60f7e.** Точное соответствие словарю; современный Klipper — после патчей.
5. **Moonraker + Mainsail/Fluidd.** Локальная сеть, без cloud; OrcaSlicer через Moonraker.
6. **UI.** Локальный LVGL-клиент к Moonraker API или внешний браузер; stock UI не сохраняется.
7. **Безопасность.** Нагреватели/двигатели — только после отдельного разрешения; сначала `get_uptime`, `get_config`, `M105`, `M114`.

---

## 13. План внедрения

### Этап 0. Backup и фиксация

- Backup eMMC/разделов: `boot0`, `bootA`, `env`, `rootfsA/B`, `dsp0A/B`, `p10`, `p11`.
- Сохранить `/etc/swupdate_public.pem`, `/user/*`, `/app/resources/configs/*`.
- Зафиксировать текущие md5/sha256, U-Boot env, разделы.
- Не менять `dsp0A/B` и `boot0`.

### Этап 1. Прототип `dsp_bridge` (без нагрева/движения)

- Реализовать инициализацию `/dev/dsp_debug`, kbuf, rpmsg, PTY.
- Проверить handshake, `get_uptime`, `get_clock`, `get_config`, `M105`, `M114`.
- Логировать байты, проверить CRC/seq, отсутствие shutdown.
- Не отправлять `M104/M140/M109/M190/G28/G1`.

### Этап 2. Klipper host 28f60f7e

- Собрать Python 3.8/3.9 + cffi + chelper под ARMv7/glibc.
- Перевести `printer.cfg` на стандартные опции (`rotation_distance`, убрать `virtrual_endstop`, `mem_interface`).
- Запустить Klipper с PTY, проверить `M105/M114`, затем — с разрешения — осторожный homing/движение.
- Сравнить поведение с stock app на одном и том же G-code.

### Этап 3. Moonraker/Mainsail/Fluidd/Orca

- Moonraker на `/tmp/printer`; Mainsail/Fluidd через uhttpd/nginx.
- OrcaSlicer: добавить принтер по Moonraker API, загрузить тестовый G-code.
- G-code console, job queue, pause/resume/stop.
- Отключить cloud/DNS-зависимости; проверить локальную сеть без интернета.

### Этап 4. UI и Buildroot

- LVGL-UI: статус, температуры, файлы, pause/resume/stop, консоль (опционально).
- Buildroot-rootfs на vendor-kernel; перенос стека; проверка драйверов/DSP/Wi-Fi/touch.
- Оптимизация RAM (zram, отключение лишнего).

### Этап 5. Опционально

- Патчи современного Klipper для совместимости со словарём.
- Новые DSP-функции — только при наличии recovery-пути.

---

## 14. Подтверждено, выведено, гипотезы

### 14.1. Подтверждено

- SoC/CPU/RAM/eMMC/разделы/устройства — чтение `/proc`, `/sys`, DT.
- U-Boot env и boot chain, `boot_dsp0`, `boot_normal`, A/B.
- Kernel 5.4.61, config, vendor-драйверы, отсутствие remoteproc.
- `/app/app` — ARM32 C++ Klipper-host, config, классы, отсутствие локального API.
- 8887/8888 — tinatest, не принтер.
- DSP ELF, Xtensa, FreeRTOS, словарь Klipper, 65 команд/24 ответа, таблица 66 записей.
- Стандартный serial-протокол Klipper в DSP (CRC/seq/sync).
- Транспорт share space + kbuf/ION + rpmsg/msgbox (декомпиляция).
- Совпадение сигнатур с Klipper `28f60f7e`.

### 14.2. Высокая уверенность (выведено)

- Оригинальный Klipper-host сможет работать с заводским DSP через PTY-мост.
- Klipper `28f60f7e` — оптимальная версия; текущий Klipper потребует патчей.
- Rinkhals несовместим с Spe A; Moonraker/Mainsail переиспользуемы.
- Buildroot rootfs на vendor-kernel реалистичен; mainline — рискован.
- RAM 128 МБ — главное ограничение; стек ~80–120 МБ.

### 14.3. Гипотезы / требует проверки

- Чистый захват DSP новым процессом после отключения stock app (handshake/reset/watchdog).
- Точные ioctl/структуры kbuf и возможность использовать ION вместо kbuf.
- Совместимость Moonraker (современного) с Klipper 2021.
- Реальный `CLOCK_FREQ`/таймер DSP 180 МГц (словарь) и точность `get_clock`.
- Поведение DSP при отсутствии heartbeat (reset? shutdown?).
- Поддержка mainline R528/display/touch/DSP.
- Достаточность RAM для Moonraker+Mainsail+LVGL на 128 МБ без OOM.

---

## 15. Открытые вопросы

1. Как корректно остановить stock app и передать DSP новому bridge без перезагрузки? Нужен ли reset GPIO/`bootr`?
2. Какой heartbeat/watchdog ожидает DSP? Можно ли его эмулировать?
3. Можно ли использовать `/dev/ion` вместо kbuf для 4 КБ колец? Какие ioctl?
4. Совместим ли современный Moonraker с Klipper 2021? Какие API-версии он проверяет?
5. Какой минимальный LVGL-UI нужен для 480×272/резистивного тача?
6. Есть ли исходники vendor-kernel 5.4.61 и драйверов `DSP_DEBUG`/`KBUF`/`DISP2`?
7. Как обеспечить безопасное восстановление DSP при ошибке прошивки (UART/FEL/eMMC)?
8. Как относится Anycubic к модификации (гарантия/лицензия)? Klipper GPLv3; DSP-прошивка содержит Klipper-код, но закрыта.

---

## 16. Приложения

### 16.1. Ключевые файлы

| Файл | Что внутри |
|---|---|
| [`notes/live/system.txt`](/home/max/Projects/Kobra-root/notes/live/system.txt) | cmdline, iomem, разделы, mount, df |
| [`notes/live/kernel.txt`](/home/max/Projects/Kobra-root/notes/live/kernel.txt) | lsmod, rpmsg, dsp devices |
| [`notes/live/dsp_sys.txt`](/home/max/Projects/Kobra-root/notes/live/dsp_sys.txt) | DT-узлы DSP, fd приложения, dmesg |
| [`notes/live/appcfg.txt`](/home/max/Projects/Kobra-root/notes/live/appcfg.txt) | printer.cfg, ldd, fd |
| [`notes/live/appproc.txt`](/home/max/Projects/Kobra-root/notes/live/appproc.txt) | status/maps/threads `/app/app` |
| [`notes/live/net.txt`](/home/max/Projects/Kobra-root/notes/live/net.txt) | netstat, история, MQTT info |
| [`notes/live/k2pro.dts`](/home/max/Projects/Kobra-root/notes/live/k2pro.dts) | полный Device Tree |
| [`notes/live/dsp0A.bin`](/home/max/Projects/Kobra-root/notes/live/dsp0A.bin) | ELF DSP |
| [`artifacts/fw_analysis/dsp/dsp_dictionary.json`](/home/max/Projects/Kobra-root/artifacts/fw_analysis/dsp/dsp_dictionary.json) | словарь Klipper |
| [`artifacts/fw_analysis/dsp/command_table.txt`](/home/max/Projects/Kobra-root/artifacts/fw_analysis/dsp/command_table.txt) | таблица команд |
| [`artifacts/fw_analysis/dsp/all/`](/home/max/Projects/Kobra-root/artifacts/fw_analysis/dsp/all) | декомпиляция DSP |
| [`artifacts/fw_analysis/app/`](/home/max/Projects/Kobra-root/artifacts/fw_analysis/app) | декомпиляция app/transport |
| [`tools/extract_dsp.py`](/home/max/Projects/Kobra-root/tools/extract_dsp.py) | извлечение словаря/таблицы |

### 16.2. Команды воспроизведения

Извлечь словарь и таблицу:

```bash
./tools/extract_dsp.py notes/live/dsp0A.bin artifacts/fw_analysis/dsp
```

Проверить словарь текущим Klipper-парсером:

```bash
python3 - <<'PY'
import sys, zlib
sys.path.insert(0, '/tmp/klipper/klippy')
import msgproto
raw = open('artifacts/fw_analysis/dsp/dsp_dictionary.zlib','rb').read()
mp = msgproto.MessageParser()
mp.process_identify(raw, decompress=True)
print(mp.version, len(mp.messages))
PY
```

Сравнить сигнатуры с Klipper `28f60f7e`:

```bash
cd /tmp/klipper
git show 28f60f7e:klippy/extras/bus.py | grep -A2 'config_spi oid'
git show 28f60f7e:klippy/extras/adxl345.py | grep -A2 'query_adxl345'
git show 28f60f7e:klippy/mcu.py | grep -A4 'trsync_start oid'
```

### 16.3. Сокращения

- **DSP** — цифровой сигнальный процессор HiFi4 (Xtensa) на R528.
- **MCU** — микроконтроллерный слой Klipper; здесь DSP.
- **Host** — Klipper, работающий на Linux (Python/C++).
- **Share space** — 64 КБ разделяемой памяти DSP/ARM (`0x42100000`).
- **kbuf** — vendor-аллокатор некэшируемых буферов (`/dev/kbuf-*`).
- **rpmsg/msgbox** — межъядерный транспорт сообщений Allwinner.
- **PTY** — псевдотерминал, через который Klipper видит DSP как serial MCU.

---

## 17. Итог

Заводской Kobra 2 Pro — это **Linux + C++ Klipper-host + DSP HiFi4 с Klipper MCU**. Вопреки распространённому мнению, DSP не является закрытым проприетарным планировщиком: он отдаёт стандартный словарь Klipper `v0.9.1-616` и понимает стандартный serial-протокол. Поэтому самый рациональный путь к цели — **не перепрошивать DSP и не портировать Klipper на Xtensa**, а реализовать транспортный мост Linux↔DSP и запустить оригинальный Klipper-host (версии `28f60f7e`) + Moonraker + Mainsail/Fluidd. Это даёт локальное управление, G-code-консоль, OrcaSlicer и независимость от cloud при минимальном риске для железа. Buildroot и замена экрана — следующие этапы после стабилизации моста.
