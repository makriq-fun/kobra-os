{ pkgs, dspBridgeArmv7, runtimeArmv7 }:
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

  bundle = pkgs.runCommand "kobra2pro-firmware-bundle" { } ''
    mkdir -p "$out/bin" "$out/bin/shims" "$out/configs"
    cp -r "${runtimeArmv7}/runtime" "$out/runtime"
    cp "${runtimeArmv7}/bin/python-armhf" "$out/bin/python-armhf"
    cp "${runtimeArmv7}/bin/nginx-armhf" "$out/bin/nginx-armhf"
    cp "${runtimeArmv7}/bin/ip-armhf" "$out/bin/ip-armhf"
    cat > "$out/bin/shims/ip" <<'SH'
#!/bin/sh
exec "$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)/ip-armhf" "$@"
SH
    chmod +x "$out/bin/shims/ip"
    cp "${dspBridgeArmv7}/bin/dsp_bridge" "$out/bin/dsp_bridge"
    cp -r "${klipperArmv7}" "$out/klipper"
    cp -r "${moonrakerArmv7}" "$out/moonraker"
    cp -r "${mainsail}" "$out/mainsail"
    cp "${../safe-firmware/configs/kobra2pro.cfg}" "$out/configs/kobra2pro.cfg"
    cp "${../safe-firmware/configs/moonraker.conf}" "$out/configs/moonraker.conf"
    cp "${../safe-firmware/configs/nginx.conf}" "$out/configs/nginx.conf"
    cp "${../safe-firmware/kobra-stack.sh}" "$out/bin/kobra-stack"
    chmod +x "$out/bin/dsp_bridge" "$out/bin/python-armhf" "$out/bin/nginx-armhf" "$out/bin/ip-armhf" "$out/bin/kobra-stack"
  '';
in
{
  inherit klipperArmv7 moonrakerArmv7 mainsail bundle;
  versions = {
    klipper = "${klipperTag} (${builtins.substring 0 8 klipperRev})";
    moonraker = "${moonrakerTag} (${builtins.substring 0 8 moonrakerRev})";
    mainsail = mainsailTag;
  };
}
