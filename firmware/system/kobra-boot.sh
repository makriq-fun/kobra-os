#!/bin/sh
# Minimal zero-dependency POSIX boot manager for Anycubic Kobra 2 Pro.
# The early recovery path uses stock system tools and runs before either stack.
set -u
umask 022

BOOT_DIR=${KOBRA_BOOT_DIR:-/etc/kobra-boot}
STATE_DIR=$BOOT_DIR/state
UDISK=${KOBRA_UDISK:-/mnt/UDISK}
OS_ROOT=$UDISK/kobra-os
RUN_DIR=${KOBRA_RUN_DIR:-/tmp/kobra-klipper}
USB_MNT=${KOBRA_USB_BOOT_MNT:-/tmp/kobra-usb-boot}
LOG_FILE=/tmp/kobra-boot.log
STOCK_RC=${KOBRA_STOCK_RC:-/rom/etc/rc.local}
TARGET_RC=${KOBRA_TARGET_RC:-/etc/rc.local}
DRY_RUN=${KOBRA_BOOT_DRY_RUN:-0}
[ "$DRY_RUN" = "1" ] || export PATH=/sbin:/bin:/usr/sbin:/usr/bin

mkdir -p "$STATE_DIR" "$RUN_DIR"

log() {
    printf '[kobra-boot] %s\n' "$*" >> "$LOG_FILE" 2>/dev/null || :
}

atomic_write() {
    dest=$1
    val=$2
    tmp="${dest}.tmp.$$"
    printf '%s\n' "$val" > "$tmp" || return 1
    sync
    mv -f "$tmp" "$dest" || { rm -f "$tmp"; return 1; }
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

# PWM4 piezo buzzer feedback (works even with dead screen/Wi-Fi).
beep_pattern() {
    [ "$DRY_RUN" = "1" ] && return 0
    count=$1
    on_ms=$2
    off_ms=$3
    pwm=/sys/class/pwm/pwmchip0/pwm4
    if [ ! -d "$pwm" ] && [ -w /sys/class/pwm/pwmchip0/export ]; then
        echo 4 > /sys/class/pwm/pwmchip0/export 2>/dev/null || :
    fi
    [ -w "$pwm/enable" ] || return 0
    echo 400000 > "$pwm/period" 2>/dev/null || :
    echo 200000 > "$pwm/duty_cycle" 2>/dev/null || :
    echo inversed > "$pwm/polarity" 2>/dev/null || :
    i=0
    while [ "$i" -lt "$count" ]; do
        echo 1 > "$pwm/enable" 2>/dev/null || :
        usleep "$((on_ms * 1000))" 2>/dev/null || sleep 1
        echo 0 > "$pwm/enable" 2>/dev/null || :
        usleep "$((off_ms * 1000))" 2>/dev/null || :
        i=$((i + 1))
    done
}

boot_stock() {
    reason=$1
    log "launching stock /app/app (reason=$reason)"
    if [ "$(read_state last_reason)" != "$reason" ]; then
        atomic_write "$STATE_DIR/last_reason" "$reason" || :
    fi
    if [ "$DRY_RUN" = "1" ]; then
        printf 'BOOT_STOCK %s\n' "$reason"
        exit 0
    fi
    exec /bin/sh "$STOCK_RC"
}

try_mount_usb_ro() {
    dev=$1
    mkdir -p "$USB_MNT"
    for fs in vfat exfat ext4 ext2 ext3; do
        options=ro,nosuid,nodev,noexec
        case "$fs" in ext4|ext3) options=$options,noload ;; esac
        if mount -t "$fs" -o "$options" "$dev" "$USB_MNT" >/dev/null 2>&1; then
            return 0
        fi
    done
    if [ -x /usr/bin/ntfs-3g ]; then
        if /usr/bin/ntfs-3g -o ro,nosuid,nodev,noexec "$dev" "$USB_MNT" >/dev/null 2>&1; then
            return 0
        fi
    fi
    return 1
}

