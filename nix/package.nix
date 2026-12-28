{
  lib,
  rustPlatform,
  fetchurl,
  pkg-config,
  nodejs,
  wrapGAppsHook3,
  makeDesktopItem,
  copyDesktopItems,
  glib-networking,
  gnutar,
  gst_all_1,
  gtk3,
  gzip,
  libayatana-appindicator,
  libsoup_3,
  pipewire,
  webkitgtk_4_1,
}:

let
  app = "experiments/tauri-capture";
  root = ../.;
  cargo = lib.importTOML (root + "/${app}/Cargo.toml");

  # A mesma versão do package-lock.json, sem precisar repetir o hash aqui.
  lock = (lib.importJSON (root + "/package-lock.json")).packages."node_modules/livekit-client";
  livekit = fetchurl {
    url = lock.resolved;
    hash = lock.integrity;
  };
in
rustPlatform.buildRustPackage {
  pname = "getscreenshare";
  inherit (cargo.package) version;

  src = lib.fileset.toSource {
    inherit root;
    fileset = lib.fileset.intersection (lib.fileset.gitTracked root) (
      lib.fileset.unions [
        (root + "/${app}")
        (root + "/renderer")
        (root + "/scripts")
        (root + "/server/mobile")
      ]
    );
  };

  cargoRoot = app;
  buildAndTestSubdir = app;
  cargoLock = {
    lockFile = root + "/${app}/Cargo.lock";
    # Usa a revisão que o Cargo.lock já fixa, sem outro hash para manter.
    allowBuiltinFetchGit = true;
  };
  buildFeatures = [ "tauri/custom-protocol" ];

  nativeBuildInputs = [
    copyDesktopItems
    nodejs
    pkg-config
    rustPlatform.bindgenHook
    wrapGAppsHook3
  ];

  buildInputs = [
    glib-networking
    gtk3
    libsoup_3
    pipewire
    webkitgtk_4_1
  ]
  ++ (with gst_all_1; [
    gstreamer
    gst-plugins-base
    gst-plugins-good
    gst-plugins-bad
    gst-plugins-ugly
    # O WebKit usa o FFmpeg para mostrar H.264.
    gst-libav
  ]);

  preBuild = ''
    mkdir -p node_modules/livekit-client
    tar -xzf ${livekit} -C node_modules/livekit-client --strip-components=1
    node scripts/prepare-tauri-frontend.js
  '';

  # Os testes abrem o GStreamer e a rede; rode-os pelo `nix develop`.
  doCheck = false;

  desktopItems = [
    (makeDesktopItem {
      name = "getscreenshare-tauri";
      desktopName = "getScreenShare";
      comment = "Compartilhamento de tela em tempo real";
      exec = "getscreenshare-tauri";
      icon = "getscreenshare-tauri";
      startupWMClass = "getscreenshare-tauri";
      categories = [
        "AudioVideo"
        "Video"
      ];
    })
  ];

  postInstall = ''
    install -Dm644 ${app}/icons/icon.png $out/share/icons/hicolor/512x512/apps/getscreenshare-tauri.png
  '';

  # O ícone da bandeja é carregado em tempo de execução; o `tar` abre o LiveKit
  # baixado pelo servidor local.
  preFixup = ''
    gappsWrapperArgs+=(
      --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath [ libayatana-appindicator ]}
      --suffix PATH : ${lib.makeBinPath [ gnutar gzip ]}
    )
  '';

  meta = {
    description = "Compartilhamento de tela em tempo real, sem Chromium";
    homepage = "https://github.com/gwennocas/getScreenShare";
    license = lib.licenses.mit;
    mainProgram = "getscreenshare-tauri";
    platforms = lib.platforms.linux;
  };
}
