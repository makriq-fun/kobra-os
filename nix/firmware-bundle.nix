{ pkgs, dspBridgeArmv7, runtimeArmv7, uiAtelierArmv7 ? null, fwVersion ? "1.1.0" }:
let
  klipperRev = "c9559fa04ec6b11fb1a9a1610903546319fcf310";
  klipperTag = "v0.14.0";
  klipperSrc = pkgs.fetchurl {
    url = "https://codeload.github.com/Klipper3d/klipper/tar.gz/${klipperRev}";
    sha256 = "15b411zl5cnqrdlcbsggxccpf9rcgws764a0jh4viwybv7wc4p99";
  };

  moonrakerRev = "985c1d0bbeb90bc057d34a232c9dc3b05e0c6c8d";
  moonrakerTag = "v0.11.0";
  moonrakerSrc = pkgs.fetchurl {
    url = "https://codeload.github.com/Arksine/moonraker/tar.gz/${moonrakerRev}";
    sha256 = "0c26q8jmakgsf6cfgki5k2g0n6jlrv5ff78iqn2jlpj9ym0253s8";
  };

  mainsailTag = "v2.19.0";
  mainsailZip = pkgs.fetchurl {
    url = "https://github.com/mainsail-crew/mainsail/releases/download/${mainsailTag}/mainsail.zip";
    sha256 = "12ipjfyl2d08n1lkh6fgay6gxws7air20bwwf3h6l745i5pxknf4";
  };

  cc = pkgs.pkgsCross.armv7l-hf-multiplatform.stdenv.cc;

  klipperArmv7 = pkgs.runCommand "klipper-armv7-${klipperTag}" { } ''
    mkdir -p "$out/config" "$out/docs"
    tar -xf ${klipperSrc} --strip-components=1 -C "$out" \
      "klipper-${klipperRev}/klippy" "klipper-${klipperRev}/COPYING"
    # On Allwinner R528 Linux MCU (klipper_mcu), polling LIS2DW12 every 2.5 ms
    # (4 samples) wastes half the SPI ioctls and narrows the preemption window
    # before `Timer too close` to 2.5 ms. Polling every 12 samples (7.5 ms) fits
    # well inside the 32-sample (20 ms) hardware FIFO while tripling jitter margin.
    ${pkgs.python3}/bin/python3 - "$out/klippy/extras/lis2dw.py" "$out/klippy/extras/tmc_uart.py" "$out/klippy/extras/adxl345.py" <<'PY'
from pathlib import Path
import sys
p = Path(sys.argv[1])
old = "rest_ticks = self.mcu.seconds_to_clock(4. / self.data_rate)"
new = "rest_ticks = self.mcu.seconds_to_clock(12. / self.data_rate)"
txt = p.read_text()
assert old in txt, "Expected LIS2DW rest_ticks line not found"
p.write_text(txt.replace(old, new, 1))

# Give bit-bang TMC2209 UART on the -O0 R528 DSP more retries with a short
# phase-shifting reactor pause so concurrent homing/endstop ISRs cannot cause
# spurious IFCNT shutdowns.
tp = Path(sys.argv[2])
t_txt = tp.read_text()
old_get = """        for retry in range(5):
            val = self.mcu_uart.reg_read(self.instance_id, self.addr, reg)
            if val['data'] is not None:
                return val"""
new_get = """        reactor = self.printer.get_reactor()
        for retry in range(12):
            if retry:
                reactor.pause(reactor.monotonic() + 0.004)
            val = self.mcu_uart.reg_read(self.instance_id, self.addr, reg)
            if val['data'] is not None:
                return val"""
assert old_get in t_txt, "Expected tmc_uart _do_get_register retry loop not found"
t_txt = t_txt.replace(old_get, new_get, 1)

old_set = """            for retry in range(5):
                ifcnt = self.ifcnt"""
new_set = """            reactor = self.printer.get_reactor()
            for retry in range(12):
                if retry:
                    reactor.pause(reactor.monotonic() + 0.004)
                ifcnt = self.ifcnt"""
assert old_set in t_txt, "Expected tmc_uart set_register retry loop not found"
t_txt = t_txt.replace(old_set, new_set, 1)
tp.write_text(t_txt)