find_trigger_file() {
    dir=$1
    base=$2
    for candidate in "$dir/$base" "$dir/${base}.txt" "$dir/${base}.TXT"; do
        if [ -e "$candidate" ]; then
            printf '%s' "$candidate"
            return 0
        fi
    done
    return 1
}

# =========================================================================
# PHASE 1: INDEPENDENT USB EMERGENCY RECOVERY (runs BEFORE anything else!)
# =========================================================================
check_usb_recovery() {
    usb_devs=${KOBRA_USB_TEST_DIR:-}
    if [ -n "$usb_devs" ] && [ -d "$usb_devs" ]; then
        # Test mode: directory directly simulates mounted USB stick.
        USB_MNT=$usb_devs
        mounted_usb=1
    else
        mounted_usb=0
        update_dev=""
        [ "$DRY_RUN" = "1" ] && return 0
        # A cold start can reach rc.local before the hub or flash drive enumerates.
        w=0
        while [ "$w" -lt 4 ] && [ ! -b /dev/sda1 ] && [ ! -b /dev/sda ]; do
            sleep 1
            w=$((w + 1))
        done
        for dev in /dev/sd[a-z][0-9]* /dev/sd[a-z]; do
            [ -b "$dev" ] || continue
            try_mount_usb_ro "$dev" || continue
            if find_trigger_file "$USB_MNT" KOBRA_UNINSTALL >/dev/null ||
               find_trigger_file "$USB_MNT" KOBRA_RECOVERY_STOCK >/dev/null; then
                log "mounted USB device $dev read-only for early boot check"
                mounted_usb=1
                break
            fi
            if [ -z "$update_dev" ] && [ -r "$USB_MNT/kobra-fw-update.tar.gz" ] &&
               find_trigger_file "$USB_MNT" KOBRA_AUTO_UPDATE >/dev/null; then
                update_dev=$dev
            fi
            umount "$USB_MNT" >/dev/null 2>&1 || return 1
        done
        if [ "$mounted_usb" = "0" ] && [ -n "$update_dev" ] && try_mount_usb_ro "$update_dev"; then
            log "mounted USB device $update_dev read-only for early boot update"
            mounted_usb=1
        fi
    fi

    [ "$mounted_usb" = "1" ] || return 0

    if find_trigger_file "$USB_MNT" KOBRA_UNINSTALL >/dev/null; then
        log "USB trigger KOBRA_UNINSTALL detected! Restoring stock /etc/rc.local"
        beep_pattern 4 100 80
        if [ -r "$STOCK_RC" ]; then
            cp -p "$STOCK_RC" "${TARGET_RC}.restore.$$" &&
                sync &&
                mv -f "${TARGET_RC}.restore.$$" "$TARGET_RC" &&
                sync
        fi
        atomic_write "$STATE_DIR/mode" stock || :
        atomic_write "$STATE_DIR/boot_attempts" 0 || :
        [ -n "$usb_devs" ] || umount "$USB_MNT" >/dev/null 2>&1 || :
        boot_stock "usb-uninstall"
    fi

    if find_trigger_file "$USB_MNT" KOBRA_RECOVERY_STOCK >/dev/null; then
        log "USB trigger KOBRA_RECOVERY_STOCK detected! Switching to stock mode"
        beep_pattern 3 120 100
        atomic_write "$STATE_DIR/mode" stock || :
        atomic_write "$STATE_DIR/boot_attempts" 0 || :
        [ -n "$usb_devs" ] || umount "$USB_MNT" >/dev/null 2>&1 || :
        boot_stock "usb-recovery-stock"
    fi

    if find_trigger_file "$USB_MNT" KOBRA_AUTO_UPDATE >/dev/null &&
       [ -r "$USB_MNT/kobra-fw-update.tar.gz" ] &&
       [ -x "$BOOT_DIR/kobra-update.sh" ]; then
        log "USB trigger KOBRA_AUTO_UPDATE detected! Applying offline update..."
        beep_pattern 1 150 100
        if { [ "$DRY_RUN" = "1" ] || grep -q " $UDISK " /proc/mounts; } &&
           "$BOOT_DIR/kobra-update.sh" auto "$USB_MNT/kobra-fw-update.tar.gz" >> "$LOG_FILE" 2>&1; then
            log "USB auto-update applied cleanly"
            beep_pattern 2 200 120
        else
            log "USB auto-update FAILED; continuing with existing slot"
            beep_pattern 5 60 60
        fi
    fi

    [ -n "$usb_devs" ] || umount "$USB_MNT" >/dev/null 2>&1 || :
}

