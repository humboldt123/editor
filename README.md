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
`tint_color`, all keyframeable, applied at draw time). Scene camera zoom/focus/shake, grain and vignette.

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
``` Eases: `linear
hold in out inout smooth back` or `{"bezier": [x1, y1, x2, y2]}`; a key's ease
shapes the move leaving it. Defined in `core/src/scene.rs` and `core/src/anim.rs`.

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
- **Comps:** + Add › Scene (comp)… nests another scene; double-click its clip
  (or "Open this scene" in the inspector) to edit it, ◀ in the toolbar goes
  back. The GPU renders each comp offscreen at the size it's shown and reuses
  the picture while nothing in it changes. Cut takes show their cut points on
  the clip; split and head-trim keep the source in place through speed and cuts.
- **Export** renders the current state with audio to `renders/cutout/<name>.mp4`.
- **Claude panel (⌘J):** runs `claude -p` in the project root on the open
  scene, resuming one session per scene
  (`renders/autosave/<name>.claude-session`).

Tests: `cargo test --release -p cutout-core --features gpu` (CPU and GPU must
agree; uses `CUTOUT_TEST_SCENE`, default the reels repo's teacher scene).