# Stream raw accelerometer CSV in-process via threading.Thread instead of
# multiprocessing.Process (fork() + Python refcount writes dirtied COW pages
# of klippy's entire heap, consuming +31 MiB and triggering OOM on 109 MiB RAM).
ap = Path(sys.argv[3])
a_txt = ap.read_text()
old_write = """    def write_to_file(self, filename):
        def write_impl():
            try:
                # Try to re-nice writing process
                os.nice(20)
            except:
                pass
            f = open(filename, "w")
            f.write("#time,accel_x,accel_y,accel_z\\n")
            samples = self.samples or self.get_samples()
            for t, accel_x, accel_y, accel_z in samples:
                f.write("%.6f,%.6f,%.6f,%.6f\\n" % (
                    t, accel_x, accel_y, accel_z))
            f.close()
        write_proc = multiprocessing.Process(target=write_impl)
        write_proc.daemon = True
        write_proc.start()"""
new_write = """    def write_to_file(self, filename):
        import threading
        samples = self.samples
        msgs = None if samples else list(self.msgs)
        start_t = self.request_start_time
        end_t = self.request_end_time
        def write_impl():
            f = open(filename, "w")
            try:
                f.write("#time,accel_x,accel_y,accel_z\\n")
                buf = []
                n = 0
                if samples:
                    for t, accel_x, accel_y, accel_z in samples:
                        buf.append("%.6f,%.6f,%.6f,%.6f\\n" % (
                            t, accel_x, accel_y, accel_z))
                        n += 1
                        if len(buf) >= 256:
                            f.write("".join(buf))
                            buf.clear()
                            if (n & 511) == 0:
                                time.sleep(0.002)
                else:
                    for msg in msgs:
                        for t, accel_x, accel_y, accel_z in msg['data']:
                            if t < start_t:
                                continue
                            if t > end_t:
                                break
                            buf.append("%.6f,%.6f,%.6f,%.6f\\n" % (
                                t, accel_x, accel_y, accel_z))
                            n += 1
                            if len(buf) >= 256:
                                f.write("".join(buf))
                                buf.clear()
                                if (n & 511) == 0:
                                    time.sleep(0.002)
                if buf:
                    f.write("".join(buf))
            finally:
                f.close()
        write_thread = threading.Thread(target=write_impl, daemon=True)
        write_thread.start()"""
assert old_write in a_txt, "Expected adxl345 write_to_file block not found"
ap.write_text(a_txt.replace(old_write, new_write, 1))
PY
    cp "${../safe-firmware/leviq_z_offset.py}" "$out/klippy/extras/leviq_z_offset.py"
    cp "${../safe-firmware/kobra_calibration.py}" "$out/klippy/extras/kobra_calibration.py"
    printf '%s-%s\n' '${klipperTag}' '${builtins.substring 0 8 klipperRev}' > "$out/klippy/.version"
    (
      cd "$out/klippy/chelper"
      ${pkgs.python3}/bin/python3 - __init__.py > "$TMPDIR/chelper-sources" <<'PY'
import ast, sys
tree = ast.parse(open(sys.argv[1]).read(), filename=sys.argv[1])
for node in tree.body:
    if isinstance(node, ast.Assign) and any(
        isinstance(target, ast.Name) and target.id == "SOURCE_FILES"
        for target in node.targets
    ):
        for path in ast.literal_eval(node.value):
            print(path)
        break
else:
    raise SystemExit("Klipper C helper SOURCE_FILES missing")
PY
      mapfile -t sources < "$TMPDIR/chelper-sources"
      # Cross-compile Klipper c_helper.so linked against Bookworm glibc 2.36 so
      # cffi dlsym(c_helper.so, "free") and math/pthread symbols resolve cleanly.
      ${cc}/bin/${cc.targetPrefix}cc -Wall -O2 -shared -fPIC -nostdlib \
        -Wl,--build-id=none \
        -L"${runtimeArmv7}/runtime/lib/arm-linux-gnueabihf" \
        -L"${runtimeArmv7}/runtime/usr/lib/arm-linux-gnueabihf" \
        -Wl,--no-as-needed -o c_helper.so "''${sources[@]}" \
        -l:libc.so.6 -l:libm.so.6 -lgcc
    )
  '';

  klipperMcuArmv7 = pkgs.runCommand "klipper-mcu-linux-armv7-${klipperTag}" {
    nativeBuildInputs = [ pkgs.python3 pkgs.gnumake ];
  } ''
    mkdir -p "$TMPDIR/src" "$out/bin"
    tar -xf ${klipperSrc} --strip-components=1 -C "$TMPDIR/src" \
      "klipper-${klipperRev}/Makefile" \
      "klipper-${klipperRev}/src" \
      "klipper-${klipperRev}/scripts" \
      "klipper-${klipperRev}/lib" \
      "klipper-${klipperRev}/klippy"
    cd "$TMPDIR/src"
    cat > .config <<'CFG'
