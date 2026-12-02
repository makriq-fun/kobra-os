#!/bin/sh
# Foreground network worker for a separately booted maintenance image.
set -eu
umask 077
export PATH=/sbin:/bin:/usr/sbin:/usr/bin

fail() { printf '%s\n' "$*" >&2; exit 1; }
[ "$#" -eq 5 ] || fail "Usage: rescue-net.sh WPA_CONF HOST_KEY CIDR NETMASK DROPBEAR"
wpa_conf=$1
host_key=$2
export KOBRA_CIDR=$3 KOBRA_NETMASK=$4
dropbear=$5
ip_address=${KOBRA_CIDR%/*}
hook=${0%/*}/rescue-dhcp.sh
case "$0" in /*) ;; *) fail "Invoke with an absolute path";; esac
[ -r "$wpa_conf" ] && [ -r "$host_key" ] && [ -x "$dropbear" ] && [ -x "$hook" ] ||
    fail "Missing rescue configuration, host key, Dropbear or DHCP hook"

# Defense in depth. The maintenance init must also have exclusive ownership
# of wlan0 and never schedule stock app, netifd WLAN, or stock Dropbear.
stock_trial=
case " $(cat /proc/cmdline) " in
    *" kobra.rescue=1 "*) ;;
    *)
        cmp -s /tmp/kobra-rescue-once/boot-id /proc/sys/kernel/random/boot_id &&
            cmp -s /etc/rc.local /rom/etc/rc.local &&
            [ "${KOBRA_RESCUE_SSH_COMMAND:-}" = /etc/kobra-rescue/rescue-command.sh ] ||
            fail "Requires a maintenance boot or a consumed one-shot trial"
        stock_trial=yes
        ;;
esac
for process in app wpa_supplicant udhcpc hostapd dropbear; do
    if pidof "$process" >/dev/null 2>&1; then fail "Conflicting process: $process"; fi
done

awk -v cidr="$KOBRA_CIDR" -v mask="$KOBRA_NETMASK" '
    BEGIN {
        if (split(cidr, c, "/") != 2 || c[2] !~ /^[0-9]+$/ || c[2]<1 || c[2]>30) exit 1
        if (split(c[1], a, "[.]") != 4 || split(mask, m, "[.]") != 4) exit 1
        prefix=c[2]
        for (i=1; i<=4; i++) {
            bits=prefix>8 ? 8 : prefix
            if (bits<0) bits=0
            if (a[i] !~ /^[0-9]+$/ || a[i]>255 || m[i] !~ /^[0-9]+$/ ||
                m[i]+0 != 256-2^(8-bits)) exit 1
            prefix-=8
        }
    }
' || fail "Invalid IPv4 CIDR or matching netmask"

if [ ! -d /sys/class/net/wlan0 ] && [ -n "$stock_trial" ]; then
    # Stock app normally loads this in response to the internal USB adapter.
    module=/rom/lib/modules/5.4.61/8723du.ko
    if [ ! -d /sys/module/8723du ]; then
        [ "$(uname -r)" = 5.4.61-ab619 ] && [ -r "$module" ] ||
            fail "Stock RTL8723DU module is unavailable for this kernel"
        insmod "$module" || fail "Cannot load the stock RTL8723DU module"
    fi
fi
attempt=0
while [ ! -d /sys/class/net/wlan0 ]; do
    attempt=$((attempt + 1))
    [ "$attempt" -le 8 ] || fail "Missing wlan0"
    sleep 1
done
addresses=$(ip -f inet addr show dev wlan0) || fail "Unable to inspect wlan0"
if printf '%s\n' "$addresses" | grep -q 'inet '; then fail "wlan0 already configured"; fi

export KOBRA_RUN=/tmp/kobra-rescue-net
grep -Fxq "ctrl_interface=$KOBRA_RUN" "$wpa_conf" &&
    grep -Fxq 'update_config=0' "$wpa_conf" || fail "Expected a private control socket and read-only WPA config"
mkdir "$KOBRA_RUN" || fail "Network worker already started or stale state in RAM"
children=
link_up=
cleanup() {
    trap '' HUP INT TERM
    for child in $children; do kill "$child" 2>/dev/null || :; done
    for child in $children; do wait "$child" 2>/dev/null || :; done
    if [ -n "$link_up" ]; then
        ip addr del "$KOBRA_CIDR" dev wlan0 2>/dev/null || :
        ip link set wlan0 down 2>/dev/null || :
    fi
    rm -rf "$KOBRA_RUN"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

ip link set wlan0 up
link_up=yes
wpa_supplicant -D nl80211,wext -i wlan0 -c "$wpa_conf" &
wpa_pid=$!
children="$wpa_pid"

associated() {
    wpa_cli -p "$KOBRA_RUN" -i wlan0 status 2>/dev/null | grep -qx 'wpa_state=COMPLETED'
}
attempt=0
until associated; do
    kill -0 "$wpa_pid" || fail "Supplicant exited"
    attempt=$((attempt + 1))
    [ "$attempt" -le 25 ] || fail "Association timed out"
    sleep 1
done

udhcpc -f -n -t 4 -T 3 -i wlan0 -r "$ip_address" -s "$hook" -p "$KOBRA_RUN/dhcp.pid" &
dhcp_pid=$!
children="$dhcp_pid $children"

attempt=0
until [ -f "$KOBRA_RUN/lease" ]; do
    kill -0 "$dhcp_pid" || fail "DHCP exited"
    attempt=$((attempt + 1))
    [ "$attempt" -le 15 ] || fail "Reserved DHCP lease was not obtained"
    sleep 1
done

set -- -F -E -s -j -k -I 30 -r "$host_key" -p "$ip_address:2222" -P "$KOBRA_RUN/ssh.pid"
if [ -n "${KOBRA_RESCUE_SSH_COMMAND:-}" ]; then
    set -- "$@" -c "$KOBRA_RESCUE_SSH_COMMAND"
fi
# The archived dropbear has its own glibc runtime. Leave BusyBox's environment alone.
if [ "$dropbear" = /opt/sbin/dropbear ]; then
    LD_LIBRARY_PATH=/opt/lib "$dropbear" "$@" &
else
    "$dropbear" "$@" &
fi
children="$! $children"
while :; do
    for child in $children; do kill -0 "$child" || fail "A network process exited"; done
    [ -f "$KOBRA_RUN/lease" ] && associated || fail "Wi-Fi or DHCP lease lost"
    sleep 1
done
