#!/usr/bin/env bash
# Make docs/readme/remote.gif: the phone's Devices screen before and after a tap
# on "Play phone's music here" on Living Room, with a tap mark, as a 5 s loop.
#
# Both states use the released player's own Devices branch (fixtures off), with
# sessions from fixtures/devices-before.json and devices-after.json. Before the
# tap the phone plays its own music, set by fixtures/here.sed.
#
# Usage: docs/readme/tools/clip.sh   (from the repository root)
# Needs SSH to a host with slint-viewer (PYXIS_UI_HOST, default simon@aka) and Nix.
# The motion spec is the table in clip.py.
set -euo pipefail

host="${PYXIS_UI_HOST:-simon@aka}"
dir="/tmp/pyxis-readme-clip"
fix="docs/readme/fixtures"
src="${PYXIS_UI_SRC:-clients/player/ui}"
out="${TMPDIR:-/tmp}/pyxis-readme-clip"
data="fixtures.slint more-fixtures.slint search-fixtures.slint tracks.slint state.slint pages.slint"
here="$(dirname "$0")"

# Render only the current UI: the released Devices screen has this label.
grep -q "Play phone's music here" "$src/devices.slint" || { echo "$src is not the current player UI" >&2; exit 1; }

# shellcheck disable=SC2029 # $dir is meant to expand here
ssh "$host" "rm -rf $dir && mkdir -p $dir"
rsync -a --exclude 'art/' --exclude 'art-local/' "$src/" "$host:$dir/"
rsync -a "$fix/art/" "$host:$dir/art/"
rsync -a "$fix/names.sed" "$fix/tints.sed" "$fix/art.sed" "$fix/here.sed" "$fix"/devices-*.json "$host:$dir/"
# shellcheck disable=SC2029
ssh "$host" "cd $dir && sed -E -i -f names.sed -f tints.sed -f art.sed $data"

mkdir -p "$out"
shot() {
	# shellcheck disable=SC2029
	ssh "$host" "rm -f /tmp/pyxis-clip-$1.png && cd $dir && SLINT_SCALE_FACTOR=2 timeout 90 slint-viewer \
		--load-data $dir/devices-$1.json \
		--screenshot /tmp/pyxis-clip-$1.png --size 390x844 main.slint"
	scp -q "$host:/tmp/pyxis-clip-$1.png" "$out/$1.png"
}
# state.slint's defaults already say the phone controls Living Room: the after state.
shot after
# shellcheck disable=SC2029
ssh "$host" "cd $dir && sed -i -f here.sed state.slint"
shot before

# shellcheck disable=SC2016 # a Nix expression, expanded by Nix
nix shell --impure --expr \
	'with (builtins.getFlake "nixpkgs").legacyPackages.${builtins.currentSystem}; buildEnv { name = "pyxis-clip"; paths = [ (python3.withPackages (p: [ p.pillow ])) ffmpeg-headless gifsicle ]; }' \
	-c python3 "$here/clip.py" "$out" docs/readme/remote.gif
