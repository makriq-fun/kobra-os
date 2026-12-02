#!/bin/sh
# Run the production boot hook against a synthetic /etc and a stub reboot.
set -eu
src=$(realpath "$(dirname "$0")")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/etc/kobra-rescue" "$work/rom/etc" "$work/sbin"
cp "$src/boot-once.sh" "$src/rc.once" "$src/rescue-dhcp.sh" \
    "$src/rescue-command.sh" "$work/etc/kobra-rescue/"
printf '%s\n' '192.0.2.15/24 255.255.255.0' > "$work/etc/kobra-rescue/address"
touch "$work/etc/kobra-rescue/wpa.conf"
cat > "$work/rom/etc/rc.local" <<'STOCK'
#!/bin/sh
printf '%s\n' stock >> /etc/events
STOCK
cat > "$work/etc/kobra-rescue/rescue-net.sh" <<'NET'
#!/bin/sh
cmp -s /etc/rc.local /rom/etc/rc.local || exit 10
printf '%s\n' restored-before-network >> /etc/events
exit 1
NET
cat > "$work/sbin/reboot" <<'REBOOT'
#!/bin/sh
printf '%s\n' reboot-requested >> /etc/events
exit 1
REBOOT
chmod +x "$work/sbin/reboot" "$work/etc/kobra-rescue/rescue-net.sh"
cp "$work/etc/kobra-rescue/rc.once" "$work/etc/rc.local"
path_bin=$(realpath /run/current-system/sw/bin)
bwrap --unshare-all --die-with-parent --proc /proc --dev /dev --tmpfs /tmp \
    --ro-bind /nix/store /nix/store --ro-bind "$path_bin" /usr/bin \
    --ro-bind "$(command -v sh)" /bin/sh \
    --bind "$work/etc" /etc --ro-bind "$work/rom" /rom \
    --ro-bind "$work/sbin" /sbin /bin/sh -e -c '
        export PATH=/sbin:/bin:/usr/sbin:/usr/bin
        /etc/kobra-rescue/boot-once.sh proof
        cmp -s /etc/rc.local /etc/kobra-rescue/rc.once
        /etc/kobra-rescue/boot-once.sh disarm
        cmp -s /etc/rc.local /rom/etc/rc.local
        /etc/kobra-rescue/boot-once.sh arm
        cmp -s /etc/rc.local /etc/kobra-rescue/rc.once
        /bin/sh /etc/rc.local
        cmp -s /etc/rc.local /rom/etc/rc.local
        /bin/sh /etc/rc.local
        test "$(sed -n 2p /etc/kobra-rescue/last-result)" = network-exited
        test "$(cat /etc/events)" = "$(printf "%s\n" restored-before-network reboot-requested stock stock)"
    '
