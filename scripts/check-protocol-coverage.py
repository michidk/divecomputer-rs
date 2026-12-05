#!/usr/bin/env python3
"""Audit the pinned protocol inventory. Default exit 1 means parity is incomplete.

--audit checks inventory integrity without requiring parity; it never claims support.
No Rust builds, network access, or source generation occur here. Source hashes are
review attestations, not a substitute for compilation, replay, or hardware tests.
"""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
STAGES = ("download", "parser", "transport", "replay")
SUPPLEMENTS = {"pelagic-common", "hw-ostc-log-format", "shearwater-log-format"}
# Explicit grouping of device protocol facts, not inference from arbitrary links.
GROUPS = {
    "hw-frog": "hw-ostc-legacy", "hw-ostc": "hw-ostc-legacy",
    "mares-darwin": "mares-nemo-puck-darwin", "mares-nemo": "mares-nemo-puck-darwin",
    "mares-puck": "mares-nemo-puck-darwin", "oceanic-atom2": "pelagic-atom2",
    "oceanic-veo250": "pelagic-veo250", "oceanic-vtpro": "pelagic-vtpro",
    "reefnet-sensuspro": "reefnet-sensus", "reefnet-sensusultra": "reefnet-sensus",
    "shearwater-petrel": "shearwater", "shearwater-predator": "shearwater",
    "suunto-solution": "suunto-solution-eon", "suunto-eon": "suunto-solution-eon",
    "suunto-vyper2": "suunto-d9", "uwatec-aladin": "uwatec-aladin-memomouse",
    "uwatec-memomouse": "uwatec-aladin-memomouse", "garmin": "garmin-descent",
}
OBJECT_MODELS = {
    "Genius", "Horizon", "Puck Air 2", "Sirius", "Quad Ci", "Quad 2", "Sirius L",
    "Puck 4", "Puck Lite", "Puck Pro EZ", "Puck Pro Ultra",
}
# Mapping applies only to the pinned registry. Slots with no model are separate unknowns.
SLOT_GROUPS = {
    **dict.fromkeys((0,), "atomics-cobalt"),
    **dict.fromkeys((1,), "cressi-leonardo"),
    **dict.fromkeys((2,), "hw-ostc-legacy"),
    **dict.fromkeys((3, 23, 33, 34, 42, 43, 53), "hw-ostc3"),
    **dict.fromkeys((4, 5, 7, 8, 64), "mares-nemo-puck-darwin"),
    **dict.fromkeys((6, 9, 10, 25, 49, 51, 55, 56, 62, 63, 68, 69), "mares-iconhd"),
    **dict.fromkeys((11, 15, 21, 31, 32, 48, 50, 57, 73, 74, 75, 76, 77, 78, 83), "pelagic-atom2"),
    **dict.fromkeys((12, 13, 14, 54, 59, 71), "uwatec-smart"),
    **dict.fromkeys((16, 17), "suunto-vyper"),
    **dict.fromkeys((18, 19, 20), "suunto-d9"),
    **dict.fromkeys((22,), "pelagic-vtpro"),
    **dict.fromkeys((24, 30, 35, 37, 41, 52, 58, 67), "shearwater"),
    **dict.fromkeys((26, 36, 38, 39), "liquivision-lynx"),
    **dict.fromkeys((27, 46, 47, 85), "divesystem-idive"),
    **dict.fromkeys((28, 61, 72), "suunto-eonsteel"),
    **dict.fromkeys((29,), "reefnet-sensus"),
    **dict.fromkeys((40,), "pelagic-veo250"),
    **dict.fromkeys((44,), "divesoft-freedom"),
    **dict.fromkeys((45,), "xdeep-black"),
    **dict.fromkeys((60, 79), "cressi-goa"),
    **dict.fromkeys((65, 66, 81, 82), "garmin-descent"),
    **dict.fromkeys((70, 87), "mares-genius"),
    **dict.fromkeys((80,), "tusa-dc-solar-link"),
    **dict.fromkeys((86,), "pelagic-i330r"),
}