CONFIG_LOW_LEVEL_OPTIONS=y
CONFIG_MACH_LINUX=y
CFG
    make PYTHON="${pkgs.python3}/bin/python3" olddefconfig
    # Build upstream Klipper Linux MCU as a PIE ARMv7 executable linked against
    # the Bookworm glibc 2.36 runtime so it works seamlessly on R528 and QEMU.
    make -j"''${NIX_BUILD_CORES:-4}" \
      CC="${cc}/bin/${cc.targetPrefix}cc" \
      AS="${cc}/bin/${cc.targetPrefix}as" \
      LD="${cc}/bin/${cc.targetPrefix}ld" \
      OBJCOPY="${cc}/bin/${cc.targetPrefix}objcopy" \
      OBJDUMP="${cc}/bin/${cc.targetPrefix}objdump" \
      STRIP="${cc}/bin/${cc.targetPrefix}strip" \
      CPP="${cc}/bin/${cc.targetPrefix}cpp" \
      PYTHON="${pkgs.python3}/bin/python3" \
      CFLAGS="-iquote out -iquote src -iquote out/board-generic/ -std=gnu11 -O2 -fPIE -MD -Wall -Wold-style-definition -ffunction-sections -fdata-sections -fno-delete-null-pointer-checks -D_TIME_BITS=32" \
      CFLAGS_klipper.elf="-fPIE -pie -Wl,--gc-sections -Wl,--build-id=none -L${runtimeArmv7}/runtime/lib/arm-linux-gnueabihf -L${runtimeArmv7}/runtime/usr/lib/arm-linux-gnueabihf -Wl,-rpath-link,${runtimeArmv7}/runtime/lib/arm-linux-gnueabihf:${runtimeArmv7}/runtime/usr/lib/arm-linux-gnueabihf -l:libc.so.6 -l:ld-linux-armhf.so.3 -l:libm.so.6 -lgcc" \
      out/klipper.elf
    ${cc}/bin/${cc.targetPrefix}strip --strip-unneeded -o "$out/bin/klipper_mcu" out/klipper.elf
  '';

  moonrakerArmv7 = pkgs.runCommand "moonraker-${moonrakerTag}" { } ''
    mkdir -p "$out"
    tar -xf ${moonrakerSrc} --strip-components=1 -C "$out" \
      "moonraker-${moonrakerRev}/moonraker" "moonraker-${moonrakerRev}/LICENSE"
    printf '%s-%s\n' '${moonrakerTag}' '${builtins.substring 0 8 moonrakerRev}' > "$out/moonraker/.version"
    cat > "$out/moonraker/release_info" <<EOF
{
  "project_name": "moonraker",
  "package_version": "${moonrakerTag}",
  "git_version": "${moonrakerTag}-${builtins.substring 0 8 moonrakerRev}",
  "commit_sha": "${moonrakerRev}",
  "build_date": "2026-12-04"
}
EOF
  '';

  mainsail = pkgs.runCommand "mainsail-${mainsailTag}" {
    nativeBuildInputs = [ pkgs.unzip ];
  } ''
    mkdir -p "$out"
    unzip -q ${mainsailZip} -d "$out"
  '';

  bundle = pkgs.runCommand "kobra2pro-firmware-bundle-${fwVersion}" { } ''
    mkdir -p "$out/bin" "$out/bin/shims" "$out/configs" "$out/system"
    cp -r "${runtimeArmv7}/runtime" "$out/runtime"
    cp "${runtimeArmv7}/bin/python-armhf" "$out/bin/python-armhf"
    cp "${runtimeArmv7}/bin/nginx-armhf" "$out/bin/nginx-armhf"
    cp "${runtimeArmv7}/bin/ustreamer-armhf" "$out/bin/ustreamer-armhf"
    cp "${runtimeArmv7}/bin/ip-armhf" "$out/bin/ip-armhf"
    cat > "$out/bin/shims/ip" <<'SH'
