#!/usr/bin/env python3
"""Makes one video of the same made-up sessions in two versions of dogwatch.

usage: before_after.py SCENES.py BEFORE AFTER OUT.mp4

BEFORE and AFTER are binaries. SCENES.py defines `before(clip)` and `after(clip)`, which press
keys as the scenes in docs/demo/record.py do, and can define `prepare(world)` to add sessions.
Write BEFORE or AFTER in the notes, so that the bar below the screen always says which it is.
Prints the last screen of each part. Needs pyte, pillow, ffmpeg and the JetBrains Mono font.
"""
import argparse
import runpy
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4] / "docs/demo"))
import record


def film(binary, scene, prepare, painter):
    with tempfile.TemporaryDirectory() as root:
        world = record.World(Path(root))
        prepare(world)
        terminal = record.Terminal(binary, world.env)
        try:
            terminal.wait(3)
            clip = record.Clip(terminal, painter, world)
            scene(clip)
            print("\n".join(terminal.screen.display), flush=True)
        finally:
            terminal.close()
    return clip.frames


def main():
    parser = argparse.ArgumentParser(usage=__doc__)
    for name in ("scenes", "before", "after", "out"):
        parser.add_argument(name, type=Path)
    parser.add_argument("--fonts", type=Path, default=Path("/usr/share/fonts/truetype/jetbrains-mono"))
    args = parser.parse_args()
    sys.modules.setdefault("record", record)
    scenes = runpy.run_path(str(args.scenes))
    painter = record.Painter(args.fonts, 22)
    prepare = scenes.get("prepare", lambda world: None)
    frames = [frame for name in ("before", "after")
              for frame in film(getattr(args, name).resolve(), scenes[name], prepare, painter)]
    with tempfile.TemporaryDirectory() as folder:
        lines = []
        for i, (image, milliseconds) in enumerate(frames):
            image.save(f"{folder}/{i:04}.png")
            lines += [f"file '{i:04}.png'", f"duration {milliseconds / 1000}"]
        # ffmpeg can leave out the last duration, unless the file is there once more.
        Path(f"{folder}/list").write_text("\n".join(lines + [f"file '{len(frames) - 1:04}.png'"]) + "\n")
        # Even sizes and yuv420p, for phones.
        subprocess.run(["ffmpeg", "-y", "-v", "error", "-f", "concat", "-i", f"{folder}/list",
                        "-vf", "fps=30,format=yuv420p,pad=ceil(iw/2)*2:ceil(ih/2)*2", "-c:v", "libx264",
                        "-crf", "18", "-movflags", "+faststart", str(args.out)], check=True)
    print(f"{args.out}: {sum(ms for _, ms in frames) / 1000:.0f} seconds")


main()
