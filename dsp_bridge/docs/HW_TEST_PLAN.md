# План аппаратных испытаний

Выполнять после восстановления штатного режима. Каждая фаза имеет
критерий прохода; при провале — остановиться и собрать артефакты, не
переходить к следующей.

## 0. Восстановление и фиксация

```bash
dsp_bridge/scripts/verify_stock.sh
```

Ожидается:

- `/app/app` работает;
- `md5sum /etc/rc.local` = `b31d243c29e449f5e94c1d8f7a406488`;
- `md5sum /dev/mmcblk0p6` = `37bad15448faf1541e3d6b3eba08e277`;
- Wi-Fi/SSH работают, температуры в норме, dmesg без oops.

Сохранить вывод в `artifacts/proof/dsp_bridge/00-stock.txt`.

## 1. Безопасный test-mode

Цель: загрузиться без `/app/app`, но **с сетью и SSH**.

Требования к скрипту:

1. `insmod /lib/modules/5.4.61/8723du.ko` (если ещё не загружен).
2. `ifconfig wlan0 up`.
3. `wpa_supplicant -D nl80211,wext -c /etc/wifi/wpa_supplicant.conf -B -i wlan0 -I /etc/wifi/wpa_supplicant_overlay.conf -O /etc/wifi/sockets`.
4. `udhcpc -i wlan0 -S -t 5 -T 7 -b -q`.
5. Ждать `inet ` на wlan0 до 60 с.
6. Если IP нет — **не запускать мост**, восстановить штатный rc.local и
   запустить `/app/app` (self-recovery).
7. Если IP есть — запустить dropbear (ключ уже в `/root/.ssh`) и только
   затем мост.

До внедрения проверить на живой системе:

```bash
cat /etc/wifi/wpa_supplicant.conf   # есть ли network={...}
ps | grep [w]pa_supplicant
cat /proc/$(pidof wpa_supplicant)/cmdline | tr '\0' ' '
```

Если `wpa_supplicant.conf` — только шаблон, скопировать рабочий конфиг из
`/tmp`/`/etc/wifi` до перезагрузки. Без этого test-mode снова оставит
принтер без сети.

Критерий: после загрузки без app SSH доступен, `/app/app` не запущен,
`/dev/rpmsg*` отсутствует.

## 2. Read-only probe

```bash
BIN=/mnt/UDISK/dsp_bridge/dsp_bridge
$BIN probe --share-only
$BIN probe --hold-ms 500 --log-level debug
```

Ожидается:

- descriptor `base0=0x42100000`, `base1=0x42101000`, `base2=0x42102000`;
- mmap rw/ro успешен (без app);
- kbuf создан, `pa` залогирован;
- share bootstrap записан;
- `DspBuf.state == 1`, handshake ok;
- нет oops в dmesg.

Артефакт: `artifacts/proof/dsp_bridge/01-probe.txt`.

## 3. Низкоуровневый обмен

```bash
dsp_bridge/scripts/hw_lowlevel.sh
```

Ожидается:

- полный `identify` (6581 байт словаря), version `v0.9.1-616-g28f60f7e`;
- `get_uptime` high/clock;
- `get_clock` монотонно растёт;
- `get_config` возвращает is_config/crc/move_count/is_shutdown;
- 5 итераций без CRC/seq-ошибок и без reset DSP.

Критерий: 100% успешных ответов, dmesg без oops, state 1/2.

## 4. Стабильность

Повторить `lowlevel --iterations 500` (или 10 минут), считать:

- число CRC/seq ошибок (должно быть 0);
- число doorbell;
- max/avg задержку ответа (из логов с таймстампами);
- RSS/CPU процесса.

```bash
/usr/bin/time -v $BIN lowlevel --iterations 500
```

Если `time -v` нет, снимать `/proc/<pid>/status` и `/proc/<pid>/stat` из
фонового цикла.

## 5. Отказы

Каждый пункт может привести к перезагрузке; выполнять по одному, с
разрешением.

| Сценарий | Действие | Ожидание |
|---|---|---|
| Klipper закрыл PTY | убить Klipper/закрыть slave | мост прекращает обслуживание DSP, выходит; watchdog перезагружает плату |
| Мост убит `SIGKILL` | `kill -9 <bridge>` | watchdog перезагружает плату, stock app возвращается |
| DSP reset | `lowlevel --reset` | мост/re-handshake; при неудаче — ошибка, без зависания |
| TCP-клиент отключился | закрыть relay | мост завершает сессию, не кормит watchdog |
| Зависание Klipper | `SIGSTOP` klippy | трафик прекращается; мост не изображает активность |

Фиксировать dmesg, код возврата, время до reset.

## 6. Klipper через мост

```bash
# на принтере
$BIN bridge --tcp-bind 0.0.0.0:7777 --log-level debug

# на рабочей станции
python3 dsp_bridge/scripts/pty_tcp_relay.py \
    --tcp 192.168.3.45:7777 --link /tmp/klipper-pty
/tmp/klippy-venv/bin/python /tmp/klipper/klippy/klippy.py \
    /tmp/klippy-test/printer.cfg -l /tmp/klippy.log
```

Конфиг: только `[mcu] serial=/tmp/klipper-pty`, `restart_method: command`,
`[printer] kinematics: none`, без heaters/steppers.

Ожидается в логе:

```
Loaded MCU 'mcu' 65 commands
mcu 'mcu': Configured ...
Klipper state: Ready
```

Проверить `get_clock`/`get_uptime`, отсутствие CRC-ошибок, стабильность
10+ минут. Нагреватели/двигатели не включать.

## 7. Измерения

| Параметр | Как |
|---|---|
| RSS моста | `/proc/<pid>/status` VmRSS |
| CPU | `/proc/<pid>/stat` utime+stime за интервал |
| Задержка PTY→DSP→PTY | таймстампы в логе + `clock_gettime` |
| Ошибки | счётчики bridge/CRC |
| Память системы | `/proc/meminfo`, `free` |

## 8. Возврат к штатному режиму

```bash
cp /mnt/UDISK/dsp_bridge/rc.local.stock /etc/rc.local
chmod 755 /etc/rc.local
rm -f /mnt/UDISK/dsp_bridge/test_mode
sync
reboot
```

После загрузки:

```bash
dsp_bridge/scripts/verify_stock.sh
```

Критерий: app работает, Wi-Fi/SSH есть, md5 rc.local и dsp0A совпадают,
dmesg без oops.

## 9. Критерии завершения этапа

- полный `identify` и `get_*` без ошибок;
- 10 минут стабильного обмена;
- Klipper переходит в `Ready` через мост;
- отказы приводят к предсказуемому reset/exit, без «полуживого» DSP;
- возврат к stock подтверждён.
