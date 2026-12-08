#!/usr/bin/env python3
"""Tests for the per-oracle locale image shards, the generator's skip gate, its
map directory, and the workflows' locale cache path.

The CLI and generator cases run scripts/lib/localized-image-shards.py and
scripts/gen-scryfall-locale-images.sh as subprocesses. The generator cases
need bash and jq (both on the CI runner) and stub curl on PATH; stdlib only.
"""

import importlib.util
import json
import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SHARDS = Path(__file__).with_name("localized-image-shards.py")
GENERATOR = ROOT / "scripts" / "gen-scryfall-locale-images.sh"
MANIFEST = ROOT / "data-files.json"

SPEC = importlib.util.spec_from_file_location("localized_image_shards", SHARDS)
MODULE = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(MODULE)

LOCALES = ("de", "zh")
A = "a0000000-0000-4000-8000-000000000001"
A2 = "a0000000-0000-4000-8000-000000000002"
F = "f0000000-0000-4000-8000-000000000003"

# The card-content locales, as MTGJSON foreignData names them and as Scryfall
# tags their printings. The keys must equal the manifest's locale set.
LANGUAGES = {
    "de": ("German", "de"),
    "es": ("Spanish", "es"),
    "fr": ("French", "fr"),
    "it": ("Italian", "it"),
    "ja": ("Japanese", "ja"),
    "pt": ("Portuguese (Brazil)", "pt"),
    "zh": ("Chinese Simplified", "zhs"),
}


def face(tag):
    return {"small": f"{tag}-s", "normal": f"{tag}-n", "art_crop": f"{tag}-a"}


def manifest(width=1, locales=LOCALES):
    return ["card-names.json"] + [f"scryfall-images.v2.{l}.shard-{p}.json" for l in locales for p in MODULE.hex_prefixes(width)]


def manifest_locales():
    names = json.loads(MANIFEST.read_text(encoding="utf-8"))
    return tuple(sorted({m[1] for m in (re.fullmatch(r"scryfall-images\.v2\.([a-z]{2})\.shard-[0-9a-f]+\.json", n) for n in names) if m}))


def workflow_cache_paths(workflow):
    """The `path:` of the locale map cache's restore and save steps in one workflow."""
    text = (ROOT / ".github" / "workflows" / workflow).read_text(encoding="utf-8")
    steps = re.findall(r"- name: (?:Restore|Save) locale card-art maps\n(?:(?!\n      - name: ).)*?\n          path: (\S+)", text, re.S)
    return steps


class Family(unittest.TestCase):
    def test_real_manifest_lists_no_whole_map(self):
        names = json.loads(MANIFEST.read_text(encoding="utf-8"))
        self.assertEqual(len(manifest_locales()), 7)  # reach guard: the family names 7 locales
        self.assertEqual([n for n in names if re.fullmatch(r"scryfall-images\.v2\.[a-z]{2}\.json", n)], [])

    def test_complete(self):
        self.assertEqual(MODULE.shard_family(manifest(), "v2", LOCALES), 1)
        self.assertEqual(MODULE.shard_family(manifest(2), "v2", LOCALES), 2)

    def test_incomplete_mixed_and_wrong_locales(self):
        for bad in (manifest()[:-1], manifest() + ["scryfall-images.v2.de.shard-00.json"],
                    manifest(locales=("de",)), manifest(locales=("de", "zh", "fr"))):
            with self.assertRaises(ValueError):
                MODULE.shard_family(bad, "v2", LOCALES)

    def test_real_manifest(self):
        real = json.loads(MANIFEST.read_text(encoding="utf-8"))
        self.assertEqual(MODULE.shard_family(real, "v2", ("de", "es", "fr", "it", "ja", "pt", "zh")), 1)


