{
  mkShell,
  lib,
  getscreenshare,
  cargo,
  cargo-tauri,
  clippy,
  gst_all_1,
  libayatana-appindicator,
  nodejs,
  rustc,
  rustfmt,
}:

mkShell {
  inputsFrom = [ getscreenshare ];
  packages = [
    cargo
    cargo-tauri
    clippy
    gst_all_1.gstreamer
    nodejs
    rustc
    rustfmt
  ];
  LD_LIBRARY_PATH = lib.makeLibraryPath [ libayatana-appindicator ];
}
