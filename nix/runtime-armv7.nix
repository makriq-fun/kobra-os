{ pkgs }:
let
  fetchEntry = e: pkgs.fetchurl {
    url = e.url;
    sha256 = e.sha256;
  };
  runtimeDebs = map fetchEntry (builtins.fromJSON (builtins.readFile ./bookworm-armhf-runtime.json));
  devDebs = map fetchEntry (builtins.fromJSON (builtins.readFile ./bookworm-armhf-dev.json));
  wheelSpec = builtins.fromJSON (builtins.readFile ./python-wheels.json);
  wheels = map fetchEntry wheelSpec.wheels;
  sfdSrc = fetchEntry wheelSpec.streaming_form_data;
  dbusFastSrc = fetchEntry wheelSpec.dbus_fast;
  cc = pkgs.pkgsCross.armv7l-hf-multiplatform.stdenv.cc;
in
pkgs.runCommand "kobra-python3-runtime-armv7" {
  nativeBuildInputs = [ pkgs.dpkg pkgs.unzip ];
} ''
  mkdir -p "$out/runtime" "$TMPDIR/devroot"

  for deb in ${pkgs.lib.escapeShellArgs runtimeDebs}; do
    dpkg-deb -x "$deb" "$out/runtime"
  done
  for deb in ${pkgs.lib.escapeShellArgs devDebs}; do
    dpkg-deb -x "$deb" "$TMPDIR/devroot"
  done

  # Trim docs, manpages, locales, init scripts, and caches to keep eMMC footprint small.
  rm -rf "$out/runtime/etc/init.d" "$out/runtime/etc/logrotate.d" \
         "$out/runtime/etc/ufw" "$out/runtime/etc/cron.daily" \
         "$out/runtime/lib/systemd" "$out/runtime/usr/share/doc" \
         "$out/runtime/usr/share/man" "$out/runtime/usr/share/locale" \
         "$out/runtime/usr/share/lintian" "$out/runtime/usr/share/bug" \
         "$out/runtime/var"
  find "$out/runtime" -type f \( -name '*.pyc' -o -name '*.pyo' \) -delete
  find "$out/runtime" -type d -name '__pycache__' -exec rm -rf {} +

  # Remove dangling symlinks from trimmed Debian packages.
  rm -f "$out/runtime/usr/lib/python3.11/sitecustomize.py" \
        "$out/runtime/usr/share/nginx/modules" \
        "$out/runtime/sbin/ip"

  # Install pinned pure-Python wheels into dist-packages.
  site="$out/runtime/usr/lib/python3/dist-packages"
  mkdir -p "$site"
  for whl in ${pkgs.lib.escapeShellArgs wheels}; do
    unzip -q -o "$whl" -d "$site"
  done

  # Build a tiny PIE python3.11 launcher linked against libpython3.11.so.1.0.
  # Unlike Debian's non-PIE /usr/bin/python3.11 (ET_EXEC at 0x10000..0x49c000),
  # a PIE launcher never collides with ld-linux-armhf.so.3 when invoked directly
  # via the dynamic loader (both on the R528 kernel and under qemu-arm).
  cat > "$TMPDIR/python3_pie.c" <<'C'