#!/bin/sh
exec "$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)/ip-armhf" "$@"
SH
    cp "${../firmware/system/shims/supervisorctl}" "$out/bin/shims/supervisorctl"
    cp "${../firmware/system/shims/sudo}" "$out/bin/shims/sudo"
    cp "${../firmware/system/shims/reboot}" "$out/bin/shims/reboot"
    chmod +x "$out/bin/shims/ip" "$out/bin/shims/supervisorctl" "$out/bin/shims/sudo" "$out/bin/shims/reboot"

    cp "${dspBridgeArmv7}/bin/dsp_bridge" "$out/bin/dsp_bridge"
    cp "${dspBridgeArmv7}/bin/kobra-supervisor" "$out/bin/kobra-supervisor"
    cp "${klipperMcuArmv7}/bin/klipper_mcu" "$out/bin/klipper_mcu.elf"
    cat > "$out/bin/klipper-mcu-armhf" <<'SH'
#!/bin/sh
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
rt=$root/runtime
libs=$rt/lib/arm-linux-gnueabihf:$rt/usr/lib/arm-linux-gnueabihf
exec "$rt/lib/arm-linux-gnueabihf/ld-linux-armhf.so.3" \
    --argv0 "$root/bin/klipper-mcu-armhf" \
    --library-path "$libs" \
    "$root/bin/klipper_mcu.elf" "$@"
SH
    chmod +x "$out/bin/klipper-mcu-armhf" "$out/bin/klipper_mcu.elf"

    ${pkgs.lib.optionalString (uiAtelierArmv7 != null) ''
    cp "${uiAtelierArmv7}/bin/kobra-ui-atelier" "$out/bin/kobra-ui-atelier"
    chmod +x "$out/bin/kobra-ui-atelier"
    ''}

    cp -r "${klipperArmv7}" "$out/klipper"
    cp -r "${moonrakerArmv7}" "$out/moonraker"
    cp -r "${mainsail}" "$out/mainsail"
    cp "${../firmware/configs/kobra2pro.cfg}" "$out/configs/kobra2pro.cfg"
    cp "${../firmware/configs/moonraker.conf}" "$out/configs/moonraker.conf"
    cp "${../firmware/configs/nginx.conf}" "$out/configs/nginx.conf"
    cp "${../firmware/kobra-stack.sh}" "$out/bin/kobra-stack"
    cp "${../firmware/system/wifi-dhcp-hook.sh}" "$out/bin/wifi-dhcp-hook"
    cp "${../firmware/system/kobra-update.sh}" "$out/bin/kobra-update"
    cp "${../firmware/system/kobra-boot-ctl.sh}" "$out/bin/kobra-boot"
    cp "${../firmware/fit_x_shaper.py}" "$out/bin/fit-x-shaper.py"

    cp "${../firmware/system/rc.local.kobra}" "$out/system/rc.local.kobra"
    cp "${../firmware/system/kobra-boot.sh}" "$out/system/kobra-boot.sh"
    cp "${../firmware/system/kobra-update.sh}" "$out/system/kobra-update.sh"
    cp "${../firmware/system/kobra-boot-ctl.sh}" "$out/system/kobra-boot-ctl.sh"
    cp "${../firmware/system/kobra-provision.sh}" "$out/system/kobra-provision.sh"

    chmod +x "$out/bin/dsp_bridge" "$out/bin/kobra-supervisor" "$out/bin/python-armhf" \
             "$out/bin/nginx-armhf" "$out/bin/ip-armhf" "$out/bin/kobra-stack" \
             "$out/bin/wifi-dhcp-hook" "$out/bin/kobra-update" "$out/bin/kobra-boot" \
             "$out/system/kobra-boot.sh" "$out/system/kobra-update.sh" \
             "$out/system/kobra-boot-ctl.sh" "$out/system/kobra-provision.sh"

    cat > "$out/version.json" <<EOF
{
  "version": "${fwVersion}",
  "board": "trigorilla-spe-a-r528",
  "kernel": "5.4.61-ab619",
  "klipper": "${klipperTag}-${builtins.substring 0 8 klipperRev}",
  "moonraker": "${moonrakerTag}-${builtins.substring 0 8 moonrakerRev}",
  "mainsail": "${mainsailTag}",
  "dsp_bridge": "0.3.0",
  "ui": "atelier-dark"
}
EOF

    # Generate SHA-256 manifest of critical executables and templates verified at boot and update.
    (
      cd "$out"
      sha256sum \
        version.json \
        bin/dsp_bridge \
        bin/kobra-supervisor \
        bin/ustreamer-armhf \
        runtime/usr/bin/ustreamer \
        runtime/usr/lib/arm-linux-gnueabihf/libevent-2.1.so.7 \
        runtime/usr/lib/arm-linux-gnueabihf/libevent_core-2.1.so.7 \
        runtime/usr/lib/arm-linux-gnueabihf/libevent_pthreads-2.1.so.7 \
        bin/klipper_mcu.elf \
        bin/fit-x-shaper.py \
        klipper/klippy/extras/leviq_z_offset.py \
        klipper/klippy/extras/kobra_calibration.py \
        bin/kobra-update \
        bin/wifi-dhcp-hook \
        ${pkgs.lib.optionalString (uiAtelierArmv7 != null) "bin/kobra-ui-atelier"} \
        configs/kobra2pro.cfg \
        configs/moonraker.conf \
        configs/nginx.conf \
        system/kobra-boot.sh \
        system/kobra-update.sh \
        > manifest.sha256
    )
  '';

  updatePackage = pkgs.runCommand "kobra2pro-usb-update-${fwVersion}" {
    nativeBuildInputs = [ pkgs.gnutar pkgs.gzip ];
  } ''
    mkdir -p "$out/installer"
    tar --sort=name --mtime='UTC 2026-01-01' --owner=0 --group=0 --numeric-owner \
      -czf "$out/kobra-fw-update.tar.gz" -C "${bundle}" .
    (
      cd "$out"
      sha256sum kobra-fw-update.tar.gz > kobra-fw-update.sha256
    )
    cp "${bundle}/version.json" "$out/version.json"
    cp "${bundle}/system/"* "$out/installer/"
    cat > "$out/README_USB.txt" <<'TXT'
