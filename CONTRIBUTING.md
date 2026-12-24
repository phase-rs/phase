# Contributing to phase.rs

Thanks for helping build an open-source Magic: The Gathering rules engine. Two
documents are the real authority — read them before opening a PR:

- **[`CLAUDE.md`](CLAUDE.md)** — the design constitution: idiomatic Rust,
  composable building-block architecture, strict fidelity to the Comprehensive
  Rules. Every change is judged against these.
- **[`docs/AI-CONTRIBUTOR.md`](docs/AI-CONTRIBUTOR.md)** — step-by-step script
  (with copy-paste prompts) for implementing a card end-to-end with an LLM.

## The one hard rule: engine and parser fixes go through `/engine-implementer`

**All changes to `crates/engine/` — game logic, the Oracle parser, effects,
triggers, replacement effects, static abilities, targeting, the casting/stack
state machine — MUST be implemented through the
[`/engine-implementer`](.claude/skills/engine-implementer/SKILL.md) skill.** This
is not satisfied by reading the skill and editing by hand.

The skill orchestrates the full pipeline — plan → review-plan → implement →
review-engine-impl → commit — each step in a fresh agent context. Pipeline review
closure and correction handling follow the skill's Steps 2 and 6; its run limits
bound the remaining rounds by finding class and your budget. This is how the repo keeps
ad-hoc edits from shipping plausible-but-wrong ASTs, special-cased logic that
breaks the next card, and unverified CR annotations.

**A final [`/review-engine-impl`](.claude/skills/review-engine-impl/SKILL.md) pass is
mandatory before any PR opens** — regardless of how the diff was produced (full
pipeline or a narrow inline edit). The last action before pushing is a
`/review-engine-impl` review whose findings are addressed *with code*, not merely
acknowledged. Two checks lead that review and are non-negotiable: (1) the change
sits at the architecturally correct seam, and (2) the change at that seam is the
most idiomatic one the codebase allows. A PR that opens without a
feedback-addressed final review does not meet the bar. The one exception is
the pipeline's decline path
([AI-CONTRIBUTOR.md §5](docs/AI-CONTRIBUTOR.md#5-validate-the-review-actually-happened-and-was-addressed)):
a LOW or `text` finding left open under it is listed as unresolved, the PR
claims no clean review for it, and the PR is not approved until its fix is
verified.

**Narrow exceptions you may edit directly:** non-engine code (frontend,
transport layers, scripts, docs, CI) and truly mechanical engine edits with no
behavior or AST change. When in doubt, run the pipeline.

**Continuing existing work.** A contributor may take over an upstream PR on
their own fork, or a maintainer may grant retrospective review of already-written
WIP. Follow [AI-CONTRIBUTOR.md §4.1](docs/AI-CONTRIBUTOR.md#41-continuing-existing-work)
for truthful records, preserved attribution, and evidence. These exceptions
resolve workflow chronology only. Ordinary new engine work and new architecture
still use the pipeline, and the independent final review, Gate A, verification,
and approval bar still apply to the complete combined current-head diff.

## Verification

```bash
./scripts/setup.sh  # one-time bootstrap
tilt up             # continuous build/test — leave running
```

**Tilt is the build system.** While Tilt is running, do not run
`cargo build`/`clippy`/`test` or
`pnpm type-check` directly — they fight Tilt for target locks. Read results with
`tilt logs <resource> --tail 50`. The one command always run directly is
`cargo fmt --all`. Full reference: the
[`project-reference`](.claude/skills/project-reference/SKILL.md) skill.

Confirm whether Tilt is running with `tilt get uiresource clippy` before choosing
the verification path. If Tilt is unavailable, run the checks directly:

```bash
cargo clippy --all-targets -- -D warnings
cargo test -p <changed-crate>
```

Replace `<changed-crate>` with the package name of each crate you changed. See
`project-reference` above for frontend checks.

## Pull requests

- Target `origin/main` (`phase-rs/phase`).
- If you used an LLM, use `.github/PULL_REQUEST_TEMPLATE.md` for the PR body,
  fill every section, and report the model on its canonical `Model:` line; see
  `docs/AI-CONTRIBUTOR.md`.

## License

Contributions are dual-licensed under [MIT](LICENSE-MIT) or
[Apache 2.0](LICENSE-APACHE), at the user's option — the same terms as the project.
