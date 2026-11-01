#!/usr/bin/env python3
"""Side-by-side sheets of the display suite's frames for the old-library review (TASK-4.3.4).

    /usr/bin/python3 scripts/frame-sheet.py <reference-dir> <other-dir> <out-dir> [--scale 0.5]

Every PNG path (below each folder) both hold becomes `<out-dir>/<name>`: the reference frame on the left, the other on
the right, with the size of each and the share of pixels that differ by more than a small threshold. A
frame in only one folder is listed. The verdict on each difference is by eye.
"""
import argparse
import sys
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("reference")
    parser.add_argument("other")
    parser.add_argument("out")
    parser.add_argument("--scale", type=float, default=0.5)
    args = parser.parse_args()
    ref_dir, other_dir, out_dir = Path(args.reference), Path(args.other), Path(args.out)
    out_dir.mkdir(parents=True, exist_ok=True)
    ref = {str(p.relative_to(ref_dir)): p for p in ref_dir.rglob("*.png")}
    other = {str(p.relative_to(other_dir)): p for p in other_dir.rglob("*.png")}
    rows = []
    for name in sorted(ref.keys() & other.keys()):
        a, b = Image.open(ref[name]).convert("RGB"), Image.open(other[name]).convert("RGB")
        same_size = a.size == b.size
        diff = 0.0
        if same_size:
            mask = ImageChops.difference(a, b).convert("L").point(lambda v: 255 if v > 24 else 0)
            diff = sum(1 for v in mask.getdata() if v) / (a.width * a.height)
        scale = args.scale
        ra = a.resize((max(1, int(a.width * scale)), max(1, int(a.height * scale))))
        rb = b.resize((max(1, int(b.width * scale)), max(1, int(b.height * scale))))
        sheet = Image.new("RGB", (ra.width + rb.width + 30, max(ra.height, rb.height) + 24), (60, 60, 60))
        sheet.paste(ra, (10, 20))
        sheet.paste(rb, (ra.width + 20, 20))
        ImageDraw.Draw(sheet).text((10, 4), f"{name}  ref {a.size}  other {b.size}  diff {diff:.1%}", fill=(255, 255, 255))
        (out_dir / name).parent.mkdir(parents=True, exist_ok=True)
        sheet.save(out_dir / name)
        rows.append((name, a.size, b.size, diff))
    (out_dir / "index.md").write_text(
        "| frame | reference | other | pixels differing |\n|---|---|---|---|\n"
        + "".join(f"| {n} | {a[0]}×{a[1]} | {b[0]}×{b[1]} | {d:.1%} |\n" for n, a, b, d in rows)
        + "".join(f"| {n} | only in the reference | | |\n" for n in sorted(ref.keys() - other.keys()))
        + "".join(f"| {n} | | only in the other | |\n" for n in sorted(other.keys() - ref.keys()))
    )
    print(f"{len(rows)} sheets, {len(ref.keys() - other.keys())} only in the reference, {len(other.keys() - ref.keys())} only in the other")
    return 0


if __name__ == "__main__":
    sys.exit(main())
