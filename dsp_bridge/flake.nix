{
  description = "dsp_bridge: Klipper PTY bridge for the Anycubic Kobra 2 Pro DSP";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  inputs.legacy.url = "github:NixOS/nixpkgs/50ab793786d9de88ee30ec4e4c24fb4236fc2674";

  outputs = { self, nixpkgs, legacy }:
    let
      systems = [ "x86_64-linux" ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
      version = "0.1.0";
      rustVersion = "1.99.1";
      source = pkgs: pkgs.lib.fileset.toSource {
        root = ./.;
        fileset = pkgs.lib.fileset.unions [ ./Cargo.lock ./Cargo.toml ./src ./tests ];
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

      armv7 = pkgs: pkgs.stdenv.mkDerivation {
        pname = "dsp_bridge-armv7";
        inherit version;
        src = source pkgs;
        cargoDeps = pkgs.rustPlatform.importCargoLock { lockFile = ./Cargo.lock; };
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

          # Official x86_64 toolchain, executed with the Nix glibc loader.
          # The ARMv7 musl std comes from the matching official component, so
          # the host and target metadata are an exact match.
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
          runHook postInstall
        '';
        meta = {
          description = "Static ARMv7 musl Klipper DSP bridge (cross-compiled on x86_64)";
        };
      };
      host = pkgs: pkgs.rustPlatform.buildRustPackage {
        pname = "dsp_bridge";
        inherit version;
        src = source pkgs;
        cargoLock.lockFile = ./Cargo.lock;
        # Integration tests with PTYs run outside the Nix build sandbox.
        cargoTestFlags = [ "--lib" ];
      };
      klipperArm = pkgs: import ./nix/klipper-armv7.nix { inherit pkgs; };
    in {
      packages = forAll (pkgs: {
        default = armv7 pkgs;
        armv7 = armv7 pkgs;
        host = host pkgs;
        klipper-python2 = import ./nix/klipper-test.nix { inherit pkgs legacy; };
        klipper-armv7 = klipperArm pkgs;
      });
      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          buildInputs = [
            pkgs.rustc
            pkgs.cargo
            pkgs.lld
            pkgs.pkg-config
            pkgs.rustfmt
            (pkgs.python3.withPackages (ps: with ps; [ cffi pyserial greenlet jinja2 python-can ]))
          ];
          shellHook = ''
            echo "dsp_bridge dev shell"
            echo "host tests: cargo test"
            echo "arm build: nix build .#armv7"
          '';
        };
      });
      checks = forAll (pkgs: {
        armv7 = armv7 pkgs;
        host = host pkgs;
        klipper-armv7 = pkgs.runCommand "klipper-armv7-smoke" { } ''
          bundle=${klipperArm pkgs}
          runtime=$bundle/runtime
          export PYTHONHOME=$runtime/usr
          export PYTHONPATH=$runtime/usr/lib/python2.7/dist-packages
          export PYTHONNOUSERSITE=1 PYTHONDONTWRITEBYTECODE=1
          cd "$bundle/klippy"
          ${pkgs.qemu}/bin/qemu-arm -cpu cortex-a7 "$runtime/lib/arm-linux-gnueabihf/ld-2.28.so" \
            --library-path "$runtime/lib/arm-linux-gnueabihf:$runtime/usr/lib/arm-linux-gnueabihf" \
            "$runtime/usr/bin/python2.7" -c 'import serial, jinja2, greenlet, chelper, zlib; m, l = chelper.get_ffi(); assert l.free is not None; p = l.trdispatch_alloc(); l.free(p)'
          touch "$out"
        '';
        protocol = pkgs.runCommand "dsp-simulator-protocol" { nativeBuildInputs = [ pkgs.python3 ]; } ''
          PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s ${./scripts} -p 'test_*.py'
          touch "$out"
        '';
      });
    };
}
