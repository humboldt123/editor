# cutout editor

A native video/motion editor (Rust, egui + wgpu) and a headless renderer for
paper-cutout collage scenes. Scenes are JSON files that both the editor and the
`cutout` CLI read and write. Projects (scenes, assets, takes) live in their own
repo, e.g. `humboldt123/reels`; scene paths resolve against the nearest folder
above the scene that has `assets/` and `scripts/`.

One Cargo workspace, three crates: `core` (scene format, keyframes, textures,
CPU and GPU renderers), `cli` (the `cutout` command; no display needed, uses the GPU when there is one)
and `editor` (`cutout-editor`).

**The Mac app.** Download `Cutout.zip` from the
[latest release](https://github.com/humboldt123/editor/releases/latest), or
build it: `mac/build_app.sh --install` puts Cutout in Applications (and points
the `cutout` and `cutout-editor` commands at it). It needs ffmpeg
(`brew install ffmpeg`). When a newer release is out, a green Update button
shows up in the top bar. To release: bump `version` in Cargo.toml, run a build
so Cargo.lock follows, push, then push a tag `v<version>`; GitHub builds it.

**Dropping files in.** Drop videos, photos (HEIC too) or songs from Finder: on
the project browser they start a new project shaped like the first video, on a
timeline row they land there, on the picture a photo goes on top, elsewhere
they line up at the end. Videos come with their sound. `cutout add` does the
same without the editor. A project made this way has `"fit_length": true`: it's
as long as its clips. Drag a clip's edges to trim (the picture shows the frame
you're cutting at), or put the playhead somewhere and press Q (trim start), W
(trim end) or S (split); with the gap button on, later clips close up.

**A year of photos.** `cutout ingest <folder> <project>` copies photos, videos
and sounds into the project's assets/, named by when they were taken
(`2026-07-17_1530_name.jpg`), so sorting by name is sorting by time. The date
comes from the photo's EXIF, the video's creation time, a date in the filename,
or else the modified time (it lists the files it had to guess that way). Times
are US Eastern wherever the computer is. The originals are only read, exact
duplicates are skipped, and running it again adds only what's new. In the Insert
panel, sort by Date and pick a month.

**Cutting to the beat.** Press B along with the music to drop beat markers (saved
in the scene as `markers`); drag them in the ruler, right-click one to delete.
Clips snap to them. Drag a box around clips, or ⌘A for a whole track, then the
three-dots button spreads them: each starts on a marker and lasts to the next.

**Color.** The scene is 8-bit BT.709. HDR (HLG and PQ, as phones record) and
wide-gamut video is converted to it, phone rotation is honored, and exports are
encoded and tagged BT.709. There is no HDR or 10-bit export.

```sh
cargo install --path cli && cargo install --path editor   # puts cutout + cutout-editor in ~/.cargo/bin
cutout check  scene.json
cutout mix    scene.json out.wav          # just the soundtrack, 48 kHz float
cutout still  scene.json 5.9 out.png [--scale 0.5] [--gpu]
cutout render scene.json out.mp4 [--fast] [--from 2 --to 4] [--no-audio] [--cpu] [--hw]
cutout render scene.json out.gif [--width 480] [--fps 12]
cutout add    scene.json a.mov b.heic song.mp3 [--at 12]   # like dropping them in; makes the scene if it isn't there
cutout ingest ~/Pictures/export ~/Documents/Editing/2026 [--dry]   # copy media in, named by date (--dry: only say what it would do)
cutout insert-part scene.json part.json key=value… --at 2.5 [-o out.json]   # what the Insert panel does
cutout effect scene.json <layer-id> pop_in --at 2.5 [-o out.json]
cutout detach-audio scene.json <layer-id> [-o out.json]   # a video's sound onto its own linked audio layer
cutout library scene.json                 # the shelves and parts the Insert panel shows
cutout preview scene-or-component.json [--params k=v …] [--times 0,1,2 | --frames 8] -o sheet.png   # contact sheet
cutout new component "Progress ring"      # scaffold scripts/cutout/components/progress_ring.json
cutout cover <project-dir|cover.json> [-o out.png] [--scale s]   # the project's cover; default renders/cutout/<name>_cover.png
cutout projects [editing-root] [--thumbs] # workspaces and projects under ~/Documents/Editing (--thumbs: render the browser's thumbnails)
cutout-editor [scene.json | project-folder]   # no argument: the project browser
```

**Render speed.** `cutout render` runs as a pipeline: the plan (layout, text
and sticker textures) on one thread, video frames decoded and mipped a few
frames ahead on two more, the frame drawn on the GPU (headless wgpu; `--cpu`
or `CUTOUT_BACKEND=cpu` for the CPU compositor, also the fallback without an
adapter) and RGB written to ffmpeg on another. The CPU path is bit-identical to
`cutout still`; the GPU differs from it by about 0.05 levels on average (the
backend tests hold the two together). The soundtrack mix is cached in
`renders/cache/mix/` by a hash of what it reads (scene minus visual keys, the
files it names, the mixing code), so picture-only re-renders skip it
(`CUTOUT_NO_MIX_CACHE=1` remixes). `--hw` encodes with VideoToolbox instead of
x264 (far less CPU at full size, slightly bigger files for the same look).
`CUTOUT_PROFILE=1` prints ms/frame per stage (plan, decode, texture builds by
layer, comps on the CPU, draw, write, waiting on video).

## Projects and workspaces

The editor's project browser (on launch without a scene, ⌘O, or the folder
button) scans an editing folder, `~/Documents/Editing` by default (click the
path in the browser to change it; kept in `~/Library/Application
Support/cutout/settings.json` with the recent list). Defined in
`core/src/project.rs`.

