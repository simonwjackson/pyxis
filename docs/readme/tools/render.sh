#!/usr/bin/env bash
# Render the README screens from the real player UI with made-up albums.
#
# Usage: docs/readme/tools/render.sh [out-dir]   (default $TMPDIR/pyxis-readme)
# Run from the repository root. Needs ssh and rsync to a host with slint-viewer
# (PYXIS_UI_HOST, default simon@aka).
#
# The shipped fixtures stay as they are. This script copies clients/player/ui/ to a
# scratch folder on the host, renames every album, artist and visible track with
# docs/readme/fixtures/names.sed, swaps the tints with tints.sed, and uses the covers
# in docs/readme/fixtures/art/. To change a cover, replace its aNN.jpg and run again.
set -euo pipefail

out="${1:-${TMPDIR:-/tmp}/pyxis-readme}"
host="${PYXIS_UI_HOST:-simon@aka}"
dir="/tmp/pyxis-readme-ui"
fix="docs/readme/fixtures"
src="${PYXIS_UI_SRC:-clients/player/ui}"

# Fixture files only; the sed scripts never touch layout or component code.
data="fixtures.slint more-fixtures.slint search-fixtures.slint tracks.slint state.slint pages.slint"

# Render only the current UI: the released Devices screen has this label.
grep -q "Play phone's music here" "$src/devices.slint" || { echo "$src is not the current player UI" >&2; exit 1; }

# shellcheck disable=SC2029 # $dir is meant to expand here
ssh "$host" "rm -rf $dir && mkdir -p $dir"
rsync -a --exclude 'art/' --exclude 'art-local/' "$src/" "$host:$dir/"
rsync -a "$fix/art/" "$host:$dir/art/"
rsync -a "$fix/names.sed" "$fix/tints.sed" "$fix/art.sed" "$fix"/devices-*.json "$host:$dir/"
# shellcheck disable=SC2029
ssh "$host" "cd $dir && sed -E -i -f names.sed -f tints.sed -f art.sed $data"

mkdir -p "$out"
# name, size, and root properties for slint-viewer --load-data: inline JSON, or
# @file for a file in docs/readme/fixtures/. Devices uses the released player's
# own branch (fixtures off, sessions from the file); in fixture mode that screen
# shows mock buttons the released player does not have.
shots=(
	"home-desktop 1440x900 {\"screen\":\"home\"}"
	"now-playing-phone 390x844 {\"screen\":\"now-playing\"}"
	"album-desktop 1000x930 {\"screen\":\"album\"}"
	"devices-phone 390x844 @devices-after.json"
	"search-desktop 1000x700 {\"screen\":\"search\"}"
)
for shot in "${shots[@]}"; do
	read -r name size json <<<"$shot"
	if [[ "$json" == @* ]]; then
		data_file="$dir/${json#@}"
	else
		data_file="/tmp/pyxis-readme-$name.json"
		# shellcheck disable=SC2029
		ssh "$host" "echo '$json' > $data_file"
	fi
	# shellcheck disable=SC2029
	ssh "$host" "rm -f /tmp/pyxis-readme-$name.png && cd $dir && timeout 90 slint-viewer --load-data $data_file \
		--screenshot /tmp/pyxis-readme-$name.png --size $size main.slint"
	scp -q "$host:/tmp/pyxis-readme-$name.png" "$out/$name.png"
	echo "$out/$name.png"
done
