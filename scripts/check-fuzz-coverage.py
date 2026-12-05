#!/usr/bin/env python3
"""Require a real typed-parser fuzz entry point for every inventoried family."""
import json
from pathlib import Path
import re
import tomllib

root = Path(__file__).resolve().parents[1]
families = {item["id"] for item in json.loads((root / "docs/protocol-coverage.json").read_text())["families"]}
manifest = tomllib.loads((root / "fuzz/Cargo.toml").read_text())
targets = {item["name"]: item for item in manifest["bin"]}
frame_source = (root / "fuzz/src/frames.rs").read_text()
frames = set(re.findall(r'"([a-z0-9-]+)"\s*=>', frame_source))
assert frames, "No framing targets"
assert set(targets) == families | {"all-parsers", "all-frames"} | {"frame-" + name for name in frames}, "Missing or unexpected fuzz targets"
for name in frames:
    entry = root / "fuzz" / targets["frame-" + name]["path"]
    assert f'exercise_frame("{name}", data)' in entry.read_text(), entry
assert "exercise_all_frames(data)" in (root / "fuzz" / targets["all-frames"]["path"]).read_text()
print(f"{len(frames)} framing codecs have named decoder fuzz targets")
source = (root / "fuzz/src/lib.rs").read_text()
for family in sorted(families):
    entry = root / "fuzz" / targets[family]["path"]
    assert f'exercise("{family}", data)' in entry.read_text(), entry
    assert re.search(r'"' + re.escape(family) + r'"\s*=>', source), family
assert "parser.parse(data)" in source, "Targets must call the actual typed parser"
print(f"{len(families)} inventoried families have named typed-parser fuzz targets")