def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def facts_digest(rows: list[dict]) -> str:
    return digest(json.dumps(rows, sort_keys=True, ensure_ascii=False).encode())


def uncomment(text: str) -> str:
    """Remove comments but preserve line numbers for source locators."""
    return re.sub(r'/\*.*?\*/|//[^\n]*',
                  lambda m: re.sub(r'[^\n]', ' ', m.group()), text, flags=re.S)


def descriptor_facts(text: str) -> list[dict]:
    clean = uncomment(text)
    start = clean.index('g_descriptors[] = {')
    stop = clean.index('\n};', start)
    pattern = re.compile(
        r'\{\s*"([^"]+)"\s*,\s*"([^"]+)"\s*,\s*DC_FAMILY_(\w+)'
        r'\s*,\s*([^,]+),\s*([^,}]+)')
    rows = []
    for m in pattern.finditer(clean, start, stop):
        vendor, model, group, code, routes = m.groups()
        source_group = group.lower().replace('_', '-')
        family = GROUPS.get(source_group, source_group)
        if source_group == 'mares-iconhd' and model in OBJECT_MODELS:
            family = 'mares-genius'
        rows.append(dict(line=clean.count('\n', 0, m.start()) + 1,
                         vendor=vendor, model=model.strip(), source_family=source_group,
                         family=family, model_code=code.strip(),
                         routes=sorted(re.findall(r'DC_TRANSPORT_(\w+)', routes))))
    return rows


def garmin_facts(text: str) -> list[dict]:
    rows = []
    for n, line in enumerate(uncomment(text).splitlines(), 1):
        m = re.search(r'MODEL\("([^"]+)",\s*(\d+),\s*(true|false)\)', line)
        if m:
            rows.append(dict(line=n, vendor='Garmin', model=m[1], model_code=m[2],
                             source_family='garmin', family='garmin-descent',
                             routes=['MTP', 'USBSTORAGE'] if m[3] == 'true' else ['USBSTORAGE'],
                             mtp_capable=m[3] == 'true'))
    return rows


def registry_facts(text: str) -> list[dict]:
    rows = []
    for n, line in enumerate(text.splitlines(), 1):
        if not line.strip() or re.match(r'^D\d+ ', line):
            continue
        vendor, model = line[:19].strip(), line[19:48].strip()
        m = re.match(r'D(\d+)\s+r0\.\w+\s+(.*)', line[48:])
        if not m:
            raise ValueError(f'unparsed registry model row at line {n}')
        slot, link = int(m[1]), m[2]
        # These are transport types, not claims that any backend works here.
        if 's0.j' in link:
            routes = ['BLE']
        elif 's0.b0' in link:
            routes = ['USB']
        elif 's0.b(' in link:
            routes = ['BLUETOOTH']
        elif 's0.i0' in link:
            routes = ['IRDA']
        elif 's0.f0' in link:
            routes = ['USBSTORAGE']
        elif 's0.d0' in link:
            routes = ['MTP']
        elif 's0.c0' in link:
            routes = ['USBHID']
        else:
            routes = ['SERIAL']
        rows.append(dict(line=n, vendor=vendor, model=model, slot=slot,
                         family=SLOT_GROUPS[slot], routes=routes))
    return rows


def divemate_facts(text: str) -> list[dict]:
    """Extract model labels and slot numbers only, never driver implementation."""
    rows = []
    vendor = None
    for n, line in enumerate(text.splitlines(), 1):
        match = re.search(r'new \w+\("([^"\n]+)",\s*(.*)', line)
        if not match:
            continue
        slot_match = re.search(r'\.get\((\d+)\)', match[2])
        if not slot_match:
            if match[2].startswith('null'):
                vendor = match[1]
            continue
        slot = int(slot_match[1])
        if slot in (50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 61, 63, 64, 66,
                    67, 69, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79, 80, 81,
                    83, 84, 85, 86, 87):
            routes = ['BLE']
        elif slot in (23, 24, 30, 32, 33, 34, 35, 37, 41, 42, 43, 47):
            routes = ['BLUETOOTH']
        elif slot == 0:
            routes = ['USB']
        elif slot == 12:
            routes = ['IRDA']
        elif slot in (14, 28):
            routes = ['USBHID']
        elif slot in (44, 45, 65):
            routes = ['USBSTORAGE']
        elif slot == 82:
            routes = ['MTP']
        else:
            routes = ['SERIAL']
        rows.append(dict(line=n, vendor=vendor, model=match[1], slot=slot,
                         family=SLOT_GROUPS[slot], routes=routes))
    return rows


