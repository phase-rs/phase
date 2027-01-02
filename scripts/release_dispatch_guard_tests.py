#!/usr/bin/env python3
"""Tests for release.yml's publication guards.

The recovery-dispatch guard decides whether a `workflow_dispatch` run may
publish the tag it asks for, the asset-name check decides whether what the
release publishes is what a desktop downloads, and the job graph decides that
phase-server:latest moves only after the data manifest it boots from is
published. All get discriminating tests rather than smoke tests.

The dispatch guard's shell is `scripts/require-tag-ref-dispatch.sh` itself --
the same file the workflow step runs. The asset-name check has no script of its
own, so its tests decode the step's `run` with `yaml.safe_load`, the way GitHub
reads it, and execute that over a stub checkout. Nothing here re-types either.
"""

from __future__ import annotations

import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
GUARD = ROOT / "scripts/require-tag-ref-dispatch.sh"
WORKFLOW = ROOT / ".github/workflows/release.yml"
CONTRACT = ROOT / "packaging/desktop-platforms.txt"


def dispatch(**env: str) -> subprocess.CompletedProcess:
    return subprocess.run(
        ["bash", str(GUARD)],
        env={"PATH": "/usr/bin:/bin", **env},
        capture_output=True, text=True,
    )


class RecoveryDispatchGuardTests(unittest.TestCase):
    def test_branch_ref_is_rejected(self) -> None:
        r = dispatch(REF_TYPE="branch", REF_NAME="main", INPUT_TAG="v0.72.0")
        self.assertEqual(r.returncode, 1)
        self.assertIn("::error::", r.stdout)
        self.assertIn("not from branch 'main'", r.stdout)

    def test_tag_ref_releasing_a_different_tag_is_rejected(self) -> None:
        # The environment admits any policy-matching tag, but the steps that
        # follow release `inputs.tag`. Without this, a run started from v0.71.0
        # publishes v0.72.0.
        r = dispatch(REF_TYPE="tag", REF_NAME="v0.71.0", INPUT_TAG="v0.72.0")
        self.assertEqual(r.returncode, 1)
        self.assertIn("::error::", r.stdout)
        self.assertIn("v0.71.0", r.stdout)
        self.assertIn("v0.72.0", r.stdout)

    def test_tag_ref_matching_the_requested_release_is_accepted(self) -> None:
        r = dispatch(REF_TYPE="tag", REF_NAME="v0.72.0", INPUT_TAG="v0.72.0")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertNotIn("::error::", r.stdout)

    def test_the_two_rejections_are_distinguishable(self) -> None:
        # Distinct messages, so neither failure mode hides behind the other and
        # an operator learns which precondition they tripped.
        branch = dispatch(REF_TYPE="branch", REF_NAME="main", INPUT_TAG="v0.72.0").stdout
        mismatch = dispatch(REF_TYPE="tag", REF_NAME="v0.71.0", INPUT_TAG="v0.72.0").stdout
        self.assertNotEqual(branch, mismatch)

    def test_a_missing_input_fails_rather_than_comparing_empty_strings(self) -> None:
        r = dispatch(REF_TYPE="tag", REF_NAME="v0.72.0")
        self.assertNotEqual(r.returncode, 0)

    def test_the_workflow_runs_this_guard_on_the_dispatch_path(self) -> None:
        # Without this the tests above could pass while the workflow no longer
        # calls the guard, or no longer gives it the values it branches on.
        text = WORKFLOW.read_text(encoding="utf-8")
        step = re.search(
            r"- name: Require a tag ref for recovery dispatches\n(.*?)(?=\n      - )",
            text, re.S)
        self.assertIsNotNone(step, "release.yml has no recovery-dispatch guard step")
        body = step.group(1)
        self.assertIn("if: github.event_name == 'workflow_dispatch'", body)
        self.assertIn("run: ./scripts/require-tag-ref-dispatch.sh", body)
        for var, expr in (
            ("REF_TYPE", "github.ref_type"),
            ("REF_NAME", "github.ref_name"),
            ("INPUT_TAG", "inputs.tag"),
        ):
            self.assertRegex(body, rf"{var}:\s*\$\{{\{{\s*{expr}\s*\}}\}}")


