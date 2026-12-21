#!/usr/bin/env bash
# Build the README art from the renders. Usage: docs/readme/tools/art.sh [raw-dir]
# Run from the repository root, after docs/readme/tools/render.sh.
set -euo pipefail
here="$(dirname "$0")"
# shellcheck disable=SC2016 # a Nix expression, expanded by Nix
exec nix shell --impure --expr \
	'(builtins.getFlake "nixpkgs").legacyPackages.${builtins.currentSystem}.python3.withPackages (p: [ p.fonttools p.pillow ])' \
	-c python3 "$here/art.py" "$@"
