# dsp_bridge

Транспортный мост между оригинальным Klipper-host и заводским DSP HiFi4 на Anycubic Kobra 2 Pro с Trigorilla Spe A V1.0.0. В локальном стенде оригинальный Klipper `28f60f7e` достигает `ready` с заводским словарём через PTY, общий цикл Rust-моста и программный DSP. Обмен с физическим DSP остаётся предметом отдельной квалификации.

## Локальный стенд

Работайте из каталога `dsp_bridge`. Укажите пути к локальному checkout upstream и к исходному zlib-блоку из собственного архива. Дамп DSP и словарь не нужны для сборки. Из имеющегося локального образа DSP блок можно получить скриптом `../tools/extract_dsp.py DSP_IMAGE OUT_DIR`. Ожидаемый SHA-256 блока приведён в [отчёте](docs/TEST_REPORT.md).

```sh
nix flake check
nix develop -c cargo test --locked
bridge=$(nix build .#host --no-link --print-out-paths)
legacy=$(nix build .#klipper-python2 --no-link --print-out-paths)
nix develop -c unshare -Urn python3 scripts/check_klipper.py \
    /path/to/klipper 28f60f7e /path/to/dsp_dictionary.zlib \
    --bridge "$bridge/bin/dsp_bridge" --python "$legacy/bin/klipper-python2" \
    --probe --drop-doorbells
```

Сценарий берёт исходники через `git archive` по заданному коммиту, запускает их из временного каталога и проверяет состояние через локальный Unix-сокет Klipper. Конфигурация `kinematics: none` содержит только MCU и базовые параметры. `--probe` дополнительно проводит сеанс Rust-клиента до запуска upstream. Симулятор теряет один допустимый пакет, чтобы проверить повтор. `unshare -Urn` требует доступных пользовательских пространств имён. Checkout и сборка зависимостей подготавливаются до входа в это окружение.

Для ручной отладки запустите `python3 scripts/fake_dsp.py SOCKET DICTIONARY`, затем в другом терминале `dsp_bridge simulate SOCKET`. Команда печатает путь PTY, который можно указать в `serial`. Для проверки только протокола Rust-клиента используйте `dsp_bridge sim-probe SOCKET` вместо PTY-режима.

## Сборка ARMv7

```sh
nix build .#armv7
qemu-arm result/bin/dsp_bridge selftest
```

Кросс-сборка использует официальные Rust и std 1.99.1, зафиксированные источники Cargo, musl и `ld.lld`. Команды `simulate` и `sim-probe` работают через Unix-сокет. Для работы с реальными драйверами используйте ступени `qualify` в отдельно согласованном одноразовом сеансе. Требования к допуску и процедуру возврата содержит [план аппаратных проверок](docs/HW_TEST_PLAN.md).

## Переносимый Klipper ARMv7

```sh
bundle=$(nix build .#klipper-armv7 --no-link --print-out-paths)
tar -C "$bundle" -czf klipper-armv7.tar.gz .
sha256sum klipper-armv7.tar.gz
```

Сборка берёт upstream `28f60f7e` по хэшу, распаковывает ARM hard-float
пакеты Debian Buster с зафиксированными SHA-256 и один раз собирает
`c_helper.so`. На ARM команда `python-armhf` из распакованного каталога
использует собственные загрузчик и библиотеки. Компилятор и установка
пакетов на принтере не требуются. Python 2 нужен для этого исторического
Klipper, поэтому пакет предназначен для краткой локальной проверки без
сетевой публикации API. `nix flake check` проверяет импорты и C helper
через QEMU. [Архив исходных пакетов Debian](https://archive.debian.org/debian/dists/buster/main/binary-armhf/)

При установленном и проверенном ARMv7-окружении проверка без DSP состоит
из `cd klippy` и `../python-armhf -c 'import serial, jinja2, greenlet, chelper, zlib; chelper.get_ffi()'`.
На принтере она выполнялась из закрытого каталога tmpfs с последующей
очисткой. Запуск Klipper на DSP зависит от условий аппаратного регламента.

- [Транспорт и предположения о драйверах](docs/ARCHITECTURE.md)
- [Воспроизводимые результаты](docs/TEST_REPORT.md)
- [Совместимость с более новым Klipper](docs/KLIPPER_COMPAT.md)
- [Восстановление](docs/RECOVERY.md)

GPL-3.0-or-later.
