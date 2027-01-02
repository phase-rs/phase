#!/usr/bin/env python3
"""Generate the curated card-data fixture for the engine integration tests.

The engine integration suite runs under `cargo nextest`, which executes every
test in its own process. Each process otherwise deserializes the full ~90 MB
`client/public/card-data.json`, costing tens of seconds *per test* in a debug
build. The suite only references a few dozen distinct cards, so this script
extracts just those (plus any faces sharing their `scryfall_oracle_id`, so
multi-face cards keep their back faces) into a small committed fixture, a directory of
JSON Lines shards by first letter (format: `scripts/lib/fixture_shards.py`), that
`tests::integration::support::shared_card_db` loads instead.

Scans the integration tests under `crates/engine/tests`, source-side test
modules under `crates/engine/src` and `crates/phase-parser/src`, source files
that load the same fixture through `crate::test_support::shared_card_db`, and
Phase AI source and test files that load the fixture directly (through
`CardDatabase::from_integration_fixture` or
`test_support::shared_integration_card_db`).

Re-run after adding a test that references a new card:

    python3 scripts/gen-test-fixture.py

A coverage-only check verifies the scan-set axis against a sets-less export,
such as the one the card-data-gate CI job builds. It is available for manual
use; wiring it into CI is proposed on issue #11545. The mode requires the
export's provenance sidecar beside the export, attesting an unfiltered run,
with digests matching the local MTGJSON corpus and the exact export bytes;
filtered exports have no valid sidecar and are refused, as are sidecars that
predate unfiltered-export attestation (rebuild the export with the current
pipeline). Complete attested exports of any vintage are accepted (fixture
keys newer than the export are out of scope for that run). Value comparison is
skipped in that mode because a sets-less export lacks sets-derived fields
(rarities, metadata) that a full local export stamps:

    python3 scripts/gen-test-fixture.py --check --coverage-only --export-path data/card-data.json

The fixture is a strict subset of the export (same key/value shape). The Rust loader
(`database::integration_fixture`) joins the shards back into one JSON object, so it
loads through the identical `CardDatabase::from_export` path.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent / "lib"))
import fixture_shards  # noqa: E402

REPO_ROOT = Path(__file__).resolve().parent.parent
EXPORT_PATH = REPO_ROOT / "client/public/card-data.json"
TESTS_DIR = REPO_ROOT / "crates/engine/tests"
SRC_DIR = REPO_ROOT / "crates/engine/src"
PARSER_SRC_DIR = REPO_ROOT / "crates/phase-parser/src"
FIXTURE_DIR = REPO_ROOT / "crates/engine/tests/fixtures/integration_cards"
CORPUS_FIXTURE_DIR = REPO_ROOT / "crates/engine/tests/fixtures/bracket_corpus"
MTGJSON_CORPUS_PATH = REPO_ROOT / "data/mtgjson/AtomicCards.json"
PROVENANCE_SIDECAR_NAME = "card-data.provenance.json"

# These tests exercise printed cards by parsing their Oracle text at runtime.
# Every other referenced card is selected from the production export below.
PARSER_BACKED_FIXTURE_CARDS = {
    "agrus kos, wojek veteran",
    "alaborn grenadier",
    "arcane heist",
    "ash barrens",
    "bake into a pie",
    "bebop & rocksteady",
    "bloodthirster",
    "breeches, brazen plunderer",
    "case of the gateway express",
    "case of the gorgon's kiss",
    "case of the locked hothouse",
    "case of the lost witness",
    "case of the ransacked lab",
    "chancellor of the dross",
    "chancellor of the tangle",
    "clash of elements",
    "colfenor's urn",
    "cosmium confluence",
    "danitha, sword of hope",
    "dawnhand dissident",
    "de-evolve",
    "demonic embrace",
    "donnie & april, adorkable duo",
    "doran, the siege tower",
    "drana, kalastria bloodchief",
    "efreet flamepainter",
    "face yourself",
    "flourishing grapple",
    "hog-monkey rampage",
    "illicit auction",
    "irontread crusher",
    "kaheera, the orphanguard",
    "lake silencio",
    "lion umbra",
    "loot, the anomaly",
    "mages' contest",
    "moku, meandering drummer",
    "momentary blink",
    "nissa's pilgrimage",
    "obscura confluence",
    "optimus prime, inspiring leader",
    "orcish captain",
    "pain's reward",
    "peregrination",
    "pillar of flame",
    "port razer",
    "prowl, stoic strategist",
    "radha, heart of keld",
    "reckless lackey",
    "red sun's zenith",
    "rhystic shield",
    "rona, disciple of gix",
    "runescale stormbrood",
    "sakashima of a thousand faces",
    "sanctum lurker",
    "savage offensive",
    "scour for scrap",
    "sigil blessing",
    "sojourner's companion",
    "sphinx of foresight",
    "spoils of the vault",
    "storm of memories",
    "teferi's reproach",
    "the dawning archaic",
    "tracker's instincts",
    "victor timely, wily tycoon",
    "voltaic visionary",
    "wargling",
    "witherbloom apprentice",
    "witherbloom command",
    "yamabushi's flame",
    "zealous persecution",
    "zimone the calculating",
}

# A few non-test-named source files contain test-only card references or corpus
# rows consumed by tests that load the curated fixture.
ALWAYS_SCAN_SRC_FILES = [
    REPO_ROOT / "crates/engine/src/analysis/corpus_tests.rs",
    REPO_ROOT / "crates/engine/src/analysis/corpus.rs",
    REPO_ROOT / "crates/engine/src/database/synthesis.rs",
    REPO_ROOT / "crates/engine/src/game/engine.rs",
    REPO_ROOT / "crates/engine/src/game/meld_tests.rs",
]

# Phase AI loads the engine fixture directly, rather than through the engine
# test-support wrapper: through `CardDatabase::from_integration_fixture` (or
# its `_cached` variant), or through `test_support::shared_integration_card_db`.
# Its unit tests and integration tests both do, so the whole crate is searched
# for those markers; the tests dir is also scanned wholesale.
PHASE_AI_DIR = REPO_ROOT / "crates/phase-ai"
PHASE_AI_FIXTURE_MARKERS = ("from_integration_fixture", "shared_integration_card_db")
FIXTURE_CONSUMER_TEST_DIRS = [REPO_ROOT / "crates/phase-ai/tests"]
FIXTURE_CONSUMER_TEST_FILES = [
    REPO_ROOT / "crates/phase-ai/src/search.rs",
    REPO_ROOT / "crates/phase-ai/tests/scenarios.rs",
]

# Double-quoted Rust string literal contents (handles \" escapes).
STRING_LITERAL = re.compile(r'"((?:[^"\\]|\\.)*)"')

# Lowercase SHA-256, mirroring CardDataProvenance::hashes_are_well_formed.
_SHA256_RE = re.compile(r"^[0-9a-f]{64}$")


def src_fixture_files() -> list[Path]:
    """Source files whose test card-name literals should be fixture-backed."""
    files = {path for path in ALWAYS_SCAN_SRC_FILES if path.exists()}
    for root in (SRC_DIR, PARSER_SRC_DIR):
        files.update(root.rglob("*tests.rs"))

        for rs in root.rglob("*.rs"):
            text = rs.read_text(encoding="utf-8", errors="ignore")
            if "shared_card_db" in text:
                files.add(rs)
    # The Horde challenge-deck lists are corpus rows consumed by
    # horde_deck_card_names.rs through shared_card_db(); without them a
    # regeneration would silently drop every Horde deck card from the fixture.
    files.update((SRC_DIR / "game" / "decks").rglob("*.rs"))

    return sorted(files)


def phase_ai_fixture_files() -> list[Path]:
    """Phase AI source and test files that load the integration fixture."""
    files: set[Path] = set()
    for rs in PHASE_AI_DIR.rglob("*.rs"):
        text = rs.read_text(encoding="utf-8", errors="ignore")
        if any(marker in text for marker in PHASE_AI_FIXTURE_MARKERS):
            files.add(rs)
    return sorted(files)


def referenced_card_keys(export: dict[str, object]) -> set[str]:
    """Every quoted string in the test sources that is a real card key.

    Scans line-by-line so one desyncing quote (a `'"'` char literal, an odd
    quote in a doc-comment) can't shift quote-pairing across the rest of the
    file. Card-name literals are single-line, so this loses nothing.
    """
    keys: set[str] = set()
    for rs in [
        *TESTS_DIR.rglob("*.rs"),
        *src_fixture_files(),
        *phase_ai_fixture_files(),
        *(
            rs
            for root in FIXTURE_CONSUMER_TEST_DIRS
            if root.is_dir()
            for rs in root.rglob("*.rs")
        ),
        *FIXTURE_CONSUMER_TEST_FILES,
    ]:
        text = rs.read_text(encoding="utf-8", errors="ignore")
        for line in text.splitlines():
            for raw in STRING_LITERAL.findall(line):
                # Undo the common \" / \\ escapes so quoted card names resolve.
                literal = raw.replace('\\"', '"').replace("\\\\", "\\")
                key = literal.lower()
                if key in export:
                    keys.add(key)
    return keys


def corpus_card_keys(export: dict[str, object]) -> set[str]:
    """Card names declared by the bracket-corpus fixtures.

    These are JSON, not Rust, so `referenced_card_keys`' string-literal scan
    cannot see them. A corpus card missing from the fixture resolves to
    BracketSignals::default() (card_db.rs:522) -- indistinguishable from a clean
    card -- so the corpus test would pass while measuring nothing.
    """
    keys: set[str] = set()
    if not CORPUS_FIXTURE_DIR.is_dir():
        return keys
    for path in sorted(CORPUS_FIXTURE_DIR.glob("*.json")):
        if path.name == "expectations.json":
            continue
        data = json.loads(path.read_text(encoding="utf-8"))
        deck = data.get("decklist", {})
        for section in ("commander", "main_deck"):
            for name in deck.get(section, []):
                key = name.lower()
                if key in export:
                    keys.add(key)
    return keys


# Fields every card-export record carries, in full and sets-less exports
# alike. Sets-derived fields (rarities, metadata) are absent from sets-less
# exports, so they cannot be part of the shape check.
CARD_EXPORT_RECORD_KEYS = ("name", "mana_cost", "card_type")


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument(
        "--check",
        action="store_true",
        help="verify the committed shards against the export without writing",
    )
    parser.add_argument(
        "--coverage-only",
        action="store_true",
        help="implies --check; stop after the coverage checks without value comparison",
    )
    parser.add_argument(
        "--export-path",
        type=Path,
        default=None,
        help="card-data export to check against (check modes only; "
        "default: client/public/card-data.json)",
    )
    return parser.parse_args(argv)


def load_export(export_path: Path) -> tuple[dict[str, object], bytes]:
    """Read the export once; callers hash and parse these same bytes.

    Coverage-only validates the export against its provenance sidecar, so
    the bytes it hashes must be the bytes it parsed: a second read could
    observe a regenerated export and validate bytes the selection never saw.
    """
    if not export_path.exists():
        try:
            shown: object = export_path.resolve().relative_to(REPO_ROOT)
        except ValueError:
            shown = export_path
        sys.exit(
            f"error: {shown} not found — run the "
            "card-data pipeline first (Tilt `card-data` resource)."
        )
    export_bytes = export_path.read_bytes()
    export = json.loads(export_bytes.decode("utf-8"))
    if (
        not isinstance(export, dict)
        or not export
        or any(
            not isinstance(value, dict)
            or any(key not in value for key in CARD_EXPORT_RECORD_KEYS)
            for value in export.values()
        )
    ):
        sys.exit(
            f"error: {export_path} is not a card-data export "
            "(expected a non-empty object mapping card names to card records)"
        )
    return export, export_bytes


def require_coverage_export_provenance(export_path: Path, export_bytes: bytes) -> None:
    """Require pipeline identity for the coverage-only export.

    Coverage-only skips value comparison, so a green result must otherwise
    establish that the export is the complete catalog for its vintage: a
    filtered or truncated export would silently shrink the checked set, and
    membership in the fixture cannot prove completeness (nor can its absence
    disprove it, since a complete export may predate fixture keys). The
    export's provenance sidecar identifies both the input catalog and the
    exact output bytes and attests the export is unfiltered; oracle-gen
    refuses to write one for filtered runs. Sidecars predating the
    attestation cannot certify completeness (legacy filtered runs carried
    matching hashes), so they are refused with a rebuild diagnostic.
    Mirror coverage_report's fail-closed codes: the sidecar must sit beside
    the export under its pipeline name, both hashes must be well-formed, it
    must attest an unfiltered export, the corpus hash must match the local
    MTGJSON input, and the output hash must match the exact bytes the
    checker parsed (passed in, never re-read: a concurrent regeneration
    must not split parsing from validation).
    """
    sidecar = export_path.parent / PROVENANCE_SIDECAR_NAME
    try:
        sidecar_text = sidecar.read_text(encoding="utf-8")
    except FileNotFoundError:
        sys.exit(
            f"error: CARD_DATA_PROVENANCE_MISSING: {sidecar} was not found — "
            f"coverage-only requires pipeline-generated exports; rebuild the "
            f"export with the card-data pipeline (unfiltered oracle-gen output)"
        )
    except OSError as err:
        sys.exit(
            f"error: CARD_DATA_PROVENANCE_MISMATCH: failed to read {sidecar}: {err}"
        )
    try:
        provenance = json.loads(sidecar_text)
        source_hash = provenance["source_corpus_sha256"]
        data_hash = provenance["card_data_sha256"]
    except (ValueError, KeyError, TypeError):
        provenance = {}
        source_hash = data_hash = None
    if (
        not isinstance(source_hash, str)
        or not isinstance(data_hash, str)
        or not _SHA256_RE.match(source_hash)
        or not _SHA256_RE.match(data_hash)
    ):
        sys.exit(
            f"error: CARD_DATA_PROVENANCE_MISMATCH: {sidecar} is not a "
            f"well-formed provenance sidecar"
        )
    if provenance.get("unfiltered") is not True:
        sys.exit(
            f"error: CARD_DATA_PROVENANCE_MISMATCH: {sidecar} does not "
            f"attest an unfiltered export (sidecars predating "
            f"unfiltered-export attestation cannot certify completeness, "
            f"including any for filtered exports) — rebuild the export "
            f"with the current card-data pipeline"
        )
    try:
        corpus_bytes = MTGJSON_CORPUS_PATH.read_bytes()
    except FileNotFoundError:
        sys.exit(
            f"error: CARD_DATA_CORPUS_MISSING: {MTGJSON_CORPUS_PATH} was not "
            f"found — fetch MTGJSON data (card-data pipeline) before coverage-only"
        )
    except OSError as err:
        sys.exit(
            f"error: CARD_DATA_PROVENANCE_MISMATCH: failed to read "
            f"{MTGJSON_CORPUS_PATH}: {err}"
        )
    if hashlib.sha256(corpus_bytes).hexdigest() != source_hash:
        sys.exit(
            f"error: CARD_DATA_PROVENANCE_MISMATCH: {sidecar} does not "
            f"describe the local MTGJSON corpus — rebuild the export after a "
            f"corpus refresh"
        )
    if hashlib.sha256(export_bytes).hexdigest() != data_hash:
        sys.exit(
            f"error: CARD_DATA_PROVENANCE_MISMATCH: {sidecar} does not "
            f"describe the exact {export_path.name} bytes"
        )


def main() -> int:
    args = parse_args(sys.argv[1:])
    check = args.check or args.coverage_only
    if args.export_path is not None and not check:
        sys.exit(
            "error: --export-path is only for check modes "
            "(--check, --coverage-only); regeneration always reads the full local export"
        )
    export_path = args.export_path if args.export_path is not None else EXPORT_PATH
    export, export_bytes = load_export(export_path)

    referenced = referenced_card_keys(export) | corpus_card_keys(export)
    export_referenced = referenced - PARSER_BACKED_FIXTURE_CARDS

    # Group keys by oracle id so a referenced front face pulls in its siblings.
    by_oracle: dict[str, list[str]] = {}
    for key, value in export.items():
        oid = value.get("scryfall_oracle_id") if isinstance(value, dict) else None
        if oid:
            by_oracle.setdefault(oid, []).append(key)

    selected: set[str] = set(export_referenced)
    for key in export_referenced:
        value = export[key]
        oid = value.get("scryfall_oracle_id") if isinstance(value, dict) else None
        if oid:
            selected.update(by_oracle.get(oid, ()))

    fixture = {key: export[key] for key in sorted(selected)}
    shards = fixture_shards.render_shards(fixture)

    # `--check`: parse the committed shards and validate the semantic subset, then
    # prove the shard set is exactly what the writer produces (same files, same bytes).
    # `--coverage-only` (implies `--check`) stops after the coverage checks: the
    # scan-set axis without value comparison, for exports that lack
    # sets-derived fields (CI's card-data-gate export).
    coverage_only = args.coverage_only
    if check:
        if coverage_only:
            require_coverage_export_provenance(export_path, export_bytes)
        if not FIXTURE_DIR.is_dir():
            sys.exit("error: fixture missing — run `python3 scripts/gen-test-fixture.py`")
        current_shards = fixture_shards.read_shards(FIXTURE_DIR)
        try:
            current = fixture_shards.parse_shards(current_shards)
        except (ValueError, KeyError, TypeError) as err:
            sys.exit(f"error: fixture shards do not parse as JSON Lines records: {err}")
        current_keys = set(current)
        missing = selected - current_keys
        if missing:
            listed = "\n  ".join(sorted(missing))
            sys.exit(
                f"error: fixture is stale — {len(missing)} card(s) not covered:\n  "
                f"{listed}\nregenerate with `python3 scripts/gen-test-fixture.py`"
            )
        parser_backed = current_keys & PARSER_BACKED_FIXTURE_CARDS
        if parser_backed:
            listed = "\n  ".join(sorted(parser_backed))
            sys.exit(
                "error: parser-backed cards leaked into the export fixture:\n  "
                f"{listed}\nregenerate with `python3 scripts/gen-test-fixture.py`"
            )
        if coverage_only:
            print(
                f"ok: fixture covers all {len(selected)} referenced cards "
                f"(coverage-only; value comparison skipped)"
            )
            return 0
        if current != fixture:
            sys.exit(
                "error: fixture semantic values are stale — regenerate with "
                "`python3 scripts/gen-test-fixture.py`"
            )
        extra = sorted(set(current_shards) - set(shards))
        absent = sorted(set(shards) - set(current_shards))
        differing = sorted(
            name for name in set(shards) & set(current_shards) if shards[name] != current_shards[name]
        )
        if extra or absent or differing:
            sys.exit(
                "error: fixture shards are not the writer's output "
                f"(unexpected files: {extra}, missing files: {absent}, differing bytes: {differing}) — "
                "regenerate with `python3 scripts/gen-test-fixture.py`"
            )
        print(
            f"ok: fixture covers all {len(selected)} referenced cards in "
            f"{len(shards)} canonical shards"
        )
        return 0

    fixture_shards.write_shards(FIXTURE_DIR, shards)
    size = sum(len(data) for data in shards.values())

    siblings = len(selected) - len(export_referenced)
    print(
        f"wrote {len(selected)} cards "
        f"({len(export_referenced)} export-referenced + {siblings} sibling faces) to "
        f"{FIXTURE_DIR.relative_to(REPO_ROOT)}/ "
        f"({len(shards)} shards, {size / 1024:.0f} KB)"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
