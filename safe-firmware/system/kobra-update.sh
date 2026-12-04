#!/bin/sh
# Atomic, power-cut-safe A/B slot installer & updater for Anycubic Kobra 2 Pro.
# Supports both initial installation (from stock) and live/USB A/B updates.
set -eu
umask 022

BOOT_DIR=${KOBRA_BOOT_DIR:-/etc/kobra-boot}
STATE_DIR=$BOOT_DIR/state
RUN_DIR=${KOBRA_RUN_DIR:-/tmp/kobra-klipper}
UDISK=${KOBRA_UDISK:-/mnt/UDISK}
OS_ROOT=$UDISK/kobra-os
SKIP_HW_CHECK=${KOBRA_UPDATE_SKIP_HW_CHECK:-0}
[ "$SKIP_HW_CHECK" = "1" ] || export PATH=/sbin:/bin:/usr/sbin:/usr/bin

die() {
    printf '[kobra-update] ERROR: %s\n' "$*" >&2
    exit 1
}

log() {
    printf '[kobra-update] %s\n' "$*"
}

atomic_write() {
    dest=$1
    val=$2
    mkdir -p "$(dirname "$dest")"
    tmp="${dest}.tmp.$$"
    printf '%s\n' "$val" > "$tmp"
    sync
    mv -f "$tmp" "$dest"
    sync
}

read_state() {
    f="$STATE_DIR/$1"
    def=${2:-}
    if [ -r "$f" ]; then
        IFS= read -r v < "$f" || v=$def
        printf '%s' "$v"
    else
        printf '%s' "$def"
    fi
}

check_hardware_compat() {
    version_json=$1
    [ "$SKIP_HW_CHECK" = "1" ] && return 0

    # Verify architecture & kernel revision match Trigorilla Spe A (Allwinner R528).
    arch=$(uname -m)
    [ "$arch" = "armv7l" ] || die "Unsupported CPU architecture: $arch (expected armv7l)"

    krel=$(uname -r)
    [ "$krel" = "5.4.61-ab619" ] || die "Unsupported kernel release: $krel (expected 5.4.61-ab619)"

    grep -q '"board"[[:space:]]*:[[:space:]]*"trigorilla-spe-a-r528"' "$version_json" ||
        die "Package board mismatch in version.json"

    [ -e /dev/dsp_debug ] && [ -e /dev/fb0 ] ||
        die "Required R528 hardware devices (/dev/dsp_debug, /dev/fb0) not present"
    stock_app=$(sha256sum /rom/app/app) || die "Cannot identify the factory Kobra 2 Pro image"
    [ "${stock_app%% *}" = d36e4ecf0117a523fcfe62daafe05252487f3d053bf6789dc068525b62119601 ] ||
        die "Factory image differs from the qualified Kobra 2 Pro 3.1.5 image"
}

verify_archive_sha256() {
    pkg=$1
    sha_file="${pkg%.tar.gz}.sha256"
    [ -r "$sha_file" ] || sha_file="${pkg}.sha256"
    [ -r "$sha_file" ] || die "Missing checksum file alongside $pkg"
    expected=$(awk '{print $1; exit}' "$sha_file")
    [ "${#expected}" -eq 64 ] || die "Invalid archive SHA-256 in $sha_file"
    sum=$(sha256sum "$pkg") || die "Cannot read archive $pkg"
    ARCHIVE_SHA=${sum%% *}
    [ "$expected" = "$ARCHIVE_SHA" ] || die "Archive SHA-256 mismatch (expected $expected, got $ARCHIVE_SHA)"
    log "Archive SHA-256 verified ($ARCHIVE_SHA)"
}

