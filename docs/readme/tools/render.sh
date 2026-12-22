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

# shellcheck disable=SC2029 # $dir is meant to expand here
ssh "$host" "rm -rf $dir && mkdir -p $dir"
rsync -a --exclude 'art/' --exclude 'art-local/' "$src/" "$host:$dir/"
rsync -a "$fix/art/" "$host:$dir/art/"
rsync -a "$fix/names.sed" "$fix/tints.sed" "$fix/art.sed" "$host:$dir/"
# shellcheck disable=SC2029
ssh "$host" "cd $dir && sed -E -i -f names.sed -f tints.sed -f art.sed $data"

mkdir -p "$out"
# name, size, root properties for slint-viewer --load-data
shots=(
	"home-desktop 1440x900 {\"screen\":\"home\"}"
	"now-playing-phone 390x844 {\"screen\":\"now-playing\"}"
	"album-desktop 1000x930 {\"screen\":\"album\"}"
	"devices-phone 390x844 {\"screen\":\"devices\"}"
	"search-desktop 1000x700 {\"screen\":\"search\"}"
)
for shot in "${shots[@]}"; do
	read -r name size json <<<"$shot"
	# shellcheck disable=SC2029
	ssh "$host" "cd $dir && echo '$json' > /tmp/pyxis-readme-$name.json && \
		timeout 90 slint-viewer --load-data /tmp/pyxis-readme-$name.json \
		--screenshot /tmp/pyxis-readme-$name.png --size $size main.slint"
	scp -q "$host:/tmp/pyxis-readme-$name.png" "$out/$name.png"
	echo "$out/$name.png"
done
