## Summary

<!-- What this PR changes and why. One or two sentences. -->

## Files changed

<!-- Every changed path, as a short bullet list. -->

## Track

<Developer | Non-developer>

## LLM

Model: <actual Frontier model identifier or reported name | not-applicable (no LLM)>
Tier: <Frontier | not-applicable (no LLM)>
Thinking: <high | max | not-applicable (no LLM)>

<!-- Keep Model and Tier as exact, standalone canonical lines. AI-assisted PRs
must report their actual Frontier model, Tier: Frontier, and thinking level.
If your harness does not expose an exact model identifier, report the name it
does give you — e.g. "Model: gpt-5.6-sol (via GitHub Copilot; canonical id not
exposed)" — rather than guessing an identifier. See AI-CONTRIBUTOR.md
§0.1.1. -->

## Implementation method (required)

Method: /engine-implementer
<!-- Or: Method: not-applicable — <specific non-engine reason> -->
<!-- Or: Method: contributor-takeover upstream=https://github.com/<owner>/<repo>/pull/<N> inherited=<40-lowercase-hex-sha> -->
<!-- Or: Method: retrospective-wip grant=https://github.com/<owner>/<repo>/pull/<N>#issuecomment-<id> -->
<!-- Choose exactly one truthful Method line. Follow AI-CONTRIBUTOR.md §4.1
for takeover attribution or a genuine maintainer grant, post-hoc anchors and
remaining evidence. A grant may cover several PRs from a PR or issue comment. -->

> [!NOTE]
> Any change to `crates/engine/` game logic — parser, effects, resolver,
> targeting, rules behavior — is expected to go through `/engine-implementer`.
> The existing-work exceptions in AI-CONTRIBUTOR.md §4.1 take precedence for
> workflow chronology. Current-head evidence and approval gates still apply.
> `not-applicable` is for changes that genuinely fall outside engine scope.

## CR references

<!-- `CR XXX.Y` annotations added or touched, or "None" for non-rules changes. -->

## Verification

- [ ] Required checks ran clean, or the exact CI-owned alternative is stated below.
- [ ] Gate A output below is for the current committed head.
- [ ] Final review-impl below is clean for the current committed head.
- [ ] Both anchors cite existing analogous code at the same seam.

- `<exact command or CI check>` — <exact result>

<!-- Commands run and exact results. Every required box must be checked; the Final review-impl box stays unchecked when a finding is listed as unresolved under Validation Failures. -->

## Gate A

Gate A PASS head=<40-hex-sha> base=<40-hex-sha>

## Anchored on

- path/to/existing.rs:123 — analogous authority/pattern
- path/to/existing.rs:456 — second analogous authority/pattern

## Final review-impl

Final review-impl PASS head=<40-hex-sha>
<!-- With a finding listed as unresolved under Validation Failures (AI-CONTRIBUTOR.md §5), write instead: Final review-impl UNRESOLVED head=<40-hex-sha> -->

## Claimed parse impact

None.
<!-- List exact card names only when the parse-diff changes cards. -->

## Scope Expansion

None.
<!-- Describe any change that crosses the issue/card's stated scope: the item it closes and why leaving it would ship the defect. -->

## Validation Failures

None.
<!-- Replace with each unresolved finding or disclosed item, with its evidence. -->

## CI Failures

None.
<!-- Replace with the unresolved CI failure and its evidence. -->

## Process effort

None reported.
<!-- LLM runs: copy /engine-implementer's Final Report item 14 — planning /
review / implementation / verification minutes, dispatches per kind, design
rounds per loop, and, when your harness reports it, input and output tokens
per kind. Not a gate and not judged; it records what the PR cost to produce for
later process review. -->
