# Kobra OS — Открытая прошивка Klipper для Anycubic Kobra 2 Pro

[English](README.md) | **Русский**

**Kobra OS** — воспроизводимый, полностью автономный стек прошивки с открытым исходным кодом для **Anycubic Kobra 2 Pro** (`Trigorilla Spe A V1.0.0`, Allwinner R528, 109 МиБ RAM). Запускает **Klipper v0.14.0** с четырьмя небольшими задокументированными патчами, **Moonraker v0.11.0**, **Mainsail v2.19.0** и нативный портретный сенсорный интерфейс (**Atelier Dark**, до 60 FPS) поверх штатного неизменённого HiFi4 DSP (`dsp0A.bin`) — без облака, без перепрошивки загрузчика, с A/B-обновлениями с флешки и мгновенным USB-откатом на заводскую прошивку Anycubic.

> [!WARNING]
> **Совместимость и отказ от ответственности**
> Поддерживаемая и проверенная на железе конфигурация: **Anycubic Kobra 2 Pro**, ревизия платы **Trigorilla Spe A V1.0.0** (Allwinner R528), заводская прошивка **3.1.5**, ядро `5.4.61-ab619`.
> Обязательно сделайте резервную копию разделов eMMC перед постоянной установкой (см. [Восстановление и бэкап eMMC](docs/ru/recovery.md)). Вы используете прошивку на свой страх и риск.

---

## Atelier Dark — Нативный сенсорный интерфейс (`272×480`, портрет)

Статический ARMv7 musl бинарник на Rust + Slint `SoftwareRenderer`, рисующий напрямую в `/dev/fb0` с вводом через `/dev/input/event0` (~4,3 МиБ RSS, без X11/Wayland/GPU, двусторонняя синхронизация с Mainsail, русский и английский интерфейсы).

| Обзор (готов) | Нагрев | Печать | Файлы и метаданные |
|---|---|---|---|
| ![Home](ui/screenshots/atelier/01_home_ready_ru.png) | ![Heating](ui/screenshots/atelier/03_home_heating_en.png) | ![Printing](ui/screenshots/atelier/02_home_printing_ru.png) | ![Files](ui/screenshots/atelier/04_files_ru.png) |

| Нагрев и профили | Меню | Карта стола 5×5 | Сеть |
|---|---|---|---|
| ![Control](ui/screenshots/atelier/05_control_ru.png) | ![Menu](ui/screenshots/atelier/13_menu_ru.png) | ![Mesh](ui/screenshots/atelier/06_calibrate_mesh_ru.png) | ![WiFi QR](ui/screenshots/atelier/07_system_wifi_ru.png) |

Запуск интерактивного симулятора на ПК (Linux / NixOS):

```bash
nix run .#ui-atelier
# или сразу в сценарии печати:
nix run .#ui-atelier -- --scenario printing --lang ru
```

---

## Ключевые возможности

- **Upstream Klipper `v0.14.0`** (`c9559fa0`) с четырьмя небольшими патчами в [`nix/klipper-patches/`](nix/klipper-patches/) (синхронизация часов при старте, интервал опроса LIS2DW12, запись CSV акселерометра, повторы и устойчивость bit-bang UART TMC2209); в каждом файле объяснено, зачем он нужен. Остальные особенности железа решаются в наших компонентах. + **Klipper Linux MCU** (`klipper_mcu` для встроенного акселерометра `LIS2DW12` на `spidev1.0` + `python3-numpy` для подбора Input Shaper по оси X).
- **`dsp_bridge`** — статический ARMv7 musl мост на Rust и адаптер протокола Klipper v0.14.0 для работы со стоковым HiFi4 DSP (`dsp0A.bin`) через RPMsg/KBUF. Корректирует частоту/пины R528, задаёт `RECEIVE_WINDOW=192`, переводит UART TMC2209 на 14400 бод, считает и логирует чтения регистров TMC, испорченные программным UART DSP, пропуская кадры без изменений для быстрого повтора в Klipper (~11 мс), убирает лишний ведущий `0x7e` при ретрансмитах и пишет в кольцо только полные кадры, а также безопасно маршрутизирует `FIRMWARE_RESTART` через чистую перезагрузку SoC.
- **`kobra-supervisor`** — статический ARMv7 musl супервизор, управляющий аппаратным `/dev/watchdog` (16 с), подтверждением загрузки A/B-слотов и автооткатом, независимым перезапуском сервисов без прерывания печати, Wi-Fi (`8723du` + `wpa_supplicant` + `udhcpc`), USB-накопителями (`/mnt/exUDISK`) и IPC `supervisord_cli` для Moonraker.
- **Локальный веб-интерфейс** — **Moonraker `v0.11.0`** + **Mainsail `v2.19.0`** через **Nginx `1.22.1`**, полностью локально без облака.
- **Безопасные A/B-слоты и аварийный USB-откат** — слоты Kobra OS и пользовательские данные хранятся на UDISK (`/mnt/UDISK/kobra-os/`); заводской `/rom`, U-Boot, ядро и разделы DSP не изменяются. Пустой файл `KOBRA_RECOVERY_STOCK` на FAT32-флешке при включении возвращает заводскую прошивку ещё до запуска служб принтера.
- **Экономное потребление ресурсов** — ~98 МиБ на слот на UDISK, ~29 МиБ свободной RAM (`MemAvailable`) из 109 МиБ в простое, <10% одного ядра CPU при активной печати.
- **Воспроизводимая Nix-сборка** — `nix flake check` собирает все ARMv7-компоненты и прогоняет smoke-тесты в QEMU `cortex-a7`, тесты Rust, симулятор протокола и unit-тесты прошивки.