check_usb_recovery

# =========================================================================
# PHASE 2: CHECK BOOT MODE
# =========================================================================
MODE=$(read_state mode stock)
case "$MODE" in
    once)
        # Consume the request before starting any custom process.
        atomic_write "$STATE_DIR/mode" stock || boot_stock "once-state-write-failed"
        ;;
    kobra) ;;
    *) boot_stock "mode=$MODE" ;;
esac

# =========================================================================
# PHASE 3: VERIFY UDISK AND A/B SLOT INTEGRITY + BOOT-LOOP GUARD
# =========================================================================
if [ "$DRY_RUN" != "1" ]; then
    if ! grep -q " $UDISK " /proc/mounts 2>/dev/null; then
        log "UDISK not mounted; attempting ext4 mount"
        mount -t ext4 /dev/by-name/UDISK "$UDISK" >> "$LOG_FILE" 2>&1 ||
            boot_stock "udisk-not-mounted"
    fi
fi

if [ ! -d "$OS_ROOT/slots" ]; then
    log "Kobra OS slots directory missing on $UDISK; falling back to stock"
    beep_pattern 3 250 150
    boot_stock "slots-missing"
fi

verify_slot() {
    slot=$1
    case "$slot" in a|b) ;; *) return 1 ;; esac
    dir="$OS_ROOT/slots/$slot"
    [ -d "$dir" ] || return 1
    [ -x "$dir/bin/kobra-supervisor" ] || return 1
    [ -x "$dir/bin/dsp_bridge" ] || return 1
    [ -r "$dir/manifest.sha256" ] || return 1
    (cd "$dir" && sha256sum -c manifest.sha256 >/dev/null 2>&1)
}

ACTIVE=$(read_state active_slot a)
FALLBACK=$(read_state fallback_slot "")
PENDING=$(read_state pending_slot "")
ATTEMPTS=$(read_state boot_attempts 0)
TRIALS=$(read_state trial_attempts 0)
case "$ATTEMPTS" in 0|1|2|3) ;; *) ATTEMPTS=0 ;; esac
case "$TRIALS" in 0|1|2) ;; *) TRIALS=0 ;; esac
if [ "$PENDING" = "$ACTIVE" ]; then
    # Promotion reached active_slot before power was cut.
    PENDING=""
    rm -f "$STATE_DIR/pending_slot"
    sync
fi

# Pending update trial guard: roll back automatically after 2 failed boots.
if [ -n "$PENDING" ] && [ "$TRIALS" -ge 2 ]; then
    log "pending slot '$PENDING' did not complete $TRIALS trials; rolling back to '$ACTIVE'"
    beep_pattern 2 300 150
    rm -f "$STATE_DIR/pending_slot"
    sync
    PENDING=""
    atomic_write "$STATE_DIR/last_reason" "auto-rollback-pending" || :
fi

# Active slot boot-loop guard: after 3 consecutive failures without reaching healthy,
# roll back to fallback_slot if valid, otherwise fall back to stock Anycubic.
if [ -z "$PENDING" ] && [ "$ATTEMPTS" -ge 3 ]; then
    if [ -n "$FALLBACK" ] && [ "$FALLBACK" != "$ACTIVE" ] && verify_slot "$FALLBACK"; then
        log "active slot '$ACTIVE' failed $ATTEMPTS boots; auto-rolling back to fallback '$FALLBACK'"
        beep_pattern 2 300 150
        ACTIVE=$FALLBACK
        FALLBACK=""
        ATTEMPTS=0
        atomic_write "$STATE_DIR/active_slot" "$ACTIVE" || boot_stock "state-write-failed"
        rm -f "$STATE_DIR/fallback_slot"
        atomic_write "$STATE_DIR/boot_attempts" 0 || :
        atomic_write "$STATE_DIR/last_reason" "auto-rollback-active" || :
    else
        log "active slot '$ACTIVE' failed $ATTEMPTS boots and no valid fallback; falling back to stock"
        beep_pattern 3 250 150
        atomic_write "$STATE_DIR/mode" stock || :
        atomic_write "$STATE_DIR/boot_attempts" 0 || :
        boot_stock "boot-loop-fallback-stock"
    fi