def function_body(text: str, anchor: str) -> str:
    """Small conservative stub check; source hashes still require manual review."""
    start = text.index(anchor)
    opening = text.index('{', start + len(anchor))
    depth = 1
    for offset in range(opening + 1, len(text)):
        if text[offset] == '{':
            depth += 1
        elif text[offset] == '}':
            depth -= 1
            if depth == 0:
                return uncomment(text[opening + 1:offset]).strip()
    raise ValueError(f'unclosed function body: {anchor}')


def stub_body(body: str) -> bool:
    return not body or bool(re.fullmatch(
        r'(?:return\s+)?(?:Err\s*\(.*\)|Ok\s*\(\s*(?:\(\)|Vec::new\(\)|vec!\[\])\s*\))\s*;?',
        body, re.S)) or bool(re.search(r'\b(?:todo|unimplemented)!\s*\(', body))


def safe_file(root: Path, name: str) -> Path:
    path = (root / name).resolve()
    if not path.is_relative_to(root.resolve()) or not path.is_file():
        raise ValueError(f'missing or external evidence path: {name}')
    return path


def validate(manifest: dict, root: Path) -> tuple[list[str], list[str]]:
    """Return integrity errors separately from unmet parity requirements."""
    errors, gaps = [], []
    if manifest.get('schema_version') != 1:
        return ['unsupported schema_version'], []
    families = manifest['families']
    ids = [f['id'] for f in families]
    if len(set(ids)) != len(ids) or set(ids) & SUPPLEMENTS:
        errors.append('duplicate family or supplement counted as a family')
    index = safe_file(root, 'docs/spec/families/README.md').read_text()
    # Only first-column rows in the family table count. References elsewhere do not.
    documented = set(re.findall(r'^\| \[([^\]]+)\.md\]\([^)]*\) \|', index, re.M))
    documented -= SUPPLEMENTS
    if documented != set(ids):
        errors.append(f'family index mismatch: {sorted(documented ^ set(ids))}')
    for source in manifest['sources']:
        rows = source['inventory']
        if source['count'] != len(rows) or source['facts_sha256'] != facts_digest(rows):
            errors.append(f"changed or incomplete pinned inventory: {source['id']}")
        if not re.fullmatch('[0-9a-f]{64}', source['sha256']):
            errors.append(f"invalid source digest: {source['id']}")
        for row in rows:
            if row['family'] not in ids or not row['routes']:
                errors.append(f"unmapped model/route: {source['id']}:{row['line']}")
    source_ids = [source['id'] for source in manifest['sources']]
    if len(source_ids) != len(set(source_ids)) or set(source_ids) != {
            'libdivecomputer', 'subsurface-libdc', 'garmin-models', 'divemate'}:
        errors.append('missing or duplicate required source inventory')
    if not families or not manifest['sources'] or any(not source['inventory'] for source in manifest['sources']):
        errors.append('empty coverage inventory')
    evidence = manifest['evidence']
    for key, item in evidence.items():
        try:
            path = safe_file(root, item['path'])
            data = path.read_bytes()
            if digest(data) != item['sha256']:
                errors.append(f'source changed since review: {key}')
            text = data.decode()
            if not item.get('registration'):
                errors.append(f'no module/feature registration evidence: {key}')
            for registration in item.get('registration', []):
                registered = safe_file(root, registration['path'])
                registered_data = registered.read_bytes()
                if not registration['path'].startswith('crates/') or registered.suffix not in ('.rs', '.toml'):
                    errors.append(f'invalid registration source: {key}')
                if digest(registered_data) != registration['sha256']:
                    errors.append(f'registration changed since review: {key}/{registration["path"]}')
                if not registration['anchors'] or any(a not in registered_data.decode() for a in registration['anchors']):
                    errors.append(f'missing registration anchor: {key}/{registration["path"]}')
            if item['stage'] not in STAGES or not item['review']:
                errors.append(f'invalid review: {key}')
            if not item['path'].startswith('crates/') or path.suffix != '.rs':
                errors.append(f'nonexecutable evidence: {key}')
            if item['stage'] == 'replay' and '/tests/' not in item['path']:
                errors.append(f'replay evidence is not an integration test: {key}')
            if item['stage'] != 'replay' and '/src/' not in item['path']:
                errors.append(f'implementation evidence is not source: {key}')
            for anchor in item['anchors']:
                if anchor not in text:
                    errors.append(f'missing source anchor in {key}: {anchor}')
            if not item['anchors']:
                errors.append(f'no reviewed source anchors: {key}')
            if not item.get('functions'):
                errors.append(f'no reviewed executable function: {key}')
            for anchor in item.get('functions', []):
                if 'fn ' not in anchor or stub_body(function_body(text, anchor)):
                    errors.append(f'stub or invalid function in {key}: {anchor}')
            if re.search(r'\b(todo!|unimplemented!)\s*\(', text):
                errors.append(f'stub in reviewed source: {key}')
            # Hashes deliberately require renewed manual review after every change.
            # Text scanning alone cannot prove a downloader or parser is functional.
        except (OSError, ValueError, KeyError, UnicodeError) as exc:
            errors.append(f'{key}: {exc}')
    for family in families:
        name = family['id']
        try:
            safe_file(root, family['spec'])
        except ValueError as exc:
            errors.append(str(exc))
        implementation = family.get('implementation')
        if implementation:
            try:
                expected = f"crates/divecomputer-protocol/src/{name.replace('-', '_')}"
                if implementation['source'] != expected:
                    errors.append(f'{name}: implementation source does not match family')
                safe_file(root, implementation['source'] + '/mod.rs')
                safe_file(root, implementation['synthetic_tests'])
                registration = safe_file(root, implementation['registration']).read_text()
                if f"pub mod {name.replace('-', '_')};" not in registration:
                    errors.append(f'{name}: missing implementation module registration')
                if not re.search(r'^' + re.escape(name) + r'\s*=\s*\[',
                                 safe_file(root, 'crates/divecomputer-protocol/Cargo.toml').read_text(), re.M):
                    errors.append(f'{name}: missing implementation feature')
            except (ValueError, KeyError) as exc:
                errors.append(f'{name}: invalid implementation inventory: {exc}')
        if family['status'] not in ('unimplemented', 'partial', 'complete'):
            errors.append(f'invalid family status: {name}')
        missing = []
        for stage in STAGES:
            refs = family['paths'].get(stage, [])
            if not refs:
                missing.append(stage)
            for ref in refs:
                if ref not in evidence or evidence[ref]['stage'] != stage:
                    errors.append(f'invalid {stage} evidence reference: {name}/{ref}')
        if missing:
            gaps.append(f"{name}: missing reviewed {', '.join(missing)}")
        recorded = [evidence[r] for r in family['paths'].get('replay', []) if r in evidence
                    and evidence[r].get('validation') == 'recorded-session']
        if not recorded:
            gaps.append(f'{name}: no recorded device session replay')
        for item in recorded:
            for field in ('fixture', 'provenance'):
                try:
                    fixture_path = safe_file(root, item[field])
                    if '/tests/' not in item[field] or not fixture_path.stat().st_size:
                        errors.append(f'{name}: empty or misplaced recorded replay {field}')
                    if digest(fixture_path.read_bytes()) != item[f'{field}_sha256']:
                        errors.append(f'{name}: changed recorded replay {field}')
                except (ValueError, KeyError) as exc:
                    errors.append(f'{name}: recorded replay {field}: {exc}')
        # Each inventory entry must attest every source-advertised transport route.
        # Model-name tables, UUID filters and a family-level parser do not satisfy this.
        required = {(s['id'], r['line'], route)
                    for s in manifest['sources'] for r in s['inventory']
                    if r['family'] == name for route in r['routes']}
        covered = set()
        for attestation in family['model_routes']:
            key = (attestation['source'], attestation['line'], attestation['route'])
            if key not in required or key in covered:
                errors.append(f'{name}: invalid or duplicate model route {key}')
            refs = attestation['paths']
            valid = True
            for stage in STAGES:
                if not refs.get(stage):
                    valid = False
                for ref in refs.get(stage, []):
                    if ref not in family['paths'].get(stage, []) or ref not in evidence or evidence[ref]['stage'] != stage:
                        valid = False
                    elif stage == 'replay' and evidence[ref].get('validation') != 'recorded-session':
                        valid = False
            if not valid or attestation.get('status') != 'complete':
                errors.append(f'{name}: unsupported model-route attestation {key}')
            else:
                covered.add(key)
        if required - covered:
            gaps.append(f'{name}: {len(required - covered)} model/transport obligations lack complete evidence')
        if family['status'] != 'complete':
            gaps.append(f"{name}: status is {family['status']}")
        elif missing or not recorded or required - covered:
            errors.append(f'{name}: complete status contradicts evidence')
    return errors, gaps


