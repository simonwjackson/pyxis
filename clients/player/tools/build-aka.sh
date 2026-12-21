#!/usr/bin/env bash
# Build the player on the viewer host and install it at ~/pyxis-ui/bin/pyxis-player.
# Run from zao: clients/player/tools/build-aka.sh
# The app is built with live preview against the mirrored ~/pyxis-ui/ui/main.slint, so
# .slint saves reload in the running app; only Rust changes need this script again.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
host="${PYXIS_UI_HOST:-simon@aka}"

rsync -a --delete "$here/Cargo.toml" "$here/build.rs" "$here/src" "$host:pyxis-ui/crate/"
[ -f "$here/Cargo.lock" ] && rsync -a "$here/Cargo.lock" "$host:pyxis-ui/crate/"

# shellcheck disable=SC2087
ssh "$host" bash -s <<'EOF'
set -euo pipefail
cd ~/pyxis-ui/crate
# An rsynced edit may predate the previous Cargo fingerprint on the viewer.
touch src/main.rs
pkgs="nixpkgs#cargo nixpkgs#rustc nixpkgs#gcc nixpkgs#pkg-config nixpkgs#cmake nixpkgs#rustfmt nixpkgs#alsa-lib.dev nixpkgs#libopus.dev nixpkgs#fontconfig.dev nixpkgs#freetype.dev nixpkgs#libxkbcommon.dev nixpkgs#wayland.dev"
export PKG_CONFIG_PATH=$(nix build --no-link --print-out-paths nixpkgs#fontconfig.dev nixpkgs#freetype.dev nixpkgs#libxkbcommon.dev nixpkgs#wayland.dev nixpkgs#expat.dev nixpkgs#libpng.dev nixpkgs#zlib.dev nixpkgs#bzip2.dev nixpkgs#brotli.dev nixpkgs#alsa-lib.dev nixpkgs#libopus.dev | sed 's|$|/lib/pkgconfig|' | paste -sd:)
PYXIS_UI_MAIN=$HOME/pyxis-ui/ui/main.slint SLINT_LIVE_PREVIEW=1 \
	timeout 3600 nice -n 10 nix shell $pkgs -c cargo build --release --features slint/live-preview -j 6
libs=$(nix build --no-link --print-out-paths nixpkgs#wayland nixpkgs#libxkbcommon nixpkgs#libGL nixpkgs#fontconfig.lib nixpkgs#freetype nixpkgs#alsa-lib nixpkgs#libopus nixpkgs#pipewire | sed 's|$|/lib|' | paste -sd:)
pipewire=$(nix build --no-link --print-out-paths nixpkgs#pipewire)
mkdir -p ~/pyxis-ui/bin
cp target/release/pyxis-player ~/pyxis-ui/bin/pyxis-player.new && mv -f ~/pyxis-ui/bin/pyxis-player.new ~/pyxis-ui/bin/pyxis-player.bin
cat > ~/pyxis-ui/bin/pyxis-player <<WRAP
#!/usr/bin/env bash
# Libraries winit and femtovg open at run time.
export ALSA_PLUGIN_DIR=\${ALSA_PLUGIN_DIR:-$pipewire/lib/alsa-lib}
export LD_LIBRARY_PATH=$libs\${LD_LIBRARY_PATH:+:\$LD_LIBRARY_PATH}
exec \$HOME/pyxis-ui/bin/pyxis-player.bin "\$@"
WRAP
chmod +x ~/pyxis-ui/bin/pyxis-player
echo "installed ~/pyxis-ui/bin/pyxis-player"
EOF
scp -q "$host:pyxis-ui/crate/Cargo.lock" "$here/Cargo.lock" 2>/dev/null || true
