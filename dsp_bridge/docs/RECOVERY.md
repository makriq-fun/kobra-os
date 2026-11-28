# Восстановление и безопасный test-mode

## 1. Текущее состояние (на момент отчёта)

- Принтер загружен в test-mode: `/app/app` не запущен.
- Wi-Fi не поднят (его настраивает factory app), SSH недоступен.
- Изменены только overlay-файлы:
  - `/etc/rc.local` — добавлена проверка флага;
  - `/mnt/UDISK/dsp_bridge/test_mode` — флаг существует.
- Ядро, U-Boot, разделы eMMC и DSP не изменялись.
- Резервная копия штатного rc.local:
  `/mnt/UDISK/dsp_bridge/rc.local.stock` (md5 `b31d243c29e449f5e94c1d8f7a406488`).

## 2. Восстановление по USB

Файл:

```
exploit/recovery_network_update.bin
sha256 f47094b977a5523b2e98323f48ef85445892b5bab55a929e173fbc2a7804adca
```

Пакет содержит Zip-Slip entry `../../etc/rc.local` со штатным содержимым.
Он не трогает DSP/ядро/разделы; после применения `rc.local` снова запускает
`/app/app`, и Wi-Fi возвращается.

Порядок:

1. FAT32 USB-флешка, файл в корне под именем `update.bin`.
2. Выключить принтер, вставить флешку, включить.
3. Подождать 1–2 минуты: `S99swupdate_autorun` запускает
   `/sbin/swupdate_cmd.sh`; stock-путь обновления применяет пакет.
4. Проверить:

```bash
ssh root@192.168.3.45
md5sum /etc/rc.local      # b31d243c29e449f5e94c1d8f7a406488
ps | grep app             # /app/app работает
```

Флаг `/mnt/UDISK/dsp_bridge/test_mode` можно оставить: штатный rc.local его
не читает. Для чистоты удалить:

```bash
rm -f /mnt/UDISK/dsp_bridge/test_mode
sync
```

## 3. Альтернатива: MTP

Если USB-обновление не срабатывает, подключить принтер к ПК по USB.
Системный `MtpDaemon` может показать накопитель; удалить файл

```
/mnt/UDISK/dsp_bridge/test_mode
```

и перезагрузить. Тогда текущий rc.local (с проверкой флага) запустит app.

## 4. Почему нельзя убивать app

Попытка SIGTERM `/app/app` привела к kernel oops:

```
sunxi_rpmsg_destroy_edp ← rpmsg_eptdev_release ← __fput
Fixing recursive fault but reboot is needed!
```

Vendor-драйвер rpmsg не переживает разрушение endpoint при завершении
процесса. Поэтому handover должен быть **до** создания endpoint: app не
должен запускаться вообще.

## 5. Безопасный test-mode (следующая версия)

Текущий test-mode недостаточен: он пропускает app, но не поднимает сеть.
Правильный rc.local/test-script должен:

1. Проверить флаг `/mnt/UDISK/dsp_bridge/test_mode`.
2. Если флаг есть:
   - поднять Wi-Fi из `/user/wlan_entry` (wpa_supplicant + udhcpc);
   - запустить dropbear (ключ уже в `/root/.ssh/authorized_keys`);
   - **не** запускать `/app/app`;
   - запустить `/mnt/UDISK/dsp_bridge/dsp_bridge bridge ...` (или ждать SSH).
3. Если флага нет — штатный запуск app.

Требуется отдельно проверить формат `/user/wlan_entry` и порядок запуска
`wpa_supplicant`/`udhcpc` на этой прошивке. До проверки нельзя снова
загружаться без app: принтер останется без сети.

## 6. Возврат к штатному режиму

```bash
# на принтере, после восстановления сети
cp /mnt/UDISK/dsp_bridge/rc.local.stock /etc/rc.local
chmod 755 /etc/rc.local
rm -f /mnt/UDISK/dsp_bridge/test_mode
sync
reboot
```

Проверить: app работает, DSP md5 не изменился:

```bash
md5sum /dev/mmcblk0p6   # 37bad15448faf1541e3d6b3eba08e277
```
