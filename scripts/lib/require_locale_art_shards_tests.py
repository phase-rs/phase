#!/usr/bin/env python3
"""Tests for scripts/lib/require-locale-art-shards.sh, the web-build guard
against a stale locale card-art layout in the public dir.

The guard runs over a throwaway manifest and public dir in both modes:
`bundled` (deploy-cf.sh, which serves the shards from the bundle) and
`external` (build-selfhost-web.sh, which reads them from DATA_BASE_URL).
Needs bash and jq (both present on the CI runner); stdlib only.
"""
import json
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

GUARD = Path(__file__).with_name("require-locale-art-shards.sh")
ROOT = Path(__file__).resolve().parents[2]

SHARDS = [f"scryfall-images.v2.{lng}.shard-{p}.json" for lng in ("de", "zh") for p in ("0", "f")]
MANIFEST = ["card-data.de.json", "card-data.zh.json", "scryfall-printings.json"] + SHARDS
MODES = ("bundled", "external")


class RequireLocaleArtShardsTests(unittest.TestCase):
    def run_guard(self, mode, present):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            public = root / "public"
            public.mkdir()
            for name in present:
                (public / name).write_text("{}", encoding="utf-8")
            manifest = root / "data-files.json"
            manifest.write_text(json.dumps(MANIFEST), encoding="utf-8")
            return subprocess.run(
                ["bash", str(GUARD), mode, str(manifest), str(public)],
                capture_output=True, text=True, timeout=60)

    def error_lines(self, result):
        return [line for line in result.stderr.splitlines() if line.startswith("ERROR: ")]

    def test_complete_shards_without_whole_maps_pass_in_both_modes(self):
        for mode in MODES:
            result = self.run_guard(mode, SHARDS + ["card-data.de.json"])
            self.assertEqual(result.returncode, 0, f"{mode}: {result.stderr}")
            self.assertEqual(result.stderr, "", mode)

    def test_a_missing_declared_shard_fails_only_the_bundled_mode(self):
        missing = "scryfall-images.v2.zh.shard-f.json"
        present = [s for s in SHARDS if s != missing]
        result = self.run_guard("bundled", present)
        self.assertNotEqual(result.returncode, 0)
        errors = self.error_lines(result)
        self.assertEqual(len(errors), 1, result.stderr)
        self.assertIn(f"/{missing} ", errors[0])
        self.assertIn("./scripts/gen-scryfall-locale-images.sh", result.stderr)
        # No shard present at all: one error per declared shard, none for the
        # manifest's other entries, which this guard does not own.
        result = self.run_guard("bundled", [])
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(len(self.error_lines(result)), len(SHARDS), result.stderr)
        self.assertNotIn("card-data", result.stderr)
        for present_shards in (present, []):
            result = self.run_guard("external", present_shards)
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_a_leftover_whole_map_fails_both_modes(self):
        stale = ["scryfall-images.v2.de.json", "scryfall-images.v2.zh.json"]
        for mode in MODES:
            result = self.run_guard(mode, SHARDS + stale)
            self.assertNotEqual(result.returncode, 0, mode)
            errors = self.error_lines(result)
            self.assertEqual(len(errors), len(stale), f"{mode}: {result.stderr}")
            for name in stale:
                self.assertTrue(any(f"/{name} " in line for line in errors), f"{mode}: {result.stderr}")
            self.assertIn("./scripts/gen-scryfall-locale-images.sh", result.stderr)

    def test_neighbouring_files_are_not_whole_maps(self):
        neighbours = [
            "scryfall-images.v2.de.shard-0.json.br",
            "card-data.de.json",
            "scryfall-images.v2.json",
            "scryfall-images.v2.de.json.br",
        ]
        for mode in MODES:
            result = self.run_guard(mode, SHARDS + neighbours)
            self.assertEqual(result.returncode, 0, f"{mode}: {result.stderr}")

    def test_both_web_builds_call_the_guard_before_building(self):
        for script, mode in (("deploy-cf.sh", "bundled"), ("build-selfhost-web.sh", "external")):
            text = (ROOT / "scripts" / script).read_text(encoding="utf-8")
            calls = re.findall(r"^bash scripts/lib/require-locale-art-shards\.sh (\S+) data-files\.json client/public$",
                               text, re.MULTILINE)
            self.assertEqual(calls, [mode], script)
            guard_at = text.index("bash scripts/lib/require-locale-art-shards.sh")
            self.assertLess(guard_at, text.index("pnpm build"), script)
            self.assertLess(guard_at, text.index("./scripts/build-wasm.sh release"), script)


if __name__ == "__main__":
    unittest.main()
