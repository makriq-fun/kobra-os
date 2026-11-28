# Архитектура dsp_bridge

## 1. Цель и границы

Мост даёт оригинальному Klipper-host байтовый последовательный канал к
заводскому DSP, который уже реализует Klipper MCU. DSP, загрузчик, ядро и
разделы eMMC не изменяются. Klipper-host не патчится: он открывает PTY-slave
как обычный `serial:`.

Ограничения текущего прототипа:

- один экземпляр моста (flock);
- один владелец DSP (factory `/app/app` должен быть не запущен);
- нет нативного transport-модуля Klipper;
- нет UI/Moonraker/Buildroot.

## 2. Слои

```
┌─────────────────────────────────────────────────────────────┐
│ Klipper host 28f60f7e                                       │
│   [mcu] serial: /tmp/klipper-pty                            │
└───────────────────────────┬─────────────────────────────────┘
                            │ bytes
┌───────────────────────────▼─────────────────────────────────┐
│ bridge.rs: poll(PTY master, rpmsg fd), bounded spill queues │
│   PTY ⇄ ring ⇄ DSP                                          │
└───────┬───────────────────────────────┬─────────────────────┘
        │                               │
┌───────▼────────┐              ┌───────▼──────────────┐
│ pty.rs         │              │ dsp.rs               │
│ posix_openpt   │              │ handshake/health     │
│ raw, nonblock  │              │ doorbell + rings     │
└────────────────┘              └───┬───────────┬──────┘
                                    │           │
                        ┌───────────▼──┐  ┌─────▼────────┐
                        │ ring.rs      │  │ kbuf.rs      │
                        │ 4 KiB ring   │  │ 16 KiB       │
                        │ volatile+DMB │  │ uncached     │
                        └──────────────┘  └──────────────┘
                                    │
                        ┌───────────▼────────────┐
                        │ share.rs               │
                        │ /dev/dsp_debug ioctl/mmap │
                        └───────────┬────────────┘
                                    │
                        ┌───────────▼────────────┐
                        │ rpmsg.rs               │
                        │ msgbox_demo doorbell   │
                        └───────────┬────────────┘
                                    ▼
                        заводской DSP (Klipper MCU)
```

Все `unsafe`-операции сосредоточены в `ffi.rs` и `ring.rs`; выше —
безопасные интерфейсы. `SharedRing` помечен `Send`, доступ однопоточный.

## 3. `/dev/dsp_debug`

Фабричное приложение открывает устройство с флагами `0x101802`
(`O_SYNC|O_NONBLOCK|O_RDWR|O_NOCTTY`) и делает:

1. `ioctl(fd, 1, &info)` — получить 0x34-байтовый descriptor;
2. `ioctl(fd, 3, &info)` — вернуть его;
3. `mmap(0x1000, PROT_READ|PROT_WRITE, MAP_SHARED, fd, 0)` — rw-страница;
4. повторить `ioctl(1)`, `ioctl(3)`, `mmap(PROT_READ)` — ro-страница.

Наблюдённый descriptor (живой принтер, read-only `probe --share-only`):

| Слово | Значение | Смысл |
|---:|---:|---|
| 0 | `0x42100000` | share-space base 0 |
| 1 | `0x1000` | размер 0 |
| 2 | `0x42101000` | base 1 |
| 3 | `0x1000` | размер 1 |
| 4 | `0x42102000` | base 2 |
| 5 | `0xe000` | размер 2 |
| 6 | `0x42100000` | физический адрес, который драйвер отдаёт в `mmap` |
| 8 | `0x42102000` | дополнительный адрес (используется factory app) |

Последние 12 байт страницы:

```
+0xff4  physical address of DspBuf page
+0xff8  physical address of ArmBuf page
+0xffc  state: 1 (cold) or 2 (warm)
```

`ShareSpace::next_state()` читает rw-страницу: если state уже 1/2, пишет 2,
иначе 1. Это повторяет `FUN_0002dd98` factory app.

Важно: `mmap` на живом принтере при работающем `/app/app` вернул `EINVAL`.
Причина не подтверждена; вероятно, страница уже удерживается factory app.
Проверка должна быть повторена на чистой загрузке без app.

## 4. kbuf

`/dev/kbuf-mgr-0`, `ioctl(0x100, &buf)`:

```c
struct kbuf_data {      // 0x40 bytes on ARM32
    char name[32];      // "test" в factory app
    uint32_t len;       // 0x4000
    uint32_t type;      // 1 = noncached
    int32_t minor;
    uint32_t va;
    uint32_t pa;        // physical address
    int32_t mgr_fd;
    int32_t map_fd;
    void *virt;
};
```

Далее открывается `/dev/kbuf-map-<minor>-<name>` и делается
`mmap(len, PROT_READ|PROT_WRITE, MAP_SHARED)`.

Первые 4 КиБ — **ArmBuf** (Linux → DSP), вторые 4 КиБ — **DspBuf**
(DSP → Linux).

Factory app публикует в share page адреса `info[2]` и `info[2]+0x1000`
(по умолчанию моста — `--addr-source info`). Режим `--addr-source kbuf`
публикует `kbuf.pa`/`kbuf.pa+0x1000`; используется, если на конкретной
прошивке kbuf не алиасит share-space.

