#!/usr/bin/env python3
"""Check that docs/parser-misparse-backlog.md's totals all reconcile.

The backlog is a hand-maintained clustering aid, but its headline totals, ranked
table, section headings, and card bullets are all views of the same entries.
This gate fails CI when any of those views drift apart, when a ranked root
cause is missing from the full section list (or vice versa), or when the
top-5/top-10 sentence no longer matches the table.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path


def fail(message: str) -> int:
    print(f"misparse-backlog: FAIL: {message}", file=sys.stderr)
    return 1


def main(path: Path) -> int:
    text = path.read_text(encoding="utf-8")

    # Headline aggregates.
    headline_total = re.search(
        r"\*\*Total card appearances across root causes:\*\* (\d+)", text
    )
    headline_distinct = re.search(r"\*\*Distinct cards implicated:\*\* (\d+)", text)
    headline_causes = re.search(
        r"\*\*Canonical root causes:\*\* (\d+)", text
    )
    if not (headline_total and headline_distinct and headline_causes):
        return fail("missing one of the headline aggregate bullets")

    # Ranked table: every row between "## Ranked root causes" and the next H2.
    ranked_block = re.search(
        r"^## Ranked root causes\s*$(.*?)(?=^## |\Z)", text, re.MULTILINE | re.DOTALL
    )
    if not ranked_block:
        return fail("missing '## Ranked root causes' section")
    table: dict[int, int] = {}
    for line in ranked_block.group(1).splitlines():
        row = re.match(r"^\|\s*(\d+)\s*\|[^|]+\|\s*(\d+)\s*\|", line)
        if not row:
            continue
        number, count = int(row.group(1)), int(row.group(2))
        if number in table:
            return fail(f"root cause {number} appears twice in the ranked table")
        table[number] = count
    if not table:
        return fail("ranked table has no numeric rows")

    # Full card-list sections: "### <n>. <title>  (<count> cards)".
    heading_re = re.compile(
        r"^### (\d+)\. .*?\((\d+) cards?\)\s*$", re.MULTILINE
    )
    next_heading_re = re.compile(r"^#{2,3} ", re.MULTILINE)
    sections: dict[int, int] = {}
    bullets: dict[int, int] = {}
    seen_cards: set[str] = set()
    for match in heading_re.finditer(text):
        number = int(match.group(1))
        heading_count = int(match.group(2))
        next_heading = next_heading_re.search(text, match.end())
        body_end = next_heading.start() if next_heading else len(text)
        body = text[match.end() : body_end]
        if number in sections:
            return fail(f"root cause {number} has two card-list sections")
        sections[number] = heading_count
        cards = re.findall(r"^- (.*)$", body, flags=re.MULTILINE)
        bullets[number] = len(cards)
        seen_cards.update(cards)

    if set(table) != set(sections):
        missing_sections = sorted(set(table) - set(sections))
        missing_table = sorted(set(sections) - set(table))
        return fail(
            "ranked table and card-list sections disagree: "
            f"missing sections for {missing_sections}, missing table rows for {missing_table}"
        )

    for number in sorted(table):
        if table[number] != sections[number] or table[number] != bullets[number]:
            return fail(
                f"root cause {number} counts disagree: "
                f"table={table[number]}, heading={sections[number]}, bullets={bullets[number]}"
            )

    total_table = sum(table.values())
    total_headings = sum(sections.values())
    total_bullets = sum(bullets.values())
    if not (total_table == total_headings == total_bullets):
        return fail(
            "total counts disagree: "
            f"table={total_table}, headings={total_headings}, bullets={total_bullets}"
        )

    if int(headline_total.group(1)) != total_bullets:
        return fail(
            f"headline total {headline_total.group(1)} != bullet total {total_bullets}"
        )
    if int(headline_distinct.group(1)) != len(seen_cards):
        return fail(
            f"headline distinct cards {headline_distinct.group(1)} != unique bullets {len(seen_cards)}"
        )
    if int(headline_causes.group(1)) != len(table):
        return fail(
            f"headline canonical root causes {headline_causes.group(1)} != table rows {len(table)}"
        )

    # The sentence below the table must match the table it summarizes.
    top_sentence = re.search(
        r"top \*\*5\*\* root causes cover (\d+)/(\d+) ≈ ([\d.]+)%.*?"
        r"the top 10 cover (\d+)/(\d+) ≈ ([\d.]+)%",
        text,
    )
    if not top_sentence:
        return fail("missing top-5/top-10 sentence")
    top5 = sum(table.get(number, 0) for number in range(1, 6))
    top10 = sum(table.get(number, 0) for number in range(1, 11))
    expected = (
        top5,
        total_bullets,
        round(top5 * 100.0 / total_bullets, 1),
        top10,
        total_bullets,
        round(top10 * 100.0 / total_bullets, 1),
    )
    actual = (
        int(top_sentence.group(1)),
        int(top_sentence.group(2)),
        float(top_sentence.group(3)),
        int(top_sentence.group(4)),
        int(top_sentence.group(5)),
        float(top_sentence.group(6)),
    )
    if actual != expected:
        return fail(f"top-5/top-10 sentence {actual} != table-derived {expected}")

    print(
        f"misparse-backlog: PASS: {len(table)} root causes, "
        f"{total_bullets} appearances, {len(seen_cards)} distinct cards"
    )
    return 0


if __name__ == "__main__":
    repo_root = Path(__file__).resolve().parent.parent
    doc = Path(sys.argv[1]) if len(sys.argv) > 1 else repo_root / "docs/parser-misparse-backlog.md"
    raise SystemExit(main(doc))
