# Anycubic Kobra 2 Pro — Нативный сенсорный интерфейс Atelier Dark (Rust + Slint, 272×480)

Сенсорный интерфейс **Atelier Dark** (тёмная студийная эстетика *Anodized Obsidian*) для платы **Trigorilla Spe A V1.0.0** (Allwinner R528, постоянная автономная прошивка **Kobra OS**: Klipper `v0.14.0` + Moonraker `v0.11.0` + Mainsail `v2.19.0` + Nginx `1.22.1` + `dsp_bridge` + `kobra-supervisor`).

Работает нативно на физическом принтере (`/dev/fb0` + `/dev/input/event0` через Slint `SoftwareRenderer` без X11/Wayland/GPU, ~4.6 MiB RSS) и сохраняет полный режим интерактивного симулятора на ПК (`nix run .#ui-atelier`).

---

## 1. Аппаратные характеристики дисплея и ограничения

Определены по device tree (`docs/research/hardware-dumps/k2pro.dts`), конфигурации ядра (`docs/research/hardware-dumps/kconfig.gz`), дампу `/dev/fb0` и `tslib` (`docs/research/hardware-dumps/tty_fb.txt`), заводским ресурсам (`loading_*.png` — `272×480`), конфигурации Klipper (`firmware/configs/kobra2pro.cfg`) и отчётам проекта (`docs/research/ARCHITECTURE_REPORT.md`, `dsp_bridge/docs/KLIPPER_COMPAT.md`):

| Параметр | Подтверждённое значение | Влияние на UI и архитектуру |
|---|---|---|
| Панель и ориентация | `SLM4_3TFT480272_97_F_480x272`, 4.3″ (`56×98 мм`, ~124 PPI), **физически установлена вертикально (`272×480`, портрет)** | Окно прототипа строго **272×480**; на реальном `/dev/fb0` (`480×272`) используется встроенный поворот `SoftwareRenderer::set_rendering_rotation` |
| Framebuffer и пиксели | `/dev/fb0`, `480×544` (двойной буфер `480×272`), **32 bpp** (`stride = 1920 B`), ~62 Гц (`dclk 30 MHz`) | Целевая частота 60 FPS; один буфер занимает ~522 KiB |
| Графический стек | `CONFIG_DISP2_SUNXI=y`, `CONFIG_SUNXI_G2D=y`; **нет `CONFIG_DRM`, нет GPU/OpenGL ES** | Используется Slint **`SoftwareRenderer`** — одинаковый рендер на ПК и на будущем `/dev/fb0` |
| Сенсорный ввод | `sunxi-ts` (`rtp@2009c00`, `/dev/input/event0`) — **4-проводной резистивный, однокасательный** (`tslib` калибровка) | Без мультитача; крупные кнопки (≥ 26–46 px), степперы `−`/`+`, подтверждение опасных действий |
| Подсветка | **PWM6** (`lcd_pwm_ch = 6`, 50 кГц), `/sys/kernel/debug/dispdbg` (`setbl 0..255`) / `DISP_LCD_SET_BRIGHTNESS` | Регулировка яркости 10–100% и автовыключение экрана с пробуждением по касанию |
| Звук | **PWM4** пьезоизлучатель (`pwm4@2000c14`, 2.5 кГц, 50% duty); `codec@2030000` отключён | Только сигналы зуммера; интерфейс проверяет `HardwareCapabilities.buzzer_pwm` |
| Input Shaping / Акселерометры | `[input_shaper]` активен + встроенный `LIS2DW12` на `spidev1.0` через `klipper_mcu` (`[mcu host]`) и `python3-numpy` | Ручная настройка `SET_INPUT_SHAPER` и живая автокалибровка `SHAPER_CALIBRATE AXIS=X` с экрана |
| Аварийная остановка | После `M112` стоковый `dsp0A.bin` переходит в `shutdown`; `FIRMWARE_RESTART` безопасно перехватывается `dsp_bridge` и инициирует чистую перезагрузку SoC через `kobra-supervisor` | Экран E-STOP предлагает перезагрузку SoC (кнопка сброса симуляции отображается только в режиме симулятора) |
| Бюджет ОЗУ | 109 MiB Linux RAM (без swap); при работающем полном стеке + Atelier остаётся **~30–34 MiB `MemAvailable`** | Статический ARMv7 musl `kobra-ui-atelier` с предрастрированными шрифтами/SVG — **~4.6 MiB RSS** |

---

## 2. Дизайн-концепция: Atelier Dark (272×480 Портрет)

