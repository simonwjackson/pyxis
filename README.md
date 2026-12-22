<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/readme/masthead-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/readme/masthead-light.svg">
    <img src="docs/readme/masthead-dark.svg" width="100%" alt="Pyxis. Your music, in one library you own. A phone plays Halcyon Rooms on the Living Room speaker. A desktop shows recent listens and a shelf of albums.">
  </picture>
</p>

Streaming apps rent you music and decide what you hear next. Pyxis gives you
a library again. You collect the albums you love in one place, on your own
server, and play them on your phone, your desktop or the speaker in the next
room.

<br>

## One search across your services

Search once, and Pyxis asks YouTube Music and Pandora together. Albums that are
already in your library say so.

<p align="center">
  <img src="docs/readme/search.png" width="100%" alt="A search for Little Kestrel. Albums come from YouTube Music and Pandora, and three of them are marked In your library.">
</p>

## Your phone is the remote

Pick up your phone and take over the living room. The player controls any
other device or Sonos speaker, and it can move the music to itself.

<p align="center">
  <img src="docs/readme/remote.gif" width="390" alt="The Devices screen on a phone that plays Halcyon Rooms. A tap on Play phone's music here on Living Room, a Sonos speaker, starts the music there: Living Room shows it playing and controlled, the phone says it is controlling Living Room, and the bar shows Living Room.">
</p>

## Always the best copy

A track can come from more than one place. Pyxis plays the best copy it has.
Connect Soulseek, and Pyxis looks for better copies in the background and
swaps them in.

<p align="center">
  <img src="docs/readme/album.png" width="100%" alt="The album Halcyon Rooms. Each track shows where it plays from: a FLAC file on your server, YouTube Music, or unavailable.">
</p>

## It's yours

Pyxis runs on your own server, and its code is MIT-licensed. Your library,
your listening history and your settings stay with you.

<p align="center">
  <img src="docs/readme/server.svg" width="100%" alt="A small home server on a bookshelf beside a row of records and a lamp.">
</p>

## Get it

Install the player on Linux, on x86-64 or ARM64:

```sh
flatpak --user remote-add --if-not-exists pyxis https://simonwjackson.github.io/pyxis/pyxis.flatpakrepo
flatpak --user install pyxis io.github.simonwjackson.Pyxis
```

On first launch, the player asks for the address of your Pyxis server. The
sections below show how to start one.

<details>
<summary><b>Run the server</b></summary>
<br>

Start the Pyxis core with Nix. It listens on `127.0.0.1:4488` and comes with
the YouTube Music, Pandora, Soulseek and Sonos plugins.

```sh
nix run github:simonwjackson/pyxis
```

The core already has an account named `default`, so there is nothing else to
set up. [Run Pyxis](docs/install.md) covers plugin settings and production
installs.

</details>

<details>
<summary><b>Other ways to install the player</b></summary>
<br>

The player is version `player-v0.1.2` on the Freedesktop 25.08 runtime, which
Flatpak fetches from Flathub by itself.

Or run the player from one file. Check the AppImage against its signature
first:

```sh
curl -LO https://simonwjackson.github.io/pyxis/Pyxis-x86_64.AppImage
curl -LO https://simonwjackson.github.io/pyxis/Pyxis-x86_64.AppImage.asc
curl -L https://simonwjackson.github.io/pyxis/pyxis.gpg | gpg --import
gpg --verify Pyxis-x86_64.AppImage.asc Pyxis-x86_64.AppImage
chmod +x Pyxis-x86_64.AppImage && ./Pyxis-x86_64.AppImage
```

On an ARM64 phone, use `Pyxis-aarch64.AppImage`. The
[package guide](clients/player/packaging/README.md) says how to check the
signing key's fingerprint, `2702 17DB 244E C676 F83A CC59 EE18 7ADA 099E 4E4D`. The [build source](https://simonwjackson.github.io/pyxis/source.txt)
names the commit that the packages come from.

</details>

<details>
<summary><b>What works today</b></summary>
<br>

| | |
| --- | --- |
| YouTube Music | Search, add albums, start radio from a track, album or artist |
| Pandora | Play your stations |
| Soulseek | Find better copies in the background. It only downloads. |
| Sonos | Play to a room and control it from the player |
| Library | Tags, shelves, and a journal of every listen |
| Devices | Control any device, and move the music from one to another |
| Desktop | Media keys and desktop controls through MPRIS |
| Accounts | Separate accounts, each with its own library and history |

</details>

<details>
<summary><b>How it fits together</b></summary>
<br>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/shape-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/readme/shape-light.svg">
  <img src="docs/readme/shape-dark.svg" width="100%" alt="YouTube Music, Pandora, Soulseek and files on your server feed the Pyxis core. The Pyxis player, Sonos speakers and your own clients play from it. Federation with another core is experimental and off by default.">
</picture>

Every source and speaker is a plugin, and the core runs with no plugins
installed. A plugin never carries audio itself. It gives the core a link or a
file path, and the core streams the audio to the player. To write your own
client, start with the [API](docs/api/README.md) and the
[browser worker](clients/app/src/worker/README.md).

</details>

## Where it's going

These parts are not finished. Some exist as early code, and some are plans in
[the vision](VISION.md).

- **Linked servers.** Pair two Pyxis servers, and both keep your listens,
  albums and sessions. An early version is
  in the code, switched off by default.
- **Your library offline.** Albums you pin stay on your phone and play with no
  network.
- **Colour from the cover.** The player takes its light from the album that
  is playing.
- **Browse.** Charts, moods and genres from your sources, next to stations.
- **Album stories.** Background, reviews and related records from sources
  such as MusicBrainz and Discogs.

<details>
<summary><b>For developers</b></summary>
<br>

The dev shell has the Rust and TypeScript toolchains. Start the core with the
YouTube Music plugin, then check that it answers:

```sh
nix develop
bun install --frozen-lockfile
just dev
curl http://127.0.0.1:4488/healthz
```

Use `just dev-core` to run only the core. Run every check before you commit:

```sh
just verify
```

The player lives in `clients/player`. Build it with
`nix build ./clients/player`. Its design rules are in
[`clients/player/DESIGN.md`](clients/player/DESIGN.md). The
[plugin protocol](docs/api/plugin-protocol.md) describes source, output and
provider plugins.

The pictures in this README come from the real player UI with made-up albums.
[docs/readme](docs/readme/README.md) says how to render them again.

</details>

<details>
<summary><b>Notes</b></summary>
<br>

- The core keeps its data in `~/.local/share/pyxis/`. Back up that whole
  folder: plugin passwords are encrypted with a key that lives in it.
- Soulseek only downloads. Pyxis shares no folder and uploads nothing.
- This is version 2, rewritten from the start. Version 1 lives on the
  `legacy` branch, and version 2 reads none of its data.
- Pyxis is a small constellation in the southern sky, the mariner's compass.
- The albums, artists and covers in these pictures are invented.

</details>
