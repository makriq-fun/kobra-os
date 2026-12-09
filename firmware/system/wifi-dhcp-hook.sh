#!/bin/sh
# Minimal BusyBox udhcpc hook for autonomous wlan0 networking on Kobra 2 Pro.
set -eu
export PATH=/sbin:/bin:/usr/sbin:/usr/bin

iface=${interface:-wlan0}
ip_bin=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)/ip-armhf
[ -x "$ip_bin" ] || ip_bin=/sbin/ip

prefix_from_mask() {
    awk -v m="$1" 'BEGIN {
        n=split(m, a, "."); bits=0;
        for (i=1; i<=n; i++) {
            v=a[i]+0;
            while (v > 0) { bits += (v % 2); v = int(v / 2); }
        }
        print bits;
    }'
}

case "${1:-}" in
    deconfig)
        "$ip_bin" addr flush dev "$iface" 2>/dev/null || ifconfig "$iface" 0.0.0.0 2>/dev/null || :
        ;;
    bound|renew)
        mask=${subnet:-255.255.255.0}
        prefix=$(prefix_from_mask "$mask")
        "$ip_bin" addr flush dev "$iface" 2>/dev/null || :
        "$ip_bin" addr add "${ip}/${prefix}" dev "$iface" 2>/dev/null || \
            ifconfig "$iface" "$ip" netmask "$mask" up
        if [ -n "${router:-}" ]; then
            "$ip_bin" route del default dev "$iface" 2>/dev/null || :
            for r in $router; do
                "$ip_bin" route replace default via "$r" dev "$iface" 2>/dev/null || \
                    route add default gw "$r" dev "$iface" 2>/dev/null || :
                break
            done
        fi
        if [ -n "${dns:-}" ]; then
            tmp=/tmp/resolv.conf.kobra.$$
            : > "$tmp"
            for d in $dns; do
                printf 'nameserver %s\n' "$d" >> "$tmp"
            done
            mv -f "$tmp" /tmp/resolv.conf 2>/dev/null || rm -f "$tmp"
        fi
        ;;
esac
exit 0
