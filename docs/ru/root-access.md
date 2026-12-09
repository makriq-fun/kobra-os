# Получение первичного root-доступа на стоке 3.1.5

[English](../en/root-access.md) | **Русский** | [← Назад к README](../../README.ru.md)

> [!CAUTION]
> Выполняйте эти шаги только на собственном принтере в доверенной локальной сети и обязательно закройте временный порт `2323` сразу после настройки SSH по ключу. В репозитории намеренно хранятся **только исходники** — без готовых `.bin`, без бинарников Dropbear и без SSH-ключей.

---

## 1. Принцип работы

Заводской распаковщик обновлений в `/app/app` прошивки 3.1.5 расшифровывает `/mnt/exUDISK/update.bin` (32-байтовый заголовок + AES-256-CBC ZIP) и извлекает файлы в `/mnt/UDISK` без проверки `../` (Zip Slip).

Пейлоад из `tools/root-access/` пишет только в записываемый Linux overlay (`/overlay`), не трогая `/etc/rc.local`, U-Boot, ядро и `/rom`:
- добавляет временный запуск root-shell в `/etc/init.d/S99swupdate_autorun`;
- оставляет штатный запуск `/app/app` через `/etc/rc.local` нетронутым.

---

## 2. Безопасный тест-маркер (без записи в систему)

Сначала можно проверить обработку `update.bin` без изменений в ФС принтера:

```bash
cd tools/root-access
./build_update_bin.py marker_payload update_marker.bin "../"
```

Скопируйте `update_marker.bin` как `update.bin` на FAT32-флешку и вставьте в работающий принтер. При успехе на самой флешке появится файл `ZIP_SLIP_OK.txt`.

---

## 3. Сборка bootstrap-пакета

1. Соберите `tools/root-access/rootshell.c` статически под ARMv7 в `tools/root-access/payload/opt/bin/rootshell` (например, через `arm-linux-gnueabihf-gcc -static -O2` или `zig cc -target arm-linux-musleabihf -static`).
2. Соберите `update.bin`:
   ```bash
   cd tools/root-access
   ./build_update_bin.py payload update.bin
   ```
3. Скопируйте `update.bin` на FAT32-флешку, вставьте в работающий принтер, дождитесь обработки, извлеките флешку и перезагрузите принтер.
4. Кратковременно подключитесь к временному shell на порту `2323`:
   ```bash
   nc <printer-ip> 2323
   ```

---

## 4. Установка SSH по ключу и закрытие порта 2323

1. Сгенерируйте собственный SSH-ключ на ПК (никогда не коммитьте приватные ключи):
   ```bash
   ssh-keygen -t ed25519 -f ~/.ssh/kobra_ed25519
   ```
2. Установите Dropbear под ARMv7 в `/opt/sbin/dropbear` (запуск с `-R -s -p 22`: `-R` генерирует уникальные host-ключи на самом принтере, `-s` отключает вход по паролю) и запишите свой `~/.ssh/kobra_ed25519.pub` в `/root/.ssh/authorized_keys` (`chmod 700 /root/.ssh && chmod 600 /root/.ssh/authorized_keys`).
3. Замените `/etc/init.d/S99swupdate_autorun` файлом `tools/root-access/hardened_S99swupdate_autorun` — он запускает **только** Dropbear на порту 22 и убирает открытый порт `2323`.
4. Проверьте синтаксис (`sh -n /etc/init.d/S99swupdate_autorun`), выполните `sync && reboot` и убедитесь, что:
   - `ssh -i ~/.ssh/kobra_ed25519 root@<printer-ip>` работает;
   - порт `2323` закрыт.

После настройки SSH переходите к [бэкапу eMMC](recovery.md#2-резервное-копирование-и-проверка-emmc) и [установке Kobra OS](installation.md).

Подробный технический разбор уязвимости Zip Slip в 3.1.5 находится в [docs/research/REPORT.md](../research/REPORT.md).
