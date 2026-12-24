{
  description = "Anycubic Kobra 2 Pro open Klipper firmware stack (dsp_bridge + Klipper v0.14.0 + Moonraker v0.11.0 + Mainsail v2.19.0 + Nginx)";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
      version = "0.2.0";
      rustVersion = "1.99.1";

      bridgeSource = pkgs: pkgs.lib.fileset.toSource {
        root = ./dsp_bridge;
        fileset = pkgs.lib.fileset.unions [
          ./dsp_bridge/Cargo.lock
          ./dsp_bridge/Cargo.toml
          ./dsp_bridge/src
          ./dsp_bridge/tests
        ];
      };

      rustcTar = pkgs: pkgs.fetchurl {
        url = "https://static.rust-lang.org/dist/rustc-${rustVersion}-x86_64-unknown-linux-gnu.tar.xz";
        hash = "sha256-L/Bf+cCKkIYef25AZbQKi4dGO0V2GG/WE4ccPjfyCR8=";
      };
      rustHostStdTar = pkgs: pkgs.fetchurl {
        url = "https://static.rust-lang.org/dist/rust-std-${rustVersion}-x86_64-unknown-linux-gnu.tar.xz";
        hash = "sha256-EJsHQiW/W56jggiQh2v99O0WGtv6+UsrS1mEyF7l2Vg=";
      };
      rustStdTar = pkgs: pkgs.fetchurl {
        url = "https://static.rust-lang.org/dist/rust-std-${rustVersion}-armv7-unknown-linux-musleabihf.tar.xz";
        hash = "sha256-7cz675GVy3S1wzVB5Ydin5JDP1n7Xku7e4KT+Wbs1go=";
      };
      unpack = pkgs: name: src: pkgs.runCommand name { } ''
        mkdir -p $out
        tar -xf ${src} -C $out
      '';

      dspBridgeArmv7 = pkgs: pkgs.stdenv.mkDerivation {
        pname = "dsp_bridge-armv7";
        inherit version;
        src = bridgeSource pkgs;
        cargoDeps = pkgs.rustPlatform.importCargoLock { lockFile = ./dsp_bridge/Cargo.lock; };
        nativeBuildInputs = [
          pkgs.rustPlatform.cargoSetupHook
          pkgs.cargo
          pkgs.lld
          pkgs.gnutar
          pkgs.xz
        ];
        buildPhase = ''
          runHook preBuild
          export CARGO_NET_OFFLINE=true

          RUST_DIST=${unpack pkgs "rustc-dist" (rustcTar pkgs)}/rustc-${rustVersion}-x86_64-unknown-linux-gnu/rustc
          HOST_STD_DIST=${unpack pkgs "rust-host-std-dist" (rustHostStdTar pkgs)}/rust-std-${rustVersion}-x86_64-unknown-linux-gnu/rust-std-x86_64-unknown-linux-gnu
          STD_DIST=${unpack pkgs "rust-std-dist" (rustStdTar pkgs)}/rust-std-${rustVersion}-armv7-unknown-linux-musleabihf/rust-std-armv7-unknown-linux-musleabihf

          cp -r "$RUST_DIST" "$TMPDIR/rust"
          chmod -R u+w "$TMPDIR/rust"
          cp -r "$HOST_STD_DIST/lib/rustlib/x86_64-unknown-linux-gnu" "$TMPDIR/rust/lib/rustlib/"
          cp -r "$STD_DIST/lib/rustlib/armv7-unknown-linux-musleabihf" "$TMPDIR/rust/lib/rustlib/"

          LOADER=${pkgs.glibc.out}/lib/ld-linux-x86-64.so.2
          LIBPATH="$TMPDIR/rust/lib:${pkgs.glibc.out}/lib:${pkgs.gcc.cc.lib}/lib:${pkgs.zlib.out}/lib"

          cat > "$TMPDIR/rustc-wrap" <<EOF
          #!/bin/sh
          case " \$* " in
            *" --target armv7-unknown-linux-musleabihf "*) ;;
            *) set -- "\$@" -C linker-features=-lld ;;
          esac
          exec "$LOADER" --library-path "$LIBPATH" "$TMPDIR/rust/bin/rustc" "\$@"
          EOF
          chmod +x "$TMPDIR/rustc-wrap"
          export RUSTC="$TMPDIR/rustc-wrap"
          export RUSTFLAGS="-C linker=${pkgs.lld}/bin/ld.lld -C linker-flavor=ld.lld -C link-self-contained=yes"

          cargo build --release --locked --offline \
            --target armv7-unknown-linux-musleabihf
          runHook postBuild
        '';
        installPhase = ''
          runHook preInstall
          mkdir -p $out/bin
          cp target/armv7-unknown-linux-musleabihf/release/dsp_bridge $out/bin/dsp_bridge
          cp target/armv7-unknown-linux-musleabihf/release/kobra-supervisor $out/bin/kobra-supervisor
          runHook postInstall
        '';
        meta.description = "Static ARMv7 musl Klipper DSP bridge & protocol adapter";
      };

      dspBridgeHost = pkgs: pkgs.rustPlatform.buildRustPackage {
        pname = "dsp_bridge";
        inherit version;
        src = bridgeSource pkgs;
        cargoLock.lockFile = ./dsp_bridge/Cargo.lock;
        cargoTestFlags = [ "--lib" ];
      };

      uiSource = pkgs: pkgs.lib.fileset.toSource {
        root = ./ui;
        fileset = pkgs.lib.fileset.unions [
          ./ui/Cargo.toml
          ./ui/Cargo.lock
          ./ui/assets
          ./ui/crates
        ];
      };

      uiAtelierArmv7 = pkgs: pkgs.stdenv.mkDerivation {
        pname = "kobra-ui-atelier-armv7";
        inherit version;
        src = uiSource pkgs;
        cargoDeps = pkgs.rustPlatform.importCargoLock { lockFile = ./ui/Cargo.lock; };
        nativeBuildInputs = [
          pkgs.rustPlatform.cargoSetupHook
          pkgs.cargo
          pkgs.lld
          pkgs.gnutar
          pkgs.xz
        ];
        buildPhase = ''
          runHook preBuild
          export CARGO_NET_OFFLINE=true

          RUST_DIST=${unpack pkgs "rustc-dist" (rustcTar pkgs)}/rustc-${rustVersion}-x86_64-unknown-linux-gnu/rustc
          HOST_STD_DIST=${unpack pkgs "rust-host-std-dist" (rustHostStdTar pkgs)}/rust-std-${rustVersion}-x86_64-unknown-linux-gnu/rust-std-x86_64-unknown-linux-gnu
          STD_DIST=${unpack pkgs "rust-std-dist" (rustStdTar pkgs)}/rust-std-${rustVersion}-armv7-unknown-linux-musleabihf/rust-std-armv7-unknown-linux-musleabihf

          cp -r "$RUST_DIST" "$TMPDIR/rust"
          chmod -R u+w "$TMPDIR/rust"
          cp -r "$HOST_STD_DIST/lib/rustlib/x86_64-unknown-linux-gnu" "$TMPDIR/rust/lib/rustlib/"
          cp -r "$STD_DIST/lib/rustlib/armv7-unknown-linux-musleabihf" "$TMPDIR/rust/lib/rustlib/"

          LOADER=${pkgs.glibc.out}/lib/ld-linux-x86-64.so.2
          LIBPATH="$TMPDIR/rust/lib:${pkgs.glibc.out}/lib:${pkgs.gcc.cc.lib}/lib:${pkgs.zlib.out}/lib"

          cat > "$TMPDIR/rustc-wrap" <<EOF
          #!/bin/sh
          case " \$* " in
            *" --target armv7-unknown-linux-musleabihf "*) ;;
            *) set -- "\$@" -C linker-features=-lld ;;
          esac
          exec "$LOADER" --library-path "$LIBPATH" "$TMPDIR/rust/bin/rustc" "\$@"
          EOF
          chmod +x "$TMPDIR/rustc-wrap"
          export RUSTC="$TMPDIR/rustc-wrap"
          # In musl, dlopen/dlsym/dlclose live in libc.a; libloading passes -ldl,
          # so provide an empty libdl.a (matching standard musl toolchains).
          mkdir -p "$TMPDIR/musl-compat"
          ar rcs "$TMPDIR/musl-compat/libdl.a"
          export CARGO_TARGET_ARMV7_UNKNOWN_LINUX_MUSLEABIHF_RUSTFLAGS="-C linker=${pkgs.lld}/bin/ld.lld -C linker-flavor=ld.lld -C link-self-contained=yes -L native=$TMPDIR/musl-compat"

          cargo build --release --locked --offline \
            --target armv7-unknown-linux-musleabihf \
            -p kobra-ui-atelier \
            --no-default-features --features device
          runHook postBuild
        '';
        installPhase = ''
          runHook preInstall
          mkdir -p $out/bin
          cp target/armv7-unknown-linux-musleabihf/release/kobra-ui-atelier $out/bin/kobra-ui-atelier
          runHook postInstall
        '';
        meta.description = "Static ARMv7 musl Atelier Dark portrait (272x480) fbdev/touch UI";
      };

      runtimeArmv7 = pkgs: import ./nix/runtime-armv7.nix { inherit pkgs; };

      fw = pkgs: import ./nix/firmware-bundle.nix {
        inherit pkgs;
        dspBridgeArmv7 = dspBridgeArmv7 pkgs;
        runtimeArmv7 = runtimeArmv7 pkgs;
        uiAtelierArmv7 = uiAtelierArmv7 pkgs;
      };

      ui = pkgs: import ./nix/ui-prototypes.nix { inherit pkgs; };
    in
    {
      packages = forAll (pkgs:
        let
          f = fw pkgs;
          u = ui pkgs;
        in
        {
          default = f.bundle;
          firmware-bundle = f.bundle;
          update-package = f.updatePackage;
          dsp-bridge-armv7 = dspBridgeArmv7 pkgs;
          dsp-bridge-host = dspBridgeHost pkgs;
          python3-runtime-armv7 = runtimeArmv7 pkgs;
          klipper-armv7 = f.klipperArmv7;
          klipper-mcu-armv7 = f.klipperMcuArmv7;
          moonraker-armv7 = f.moonrakerArmv7;
          mainsail = f.mainsail;

          ui-atelier = u.uiAtelier;
          ui-atelier-armv7 = uiAtelierArmv7 pkgs;
        });

      apps = forAll (pkgs:
        let
          u = ui pkgs;
        in
        {
          ui-atelier = {
            type = "app";
            program = "${u.uiAtelier}/bin/kobra-ui-atelier";
          };
          ui = {
            type = "app";
            program = "${u.uiAtelier}/bin/kobra-ui-atelier";
          };
        });

      devShells = forAll (pkgs:
        let
          u = ui pkgs;
        in
        {
          default = pkgs.mkShell {
            buildInputs = [
              pkgs.rustc
              pkgs.cargo
              pkgs.lld
              pkgs.pkg-config
              pkgs.rustfmt
              pkgs.qemu
              pkgs.nginx
              (pkgs.python3.withPackages (ps: with ps; [
                cffi
                pyserial
                greenlet
                jinja2
                python-can
                tornado
                pillow
                distro
                inotify-simple
                streaming-form-data
                libnacl
                importlib-metadata
                dbus-fast
              ]))
            ] ++ u.uiRuntimeLibs;
            LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath u.uiRuntimeLibs;
            shellHook = ''
              echo "Kobra 2 Pro firmware & UI dev shell"
              echo "  nix run .#ui-atelier   (272x480 portrait Atelier UI)"
              echo "  nix build .#firmware-bundle"
              echo "  nix flake check"
            '';
          };
        });

      checks = forAll (pkgs:
        let
          f = fw pkgs;
          bundle = f.bundle;
          armBridge = dspBridgeArmv7 pkgs;
        in
        {
          dsp-bridge-host = dspBridgeHost pkgs;

          dsp-bridge-armv7-selftest = pkgs.runCommand "dsp-bridge-armv7-selftest" { } ''
            ${pkgs.qemu}/bin/qemu-arm -cpu cortex-a7 ${armBridge}/bin/dsp_bridge version
            ${pkgs.qemu}/bin/qemu-arm -cpu cortex-a7 ${armBridge}/bin/dsp_bridge selftest
            touch "$out"
          '';

          firmware-bundle-armv7-smoke = pkgs.runCommand "firmware-bundle-armv7-smoke" { } ''
            rt=${bundle}/runtime
            libs="$rt/lib/arm-linux-gnueabihf:$rt/usr/lib/arm-linux-gnueabihf"
            export PYTHONHOME="$rt/usr"
            export PYTHONPATH="$rt/usr/lib/python3/dist-packages:$rt/usr/lib/python3.11/lib-dynload:${bundle}/moonraker"
            export PYTHONNOUSERSITE=1
            export PYTHONDONTWRITEBYTECODE=1

            # 1. Verify Klipper v0.14.0 Python 3.11 imports, numpy/shaper_calibrate & c_helper.so symbols in QEMU ARMv7.
            (
              cd "${bundle}/klipper/klippy"
              ${pkgs.qemu}/bin/qemu-arm -cpu cortex-a7 "$rt/lib/arm-linux-gnueabihf/ld-linux-armhf.so.3" \
                --library-path "$libs" "$rt/usr/bin/python3.11" -c '
import serial, jinja2, greenlet, cffi, zlib, chelper, numpy
from extras import kobra_calibration, leviq_z_offset, shaper_calibrate, lis2dw
m, l = chelper.get_ffi()
assert l.free is not None
p = l.trdispatch_alloc()
l.free(p)
a = numpy.fft.rfft(numpy.ones(64))
assert len(a) == 33
print("KLIPPER_ARMV7_SMOKE_OK numpy=" + numpy.__version__)
'
            )

            # 1b. Verify Klipper Linux host MCU (klipper_mcu for LIS2DW12 SPI accelerometers) in QEMU ARMv7.
            (${pkgs.qemu}/bin/qemu-arm -cpu cortex-a7 "$rt/lib/arm-linux-gnueabihf/ld-linux-armhf.so.3" \
              --library-path "$libs" "${bundle}/bin/klipper_mcu.elf" -h 2>&1 || true) | grep -q "Usage:"

            # 2. Verify Moonraker v0.11.0 Python 3.11 imports, version lookup & compiled streaming_form_data._parser in QEMU ARMv7.
            ${pkgs.qemu}/bin/qemu-arm -cpu cortex-a7 "$rt/lib/arm-linux-gnueabihf/ld-linux-armhf.so.3" \
              --library-path "$libs" "$rt/usr/bin/python3.11" -c '
import sqlite3, ssl, tornado, streaming_form_data, inotify_simple, distro, importlib_metadata, libnacl, dbus_fast, PIL.Image, preprocess_cancellation
from streaming_form_data import StreamingFormDataParser
from streaming_form_data.targets import FileTarget, ValueTarget
import moonraker.server
from moonraker.utils import get_software_info
info = get_software_info()
assert info["software_version"].startswith("v0.11.0-"), info
print("MOONRAKER_ARMV7_SMOKE_OK", info["software_version"])
'

            # 3. Verify iproute2 (for Moonraker `ip -json -det address`) in QEMU ARMv7.
            ip_bin="$rt/bin/ip"
            [ -x "$ip_bin" ] || ip_bin="$rt/sbin/ip"
            [ -x "$ip_bin" ] || ip_bin="$rt/usr/sbin/ip"
            ${pkgs.qemu}/bin/qemu-arm -cpu cortex-a7 "$rt/lib/arm-linux-gnueabihf/ld-linux-armhf.so.3" \
              --library-path "$libs" "$ip_bin" -V

            # 4. Verify Nginx binary & config syntax in QEMU ARMv7.
            mkdir -p "$TMPDIR/run" "$TMPDIR/data/tmp/client_body" "$TMPDIR/data/tmp/proxy" \
                     "$TMPDIR/data/tmp/fastcgi" "$TMPDIR/data/tmp/uwsgi" "$TMPDIR/data/tmp/scgi"
            sed -e "s|@BUNDLE@|${bundle}|g" \
                -e "s|@DATA@|$TMPDIR/data|g" \
                -e "s|@RUN@|$TMPDIR/run|g" \
                -e "s|listen 80 |listen 18080 |" \
                "${bundle}/configs/nginx.conf" > "$TMPDIR/run/nginx.conf"
            ${pkgs.qemu}/bin/qemu-arm -cpu cortex-a7 "$rt/lib/arm-linux-gnueabihf/ld-linux-armhf.so.3" \
              --library-path "$libs" "$rt/usr/sbin/nginx" -p "$TMPDIR/run" -c "$TMPDIR/run/nginx.conf" -t

            # Load the webcam server and its bundled libraries on Cortex-A7.
            ${pkgs.qemu}/bin/qemu-arm -cpu cortex-a7 "$rt/lib/arm-linux-gnueabihf/ld-linux-armhf.so.3" \
              --library-path "$libs" "$rt/usr/bin/ustreamer" --version | grep -Fx 4.9

            # 4. Verify Mainsail static assets exist.
            test -f "${bundle}/mainsail/index.html"

            # 5. Verify static ARMv7 kobra-supervisor and Atelier Dark UI in QEMU ARMv7.
            ${pkgs.qemu}/bin/qemu-arm -cpu cortex-a7 "${bundle}/bin/kobra-supervisor" --help | grep -q "kobra-supervisor"
            ${pkgs.qemu}/bin/qemu-arm -cpu cortex-a7 "${bundle}/bin/kobra-ui-atelier" \
              --lang ru --scenario printing --screenshot "$TMPDIR/arm-atelier.png"
            test -s "$TMPDIR/arm-atelier.png"

            # 6. Verify bundle SHA-256 manifest passes cleanly.
            (cd "${bundle}" && sha256sum -c manifest.sha256)

            touch "$out"
          '';

          klipper-patches = pkgs.runCommand "klipper-patches" { } ''
            PYTHONPATH=${bundle}/klipper/klippy ${pkgs.python3}/bin/python3 ${./nix/check-klipper-patches.py}
            touch "$out"
          '';

          protocol-tests = pkgs.runCommand "dsp-simulator-protocol" { nativeBuildInputs = [ pkgs.python3 ]; } ''
            PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s ${./dsp_bridge/scripts} -p 'test_*.py'
            touch "$out"
          '';

          firmware-tests = pkgs.runCommand "firmware-unit-tests" {
            nativeBuildInputs = [ pkgs.python3 pkgs.e2fsprogs pkgs.squashfsTools pkgs.git pkgs.openssh pkgs.util-linux pkgs.gnutar ];
          } ''
            PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s ${./firmware} -p 'test_*.py'
            touch "$out"
          '';

          setup-wizard-tests = pkgs.runCommand "setup-wizard-unit-tests" {
            nativeBuildInputs = [ pkgs.python3 pkgs.git ];
          } ''
            PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s ${./tools} -p 'test_*.py'
            touch "$out"
          '';

          ui-atelier-smoke =
            let
              u = ui pkgs;
            in
            pkgs.runCommand "ui-atelier-headless-smoke" { } ''
              mkdir -p "$TMPDIR/shots"
              ${u.uiAtelier}/bin/kobra-ui-atelier --scenario printing --screenshot "$TMPDIR/shots/atelier.png"
              test -s "$TMPDIR/shots/atelier.png"
              touch "$out"
            '';
        });
    };
}
