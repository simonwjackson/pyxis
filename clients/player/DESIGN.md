# Pyxis player: design plan

Mode: **identity**. Pyxis has no UI today (the first-party web UI was deleted in U50).
Mock-up in pure Slint with fixtures; `ui/main.slint` is the entry file.

## Idea

Pyxis has no brand colour. The covers bring it. Every album carries one tint taken
from its artwork; the album that is sounding lights the shell with its tint, and the
rest of the interface stays warm graphite and bone. The one memorable thing is the
now-playing moment: the cover at full size, casting its own coloured light.

Albums are the unit of art (VISION.md), so the album cover is the largest thing on
every screen that has one, and stations never share a row with albums.

## Review against the brief

First draft of Home was the streaming default: rows titled "Recently played",
"Made for you" and so on. Pyxis has no recommendations and keeps a listening journal,
so the first row is now recent listens placed on a day strip (Today, Yesterday, Thu),
which is the journal's own shape. The rest of Home is his shelves, then stations in a
separate row with a different card shape. Dynamic colour from artwork is common in
music apps; here it replaces the brand accent completely, which is the part that is
Pyxis's own.

## Tokens

| Name | Hex | Role |
|---|---|---|
| canvas | `#1A1917` | Window background, warm graphite |
| panel | `#211F1D` | Sidebar, now-playing bar |
| raised | `#2C2A27` | Chips, inputs, hover, selected nav |
| line | `#3A3733` | Hairlines between rows in one zone |
| bone | `#EEE9E0` | Main text; fill of the one primary action |
| ash | `#A8A298` | Secondary text |
| smoke | `#77726A` | Quiet text, unavailable tracks |
| tint | per album | The album's own colour, from its cover |

No state colours. A failure is a bone sentence with an icon, not a red box.
An unavailable track is smoke-grey with the word "Unavailable".

Type: Hanken Grotesk only (OFL, bundled in `ui/fonts`), weights 400/500/600/700.
Scale 12, 13, 15, 18, 22, 28, 36, 48. Sentence case everywhere, no all-caps labels.
Left-aligned, ragged right. Spacing scale 4, 8, 12, 16, 24, 32, 48.
Radii: cover 6, card/control 8, chip and pill fully round, artist portraits round.

## Layout: `plan(width, height)`

One global, `Plan` in `ui/plan.slint`, decides structure from the window size only.
Thresholds are named constants there, all guesses until measured on real windows.

| Input | Result |
|---|---|
| h < 560 and w ≥ 700 | nav = top tabs, bar = one row |
| w ≥ 1100 | nav = sidebar (library shortcuts and shelves inline), bar = full |
| 700 ≤ w < 1100 | nav = rail, bar = medium |
| w < 700 | nav = bottom bar, bar = mini (above the nav) |

Insets come from the compositor, never from the window's size or the device. A phone shell
places the window below its status bar, so the top has none. Denial reports the strip its
home pill covers (`src/desktop/insets.rs` sets `Plan.bottom-inset`); surfaces run on
through it, controls stay above it, in every nav mode. Without a report it is 0.

Now-playing bar groups, moved whole, tail first:
1. Track (cover, title, artist): always inline; title truncates.
2. Transport (previous, play, next): always inline.
3. Device ("Living Room"): always inline. It is how handoff is reached.
4. Progress with times: inline in full and medium; a 2 px line in mini.
5. Modes (shuffle, repeat): inline in full; overflow menu in medium and mini.
6. Panels (lyrics, queue): inline in full; overflow in medium; mini opens Now playing.
7. Volume: inline in full; overflow in medium; Now playing in mini.

Navigation destinations: Home, Search, Library, Stations. Devices opens from the
device button in the bar at every size; Now playing opens from the bar's track group.

## Eye flow

| Screen | Lands first | Then | Then | Quiet | Primary (filled) |
|---|---|---|---|---|---|
| Shell | Playing cover in the bar | Title | Play/pause | Nav, volume | Play/pause |
| Home | First recently played cover | Shelf rows | Stations row | Section headers, nav | None (bar keeps play) |
| Album | Cover | Title | Play | Tags, availability | Play |
| Search | Query box | Albums row | Songs | Failure note, sources | None |
| Library | First cover in grid | Filter chips | Count and sort | Sort menu | None |
| Now playing | Cover with its light | Title, artist | Transport | Queue, lyrics tabs | Play/pause |
| Devices | This device card | Session playing elsewhere | Move here | Offline sessions | Move here |

## Encodings

| Visual | Encodes | Word kept |
|---|---|---|
| Tint wash and glow | The album that is sounding, or the album on its own page | none (decor of the cover itself) |
| Square cover | An album | Title and artist under it |
| Wide card with small seed cover | A station (discovery, not library) | Station name, source name |
| Round portrait | An artist | Name |
| Format text "FLAC 24/96" | Pyxis holds the bytes; recorded format | The format itself |
| Download glyph | Fetched from a source when played | Source name |
| Device glyph | Streamed from another of his devices | Device name |
| Smoke row | Track has no playable copy now | "Unavailable" |
| Availability strip | Each track's state, width = duration | Summary sentence beside it |
| Bar progress fill (tint) | Position in the current track | Elapsed and total time |
| Speaker glyph on bar button | Where the session plays | Device name |
| Hollow ring on a session | Host unreachable | "Offline", last seen |

## Held back

| Flourish | Why not |
|---|---|
| Blurred artwork backgrounds | The Spotify/Apple default; Slint has no blur; tint gradient says the same |
| Animated equalizer bars on the playing row | Motion that does not answer an action; a static glyph carries it |
| Hi-res / lossless badges | VISION: fidelity improves quietly; format stays quiet text |
| Play counts and stats on Home | VISION: history serves insight, not vanity |
| A greeting headline ("Good evening") | Template chrome; adds no content |
| Fixed brand accent colour | Reads corporate; the covers carry colour instead |
| Record peeking out of the sleeve | Skeuomorphic gimmick around the one thing that is already bold |

## Reference

No approved Pyxis screen exists. Judge each screen against the eye-flow table.

## Stress set

| Case | Where | What the UI does |
|---|---|---|
| Empty library | Library, Home | Centred invitation with one action: Search |
| Long album and artist titles | Cards, album header, bar | Cards elide at 2 lines; header wraps to 3 then elides; bar elides 1 line |
| No-break word | Album header | Wraps by character inside its column (`wrap: char-wrap`) |
| 40-track album | Album | List scrolls; header stays; strip shows all 40 |
| Unavailable tracks | Album, search, queue | Shown in place, smoke, "Unavailable", not playable |
| One search source failed | Search | Note at the top of results names the source and keeps others |
| No reachable sessions | Devices, bar | Bar says "Not playing"; Devices lists offline hosts with last seen |

## Text budget

Words visible at rest, Latin script, counted on the 1280×800 render. Filled in per round.

| Screen | Round 1 |
|---|---|
| Home | – |
| Album | – |