Anycubic Kobra 2 Pro — Kobra OS USB Update & Emergency Recovery

Use a FAT32 USB drive prepared with the files from the same Nix build.

1. First installation on a printer with authorized root SSH access:
   Copy the installer directory to /tmp/installer while in stock mode and run
   /bin/sh /tmp/installer/kobra-provision.sh /tmp/installer as root.
   Then use the offline procedure below. The first install keeps stock enabled.
   Use kobra-boot once to request a trial and kobra-boot reboot to restart.

2. Update from Atelier UI:
   Copy kobra-fw-update.tar.gz and kobra-fw-update.sha256 to the root of a
   FAT32 / exFAT / ext4 USB flash drive, plug into the printer, and tap
   System -> Diagnostics -> Update from USB.

3. Offline update with the recovery launcher installed:
   In addition to the two files above, create an empty file named
   KOBRA_AUTO_UPDATE on the root of the USB drive and power on the printer.

4. Emergency return to stock Anycubic firmware (with the launcher installed):
   Create an empty file named KOBRA_RECOVERY_STOCK on any FAT32/exFAT/ext4/NTFS
   USB drive, plug it into the printer, and power on. After 3 short beeps the
   printer boots directly into stock Anycubic firmware.

5. Disable the launcher (restores stock /etc/rc.local, preserves user data):
   Create an empty file named KOBRA_UNINSTALL on the USB drive and power on.
TXT
  '';
in
{
  inherit klipperArmv7 klipperMcuArmv7 moonrakerArmv7 mainsail bundle updatePackage;
  versions = {
    klipper = "${klipperTag} (${builtins.substring 0 8 klipperRev})";
    moonraker = "${moonrakerTag} (${builtins.substring 0 8 moonrakerRev})";
    mainsail = mainsailTag;
  };
}
