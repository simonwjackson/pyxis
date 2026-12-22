# README pictures

The pictures in the top-level README come from the real player UI. The albums,
artists, tracks and covers in them are invented, so the README shows no one
else's music.

| File | What it is |
| --- | --- |
| `masthead-dark.svg`, `masthead-light.svg` | The opening: name, promise, desktop Home and phone Now playing |
| `search.png` | One search across YouTube Music and Pandora |
| `album.png` | An album on a 1000 px wide window |
| `server.svg` | A home server on a bookshelf, a generated photo with rounded corners |
| `remote.gif` | A 5 s loop: on the phone's Devices screen, a tap on Play phone's music here starts it on Living Room |
| `remote.png` | The still pair, Now playing and Devices (no longer used by the README) |
| `shape-dark.svg`, `shape-light.svg` | How plugins, the core and players fit together |
| `fixtures/art/` | The 16 covers: photographs generated with gpt-image-2, 480 px JPEG |
| `fixtures/server.jpg` | The source of `server.svg` |
| `fixtures/covers.tsv` | The prompt for each cover and for the server photo |
| `fixtures/names.sed` | Made-up names for every album, artist and visible track |
| `fixtures/tints.sed` | Each cover's colour |
| `fixtures/art.sed` | Albums that share another album's cover |
| `fixtures/devices-before.json`, `devices-after.json` | Sessions for the Devices screen, in the released player's own mode (fixtures off) |
| `fixtures/here.sed` | For the clip: the phone plays its own music before the tap |

GitHub picks the dark or light file through `<picture>`. The SVGs draw their
text as paths, so they need no font. The screen pictures have transparent,
rounded corners, so they sit on either theme.

## Render them again

You need SSH to a host with `slint-viewer` (`PYXIS_UI_HOST`, default
`simon@aka`) and Nix. From the repository root:

```sh
docs/readme/tools/render.sh   # screens of the player, into $TMPDIR/pyxis-readme
docs/readme/tools/art.sh      # the SVGs and PNGs in this folder
docs/readme/tools/clip.sh     # remote.gif, from two Devices renders on the host
```

`render.sh` copies `clients/player/ui/` to the host and applies the three `.sed`
files to the fixture files of that copy. The shipped fixtures do not change.

To change a cover, replace its `fixtures/art/aNN.jpg` with a 480 px JPEG, set
its colour in `fixtures/tints.sed`, and run both scripts. Keep text off the
covers, and keep their prompts in `fixtures/covers.tsv`.

The Devices screen has two branches. With fixtures on, it shows mock buttons that
the released player does not have. `render.sh` and `clip.sh` render it with
fixtures off and load the sessions from `fixtures/devices-*.json`, so the
pictures show the released buttons. Both scripts stop if the UI copy lacks
"Play phone's music here".
