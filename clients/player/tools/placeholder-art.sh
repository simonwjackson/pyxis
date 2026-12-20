#!/usr/bin/env bash
# Make the committed placeholder covers in ui/art/: one flat tint field per album with a
# soft light, so the mock-up compiles and reads without real artwork.
# Real covers go in ui/art-local/ under the same names (git-ignored; see mirror.sh).
# Needs ImageMagick: nix shell nixpkgs#imagemagick -c clients/player/tools/placeholder-art.sh
set -euo pipefail
out="$(cd "$(dirname "$0")/.." && pwd)/ui/art"
mkdir -p "$out"
tints=(F2868A E3A052 B08A62 DF5D75 C24E42 A8A8AA A9739A A4B0AC C8C8C8 C78A92 DE9025 C25A48
	9FCF2A 9CA0B4 B0703F D19A47 E59D47 C9757C C67D68 C9C7B0 B0848A B68F5F B5B5B5 7D98D4
	8E9CCB B0544A B07040 7CBF7B A8A8A8 C4AE76 D7C4AC E0A888 8A6A4E)
n=1
for t in "${tints[@]}"; do
	o=$(printf "%s/a%02d.jpg" "$out" $n)
	magick -size 480x480 "radial-gradient:#${t}-#$(printf '%s' "$t" | sed 's/./0/g')" \
		-fill "#${t}" -colorize 35% -quality 80 "$o"
	n=$((n + 1))
done
echo "wrote $((n - 1)) placeholders to $out"
