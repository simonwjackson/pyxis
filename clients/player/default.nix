{ lib, rustPlatform, pkg-config, cmake, makeWrapper, makeDesktopItem
, fontconfig, freetype, libxkbcommon, wayland, libGL, alsa-lib, libopus, pipewire
}:
let
  appId = "io.github.simonwjackson.Pyxis";
  desktop = makeDesktopItem {
    name = appId;
    desktopName = "Pyxis";
    genericName = "Music Player";
    exec = "pyxis-player";
    icon = appId;
    categories = [ "AudioVideo" "Audio" "Player" ];
    terminal = false;
  };
  runtime = [ wayland libxkbcommon libGL fontconfig freetype alsa-lib libopus pipewire ];
in rustPlatform.buildRustPackage {
  pname = "pyxis-player";
  version = (lib.importTOML ./Cargo.toml).package.version;
  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [ ./Cargo.lock ./Cargo.toml ./build.rs ./src ./ui ./player.svg ./packaging/io.github.simonwjackson.Pyxis.yml ];
  };
  cargoLock.lockFile = ./Cargo.lock;
  nativeBuildInputs = [ pkg-config cmake makeWrapper ];
  buildInputs = runtime;
  postInstall = ''
    install -Dm644 ${desktop}/share/applications/${appId}.desktop \
      $out/share/applications/${appId}.desktop
    install -Dm644 player.svg $out/share/icons/hicolor/scalable/apps/${appId}.svg
    wrapProgram $out/bin/pyxis-player \
      --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath runtime} \
      --set-default ALSA_PLUGIN_DIR ${pipewire}/lib/alsa-lib
  '';
  meta = {
    mainProgram = "pyxis-player";
    platforms = [ "aarch64-linux" "x86_64-linux" ];
    license = lib.licenses.mit;
  };
}
