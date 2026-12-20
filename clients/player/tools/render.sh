#!/usr/bin/env bash
# Render the mirrored UI headless on the viewer host and copy the PNGs back.
#
# Usage: clients/player/tools/render.sh <out-dir> <name> <WxH> [key=value ...]
#   key=value pairs become root properties through `slint-viewer --load-data`,
#   for example screen=album scenario=long-titles.
# Run clients/player/tools/mirror.sh first; this reads the host's mirrored copy.
set -euo pipefail

out="$1" name="$2" size="$3"
shift 3
host="${PYXIS_UI_HOST:-simon@aka}"
dir="${PYXIS_UI_DIR:-pyxis-ui/ui}"

json="{"
sep=""
for kv in "$@"; do
	k="${kv%%=*}" v="${kv#*=}"
	if [[ "$v" =~ ^-?[0-9]+(\.[0-9]+)?$ || "$v" == true || "$v" == false ]]; then
		json+="$sep\"$k\":$v"
	else
		json+="$sep\"$k\":\"$v\""
	fi
	sep=","
done
json+="}"

mkdir -p "$out"
remote="/tmp/pyxis-render-$name.png"
# shellcheck disable=SC2029
ssh "$host" "cd $dir && echo '$json' > /tmp/pyxis-render-$name.json && \
	timeout 60 slint-viewer --load-data /tmp/pyxis-render-$name.json \
	--screenshot $remote --size $size main.slint"
scp -q "$host:$remote" "$out/$name.png"
echo "$out/$name.png"
