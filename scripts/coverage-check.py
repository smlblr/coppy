#!/usr/bin/env python3
"""Fails when a file's coverage is under the M3 gate's floors (TASK-3.4.4-R1 item 4).

Reads `cargo llvm-cov report --json --summary-only`. "100 %" for `search` and `rules` is read as
functions, as M2 and M3 read it; `ocr.rs`, `app1.rs` and the OCR worker are line floors.
"""

import json
import sys

FLOORS = [
    ("crates/core/src/search/mod.rs", "functions", 100.0),
    ("crates/core/src/search/fuse.rs", "functions", 100.0),
    ("crates/core/src/rules.rs", "functions", 100.0),
    ("crates/core/src/ocr.rs", "lines", 90.0),
    ("crates/core/src/app1.rs", "lines", 90.0),
    ("crates/app/src/ocr_worker.rs", "lines", 90.0),
]


def main(path):
    with open(path, encoding="utf-8") as handle:
        files = {f["filename"]: f["summary"] for f in json.load(handle)["data"][0]["files"]}
    failed = False
    for suffix, kind, floor in FLOORS:
        matches = [summary for name, summary in files.items() if name.endswith(suffix)]
        if len(matches) != 1:
            print(f"coverage-check: {suffix} is not in the report", file=sys.stderr)
            failed = True
            continue
        percent = matches[0][kind]["percent"]
        verdict = "ok" if percent >= floor else "UNDER"
        print(f"coverage-check: {suffix} {kind} {percent:.2f} % (floor {floor:.0f} %) {verdict}")
        failed |= percent < floor
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
