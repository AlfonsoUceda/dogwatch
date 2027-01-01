#!/usr/bin/env python3
"""Puts the recordings of two folders side by side in one image, to see which are out of date.

usage: compare_recordings.py OLD NEW OUT.png [NAME...]

Each row is one recording: two moments of the old one, then the same two of the new one. Takes
all recordings in NEW unless you name some; about four rows stay readable. Needs pillow.
"""
import sys
from pathlib import Path

from PIL import Image

WIDTH = 520
old, new, out = map(Path, sys.argv[1:4])
names = sys.argv[4:] or sorted(path.stem for path in new.glob("*.gif"))
rows = []
for name in names:
    row = []
    for folder in (old, new):
        with Image.open(folder / f"{name}.gif") as recording:
            for moment in (0.45, 0.97):
                recording.seek(int(recording.n_frames * moment))
                frame = recording.convert("RGB")
                row.append(frame.resize((WIDTH, frame.height * WIDTH // frame.width)))
    rows.append(row)
height = max(frame.height for row in rows for frame in row)
sheet = Image.new("RGB", (4 * WIDTH, height * len(rows)))
for y, row in enumerate(rows):
    for x, frame in enumerate(row):
        sheet.paste(frame, (x * WIDTH, y * height))
sheet.save(out)
print(f"{out}, from top to bottom: {', '.join(names)}")