apply_package() {
    pkg=$1
    install_mode=${2:-apply}
    [ -r "$pkg" ] || die "Package not readable: $pkg"
    if [ "$SKIP_HW_CHECK" != "1" ]; then
        grep -q " $UDISK " /proc/mounts || die "The UDISK partition is not mounted"
    fi
    mkdir -p "$RUN_DIR"
    exec 9>"$RUN_DIR/update.lock"
    flock -n 9 || die "Another update is in progress"

    verify_archive_sha256 "$pkg"
    if [ "$install_mode" = auto ] && [ "$(read_state last_auto_archive)" = "$ARCHIVE_SHA" ]; then
        log "This USB archive has already been processed"
        return 0
    fi

    mkdir -p "$OS_ROOT/slots" "$STATE_DIR"

    # Choose inactive slot for atomic swap (never overwrite the currently running slot!).
    cur_active=$(read_state active_slot "")
    case "$cur_active" in
        a) target_slot=b ;;
        b|"") target_slot=a ;;
        *) die "Invalid active slot: $cur_active" ;;
    esac
    [ "$install_mode" != install ] || [ -z "$cur_active" ] ||
        die "Slots already installed; use apply to update the inactive slot"
    running_slot=$(cat "$RUN_DIR/boot-slot" 2>/dev/null || :)
    [ "$target_slot" != "$running_slot" ] || die "Slot $target_slot is currently running"
    for existing in "$cur_active" "$(read_state pending_slot)"; do
        case "$existing" in a|b) ;; *) continue ;; esac
        if [ "$(cat "$OS_ROOT/slots/$existing/archive.sha256" 2>/dev/null || :)" = "$ARCHIVE_SHA" ] &&
           (cd "$OS_ROOT/slots/$existing" && sha256sum -c manifest.sha256 >/dev/null 2>&1); then
            log "This package is already staged or active in slot '$existing'"
            if [ "$install_mode" = auto ]; then
                atomic_write "$STATE_DIR/last_auto_archive" "$ARCHIVE_SHA"
            fi
            return 0
        fi
    done

    staging="$OS_ROOT/slots/${target_slot}.staging"
    dest="$OS_ROOT/slots/${target_slot}"
    old="$OS_ROOT/slots/${target_slot}.old"

    log "Staging package into inactive slot '$target_slot' ($staging)..."
    rm -rf "$staging" "$old"
    mkdir -p "$staging"

    # Clean up staging dir on any error (leaves active slot completely untouched!).
    trap 'rm -rf "$staging"' EXIT

    tar -xzf "$pkg" -C "$staging" || die "Failed to extract $pkg"

    [ -r "$staging/version.json" ] || die "Package missing version.json"
    [ -r "$staging/manifest.sha256" ] || die "Package missing manifest.sha256"
    [ -x "$staging/bin/kobra-supervisor" ] || die "Package missing bin/kobra-supervisor"
    [ -x "$staging/bin/dsp_bridge" ] || die "Package missing bin/dsp_bridge"

    check_hardware_compat "$staging/version.json"

    log "Verifying internal manifest.sha256..."
    (cd "$staging" && sha256sum -c manifest.sha256 >/dev/null) ||
        die "Internal manifest.sha256 verification failed"
    printf '%s\n' "$ARCHIVE_SHA" > "$staging/archive.sha256"

    # Persist all extracted files to eMMC before swapping pointers.
    sync

    # Replacing the inactive slot retires any known-good release it held.
    if [ "$(read_state fallback_slot)" = "$target_slot" ]; then
        rm -f "$STATE_DIR/fallback_slot"
        sync
    fi

    # Atomic directory swap of inactive slot.
    if [ -d "$dest" ]; then
        mv "$dest" "$old"
    fi
    mv "$staging" "$dest"
    trap - EXIT
    sync
    rm -rf "$old"

    # Publish the legacy data copy after it has been written completely.
    if [ -z "$cur_active" ] && [ ! -e "$OS_ROOT/data" ] &&
       [ -d "$UDISK/.kobra-klipper/data/config" ] && [ ! -L "$UDISK/.kobra-klipper/data" ]; then
        log "Migrating existing user data from .kobra-klipper/data -> kobra-os/data..."
        data_staging="$OS_ROOT/.data-import"
        rm -rf "$data_staging"
        mkdir "$data_staging"
        trap 'rm -rf "$data_staging"' EXIT
        cp -a "$UDISK/.kobra-klipper/data/." "$data_staging/"
        sync
        mv "$data_staging" "$OS_ROOT/data"
        trap - EXIT
        sync
    fi
    mkdir -p "$OS_ROOT/data"

    if [ -z "$cur_active" ]; then
        atomic_write "$STATE_DIR/active_slot" "$target_slot"
        rm -f "$STATE_DIR/pending_slot"
        atomic_write "$STATE_DIR/boot_attempts" 0
        if [ ! -r "$STATE_DIR/mode" ]; then
            atomic_write "$STATE_DIR/mode" stock
        fi
        log "Installed into slot '$target_slot' (boot mode: $(read_state mode stock))"
    else
        # Mark as pending trial boot: boot manager will promote to active_slot once
        # Klipper reaches ready, or auto-rollback to $cur_active after 2 failed boots.
        atomic_write "$STATE_DIR/trial_attempts" 0
        atomic_write "$STATE_DIR/pending_slot" "$target_slot"
        log "Staged atomic A/B update in slot '$target_slot' (current active='$cur_active', trial pending on next boot)"
    fi

    if [ "$install_mode" = auto ]; then
        atomic_write "$STATE_DIR/last_auto_archive" "$ARCHIVE_SHA"
    fi
}

case "${1:-}" in
    apply|auto|install)
        [ -n "${2:-}" ] || die "usage: $0 $1 <kobra-fw-update.tar.gz>"
        apply_package "$2" "$1"
        ;;
    verify)
        [ -n "${2:-}" ] || die "usage: $0 verify <kobra-fw-update.tar.gz>"
        verify_archive_sha256 "$2"
        echo "OK"
        ;;
    *)
        echo "usage: $0 apply|auto|install|verify <kobra-fw-update.tar.gz>" >&2
        exit 2
        ;;
esac
