#!/usr/bin/env bash
# Mirror clients/player/ui/ to a host that runs `slint-viewer --auto-reload`.
# Every save reaches the viewer within about a second.
#
# Usage: clients/player/tools/mirror.sh [user@host:path]   (default simon@aka:pyxis-ui/ui/)
# Needs inotifywait and rsync:
#   nix shell nixpkgs#inotify-tools nixpkgs#rsync -c clients/player/tools/mirror.sh
#
# Artwork: ui/art/ holds committed placeholder covers. Put real covers with the same
# file names in ui/art-local/ (git-ignored) and the mirror sends those instead.
set -euo pipefail

here="$(cd "$(dirname "$0")/.." && pwd)"
src="$here/ui/"
dest="${1:-simon@aka:pyxis-ui/ui/}"

sync_ui() {
	rsync -a --inplace --delete --exclude 'art/' --exclude 'art-local/' "$src" "$dest"
}

sync_art() {
	local art="$src/art/"
	if [ -n "$(ls -A "$src/art-local" 2>/dev/null)" ]; then art="$src/art-local/"; fi
	rsync -a "$art" "${dest%/}/art/"
}

sync_art
sync_ui
echo "mirror: watching $src -> $dest"

inotifywait -m -r -q -e close_write,moved_to,create,delete --exclude '(\.swp|~|\.tmp)$' "$src" |
	while read -r dir _ file; do
		# Drain the burst an editor makes on one save, then send once.
		while read -r -t 0.15 _; do :; done
		case "$dir" in
		*/art-local/* | */art/*) sync_art ;;
		*) sync_ui ;;
		esac
		echo "mirror: $(date +%T) ${dir#"$src"}$file"
	done
