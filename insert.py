"""Use a cutout JSON scene as an insert in draft_reel.py-style ROWS.

    import sys; sys.path.insert(0, "scripts/cutout")
    from insert import scene_insert
    vis=("ins", scene_insert("scripts/cutout/scenes/subliminal_teacher.json"))

scene_insert() renders the scene with `cutout render` to renders/cutout/inserts/<name>.mp4
(full 1080x1920, so draft_reel's Reader gets frames at its own size) and returns that path.
It re-renders only when the scene file or the cutout binary is newer than the mp4, so a
reel build stays fast after the first run. Edits to images the scene points at don't count:
pass force=True (or delete the mp4) after changing those.

CLI: python3 scripts/cutout/insert.py scene.json [--force]   prints the mp4 path.
"""
import os
import subprocess
import sys

CUTOUT = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(CUTOUT))
BIN = os.path.join(CUTOUT, "target", "release", "cutout")


def _binary():
    if not os.path.exists(BIN):
        subprocess.run(["cargo", "build", "--release", "-p", "cutout"], cwd=CUTOUT, check=True)
    return BIN


def scene_insert(scene, out=None, force=False):
    scene = scene if os.path.isabs(scene) else os.path.join(ROOT, scene)
    name = os.path.splitext(os.path.basename(scene))[0]
    out = out or os.path.join(ROOT, "renders", "cutout", "inserts", name + ".mp4")
    binary = _binary()
    if not force and os.path.exists(out):
        newest = max(os.path.getmtime(scene), os.path.getmtime(binary))
        if os.path.getmtime(out) >= newest:
            return out
    os.makedirs(os.path.dirname(out), exist_ok=True)
    tmp = out + ".partial.mp4"
    subprocess.run([binary, "render", scene, tmp], cwd=ROOT, check=True)
    os.replace(tmp, out)
    return out


if __name__ == "__main__":
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    if len(args) != 1:
        sys.exit(__doc__)
    print(scene_insert(args[0], force="--force" in sys.argv))
