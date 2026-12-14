# cutout editor

A native video/motion editor (Rust, egui + wgpu) and a headless renderer for
paper-cutout collage scenes. Scenes are JSON files that both the editor and the
`cutout` CLI read and write. Projects (scenes, assets, takes) live in their own
repo, e.g. `humboldt123/reels`; scene paths resolve against the nearest folder
above the scene that has `assets/` and `scripts/`.

One Cargo workspace, three crates: `core` (scene format, keyframes, textures,
CPU and GPU renderers), `cli` (the `cutout` command, no GPU or display needed)
and `editor` (`cutout-editor`).

```sh
cargo install --path cli && cargo install --path editor   # puts cutout + cutout-editor in ~/.cargo/bin
cutout check  scene.json
cutout mix    scene.json out.wav          # just the soundtrack, 48 kHz float
cutout still  scene.json 5.9 out.png [--scale 0.5]
cutout render scene.json out.mp4 [--fast] [--from 2 --to 4] [--no-audio]
cutout insert-part scene.json part.json key=value… --at 2.5 [-o out.json]   # what the Insert panel does
cutout effect scene.json <layer-id> pop_in --at 2.5 [-o out.json]
cutout library scene.json                 # the shelves and parts the Insert panel shows
cutout-editor scene.json
```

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
0..1 track, "color", "seed"}`, boxes in source px, kit.py `highlight`).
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
{"id": "insert", "type": "comp", "path": "scripts/cutout/scenes/subliminal_teacher.json", "speed": 1.25}
```

Scene camera zoom/focus/shake, grain and vignette. Eases: `linear
hold in out inout smooth back` or `{"bezier": [x1, y1, x2, y2]}`; a key's ease
shapes the move leaving it. Defined in `core/src/scene.rs` and `core/src/anim.rs`.

Text extras: `wrap` (px, greedy word wrap), `reveal` (keyframed count of
characters shown; the fraction fades the next one in), `caret`
(`{blink_hz, color, blink_typing, hide_done}`), `marks` (highlighter swept
behind characters `[a, b)`: `{range, progress, color}`) and `tail` (speech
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
- `bed`: room tone looped at `rms_db`. `master`: limiter at `limiter_db`;
  `limiter.mode` `true_peak` (music_mix.py: 2x-oversampled, Hann attack over
  `lookahead_ms`, `release_ms`) or `sample_peak` (sfx_mix.py: running max of
  sample peaks over `lookahead_ms`, one-pole `attack_ms`/`release_ms`);
  `limiter.ceiling_db` overrides `limiter_db`.
`cutout check` flags missing files, duplicate ids, keys outside the scene,
straight quotes, text in the bottom 20%, shapes with the wrong number of
points or nothing to draw, and broken gradients.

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

Effect presets (`core/src/effects.rs`): flash red, drain to grey, punch in,
pop in, drop in, slide in from left/right, fade in/out, shake, wobble idle,
typewriter, flip in and highlight sweep. Each adds keys from the playhead,
sampling the layer's own values at the ends of its window so the animation
before and after carries on (keys of that property inside the window are
replaced).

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
  ⌘C/⌘V keys, ⌘Z/⇧⌘Z, ⌘J Claude panel.
- **Audio:** with mixer fields the audio row plays and draws the full mix,
  remixed in the background a moment after each change; sound effects are
  flags on it (drag to retime). Inspector: Music, Voice, Sounds and Master
  sections on the scene; Sound on video layers.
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
- **Export** renders the current state with audio to `renders/cutout/<name>.mp4`.
- **Claude panel (⌘J):** runs `claude -p` in the project root on the open
  scene, resuming one session per scene
  (`renders/autosave/<name>.claude-session`).

Tests: `cargo test --release -p cutout-core --features gpu` (CPU and GPU must
agree; uses `CUTOUT_TEST_SCENE`, default the reels repo's teacher scene).
