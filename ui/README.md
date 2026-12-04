# Anycubic Kobra 2 Pro — Нативный сенсорный интерфейс Atelier (Rust + Slint, 272×480)

Сенсорный интерфейс **Atelier** (тёплый тактильный швейцарский минимализм) для платы **Trigorilla Spe A V1.0.0** (Allwinner R528, автономный стек Klipper `v0.14.0` + Moonraker `v0.11.0` + Mainsail `v2.19.0` + Nginx `1.22.1` + `dsp_bridge v0.2.0`).

---

## 1. Аппаратные характеристики дисплея и ограничения

Определены по device tree (`notes/live/k2pro.dts`), конфигурации ядра (`notes/live/kconfig.gz`), дампу `/dev/fb0` и `tslib` (`notes/live/tty_fb.txt`), заводским ресурсам (`loading_*.png` — `272×480`), конфигурации Klipper (`safe-firmware/configs/kobra2pro.cfg`) и отчётам проекта (`ARCHITECTURE_REPORT.md`, `dsp_bridge/docs/KLIPPER_COMPAT.md`):

| Параметр | Подтверждённое значение | Влияние на UI и архитектуру |
|---|---|---|
| Панель и ориентация | `SLM4_3TFT480272_97_F_480x272`, 4.3″ (`56×98 мм`, ~124 PPI), **физически установлена вертикально (`272×480`, портрет)** | Окно прототипа строго **272×480**; на реальном `/dev/fb0` (`480×272`) используется встроенный поворот `SoftwareRenderer::set_rendering_rotation` |
| Framebuffer и пиксели | `/dev/fb0`, `480×544` (двойной буфер `480×272`), **32 bpp** (`stride = 1920 B`), ~62 Гц (`dclk 30 MHz`) | Целевая частота 60 FPS; один буфер занимает ~522 KiB |
| Графический стек | `CONFIG_DISP2_SUNXI=y`, `CONFIG_SUNXI_G2D=y`; **нет `CONFIG_DRM`, нет GPU/OpenGL ES** | Используется Slint **`SoftwareRenderer`** — одинаковый рендер на ПК и на будущем `/dev/fb0` |
| Сенсорный ввод | `sunxi-ts` (`rtp@2009c00`, `/dev/input/event0`) — **4-проводной резистивный, однокасательный** (`tslib` калибровка) | Без мультитача; крупные кнопки (≥ 26–46 px), степперы `−`/`+`, подтверждение опасных действий |
| Подсветка | **PWM6** (`lcd_pwm_ch = 6`, 50 кГц), `/sys/kernel/debug/dispdbg` (`setbl 0..255`) / `DISP_LCD_SET_BRIGHTNESS` | Регулировка яркости 10–100% и автовыключение экрана с пробуждением по касанию |
| Звук | **PWM4** пьезоизлучатель (`pwm4@2000c14`, 2.5 кГц, 50% duty); `codec@2030000` отключён | Только сигналы зуммера; интерфейс проверяет `HardwareCapabilities.buzzer_pwm` |
| Input Shaping / Акселерометры | `[input_shaper]` активен (`mzv`, X=68.6 Гц, Y=62.0 Гц); на плате два `LIS2DW12` (`spi0`/`spi1`), но живой опрос в `dsp_bridge v0.2.0` ещё не подключён | Ручная настройка `SET_INPUT_SHAPER` доступна всегда; авто-свип учитывает `capabilities.accelerometer_auto_shaper` |
| Аварийная остановка | После `M112` стоковый `dsp0A.bin` переходит в `shutdown`; горячий `reset` DSP нестабилен (`KLIPPER_COMPAT.md`) | Экран E-STOP предлагает перезагрузку SoC (и кнопку сброса симуляции в прототипе) |
| Бюджет ОЗУ | 109 MiB Linux RAM (без swap); при работающем стеке остаётся **~30 MiB `MemAvailable`** | Slint `SoftwareRenderer` + статические шрифты ~4–8 MiB RSS |

---

## 2. Дизайн-концепция: Atelier (272×480 Портрет)

- **Эстетика**: вдохновение Dieter Rams / Braun и японскими студийными приборами. Тёплый дневной фон (`#F4EFE6`), фарфоровые карточки (`#FFFFFF`), тонкие структурные линии (`#DDD3C2`), акценты — сигнальный киноварь (`#E8541E`), кобальт (`#2457D6`), ботанический изумруд (`#157A4C`).
- **Типографика**: `IBM Plex Sans` + `JetBrains Mono` (полная поддержка кириллицы и латиницы).
- **Навигация**: верхняя статус-лента (`34 px`, статус, Wi-Fi/IP и мгновенный **СТОП**) + нижняя 5-кнопочная док-панель (`54 px`: *Обзор / Файлы / Управл. / Калибр. / Система*) + портретная рабочая область `272×392`.
- **Анимации (60 FPS, оптимизированы под `SoftwareRenderer`)**: плавное горизонтальное скольжение между 5 экранами и скользящая активная капсула в док-панели (`cubic-bezier`), тактильное нажатие кнопок, «дышащий» индикатор статуса и бегущий блик на прогресс-барах нагрева/печати (только при активном процессе, 0% CPU в простое), плавные переходы вкладок, тостов, модальных окон и режима сна экрана.