- **Эстетика (*Anodized Obsidian*)**: цельная тёмная палитра (не механическая инверсия), откалиброванная под 4.3″ TFT без бликов — глубокий антрацитовый фон (`#0E1014`), многоуровневые карточки (`#191D26` / `#212632`), чёткие разделители (`#2A3140`), высокий контраст текста (`#F2F4F8` / `#9BA5B8`), смысловые акценты — тёплый киноварно-оранжевый (`#FF6B35`, сопло/главное действие), студийный кобальт (`#4C9AFF`, стол/движение), изумруд (`#2ED38C`, готов/сеть), янтарь (`#F5A623`, нагрев/предупреждение), аварийный малиновый (`#E83B48`, E-STOP).
- **Типографика**: `IBM Plex Sans` + `JetBrains Mono` с полным предрендерингом кириллицы, латиницы и техсимволов (`EmbedForSoftwareRenderer`, ноль зависимости от FreeType/Fontconfig на R528).
- **Навигация**: верхняя статус-лента (`34 px`: статус, Wi-Fi/IP и мгновенный **СТОП**) + увеличенная нижняя 5-кнопочная док-панель (`64 px`, кнопки `58 px` с иконками `21 px`: *Обзор / Файлы / Управл. / Калибр. / Система*) + **горизонтальные свайпы влево/вправо** для переключения экранов (без ложных нажатий и без конфликта с вертикальной прокруткой).
- **Производительность (до 60 FPS при минимуме CPU в простое)**: прямой zero-copy `Bgra8Pixel` рендер в двойной буфер `/dev/fb0` (`FBIOPAN_DISPLAY`, поворот `Rotate90`), кэширование dirty-свойств (`SyncCache`), `poll()` на `/dev/input/event0` с 0% CPU при бездействии, и отказ/перезапуск UI никогда не прерывает печать Klipper.

| Обзор (готов, RU) | Нагрев (EN) | Активная печать | Файлы и метаданные |
|---|---|---|---|
| ![Home](screenshots/atelier/01_home_ready_ru.png) | ![Heating](screenshots/atelier/03_home_heating_en.png) | ![Printing](screenshots/atelier/02_home_printing_ru.png) | ![Files](screenshots/atelier/04_files_ru.png) |

| Управление осями | Карта стола 5×5 | Wi-Fi и Mainsail QR | Система / A/B / E-STOP |
|---|---|---|---|
| ![Control](screenshots/atelier/05_control_ru.png) | ![Mesh](screenshots/atelier/06_calibrate_mesh_ru.png) | ![WiFi QR](screenshots/atelier/07_system_wifi_ru.png) | ![Diag](screenshots/atelier/08_system_diag_ru.png) |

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

### Аппаратная интеграция R528 (реализовано и проверено на физическом принтере)
1. `MoonrakerBackend` (`kobra-ui-core/src/moonraker.rs`) — чистый Rust HTTP/1.1 + WebSocket JSON-RPC клиент к `127.0.0.1:7125` с двусторонней синхронизацией с Mainsail, автопереподключением, загрузкой PNG-миниатюр и безопасным копированием файлов с USB во внутреннюю память перед печатью.
2. `R528SystemBackend` (`kobra-ui-core/src/r528_system.rs`) — подсветка PWM6 (`/sys/kernel/debug/dispdbg`), пьезопищалка PWM4 (`/sys/class/pwm/pwmchip0/pwm4`), управление Wi-Fi (`wpa_cli`), USB-накопители (`/mnt/exUDISK`), телеметрия `/proc` + `/sys`, атомарное сохранение настроек (`atelier.json`) и IPC с `kobra-supervisor` (перезапуск служб, USB-обновление, откат слота, переход на заводскую прошивку).
3. `fbdev.rs` (`kobra-ui-atelier/src/fbdev.rs`) — прямой двойной буфер `/dev/fb0` (`Bgra8Pixel`, `Rotate90`, `FBIOPAN_DISPLAY`), драйвер резистивного тачскрина `/dev/input/event0` (`sunxi-ts`, медианный + dejitter фильтр, калибровка `pointercal`), пробуждение экрана без ложного клика и распознаватель горизонтальных свайпов.

#### Касания и свайпы

Контроллер `sunxi-ts` передаёт координаты пачками. На проверенном экране первые точки иногда отклонялись более чем на 200 пикселей, а при отпускании искажались до четырёх последних измерений. Для начала жеста Atelier ищет не менее трёх близких точек среди последних пяти в первой пачке из восьми измерений. Для движения используется медиана девяти измерений с порогом 6 пикселей. Разрывы контакта короче 42 мс объединяются, поэтому отпускание кнопки регистрируется с небольшой задержкой. Короткие касания проверяются отдельно при отпускании. На устройстве страницы переключает только обработчик fbdev.

Для диагностики можно запустить Atelier с переменной окружения `KOBRA_TOUCH_TRACE=1`. В stderr попадут исходные координаты, координаты после калибровки и события интерфейса. По умолчанию запись отключена. Проверяйте касания только на свободном принтере и избегайте ввода паролей во время записи. Матрицу отдельного экрана можно задать в `config/pointercal` внутри каталога данных Atelier.

Во время печати и паузы на вкладке файлов недоступны запуск и повторная печать. Перед отправкой команды запуска Atelier запрашивает актуальное состояние Moonraker. Если принтер занят или состояние неизвестно, команда не отправляется. Для файлов с USB эта проверка выполняется и до копирования, и после него.

Сборка статического ARMv7 бинарника для принтера:
```bash
nix build .#ui-atelier-armv7
```
