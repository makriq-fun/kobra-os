{ pkgs }:
let
  uiRuntimeLibs = with pkgs; [
    fontconfig
    freetype
    libxkbcommon
    wayland
    libGL
    libx11
    libxcursor
    libxi
    libxrandr
  ];

  uiSource = pkgs.lib.fileset.toSource {
    root = ../ui;
    fileset = pkgs.lib.fileset.unions [
      ../ui/Cargo.toml
      ../ui/Cargo.lock
      ../ui/assets
      ../ui/crates
    ];
  };

  uiAtelier = pkgs.rustPlatform.buildRustPackage {
    pname = "kobra-ui-atelier";
    version = "0.1.0";
    src = uiSource;
    cargoLock.lockFile = ../ui/Cargo.lock;

    nativeBuildInputs = [
      pkgs.pkg-config
      pkgs.makeWrapper
    ];

    buildInputs = uiRuntimeLibs;

    postFixup = ''
      wrapProgram "$out/bin/kobra-ui-atelier" \
        --prefix LD_LIBRARY_PATH : "${pkgs.lib.makeLibraryPath uiRuntimeLibs}"
    '';

    meta.description = "Anycubic Kobra 2 Pro native Rust + Slint portrait (272x480) touch UI — Atelier";
  };
in
{
  inherit uiRuntimeLibs uiAtelier;
}
