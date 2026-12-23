#!/usr/bin/env python3
"""Tests for scripts/lib/upload-data-files.sh, the bounded-parallel R2 manifest upload.

The helper runs over a throwaway manifest with stub `wrangler` and `brotli`
binaries on PATH: the wrangler stub records each uploaded key and how many
uploads were in flight when it started; the brotli stub copies its input.
Needs bash, GNU xargs and jq (all present on the CI runner); stdlib only.
"""
import json
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

HELPER = Path(__file__).with_name("upload-data-files.sh")
ROOT = Path(__file__).resolve().parents[2]

WRANGLER_STUB = """#!/bin/sh
# wrangler r2 object put <key> --file <file> ...
key="$4"
mkdir "$INFLIGHT/$$" && n=$(ls "$INFLIGHT" | wc -l) && echo "$n" >> "$PEAK_LOG"
sleep 0.3
rmdir "$INFLIGHT/$$"
case "$key" in *"$FAIL_KEY"*) [ -n "$FAIL_KEY" ] && { echo "stub: API error" >&2; exit 1; } ;; esac
echo "$key" >> "$UPLOAD_LOG"
"""
# brotli -q 9 -c <file>: the file is the fourth argument. Always stubbed, so the
# test does not depend on brotli being installed on the runner.
BROTLI_STUB = '#!/bin/sh\ncat "$4"\n'
FAILING_BROTLI = "#!/bin/sh\nexit 1\n"


class UploadDataFilesTests(unittest.TestCase):
    def run_helper(self, present, manifest, *, fail_key="", brotli_fails=False, jobs="4"):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            public, work, stubs, inflight = root / "public", root / "work", root / "bin", root / "inflight"
            for d in (public, work, stubs, inflight):
                d.mkdir()
            for name in present:
                (public / name).write_text("{}", encoding="utf-8")
            (root / "data-files.json").write_text(json.dumps(manifest), encoding="utf-8")
            (stubs / "wrangler").write_text(WRANGLER_STUB, encoding="utf-8")
            (stubs / "brotli").write_text(FAILING_BROTLI if brotli_fails else BROTLI_STUB, encoding="utf-8")
            for stub in stubs.iterdir():
                stub.chmod(0o755)
            log, peak = root / "uploads", root / "peak"
            result = subprocess.run(
                ["bash", str(HELPER), str(root / "data-files.json"), str(public), "bucket/staging", str(work), "wrangler"],
                env={**os.environ, "PATH": f"{stubs}{os.pathsep}{os.environ['PATH']}", "BEST_EFFORT_DATA_FILES": "combo-table.json",
                     "DATA_UPLOAD_JOBS": jobs, "INFLIGHT": str(inflight), "UPLOAD_LOG": str(log), "PEAK_LOG": str(peak),
                     "FAIL_KEY": fail_key},
                capture_output=True, text=True, timeout=120)
            uploads = log.read_text().split() if log.exists() else []
            peaks = [int(x) for x in peak.read_text().split()] if peak.exists() else []
        return result, uploads, peaks

    def test_uploads_every_present_entry_in_parallel(self):
        names = [f"f{i:02}.json" for i in range(12)]
        result, uploads, peaks = self.run_helper(names, names + ["combo-table.json"])
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(sorted(uploads), sorted(f"bucket/staging/{n}" for n in names))
        self.assertIn("::warning::Best-effort data file", result.stdout)
        self.assertGreaterEqual(max(peaks), 2)
        self.assertLessEqual(max(peaks), 4)

    def test_missing_required_files_fail_before_any_upload(self):
        # One missing entry sits after present ones in manifest order, so a
        # loop that uploads until the first missing file leaves a non-empty log.
        names = [f"f{i:02}.json" for i in range(12)]
        missing = {names[5], names[-1]}
        result, uploads, _ = self.run_helper([n for n in names if n not in missing], names)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(uploads, [])
        errors = [line for line in result.stdout.splitlines() if line.startswith("::error::Expected data file ")]
        for name in sorted(missing):
            self.assertTrue(any(line.endswith(f"/{name} was not generated") for line in errors), result.stdout)

    def test_duplicate_entry_fails_before_any_upload(self):
        # Two workers given one entry share its work file: one's compression
        # truncates the file while the other's upload reads it.
        names = ["dup.json", "x.json", "dup.json"]
        result, uploads, _ = self.run_helper(["dup.json", "x.json"], names)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(uploads, [])
        errors = [line for line in result.stdout.splitlines() if line.startswith("::error::Duplicate entry ")]
        self.assertEqual(len(errors), 1, result.stdout)
        self.assertIn(" dup.json ", errors[0])

    def test_present_best_effort_entry_is_uploaded(self):
        names = [f"f{i:02}.json" for i in range(3)] + ["combo-table.json"]
        result, uploads, _ = self.run_helper(names, names)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("bucket/staging/combo-table.json", uploads)
        self.assertNotIn("::warning::", result.stdout)

    def test_a_failed_upload_or_compression_fails_the_step(self):
        names = [f"f{i:02}.json" for i in range(6)]
        result, uploads, _ = self.run_helper(names, names, fail_key="f03.json")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("f03.json", result.stdout)
        self.assertNotIn("bucket/staging/f03.json", uploads)
        result, uploads, _ = self.run_helper(names, names, brotli_fails=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(uploads, [])

    def test_both_publish_jobs_call_the_helper(self):
        old_loop_puts = ('r2 object put "phase-rs-data/staging/$f"', 'r2 object put "phase-rs-data/$f"')
        for workflow, prefix in (("deploy.yml", '"phase-rs-data/staging"'), ("release.yml", '"phase-rs-data"')):
            text = (ROOT / ".github/workflows" / workflow).read_text(encoding="utf-8")
            calls = re.findall(r"bash scripts/lib/upload-data-files\.sh data-files\.json client/public (\S+) ", text)
            self.assertEqual(calls, [prefix], workflow)
            # An inline manifest loop left beside the helper call would upload twice.
            for put in old_loop_puts:
                self.assertFalse(put in text, f"{workflow} still has the inline loop's `{put}`")


if __name__ == "__main__":
    unittest.main()
