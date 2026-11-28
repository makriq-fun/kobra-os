{
  description = "dsp_bridge: Klipper PTY bridge for the Anycubic Kobra 2 Pro DSP";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
      version = "0.1.0";
      rustVersion = "1.99.1";

      rustcTar = pkgs: pkgs.fetchurl {
        url = "https://static.rust-lang.org/dist/rustc-${rustVersion}-x86_64-unknown-linux-gnu.tar.xz";
        hash = "sha256-L/Bf+cCKkIYef25AZbQKi4dGO0V2GG/WE4ccPjfyCR8=";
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
        src = ./.;
        nativeBuildInputs = [
          pkgs.cargo
          pkgs.lld
          pkgs.gnutar
          pkgs.xz
        ];
        buildPhase = ''
          runHook preBuild
          export CARGO_HOME=$TMPDIR/cargo
          export CARGO_NET_OFFLINE=true

          # Official x86_64 toolchain, executed with the Nix glibc loader.
          # The ARMv7 musl std comes from the matching official component, so
          # the host and target metadata are an exact match.
          RUST_DIST=${unpack pkgs "rustc-dist" (rustcTar pkgs)}/rustc-${rustVersion}-x86_64-unknown-linux-gnu/rustc
          STD_DIST=${unpack pkgs "rust-std-dist" (rustStdTar pkgs)}/rust-std-${rustVersion}-armv7-unknown-linux-musleabihf/rust-std-armv7-unknown-linux-musleabihf

          cp -r "$RUST_DIST" "$TMPDIR/rust"
          chmod -R u+w "$TMPDIR/rust"
          cp -r "$STD_DIST/lib/rustlib/armv7-unknown-linux-musleabihf" "$TMPDIR/rust/lib/rustlib/"

          LOADER=${pkgs.glibc.out}/lib/ld-linux-x86-64.so.2
          LIBPATH="$TMPDIR/rust/lib:${pkgs.glibc.out}/lib:${pkgs.gcc.cc.lib}/lib:${pkgs.zlib.out}/lib"

          cat > "$TMPDIR/rustc-wrap" <<EOF
          #!/bin/sh
          exec "$LOADER" --library-path "$LIBPATH" "$TMPDIR/rust/bin/rustc" "\$@"
          EOF
          chmod +x "$TMPDIR/rustc-wrap"
          export RUSTC="$TMPDIR/rustc-wrap"
          export RUSTFLAGS="-C linker=${pkgs.lld}/bin/ld.lld -C linker-flavor=ld.lld -C link-self-contained=yes"

          cargo build --release --offline \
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
        src = ./.;
        cargoLock.lockFile = ./Cargo.lock;
        # PTY tests need /dev/pts, which is not guaranteed inside the Nix
        # sandbox.  Run `cargo test` in `nix develop` for the full suite.
        doCheck = false;
      };
    in {
      packages = forAll (pkgs: {
        default = armv7 pkgs;
        armv7 = armv7 pkgs;
        host = host pkgs;
      });
      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          buildInputs = [
            pkgs.rustc
            pkgs.cargo
            pkgs.lld
            pkgs.pkg-config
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
      });
    };
}
