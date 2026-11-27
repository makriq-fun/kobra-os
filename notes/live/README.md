# Live system dump (Kobra 2 Pro, Spe A, 3.1.5)

Снято по SSH с живого принтера 192.168.3.45 без перепрошивки. Крупные бинарные
дампы (`app`, `dsp0A/B`, `boot0`, `bootA`, `env`, `dt.tar`) исключены из git;
они остаются локально и могут быть получены повторно.

| Файл | Содержимое |
|---|---|
| `system.txt` | `/proc/cmdline`, `/proc/iomem`, разделы, mount, df |
| `kernel.txt` | lsmod, rpmsg/msgbox/dsp-устройства, `/dev` |
| `kernel_dsp.txt` | kallsyms драйверов DSP/msgbox/rpmsg, uevent |
| `dsp_sys.txt` | DT-узлы DSP, fd `/app/app`, dmesg |
| `appcfg.txt` | `printer.cfg`, `ldd`, `/dev/shm`, DSP debug |
| `appproc.txt` | `/proc/1392/status`, maps, threads |
| `processes.txt` | список процессов |
| `net.txt` | netstat, `/user/history.txt`, MQTT info |
| `sockets.txt` | `/proc/net/tcp`, `/proc/net/udp`, fd |
| `unix_sockets.txt` | `/proc/net/unix`, netlink, fd |
| `tty_fb.txt` | tty, fb0, input devices, boot-resource, modules |
| `clocks_mem.txt` | clk_summary (dsp 600 МГц), meminfo |
| `python.txt` | отсутствие python/gcc/opkg, df |
| `rss.txt` | RSS `/app/app` и `tinatest` |
| `k2pro.dts` | полный Device Tree |
| `app.strings` | strings `/app/app` |
| `dsp.strings` | strings `dsp0A` |
| `printer.cfg`, `user_printer.cfg`, `unmodifiable.cfg` | конфиги |
| `kconfig.gz` | `/proc/config.gz` |
| `dtc.err` | предупреждения dtc (не критичны) |

Ключевые выводы — в [ARCHITECTURE_REPORT.md](../../ARCHITECTURE_REPORT.md).
