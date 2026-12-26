#!/usr/bin/env python3
"""Build the compact Universes Beyond card-name list from MTGJSON data.

Reads data/mtgjson/SetList.json and data/mtgjson/AtomicCards.json, plus the
small correction file data/universes-beyond-overrides.json, and writes
data/site/universes-beyond-cards.json. Run after a card-data refresh.

Rule: a card is Universes Beyond only if every known printing is from a set
MTGJSON flags isUniversesBeyond, or the correction file overrides it.
"""
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SETS = ROOT / "data/mtgjson/SetList.json"
CARDS = ROOT / "data/mtgjson/AtomicCards.json"
OVERRIDES = ROOT / "data/universes-beyond-overrides.json"
OUT = ROOT / "data/site/universes-beyond-cards.json"


def main() -> int:
    if not SETS.exists() or not CARDS.exists():
        print("missing MTGJSON inputs; see docs/DATA_SOURCES.md", file=sys.stderr)
        return 1
    set_list = json.loads(SETS.read_text())["data"]
    flagged_sets = {s["code"] for s in set_list if s.get("isUniversesBeyond")}
    overrides = {
        name.lower(): bool(flag)
        for name, flag in json.loads(OVERRIDES.read_text()).get("overrides", {}).items()
    }
    cards = json.loads(CARDS.read_text())["data"]
    out = []
    for name, faces in cards.items():
        printings = set()
        for face in faces:
            printings.update(face.get("printings") or [])
        from_sets = bool(printings) and all(code in flagged_sets for code in printings)
        flag = overrides.get(name.lower(), from_sets)
        if flag:
            out.append(name)
    out.sort(key=str.casefold)
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(
        json.dumps(
            {
                "version": 1,
                "source": "MTGJSON SetList isUniversesBeyond + data/universes-beyond-overrides.json",
                "flagged_sets": len(flagged_sets),
                "cards": out,
            },
            ensure_ascii=False,
            indent=1,
        )
        + "\n"
    )
    print(f"wrote {len(out)} cards from {len(flagged_sets)} flagged sets to {OUT}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
