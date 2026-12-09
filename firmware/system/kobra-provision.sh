#!/bin/sh
# Install the small recovery launcher from a trusted firmware build, while in stock.
set -eu
umask 022
export PATH=/sbin:/bin:/usr/sbin:/usr/bin

src=${1:?usage: kobra-provision.sh <trusted-system-directory>}
boot=/etc/kobra-boot
[ "$(id -u)" = 0 ] && [ "$(uname -m)" = armv7l ] &&
    [ "$(uname -r)" = 5.4.61-ab619 ] && [ -c /dev/dsp_debug ] &&
    [ -c /dev/fb0 ] && [ -r /rom/etc/rc.local ] || {
    echo "Expected root on a supported Trigorilla Spe A printer" >&2
    exit 1
}
stock_app=$(sha256sum /rom/app/app)
[ "${stock_app%% *}" = d36e4ecf0117a523fcfe62daafe05252487f3d053bf6789dc068525b62119601 ] || {
    echo "Expected the qualified factory Kobra 2 Pro 3.1.5 image" >&2
    exit 1
}
[ ! -S /tmp/kobra-klipper/supervisor.sock ] || {
    echo "Run the provisioner in stock mode" >&2
    exit 1
}
for file in kobra-boot.sh kobra-update.sh kobra-boot-ctl.sh rc.local.kobra; do
    /bin/sh -n "$src/$file"
done

replace_file() {
    source=$1
    dest=$2
    permissions=$3
    cp "$source" "$dest.new.$$"
    chmod "$permissions" "$dest.new.$$"
    sync
    mv -f "$dest.new.$$" "$dest"
    sync
}

mkdir -p "$boot/state"
printf 'stock\n' > "$boot/state/mode.input.$$"
replace_file "$boot/state/mode.input.$$" "$boot/state/mode" 644
rm "$boot/state/mode.input.$$"
for file in kobra-boot.sh kobra-update.sh kobra-boot-ctl.sh; do
    replace_file "$src/$file" "$boot/$file" 755
done
(cd "$boot" && sha256sum kobra-boot.sh > "boot.sha256.input.$$")
replace_file "$boot/boot.sha256.input.$$" "$boot/boot.sha256" 644
rm "$boot/boot.sha256.input.$$"
ln -sf "$boot/kobra-boot-ctl.sh" /usr/bin/kobra-boot
replace_file "$src/rc.local.kobra" /etc/rc.local 755
echo "Recovery launcher provisioned. The boot mode is stock."
