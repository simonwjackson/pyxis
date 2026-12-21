# Ship Pyxis for Linux

The `Player packages` workflow builds `io.github.simonwjackson.Pyxis` for x86_64 and aarch64. It uses the same pinned Rust build for both formats. No package includes a core address. On first launch, enter the address of your own Pyxis core.

## Install after publication

Install the Freedesktop runtime from Flathub and the signed player from Pyxis:

```sh
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak remote-add --user --if-not-exists pyxis https://simonwjackson.github.io/pyxis/pyxis.flatpakrepo
flatpak install --user pyxis io.github.simonwjackson.Pyxis
flatpak run io.github.simonwjackson.Pyxis
```

Use `flatpak update --user io.github.simonwjackson.Pyxis` for later versions. The remote descriptor names Flathub as `RuntimeRepo` and embeds the same public key as `pyxis.gpg`. Add Flathub explicitly as shown above if your client does not use `RuntimeRepo`. Check its fingerprint against a separately trusted copy before installing. Keep the same key across releases.

Flatpak grants Wayland and DRI for graphics, network access for the core, and PulseAudio for sound, including PipeWire's Pulse server. It lets the player own `org.mpris.MediaPlayer2.pyxis` on the session bus and contact `org.freedesktop.login1` on the system bus. Logind still decides whether this login can inhibit sleep. The package requests no host home access. Its settings and artwork live under `~/.var/app/io.github.simonwjackson.Pyxis/`. The host may not be able to read a sandbox-local cover URI.

Alternatively download `Pyxis-x86_64.AppImage` or `Pyxis-aarch64.AppImage` and its `.asc` from the same Pages root. Download [pyxis.asc](https://simonwjackson.github.io/pyxis/pyxis.asc) or the same key in [binary form](https://simonwjackson.github.io/pyxis/pyxis.gpg). Compare `gpg --show-keys --fingerprint pyxis.asc` with a fingerprint from a trusted source outside Pages. If it matches, run `gpg --import pyxis.asc` and then `gpg --verify Pyxis-x86_64.AppImage.asc Pyxis-x86_64.AppImage`. Make the image executable. The AppImage bundles Opus but uses the host's glibc, ALSA, fontconfig, graphics and Wayland libraries. Use a recent Linux desktop with FUSE or run with `--appimage-extract-and-run`. It is not sandboxed and does not use Flatpak updates.

## Local builds

Use Linux with Nix flakes, Flatpak, flatpak-builder, appstreamcli with compose support and a user installation of Flathub. Run from the repository root:

```sh
flatpak --user install -y --no-related flathub org.freedesktop.Platform//25.08 org.freedesktop.Sdk//25.08
timeout 4500 clients/player/packaging/build.sh "$HOME/pyxis-packages"
```

The script stages `.#portable` next to the manifest, checks linked libraries inside the SDK, creates an unsigned `.flatpak` bundle and extracts the AppImage for inspection. `packaging/smoke.py` is a local integration test, not an installer. It needs a dedicated `HOME` named `player-pack-home`, an isolated `FLATPAK_USER_DIR` below it, a session bus, Weston, Python and the disposable loopback core on port 4591. It reinstalls the test bundle and replaces that installation's device settings. Do not use it with personal settings.

For only the ARM image, use a native or remote ARM builder:

```sh
timeout 3600 nix build ./clients/player#packages.aarch64-linux.appimage
cp -L result Pyxis-aarch64.AppImage
```

## Configure GitHub once

1. Enable Actions, including the hosted `ubuntu-24.04-arm` runner and `cachix/install-nix-action`. Enable **Settings → Pages → Build and deployment → Source: GitHub Actions**. Use the default project URL, not a custom domain. This deployment replaces the whole project Pages site. It keeps only the current release, not prior OSTree history.
2. Protect release tags. In **Settings → Environments**, create `player-signing`. Limit deployments to trusted release tags and require reviewer approval. Allow those tags in `github-pages` too. Only approve a run after checking its tag, SHA and dry-run artifacts.
3. Use a dedicated GPG signing key with an offline backup. This workflow needs a noninteractive, unencrypted export, not a personal key. Set **one environment secret** in `player-signing`: `PLAYER_GPG_KEY`, the single-line base64 of the binary secret-key export (`gpg --export-secret-keys FINGERPRINT | base64 -w0`). Transfer it directly to the secret store. Do not log it. Set **one environment variable**, `PLAYER_GPG_FINGERPRINT`, to the primary key's 40 uppercase hexadecimal digits, without spaces. No PAT or passphrase secret is used. The workflow uses GitHub's automatic token and Pages OIDC.

## Dry run and publish

The workflow must exist on the default branch and in the tested tag. Resolve that tag to its full tested commit, including for annotated tags:

```sh
EXPECTED_SOURCE_SHA=$(git rev-parse "refs/tags/$TAG^{commit}")
gh workflow run player-packages.yml --ref "$TAG" -f tested_sha="$EXPECTED_SOURCE_SHA"
```

Leave `publish_run` empty. Download both `player-x86_64` and `player-aarch64` artifacts and test them. Record the tag, full SHA and successful dry run's numeric run ID. A changed tag or source requires a new dry run.

To publish, supply the **recorded** SHA and run ID. The signing job checks the run, tag, SHA and checksums, then signs the tested artifacts without rebuilding them.

```sh
gh workflow run player-packages.yml --ref "$TAG" -f tested_sha="$EXPECTED_SOURCE_SHA" -f publish_run="$RUN_ID"
```

The workflow imports both bundles into `repo/`, signs the commits and summary, and writes `pyxis.flatpakrepo`, signed AppImages and `source.txt` to Pages. Check `source.txt` against the recorded SHA, then test installation and update from a clean user account. If the source check, ARM build or signing fails, do not publish a partial repository.