class DesktopDownloadNameTests(unittest.TestCase):
    """The release must publish the filenames the desktop shell downloads.

    The built artifacts and the upload list are both publisher-side spellings:
    rename a pair in both and they still agree while the canonical URL 404s.
    native_engine.rs fetches `phase-server-slim-<triple>`, plus `.exe` on
    windows, and that name plus `.minisig`; the contract's os/triple columns
    are what CI already holds that mapping to.
    """

    @classmethod
    def setUpClass(cls) -> None:
        steps = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]["release"]["steps"]
        runs = [str(step.get("run", "")) for step in steps]
        cls.check = cls._only(runs, "artifacts/phase-server-slim-*/*")
        listing = re.search(r"cat <<'EOF'\n(.*?)\n *EOF\n", cls._only(runs, "files<<EOF"), re.S)
        assert listing, "release.yml's asset list is no longer a heredoc"
        cls.assets = listing.group(1).split()

    @staticmethod
    def _only(runs: list[str], needle: str) -> str:
        found = [run for run in runs if needle in run]
        assert len(found) == 1, f"{len(found)} release steps contain {needle!r}"
        return found[0]

    def publish(self, assets: list[str]) -> subprocess.CompletedProcess:
        """Runs the shipped check over a checkout whose built artifacts and
        upload list are both `assets` -- the agreement it has to see past."""
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            (work / CONTRACT.relative_to(ROOT).parent).mkdir()
            (work / CONTRACT.relative_to(ROOT)).write_bytes(CONTRACT.read_bytes())
            for asset in assets:
                (work / asset).parent.mkdir(parents=True, exist_ok=True)
                (work / asset).write_text("", encoding="utf-8")
            return subprocess.run(
                ["bash", "-c", self.check], cwd=work,
                env={"PATH": os.environ["PATH"], "RELEASE_FILES": "\n".join(assets)},
                capture_output=True, text=True, timeout=60,
            )

    def test_the_shipped_asset_list_publishes_every_canonical_download(self) -> None:
        # The names are printed, so this passing cannot be a check that never ran.
        result = self.publish(self.assets)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        printed = re.search(r"desktop download names: (.*)", result.stdout)
        self.assertIsNotNone(printed, result.stdout)
        rows = [line.split("#")[0].split() for line in CONTRACT.read_text(encoding="utf-8").splitlines()]
        self.assertEqual(
            sorted(printed.group(1).split()),
            sorted(f"phase-server-slim-{triple}{'.exe' if platform == 'windows' else ''}"
                   for platform, _arch, triple in (row for row in rows if row)),
        )

    def test_a_renamed_pair_the_upload_list_agrees_with_is_rejected(self) -> None:
        # What the artifact/list check cannot see: both publisher-side spellings
        # agree, and every desktop on that platform asks for a name nobody
        # published. The release is immutable, so it has to fail before create.
        canonical = "phase-server-slim-aarch64-apple-darwin"
        result = self.publish([a.replace(canonical, f"{canonical}-renamed") for a in self.assets])
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        for missing in (canonical, f"{canonical}.minisig"):
            self.assertIn(f"::error::no release asset is published as {missing}, which", result.stdout)