---

## Быстрый старт

### 1. Сборка USB-пакета обновления (Nix)

```bash
nix flake check -L
nix build .#update-package -o result-update
```

В `result-update/` появятся `kobra-fw-update.tar.gz`, `kobra-fw-update.sha256`, каталог `installer/` и `README_USB.txt`.

### 2. Первичная установка (со стока 3.1.5)

Можно запустить интерактивный мастер установки (`--dry-run` для предпросмотра команд, `--lang ru|en` для выбора языка):

```bash
python3 tools/kobra-setup.py
```

Он проверит пакет, поможет с SSH-ключом, бэкапом eMMC, записью USB-флешки, установкой загрузчика и пробным запуском (а при необходимости поможет собрать `update.bin` для первичного root).

Либо вручную по шагам:

1. **Получите root-доступ по SSH** на стоковой прошивке 3.1.5 и сделайте бэкап eMMC:
   - [Получение первичного root-доступа](docs/ru/root-access.md)
   - [Восстановление и бэкап eMMC](docs/ru/recovery.md)
2. **Установите загрузчик Kobra OS** (в заводском режиме по SSH):
   ```sh
   scp -r result-update/installer root@<printer-ip>:/tmp/installer
   ssh root@<printer-ip> 'sh /tmp/installer/kobra-provision.sh /tmp/installer'
   ```
3. **Установите образ Kobra OS с флешки**:
   - Скопируйте `kobra-fw-update.tar.gz` и `kobra-fw-update.sha256` в корень флешки FAT32 и создайте пустой файл `KOBRA_AUTO_UPDATE`.
   - Вставьте флешку в принтер и включите питание. Загрузчик проверит SHA-256 и совместимость платы, оставив заводской режим активным.
4. **Пробный запуск и постоянный режим**:
   ```sh
   kobra-boot once    # одноразовый старт Kobra OS; следующее включение вернёт сток
   reboot
   ```
   После проверки Mainsail, Wi-Fi, хоминга и USB-отката (`KOBRA_RECOVERY_STOCK`) переключитесь на постоянный режим:
   ```sh
   kobra-boot kobra
   ```

Подробно об обновлениях, подборе Input Shaper, диагностике и результатах аппаратной квалификации — в **[Руководстве по установке и эксплуатации](docs/ru/installation.md)**.

---

## Документация

| Раздел | Русский | English |
|---|---|---|
| Установка, A/B USB-обновления, Input Shaper и аппаратная квалификация | [docs/ru/installation.md](docs/ru/installation.md) | [docs/en/installation.md](docs/en/installation.md) |
| Архитектура, DSP-мост и совместимость Klipper v0.14.0 | [docs/ru/architecture.md](docs/ru/architecture.md) | [docs/en/architecture.md](docs/en/architecture.md) |
| USB-откат, бэкап eMMC, UART и FEL-восстановление | [docs/ru/recovery.md](docs/ru/recovery.md) | [docs/en/recovery.md](docs/en/recovery.md) |
| Первичный root-доступ на стоке 3.1.5 и hardening SSH | [docs/ru/root-access.md](docs/ru/root-access.md) | [docs/en/root-access.md](docs/en/root-access.md) |
| Разработка `dsp_bridge` и локальный симулятор | [dsp_bridge/docs/ARCHITECTURE.md](dsp_bridge/docs/ARCHITECTURE.md) | [dsp_bridge/README.md](dsp_bridge/README.md) |
| Симулятор и дизайн-спецификация Atelier Dark UI | [ui/README.md](ui/README.md) | [ui/README.md](ui/README.md) |
| Архив глубоких технических отчётов и дампов железа | [docs/research/](docs/research/) | [docs/research/](docs/research/) |

---

## Структура репозитория

```text
├── flake.nix / flake.lock   # Воспроизводимая кросс-сборка ARMv7, проверки и USB-пакет
├── nix/                     # Nix-модули (firmware bundle, Debian armhf runtime, UI)
├── dsp_bridge/              # Rust DSP-мост, адаптер Klipper v0.14.0, kobra-supervisor и симулятор
├── ui/                      # Сенсорный интерфейс Atelier Dark (272×480, Rust + Slint)
├── firmware/                # Конфиги Klipper/Moonraker/Nginx, A/B-загрузчик, скрипты eMMC и тесты
├── tools/                   # Исходники для первичного root, дешифратор SWU, утилиты DSP и Ghidra
├── docs/
│   ├── ru/                  # Документация на русском языке
│   ├── en/                  # Документация на английском языке
│   └── research/            # Исходные отчёты исследования и дампы конфигурации железа (DTS, kconfig)
├── LICENSE                  # GNU GPL-3.0-or-later
├── README.md                # Описание на английском
└── README.ru.md             # Описание на русском
```

---

## Лицензия и сторонние компоненты

Проект распространяется под лицензией **GNU General Public License v3.0 or later** ([LICENSE](LICENSE)).

- Встроенные шрифты UI (`IBM Plex Sans` и `JetBrains Mono` в `ui/assets/fonts/`) распространяются под лицензией **SIL Open Font License 1.1**.
- Собираемые Nix-флейком upstream-компоненты — **Klipper** (GPL-3.0), **Moonraker** (GPL-3.0), **Mainsail** (GPL-3.0), **Nginx** (BSD-2-Clause) и **Slint** — сохраняют свои исходные лицензии.