- A **project** is a folder holding a timeline named after it
  (`subliminal/subliminal.json`), or a `project.json` manifest naming one
  (`{"name", "timeline", "cover", "created"}`, written for projects made in the
  editor; the reels don't need one). It may have `cover.json`, `inserts/` and
  its own `assets/`.
- A **workspace** is a folder whose projects share assets and a library: it has
  `library.json` (top level, or `scripts/cutout/library.json` as the reels repo
  keeps it) or `assets/` + `scripts/`. Its projects are cards in one section;
  "New project…" makes one in `projects/<slug>/` (or the older `scripts/cutout/scenes/<slug>/`, or the workspace
  top when it has no scenes folder): `<slug>.json`, empty `<slug>_words.json`
  with a captions layer bound to the scene's words, `cover.json`, `inserts/`.
- A **standalone** project (a vlog) has its own `assets/` and `library.json`:
  it is its own asset root (`scene::find_root` stops at a folder with `assets/`
  and `scripts/`, `library.json` or `project.json`) and its library wins over any
  workspace around it. Projects not in a workspace are grouped by their folder
  (`vlogs/`). "New standalone project…" makes `assets/{footage,images,backdrops,sfx,music}`,
  `parts/`, a library with those shelves, the timeline and a cover.
- Templates: vertical reel 1080×1920, horizontal video 1920×1080, square; 30 fps.
- The scan goes six folders deep and skips hidden folders, `renders`, `takes`,
  `assets`, `inserts`, `parts`, `components`, `node_modules`.

**Covers.** Every card shows the project's cover: `cover.json` rendered small on
the CPU off the UI thread and cached in `<root>/renders/cache/covers/<slug>_<hash>.png`,
the hash covering cover.json and the mtimes of every file it names (so editing
an image it uses re-renders it); without a cover, the timeline's middle frame.
In the editor, the **Timeline | Cover** tabs in the toolbar switch the stage to
the cover, a one-frame scene edited with the same tools (layers, inspector,
Insert panel, components; made from a title template if missing). Over it the
stage shades what Instagram's profile grid crops away (3:4, 1080×1440 centered)
and dashes the feed's 4:5; wide covers get YouTube's duration-badge corner. The
menu next to the tabs has **Cover from frame** (the timeline's layers on screen
at the playhead, retimed so the cover's frame is that frame, keys kept;
undoable) and **Export cover…** (full-size PNG at
`renders/cutout/<name>_cover.png`, next to the video; Export does the same in
the Cover tab). `cutout-editor path/to/cover.json` opens straight into the tab.

## Scene format

Canvas, fps, duration, background; scene `audio` and caption `words` refs (each
with an offset); layers bottom to top: `image`, `solid`, `text` (with chip/card/
torn-strip boxes and `{value}` counters) and `baked` (a PNG folder or a video
file, decoded on demand; see below). Every layer has
keyframed position, scale, rotation, anchor, opacity and z, `in`/`out`, a
timeline `track` and optional `group`, sticker outline, drop shadow, `wobble`
and `shake`, and a `grade` (brightness, contrast, saturation, tint toward
`tint_color`, all keyframeable, applied at draw time). `transform.yaw` and
`transform.pitch` (degrees) turn a layer in 3D about its anchor, seen in
perspective (kit.py `card_quad`; layer `perspective` = focal length, default
2200; `edge_shade`, default 0.3, darkens it by |sin yaw| edge-on), so card
flips need no baked frames; the shadow follows the turned card. Image layers
take `marks`: highlighter sweeps (`{"boxes": [[x, y, w, h], ...], "progress":
0..1 track, "color", "seed"}`, boxes in source px, kit.py `highlight`). The
band jitter and blur are sized for the scale the image is shown at: a keyed
scale at its largest key, an expression scale at its value, times `scale_xy`
and the parents' scale.
Layers also take a `blend` mode (`normal multiply add screen difference`, the
same premultiplied maths in both compositors) and a `glow` (`{color, radius, alpha}`: the layer's alpha blurred
by `radius` layer px, tinted, drawn behind it; `alpha` is keyframeable and may
exceed 1 for a hotter halo). Shadow `dx`, `dy` and `alpha` are keyframeable.
`transform.scale` is a number or `[sx, sy]`; non-uniform scale is stored as
`scale_xy` (a keyframeable stretch multiplied with `scale`, applied before the
3D turn).

`shape` layers (`core/src/shape.rs`) are vector paths rasterized with
tiny-skia: `path` is `rect` (`size`, `radius`), `ellipse` (`size`), `line`,
`polyline`, `polygon`, `quad_bezier` (p0 then control/end pairs) or `cubic`
(p0 then control/control/end triples, `closed` optional); `points` are layer px,
each its own track so single points can be keyed (brows, needles); `fill`,
`stroke` + `stroke_width`, `cap` (`butt round square`), `join` (`miter round
bevel`), `trim` (0..1 draw-on of the stroke, keyframeable) and `blur` (feather).
Rect/ellipse strokes sit inside the box like PIL's outline. `fill` (on shapes,
and on solids, where it replaces `color`) is `[r,g,b,a]`,
`{"linear": {"from", "to", "stops": [[pos, [r,g,b,a]], ...]}}` or
`{"radial": {"center", "radius" (px or [rx, ry]), "stops"}}`, with `"invert":
true` to read the stops back to front (a spotlight's hole):

```json
{"id": "tick", "type": "shape", "path": "polyline", "points": [[0,50],[35,85],[100,0]],
 "stroke": [60,170,90,255], "stroke_width": 14, "cap": "round", "trim": [{"t":1,"v":0},{"t":1.4,"v":1}],
 "glow": {"color": [255,220,120], "radius": 12, "alpha": 1.5}, "blend": "screen"}
```

Video (`baked`) layers play at `speed` (source time = `start` + (t − in) × speed)
and can cut a take: `clips: [[s, e], …]` are pieces of the one source laid back
to back (`[s, e, lo, hi]` also holds the picture inside [lo, hi]), `hold: [lo,
hi]` clamps the picture for the whole layer, and `edge: clamp | reflect` fills
what a zoom or drop exposes with smeared or mirrored video. Video files are
decoded on demand (a long-lived ffmpeg per source streaming raw RGBA from a
seek point, plus a 512 MB in-memory frame cache), so nothing is written to
disk; PNG-folder layers read their frames as before. A `comp` layer draws another scene
(`path`, `start`, `speed` — keyframe it to remap time — `loop`, `edge`) with
its own camera, grain and background, then this layer's transform and look;
a scene that includes itself is refused. `Layer::source_time`/`source_spans`
(core/src/media.rs) map scene time through speed and cuts for audio.

```json
{"id": "face", "type": "baked", "path": "takes/indra/selects.mp4", "fps": 30,
 "clips": [[5.82, 9.19], [9.9233, 13.6033]], "edge": "reflect", "transform": {"position": [540, 900], "scale": 1.16}}
{"id": "insert", "type": "comp", "path": "projects/subliminal/inserts/parts_subliminal_teacher.json", "speed": 1.25}
```

Scene camera zoom/focus/shake, grain and vignette. Eases: `linear
hold in out inout smooth back` or `{"bezier": [x1, y1, x2, y2]}`; a key's ease
shapes the move leaving it. Defined in `core/src/scene.rs` and `core/src/anim.rs`.

Text `size` is a track like any other: keys or an expression grow a title in
one layer (it is re-rastered at each whole px size and each size cached, as PIL
re-renders it; a fixed size is used exactly). Text extras: `wrap` (px, greedy word wrap), `reveal` (keyframed count of
characters shown; the fraction fades the next one in), `caret`
(`{blink_hz, color, blink_typing, hide_done}`), `marks` (highlighter swept
behind characters `[a, b)`: `{range, progress, color}`; `range` may be
`["p.a", "p.b"]`, `"[p.a, p.a + 4]"` or a list param `"p.range"`) and `tail` (speech
`wedge` or thought `dots` toward `to`, px from the box's top-left, with a
keyframed `progress`; `from` is the box corner `to` and `root` are measured
from, `top_left` by default, so a `bottom_right` tail stays at the corner
however long the text gets), drawn in the box's fill and outline:

```json
{"type": "text", "text": "MUST NOT DO THAT", "font": "mono", "wrap": 760, "box": {"fill": [252,250,244,255], "radius": 34, "pad": [60,40]},
 "reveal": [{"t": 1, "v": 0}, {"t": 2, "v": 16}], "caret": {}, "marks": [{"range": [5, 11], "progress": [{"t": 2.2, "v": 0}, {"t": 2.6, "v": 1}]}],
 "tail": {"to": [545, 455], "kind": "wedge", "progress": [{"t": 0.5, "v": 0}, {"t": 0.85, "v": 1}]}}
```

`captions` layers are draft_reel.py's word-by-word captions in one clip:
lines of up to `max_chars` (22) characters, broken after . ? !, growing a word
at a time; a new line rises `rise_px` and fades in over `fade_line` s, each
added word fades in over `fade_word` s; `clears` are times the line goes away
and `breaks` times a new line must start (the first word at or after each
begins one, quotes paired within the run, as the Python reels caption each row
on its own).
For conversations, a word can carry `"speaker"` (e.g. `{"w": " Okay", "s": 5.1, "e": 5.4, "speaker": "her"}`):
a change of speaker always starts a new line, and the layer's `speakers` map colours each line by
who says it (`"speakers": {"vish": [255, 214, 64, 255], "her": [255, 150, 200, 255]}`); words with no
speaker, or one not in the map, use `color`.
`words` is `"scene"` (the scene's words; in the editor, live as you edit them)
or `{path, offset}`. The box is centered on the layer position (draft_reel:
`[540, 1580]`); font, size, colors, outline, radius and `pad` [l, t, r, b] are
fields too.

```json
{"id": "captions", "type": "captions", "words": "scene", "clears": [12.4, 31.0], "transform": {"position": [540, 1580]}}
```

`cutout render` muxes the scene audio (offset, `--from/--to`, 0.6 s fade-out).

**Soundtrack mix** (`core/src/mix.rs`, a port of the reels repo's
`music_mix.py` + `draft_reel.py`): any of these optional fields makes render,
`cutout mix` and editor playback use the full mix instead (AAC 256k):

```json
"sounds": [{"path": "assets/audio/sfx/thud.wav", "t": 8.88, "gain_db": -15, "align_peak": true}],
"music": {"path": "assets/audio/Sm2ground_loop.mp3", "offset": 1.25, "speed": 1.0, "gain_db": [{"t": 8.85, "v": 0}, {"t": 8.95, "v": 2}],
          "swell": {"t": 73.25, "ramp": 0.8, "target_db": -15.3}, "duck": {"snr_db": 12.4, "pocket": [[550, -2.5, 1.0]], "spans": [[0, 9.9]]}},
"vo": {"highpass": 80, "normalize": {"rms_db": -18, "loudnorm": {"I": -14, "TP": -1.5, "LRA": 7, "sfx": true}}},
"master": {"limiter_db": -2.1, "limiter": {"mode": "true_peak", "lookahead_ms": 2, "release_ms": 80}, "bitrate": "256k"}
```

- `sounds`: peak-normalized to `gain_db` (`"norm": "none"` for plain gain),
  `align_peak` puts the loudest sample on `t`, `length` cuts, 20 ms fades.
- `music`: `offset` is file seconds at scene 0, `speed` tape speed (pitch
  follows), `gain_db` a keyframed level (lifts, mutes; "Music dB" row under
  the camera), `fade_in`/`fade_out` (`curve` cosine|linear), `loop`,
  `stereo` (mid/side: 45 Hz high-pass, mono below 350 Hz, width, Haas).
  `duck`: speech-band envelope of voice+SFX (only inside `spans` if given)
  dips the music `depth_db` and blends in the `pocket` EQ; `snr_db` sets the
  music's base level that far under the speech (with no voice yet, a nominal
  `draft_vo_db` fills the spans). `swell` brings the outro up to `target_db`.
  The duck's `key` is `"vo+sfx"` (music_mix.py) or `"vo"` (sfx_mix.py),
  `bandpass` (default on) listens through 130-4200 Hz, and it ramps from
  `threshold_db` (-40; sfx_mix.py used -42) to full over `range_db` (18).
- Voice bus = scene `audio` + every video layer with `"audio": {"gain_db": 0, "fade": 0.012}`
  (the clip's own sound from in to out, following `start`, `speed` and
  `clips` like the picture, with `fade` at every cut, or `fade_in`/`fade_out`
  apart; comps are silent for now). Clip times are found by timestamp: a
  source whose audio timestamps jump (a concatenated take with short AAC
  packets that still decode to 1024 samples) is probed once with ffprobe and
  a cut at `s` starts where ffmpeg's `atrim`/`-ss` would, so clips hold the
  plain cut times. `vo` high-passes and levels it: a static gain (`rms_db` of
  the non-silent samples, or `lufs`), then optionally `loudnorm`, a port of
  ffmpeg's one-pass dynamic `loudnorm` (`core/src/loudnorm.rs`: the 3 s
  short-term gain ride with its Gaussian smoothing and look-ahead true-peak
  limiter, run at 192 kHz like ffmpeg; 1 s levels within 0.1 dB of ffmpeg's).
  It measures the bus as mono when it is (a mono take), runs to the end of the
  last voice clip, and with `"sfx": true` takes the sound effects too (draft_reel
  put them in before loudnorm; edit.py + sfx_mix.py after).
- **Audio layers** (`"type": "audio"`): a sound file as a clip on the timeline,
  placed like a video (`in`/`out`, `start`, `speed`, `clips`, `loop`: the
  same time mapping, so cuts and trims follow the source), with `gain_db`
  (keyframeable), `fade_in`/`fade_out` from its in and to its out, `cut_fade`
  (a number or `[in, out]`, default 0.012 s, at every piece edge, like a
  video's `audio.fade`) and a `bus`: `"vo"` (default; mixed with the voice
  bus, so levelled with the take and part of the duck key), `"sfx"` (with the
  `sounds`, in stereo: after the voice levelling, through `loudnorm` with
  `"sfx": true`, in the duck key unless it is `"vo"`) or `"music"` (next to
  the bed, dipped with the bed's duck depth when `music.duck` is set; its own
  level otherwise). Hidden audio layers are muted. Nothing is drawn.
- **Detached audio and links**: `cutout detach-audio` (or the editor's Detach
  audio) turns a video layer's own sound into an audio layer with the same
  path, `start`, `speed`, `clips`, `loop`, in/out, gain and cut fades, on the
  voice bus, right after the video in `layers` and on a new track just under
  it; the video keeps its `audio` settings with `"mute": true`. The mix is
  unchanged (same samples, same order). A video whose audio was off or muted
  gives a hidden (muted) audio layer. Layers that share a `link` id move,
  trim, split and delete together in the editor; `cutout check` warns about a
  link with only one clip. `"mute": true` on any video's `audio` silences it
  but keeps the settings.

```json
{"id": "face", "type": "baked", "path": "takes/indra/selects.mp4", "clips": [[5.82, 9.19], [9.92, 13.6]], "audio": {"mute": true}, "link": "face"},
{"id": "face_audio", "type": "audio", "path": "takes/indra/selects.mp4", "clips": [[5.82, 9.19], [9.92, 13.6]], "bus": "vo", "link": "face"},
{"id": "whoosh", "type": "audio", "path": "assets/audio/sfx/whoosh.wav", "bus": "sfx", "in": 3.2, "out": 4.1,
 "gain_db": [{"t": 3.2, "v": -12}, {"t": 4.0, "v": -30}], "fade_out": 0.2}
```

- `bed`: room tone looped at `rms_db`. `master`: limiter at `limiter_db`;
  `limiter.mode` `true_peak` (music_mix.py: 2x-oversampled, Hann attack over
  `lookahead_ms`, `release_ms`) or `sample_peak` (sfx_mix.py: running max of
  sample peaks over `lookahead_ms`, one-pole `attack_ms`/`release_ms`);
  `limiter.ceiling_db` overrides `limiter_db`.
`cutout check` flags missing files, duplicate ids, keys outside the scene,
straight quotes, text in the bottom 20%, shapes with the wrong number of
points or nothing to draw, and broken gradients. It also checks effect names
and parameters, expression syntax (with a caret under the problem), matte and
parent cycles, missing matte/parent/path layers, component params (unknown
keys, wrong types), and shader code (WGSL compile errors with line numbers in
your code, and whether a GPU adapter exists to run it).

## Effects, masks and expressions

Everything below works the same on the CPU (`cutout`) and the GPU (editor)
backend: effects, masks, mattes, groups, adjustment layers and shaders all
produce ordinary textures, so the two draw the same pixels
(`core/tests/backends.rs` checks every effect, max difference 1 level).
Unknown fields and `notes` on scenes and layers are kept through load/save.

### Effects

Any layer can have an `effects` stack, applied in order to its picture
(after the grade, before the sticker/shadow/glow are drawn). Every numeric
parameter is a track: a number, keys or an expression. Every effect also takes
`mix` (0..1, or a per-pixel expression of `x, y, w, h, u, v`) and
`"enabled": false`. A scene's `post` list runs the same effects on the whole
frame (beat hits, CRT grades, dither on everything).

```json
"effects": [
  {"type": "blur", "radius": [{"t": 0, "v": 0}, {"t": 0.3, "v": 12}]},
  {"type": "chromatic", "r": [6, 0], "b": [-6, 0]},
  {"type": "gradient_map", "stops": [[0, [0,0,0,255]], [0.5, [255,70,0,255]], [1, [255,252,238,255]]], "mix": "1 - v"}
],
"post": [{"type": "radial_blur", "amount": "0.1*(1-clamp(t/0.18,0,1))^2", "steps": 6}]
```

| effect | parameters |
|---|---|
| `blur` | `radius` (sigma px), `edge` |
| `directional_blur` | `angle`, `length` px, `steps`, `edge` |
| `radial_blur` | `center` [0..1], `amount` (0.1 = 10% zoom of the farthest sample), `steps`, `edge` |
| `spin_blur` | `center`, `angle`, `steps`, `edge` |
| `chromatic` | `r`, `g`, `b` offsets px, `mode` directional/radial, `center`, `edge` |
| `displace` | noise displacement: `amp` px, `scale`, `speed`, `octaves`, `seed`, `edge` |
| `hue_shift` | `hue` degrees, `saturation`, `lightness` |
| `posterize` | `levels` |
| `dither` | `mode` alpha (Bayer coverage, draft_reel `dithered()`) / color, `px` cell size, `keep`, `levels` |
| `pixelate` | `size` px |
| `threshold` | `level`, `softness`, `low` and `high` colors |
| `invert` | `channel` (rgb, r, g, b, a) |
| `levels` | `in_black`, `in_white`, `gamma`, `out_black`, `out_white`, `channel` |
| `curves` | `points` per `channel` |
| `gradient_map` | `stops` (luma to color) |
| `bloom` | `threshold`, `radius`, `intensity` (kit.py `bloom_glow`) |
| `noise` | grain: `amount`, `size`, `speed`, `mono`, `seed` |
| `vignette` | `amount`, `wx`, `wy`, `power`, `scale`, `min`, `max`, `coords` center/linspace, `color` |
| `color_key` | `color`, `tolerance`, `softness`, `dilate` px (grow the hole), `blur` px |
| `luma_key` | `threshold`, `softness`, `invert` |
| `fill` | `color` (keeps alpha) |
| `scanlines` | `period`, `depth` |
| `glitch` | slice offsets: `amount` px, `slices`, `height` px, `invert`, `split` px, `seed` |
| `morph` | `radius` px (positive dilates the alpha, negative erodes) |
| `expr` | per-pixel expressions `r`, `g`, `b`, `a` of `x y u v w h r g b a t` |
| `shader` | WGSL `code` (see Shaders), `p0`..`p15`, `c0`..`c3`, `edge` |

`edge` is how samples off the picture read: `transparent`, `clamp`, `wrap` or
`mirror`. The editor's Effects section lists the exact parameters with
tooltips (`cutout_core::fx::EFFECTS` is the registry).

kit.py equivalents: `beat_hit` = `radial_blur` (steps 6) + `chromatic`
(`r`=[k,0], `b`=[-k,0], edge clamp); `crt_grade`'s vignette = `vignette`
amount 0.58, wx 1, wy 1, power 2, min 0.14, coords linspace; the backdrop
vignette = amount 0.28, wx 0.6, wy 0.5, coords linspace.

### Masks and track mattes

```json
"mask": [{"shape": "ellipse", "size": [400, 300], "position": [40, 20], "feather": 24, "invert": false, "mode": "add"},
         {"shape": "rect", "size": [80, 300], "radius": 12, "mode": "subtract", "opacity": 0.8}],
"matte": {"layer": "title", "mode": "alpha"}
```

A mask is any shape (`"shape": "rect"|"ellipse"` with `size`/`radius`, or a
full shape object with `path` and `points`) in layer px, with `position`,
`anchor`, `scale`, `rotation`, `feather` and `opacity` tracks, `invert`, and
`mode` add/subtract/intersect. `opacity` is how strongly the shape counts:
an inverted mask at opacity 0 cuts nothing (the whole layer shows), at 1 a
full hole; an inverted matte whose layer draws nothing shows everything too. A track matte shows the layer through another
layer's `alpha`, `alpha_inverted`, `luma` or `luma_inverted`; the matte layer
itself is hidden unless the matte says `"show": true`. Masks and mattes on a
comp or group clip everything inside it.

### Expressions

Any numeric track (transform, shape points, size, stroke width, trim, effect
parameters, fills and colors) can be an expression string instead of a number:

```json
"rotation": "sin(t*3)*4",
"position": "[540 + 200*t, 960 - 0.5*980*t^2]",
"position": [540, "960 + 20*sin(lt*2)"],
"scale": "value * (1 + 0.2*bounce(prog(t, 1, 1.5)))"
```

A vector track takes one string `"[x, y]"` or a list mixing numbers and
strings. `value` is the keyed value (keys and an expression together:
`{"keys": [...], "expr": "value + wiggle(3, 8)"}`).

- Variables: `t` (scene time), `lt` (time since the layer's in), `dur`,
  `scene_dur`, `fps`, `frame`, `value`, `copy` (repeater copy index) with `i`,
  `n`, `u` (index, count, i/(n-1) for repeaters and shape points), `p.<key>`
  (component params), and in the `expr` effect `x y u v w h r g b a`.
- Operators: `?:`, `|| &&`, comparisons, `+ - * / %`, unary `- !`, `^`.
- Functions: `sin cos tan asin acos atan atan2 abs min max clamp lerp/mix floor
  ceil round fract sqrt exp log/ln log2 log10 pow sign hypot smoothstep step mod
  deg rad`, eases `ease_in ease_out ease_inout smooth back(x, c) elastic bounce`,
  `prog(t, a, b)` (0..1 between two times), `linear(x, a, b, c, d)` (remap),
  `noise(x, [y, z])`, `fbm(x, …)`, `rand(seed…)` (stable 0..1),
  `wiggle(freq, amp, [seed, octaves])`, `nprand(seed, k)` (the k-th value of
  numpy's `default_rng(seed).random()`, bit-exact for any k: PCG64 jump-ahead),
  `npnormal(seed, k, [mu, sigma])` (the k-th of `default_rng(seed).normal(mu,
  sigma)`, numpy's ziggurat bit-exact; draws are generated in order and kept
  per seed, up to 2^25), `sample(...)`.
- Vectors: `"[a, b]"`, and ternaries choosing between them (`"p.on ? [255, 0,
  0, 255] : [0, 0, 0, 255]"`, nested, a scalar branch fills every component).
- Text placeholders: `"text": "{floor(lerp(0, 100, ease_out(lt/2))):03}%"`,
  `"{x:.1}"` for one decimal, `"{100*t:,}"` thousands.

Eases on keys: `linear hold in out inout smooth back elastic bounce in_cubic
out_cubic inout_cubic in_expo out_expo`, `{"back": 2.2}` (overshoot c),
`{"steps": 6}`, `{"bezier": [x1, y1, x2, y2]}` (`cubic_bezier` too).

### Repeaters, parents, groups, adjustment layers

```json
"repeat": {"count": 12, "offset": {"position": [40, 0], "rotation": 5, "scale": 0.95, "opacity": 0.9, "time": 0.05}, "reverse": false}
```

Copies add `offset` per copy (copy k gets k times it); every expression on
the layer sees `copy`, `i`, `n`, so `"position": "[100 + copy*42, 900 + 0.5*900*max(t - rand(copy), 0)^2]"`
drops a wall of bricks. `count` is a track.

`"parent": "<id>"` rides on another layer's transform (position relative to
the parent's anchor, rotation and scale with it, opacity multiplied). A
`group` layer (`size`, optional `unit`, alias `isolate`) is a handle for
children, which sit in the group's own px: (0, 0) is its top-left corner
and `size` its far corner, wherever its anchor is (scene format v2; files
that say `"version": 1` keep measuring children from the group's anchor,
and `"origin": "corner"|"anchor"` on a group picks either). With `"unit":
true` its children render together into one picture that gets the group's
sticker, shadow, glow, effects, mask and blend once, and add/screen blends
inside mix only with each other (comps always do); the picture is drawn at
the size it's shown (1/8 steps), so the sticker rim and its edge noise keep
their proportion when the group is scaled down or up.

An `adjustment` layer has no picture of its own: its `effects` (and `mask`,
`matte`, `opacity`, `blend`, in/out) apply to everything composited below it
in its scene or comp. Text-shaped invert:
`{"type": "adjustment", "effects": [{"type": "invert"}, {"type": "hue_shift", "hue": 40}], "matte": {"layer": "word", "mode": "alpha"}}`.

`follow` puts a layer on a path (it replaces the position):
`"follow": {"path": "orbit", "progress": "t/3", "orient": true, "loop": true}`
where `path` is a shape layer id (its outline in canvas px, through its
transform and parents) or a canvas-px polyline `[[x, y], …]` (`closed` to
loop back), `progress` is 0..1 of the length and `orient` turns the layer
along the path.

### Layer extras

- `sampling: "nearest"`: crisp scaled pixel art.
- `radius` on image, baked and comp layers: rounded corners before the sticker/shadow.
- `grade_before_sticker: true`: the grade leaves the white outline white.
- `sticker: [{"width": 8}, {"width": 16, "color": [20, 20, 20]}]` (or
  `"outer": {...}`): a double outline.
- `shake: [{"t": 1, "amp": 8, "dur": 0.4, "mode": "random", "seed": 3, "fps": 30, "decay": true}]`:
  numpy-uniform jitter per frame (`np.random.default_rng(frame + seed).uniform(-a, a, 2)`),
  also on the camera.
- Text: `"reveal_mode": "pop"` (characters pop in with a scale overshoot
  instead of fading; `reveal` counts characters), `"caret": {"delay": 0.4}`,
  `"stroke": {"width": 4, "color": [20, 20, 20, 255]}` (a true outline).
  Text and stickered layers that scale up past 1 re-rasterize at their shown
  size (in 1/8 steps up to 6x), so they stay sharp.
- Image flipbooks: `"frames": "walk_*.png"` (sorted glob) or a list of files, or
  `"sheet": {"cols": 4, "rows": 2, "count": 7}` on `path`; `"frame": "t*12"`
  (keys or expression, wraps) or `frame_fps` (default 12).
- Image tiles: `"tile": {"size": [1080, 400], "repeat": "both"|"x"|"y", "offset": "[t*60, 0]", "scale": 0.5}`.

### Shapes

- `stroke_width`, `size` (rect/ellipse) and `fill` colors are tracks; `fill`
  also takes `"p.color"` or an expression `"[200, 90 + copy*20, 70, 255]"`.
- Point expressions see `i`, `n`, `u` = i/(n-1):
  `"points": ["[u*240, 40 + 20*sin(u*12 - t*4)]", …]` makes a travelling wave.
- numpy grain as a fill: `{"nprand": {"seed": 7, "grid": [270, 480], "scale": 4}}`
  (cell (c, r) of the `grid` [cols, rows] is `default_rng(seed).random((rows,
  cols))[r, c]`, read through `stops`, one cell per `scale` layer px) and
  `{"npnormal": {…, "mean": 0.5, "sigma": 0.15}}` (`rng.normal(size=(rows,
  cols))`, at `mean + sigma*z` along the stops); `fps` draws a new field
  (seed + frame) every frame.
- Procedural fills: `{"noise": {"scale": 40, "octaves": 3, "speed": 0.5, "stops": […]}}`,
  `{"checker": {"size": 20, "a": […], "b": […]}}`,
  `{"stripes": {"width": 14, "angle": 30, "a": […], "b": […], "speed": 0}}`.
- `"dash": [12, 8]` with `"dash_offset": "t*40"` (marching ants).
- Boolean ops on the fill:
  `"ops": [{"op": "subtract", "path": "ellipse", "size": [50, 50], "offset": [30, 30]}]`
  (`union`, `subtract`, `intersect`, `xor`; each op is a shape, applied in order;
  the stroke follows the base path).
- Blends: `normal multiply screen add difference lighten darken overlay`.

### Shaders

A `shader` layer or a `shader` effect runs your WGSL. Write one function:

```wgsl
fn shade(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> {   // returns straight RGBA
  let c = input(uv);                                      // effect: the layer's picture
  return vec4(c.rgb * (0.5 + 0.5 * noise(px / 40.0 + vec2(u.time, 0.0))), c.a);
}
```

`uv` is 0..1 over the layer, `px` layer pixels. Available: `u.resolution`,
`u.time` (scene time), `u.lt` (layer time), `param(i)` (i < 16) and
`u.colors[i]` (i < 4, straight 0..1), `input(uv)`, `input_px(px)`, `hash(p)`
and `noise(p)`. A layer takes `"size"`, `"params": [1.0, "sin(t)", …]` and
`"colors": [[255, 200, 60, 255], …]`; the effect takes `p0`..`p15` and
`c0`..`c3`. `code` is inline or a path to a `.wgsl` file. Both backends
render shaders on the GPU (the CLI through a headless device); `cutout check`
fails with a clear message when there is no adapter, and compile errors show
with line numbers in `cutout check` and under the code in the inspector.

## Library and parts

The editor's Insert panel reads a project's `library.json`, the nearest one
walking up from the scene's folder to the project root (the reels repo keeps
it in `scripts/cutout/`; a game-video or vlog project brings its own).
`core/src/library.rs`:

```json
{"shelves": [{"name": "Backdrops", "icon": "mountains", "dir": "assets/backdrops", "kinds": ["image"], "insert": "fullframe"},
             {"name": "Sound effects", "icon": "speaker-high", "dir": "assets/audio/sfx", "kinds": ["audio"], "insert": "sound"}],
 "parts": [{"name": "Reel parts", "dir": "scripts/cutout/parts"}]}
```

A shelf is a folder (`recursive` optional) of `image`, `video` or `audio`
files and what a click does: `fullframe` covers the canvas, `fit` centers it
at about 60% of the height, `sprite` puts it at about 35% next to the
selection with the sticker edge (if it has transparency) and shadow; videos
become video layers the same way; `sound` adds a `sounds` event at the
playhead; `music` sets the scene's `music` (or swaps `audio` when a scene
still plays its music through it). Without a library every folder under
`assets/` that holds media is a shelf. `icon` names a Phosphor icon (a
lowercase-dashed name from `insert.rs`'s list).

A part (`core/src/parts.rs`) is a JSON template:

```json
{"name": "Stamp", "icon": "stamp", "description": "A rubber stamp slammed on",
 "params": [{"key": "text", "type": "text", "default": "BANNED"},
            {"key": "ink", "type": "choice", "default": "red", "choices": [{"value": "red", "set": {"rgb": [214, 52, 40, 255]}}, "green"]}],
 "layers": [{"id": "stamp", "type": "text", "text": "{{text}}", "color": "{{rgb}}", "out": "{{hold+0.3}}", ...}],
 "sounds": [{"path": "assets/audio/sfx/thud.wav", "t": 0.18, "gain_db": -15}]}
```

Param types: `text` (`multiline`), `choice` (a choice's `set` fills other
variables and params, so picking Meta names the chip “Llama 3”), `image`
(`dir` to pick from), `color`, `number`. A string that is exactly
`"{{expr}}"` becomes the value itself (a number, an array); inside longer
text it is spliced in. `expr` is a key, `key.len` (characters) or
`boxes:key` (highlight boxes stored for that image in a `*highlights.json`
beside it), then any `+ - * /` number steps. Layer directives: `when` /
`unless` (keep the layer if a value is / isn't set) and `fit: {w, h}` (scale
an image or video into that box; every scale key is multiplied and sticker
widths are screen px). Times start at 0; inserting shifts them to the
playhead, gives each layer a fresh id and its own new track above the
selection, and groups several in a folder named after the part.

Every project also has the built-in parts (`core/parts/`, also by name:
`cutout insert-part scene.json Window content=assets/images/a.jpg`):

- **Window:** a picture or video in a window with a title bar, in two styles, the
  window shaped like what's in it. It opens by itself; the effects Close,
  Minimize and Maximize (to the full canvas) animate it from the playhead. Its
  component is copied to the project's `components/window.json`. A video in it is silent.
- **Finish:** one adjustment layer over the whole scene with grain, vignette,
  scanlines and a slight color shift; its opacity is the strength. Like any
  adjustment layer it's drawn on the CPU, so exports take a few times longer.

Effect presets (`core/src/effects.rs`): close, minimize, maximize, flash red, drain to grey, punch in,
pop in, drop in, slide in from left/right, fade in/out, shake, wobble idle,
typewriter, flip in and highlight sweep. Each adds keys from the playhead,
sampling the layer's own values at the ends of its window so the animation
before and after carries on (keys of that property inside the window are
replaced).

## Making components

A component is a scene with `params`. Put it in the project's
`scripts/cutout/components/` folder (`cutout new component <name>` starts
one there); the Insert panel lists that folder (or the `components` folders
in library.json) with the parts and inserts a component as a comp layer.

```json
"params": [{"key": "value", "label": "Value", "type": "number", "default": 75, "min": 0, "max": 100},
           {"key": "color", "type": "color", "default": [214, 52, 40, 255]}]
```

Types: `number`, `text`, `color`, `image`, `choice` (with `choices`), `bool`,
`list` (a JSON array: mark `boxes`, shape `points`, gradient `stops`, a text
highlight `range`, used whole as `"p.boxes"`). Defaults may be arrays too
(number keys, a color, a text's lines). `cutout check` checks every default
against its type and every instance value. Inside the component, every
expression (layers, camera, effects, post) reads `p.value`; any string field
can splice `"{{p.label}}"`; a color field can be just `"p.color"` (colors
everywhere take `[r, g, b]`, `[r, g, b, a]` or `"#rrggbb"`); a bool put where
a number goes is 1/0 (`"opacity": "p.show"`); sticker `width`, `rough` and
`seed` take a number or an expression of the params (read when the instance
is made). An instance sets them
on its comp layer, each a constant, keys or an expression:

```json
{"id": "ring", "type": "comp", "path": "scripts/cutout/components/progress_ring.json",
 "params": {"value": [{"t": 0, "v": 0}, {"t": 2.5, "v": 100, "ease": "out"}], "label": "loaded"},
 "transform": {"position": [540, 700]}}
```

An `image` param with `"video": true` takes a video too: an `image` layer whose
path turns out to be a video plays it, looping. A component that declares number
params named `<image key>_w` / `_h` or `canvas_w` / `canvas_h` is given the size
of that picture and of the scene it's in, and its own `width`, `height` and
corner `radius` may be expressions of its params (see `core/parts/components/window.json`).

Unset params use their defaults; instances with different values cache
separately. A component without a `background` is transparent. In the editor
the comp's inspector shows a control per param (sliders with key buttons,
color pickers, image pickers from the param's `dir`). A part file can also be
just a reference, `{"name": "Ring", "component": "scripts/cutout/components/progress_ring.json", "params": {"value": 30}}`.
A component file loads on its own with its param defaults (`cutout check`,
`cutout preview`, the editor). Check the look with `cutout preview
component.json --params value=40 --params 'color=[40, 120, 220, 255] label="two words"' --frames 8 -o /tmp/sheet.png`
(pairs split at spaces outside quotes and brackets; values are JSON when they parse).

Googly eye (the pupil rattles around; `wobble` scales it):

```json
{"width": 200, "height": 200, "duration": 2,
 "params": [{"key": "pupil", "label": "Pupil color", "type": "color", "default": [20, 20, 24, 255]},
            {"key": "wobble", "label": "Wobble", "type": "number", "default": 1, "min": 0, "max": 3}],
 "layers": [
  {"id": "white", "type": "shape", "path": "ellipse", "size": [180, 180], "fill": [250, 248, 240, 255],
   "stroke": [20, 20, 24, 255], "stroke_width": 6, "transform": {"position": [100, 100], "anchor": [0.5, 0.5]}},
  {"id": "pupil", "type": "shape", "path": "ellipse", "size": [80, 80], "fill": "p.pupil",
   "transform": {"anchor": [0.5, 0.5], "position": "[100 + 34*p.wobble*noise(t*3, 1), 110 + 30*p.wobble*noise(t*3, 7)]"}},
  {"id": "glint", "type": "shape", "path": "ellipse", "size": [18, 18], "fill": [255, 255, 255, 230], "parent": "pupil",
   "transform": {"position": [-14, -14], "anchor": [0.5, 0.5]}}]}
```

Progress ring with a counter (`value` 0..100, `color`, `label`):

```json
{"width": 300, "height": 300, "duration": 3,
 "params": [{"key": "value", "label": "Value", "type": "number", "default": 75, "min": 0, "max": 100},
            {"key": "color", "label": "Color", "type": "color", "default": [214, 52, 40, 255]},
            {"key": "label", "label": "Label", "type": "text", "default": "done"}],
 "layers": [
  {"id": "track", "type": "shape", "path": "ellipse", "size": [240, 240], "fill": null,
   "stroke": [0, 0, 0, 40], "stroke_width": 22, "transform": {"position": [150, 150], "anchor": [0.5, 0.5]}},
  {"id": "arc", "type": "shape", "path": "ellipse", "size": [240, 240], "fill": null, "stroke": "p.color",
   "stroke_width": 22, "cap": "round", "trim": "clamp(p.value, 0, 100)/100",
   "transform": {"position": [150, 150], "anchor": [0.5, 0.5], "rotation": -90}},
  {"id": "count", "type": "text", "text": "{round(p.value)}%", "size": 72, "color": [24, 22, 20, 255],
   "transform": {"position": [150, 140], "anchor": [0.5, 0.5]}},
  {"id": "label", "type": "text", "text": "{{p.label}}", "font": "mono", "size": 26, "color": [90, 86, 80, 255],
   "transform": {"position": [150, 198], "anchor": [0.5, 0.5]}}]}
```

Procedural flame (a shader; `height` and the tip `color`):

```json
{"width": 240, "height": 360, "duration": 2,
 "params": [{"key": "height", "label": "Height", "type": "number", "default": 1, "min": 0.3, "max": 1.5},
            {"key": "color", "label": "Tip color", "type": "color", "default": [255, 210, 80, 255]}],
 "layers": [
  {"id": "fire", "type": "shader", "size": [240, 360], "params": ["p.height"], "colors": ["p.color", [200, 30, 0, 255]],
   "transform": {"position": [120, 180], "anchor": [0.5, 0.5]},
   "code": "fn shade(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> {\n  let y = (1.0 - uv.y) / param(0);\n  let n = noise(vec2(uv.x * 5.0, y * 3.0 - u.time * 4.0));\n  let half = 0.32 * (1.0 - y) * (0.7 + 0.6 * n);\n  let a = smoothstep(half, half - 0.06, abs(uv.x - 0.5)) * step(0.0, 1.0 - y);\n  return vec4(mix(u.colors[1].rgb, u.colors[0].rgb, clamp(y * 1.4, 0.0, 1.0)), a);\n}"}]}
```

## Editor

- **Stage:** drag, scale and rotate with snapping; the round side handles
  stretch one axis (non-uniform scale, shift snaps to 5%); overlays mock the Instagram
  Reels, YouTube Shorts or YouTube player UI (menu next to the phone icon).
- **Timeline:** rows are tracks (V1, V2…); clips that don't overlap share one.
  Drag clips across tracks, drag headers to reorder, ⌘G groups tracks into a
  folder. ▸ opens a track's property rows; ◀ ◆ ▶ jumps between and toggles keys.
- **Add > Shape** has rectangle, ellipse, line, check tick, star, curve, soft
  scrim and spotlight presets; the inspector edits path, points (each
  keyframeable), fill/gradient stops, stroke, trim, feather, blend and glow.
- **Shortcuts:** ⌘B / ⌘K / S split, Q / W trim start/end to the playhead,
  ⌘D duplicate, K key the pose, `[` `]` previous/next key, ⌫ delete,
  B beat marker, ⌘A all clips on the track, ⌘C/⌘V keys, ⌘Z/⇧⌘Z, ⌘J Claude panel, ⌥⌘D detach (or reattach) audio,
  ⌘L link/unlink clips.
- **Audio:** with mixer fields the audio row plays and draws the full mix,
  remixed in the background a moment after each change; sound effects are
  flags on it (drag to retime). Inspector: Music, Voice, Sounds and Master
  sections on the scene; Sound on video layers.
- **Audio clips:** Add › Audio… puts a sound file on its own track (sound
  effects bus); audio clips draw their waveform (through cuts, speed, level
  and fades) and move, trim, split and duplicate like other clips. The
  inspector sets file, bus, gain (◆ keys it; the track's row is "Gain dB"),
  fades, start, speed, loop and pieces. **Detach audio** (clip menu, the
  video's Sound section, the split-arrows toolbar button or ⌥⌘D) splits a video's sound
  onto a linked audio clip and mutes the video's; **Reattach audio** folds it
  back (and says what it couldn't keep: moved timing, gain keys, head/tail
  fades, another bus). Linked clips (a chain mark on the clip) move, trim (also Q/W),
  split and delete together; hold ⌥ while dragging to move or trim just one,
  "Split only this clip" in the menu, and the chain button or ⌘L links the
  selected clips or unlinks them. "Mute clip audio" in the clip menu mutes a
  video's own sound or an audio clip.
- **Words:** click a caption word to edit it in the inspector, drag it or its
  edges to retime, double-click for the whole transcript as text. Saved back
  to the words file with the scene.
- **3D and highlights:** Transform › 3D has yaw, pitch, focal length and edge
  shade (the stage box follows the turned card). An image's Highlight list
  edits boxes numerically; with the Mark tool (M) drag over a line on the
  stage to add a box. Progress keys get timeline rows.
- **Captions:** Add → Captions puts a captions layer on the scene's words;
  its clip shows each caption line as a segment. Text layers get Wrap,
  Typewriter, Caret, Highlight and Bubble tail in the inspector; typed count,
  tail and highlight sweeps are keyframeable timeline rows.
- **Comps:** + Add › Scene (comp)… nests another scene; double-click its clip
  (or "Open this scene" in the inspector) to edit it, ◀ in the toolbar goes
  back. The GPU renders each comp offscreen at the size it's shown and reuses
  the picture while nothing in it changes. Cut takes show their cut points on
  the clip; split and head-trim keep the source in place through speed and cuts.
- **Insert (⌘I, or the ⊞ button in the top bar):** a left panel with Media
  (the library's shelves, a search box and a thumbnail grid: images shrunk
  off-thread to 160 px, a frame of each video, audio cover art), Parts
  (click or drag one to fill in its settings and insert it; “Save selection
  as part…” writes the selected clips as a new part with their text as
  settings) and Effects (applied to the selected clips at the playhead, one
  undo step). Click inserts at the playhead on a new track above the
  selection; dragging onto the stage or timeline does too, and on the stage
  places sprites at the drop point. Hover a tile for the file name and size.
- **Cover art:** the music's cover shows in the audio row's header and in the
  inspector (Audio and Music): the picture embedded in the file, else an
  image with the same name next to it, else a colored placeholder.
- **Playback** runs on the audio device's clock (the wall clock until the
  output stream, opened on its own thread, is up) and draws the stage at
  half size (Auto; a quarter when half can't keep up). Frames that only go by once take cheaper routes to the
  same look: shapes are rasterized over just what they cover, text rebuilt
  as it plays (typing, counters) is laid out at the size shown, and effects
  that change nothing at that moment (a beat flash between beats) are
  skipped, so an adjustment layer doesn't re-render the frame on the CPU.
  Paused and scrubbed frames, stills and renders never take them. Videos
  play from low-res proxies (`renders/proxies/`, made in the background).
  `CUTOUT_AUTOPLAY=1 CUTOUT_QUIT_AFTER=20 cutout-editor scene.json` plays and
  quits by itself; the log (`~/Library/Logs/cutout-editor.log`) has a line per
  second of playback, and `CUTOUT_PROFILE=1` adds where each second's stage
  draws went (plan, texture builds by layer, draw).
- **Export** renders the current state with audio to `renders/cutout/<name>.mp4`.
- **Claude panel (⌘J):** runs `claude -p` in the project root on the open
  scene, resuming one session per scene
  (`renders/autosave/<name>.claude-session`).

Tests: `cargo test --release -p cutout-core --features gpu` (CPU and GPU must
agree; uses `CUTOUT_TEST_SCENE`, default the reels repo's teacher scene).