class Project(unittest.TestCase):
    def test_partition(self):
        image_map = {
            "p1": {"id": "l1", "faces": [face("1")], "oracle_id": A},
            "p2": {"id": "l2", "faces": [face("2")], "oracle_id": A},
            "p3": {"id": "l3", "faces": [face("3"), face("3b")], "oracle_id": A2},
            "p4": {"id": "l4", "faces": [face("4")], "oracle_id": F},
        }
        shards = MODULE.project(image_map, 1)
        self.assertEqual(sorted(shards), MODULE.hex_prefixes(1))
        self.assertEqual(shards["a"], {A: {"p1": {"id": "l1", "faces": [face("1")]}, "p2": {"id": "l2", "faces": [face("2")]}},
                                       A2: {"p3": {"id": "l3", "faces": [face("3"), face("3b")]}}})
        self.assertEqual(shards["f"], {F: {"p4": {"id": "l4", "faces": [face("4")]}}})
        self.assertEqual(shards["0"], {})
        MODULE.validate_partition(image_map, shards, 1)
        moved = dict(shards, a={A: shards["a"][A]}, f={**shards["f"], A2: shards["a"][A2]})
        with self.assertRaises(ValueError):
            MODULE.validate_partition(image_map, moved, 1)

    def test_rejects_bad_oracles(self):
        for oracle in (None, "", A.upper(), "not-a-uuid", "g" + A[1:]):
            with self.assertRaises(ValueError):
                MODULE.project({"p": {"id": "l", "faces": [face("x")], "oracle_id": oracle}}, 1)

    def test_render_is_deterministic(self):
        one = {A: {"p2": {"id": "l2", "faces": [face("2")]}, "p1": {"id": "l1", "faces": [face("1")]}}}
        two = {A: {"p1": {"id": "l1", "faces": [face("1")]}, "p2": {"id": "l2", "faces": [face("2")]}}}
        self.assertEqual(MODULE.render(one), MODULE.render(two))
        self.assertTrue(MODULE.render(one).endswith(b"\n"))


