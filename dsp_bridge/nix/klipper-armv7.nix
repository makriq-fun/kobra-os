{ pkgs }:
let
  revision = "28f60f7ef69847f1514371d1c6788c3c0df98533";
  upstream = pkgs.fetchurl {
    url = "https://codeload.github.com/Klipper3d/klipper/tar.gz/${revision}";
    sha256 = "4e2692b1880afdffe472ac15db46289abdb9dc459cbbf4efeec86d2ba5c3e869";
  };
  debs = map pkgs.fetchurl (builtins.fromJSON (builtins.readFile ./klipper-armv7-debs.json));
  cc = pkgs.pkgsCross.armv7l-hf-multiplatform.stdenv.cc;
in
pkgs.runCommand "klipper-armv7-${builtins.substring 0 8 revision}" {
  nativeBuildInputs = [ pkgs.dpkg ];
} ''
  mkdir -p "$out/runtime"
  for deb in ${pkgs.lib.escapeShellArgs debs}; do
    dpkg-deb -x "$deb" "$out/runtime"
  done
  rm -rf "$out/runtime/etc" "$out/runtime/sbin" "$out/runtime/var"
  find "$out/runtime/usr/share" -mindepth 1 -maxdepth 1 ! -name doc -exec rm -rf {} +
  find "$out/runtime" -type f \( -name '*.pyc' -o -name '*.pyo' \) -delete
  tar -xf ${upstream} --strip-components=1 -C "$out" \
    "klipper-${revision}/klippy" "klipper-${revision}/COPYING"
  printf '%s\n' '${revision}' > "$out/klippy/.version"
  (
    cd "$out/klippy/chelper"
    # Compile exactly the helper sources named in the pinned Klipper tree.
    ${pkgs.python3}/bin/python3 - __init__.py > "$TMPDIR/chelper-sources" <<'PY'
  import ast
  import sys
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
      raise SystemExit("Klipper C helper source list is missing")
  PY
    mapfile -t sources < "$TMPDIR/chelper-sources"
    # Link explicitly against the bundle's glibc 2.28 shared libraries so
    # cffi dlsym(c_helper.so, "free") and math/pthread symbols resolve cleanly.
    ${cc}/bin/${cc.targetPrefix}cc -Wall -O2 -shared -fPIC -nostdlib \
      -Wl,--build-id=none -L"$out/runtime/lib/arm-linux-gnueabihf" \
      -Wl,--no-as-needed -o c_helper.so "''${sources[@]}" \
      -l:libc.so.6 -l:libm.so.6 -l:libpthread.so.0 -lgcc
  )
  cat > "$out/python-armhf" <<'SH'
  #!/bin/sh
  set -eu
  root=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
  runtime=$root/runtime
  libs=$runtime/lib/arm-linux-gnueabihf:$runtime/usr/lib/arm-linux-gnueabihf
  export PYTHONHOME=$runtime/usr
  export PYTHONPATH=$runtime/usr/lib/python2.7/dist-packages
  export PYTHONNOUSERSITE=1 PYTHONDONTWRITEBYTECODE=1
  exec "$runtime/lib/arm-linux-gnueabihf/ld-2.28.so" --library-path "$libs" \
      "$runtime/usr/bin/python2.7" "$@"
  SH
  chmod +x "$out/python-armhf"
''
