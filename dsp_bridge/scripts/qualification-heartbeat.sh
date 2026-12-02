#!/bin/sh
# Host side only. This never arms or reboots the printer.
set -eu
[ "$#" -ge 2 ] || { echo "usage: $0 RESCUE_SSH_ALIAS EXPECTED_BOOT_ID [SSH_OPTIONS...]" >&2; exit 2; }
alias=$1
expected=$2
shift 2
case "$alias" in ''|-*) exit 2 ;; esac
for command in status heartbeat; do
    reply=$(timeout 5 ssh -T -o BatchMode=yes -o StrictHostKeyChecking=yes "$@" "$alias" "$command")
    test "$(printf '%s\n' "$reply" | sed -n '1p')" = "$expected"
    if [ "$command" = status ]; then
        for line in stock-launcher=restored stock-app=absent network-owners=exclusive tty1-active=yes; do
            printf '%s\n' "$reply" | grep -Fxq "$line"
        done
    else
        test "$reply" = "$expected"
    fi
    printf '%s\n' "$reply"
done
while :; do
    sleep 3
    reply=$(timeout 5 ssh -T -o BatchMode=yes -o StrictHostKeyChecking=yes "$@" "$alias" heartbeat)
    test "$reply" = "$expected"
done