def verify_references(manifest: dict, reference_root: Path) -> list[str]:
    errors = []
    parsers = {'descriptor': descriptor_facts, 'garmin-models': garmin_facts,
               'registry': registry_facts, 'divemate': divemate_facts}
    for source in manifest['sources']:
        try:
            path = safe_file(reference_root, source['path'])
            data = path.read_bytes()
            if digest(data) != source['sha256']:
                errors.append(f"reference snapshot changed: {source['id']}")
            if parsers[source['format']](data.decode()) != source['inventory']:
                errors.append(f"reference inventory differs: {source['id']}")
        except (OSError, ValueError, KeyError, UnicodeError) as exc:
            errors.append(f"{source['id']}: {exc}")
    registry = reference_root / 'protocols/00-registry.txt'
    if registry.is_file():
        extracted = registry_facts(registry.read_text())
        primary = next(s['inventory'] for s in manifest['sources'] if s['format'] == 'divemate')
        key = lambda r: (r['model'], r['slot'], tuple(r['routes']))
        if sorted(map(key, extracted)) != sorted(map(key, primary)):
            errors.append('DiveMate registry extract disagrees with the primary model/slot/route inventory')
    return errors


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--audit', action='store_true', help='validate truthful inventory; allow known parity gaps')
    parser.add_argument('--reference-root', type=Path, help='also re-extract facts from the pinned local reference tree')
    args = parser.parse_args()
    try:
        manifest = json.loads((ROOT / 'docs/protocol-coverage.json').read_text())
        errors, gaps = validate(manifest, ROOT)
        if args.reference_root:
            errors += verify_references(manifest, args.reference_root)
    except (OSError, ValueError, KeyError, TypeError, AttributeError, IndexError) as exc:
        print(f'ERROR: {exc}', file=sys.stderr)
        return 2
    for error in errors:
        print(f'ERROR: {error}', file=sys.stderr)
    print(f"{len(manifest['families'])} documented protocol groups; "
          f"{sum(s['count'] for s in manifest['sources'])} source inventory entries "
          '(overlapping names and routes, not unique devices).')
    if args.audit:
        print(f'Inventory integrity: {"FAIL" if errors else "PASS"}; parity requirements unmet: {len(gaps)}.')
        print('Audit success does not mean device support or protocol parity.')
    else:
        for gap in gaps:
            print(f'GAP: {gap}')
        print(f'Protocol parity: {"FAIL" if errors or gaps else "PASS"}.')
    return 2 if errors else (0 if args.audit or not gaps else 1)


if __name__ == '__main__':
    sys.exit(main())
