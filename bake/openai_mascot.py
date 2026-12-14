"""Bake the googly-eye OpenAI blossom (bubble_lib.openai_mascot) to a PNG sequence
for a cutout "baked" layer. 36 frames at 0.08 s = 12.5 fps, loops.
  python3 scripts/cutout/bake/openai_mascot.py <dh> <out_dir>
Run from the repo root. Output is regenerable: keep it under renders/baked/."""
import os, sys
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."))
from bubble_lib import openai_mascot

dh, out = int(sys.argv[1]), sys.argv[2]
os.makedirs(out, exist_ok=True)
at = openai_mascot(dh=dh)
for i in range(36):
    at(i * 0.08 + 0.001).save(os.path.join(out, f"{i:03d}.png"))
print(f"wrote 36 frames to {out}")