## 5. Кольцо

Одна страница 4 КиБ:

| Смещение | Поле |
|---:|---|
| `0x000..0x00b` | зарезервировано |
| `0x00c..0x0ff3` | данные, 4072 байта |
| `0x0ff4` | read index (consumer) |
| `0x0ff8` | write index (producer) |
| `0x0ffc` | state (1/2) |

Индексы — абсолютные смещения `0x00c..0x0ff4`, при переполнении
возвращаются к `0x00c`. Один байт всегда остаётся свободным, поэтому
`read == write` означает «пусто».

Для ArmBuf: producer — Linux, consumer — DSP (DSP пишет read index).
Для DspBuf: producer — DSP, consumer — Linux (Linux пишет read index).

Публикация/потребление:

```
fence(SeqCst)          // DMB на ARMv7
copy data
fence(SeqCst)
volatile store index
```

Заголовки читаются/пишутся `read_volatile`/`write_volatile`. Данные
копируются `copy_nonoverlapping`; барьеры не дают компилятору/CPU
переставить копирование и публикацию индекса.

## 6. rpmsg doorbell

`/dev/rpmsg_ctrl0`, `ioctl(0x4028b501, &info)`:

```c
struct rpmsg_endpoint_info {
    char name[32];   // "msgbox_demo"
    uint32_t src;    // 3
    uint32_t dst;    // 0xffffffff
};
```

Затем сканируется `/sys/class/rpmsg/rpmsg*/name`, открывается
`/dev/rpmsgN`. Doorbell — ровно 4 байта, little-endian u32:

```
low 16  = DspBuf read index (сколько host прочитал)
high 16 = ArmBuf write index (сколько host записал)
```

DSP отвечает таким же 4-байтовым сообщением; мост использует его как
wakeup, а индексы берёт из заголовка DspBuf (заголовок авторитетен, doorbell
может быть потерян/склеен).

## 7. Handshake

Последовательность `DspTransport::open`:

1. Создать rpmsg endpoint (чтобы не потерять ранний doorbell).
2. Открыть `/dev/dsp_debug`, получить descriptor, mmap rw/ro.
3. Создать kbuf 16 КиБ, замапить.
4. `ArmBuf.init(0x00c, 0x00c, 1)`.
5. Записать share page: `+0xff4 = dsp_pa`, `+0xff8 = arm_pa`,
   `+0xffc = next_state()`.
6. Ждать `DspBuf.state == 1` (по умолчанию; настраивается
   `--expect-state`, таймаут `--handshake-timeout-ms`).
7. После успеха — обычный байтовый обмен.

При reset DSP (`state` становится 0/3) `check_health` вызывает
`rehandshake`: снова инициализирует ArmBuf, публикует share page и ждёт
state. Klipper должен повторить команды; для firmware restart это делает
сам host.

## 8. Цикл моста

`bridge.rs` — один поток, без async:

```
poll([PTY master, rpmsg], timeout=10ms)
  ├─ PTY readable: read до 4 КиБ → to_dsp (bounded)
  ├─ rpmsg readable: read doorbell → drain DspBuf → to_host (bounded)
  ├─ drain DspBuf даже без doorbell (header authoritative)
  ├─ write to_dsp в ArmBuf, пока есть место; doorbell после записи
  ├─ write to_host в PTY, пока PTY принимает
  ├─ spill > 64 КиБ → fatal (нельзя молча терять байты)
  ├─ check_health → rehandshake при reset DSP
  └─ watchdog.feed() каждые ~1 с
```

Backpressure: если DSP не успевает, мост перестаёт читать PTY; если
Klipper не читает, мост перестаёт вычитывать DSP. Очереди ограничены,
поэтому память не растёт без предела.

При закрытии PTY slave (Klipper умер/перезапустился):

- `--reconnect-grace-ms 0` — мост сразу завершается, DSP больше не
  обслуживается;
- `>0` — мост ждёт нового открытия slave, не притворяясь живым;
- watchdog не «поддерживает видимость»: по умолчанию при выходе он
  остаётся взведённым, и плата перезагружается.

## 9. Watchdog и эксклюзивность

- `/tmp/dsp_bridge.lock` — `flock(LOCK_EX|LOCK_NB)`.
- Проверка `/proc/*/exe == /app/app`; без `--takeover` мост отказывается
  стартовать.
- `/dev/watchdog`: мост открывает его после остановки app, кормит раз в
  секунду; `--disarm-on-exit` делает magic-close `V` только при штатном
  завершении.
- SIGINT/SIGTERM/SIGHUP ставят `STOP`; цикл завершается, PTY-link удаляется.

## 10. Сборка

`flake.nix`:

- `rustc`/`rust-std` 1.99.1 — официальные tarballs, фиксированные hash;
- `armv7-unknown-linux-musleabihf`, `-C link-self-contained=yes`;
- линкер `ld.lld`;
- итог — статический ELF, не зависящий от glibc 2.23;
- `nix build .#armv7`; хостовые тесты — `nix develop && cargo test`.

Проверено: `qemu-arm result/bin/dsp_bridge selftest` → PASS.
