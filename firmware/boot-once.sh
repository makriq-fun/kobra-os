#!/bin/sh
# The stock path is restored on disk before the experiment can start.
set -eu
umask 077
export PATH=/sbin:/bin:/usr/sbin:/usr/bin
base=/etc/kobra-rescue
state=/tmp/kobra-rescue-once
stock=/rom/etc/rc.local
rc=/etc/rc.local

replace_durably() {
    original=$1
    destination=$2
    staged=$(mktemp "${destination}.restore.XXXXXX") || return 1
    if ! cp -p "$original" "$staged" || ! cmp -s "$original" "$staged" ||
       ! mv -f "$staged" "$destination"; then
        rm -f "$staged"
        return 1
    fi
    sync && cmp -s "$original" "$destination"
}

uptime_seconds() {
    awk '{split($1,t,"[.]"); print t[1]; exit}' /proc/uptime
}

case "${1:-}" in
    proof)
        # Rehearse on a hidden test file on the same overlay, with no boot hook.
        fixture=$(mktemp -d /etc/.kobra-rollback-proof.XXXXXX)
        trap 'rm -rf "$fixture"' EXIT
        trap 'exit 1' HUP INT TERM
        printf '%s\n' 'inert trial fixture' > "$fixture/rc.local"
        replace_durably "$stock" "$fixture/rc.local"
        sha256sum "$fixture/rc.local" "$stock"
        exit 0
        ;;
    arm)
        [ ! -e "$state" ] && cmp -s "$stock" "$rc" || exit 1
        [ -x "$base/rescue-net.sh" ] && [ -x "$base/rescue-dhcp.sh" ] &&
            [ -x "$base/rescue-command.sh" ] && [ -r "$base/wpa.conf" ] &&
            [ -r "$base/address" ] || exit 1
        if [ -n "${2:-}" ]; then
            case "$2" in ''|*[!0-9]*) exit 2 ;; esac
            [ "$2" -ge 60 ] && [ "$2" -le 3600 ] || exit 2
            printf '%s\n' "$2" > "$base/session-limit"
        else
            rm -f "$base/session-limit"
        fi
        replace_durably "$base/rc.once" "$rc"
        exit 0
        ;;
    disarm)
        rm -f "$base/session-limit"
        if cmp -s "$stock" "$rc"; then exit 0; fi
        cmp -s "$base/rc.once" "$rc" || exit 1
        replace_durably "$stock" "$rc"
        exit 0
        ;;
    boot) ;;
    *) exit 2 ;;
esac

cmp -s "$base/rc.once" "$rc" || exit 1
replace_durably "$stock" "$rc" || exit 1
# Interruptions after this point can only boot the restored stock launcher.
pidof app >/dev/null 2>&1 && exit 1
[ -r "$base/wpa.conf" ] && [ -r "$base/address" ] || exit 1
IFS=' ' read -r cidr netmask extra < "$base/address" || exit 1
[ -n "$cidr" ] && [ -n "$netmask" ] && [ -z "$extra" ] || exit 1
max_uptime=150
if [ -r "$base/session-limit" ]; then
    IFS= read -r custom_limit < "$base/session-limit" || custom_limit=
    rm -f "$base/session-limit"
    sync
    case "$custom_limit" in
        ''|*[!0-9]*) ;;
        *)
            if [ "$custom_limit" -ge 60 ] && [ "$custom_limit" -le 3600 ]; then
                max_uptime=$custom_limit
            fi
            ;;
    esac
fi
mkdir "$state" || exit 1
cat /proc/sys/kernel/random/boot_id > "$state/boot-id"
printf '%s\n' "$max_uptime" > "$state/max-uptime"

write_result() {
    result=$(mktemp "$base/.last-result.XXXXXX") || return 1
    {
        cat "$state/boot-id"
        printf '%s\n' "$1"
    } > "$result" && mv -f "$result" "$base/last-result" && return 0
    rm -f "$result"
    return 1
}
write_result started || :

# Arm the SoC hardware watchdog when dsp_bridge is installed so even a hard
# Linux kernel hang or stalled reboot forces a hardware reset back to stock.
if [ -x "$base/dsp_bridge" ]; then
    "$base/dsp_bridge" wdt-guard "$state" "$max_uptime" 60 20 16 </dev/null >/dev/null 2>&1 &
fi

# A second process can initiate the stock reboot even if the polling loop stalls.
(
    sleep "$max_uptime"
    touch "$state/stop-guard" 2>/dev/null || :
    /sbin/reboot
) </dev/null &
timer=$!

export KOBRA_RESCUE_SSH_COMMAND="$base/rescue-command.sh"
"$base/rescue-net.sh" "$base/wpa.conf" /opt/etc/dropbear/dropbear_ed25519_host_key \
    "$cidr" "$netmask" /opt/sbin/dropbear > "$state/network.log" 2>&1 &
network=$!
sleep "$((max_uptime + 60))" &
worker=$!
printf '%s\n' "$worker" > "$state/worker-pid"

start=$(uptime_seconds)
reason=startup-timeout
while kill -0 "$network" 2>/dev/null && kill -0 "$worker" 2>/dev/null; do
    now=$(uptime_seconds)
    if [ -f "$state/heartbeat" ]; then
        IFS= read -r last < "$state/heartbeat" || last=0
        case "$last" in ''|*[!0-9]*) last=0 ;; esac
        reason=lease-expired
        [ "$((now - last))" -le 15 ] || break
    else
        [ "$((now - start))" -le 55 ] || break
    fi
    sleep 1
done
if ! kill -0 "$worker" 2>/dev/null; then
    reason=worker-exited
elif ! kill -0 "$network" 2>/dev/null; then
    reason=network-exited
fi
write_result "$reason" || :
if [ "$reason" = network-exited ] && [ -f "$state/network.log" ]; then
    tail -n 25 "$state/network.log" > "$base/last-network.log" || :
fi
kill "$worker" "$network" 2>/dev/null || :
touch "$state/stop-guard" 2>/dev/null || :
# Keep the timer alive until shutdown starts. It covers stalls during teardown.
if /sbin/reboot; then
    wait "$timer"
fi
kill "$timer" 2>/dev/null || :
wait "$network" 2>/dev/null || :
wait "$worker" 2>/dev/null || :
exit 1
