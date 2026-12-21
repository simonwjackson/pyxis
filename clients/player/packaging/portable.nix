{ lib, stdenvNoCC, runCommand, patchelf, fetchurl, squashfsTools, libopus, player }:
let
  id = "io.github.simonwjackson.Pyxis";
  arch = stdenvNoCC.hostPlatform.uname.processor;
  target = {
    x86_64 = {
      loader = "/lib64/ld-linux-x86-64.so.2";
      asset = "657374641";
      sha256 = "617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46";
    };
    aarch64 = {
      loader = "/lib/ld-linux-aarch64.so.1";
      asset = "657373827";
      sha256 = "9a72a744d221576c9347ec074243acc5c3c7568896b12714e0e82e9f0bf47900";
    };
  }.${arch};
  runtime = fetchurl {
    name = "appimage-runtime-${arch}";
    url = "https://api.github.com/repos/AppImage/type2-runtime/releases/assets/${target.asset}";
    curlOptsList = [ "-H" "Accept: application/octet-stream" ];
    inherit (target) sha256;
  };
  portable = runCommand "pyxis-portable-${arch}" { nativeBuildInputs = [ patchelf ]; } ''
    install -Dm755 ${player}/bin/.pyxis-player-wrapped $out/bin/pyxis-player
    patchelf --remove-rpath --set-interpreter ${target.loader} $out/bin/pyxis-player
    test -z "$(patchelf --print-rpath $out/bin/pyxis-player)"
    test "$(patchelf --print-interpreter $out/bin/pyxis-player)" = ${target.loader}
    cp -r ${player}/share $out/
    chmod -R u+w $out/share
    install -Dm644 ${./io.github.simonwjackson.Pyxis.metainfo.xml} $out/share/metainfo/${id}.metainfo.xml
  '';
  appimage = runCommand "Pyxis-${arch}.AppImage" {
    nativeBuildInputs = [ squashfsTools patchelf ];
  } ''
    mkdir -p AppDir/usr/lib
    cp -r ${portable}/{bin,share} AppDir/usr/
    cp -L ${lib.getLib libopus}/lib/libopus.so.0 AppDir/usr/lib/
    chmod u+w AppDir/usr/lib/libopus.so.0
    patchelf --remove-rpath AppDir/usr/lib/libopus.so.0
    cp AppDir/usr/share/applications/${id}.desktop AppDir/
    cp AppDir/usr/share/icons/hicolor/scalable/apps/${id}.svg AppDir/
    ln -s ${id}.svg AppDir/.DirIcon
    install -m755 ${./AppRun} AppDir/AppRun
    mksquashfs AppDir payload -noappend -all-root -no-progress -processors 2 -comp zstd
    cat ${runtime} payload > $out
    chmod +x $out
  '';
in { inherit portable appimage; }
