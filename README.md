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

`cutout render` muxes the scene audio (offset, `--from/--to`, 0.6 s fade-out).

**Soundtrack mix** (`core/src/mix.rs`, a port of the reels repo's
`music_mix.py` + `draft_reel.py`): any of these optional fields makes render,
`cutout mix` and editor playback use the full mix instead (AAC 256k):

```json
"sounds": [{"path": "assets/audio/sfx/thud.wav", "t": 8.88, "gain_db": -15, "align_peak": true}],
"music": {"path": "assets/audio/Sm2ground_loop.mp3", "offset": 1.25, "speed": 1.0, "gain_db": [{"t": 8.85, "v": 0}, {"t": 8.95, "v": 2}],
          "swell": {"t": 73.25, "ramp": 0.8, "target_db": -15.3}, "duck": {"snr_db": 12.4, "pocket": [[550, -2.5, 1.0]], "spans": [[0, 9.9]]}},
"vo": {"highpass": 80, "normalize": {"rms_db": -18}}, "master": {"limiter_db": -2.1, "bitrate": "256k"}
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
- Voice bus = scene `audio` + every video layer with `"audio": {"gain_db": 0, "fade": 0.012}`
  (the clip's own sound from in to out, from `start`); `vo` high-passes and
  levels it (`rms_db` of the non-silent samples, or `lufs` as a static gain).
- `bed`: room tone looped at `rms_db`. `master`: true-peak limiter ceiling.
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
- **Audio:** with mixer fields the audio row plays and draws the full mix,
  remixed in the background a moment after each change; sound effects are
  flags on it (drag to retime). Inspector: Music, Voice, Sounds and Master
  sections on the scene; Sound on video layers.
- **Words:** click a caption word to edit it in the inspector, drag it or its
  edges to retime, double-click for the whole transcript as text. Saved back
  to the words file with the scene.
- **Export** renders the current state with audio to `renders/cutout/<name>.mp4`.
- **Claude panel (⌘J):** runs `claude -p` in the project root on the open
  scene, resuming one session per scene
  (`renders/autosave/<name>.claude-session`).

Tests: `cargo test --release -p cutout-core --features gpu` (CPU and GPU must
agree; uses `CUTOUT_TEST_SCENE`, default the reels repo's teacher scene).
