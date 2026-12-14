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
cutout still  scene.json 5.9 out.png [--scale 0.5]
cutout render scene.json out.mp4 [--fast] [--from 2 --to 4] [--no-audio]
cutout-editor scene.json
```

## Scene format

Canvas, fps, duration, background; scene `audio` and caption `words` refs (each
with an offset); layers bottom to top: `image`, `solid`, `text` (with chip/card/
torn-strip boxes and `{value}` counters) and `baked` (a PNG folder or a video
file; video frames are pulled once into `renders/cache/baked/`). Every layer has
keyframed position, scale, rotation, anchor, opacity and z, `in`/`out`, a
timeline `track` and optional `group`, sticker outline, drop shadow, `wobble`
and `shake`, and a `grade` (brightness, contrast, saturation, tint toward
`tint_color`, all keyframeable, applied at draw time). Scene camera zoom/focus/shake, grain and vignette. Eases: `linear
hold in out inout smooth back` or `{"bezier": [x1, y1, x2, y2]}`; a key's ease
shapes the move leaving it. Defined in `core/src/scene.rs` and `core/src/anim.rs`.

Text extras: `wrap` (px, greedy word wrap), `reveal` (keyframed count of
characters shown; the fraction fades the next one in), `caret`
(`{blink_hz, color, blink_typing, hide_done}`), `marks` (highlighter swept
behind characters `[a, b)`: `{range, progress, color}`) and `tail` (speech
`wedge` or thought `dots` toward `to`, px from the box's top-left, with a
keyframed `progress`), drawn in the box's fill and outline:

```json
{"type": "text", "text": "MUST NOT DO THAT", "font": "mono", "wrap": 760, "box": {"fill": [252,250,244,255], "radius": 34, "pad": [60,40]},
 "reveal": [{"t": 1, "v": 0}, {"t": 2, "v": 16}], "caret": {}, "marks": [{"range": [5, 11], "progress": [{"t": 2.2, "v": 0}, {"t": 2.6, "v": 1}]}],
 "tail": {"to": [545, 455], "kind": "wedge", "progress": [{"t": 0.5, "v": 0}, {"t": 0.85, "v": 1}]}}
```

`captions` layers are draft_reel.py's word-by-word captions in one clip:
lines of up to `max_chars` (22) characters, broken after . ? !, growing a word
at a time; a new line rises `rise_px` and fades in over `fade_line` s, each
added word fades in over `fade_word` s; `clears` are times the line goes away.
`words` is `"scene"` (the scene's words; in the editor, live as you edit them)
or `{path, offset}`. The box is centered on the layer position (draft_reel:
`[540, 1580]`); font, size, colors, outline, radius and `pad` [l, t, r, b] are
fields too.

```json
{"id": "captions", "type": "captions", "words": "scene", "clears": [12.4, 31.0], "transform": {"position": [540, 1580]}}
```

`cutout render` muxes the scene audio (offset, `--from/--to`, 0.6 s fade-out).
`cutout check` flags missing files, duplicate ids, keys outside the scene,
straight quotes and text in the bottom 20%.

## Editor

- **Stage:** drag, scale and rotate with snapping; overlays mock the Instagram
  Reels, YouTube Shorts or YouTube player UI (menu next to the phone icon).
- **Timeline:** rows are tracks (V1, V2…); clips that don't overlap share one.
  Drag clips across tracks, drag headers to reorder, ⌘G groups tracks into a
  folder. ▸ opens a track's property rows; ◀ ◆ ▶ jumps between and toggles keys.
- **Shortcuts:** ⌘B / ⌘K / S split, Q / W trim start/end to the playhead,
  ⌘D duplicate, K key the pose, `[` `]` previous/next key, ⌫ delete,
  ⌘C/⌘V keys, ⌘Z/⇧⌘Z, ⌘J Claude panel.
- **Words:** click a caption word to edit it in the inspector, drag it or its
  edges to retime, double-click for the whole transcript as text. Saved back
  to the words file with the scene.
- **Captions:** Add → Captions puts a captions layer on the scene's words;
  its clip shows each caption line as a segment. Text layers get Wrap,
  Typewriter, Caret, Highlight and Bubble tail in the inspector; typed count,
  tail and highlight sweeps are keyframeable timeline rows.
- **Export** renders the current state with audio to `renders/cutout/<name>.mp4`.
- **Claude panel (⌘J):** runs `claude -p` in the project root on the open
  scene, resuming one session per scene
  (`renders/autosave/<name>.claude-session`).

Tests: `cargo test --release -p cutout-core --features gpu` (CPU and GPU must
agree; uses `CUTOUT_TEST_SCENE`, default the reels repo's teacher scene).
