{ pkgs, legacy }:
let
  legacyPkgs = import legacy {
    system = pkgs.stdenv.hostPlatform.system;
    config.permittedInsecurePackages = [ "python-2.7.18.8" ];
  };
  wheels = map pkgs.fetchurl (builtins.fromJSON (builtins.readFile ./klipper-python2-wheels.json));
  site = pkgs.runCommand "klipper-python2-test-dependencies" {
    nativeBuildInputs = [ pkgs.unzip ];
  } ''
    mkdir -p "$out"
    for wheel in ${pkgs.lib.escapeShellArgs wheels}; do
      unzip -q -o "$wheel" -d "$out"
    done
    find "$out" -type f \( -name '*.pyc' -o -name '*.pyo' \) -delete
  '';
in
pkgs.writeShellScriptBin "klipper-python2" ''
  export PYTHONPATH=${site}
  export PYTHONNOUSERSITE=1
  export PYTHONDONTWRITEBYTECODE=1
  exec ${legacyPkgs.python2}/bin/python2 "$@"
''
