#!/bin/sh
# Admin CLI for Kobra 2 Pro boot mode, A/B slot rollback, updates, and stock recovery.
set -eu
export PATH=/sbin:/bin:/usr/sbin:/usr/bin

BOOT_DIR=${KOBRA_BOOT_DIR:-/etc/kobra-boot}
STATE_DIR=$BOOT_DIR/state
RUN_DIR=${KOBRA_RUN_DIR:-/tmp/kobra-klipper}
SOCK=$RUN_DIR/supervisor.sock

atomic_write() {
    mkdir -p "$STATE_DIR"
    tmp="${1}.tmp.$$"
    printf '%s\n' "$2" > "$tmp"
    sync
    mv -f "$tmp" "$1"
    sync
}

read_state() {
    [ -r "$STATE_DIR/$1" ] && cat "$STATE_DIR/$1" || printf '%s\n' "${2:-}"
}

ipc_call() {
    payload=$1
    if [ -S "$SOCK" ]; then
        for py in /mnt/UDISK/kobra-os/slots/*/bin/python-armhf; do
            if [ -x "$py" ]; then
                "$py" - "$SOCK" "$payload" <<'PY'
import json, socket, sys
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.settimeout(5.0)
s.connect(sys.argv[1])
s.sendall((sys.argv[2] + "\n").encode())
data = s.makefile().readline(8192).strip()
print(data)
sys.exit(not json.loads(data).get("ok", False))
PY
                return $?
            fi
        done
    fi
    return 1
}

case "${1:-status}" in
    status)
        echo "mode:          $(read_state mode stock)"
        echo "active_slot:   $(read_state active_slot none)"
        echo "fallback_slot: $(read_state fallback_slot none)"
        echo "pending_slot:  $(read_state pending_slot none)"
        echo "boot_attempts: $(read_state boot_attempts 0)"
        echo "trial_attempts: $(read_state trial_attempts 0)"
        echo "last_reason:   $(read_state last_reason none)"
        if [ -S "$SOCK" ]; then
            echo "supervisor:    running"
            ipc_call '{"cmd":"status"}' || true
        else
            echo "supervisor:    stopped (stock mode or not started)"
        fi
        ;;
    kobra)
        atomic_write "$STATE_DIR/boot_attempts" 0
        atomic_write "$STATE_DIR/mode" kobra
        echo "Boot mode set to: kobra (takes effect on reboot)"
        ;;
    once)
        [ "$(read_state mode stock)" = stock ] && [ ! -S "$SOCK" ] ||
            { echo "One-shot boot must be requested from stock mode" >&2; exit 1; }
        atomic_write "$STATE_DIR/mode" once
        echo "One-shot Kobra boot requested (takes effect on reboot)"
        ;;
    stock)
        if [ -S "$SOCK" ]; then
            ipc_call '{"cmd":"switch_stock"}'
        else
            atomic_write "$STATE_DIR/mode" stock
            atomic_write "$STATE_DIR/boot_attempts" 0
            echo "Boot mode set to: stock (takes effect on reboot)"
        fi
        ;;
    rollback)
        if [ -S "$SOCK" ]; then
            ipc_call '{"cmd":"rollback"}'
        else
            cur=$(read_state active_slot a)
            fb=$(read_state fallback_slot "")
            [ -n "$fb" ] && [ "$fb" != "$cur" ] || { echo "No fallback slot available" >&2; exit 1; }
            atomic_write "$STATE_DIR/active_slot" "$fb"
            atomic_write "$STATE_DIR/fallback_slot" "$cur"
            rm -f "$STATE_DIR/pending_slot"
            atomic_write "$STATE_DIR/boot_attempts" 0
            echo "Swapped active_slot: $cur -> $fb (reboot to activate)"
        fi
        ;;
    update)
        [ -n "${2:-}" ] || { echo "usage: $0 update <kobra-fw-update.tar.gz>" >&2; exit 2; }
        exec "$BOOT_DIR/kobra-update.sh" apply "$2"
        ;;
    uninstall)
        echo "Restoring stock /rom/etc/rc.local (preserving user data on /mnt/UDISK/kobra-os/data)..."
        cp -p /rom/etc/rc.local /etc/rc.local.restore.$$
        sync
        mv -f /etc/rc.local.restore.$$ /etc/rc.local
        sync
        atomic_write "$STATE_DIR/mode" stock
        atomic_write "$STATE_DIR/boot_attempts" 0
        echo "Stock /etc/rc.local restored. Rebooting safely..."
        if [ -S "$SOCK" ]; then
            ipc_call '{"cmd":"reboot"}' || /sbin/reboot
        else
            /sbin/reboot
        fi
        ;;
    reboot)
        if [ -S "$SOCK" ]; then
            ipc_call '{"cmd":"reboot"}'
        else
            sync
            /sbin/reboot
        fi
        ;;
    *)
        echo "usage: $0 status|once|kobra|stock|rollback|update <pkg>|uninstall|reboot" >&2
        exit 2
        ;;
esac