| Обзор (готов) | Нагрев (ШИМ + график) | Активная печать | Файлы и метаданные |
|---|---|---|---|
| ![Home](screenshots/atelier/01_home_ready.png) | ![Heating](screenshots/atelier/09_heating.png) | ![Printing](screenshots/atelier/02_printing.png) | ![Files](screenshots/atelier/03_files.png) |

| Управление осями | Карта стола 5×5 | Wi-Fi и Mainsail QR | Диагностика / E-STOP |
|---|---|---|---|
| ![Control](screenshots/atelier/04_control.png) | ![Mesh](screenshots/atelier/05_calibrate_mesh.png) | ![WiFi QR](screenshots/atelier/06_wifi_qr.png) | ![Diag](screenshots/atelier/08_diag_logs.png) |

---

## 3. Запуск на NixOS

```bash
# Запуск интерактивного портретного прототипа (окно 272x480)
nix run .#ui-atelier
# или короткий псевдоним:
nix run .#ui

# Запуск сразу в нужном сценарии / на английском
nix run .#ui-atelier -- --scenario printing
nix run .#ui-atelier -- --scenario heating --lang en
```

Сборка и проверка `flake check`:
```bash
nix build .#ui-atelier
nix flake check -L
```

---

## 4. Переключение симулируемых состояний принтера

### 4.1. Аргументы командной строки
```bash
nix run .#ui-atelier -- --scenario <сценарий> --lang <ru|en> --usb <on|off> --accel <on|off> --buzzer <on|off>
```
Сценарии: `init`, `ready`, `heating`, `printing`, `paused`, `complete`, `cancelled`, `error`, `estop`, `disconnected`.

Headless-рендер PNG (`272×480`):
```bash
nix run .#ui-atelier -- --scenario printing --screen home --screenshot /tmp/atelier.png
```

### 4.2. Горячие клавиши во время работы
- `F1` — Инициализация (`init`)
- `F2` — Готов (`ready`)
- `F3` — Нагрев (`heating`)
- `F4` — Активная печать (`printing`)
- `F5` — Пауза (`paused`)
- `F6` — Завершено (`complete`)
- `F7` — Ошибка нагревателя (`error`)
- `F8` — Аварийная остановка `M112` (`estop`)
- `F9` — Потеря связи с Moonraker (`disconnected`)
- `F10` — Подключить / отключить USB-флешку
- `F11` — Переключить аппаратные возможности (`Accel: ON/OFF`, `Buzzer: ON/OFF`)
- `F12` — Открыть / закрыть интерактивную панель симулятора

---

## 5. Архитектура и расположение исходников

```text
ui/
├── Cargo.toml                           # Cargo workspace (core + atelier)
├── Cargo.lock                           # Зафиксированные зависимости для Nix
├── README.md                            # Документация
├── assets/
│   ├── fonts/                           # Статические OFL TTF (IBM Plex Sans, JetBrains Mono — RU+EN)
│   └── icons/                           # 30 геометрических SVG-иконок
├── screenshots/atelier/                 # Скриншоты 272x480 основных экранов
└── crates/
    ├── kobra-ui-core/                   # Прикладная логика, трейты и симулятор
    │   └── src/
    │       ├── model.rs                 # Доменные структуры (272x480, Thermal, Mesh, WiFi, Caps...)
    │       ├── backend.rs               # Трейты PrinterBackend (под Moonraker) и SystemBackend (OS/HW R528)
    │       ├── simulator.rs             # Полный симулятор физики, сценариев, калибровок и unit-тесты
    │       ├── controller.rs            # AppController, CLI, автосон, headless SoftwareRenderer PNG
    │       ├── i18n.rs                  # Локализация RU / EN
    │       └── visuals.rs               # 3D-миниатюры G-code, карта стола 5x5, графики, QR-код
    └── kobra-ui-atelier/                # Визуальный слой Atelier (Slint)
        ├── build.rs
        ├── src/{lib.rs, main.rs}        # Тонкий биндинг Slint <-> AppController
        └── ui/{theme,components,screen_home,screen_files,screen_control,screen_calibrate,screen_system,main}.slint
```

### Подключение реального Moonraker и железа R528 на следующем этапе
1. Реализовать `MoonrakerBackend` для `kobra_ui_core::PrinterBackend` (`127.0.0.1:7125` JSON-RPC / WebSocket).
2. Реализовать `R528SystemBackend` для `kobra_ui_core::SystemBackend` (`/sys/kernel/debug/dispdbg`, `/sys/class/pwm/pwmchip0/pwm4`, `wpa_cli`, `/mnt/sda1`, `/proc/meminfo`, `/proc/stat`).
3. Подключить Slint `SoftwareRenderer` к `/dev/fb0` с поворотом (`set_rendering_rotation`) и `tslib`/`evdev` — графический код `.slint` переписывать не потребуется.
