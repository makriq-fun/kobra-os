#!/bin/sh
# Accept only the configured reservation on the isolated management LAN.
set -eu
[ "${interface:-}" = wlan0 ] && [ "${KOBRA_RUN:-}" = /tmp/kobra-rescue-net ] || exit 1
case "$1" in
    bound|renew)
        if [ "${ip:-}" = "${KOBRA_CIDR%/*}" ] && [ "${subnet:-}" = "$KOBRA_NETMASK" ]; then
            addresses=$(ip -f inet addr show dev wlan0)
            if ! printf '%s\n' "$addresses" | awk -v cidr="$KOBRA_CIDR" '
                $1 == "inet" && $2 == cidr { found=1 } END { exit !found }
            '; then
                ip addr add "$KOBRA_CIDR" dev wlan0
            fi
            : > "$KOBRA_RUN/lease"
            exit 0
        fi
        ;;
    deconfig|nak|leasefail) ;;
    *) exit 0 ;;
esac
rm -f "$KOBRA_RUN/lease"
ip addr del "$KOBRA_CIDR" dev wlan0 2>/dev/null || :