class ServerLatestPromotionTests(unittest.TestCase):
    """phase-server:latest must not move before its data manifest exists.

    A container started from `:latest` fetches `release-server-vX.Y.Z.json`
    and its `.minisig` on boot; pushed earlier, it 404s and crash-loops (#13171).
    These read every job's `needs`, so the order is GitHub's, not file order.
    """

    @classmethod
    def setUpClass(cls) -> None:
        cls.jobs = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]

    @staticmethod
    def _texts(job: dict):
        """Every step's `run` and `with:` value, with the job's IMAGE_NAME
        expanded, so a `:latest` push is seen however it is spelled."""
        image = str(job.get("env", {}).get("IMAGE_NAME", ""))
        image = image.replace("${{ github.repository_owner }}", "phase-rs")
        for step in job.get("steps", []):
            values = [step.get("run", "")] + list((step.get("with") or {}).values())
            for value in values:
                text = str(value)
                for spelling in ("${{ env.IMAGE_NAME }}", "${IMAGE_NAME}", "$IMAGE_NAME"):
                    text = text.replace(spelling, image)
                yield text

    def publishes_server_latest(self, job: dict) -> bool:
        return any("/phase-server:latest" in text for text in self._texts(job))

    def ancestors(self, name: str) -> set[str]:
        seen: set[str] = set()
        pending = [name]
        while pending:
            needs = self.jobs[pending.pop()].get("needs", [])
            for parent in [needs] if isinstance(needs, str) else needs:
                if parent not in seen:
                    seen.add(parent)
                    pending.append(parent)
        return seen

    def manifest_publishers(self) -> list[str]:
        return [name for name, job in self.jobs.items()
                if any("phase-rs-data/desktop/" in str(step.get("run", ""))
                       for step in job.get("steps", []))]

    def latest_publishers(self) -> list[str]:
        found = [name for name, job in self.jobs.items() if self.publishes_server_latest(job)]
        self.assertTrue(found, "no job publishes phase-server:latest")
        return found

    def test_the_data_manifest_is_published_by_exactly_one_job(self) -> None:
        publishers = self.manifest_publishers()
        self.assertEqual(len(publishers), 1, publishers)
        runs = [str(step.get("run", "")) for step in self.jobs[publishers[0]]["steps"]]
        upload = next(run for run in runs if "phase-rs-data/desktop/" in run)
        self.assertIn('phase-rs-data/desktop/$MANIFEST.minisig"', upload)
        self.assertIn('phase-rs-data/desktop/$MANIFEST"', upload)

    def test_server_latest_is_only_published_after_the_data_manifest(self) -> None:
        [manifest] = self.manifest_publishers()
        for name in self.latest_publishers():
            self.assertIn(manifest, self.ancestors(name),
                          f"{name} publishes phase-server:latest without waiting on {manifest}")

    def test_build_server_image_publishes_only_the_release_tag(self) -> None:
        texts = list(self._texts(self.jobs["build-server-image"]))
        self.assertTrue(any("/phase-server:${{ env.RELEASE_TAG }}" in text for text in texts),
                        "build-server-image no longer pushes the release tag")
        self.assertFalse(self.publishes_server_latest(self.jobs["build-server-image"]),
                         "build-server-image pushes :latest before the manifest exists")

    def test_latest_promotion_reuses_the_built_image_and_is_gated(self) -> None:
        for name in self.latest_publishers():
            job = self.jobs[name]
            steps = job.get("steps", [])
            self.assertFalse(
                any(str(step.get("uses", "")).startswith("docker/build-push-action@") for step in steps),
                f"{name} rebuilds the image instead of re-pointing :latest")
            self.assertTrue(any("imagetools create" in str(step.get("run", "")) for step in steps), name)
            self.assertEqual(job.get("environment"), "release", name)
            # Implicit success(): a failed, skipped or cancelled manifest upload
            # must skip the promotion, leaving :latest on the previous release.
            self.assertNotRegex(str(job.get("if", "")), r"\b(always|failure|cancelled)\(\)", name)

    def test_latest_promotion_names_the_digest_build_server_image_pushed(self) -> None:
        # Without this a promotion could re-point :latest at whatever the release
        # tag resolves to now, or at an empty digest, and every test above pass.
        build = self.jobs["build-server-image"]
        for name in self.latest_publishers():
            job = self.jobs[name]
            needs = job.get("needs", [])
            self.assertIn("build-server-image", [needs] if isinstance(needs, str) else needs, name)
            wired = re.fullmatch(r"\$\{\{ needs\.build-server-image\.outputs\.(\w+) \}\}",
                                 str(job.get("env", {}).get("IMAGE_DIGEST", "")))
            self.assertIsNotNone(wired, f"{name} takes IMAGE_DIGEST from no build-server-image output")
            output = build.get("outputs", {}).get(wired.group(1))
            self.assertIsNotNone(output, f"build-server-image has no output {wired.group(1)!r}")
            source = re.fullmatch(r"\$\{\{ steps\.(\w+)\.outputs\.digest \}\}", str(output))
            self.assertIsNotNone(source, f"build-server-image's {wired.group(1)} is not a step digest")
            self.assertTrue(
                any(step.get("id") == source.group(1)
                    and str(step.get("uses", "")).startswith("docker/build-push-action@")
                    for step in build["steps"]),
                f"step {source.group(1)!r} is not build-server-image's build-push step")
            self.assertTrue(any("@$IMAGE_DIGEST" in str(step.get("run", "")) for step in job["steps"]),
                            f"{name} never names the image by $IMAGE_DIGEST")


if __name__ == "__main__":
    unittest.main()
