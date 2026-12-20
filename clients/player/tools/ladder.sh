#!/usr/bin/env bash
# Render one screen across the intrinsic size ladder.
# Usage: clients/player/tools/ladder.sh <out-dir> <screen> [key=value ...]
set -euo pipefail
out="$1" screen="$2"
shift 2
here="$(dirname "$0")"
tag="$screen"
for kv in "$@"; do tag+="-${kv#*=}"; done
for size in 1600x1000 1280x800 800x900 420x860 1280x300; do
	"$here/render.sh" "$out" "$tag-$size" "$size" "screen=$screen" "$@" &
done
wait
