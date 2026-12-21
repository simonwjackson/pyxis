<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/readme/masthead-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/readme/masthead-light.svg">
    <img src="docs/readme/masthead-dark.svg" width="100%" alt="Pyxis. Keep your music library on your own server. A phone plays Halcyon Rooms on the Living Room speaker. A desktop shows recent listens and a shelf of albums.">
  </picture>
</p>

Pyxis keeps your music library on your own server. It adds albums from
YouTube Music, plays your Pandora stations, and always plays the best copy
of a track that it has. You listen on a Linux phone, a desktop or a Sonos
speaker, and the player on one device can control the others.

## Use

Pyxis has two parts. The **core** runs on your server. The **player** runs on
each phone or computer you listen on.

Install the player with Flatpak. Version `player-v0.1.1` runs on x86-64 and
ARM64 Linux, on the Freedesktop 25.08 runtime from Flathub.

```sh
flatpak --user remote-add --if-not-exists pyxis https://simonwjackson.github.io/pyxis/pyxis.flatpakrepo
flatpak --user install pyxis io.github.simonwjackson.Pyxis
```

Flatpak gets the runtime from Flathub. If you have not added Flathub yet, add
it and install again:

```sh
flatpak --user remote-add --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
```

Open Pyxis from your app menu, or run `flatpak run io.github.simonwjackson.Pyxis`.
The [build source](https://simonwjackson.github.io/pyxis/source.txt) names the
commit that the packages come from.

Or run it from one file, an AppImage that you check against its signature first:

```sh
curl -LO https://simonwjackson.github.io/pyxis/Pyxis-x86_64.AppImage
curl -LO https://simonwjackson.github.io/pyxis/Pyxis-x86_64.AppImage.asc
gpg --verify Pyxis-x86_64.AppImage.asc Pyxis-x86_64.AppImage
chmod +x Pyxis-x86_64.AppImage && ./Pyxis-x86_64.AppImage
```

On an ARM64 phone, use `Pyxis-aarch64.AppImage` instead. The
[package guide](clients/player/packaging/README.md) says how to check the
signing key before you trust it.

Start the core with Nix. It listens on `127.0.0.1:4488` and comes with the
YouTube Music, Pandora, Soulseek and Sonos plugins.

```sh
nix run github:simonwjackson/pyxis
```

On first launch, the player asks for the address of your core. The core
already has an account named `default`, so there is nothing else to set up.
[Run Pyxis](docs/install.md) covers plugin settings and production installs.

## What works

| Status | |
| --- | --- |
| Works | Search YouTube Music, add its albums, and start radio from a track, album or artist |
| Works | Play your Pandora stations |
| Works | Tag albums, group them into shelves, and keep a journal of every listen |
| Works | Control another device, or a Sonos room, from the player |
| Works | Move what is playing from one device to another |
| Works | Media keys and desktop controls through MPRIS |
| Works | Better copies replace worse ones in the background, through Soulseek |
| Works | Separate accounts, each with its own library and history |
| Experimental | Federation between two cores. It is off by default. |

## Screens

<p align="center">
  <img src="docs/readme/album.png" width="100%" alt="The album Halcyon Rooms on a desktop. Each track shows where it plays from: a FLAC file on the core, YouTube Music, or unavailable.">
</p>

Each track shows where it would play from: a file on your core, a plugin, or
nowhere right now. The strip under the title shows which tracks can play.

<p align="center">
  <img src="docs/readme/remote.png" width="100%" alt="Two phone screens. Now playing shows Halcyon Rooms playing on the Living Room speaker. Devices shows this phone controlling Living Room, a Sonos speaker, with a button to move the music to the phone.">
</p>

Music plays on one device at a time, and any device can control it. Here a
phone controls the Living Room speaker and can move the music to itself.

## How it fits together

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/readme/shape-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/readme/shape-light.svg">
    <img src="docs/readme/shape-dark.svg" width="100%" alt="YouTube Music, Pandora, Soulseek and files on your server feed the Pyxis core. The Pyxis player, Sonos speakers and your own clients play from it. Federation with another core is experimental and off by default.">
  </picture>
</p>

Every source and speaker is a plugin, and the core runs with no plugins
installed. A plugin never carries audio itself. It gives the core a link or
a file path, and the core streams the audio to the player.

## Docs

| | |
| --- | --- |
| [Run Pyxis](docs/install.md) | Start the core, set up plugins and allow other origins. |
| [Player packages](clients/player/packaging/README.md) | Install, check or build the Flatpak and AppImages. |
| [API](docs/api/README.md) | Write your own client against the core. |
| [Plugin protocol](docs/api/plugin-protocol.md) | Write a source, output or provider plugin. |
| [Browser worker](clients/app/src/worker/README.md) | Give a browser client offline reads, writes and sync. |
| [Vision](VISION.md) | What Pyxis is for, and what it leaves to other tools. |

## Develop

The dev shell has the Rust and TypeScript toolchains. Start the core with the
YouTube Music plugin, then check that it answers:

```sh
nix develop
bun install --frozen-lockfile
just dev
curl http://127.0.0.1:4488/healthz
```

Use `just dev-core` to run only the core. Run every check before you
commit:

```sh
just verify
```

The player lives in `clients/player`. Build it with
`nix build ./clients/player`. Its design and layout rules are in
[`clients/player/DESIGN.md`](clients/player/DESIGN.md).

The pictures in this README come from the real player UI with made-up albums.
To render them again, run `docs/readme/tools/render.sh` and then
`docs/readme/tools/art.sh`. [docs/readme](docs/readme/README.md) explains the
steps.

## Notes

- The core keeps its data in `~/.local/share/pyxis/`. Back up that whole folder:
  plugin passwords are encrypted with a key that lives in it.
- Soulseek only downloads. Pyxis shares no folder and uploads nothing.
- This is version 2, rewritten from the start. Version 1 lives on the
  `legacy` branch, and version 2 reads none of its data.
- Pyxis is a small constellation in the southern sky, the mariner's compass.
- The albums, artists and covers in these pictures are invented.
