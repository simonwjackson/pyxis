#!/usr/bin/env bash
# Run on the target architecture with the Freedesktop SDK and Platform installed.
set -euo pipefail
id=io.github.simonwjackson.Pyxis
arch=$(uname -m)
case "$arch" in x86_64|aarch64) ;; *) exit 2 ;; esac
out=$(realpath -m "${1:?output directory}")
mkdir -p "$out"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$(dirname "$0")/.."
if [[ -n ${EXPECTED_SOURCE_SHA:-} ]]; then
  test "$(git rev-parse HEAD)" = "$EXPECTED_SOURCE_SHA"
fi
timeout 3600 nix build --out-link "$work/elf" "path:$PWD#portable"
timeout 600 nix build --out-link "$work/image" "path:$PWD#appimage"
install -m755 "$work/image" "$out/Pyxis-$arch.AppImage"
cp "packaging/$id.yml" "$work/"
cp -rL "$work/elf" "$work/portable"
cd "$work"
chmod -R u+w portable
timeout 180 flatpak-builder --disable-rofiles-fuse --sandbox --user --default-branch=stable --repo=repo build "$id.yml"
timeout 90 flatpak build-bundle --arch="$arch" repo "$out/Pyxis-$arch.flatpak" "$id" stable
mkdir extracted
cd extracted
timeout 60 "$out/Pyxis-$arch.AppImage" --appimage-extract >/dev/null
test -x squashfs-root/AppRun
test -x squashfs-root/usr/bin/pyxis-player