class Cli(unittest.TestCase):
    def run_cli(self, root, *extra):
        return subprocess.run([sys.executable, "-I", str(SHARDS), "--maps", str(root / "maps"),
                               "--output", str(root), "--manifest", str(root / "data-files.json"), "--locales", *LOCALES, *extra],
                              capture_output=True, text=True)

    def setup_root(self, root):
        (root / "data-files.json").write_text(json.dumps(manifest()))
        (root / "maps").mkdir()
        (root / "maps" / "scryfall-images.v2.de.json").write_text(json.dumps({"p1": {"id": "l1", "faces": [face("1")], "oracle_id": A}}))
        (root / "maps" / "scryfall-images.v2.zh.json").write_text(json.dumps({}))

    def test_publish_check_and_fail_closed(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            self.setup_root(root)
            self.assertNotEqual(self.run_cli(root, "--check").returncode, 0)
            r = self.run_cli(root)
            self.assertEqual(r.returncode, 0, r.stderr)
            names = sorted(p.name for p in root.glob("scryfall-images.v2.*.shard-*.json"))
            self.assertEqual(len(names), 32)
            for prefix in MODULE.hex_prefixes(1):  # V-A8: an empty locale still yields its family
                self.assertEqual(json.loads((root / f"scryfall-images.v2.zh.shard-{prefix}.json").read_text()), {})
            self.assertEqual(self.run_cli(root, "--check").returncode, 0)
            before = {p.name: p.read_bytes() for p in root.glob("*.shard-*.json")}

            # de gains a valid entry in its previously empty prefix f, so publishing
            # de alone would change de's bytes; then zh breaks. zh is the last locale.
            de_map = {"p1": {"id": "l1", "faces": [face("1")], "oracle_id": A},
                      "p5": {"id": "l5", "faces": [face("5")], "oracle_id": F}}
            (root / "maps" / "scryfall-images.v2.de.json").write_text(json.dumps(de_map))
            self.assertNotEqual(MODULE.render(MODULE.project(de_map, 1)["f"]), before["scryfall-images.v2.de.shard-f.json"])
            (root / "maps" / "scryfall-images.v2.zh.json").write_text(json.dumps({"p9": {"id": "l9", "faces": [face("9")]}}))
            r = self.run_cli(root)
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("p9", r.stderr)
            self.assertEqual({p.name: p.read_bytes() for p in root.glob("*.shard-*.json")}, before)
            self.assertEqual(list(root.glob(".*.tmp")), [])
            self.assertNotEqual(self.run_cli(root, "--check").returncode, 0)

    def test_width_change_removes_old_width_shards(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            self.setup_root(root)
            self.assertEqual(self.run_cli(root).returncode, 0)
            self.assertEqual(len(list(root.glob("scryfall-images.v2.*.shard-?.json"))), 32)
            (root / "data-files.json").write_text(json.dumps(manifest(2)))
            self.assertNotEqual(self.run_cli(root, "--check").returncode, 0)
            r = self.run_cli(root)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(sorted(p.name for p in root.glob("scryfall-images.v2.*.shard-*.json")),
                             sorted(f"scryfall-images.v2.{l}.shard-{p}.json" for l in LOCALES for p in MODULE.hex_prefixes(2)))
            for locale in LOCALES:  # reach guard: removing old-width shards leaves the maps
                self.assertTrue((root / "maps" / f"scryfall-images.v2.{locale}.json").is_file())
            self.assertEqual(self.run_cli(root, "--check").returncode, 0)

    def test_check_reports_a_missing_shard_without_reading_the_maps(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            self.setup_root(root)
            self.assertEqual(self.run_cli(root).returncode, 0)
            (root / "maps" / "scryfall-images.v2.de.json").write_text("invalid JSON")
            # Reach guard: with every shard present, --check reads the maps and fails on the broken one.
            r = self.run_cli(root, "--check")
            self.assertEqual(r.returncode, 2, r.stderr)
            (root / "scryfall-images.v2.zh.shard-0.json").unlink()
            r = self.run_cli(root, "--check")
            self.assertEqual(r.returncode, 1, r.stderr)
            self.assertEqual(r.stderr, "")


class Generator(unittest.TestCase):
    """gen-scryfall-locale-images.sh's skip gate, re-projection and cold run."""

    ORACLE = "c0ffee00-0000-4000-8000-000000000001"
    OTHER = "50000000-0000-4000-8000-000000000002"

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        self.output = self.root / "public"
        self.output.mkdir()
        self.maps = self.root / "maps"
        self.no_sets = self.root / "no-sets"
        self.no_sets.mkdir()
        stubs = self.root / "bin"
        stubs.mkdir()
        self.curl_marker = self.root / "curl-invoked"
        (stubs / "curl").write_text('#!/bin/sh\ntouch "$CURL_MARKER"\necho 200\n')
        (stubs / "curl").chmod(0o755)
        self.path = f"{stubs}{os.pathsep}{os.environ['PATH']}"
        self.locales = manifest_locales()
        self.assertEqual(self.locales, tuple(sorted(LANGUAGES)))

    def tearDown(self):
        self.temporary.cleanup()

    def generate(self, *, bulk, sets):
        result = subprocess.run(
            ["bash", str(GENERATOR)], cwd=self.root, capture_output=True, text=True, timeout=120,
            env={**os.environ, "PATH": self.path, "CURL_MARKER": str(self.curl_marker),
                 "SCRYFALL_LOCALE_IMAGES_OUTPUT_DIR": str(self.output),
                 "SCRYFALL_LOCALE_IMAGES_MAP_DIR": str(self.maps),
                 "SCRYFALL_ALL_CARDS_FILE": str(bulk), "MTGJSON_ALL_SETS_DIR": str(sets)})
        return result.returncode, result.stdout + result.stderr, result.stderr

    def write_maps(self, *, stamped, into=None):
        into = into or self.maps
        into.mkdir(exist_ok=True)
        for locale in self.locales:
            image_map = {
                "en-a": {"id": f"{locale}-a", "faces": [face(f"{locale}-a")], "oracle_id": self.ORACLE},
                "en-b": {"id": f"{locale}-b", "faces": [face(f"{locale}-b")], "oracle_id": self.OTHER},
            }
            if not stamped:
                image_map = {key: {k: v for k, v in entry.items() if k != "oracle_id"} for key, entry in image_map.items()}
            (into / f"scryfall-images.v2.{locale}.json").write_text(json.dumps(image_map))
        (into / "scryfall-images.v2.fallback.json").write_text(json.dumps(
            {"schema_version": "v2", "algorithm": "same-card-localized-printing-v1", "locales": list(self.locales)}))

    def project_current(self):
        result = subprocess.run([sys.executable, "-I", str(SHARDS), "--maps", str(self.maps), "--output", str(self.output), "--manifest", str(MANIFEST),
                                 "--locales", *self.locales], capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        return self.snapshot()

    def snapshot(self):
        return {f"{directory.name}/{path.name}": path.read_bytes() for directory in (self.maps, self.output) for path in sorted(directory.iterdir())}

    def family(self):
        return sorted(name for name in json.loads(MANIFEST.read_text(encoding="utf-8"))
                      if re.fullmatch(r"scryfall-images\.v2\.[a-z]{2}\.shard-[0-9a-f]+\.json", name))

    def test_skips_when_every_map_and_shard_is_current(self):
        self.write_maps(stamped=True)
        before = self.project_current()
        self.assertEqual(len(before), 7 + 1 + 112)
        self.assertEqual(sorted(p.name for p in self.output.iterdir()), self.family())
        unreadable = self.root / "unreadable-bulk.json"
        unreadable.write_text("invalid JSON")
        status, log, _stderr = self.generate(bulk=unreadable, sets=self.no_sets)
        self.assertEqual(status, 0, log)
        self.assertIn("Skipping generation", log)
        self.assertNotIn("Re-projecting", log)
        self.assertFalse(self.curl_marker.exists())
        self.assertEqual(self.snapshot(), before)

    def test_reprojects_stale_and_deleted_shards_without_the_bulk_source(self):
        self.write_maps(stamped=True)
        before = self.project_current()
        deleted = self.output / f"scryfall-images.v2.de.shard-{self.ORACLE[0]}.json"
        edited = self.output / f"scryfall-images.v2.zh.shard-{self.OTHER[0]}.json"
        self.assertNotEqual(json.loads(deleted.read_text()), {})
        self.assertNotEqual(json.loads(edited.read_text()), {})
        deleted.unlink()
        edited.write_text("{}\n")
        absent = self.root / "absent-bulk.json"
        status, log, _stderr = self.generate(bulk=absent, sets=self.no_sets)
        self.assertEqual(status, 0, log)
        self.assertIn("Re-projecting", log)
        self.assertNotIn("Skipping", log)
        self.assertFalse(absent.exists())
        self.assertFalse(self.curl_marker.exists())
        self.assertEqual(self.snapshot(), before)

    def test_cached_maps_alone_reproject_the_whole_family(self):
        # The CI cache holds MAP_DIR only: a hit restores the maps and no shard.
        self.write_maps(stamped=True)
        before = self.project_current()
        for path in self.output.iterdir():
            path.unlink()
        absent = self.root / "absent-bulk.json"
        status, log, _stderr = self.generate(bulk=absent, sets=self.no_sets)
        self.assertEqual(status, 0, log)
        self.assertIn("Re-projecting", log)
        self.assertFalse(absent.exists())
        self.assertFalse(self.curl_marker.exists())
        self.assertEqual(self.snapshot(), before)

    def test_skip_path_removes_whole_maps_left_in_the_published_directory(self):
        self.write_maps(stamped=True)
        before = self.project_current()
        self.write_maps(stamped=True, into=self.output)  # an earlier generator's published maps and marker
        self.assertEqual(len(list(self.output.iterdir())), 112 + 7 + 1)
        unreadable = self.root / "unreadable-bulk.json"
        unreadable.write_text("invalid JSON")
        status, log, _stderr = self.generate(bulk=unreadable, sets=self.no_sets)
        self.assertEqual(status, 0, log)
        self.assertIn("Skipping generation", log)
        self.assertEqual(sorted(p.name for p in self.output.iterdir()), self.family())
        self.assertEqual(self.snapshot(), before)

    def test_refuses_one_directory_for_maps_and_shards(self):
        self.maps = self.output
        self.write_maps(stamped=True)
        maps = sorted(p.name for p in self.output.iterdir())
        status, log, stderr = self.generate(bulk=self.root / "absent-bulk.json", sets=self.no_sets)
        self.assertNotEqual(status, 0, log)
        self.assertIn("name one directory", stderr)
        self.assertEqual(sorted(p.name for p in self.output.iterdir()), maps)

    def test_unstamped_maps_under_a_valid_marker_regenerate(self):
        self.write_maps(stamped=False)
        status, log, stderr = self.generate(bulk=self.root / "absent-bulk.json", sets=self.no_sets)
        self.assertNotEqual(status, 0, log)
        self.assertNotIn("Skipping", log)
        self.assertNotIn("Re-projecting", log)
        self.assertIn("no set files found", stderr)

    def test_cold_run_emits_stamped_maps_and_the_complete_shard_family(self):
        sets = self.root / "allsets"
        sets.mkdir()
        foreign = [{"language": language, "identifiers": {"scryfallId": f"{locale}-print"}}
                   for locale, (language, _lang) in LANGUAGES.items()]
        (sets / "TST.json").write_text(json.dumps({"data": {"cards": [
            {"name": "Probe", "identifiers": {"scryfallId": "en-print"}, "foreignData": foreign}]}}))

        def record(card_id, lang, tag):
            return {"object": "card", "id": card_id, "lang": lang, "oracle_id": self.ORACLE, "layout": "normal",
                    "name": "Probe", "image_status": "highres_scan", "image_uris": face(f"https://cards.test/{tag}")}

        bulk = self.root / "all-cards.json"
        bulk.write_text(json.dumps([record("en-print", "en", "en")] + [
            record(f"{locale}-print", lang, locale) for locale, (_language, lang) in LANGUAGES.items()]))
        # Whole maps and the marker an earlier generator published are no family member: a cold run must remove them too.
        self.write_maps(stamped=False, into=self.output)
        status, log, _stderr = self.generate(bulk=bulk, sets=sets)
        self.assertEqual(status, 0, log)
        self.assertTrue(self.curl_marker.exists())

        family = self.family()
        self.assertEqual(len(family), 112)
        self.assertEqual(sorted(p.name for p in self.output.iterdir()), family)
        self.assertEqual(sorted(p.name for p in self.maps.iterdir()),
                         sorted([f"scryfall-images.v2.{locale}.json" for locale in self.locales] + ["scryfall-images.v2.fallback.json"]))
        for locale in self.locales:
            entry = {"id": f"{locale}-print", "faces": [face(f"https://cards.test/{locale}")]}
            image_map = json.loads((self.maps / f"scryfall-images.v2.{locale}.json").read_text(encoding="utf-8"))
            self.assertEqual(image_map, {"en-print": {**entry, "oracle_id": self.ORACLE}})
            for prefix in MODULE.hex_prefixes(1):
                shard = json.loads((self.output / f"scryfall-images.v2.{locale}.shard-{prefix}.json").read_text(encoding="utf-8"))
                self.assertEqual(shard, {self.ORACLE: {"en-print": entry}} if prefix == self.ORACLE[0] else {})


class WorkflowCache(unittest.TestCase):
    """deploy.yml and release.yml cache the generator's map directory, which its skip gate reads."""

    def test_restore_and_save_paths_are_the_generators_map_directory(self):
        default = re.search(r'^MAP_DIR="\$\{SCRYFALL_LOCALE_IMAGES_MAP_DIR:-([^}]+)\}"$', GENERATOR.read_text(encoding="utf-8"), re.M)
        self.assertIsNotNone(default)
        for workflow in ("deploy.yml", "release.yml"):
            self.assertEqual(workflow_cache_paths(workflow), [default[1], default[1]], workflow)


if __name__ == "__main__":
    unittest.main()
