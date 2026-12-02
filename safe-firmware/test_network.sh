#!/bin/sh
# Exercise the DHCP event hook on a disposable veth in a private namespace.
set -eu
hook=$(realpath "$(dirname "$0")/rescue-dhcp.sh")
unshare -Urnm sh -eu -c '
    mount -t tmpfs -o mode=1777 tmpfs /tmp
    mkdir /tmp/kobra-rescue-net
    ip link add wlan0 type veth peer name management-peer
    ip link set wlan0 up
    export KOBRA_RUN=/tmp/kobra-rescue-net KOBRA_CIDR=192.0.2.15/24 KOBRA_NETMASK=255.255.255.0
    export interface=wlan0 ip=192.0.2.15 subnet=255.255.255.0
    "$1" bound
    test -f "$KOBRA_RUN/lease"
    command ip -4 addr show dev wlan0 | grep -q "192.0.2.15/24"
    "$1" renew
    test -f "$KOBRA_RUN/lease"
    test -z "$(command ip -4 route show default)"
    ip=192.0.2.99 "$1" renew
    test ! -f "$KOBRA_RUN/lease"
    test -z "$(command ip -4 -o addr show dev wlan0)"
    "$1" bound
    "$1" deconfig
    test ! -f "$KOBRA_RUN/lease"
    test -z "$(command ip -4 -o addr show dev wlan0)"
    printf "%s\n" "isolated DHCP hook passed"
' sh "$hook"
