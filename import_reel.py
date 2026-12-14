"""Import one of the draft_reel-built reels (scripts/reels/<slug>/reel.py) as a cutout editor scene.
  python3 scripts/cutout/import_reel.py <slug> [--no-caption-layers]
Reads the reel's ROWS through draft_reel.build() (same t0/dur per row as the render), and writes
  scripts/cutout/scenes/<slug>.json        the scene
  renders/cutout/<slug>_words.json         caption words in reel time ({w, s, e})
  renders/cutout/<slug>_mix.m4a            the finished mix, lifted from renders/<slug>_draft[_fast].mp4
                                           (falls back to draft_reel's VO+SFX mix, no music, if there's no draft render)
  renders/cutout/<slug>/<stem>/%05d.png    the cards over the face, rgb + alpha mp4 pair merged into RGBA PNGs
  renders/cutout/missing_texture.png       draft_reel's magenta/black "no recording yet" face
Inserts stay where build.sh renders them (renders/parts/<slug>/), played as baked video layers.
Run from anywhere; paths in the scene are repo-root relative."""
import os, sys, json, subprocess, importlib.util

sys.dont_write_bytecode = True                       # don't leave __pycache__ in scripts/ or scripts/reels/
HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.abspath(os.path.join(HERE, "..", ".."))
SCRIPTS = os.path.join(REPO, "scripts")

ARGS = [a for a in sys.argv[1:] if not a.startswith("--")]
if len(ARGS) != 1:
    sys.exit(__doc__)
SLUG = ARGS[0]
CAPTION_LAYERS = "--no-caption-layers" not in sys.argv
REEL_PY = os.path.join(SCRIPTS, "reels", SLUG, "reel.py")
if not os.path.exists(REEL_PY):
    sys.exit(f"no {REEL_PY} (expected one of: {', '.join(sorted(os.listdir(os.path.join(SCRIPTS, 'reels'))))})")

os.environ["REEL_PARTS"] = os.path.join(REPO, "renders", "parts", SLUG)    # what build.sh sets, so K + "parts_..." resolve
for p in (SCRIPTS, os.path.join(SCRIPTS, "legacy")):
    if p not in sys.path: sys.path.insert(0, p)
import draft_reel as dr
spec = importlib.util.spec_from_file_location(f"reel_{SLUG}", REEL_PY)
reel = importlib.util.module_from_spec(spec); spec.loader.exec_module(reel)   # sets dr.WPS etc. like the real build
ROWS, SFX = reel.ROWS, reel.SFX
from PIL import Image, ImageFont, ImageDraw
import numpy as np

W, H = dr.W, dr.H
OUT_DIR = os.path.join(REPO, "renders", "cutout")
os.makedirs(os.path.join(OUT_DIR, SLUG), exist_ok=True)
def rel(p): return os.path.relpath(os.path.abspath(p), REPO)
def r3(x): return round(float(x), 3)
NOTES = []
MISSING = []
BUILD_CMD = f"FAST=1 bash scripts/reels/{SLUG}/build.sh"
IMPORT_CMD = f"python3 scripts/cutout/import_reel.py {SLUG}"

def probe(path):
    out = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height,r_frame_rate",
                          "-of", "csv=p=0", path], capture_output=True, text=True, check=True).stdout.strip().split(",")
    n, d = out[2].split("/")
    return int(out[0]), int(out[1]), float(n) / float(d)

def key(t, v, ease=None):
    k = {"t": r3(t), "v": v}
    if ease: k["ease"] = ease
    return k

CUBIC_OUT = {"bezier": [0.33, 1.0, 0.68, 1.0]}       # draft_reel ease(): 1 - (1 - x)^3

# ---------------- layers ----------------
FACE, INS, DIM, CARD, LT, CAP = range(6)              # tracks, bottom to top
GROUP = {FACE: "face", INS: "inserts", DIM: "cards", CARD: "cards", LT: "titles", CAP: "captions"}
layers = []
ids = set()
def add(lid, track, t_in, t_out, body, transform=None):
    base, n = lid, 2
    while lid in ids: lid = f"{base}_{n}"; n += 1
    ids.add(lid)
    L = {"id": lid, **body, "in": r3(t_in), "out": r3(t_out), "track": track, "group": GROUP[track]}
    if transform: L["transform"] = transform
    layers.append(L)
    return L

