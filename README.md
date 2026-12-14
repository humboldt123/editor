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

Scene camera zoom/focus/shake, grain and vignette. Eases: `linear
hold in out inout smooth back` or `{"bezier": [x1, y1, x2, y2]}`; a key's ease
shapes the move leaving it. Defined in `core/src/scene.rs` and `core/src/anim.rs`.

`cutout render` muxes the scene audio (offset, `--from/--to`, 0.6 s fade-out).
`cutout check` flags missing files, duplicate ids, keys outside the scene,
straight quotes, text in the bottom 20%, shapes with the wrong number of
points or nothing to draw, and broken gradients.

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
- **Words:** click a caption word to edit it in the inspector, drag it or its
  edges to retime, double-click for the whole transcript as text. Saved back
  to the words file with the scene.
- **3D and highlights:** Transform › 3D has yaw, pitch, focal length and edge
  shade (the stage box follows the turned card). An image's Highlight list
  edits boxes numerically; with the Mark tool (M) drag over a line on the
  stage to add a box. Progress keys get timeline rows.
- **Export** renders the current state with audio to `renders/cutout/<name>.mp4`.
- **Claude panel (⌘J):** runs `claude -p` in the project root on the open
  scene, resuming one session per scene
  (`renders/autosave/<name>.claude-session`).

Tests: `cargo test --release -p cutout-core --features gpu` (CPU and GPU must
agree; uses `CUTOUT_TEST_SCENE`, default the reels repo's teacher scene).
