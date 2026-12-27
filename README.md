# ok_tekken5_converter

Converts your own Tekken 5 disc (PlayStation 2, USA, SLUS-21059) into standard files: fighters with their motions,
arenas, music, voices, pictures and movies, with an HTML5 viewer to look through them. It is one of the converters of
[OpenKumite](https://github.com/openkumite/openkumite), an open-source 3D fighting game engine, and reads discs through
[ok_converter_common](https://github.com/openkumite/ok_converter_common).

> **Unofficial.** ok_tekken5_converter is not affiliated with, endorsed or sponsored by Bandai Namco
> Entertainment. Tekken is a trademark of Bandai Namco Entertainment Inc. This repository contains no game data:
> you need your own legally obtained disc, which the converter reads on your computer. Do not ask for, or share,
> disc images or converted files.

**OpenKumite cannot play Tekken 5 yet.** The pack (below) has its fighters, arenas, pictures and music. The move lists, hit
data, walls and the computer's play are still to be decoded.

## Usage

    cargo build --release
    target/release/t5_convert convert "Tekken 5 (USA).iso" out
    target/release/t5_convert view out                              # then open http://127.0.0.1:8055

The disc may be an .iso, .bin/.cue or .chd, also inside a .zip or .7z. An archive is unpacked into a temporary file in
`out` (4.3 GB), removed at the end.
`--only characters,arenas,music,sounds,textures,movies,arcade,devil` converts some kinds again and keeps the rest.
Movies need `ffmpeg`.

| Folder | What |
|---|---|
| `characters/` | 80 costumes as GLB: mesh, skeleton, every motion as a clip |
| `items/` | customization items as GLB, on the same skeleton |
| `arenas/` | 18 arenas as GLB; with their crowds, moving scenery, flames, sparks, petals and flowers in the wind as clips; `NN_parts.glb` holds what has no place in the files (debris of what breaks) |
| `music/`, `sounds/` | Ogg Vorbis; loops are in the LOOPSTART / LOOPLENGTH tags |
| `movies/` | H.264 MP4 with sound |
| `textures/` | menu and effect pictures as PNG |
| `arcade/` | movies and music of the bundled Tekken 1-3 and StarBlade |
| `devil/` | Devil Within: 37 rooms with their doors, boxes and objects, 18 characters with their motions, 12 songs, sounds and pictures |
| `manifest.json` | the list the viewer reads |

## OpenKumite's pack

    target/release/t5_convert pack "Tekken 5 (USA).iso" pack [--skip music]

`manifest.json` and `assets/t5/`: the fighters with their motions, items, arenas, pictures, and the music as FLAC, laid out
as `src/pack.rs` describes. The library writes the same (`pack::convert`) without the C encoders or `ffmpeg`.

## Limits

- Hair, cloth, tails and belts are swung by the game's own physics rules and settings, then saved in every clip. Without
  stage wind, and each clip starts with them hanging still (or already swinging, if it repeats). Devil Jin's wings swing too, but
  their scripted flaps are not decoded.
- Faces keep one expression and hands one pose: the game picks others by code while it runs.
- A person in a crowd repeats the first of their motions; the game picks among several. The pulsing of beacons is in the
  nodes' `extras` (`fade`), and the speed of moving scenery (30 keys a second) is a guess.
- Core glTF has no PS2 reflections or additive blending. The viewer reads them from the materials' `extras`
  (`mirror`, `ball`, `blend`, `mask`); other programs show those surfaces plainer.
- Water, clouds, smoke and light move their textures. The clips `scroll_*` do that with `KHR_animation_pointer`, which not every
  program knows; the viewer uses the materials' `extras` (`scroll`). Flames and sparks turn to the camera only in the viewer
  (`aim`). A film (flames, drips) is a node for each frame, shown in turn by its size.
- Sparks and petals follow the game's rules but not its dice, and repeat after 17 and 34 seconds. Petals grow and shrink
  instead of fading. "Empty" has nothing that moves.
- The 3D models inside the arcade games' ROMs are not converted.
- Devil Within: a room is as it starts, with its doors shut; the scripts of enemies, doors and events are not decoded. The file has
  the enemies' places as empty nodes. Its lamps light characters only and are left out. Hands do not reach for the places that
  some motions give them (up to 3 cm). The pack does not have this mode yet.

## Development

`sh check.sh` runs formatting, clippy, the tests and cargo deny; `T5_DISC=<disc image>` adds the checks that need the disc.
The formats are described at the top of each file in `src/`. As a library, build it with `default-features = false`: that
leaves out Ogg, ffmpeg and the command line.

## License

MIT ([LICENSE](LICENSE)). The viewer includes [three.js](https://threejs.org) (MIT, `viewer/vendor/LICENSE`).
