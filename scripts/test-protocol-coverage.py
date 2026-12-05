"""Negative integrity checks for the coverage gate. Run with Python's unittest runner."""
import importlib.util
import json
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location('coverage_gate', ROOT / 'scripts/check-protocol-coverage.py')
GATE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(GATE)


class CoverageGateTests(unittest.TestCase):
    def setUp(self):
        self.manifest = json.loads((ROOT / 'docs/protocol-coverage.json').read_text())

    def test_current_inventory_is_valid_but_incomplete(self):
        errors, gaps = GATE.validate(self.manifest, ROOT)
        self.assertEqual(errors, [])
        self.assertTrue(gaps)

    def test_cannot_claim_complete_without_model_route_evidence(self):
        self.manifest['families'][0]['status'] = 'complete'
        errors, _ = GATE.validate(self.manifest, ROOT)
        self.assertTrue(any('complete status contradicts' in error for error in errors))

    def test_missing_source_cannot_count_as_implementation(self):
        self.manifest['families'][0]['implementation']['source'] = 'docs/spec/families'
        errors, _ = GATE.validate(self.manifest, ROOT)
        self.assertTrue(any('implementation' in error for error in errors))

    def test_changed_review_hash_is_rejected(self):
        evidence = next(iter(self.manifest['evidence'].values()))
        evidence['sha256'] = '0' * 64
        errors, _ = GATE.validate(self.manifest, ROOT)
        self.assertTrue(any('source changed since review' in error for error in errors))

    def test_required_reference_inventory_cannot_disappear(self):
        self.manifest['sources'].pop()
        errors, _ = GATE.validate(self.manifest, ROOT)
        self.assertTrue(any('required source inventory' in error for error in errors))


if __name__ == '__main__':
    unittest.main()
