#!/usr/bin/env bash
# Run in a fresh signing checkout at the tested tag. Never print the private key.
set -euo pipefail
test "$(git rev-parse HEAD)" = "${EXPECTED_SOURCE_SHA:?}"
key=${PLAYER_GPG_FINGERPRINT:?}
[[ "$key" =~ ^[0-9A-F]{40}$ ]]
export GNUPGHOME
GNUPGHOME=$(mktemp -d)
trap 'gpgconf --kill all; rm -rf "$GNUPGHOME"' EXIT
printf '%s' "${PLAYER_GPG_KEY:?}" | base64 --decode | gpg --batch --import
unset PLAYER_GPG_KEY
gpg --batch --list-secret-keys "$key" >/dev/null
public=$(gpg --batch --export "$key" | base64 -w0)
test -n "$public"
mkdir site
repo=site/repo
ostree init --repo="$repo" --mode=archive-z2
for arch in x86_64 aarch64; do
  flatpak build-import-bundle --gpg-sign="$key" --no-update-summary "$repo" "packages/Pyxis-$arch.flatpak"
  ref=app/io.github.simonwjackson.Pyxis/$arch/stable
  ostree --repo="$repo" show --gpg-homedir="$GNUPGHOME" "$ref"
  image="site/Pyxis-$arch.AppImage"
  install -m755 "packages/Pyxis-$arch.AppImage" "$image"
  gpg --batch --local-user "$key" --armor --detach-sign "$image"
  gpg --batch --verify "$image.asc" "$image"
done
flatpak build-update-repo --title=Pyxis --default-branch=stable --gpg-sign="$key" "$repo"
test -s "$repo/summary.sig"
cat >site/pyxis.flatpakrepo <<ENTRY
[Flatpak Repo]
Title=Pyxis
Url=https://${GITHUB_REPOSITORY_OWNER,,}.github.io/${GITHUB_REPOSITORY#*/}/repo/
Homepage=https://github.com/$GITHUB_REPOSITORY
DefaultBranch=stable
GPGKey=$public
ENTRY
printf '%s\n' "$EXPECTED_SOURCE_SHA" >site/source.txt