#define PY_SSIZE_T_CLEAN
#include <Python.h>
int main(int argc, char **argv) {
    return Py_BytesMain(argc, argv);
}
C
  mkdir -p "$out/runtime/usr/bin"
  ${cc}/bin/${cc.targetPrefix}cc -O2 -fPIE -pie \
    -I"$TMPDIR/devroot/usr/include" \
    -I"$TMPDIR/devroot/usr/include/python3.11" \
    -I"$TMPDIR/devroot/usr/include/arm-linux-gnueabihf/python3.11" \
    -L"$out/runtime/lib/arm-linux-gnueabihf" \
    -L"$out/runtime/usr/lib/arm-linux-gnueabihf" \
    -Wl,-rpath-link,"$out/runtime/lib/arm-linux-gnueabihf:$out/runtime/usr/lib/arm-linux-gnueabihf" \
    -Wl,--build-id=none \
    -o "$out/runtime/usr/bin/python3.11" \
    "$TMPDIR/python3_pie.c" \
    -l:libpython3.11.so.1.0

  # Install pure-Python dbus_fast (optional Cython files omitted; no D-Bus daemon on TinaLinux).
  mkdir -p "$TMPDIR/dbus_fast"
  tar -xf ${dbusFastSrc} --strip-components=1 -C "$TMPDIR/dbus_fast"
  cp -r "$TMPDIR/dbus_fast/src/dbus_fast" "$site/"
  find "$site/dbus_fast" -type f \( -name '*.pxd' -o -name '*.c' \) -delete

  # Cross-compile streaming_form_data._parser C extension for ARMv7 Python 3.11.
  mkdir -p "$TMPDIR/sfd"
  tar -xf ${sfdSrc} --strip-components=1 -C "$TMPDIR/sfd"
  cp -r "$TMPDIR/sfd/src/streaming_form_data" "$site/"
  rm -f "$site/streaming_form_data/_parser.c" "$site/streaming_form_data/_parser.pyx"
  ${cc}/bin/${cc.targetPrefix}cc -O2 -shared -fPIC -nostdlib \
    -I"$TMPDIR/devroot/usr/include" \
    -I"$TMPDIR/devroot/usr/include/python3.11" \
    -I"$TMPDIR/devroot/usr/include/arm-linux-gnueabihf/python3.11" \
    -L"$out/runtime/lib/arm-linux-gnueabihf" \
    -L"$out/runtime/usr/lib/arm-linux-gnueabihf" \
    -Wl,-rpath-link,"$out/runtime/lib/arm-linux-gnueabihf:$out/runtime/usr/lib/arm-linux-gnueabihf" \
    -Wl,--build-id=none -Wl,--no-as-needed \
    -o "$site/streaming_form_data/_parser.cpython-311-arm-linux-gnueabihf.so" \
    "$TMPDIR/sfd/src/streaming_form_data/_parser.c" \
    -l:libpython3.11.so.1.0 -l:libc.so.6 -lgcc

  # Wire Debian alternatives for BLAS/LAPACK so numpy finds libblas.so.3/liblapack.so.3.
  ln -sf blas/libblas.so.3 "$out/runtime/usr/lib/arm-linux-gnueabihf/libblas.so.3"
  ln -sf lapack/liblapack.so.3 "$out/runtime/usr/lib/arm-linux-gnueabihf/liblapack.so.3"

  # Trim heavy numpy test/f2py/distutils trees not needed for SHAPER_CALIBRATE.
  rm -rf "$out/runtime/usr/lib/python3/dist-packages/numpy/tests" \
         "$out/runtime/usr/lib/python3/dist-packages/numpy/f2py" \
         "$out/runtime/usr/lib/python3/dist-packages/numpy/distutils" \
         "$out/runtime/usr/lib/python3/dist-packages/numpy/doc" \
         "$out/runtime/usr/lib/python3/dist-packages/numpy/core/tests" \
         "$out/runtime/usr/lib/python3/dist-packages/numpy/lib/tests" \
         "$out/runtime/usr/lib/python3/dist-packages/numpy/linalg/tests" \
         "$out/runtime/usr/lib/python3/dist-packages/numpy/fft/tests" \
         "$out/runtime/usr/lib/python3/dist-packages/numpy/ma/tests" \
         "$out/runtime/usr/lib/python3/dist-packages/numpy/polynomial/tests" \
         "$out/runtime/usr/lib/python3/dist-packages/numpy/random/tests" \
         "$out/runtime/usr/lib/python3/dist-packages/numpy/typing/tests"

  # Remove unused large stdlib test/gui/idle modules to reduce disk & tmp overhead.
  rm -rf "$out/runtime/usr/lib/python3.11/test" \
         "$out/runtime/usr/lib/python3.11/tkinter" \
         "$out/runtime/usr/lib/python3.11/idlelib" \
         "$out/runtime/usr/lib/python3.11/ensurepip" \
         "$out/runtime/usr/lib/python3.11/lib2to3" \
         "$out/runtime/usr/lib/python3.11/pydoc_data" \
         "$out/runtime/usr/lib/python3.11/turtledemo"

  mkdir -p "$out/bin"

  cat > "$out/bin/python-armhf" <<'SH'
#!/bin/sh
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
rt=$root/runtime
libs=$rt/lib/arm-linux-gnueabihf:$rt/usr/lib/arm-linux-gnueabihf
export PYTHONHOME=$rt/usr
export PYTHONPATH=$rt/usr/lib/python3/dist-packages:$rt/usr/lib/python3.11/lib-dynload
export PYTHONNOUSERSITE=1
export PYTHONDONTWRITEBYTECODE=1
export MALLOC_ARENA_MAX=2
exec "$rt/lib/arm-linux-gnueabihf/ld-linux-armhf.so.3" \
    --argv0 "$root/bin/python-armhf" \
    --library-path "$libs" \
    "$rt/usr/bin/python3.11" "$@"
SH
  chmod +x "$out/bin/python-armhf"

  cat > "$out/bin/nginx-armhf" <<'SH'
#!/bin/sh
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
rt=$root/runtime
libs=$rt/lib/arm-linux-gnueabihf:$rt/usr/lib/arm-linux-gnueabihf
exec "$rt/lib/arm-linux-gnueabihf/ld-linux-armhf.so.3" --library-path "$libs" \
    "$rt/usr/sbin/nginx" "$@"
SH
  chmod +x "$out/bin/nginx-armhf"

  cat > "$out/bin/ustreamer-armhf" <<'SH'
#!/bin/sh
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
rt=$root/runtime
libs=$rt/lib/arm-linux-gnueabihf:$rt/usr/lib/arm-linux-gnueabihf
exec nice -n 15 "$rt/lib/arm-linux-gnueabihf/ld-linux-armhf.so.3" \
    --argv0 "$root/bin/ustreamer-armhf" --library-path "$libs" \
    "$rt/usr/bin/ustreamer" "$@"
SH
  chmod +x "$out/bin/ustreamer-armhf"

  cat > "$out/bin/ip-armhf" <<'SH'
#!/bin/sh
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
rt=$root/runtime
libs=$rt/lib/arm-linux-gnueabihf:$rt/usr/lib/arm-linux-gnueabihf
ip_bin=$rt/bin/ip
[ -x "$ip_bin" ] || ip_bin=$rt/sbin/ip
[ -x "$ip_bin" ] || ip_bin=$rt/usr/sbin/ip
exec "$rt/lib/arm-linux-gnueabihf/ld-linux-armhf.so.3" --library-path "$libs" \
    "$ip_bin" "$@"
SH
  chmod +x "$out/bin/ip-armhf"
''