fi

TARGET=${PENDING:-$ACTIVE}
if ! verify_slot "$TARGET"; then
    log "target slot '$TARGET' failed integrity verification!"
    if [ -n "$PENDING" ] && verify_slot "$ACTIVE"; then
        log "falling back from corrupt pending '$PENDING' to active '$ACTIVE'"
        rm -f "$STATE_DIR/pending_slot"
        sync
        PENDING=""
        TARGET=$ACTIVE
    elif [ -n "$FALLBACK" ] && [ "$FALLBACK" != "$TARGET" ] && verify_slot "$FALLBACK"; then
        log "falling back from corrupt '$TARGET' to fallback '$FALLBACK'"
        TARGET=$FALLBACK
        atomic_write "$STATE_DIR/active_slot" "$TARGET" || boot_stock "state-write-failed"
        rm -f "$STATE_DIR/fallback_slot" "$STATE_DIR/pending_slot"
        PENDING=""
        ATTEMPTS=0
        atomic_write "$STATE_DIR/boot_attempts" 0 || boot_stock "state-write-failed"
    else
        beep_pattern 3 250 150
        atomic_write "$STATE_DIR/mode" stock || :
        boot_stock "slot-corrupt-fallback-stock"
    fi
fi

# =========================================================================
# PHASE 4: RECORD TRIAL ATTEMPT AND LAUNCH KOBRA SUPERVISOR
# =========================================================================
NEXT_ATTEMPTS=$((ATTEMPTS + 1))
if [ -n "$PENDING" ]; then
    NEXT_ATTEMPTS=$((TRIALS + 1))
    atomic_write "$STATE_DIR/trial_attempts" "$NEXT_ATTEMPTS" || boot_stock "state-write-failed"
fi

log "launching kobra-supervisor slot=$TARGET attempt=$NEXT_ATTEMPTS"

if [ "$DRY_RUN" = "1" ]; then
    printf 'BOOT_KOBRA slot=%s attempt=%s\n' "$TARGET" "$NEXT_ATTEMPTS"
    exit 0
fi

# Free RAM from unused stock procd-managed daemons (Dropbear SSH on port 22 stays running).
/etc/init.d/tinatest stop 2>/dev/null || :
/etc/init.d/mtp stop 2>/dev/null || :
killall tt MtpDaemon 2>/dev/null || :

BUNDLE="$OS_ROOT/slots/$TARGET"
DATA="$OS_ROOT/data"
mkdir -p "$DATA/logs"
rm -f "$RUN_DIR/boot-healthy"
printf '%s\n' "$TARGET" > "$RUN_DIR/boot-slot" || boot_stock "runtime-state-write-failed"

(
    nice -n -5 "$BUNDLE/bin/kobra-supervisor" \
        --bundle "$BUNDLE" \
        --data "$DATA" \
        --run "$RUN_DIR" \
        --state "$STATE_DIR" \
        --slot "$TARGET" \
        </dev/null >>"$DATA/logs/supervisor.log" 2>&1
    result=$?
    [ "$result" -ne 0 ] || exit 0
    if [ ! -e "$RUN_DIR/boot-healthy" ] && [ -z "$PENDING" ] && [ "$MODE" = kobra ]; then
        # A confirmed startup failure, as opposed to a cold power cut.
        atomic_write "$STATE_DIR/boot_attempts" "$NEXT_ATTEMPTS" ||
            atomic_write "$STATE_DIR/mode" stock || :
    fi
    log "supervisor exited status=$result, restarting SoC"
    /sbin/reboot
) &

exit 0
