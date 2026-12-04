#!/bin/sh
# The trial SSH listener offers these fixed, key-authenticated operations.
set -eu
umask 077
export PATH=/sbin:/bin:/usr/sbin:/usr/bin
state=/tmp/kobra-rescue-once
[ -r "$state/boot-id" ] || exit 1
cmp -s "$state/boot-id" /proc/sys/kernel/random/boot_id || exit 1
case "${SSH_ORIGINAL_COMMAND:-}" in
    heartbeat)
        heartbeat=$(mktemp "$state/heartbeat.XXXXXX")
        if ! awk '{split($1,t,"[.]"); print t[1]; exit}' /proc/uptime > "$heartbeat" ||
           ! mv -f "$heartbeat" "$state/heartbeat"; then
            rm -f "$heartbeat"
            exit 1
        fi
        cat "$state/boot-id"
        ;;
    status)
        if pidof app >/dev/null 2>&1; then exit 1; fi
        cmp -s /etc/rc.local /rom/etc/rc.local
        for process in wpa_supplicant udhcpc; do
            pids=$(pidof "$process")
            case "$pids" in ''|*[!0-9]*) exit 1 ;; esac
        done
        [ ! -e /tmp/dropbear.pid ]
        cat "$state/boot-id"
        printf '%s\n' 'stock-launcher=restored' 'stock-app=absent'
        printf '%s\n' 'network-owners=exclusive'
        if grep -qx 'tty1::askfirst:/bin/login' /etc/inittab && [ -c /dev/tty1 ]; then
            printf '%s\n' 'tty1=configured'
            for pid in $(pidof askfirst login ash 2>/dev/null || :); do
                tty=$(readlink "/proc/$pid/fd/0" 2>/dev/null || :)
                if [ "$tty" = /dev/tty1 ]; then
                    printf '%s\n' 'tty1-active=yes'
                    break
                fi
            done
        fi
        if [ -f "$state/wdt-armed" ]; then
            printf 'wdt-armed=%s\n' "$(cat "$state/wdt-armed")"
        fi
        ;;
    exit-worker)
        IFS= read -r worker < "$state/worker-pid"
        case "$worker" in ''|*[!0-9]*|0|1) exit 1 ;; esac
        [ "$(cat "/proc/$worker/comm")" = sleep ]
        kill "$worker"
        ;;
    drop-link) ip link set wlan0 down ;;
    reboot-early) /sbin/reboot ;;
    qualify-wdt-test) exec /etc/kobra-rescue/dsp_bridge qualify wdt-test-reset 10 ;;
    qualify-mmap) exec /etc/kobra-rescue/dsp_bridge qualify mmap ;;
    qualify-rpmsg) exec /etc/kobra-rescue/dsp_bridge qualify rpmsg ;;
    qualify-queries) exec /etc/kobra-rescue/dsp_bridge qualify queries 0x4784c000 /etc/kobra-rescue/dsp_dictionary.json ;;
    qualify-klipper) exec /etc/kobra-rescue/run-klipper-trial.sh ;;
    klipper-start) exec /etc/kobra-rescue/klipper-session.sh start ;;
    klipper-start-override) exec /etc/kobra-rescue/klipper-session.sh start-override ;;
    klipper-rpc) exec /etc/kobra-rescue/klipper-session.sh rpc ;;
    klipper-status) exec /etc/kobra-rescue/klipper-session.sh status ;;
    klipper-estop) exec /etc/kobra-rescue/klipper-session.sh estop ;;
    klipper-stop) exec /etc/kobra-rescue/klipper-session.sh stop ;;
    klipper-put-cfg) exec /etc/kobra-rescue/klipper-session.sh put-cfg ;;
    klipper-put-gcode) exec /etc/kobra-rescue/klipper-session.sh put-gcode ;;
    klipper-logs) exec /etc/kobra-rescue/klipper-session.sh logs ;;
    kmsg-capture) exec /etc/kobra-rescue/dsp_bridge kmsg-capture 25 ;;
    dmesg-tail) dmesg | tail -n 80 ;;
    *) exit 2 ;;
esac
