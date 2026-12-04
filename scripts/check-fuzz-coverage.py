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
assert set(targets) == families | {"all-parsers"}, "Missing or unexpected fuzz targets"
source = (root / "fuzz/src/lib.rs").read_text()
for family in sorted(families):
    entry = root / "fuzz" / targets[family]["path"]
    assert f'exercise("{family}", data)' in entry.read_text(), entry
    assert re.search(r'"' + re.escape(family) + r'"\s*=>', source), family
assert "parser.parse(data)" in source, "Targets must call the actual typed parser"
print(f"{len(families)} inventoried families have named typed-parser fuzz targets")