def placeholder(name, track, t_in, t_out, why):
    MISSING.append(f"{name} ({why}) at {t_in:.2f}-{t_out:.2f} s")
    add(f"MISSING {name}", track, t_in, t_out, {"type": "solid", "color": [255, 0, 220, 255], "size": [W, H]})

# The "missing-texture" face: draft_reel.th_frame() is a 120 px magenta/black checker warped about (0.5 W, fy H).
# Padded by an even number of squares so the checker parity (and any rotation/zoom) still covers the canvas.
PAD = 480
CHECK = os.path.join(OUT_DIR, "missing_texture.png")
if not os.path.exists(CHECK):
    yy, xx = np.mgrid[-PAD:H + PAD, -PAD:W + PAD]
    m = (((yy // 120) + (xx // 120)) % 2 == 0)[..., None]
    Image.fromarray(np.where(m, np.array([255, 0, 220], np.uint8), np.array([0, 0, 0], np.uint8)).astype(np.uint8)).save(CHECK)
CW, CH = W + 2 * PAD, H + 2 * PAD
def anchor_for(fy): return [r3((0.5 * W + PAD) / CW), round((fy * H + PAD) / CH, 5)]

def over_frames(stem):
    """rgb + alpha mp4 pair (draft_reel AlphaReader) -> one RGBA PNG folder the editor can play."""
    rgb, al = os.path.join(dr.K, stem + "_rgb.mp4"), os.path.join(dr.K, stem + "_a.mp4")
    if not (os.path.exists(rgb) and os.path.exists(al)): return None, None
    out = os.path.join(OUT_DIR, SLUG, stem)
    stamp = os.path.join(out, ".src")
    sig = f"{os.path.getmtime(rgb)} {os.path.getmtime(al)}"
    if not (os.path.exists(stamp) and open(stamp).read() == sig):
        subprocess.run(["rm", "-rf", out]); os.makedirs(out)
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", rgb, "-i", al, "-filter_complex",
                        "[1:v]format=gray[a];[0:v][a]alphamerge,format=rgba", os.path.join(out, "%05d.png")], check=True)
        open(stamp, "w").write(sig)
    return out, probe(rgb)

def face(p, a, b, opt, alt):
    """A "th" stretch of row p from row time a to b, keyframed the way draft_reel.render() moves it (no take: TAKE is None)."""
    t0, dur = p["t0"], p["dur"]
    T = lambda tr: t0 + tr
    has_over = bool(opt.get("over"))
    punch_at = 0.45 * dur if opt.get("punch") else None
    if opt.get("punch_word"): NOTES.append(f"{p['key']}: punch_word needs a take; drawn as a plain face")
    def z_of(tr, punched):
        fr = tr / dur
        if opt.get("wide"): return 1.0
        if opt.get("push"): return 1.1 + 0.3 * dr.ease(fr)
        return (1.55 if punched else (1.36 if alt else 1.18)) + 0.03 * fr
    def fy_of(punched): return 0.56 if punched else (0.58 if alt else 0.6)
    # scale (and anchor) keys: linear drift, hard switch at the punch, eased curve for a push
    if opt.get("push"):
        ts = list(np.arange(a, b, 0.2)) + [b]
        scale = [key(T(t), r3(z_of(t, False))) for t in ts]
        anchor = anchor_for(fy_of(False))
    elif punch_at is not None and a < punch_at < b:
        scale = [key(T(a), r3(z_of(a, False))), key(T(punch_at) - 0.001, r3(z_of(punch_at, False)), "hold"),
                 key(T(punch_at), r3(z_of(punch_at, True))), key(T(b), r3(z_of(b, True)))]
        anchor = [key(T(a), anchor_for(fy_of(False)), "hold"), key(T(punch_at), anchor_for(fy_of(True)))]
    else:
        pu = punch_at is not None and a >= punch_at
        scale = [key(T(a), r3(z_of(a, pu))), key(T(b), r3(z_of(b, pu)))]
        anchor = anchor_for(fy_of(pu))
    pos = [540, 960]
    if has_over:
        stem, at, dim, dp = opt["over"]
        k0, k1 = at - 0.25, at + 0.2                      # drop = ease((tr - at + 0.25) / 0.45) * dp
        pos = []
        if k0 > a: pos.append(key(T(a), [540, 960]))
        if k1 > a:
            u = max(0.0, (a - k0) / 0.45)
            pos.append({**key(T(max(a, k0)), [540, r3(960 + dr.ease(u) * dp)]), "ease": CUBIC_OUT})
        pos.append(key(T(max(a, k1)), [540, 960 + dp]))
        if len(pos) == 1: pos = pos[0]["v"]
    add(f"face {p['key']}", FACE, T(a), T(b), {"type": "image", "path": rel(CHECK)},
        {"position": pos, "scale": scale, "rotation": -1.2 if alt else 0.0, "anchor": anchor})
    if has_over:
        stem, at, dim, dp = opt["over"]
        lo = max(a, at)
        if lo < b:
            if dim > 0:
                add(f"dim {p['key']}", DIM, T(lo), T(b), {"type": "solid", "color": [8, 8, 10, 255], "size": [W, H]},
                    {"position": [540, 960], "opacity": dim})
            path, info = over_frames(stem)
            if path is None:
                placeholder(stem, CARD, T(lo), T(b), f"no {stem}_rgb.mp4 / _a.mp4 in {rel(dr.K)}")
            else:
                w, h, fps = info
                add(stem, CARD, T(lo), T(b), {"type": "baked", "path": rel(path), "fps": fps, "start": r3(lo - at),
                                              "generator": f"{BUILD_CMD} && {IMPORT_CMD}"},
                    {"position": [540, 960], "scale": r3(W / w)})

def insert(p, a, b, arg, label):
    path, start = arg[0], (arg[1] if len(arg) > 1 else 0.0)
    speed = arg[2] if len(arg) > 2 else 1.0
    name = os.path.splitext(os.path.basename(path))[0]
    if not os.path.exists(path):
        placeholder(name, INS, p["t0"] + a, p["t0"] + b, f"not rendered: {rel(path)}"); return
    w, h, fps = probe(path)
    if speed != 1.0: NOTES.append(f"{label}: {name} plays at {speed:g}x in the reel; here at 1x (baked layers have no speed)")
    if len(arg) > 3 and arg[3]: NOTES.append(f"{label}: {name} is shifted up {arg[3]} px in the reel (edge-colour fill below); here unshifted")
    add(name, INS, p["t0"] + a, p["t0"] + b, {"type": "baked", "path": rel(path), "fps": fps, "start": r3(start),
                                              "generator": BUILD_CMD},
        {"position": [540, 960], "scale": r3(W / w)})

plan, total = dr.build(ROWS)
th_count = 0
for p in plan:
    v, dur = p["vis"], p["dur"]
    if p.get("k", 1.0) != 1.0: NOTES.append(f"{p['key']}: visuals stretched x{p['k']:.2f} to fit the take; not applied")
    subs = []                                           # (a, b, kind, args), row time
    if isinstance(v, list):
        acc = 0.0
        for i, s in enumerate(v):
            end = dur if i == len(v) - 1 else min(acc + s[0], dur)
            if acc < dur: subs.append((acc, end, s[1], s[2:]))
            acc += s[0]
    else:
        subs.append((0.0, dur, v[0], v[1:]))
    alt = th_count % 2
    for a, b, kind, arg in subs:
        if b - a < 1e-3: continue
        label = f"{p['key']} {a:.1f}-{b:.1f}s"
        if kind == "th": face(p, a, b, arg[0] if arg else {}, alt)
        elif kind == "ins": insert(p, a, b, arg, label)
        elif kind == "black":
            add(f"black {p['key']}", INS, p["t0"] + a, p["t0"] + b, {"type": "solid", "color": [0, 0, 0, 255], "size": [W, H]})
        else:                                           # "page" (doc page + sweep) and "end" (end-card face) are drawn in Python
            placeholder(f"{kind} {p['key']}", INS, p["t0"] + a, p["t0"] + b, f"draft_reel '{kind}' visual, drawn per frame in Python")
    if (v[0] if not isinstance(v, list) else v[0][1]) == "th": th_count += 1
    for fx in ("epi", "title", "pop", "credit", "burn_out"):
        if p.get(fx): NOTES.append(f"{p['key']}: draft_reel '{fx}' overlay not imported")
    if p.get("lt"):                                     # lower third: torn cream strip slid in from the left at y 1330 (lt_strip)
        text = dr.smart_quotes(p["lt"]); f = ImageFont.truetype(os.path.join(REPO, "assets", "fonts", "InstrumentSerif.ttf"), 84)
        sw = int(f.getlength(text)) + 90
        lt0, lt_end = p.get("lt_at", 0.0), p.get("lt_end", p["nom"])
        off = 70 - (sw + 120)
        t_out = min(lt_end, dur)
        xs = [key(p["t0"] + lt0, [off, 1330], "back"), key(p["t0"] + lt0 + 0.35, [70, 1330])]
        if lt_end <= dur: xs += [key(p["t0"] + lt_end - 0.3, [70, 1330], "in"), key(p["t0"] + lt_end, [off, 1330])]
        add(f"lower third {p['key']}", LT, p["t0"] + lt0, p["t0"] + t_out,
            {"type": "text", "text": text, "font": "serif", "size": 84, "color": [24, 20, 16, 255],
             "box": {"fill": [250, 246, 234, 255], "pad": [45, 10], "min_size": [sw, 130], "torn": True, "outline_width": 0}},
            {"position": xs, "rotation": 2.0, "anchor": [0, 0]})

# ---------------- captions: draft_reel's CAPS, rebuilt the same way ----------------
CAPS, WORDS = [], []
for p in plan:
    if p.get("wt"):
        raw = [w for _, w in p["wt"]]; sq = dr.smart_quotes(" ".join(raw)).split()
        wt = [(p["t0"] + t_, sq[i] if i < len(sq) else w) for i, (t_, w) in enumerate(p["wt"])]
        CAPS += dr.groups(wt)
        for i, (t_, w) in enumerate(wt): WORDS.append({"w": w, "s": r3(t_), "e": r3(wt[i + 1][0] if i + 1 < len(wt) else t_ + 0.4)})
        if p.get("tail") or p.get("clear"): CAPS.append((p["t0"] + p["wt"][-1][0] + 0.45, ""))
        continue
    ws = dr.smart_quotes(p.get("say", "")).split()
    if ws:
        a, b = 0.08, max(p["dur"] - 0.35 - p.get("tail", 0.0), 0.5)
        ts = [p["t0"] + a + (b - a) * i / len(ws) for i in range(len(ws))]
        CAPS += dr.groups(list(zip(ts, ws)))
        for i, w in enumerate(ws): WORDS.append({"w": w, "s": r3(ts[i]), "e": r3(ts[i + 1] if i + 1 < len(ws) else p["t0"] + b)})
        if p.get("tail") or p.get("clear"): CAPS.append((p["t0"] + b + 0.75, ""))
CAPS.sort()
words_path = os.path.join(OUT_DIR, f"{SLUG}_words.json")
json.dump(WORDS, open(words_path, "w"), indent=0, ensure_ascii=False)
if CAPTION_LAYERS:                                      # one clip per caption state (the chunk grows word by word)
    for i, (t, text) in enumerate(CAPS):
        if not text: continue
        t1 = CAPS[i + 1][0] if i + 1 < len(CAPS) else total
        if t1 - t < 1e-3: continue
        add(f"cap {i:03d}", CAP, t - 0.02, min(t1, total) - 0.02,
            {"type": "text", "text": text, "font": "serif", "size": 70, "color": [250, 250, 248, 255],
             "box": {"fill": [20, 20, 22, 255], "outline": [255, 255, 255, 80], "outline_width": 2, "pad": [22, 13]}},
            {"position": [540, 1583]})

# ---------------- audio ----------------
audio_path = os.path.join(OUT_DIR, f"{SLUG}_mix.m4a")
draft = next((os.path.join(REPO, "renders", f"{SLUG}_draft{s}.mp4") for s in ("", "_fast")
              if os.path.exists(os.path.join(REPO, "renders", f"{SLUG}_draft{s}.mp4"))), None)
if draft:
    adur = float(subprocess.run(["ffprobe", "-v", "error", "-select_streams", "a:0", "-show_entries", "stream=duration", "-of", "csv=p=0", draft],
                                capture_output=True, text=True, check=True).stdout.strip())
    if abs(adur - total) > 0.1:
        NOTES.append(f"audio: {rel(draft)} is {adur:.2f} s but the rows add up to {total:.2f} s; ROWS changed since that render, so re-run build.sh")
    if not (os.path.exists(audio_path) and os.path.getmtime(audio_path) >= os.path.getmtime(draft)):
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", draft, "-vn", "-c:a", "copy", audio_path], check=True)
    audio_src = f"lifted from {rel(draft)} (the draft's own music + SFX mix)"
else:
    import wave
    audio_path = os.path.join(OUT_DIR, f"{SLUG}_mix.wav")
    buf = dr.mix_vo_sfx(plan, total, SFX, include_bed=True)
    with wave.open(audio_path, "wb") as w:
        w.setnchannels(1); w.setsampwidth(2); w.setframerate(dr.SR); w.writeframes((np.clip(buf, -1, 1) * 32767).astype(np.int16).tobytes())
    audio_src = "draft_reel.mix_vo_sfx (SFX + room bed, no music: no draft render found)"
    NOTES.append("audio: no renders/<slug>_draft*.mp4, so the music bed is missing")

# ---------------- scene ----------------
NOTES = ["draft_reel's 'missing texture' checker stands in for the face (no recording yet), as in the draft render",
         "caption word fade/rise-ins (0.1-0.13 s) are cut; each caption state is its own clip",
         "lower-third strip: torn box approximates lt_strip's polygon; slide-in uses ease 'back' (c 1.7 vs the draft's 1.4)",
         "parts are FAST renders (540x960 @ 15 fps) shown at scale 2"] + NOTES
order = {k: i for i, k in enumerate(sorted({L["track"] for L in layers}))}
for L in layers: L["track"] = order[L["track"]]
layers.sort(key=lambda L: (L["track"], L["in"]))
scene = {
    "version": 1, "width": W, "height": H, "fps": dr.FPS, "duration": r3(total), "background": [0, 0, 0, 255],
    "audio": {"path": rel(audio_path)},
    "words": {"path": rel(words_path)},
    "notes": (f"Imported from scripts/reels/{SLUG}/reel.py by {IMPORT_CMD} (draft_reel.build timing). "
              f"Audio {audio_src}. Rows: " + ", ".join(f"{p['key']} {p['t0']:.2f}+{p['dur']:.2f}" for p in plan) + ".\n"
              "Approximated: " + "; ".join(NOTES) + ".\n"
              "Missing: " + ("; ".join(MISSING) if MISSING else "nothing") + "."),
    "layers": layers,
}
out = os.path.join(HERE, "scenes", f"{SLUG}.json")
with open(out, "w") as f: json.dump(scene, f, indent=1, ensure_ascii=False); f.write("\n")
print(f"wrote {rel(out)}: {len(layers)} layers, {total:.2f} s, tracks " +
      ", ".join(f"{t}={GROUP[k]}" for k, t in order.items()))
print("missing:", MISSING or "nothing")
for n in NOTES[4:]: print("note:", n)
