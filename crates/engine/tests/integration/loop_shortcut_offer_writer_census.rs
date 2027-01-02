//! §6 R8 — THE OFFER-WRITER SURFACE TRIPWIRE, AS A TRACKED TEST RATHER THAN A
//! WRITTEN NUMBER.
//!
//! CR 733.2a: only the player with priority may suggest a shortcut, and the
//! engine's record of a live suggestion is a `WaitingFor::LoopShortcut` write.
//! The 5d period machinery adds certification paths, so the standing question
//! "did a new path learn to certify without declaring or driving?" needs an
//! instrument that re-measures on every `cargo test -p phase-engine` run. A
//! number written into a plan cannot fire; this can.
//!
//! WHAT IT PINS, and why it is an INVARIANCE claim rather than a re-measurement:
//! the offer-writer surface across `crates/engine/src` and `crates/phase-ai/src`.
//! NO NUMBER IS RESTATED HERE — not even to narrate the incident that caused this
//! rewrite. This header once carried a production/test pair that had drifted from
//! the assert below; quoting that pair *here* would reintroduce the defect,
//! because probe-pin validates only between its BEGIN/END markers and any number
//! above them is unanchored by construction. The incident, with both figures, is
//! recorded in `probe-pin/engine-census.toml`, whose anchors an adjudicator has to
//! edit anyway. The assert below is where the pair is authoritative. NO rustdoc in
//! this file states either half of it — the adjudication history names SUPERSEDED
//! test-half values only, each chain deferring to the assert rather than restating
//! it (the chains end at "the value the assert below pins", "the pinned value", and
//! "the assert below is the authority for the pair"; no single phrase is shared, so
//! none is quoted as if it were). Both
//! figures do recur inside the assert's own failure MESSAGE, beside the literal
//! they describe, where an adjudicator editing one has the other in view; P1's
//! anchors cover that literal and one sentence of that message. NOTHING covers
//! rustdoc, which is why the rustdoc now carries no figure OF THE PINNED PAIR.
//! ⚠ READ THAT SCOPE LITERALLY — it was written wider once and was false. This file's
//! SIBLING test (`the_cfg_scope_classifier_...`) still has its OWN asserted figures
//! restated in its rustdoc, and NOTHING pins them: that test builds its
//! input as an in-binary String, so no bind-mount can reach it and the manifest
//! declares it unpinnable. Those restatements can go stale exactly as the pinned
//! pair's did. They are disclosed rather than struck because striking them would edit
//! a test this commit does not pin and was not reviewed against. The
//! PROBE-PIN block below re-measures both halves on every `probe-pin check` — its
//! rows anchor the pinned tuple and the adjudication sentence inside the assert —
//! so moving either without regenerating the block turns the pin red. A failure
//! reads *"5d (or a successor) changed the offer-writer surface"*, not
//! *"someone re-measured"*.
//!
//! THE ANCHOR IS BARE — `WaitingFor::LoopShortcut {`, with no `= ` / `Ok(`
//! qualifier. A prefix-anchored regex cannot be completed by adding prefixes:
//! `Some(WaitingFor::LoopShortcut {`, `vec![WaitingFor::LoopShortcut {`, a bare
//! literal in argument position and `return WaitingFor::LoopShortcut {` are all
//! constructions, and a match-arm PATTERN is a *consumer* whose appearance is as
//! worth surfacing as a writer's. Dropping the qualifier pins the whole surface
//! and has no form gap by construction.
//!
//! Pattern copied from `no_top_level_test_binaries.rs` — the in-tree precedent
//! for a `#[test]` that reads the source tree through
//! `Path::new(env!("CARGO_MANIFEST_DIR"))` and asserts a structural invariant.

// ── PROBE-PIN ────────────────────────────────────────────────────────────────
// The claims below are MEASURED, not asserted in prose: each row is a mutation of
// the walked tree plus the verdict it produced. Regenerate with
//   cargo probe-pin run --write probe-pin/engine-census.toml
// A row whose anchor stops matching is a number that moved without an adjudication.
//
// DISCLOSURE — the SHAPE named as the anchor lint's residual now occurs in a MANIFEST for the
// first time. The predicate is stated because a bare "first time" is false: `docs/probe-pin.md`
// already prints an anchor of this shape as a worked example, so the shape's first appearance
// in-tree is the doc's, not this file's. What is new is the first one AUTHORED IN A SHIPPING
// MANIFEST. `docs/probe-pin.md` rejects anchors embedding a line number, and names one
// shape it cannot reject: a positional integer in a `("<path>", <int>)` slot. The block
// below carries anchors of that shape. In each, the integer is a COUNT (a per-file multiset
// entry), which is the legitimate form the lint deliberately admits — never a line. Said
// here because no instrument distinguishes the two. The doc's REVISIT CONDITION is narrower
// than the shape and is NOT met by this commit: it asks for a revisit only "if an anchor of
// the `("<path>", <int>)` shape is ever authored with a *line* in the integer slot". No
// revisit is owed here; what is owed is this disclosure.
// ⚠ THAT QUOTATION IS UNANCHORED, and saying so is the point: no probe in the manifest matches
// it, and `docs/probe-pin.md` is not one of this resource's deps, so editing the doc leaves this
// quotation silently stale. It is quoted rather than paraphrased because a paraphrase was wrong
// here once; it is disclosed rather than pinned because pinning another file's prose from this
// file would make an unrelated doc edit fail the census pin.
//
// VENUE LIMIT — the block below is checked by ONE venue: the Tiltfile's `probe-pin-census`
// resource, locally, on engine-source edits. It is NOT checked in GitHub CI, and CI
// enrollment is policy-blocked (`.agents/pr-review-policy.toml` `[hard_stops]` lists
// `.github/workflows/**`). A green block in a merged commit is not a CI-verified block.
// PROBE-PIN:BEGIN manifest=probe-pin/engine-census.toml digest=sha256:be9ef93acbfe581d
// instrument rustc = rustc 1.102.0-nightly (65ce8611f 2026-11-18)
// | probe | mutation | expect | verdict | firing assertion (anchor) | provenance |
// |---|---|---|---|---|---|
// | P0_control | (none) | pass | pass | (control; no mounts) | — |
// | P1_production_site_removed | scenario.rs ×1 | fail | fail | left: (42, 38) / right: (43, 38) / THE TEST HALF HAS BEEN ADJUDICATED ELEVEN TIMES | crates/engine/tests/integration/loop_shortcut_offer_writer_census.rs |
// | P2_test_site_removed | projection.rs ×1 | fail | fail | left: (43, 37) / right: (43, 38) | crates/engine/tests/integration/loop_shortcut_offer_writer_census.rs |
// | P3_walk_reaches_phase_ai_and_skips_comments | lib.rs ×1 | fail | fail | left: (44, 38) / right: (43, 38) | crates/engine/tests/integration/loop_shortcut_offer_writer_census.rs |
// | P4_counting_is_per_line | lib.rs ×1 | fail | fail | left: (45, 38) / right: (43, 38) | crates/engine/tests/integration/loop_shortcut_offer_writer_census.rs |
// | P5_relocation_preserves_the_count | scenario.rs ×1, interaction.rs ×1 | fail | fail | the COUNT can be preserved by a move that relocates a writer / ("engine/src/game/interaction.rs", 7) | crates/engine/tests/integration/loop_shortcut_offer_writer_census.rs |
// | P6_second_validate_pins_consumer | scenario.rs ×1 | fail | fail | expected `validate_pins(` to appear in production exactly twice / engine/src/game/scenario.rs | crates/engine/tests/integration/loop_shortcut_offer_writer_census.rs |
// | P7_coverage_half_unpaired | decision_template.rs ×1 | fail | fail | validating pin VALUES without also running | crates/engine/tests/integration/loop_shortcut_offer_writer_census.rs |
// | P8_authority_call_site_removed | engine.rs ×1 | fail | fail | expected 1 definition + 2 call sites / left: [("engine/src/analysis/decision_template.rs", 1), ("engine/src/game/interaction.rs", 1)] | crates/engine/tests/integration/loop_shortcut_offer_writer_census.rs |
// | P9_negated_test_support_guard_is_production | play_trace.rs ×1 | fail | fail | expected `validate_pins(` to appear in production exactly twice / engine/src/game/play_trace.rs | crates/engine/tests/integration/loop_shortcut_offer_writer_census.rs |
// probe-pin validates only the lines between BEGIN and END. Prose outside is never checked.
// PROBE-PIN:END

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use proc_macro2::{Delimiter, LineColumn, TokenStream, TokenTree};
use quote::ToTokens;
use syn::parse::Parser as _;
use syn::visit::{self, Visit};

use super::source_census::code;

/// The bare anchor, ASSEMBLED AT RUNTIME.
///
/// This file lives under `crates/engine/tests/`, which the census does not walk,
/// so a literal could not be self-counted today. Assembling it anyway keeps that
/// true across a future move: an instrument that can count its own needle
/// reports its own text as a finding.
fn anchor() -> String {
    format!("{}::{} {{", "WaitingFor", "LoopShortcut")
}

/// The ROUND-2 anchor this row replaces — a CONSTRUCTION-shaped detector. Kept
/// only so the foreign-form plant below can measure that it scores `(0, 0)` on
/// input the bare anchor scores `(4, 4)` on; that measurement is the statement
/// that the old tripwire was evadable.
fn construction_anchors() -> [String; 2] {
    let bare = anchor();
    [format!("= {bare}"), format!("Ok({bare}")]
}

/// One classified hit.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Hit {
    file: String,
    line: usize,
    in_test: bool,
    /// The trimmed source line, so a hit can be selected by ROLE (definition vs. consumer)
    /// instead of by line ORDER. Mirrors the sibling seat-pin census's `Site::text`.
    text: String,
}

/// Whether `attrs`, the tokens of one or more outer attributes, hold a `#[cfg(..)]` that only a
/// test build satisfies. Parsed with `syn`, never by splitting text: a substring rule cannot tell
/// `#[cfg(feature = "test-support")]` from `#[cfg(not(feature = "test-support"))]`, and both can
/// guard PRODUCTION code, where scoping it as test would drop a production writer or authority
/// call out of every census that shares this classifier.
fn holds_test_cfg(attrs: TokenStream) -> bool {
    let Ok(attrs) = syn::Attribute::parse_outer.parse2(attrs) else {
        return false;
    };
    attrs.iter().any(|attr| {
        matches!(
            &attr.meta,
            syn::Meta::List(list)
                if list.path.is_ident("cfg")
                    && matches!(list.delimiter, syn::MacroDelimiter::Paren(_))
        ) && attr
            .parse_args::<syn::Meta>()
            .and_then(|meta| meta_holds_only_in_test_builds(&meta))
            .unwrap_or(false)
    })
}

/// True only for a `cfg` predicate POSITIVELY identified as test-only: `test`, the
/// `test-support` feature (which exists solely to expose test helpers to integration tests),
/// `any(..)` whose every operand is test-only, and `all(..)` with at least one test-only
/// operand. Everything else — `not(..)` of anything, other features, other options — can hold
/// in a production build and scores production. Returns `Err` on malformed sub-predicates so
/// the caller fails closed (scores production).
fn meta_holds_only_in_test_builds(meta: &syn::Meta) -> syn::Result<bool> {
    match meta {
        syn::Meta::Path(path) => Ok(path.is_ident("test")),
        syn::Meta::NameValue(nv) => {
            if nv.path.is_ident("feature") {
                if let syn::Expr::Lit(syn::ExprLit {
                    attrs,
                    lit: syn::Lit::Str(name),
                }) = &nv.value
                {
                    if attrs.is_empty() {
                        return Ok(name.value() == "test-support");
                    }
                }
            }
            Ok(false)
        }
        syn::Meta::List(list) => {
            if !matches!(list.delimiter, syn::MacroDelimiter::Paren(_)) {
                return Err(syn::Error::new_spanned(
                    list,
                    "expected parenthesized cfg predicate",
                ));
            }
            if list.path.is_ident("not") {
                let operands = list.parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                )?;
                if operands.len() != 1 {
                    return Err(syn::Error::new_spanned(
                        list,
                        "cfg(not(..)) takes exactly one predicate",
                    ));
                }
                let _ = meta_holds_only_in_test_builds(&operands[0])?;
                return Ok(false);
            }
            if list.path.is_ident("any") {
                let operands = list.parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                )?;
                if operands.is_empty() {
                    return Ok(false);
                }
                let mut all_test_only = true;
                for operand in &operands {
                    if !meta_holds_only_in_test_builds(operand)? {
                        all_test_only = false;
                    }
                }
                return Ok(all_test_only);
            }
            if list.path.is_ident("all") {
                let operands = list.parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                )?;
                let mut any_test_only = false;
                for operand in &operands {
                    if meta_holds_only_in_test_builds(operand)? {
                        any_test_only = true;
                    }
                }
                return Ok(any_test_only);
            }
            Ok(false)
        }
    }
}

/// CR-neutral source classification: which lines of `src` belong to a node a test-only `cfg`
/// attribute ([`holds_test_cfg`]) removes from a production build?
///
/// A `cfg` attribute applies to the ONE node it is written on. Where that node ends is a question
/// of Rust's grammar, so `syn`'s parser answers it: the source is parsed, and a test-only node is
/// marked from its first token to its last. Nothing here looks for a separator or a brace.
///
/// Every doubt resolves to PRODUCTION, the half a new site must not be missing from: a predicate
/// not positively test-only, a line a test node shares with other code, and an attribute inside a
/// macro's tokens, which the parser does not read. A file that does not parse panics rather than
/// scoring anything.
pub(super) fn cfg_test_scoped_lines(src: &str) -> Vec<bool> {
    let lines: Vec<&str> = src.lines().collect();
    let mut scoped = vec![false; lines.len()];
    // Every `#[cfg(..)]` contains `cfg`, so a source without it is not parsed.
    if src.contains("cfg") {
        let file = syn::parse_file(src)
            .unwrap_or_else(|e| panic!("the census source does not parse: {e}"));
        TestNodes {
            lines: &lines,
            scoped: &mut scoped,
        }
        .visit_file(&file);
    }
    scoped
}

/// Marks in `scoped` the lines of every test-only node of the syntax tree it visits.
struct TestNodes<'a> {
    lines: &'a [&'a str],
    scoped: &'a mut [bool],
}

impl TestNodes<'_> {
    /// Marks `node` if its outer attributes make it test-only, and says whether they did. A node's
    /// tokens open with its outer attributes, whatever its kind.
    fn scope(&mut self, node: &impl ToTokens) -> bool {
        let trees: Vec<TokenTree> = node.to_token_stream().into_iter().collect();
        let mut attrs = 0;
        while matches!(trees.get(attrs), Some(TokenTree::Punct(p)) if p.as_char() == '#')
            && matches!(trees.get(attrs + 1), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Bracket)
        {
            attrs += 2;
        }
        if attrs == 0 || !holds_test_cfg(trees[..attrs].iter().cloned().collect()) {
            return false;
        }
        let start = trees[0].span().start();
        let end = trees
            .iter()
            .map(|tree| tree.span().end())
            .fold(start, LineColumn::max);
        mark_lines(start, end, self.lines, self.scoped);
        true
    }
}

/// Overrides the visit of every node kind that takes outer attributes: a test-only node is marked
/// whole, and any other is searched for test-only nodes inside it.
macro_rules! scope_attributed_nodes {
    ($($visit:ident($node:ty)),* $(,)?) => {
        impl<'ast> Visit<'ast> for TestNodes<'_> {
            $(
                fn $visit(&mut self, node: &'ast $node) {
                    if !self.scope(node) {
                        visit::$visit(self, node);
                    }
                }
            )*
        }
    };
}

scope_attributed_nodes!(
    visit_item(syn::Item),
    visit_impl_item(syn::ImplItem),
    visit_trait_item(syn::TraitItem),
    visit_foreign_item(syn::ForeignItem),
    visit_stmt(syn::Stmt),
    visit_expr(syn::Expr),
    visit_arm(syn::Arm),
    visit_field(syn::Field),
    visit_variant(syn::Variant),
    visit_field_value(syn::FieldValue),
    visit_field_pat(syn::FieldPat),
    visit_pat(syn::Pat),
    visit_fn_arg(syn::FnArg),
    visit_generic_param(syn::GenericParam),
);

/// Marks the lines from `start` to `end`, leaving a first or last line that other code shares in
/// production.
fn mark_lines(start: LineColumn, end: LineColumn, lines: &[&str], scoped: &mut [bool]) {
    let alone = |line: usize| {
        let text = lines[line - 1];
        let before = line != start.line || text.chars().take(start.column).all(char::is_whitespace);
        let after: String = text.chars().skip(end.column).collect();
        let after = after.trim_start();
        // The comma separating a node from the next one in its list is the node's own.
        let after = after.strip_prefix(',').unwrap_or(after).trim_start();
        before && (line != end.line || after.is_empty() || after.starts_with("//"))
    };
    for line in start.line..=end.line {
        scoped[line - 1] = scoped[line - 1] || alone(line);
    }
}

/// Classify every `needle` hit in `src`, skipping COMMENT lines.
///
/// ⚠ THE COMMENT EXCLUSION IS A MEASURED DEVIATION FROM THE PLAN, DISCLOSED
/// HERE RATHER THAN ABSORBED. §6 R8's ROUND-7 pre-change-tree check asserts that
/// U1–U6 introduce no `WaitingFor::LoopShortcut {` token. Measured on this tree:
/// 5d U2's declare-time owner firewall added the DOC LINE
/// `// copied from `WaitingFor::LoopShortcut { proposer }`.` to `game/engine.rs`,
/// which a comment-blind bare anchor counts as one MORE production site. A comment
/// is not a code surface — it writes no offer and consumes none — so counting it
/// would make the tripwire fire on prose and would force the pinned number to be
/// re-measured by the very commit that ships the row. Excluding comment lines
/// restores the plan's PRODUCTION count exactly, INCLUDING its per-file
/// production multiset. (It does not restore the plan's original test-half count
/// of 12: that half has since been adjudicated repeatedly, and the assert
/// below is the authority for the pair. Prose that repeats a number is prose that
/// can go stale — this defers to the assert rather than restating it.)
/// THE COMMENT RULE IS THE CODE HALF OF THE LINE, not the whole line. Rejecting only lines that
/// OPEN with `//` left a needle sitting AFTER a trailing `//` counted as a writer, which breaks
/// the exclusion in both directions: a pure prose edit moves the pinned number with no code
/// change, and deleting a real writer while naming the same spelling in a trailing comment on a
/// surviving line HOLDS the number — the substitution class this census exists to catch.
/// [`super::source_census::code`] is the one home of that rule, shared by every census in
/// fail-CLOSED (a `//` preceded by a `"` on the same line is left in the code half, so a URL in
/// a string literal cannot hide a real writer behind it).
fn classify(src: &str, needle: &str, file: &str) -> Vec<Hit> {
    // Most walked files hold no hit, and those need no scoping.
    if !src.contains(needle) {
        return Vec::new();
    }
    let scoped = cfg_test_scoped_lines(src);
    src.lines()
        .enumerate()
        .filter(|(_, line)| code(line).contains(needle))
        .map(|(n, line)| Hit {
            file: file.to_string(),
            line: n + 1,
            in_test: scoped[n],
            text: line.trim().to_string(),
        })
        .collect()
}

pub(super) fn rs_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("read {dir:?}: {e}")) {
            let path = entry.expect("read dir entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

/// The two crate roots R8 walks. `crates/engine/tests/**` is deliberately NOT
/// walked: the acceptance rows that name the variant live there, and they are
/// consumers of the surface rather than members of it.
fn census(needle: &str) -> Vec<Hit> {
    let engine_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let ai_src = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("phase-ai")
        .join("src");
    let mut hits = Vec::new();
    for (root, prefix) in [(engine_src, "engine/src"), (ai_src, "phase-ai/src")] {
        for path in rs_files(&root) {
            let src =
                std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
            // Stable, checkout-independent label: `<crate>/src/...`. Built from the
            // walk root rather than from the absolute path, because the phase-ai
            // root is reached through `../` and would otherwise label as
            // `engine/../phase-ai/src/...`.
            let rel = path
                .strip_prefix(&root)
                .expect("walked path is under its root")
                .to_string_lossy()
                .replace('\\', "/");
            hits.extend(classify(&src, needle, &format!("{prefix}/{rel}")));
        }
    }
    hits
}

/// R8 CONJUNCT 1 — the offer-writer surface, pinned BIDIRECTIONALLY (an EQUALITY
/// on each half, so a REMOVED site fails too) and by per-file multiset.
///
/// A `#[cfg(test)]` site is the benign case this row's own failure message names: a test
/// fixture cannot make the period machinery certify. The per-file multiset below pins the
/// PRODUCTION half, the half §10 ruling condition (2) is about. Its VALUE is the assert's, not
/// this comment's.
///
/// ⚠ THE PRODUCTION HALF HAS BEEN ADJUDICATED TOO — `game/derived_views.rs`'s
/// `derive_views` arm, on the ground the failure message already excludes
/// `filter_state_for_viewer` on: a match PATTERN on `state.waiting_for` inside a
/// projection taking `&GameState`, minting no offer, unreachable unless a window
/// is already open, in a file holding no declare-time authority call. A benign
/// READ, so the assert is adjudicated and not relaxed. Phase 3 adds another
/// benign read: `game/visibility.rs`'s exhaustive
/// `redact_paid_cast_cleanup_authority` match projects/redacts an already-open
/// offer while minting no offer and holding no declaration or certification
/// authority. The assert below is where the pair is authoritative. A third benign
/// read, `WaitingFor::is_mana_ability_continuation` in `types/game_state.rs`,
/// names the variant only in its exhaustive `=> false` arm (not a mana ability's
/// activation). A fourth benign read, `play_trace::answer_optionality` in
/// `game/play_trace.rs`, names the variant only in its exhaustive `=> Mandatory`
/// arm: it classifies the answer to an open prompt, minting no offer and reading
/// none of its fields. A fifth benign read,
/// `WaitingFor::chooses_play_before_announcement` in `types/game_state.rs`, names
/// the variant only in its exhaustive `=> false` arm (not a pre-announcement
/// prompt). A sixth benign read, `drive_mana_outlet_offer` in `analysis/corpus.rs`,
/// reads the certificate of an offer `apply()` already minted and mints none. A
/// seventh benign read, the restore validator's `visit_waiting_for_chains` in
/// `types/game_state.rs`, names the variant only in its exhaustive no-op arm: a
/// loop-shortcut offer holds no suspended ability chain to check, and the walk
/// mints no offer and reads none of its fields. An eighth benign read, the Time Sieve
/// row in `analysis/corpus_tests.rs` (test code the census scans as production),
/// reads the schema of an offer the runner already minted and mints none. A ninth benign
/// site, `engine::answer_receipts` in `game/engine.rs`, reaches the receipts of an offer that is
/// already open: it mints no offer, certifies nothing, and cannot run unless the offer is open.
/// A tenth benign read, `normalize_restored_loop_shortcut_offer` in `types/game_state.rs`, retires
/// a restored offer that carries no measured headroom to ordinary priority: it reads an offer a
/// save already holds, mints none, and cannot run unless one is open. An eleventh benign read,
/// `WaitingFor::activation_announcement_stage` in `types/game_state.rs`, names the variant only in
/// its exhaustive `=> FollowsAnnouncement` arm: a classifier taking `&self` that maps each prompt
/// to its activation-announcement stage for the checked restore's refusal of legacy saves. It
/// mints no offer, certifies nothing, reads none of the offer's fields, and its arm cannot run
/// unless an offer is already open. A twelfth benign read, `opportunity_for_slot`'s loop-shortcut
/// arm in `game/interaction.rs`, reads the open offer's period objects from the authoritative
/// state; it mints no offer, certifies nothing, and cannot run unless an offer is open.
/// A thirteenth benign read, the exhaustive `WaitingFor` arm in
/// `derived_views.rs`'s private library pile projection, names the variant only to
/// return no pile view: it reads no field, mints no offer, and certifies nothing.
/// A fourteenth benign read, `ai_support::proposer_count`'s `let WaitingFor::LoopShortcut { .. }
/// = &window.waiting_for else { return None }` in `ai_support/mod.rs`, takes `&GameState`, mints
/// no offer, certifies nothing, holds no declare-time authority call, and answers only while an
/// offer is open. A fifteenth benign read, `proposer_loop_answer`'s
/// `matches!(.., WaitingFor::LoopShortcut { proposer, .. } if *proposer == ai_player)` guard in
/// `phase-ai/src/search.rs`, is the same kind of read on the same ground. A sixteenth and a
/// seventeenth benign read, `ShortcutWatch::record_offer` and `ShortcutWatch::record_answer` in
/// `phase-ai/src/bin/ai_commander.rs`, copy an open offer and its answer into a telemetry report:
/// each takes `&GameState`, mints no offer, certifies nothing, and reaches the arm only while an
/// offer is open. An eighteenth and a nineteenth benign read, `DeclaredLoop::is_offered` and
/// `AiSession::note_declared_loop` in `phase-ai/src/session.rs`, compare an open offer with the
/// loops an AI seat already took and remember its answer, on the same ground. A twentieth benign
/// read, the exhaustive `WaitingFor` arm in `derived_views.rs`'s `choice_source`, names the
/// variant only to return no source for an open prompt: it takes `&GameState`, reads no field of
/// the offer, mints none, and certifies nothing.
///
/// THE TEST HALF'S LATEST ADJUDICATION is `ActionResult::measured_cascade_for_tests` in
/// `types/game_state.rs`, under `#[cfg(any(test, feature = "test-support"))]`: a `matches!` read
/// that hands a test the cascade the production mint measured for the offer that same result
/// installed. It mints no offer, certifies nothing, and does not exist in a production build.
///
/// R8 CONJUNCT 2, same test — pin VALUE-legality has exactly ONE production
/// consumer (`analysis::decision_template::declaration_conforms`), that consumer
/// also runs `predictability_gate`'s COVERAGE half, and every production site
/// that publishes or accepts a declaration routes through it. Superseded shape,
/// recorded at the assert: a per-call-site `validate_pins`/`predictability_gate`
/// pairing rule, which could not see a site that ran neither.
///
/// ON FAILURE, the named consequence (§10 ruling condition (2)): a new
/// production site in a certification-path file, or a declare site that does not
/// route through the shared authority, means the period machinery may have
/// created a path that CERTIFIES WITHOUT DECLARING OR DRIVING. That converts
/// answer-legality-at-certification from a doc note into owed work, and the
/// U-series stops until it is carried. Adjudication is a human step; this is not
/// a test to relax. A new *read* site is the benign case and the message says so.
#[test]
fn the_loop_shortcut_offer_writer_surface_is_pinned_and_every_declare_site_validates_pins() {
    let hits = census(&anchor());
    let production: Vec<&Hit> = hits.iter().filter(|h| !h.in_test).collect();
    let in_test: Vec<&Hit> = hits.iter().filter(|h| h.in_test).collect();

    let mut per_file: BTreeMap<&str, usize> = BTreeMap::new();
    for h in &production {
        *per_file.entry(h.file.as_str()).or_default() += 1;
    }
    let multiset: Vec<(String, usize)> = per_file
        .iter()
        .map(|(f, n)| ((*f).to_string(), *n))
        .collect();

    assert_eq!(
        (production.len(), in_test.len()),
        (43, 38),
        "CR 733.2a OFFER-WRITER SURFACE CHANGED (not re-measured — this number is an \
         INVARIANCE pin over the whole 5d U-series).\n\
         The two CERTIFICATION-PATH writers are `reconcile_loop_shortcut` (the recorded road's \
         offer) and `offer_draw` (its mandatory-span arm), both in \
         `engine/src/game/engine.rs`. \
         `game/visibility.rs`'s `filter_state_for_viewer` writer is EXCLUDED by name and not \
         silently: it re-emits an ALREADY-minted offer into a per-viewer projection and cannot \
         run unless `state.waiting_for` is already a `LoopShortcut`. `game/derived_views.rs`'s \
         `derive_views` arm is excluded on the same ground, and is what moved the production \
         half: it is a match PATTERN on `state.waiting_for` inside a projection taking \
         `&GameState`, so it mints no offer and cannot run unless a `LoopShortcut` is already \
         open. That file holds no declare-time authority call. The exhaustive \
         `redact_paid_cast_cleanup_authority` match in `game/visibility.rs` is an additional \
         benign read on the same ground: it projects/redacts an already-open offer and owns no \
         declaration or certification authority. The exhaustive `WaitingFor` arm in \
         `derived_views.rs`'s private library pile projection is another benign read: it \
         returns no pile view and reads no offer field. The one in its `choice_source` is the \
         same: it returns no source and reads no offer field. `ai_support::proposer_count`'s `let ... else` \
         and `phase-ai` `search.rs`'s `proposer_loop_answer` guard are benign reads: each takes \
         `&GameState`, mints no offer, certifies nothing and answers only while an offer is \
         open. The `phase-ai` `policies/loop_shortcut.rs` test reads (a `proposer: P0` pattern, \
         a `!matches!` guard and `magda_offer`'s stop guard) are benign test reads.\n\
         A new PRODUCTION site in a certification-path file means the period machinery may \
         certify without declaring or driving — §10 ruling condition (2), i.e. \
         answer-legality-at-certification becomes OWED WORK and the U-series stops. A new READ \
         site is the benign case; adjudicate, do not relax the assert.\n\
         THE TEST HALF HAS BEEN ADJUDICATED ELEVEN TIMES.\n\
         measured per-file production multiset: {multiset:?}\n\
         production: {production:?}\n\
         test: {in_test:?}"
    );
    assert_eq!(
        multiset,
        vec![
            ("engine/src/ai_support/candidates.rs".to_string(), 1),
            ("engine/src/ai_support/mod.rs".to_string(), 1),
            ("engine/src/analysis/corpus.rs".to_string(), 1),
            ("engine/src/analysis/corpus_tests.rs".to_string(), 1),
            ("engine/src/analysis/repetition_delta.rs".to_string(), 1),
            ("engine/src/game/derived_views.rs".to_string(), 3),
            ("engine/src/game/effects/mod.rs".to_string(), 1),
            ("engine/src/game/engine.rs".to_string(), 6),
            ("engine/src/game/interaction.rs".to_string(), 6),
            ("engine/src/game/play_trace.rs".to_string(), 1),
            ("engine/src/game/scenario.rs".to_string(), 1),
            ("engine/src/game/visibility.rs".to_string(), 3),
            ("engine/src/types/game_state.rs".to_string(), 8),
            ("phase-ai/src/bin/ai_commander.rs".to_string(), 2),
            ("phase-ai/src/decision_kind.rs".to_string(), 1),
            ("phase-ai/src/policies/loop_shortcut.rs".to_string(), 1),
            ("phase-ai/src/projection.rs".to_string(), 1),
            ("phase-ai/src/search.rs".to_string(), 2),
            ("phase-ai/src/session.rs".to_string(), 2),
        ],
        "the COUNT can be preserved by a move that relocates a writer into a \
         certification-path file, so the per-file multiset is pinned too"
    );

    // ── CONJUNCT 2: pin VALUE-legality has exactly ONE production consumer, and it
    //    is the one that also runs the COVERAGE half ──
    //
    // ⚠ THE SHAPE OF THIS CONJUNCT CHANGED, AND THE OLD ONE IS RECORDED RATHER
    // THAN OVERWRITTEN. It used to pin `validate_pins(` at 3 production sites (1
    // definition + 2 declare-time call sites) and assert each CALL SITE had a
    // `predictability_gate(` hit within two lines. That pairing rule was a
    // per-call-site *convention*: it could only catch a site that forgot the
    // coverage half, never a site that ran BOTH gates against a differently-derived
    // `required` list — and it could not see `build_bounded_declaration`, which
    // PUBLISHED a declaration while running NEITHER gate (the C2b review's finding
    // F1). The two gates are now composed once, in
    // `analysis::decision_template::declaration_conforms`, and the invariant this
    // conjunct pins is the stronger one: production validates pin values in exactly
    // ONE place, that place runs both halves, and every declare-time site routes
    // through it. A relapse — a second `validate_pins(` consumer, or a declare site
    // that stops routing through the authority — fails the counts below.
    //
    // UNQUALIFIED anchors, deliberately: the fully-qualified
    // `crate::analysis::decision_template::validate_pins(` form matches only the
    // `engine.rs` site and under-counts by one — this plan's own finding 5,
    // applied symmetrically.
    let pins = census("validate_pins(");
    let pins_production: Vec<&Hit> = pins.iter().filter(|h| !h.in_test).collect();
    let pins_files: Vec<&str> = pins_production.iter().map(|h| h.file.as_str()).collect();
    assert_eq!(
        pins_files,
        vec![
            "engine/src/analysis/decision_template.rs",
            "engine/src/analysis/decision_template.rs"
        ],
        "expected `validate_pins(` to appear in production exactly twice, BOTH in \
         `analysis/decision_template.rs`: its own definition and its single consumer, \
         `declaration_conforms`. A hit in any other file is a declare-time site that \
         re-derives the pin firewall instead of routing through the shared authority — the \
         divergence C2b's F1 closed, where a PUBLISHER emitted a declaration under a weaker \
         predicate than the HANDLER accepts under. got {pins_production:?}"
    );

    // The one consumer runs the COVERAGE half too, asserted the way the old
    // per-call-site rule did: a `predictability_gate` hit within two lines.
    //
    // THE CONSUMER IS SELECTED BY ROLE, NOT BY LINE ORDER. `max_by_key(|h| h.line)` picked the
    // consumer only while the definition happened to sit ABOVE it; moving `pub fn validate_pins`
    // below `declaration_conforms` — a legal refactor this census has no business objecting to —
    // silently made the coverage assertion below check the DEFINITION line instead, i.e. measure
    // the wrong thing and report an unrelated failure. The definition is the hit whose text
    // declares the fn; the consumer is the other one, and both counts are asserted so a shape
    // this rule cannot classify fails loudly instead of defaulting.
    let gates = census("predictability_gate(");
    let (definitions, consumers): (Vec<&&Hit>, Vec<&&Hit>) = pins_production
        .iter()
        .partition(|h| h.text.contains("fn validate_pins("));
    assert_eq!(
        (definitions.len(), consumers.len()),
        (1, 1),
        "the two production `validate_pins(` hits must split by ROLE into exactly one \
         DEFINITION (`fn validate_pins(`) and exactly one CONSUMER. Anything else means the \
         role rule stopped classifying this surface and the coverage assertion below would be \
         measuring an unknown hit. definitions: {definitions:?}; consumers: {consumers:?}"
    );
    let consumer = consumers[0];
    assert!(
        gates
            .iter()
            .any(|g| g.file == consumer.file && g.line.abs_diff(consumer.line) <= 2),
        "CR 733.2a: validating pin VALUES without also running `predictability_gate`'s \
         COVERAGE check can accept a proposal that leaves a published choice unpinned — the \
         certifies-without-declaring shape §10 condition (2) names. Unpaired: {consumer:?}; \
         gates: {gates:?}"
    );

    // Every production site that asks "is this declaration legal?" — the declare
    // handler and the human ingress — routes through the authority; the bounded
    // publishers route through `declaration_pins_conform`.
    let authority = census("declaration_conforms(");
    let authority_production: Vec<&Hit> = authority.iter().filter(|h| !h.in_test).collect();
    let mut authority_per_file: BTreeMap<&str, usize> = BTreeMap::new();
    for h in &authority_production {
        *authority_per_file.entry(h.file.as_str()).or_default() += 1;
    }
    assert_eq!(
        authority_per_file.into_iter().collect::<Vec<_>>(),
        vec![
            ("engine/src/analysis/decision_template.rs", 1),
            ("engine/src/game/engine.rs", 1),
            ("engine/src/game/interaction.rs", 1),
        ],
        "expected 1 definition + 2 call sites: \
         `game/engine.rs::handle_declare_shortcut` (accept), \
         `game/interaction.rs::materialize_loop_shortcut_response` (human emit); \
         `game/engine.rs::build_bounded_declaration` and `game/engine.rs::bounded_offer_tail` \
         publish through `declaration_pins_conform`, the same gates less the aim walk. A MISSING \
         call site is a path that publishes or accepts a declaration under its own predicate; \
         a NEW one is benign but must be named here rather than absorbed. \
         got {authority_production:?}"
    );
}

/// R8 ANTI-VACUITY ARM 2 — THE FOREIGN-FORM PLANT.
///
/// Feeds the classifier a synthetic source carrying the anchor in FOUR forms the
/// round-2 construction anchor could not match — the bare literal in expression
/// position (the `types/game_state.rs` shape, the one genuinely-missed site),
/// `Some(..)`, a match-arm PATTERN, and `return ..` — plus one `cfg(test)`
/// mod-scoped copy of each. `(production, test) == (4, 4)`.
///
/// THE PLANT IS DELIBERATELY NOT IN THE PLAN'S OWN ANCHOR FORM. A tripwire that
/// only detects its own shape is the defect this row files against the
/// superseded instrument, and planting in that shape would repeat it.
///
/// KEYED, not trusted: the round-2 construction anchors are run over the SAME
/// input and must score `(0, 0)` — the measured statement that the old tripwire
/// was evadable — while the bare anchor scores `(4, 4)`. One instrument
/// resolving two different values on one input is what makes this a measurement
/// rather than a constant.
///
/// REVERT-PROBE (arm 3, the ONLY remaining non-trivial conjunct under a bare
/// anchor): remove the cfg-scope filter — i.e. make `cfg_test_scoped_lines`
/// return all-`false` — and the four mod-scoped plants count as production, so
/// `(4, 4)` becomes `(8, 0)` and this test FLIPS TO FAIL. The classifier is also
/// measured keyed on the real tree: the census assert above resolves a production
/// half and a test half that differ from each other and from this test's `(4, 4)`,
/// so it is not constant in either direction. THE PAIR IS NOT RESTATED HERE — this
/// sentence used to restate it, the test half moved under adjudication, and nothing
/// went red. The assert above is where that pair is authoritative, and the PROBE-PIN
/// block below re-measures it on every `probe-pin check`.
#[test]
fn the_cfg_scope_classifier_sees_four_foreign_forms_the_construction_anchor_misses() {
    let bare = anchor();
    let forms = [
        // 1. bare literal in ARGUMENT position — `types/game_state.rs`'s shape,
        //    the one site the construction anchor genuinely missed.
        format!(
            "    cases.push((\"answered by DeclareShortcut\", {bare} proposer: PlayerId(0) }}));"
        ),
        // 2. `Some(..)`.
        format!("    let offer = Some({bare} proposer, schema }});"),
        // 3. a match-arm PATTERN — a CONSUMER of the surface.
        format!("    match w {{ {bare} proposer, .. }} => *proposer, _ => return }};"),
        // 4. `return ..`.
        format!("    return {bare} proposer, schema, certificate, predicted_winner }};"),
    ];
    let mut src = String::from("fn production_side() {\n");
    for f in &forms {
        src.push_str(f);
        src.push('\n');
    }
    src.push_str("}\n\n#[cfg(test)]\npub(crate) mod tests {\n    fn test_side() {\n");
    for f in &forms {
        // Same four forms, one indent deeper, inside a `pub(crate) mod` — the
        // visibility prefix the superseded shell classifier's `/^mod /` misses.
        src.push_str("    ");
        src.push_str(f);
        src.push('\n');
    }
    src.push_str("    }\n}\n");

    let hits = classify(&src, &bare, "synthetic");
    let production = hits.iter().filter(|h| !h.in_test).count();
    let in_test = hits.iter().filter(|h| h.in_test).count();
    assert_eq!(
        (production, in_test),
        (4, 4),
        "the bare anchor must see all four foreign forms on BOTH sides of the cfg scope, and \
         the cfg-scope classifier must put the `pub(crate) mod tests` copies in the TEST \
         column. Removing the cfg-scope filter makes this (8, 0). hits: {hits:?}\nsrc:\n{src}"
    );

    for old in construction_anchors() {
        let old_hits = classify(&src, &old, "synthetic");
        assert_eq!(
            old_hits.len(),
            0,
            "keying control: the ROUND-2 construction anchor `{old}` scores 0 on input the \
             bare anchor scores 8 on — that is the measured statement that the superseded \
             tripwire was evadable, and it is what makes the (4, 4) above a measurement \
             rather than a constant. hits: {old_hits:?}"
        );
    }
}

/// THE CFG CLASSIFIER SCOPES ONLY POSITIVELY TEST-ONLY PREDICATES.
///
/// Two live guards bound the rule from either side. `ActionResult::measured_cascade_for_tests`
/// sits under `#[cfg(any(test, feature = "test-support"))]` and must score test; `play_trace.rs`'s
/// production `metered` sits under `#[cfg(not(feature = "test-support"))]` and must score
/// production, so an authority call planted beneath it still reaches the production filter that
/// the `validate_pins(` conjunct above reads. A substring classifier scores both as test.
#[test]
fn the_cfg_scope_classifier_scopes_only_positively_test_only_predicates() {
    for (attr, test_only) in [
        ("#[cfg(test)]", true),
        ("#[cfg(feature = \"test-support\")]", true),
        ("#[cfg(feature = r\"test-support\")]", true),
        ("#[cfg(any(test, feature = \"test-support\"))]", true),
        (
            "#[cfg(any(test, /* comment */ feature = \"test-support\"))]",
            true,
        ),
        ("#[cfg(all(test, feature = \"test-support\"))]", true),
        ("#[cfg(all(debug_assertions, test))]", true),
        ("    #[cfg(any(test, feature = \"test-support\",))]", true),
        ("#[cfg(test)] // trailing comment", true),
        ("#[allow(dead_code)] #[cfg(test)]", true),
        ("#[cfg(not(feature = \"test-support\"))]", false),
        ("#[cfg(not(test))]", false),
        ("#[cfg(not(any(test, feature = \"test-support\")))]", false),
        ("#[cfg(all(debug_assertions, not(test)))]", false),
        ("#[cfg(all(not(test) /*, test, */))]", false),
        (
            "#[cfg(all(not(test) /*, feature = \"test-support\", */))]",
            false,
        ),
        (
            "#[cfg(all(not(test) /* outer /*, test, */ inner */))]",
            false,
        ),
        (
            "#[cfg(all(not(test), feature = \"a\\\", test, \\\"b\"))]",
            false,
        ),
        (
            "#[cfg(all(not(test), feature = r#\"a\", test, \"b\"#))]",
            false,
        ),
        ("#[cfg(not(test))] // #[cfg(test)]", false),
        ("// #[cfg(test)]", false),
        ("/// #[cfg(test)]", false),
        ("#[cfg(any(test, feature = \"combo-verify\"))]", false),
        ("#[cfg(feature = \"test-support-extra\")]", false),
        ("#[cfg(feature = \"latest\")]", false),
        ("#[cfg(debug_assertions)]", false),
        ("#[cfg(any())]", false),
        ("#[cfg(all(test, not(a, b)))]", false),
        ("#[cfg(all[test])]", false),
        ("#[cfg[test]]", false),
        ("#[cfg(test)] fn same_line() {}", false),
        ("#[cfg(test)]\n#[allow(dead_code)]", true),
        ("#[cfg_attr(test, derive(Debug))]", false),
    ] {
        let src = format!("{attr}\nfn probe() {{\n    needle();\n}}\n");
        assert_eq!(
            in_test(&src, "needle()"),
            vec![test_only],
            "`{attr}` must score {}",
            if test_only { "test" } else { "production" }
        );
    }

    let bare = anchor();
    let src = format!(
        "#[cfg(any(test, feature = \"test-support\"))]\n\
         pub fn measured_cascade_for_tests(&self) -> bool {{\n\
         \x20   matches!(self.waiting_for, {bare} .. }})\n\
         }}\n\
         \n\
         #[cfg(not(feature = \"test-support\"))]\n\
         fn metered<R>(hook: impl FnOnce() -> R) -> R {{\n\
         \x20   let _ = {bare} .. }};\n\
         \x20   let _ = validate_pins(schema, template, 1, state);\n\
         \x20   hook()\n\
         }}\n\
         \n\
         #[cfg(all(not(test) /*, test, */))]\n\
         fn commented_production_guard() {{\n\
         \x20   let _ = {bare} .. }};\n\
         \x20   let _ = validate_pins(schema, template, 1, state);\n\
         }}\n"
    );
    let offer_hits: Vec<bool> = classify(&src, &bare, "synthetic.rs")
        .iter()
        .map(|h| h.in_test)
        .collect();
    assert_eq!(
        offer_hits,
        vec![true, false, false],
        "the getter's guard scopes its read as test; the negated and commented production guards \
         leave their sites in production"
    );
    let pins_hits: Vec<bool> = classify(&src, "validate_pins(", "synthetic.rs")
        .iter()
        .map(|h| h.in_test)
        .collect();
    assert_eq!(
        pins_hits,
        vec![false, false],
        "authority calls under `not(feature = \"test-support\")` and under a commented \
         `all(not(test) /*, test, */)` guard are production and must reach the census's \
         production filter"
    );
}

/// Whether each `needle` hit in `src` scores test, in line order.
fn in_test(src: &str, needle: &str) -> Vec<bool> {
    classify(src, needle, "synthetic.rs")
        .iter()
        .map(|hit| hit.in_test)
        .collect()
}

/// A TEST-ONLY `cfg` SCOPES EXACTLY THE NODE IT IS WRITTEN ON, whatever that node's kind,
/// visibility, layout or comments.
///
/// Each row is one attributed node carrying `probe()` inside it wherever its grammar allows one.
/// The production node after it always calls `validate_pins(`, which the census's production
/// filter must see: a scope that overruns the node hides that call, and one that stops short
/// scores the node's own `probe()` as production.
#[test]
fn a_test_only_cfg_scopes_its_own_node_and_nothing_after_it() {
    // (node, how many `probe()` lines it carries)
    let items = [
        // Imports: every visibility, grouped, with the brace on the header line.
        ("use some_module::{\n    A,\n    B,\n};", 0),
        ("pub use some_module::{\n    A,\n};", 0),
        ("pub(crate) use some_module::{\n    A,\n};", 0),
        ("pub(super) use some_module::{\n    A,\n};", 0),
        ("pub(self) use some_module::{\n    A,\n};", 0),
        ("pub(in crate::game) use some_module::{\n    A,\n};", 0),
        ("use some_module::A;", 0),
        // Modules: declared, and defined with a trailing header comment.
        ("mod tests;", 0),
        ("pub(self) mod tests; // out of line", 0),
        ("mod tests {\n    fn t() {\n        probe();\n    }\n}", 1),
        ("mod tests { // fixtures\n    fn t() {\n        probe();\n    }\n}", 1),
        ("pub(in crate::game) mod tests { /* fixtures */\n    fn t() {\n        probe();\n    }\n}", 1),
        // Functions: a multi-line signature, a brace in a string and in a comment, a qualifier.
        ("fn helper(\n    state: &State,\n) -> T {\n    probe();\n}", 1),
        ("fn helper() {\n    let brace = \"}\";\n    // }\n    probe();\n}", 1),
        ("pub(crate) const fn helper() {\n    probe();\n}", 1),
        ("pub unsafe extern \"C\" fn helper() {\n    probe();\n}", 1),
        // Items whose initializer or body holds a brace.
        ("const TABLE: Table = Table {\n    at: probe(),\n};", 1),
        ("static TABLE: Table = {\n    probe()\n};", 1),
        ("struct Unit;", 0),
        ("struct Fixture<A, B> {\n    a: A,\n}", 0),
        ("impl<A, B> Fixture<A, B> {\n    fn t() {\n        probe();\n    }\n}", 1),
        ("macro_rules! fixture {\n    () => { probe() };\n}", 1),
    ];
    for attr in [
        "#[cfg(test)]",
        "#[cfg(test)] // Test support",
        "#[cfg(any(test, feature = \"test-support\"))]\n#[allow(dead_code)]\n/// Documented.",
    ] {
        for (node, probes) in items {
            let src =
                format!("{attr}\n{node}\n\nfn production() {{\n    validate_pins(schema);\n}}\n");
            assert_eq!(
                in_test(&src, "probe()"),
                vec![true; probes],
                "inside:\n{src}"
            );
            assert_eq!(
                in_test(&src, "validate_pins("),
                vec![false],
                "after:\n{src}"
            );
        }
    }

    // Nodes inside a body or a list. Each source puts production code in the very next sibling,
    // one row per node kind the classifier visits.
    // (source around the node, test-only node, its `probe()` count, production sibling)
    let nodes = [
        // Statements and expressions.
        (
            "fn f() {\n@\n}",
            "let set = if a {\n    probe()\n} else {\n    probe()\n};",
            2,
            "validate_pins(schema);",
        ),
        (
            "fn f() {\n@\n}",
            "{\n    probe();\n}",
            1,
            "validate_pins(schema);",
        ),
        (
            "fn f() {\n@\n}",
            "result.record(probe());",
            1,
            "validate_pins(schema);",
        ),
        (
            "fn f() {\n@\n}",
            "if a {\n    probe();\n} else {\n    probe();\n}",
            2,
            "validate_pins(schema);",
        ),
        (
            "const A: [T; 2] = [\n@\n];",
            "probe(),",
            1,
            "validate_pins(schema),",
        ),
        // Match arms. A block body needs no comma, and the next arm may open with any pattern.
        (
            "fn f() {\nmatch w {\n@\n}\n}",
            "A => {\n    probe();\n}",
            1,
            "| B => validate_pins(schema),\n_ => {}",
        ),
        (
            "fn f() {\nmatch w {\n@\n}\n}",
            "| A => {\n    probe()\n}",
            1,
            "| B | C => {\n    validate_pins(schema)\n}",
        ),
        (
            "fn f() {\nmatch w {\n@\n}\n}",
            "A => {\n    probe();\n}",
            1,
            "&B => validate_pins(schema),",
        ),
        (
            "fn f() {\nmatch w {\n@\n}\n}",
            "A => {\n    probe();\n}",
            1,
            "(B, C) => validate_pins(schema),",
        ),
        (
            "fn f() {\nmatch w {\n@\n}\n}",
            "Offer { seat } => probe(),",
            1,
            "-1 => validate_pins(schema),",
        ),
        // Struct fields, variants, field values and field patterns.
        (
            "struct S {\n@\n}",
            "a: [u8; probe()],",
            1,
            "b: [u8; validate_pins()],",
        ),
        ("enum E {\n@\n}", "A = probe(),", 1, "B = validate_pins(),"),
        (
            "fn f() {\nlet o = Offer {\n@\n};\n}",
            "cascade: Some(probe()),",
            1,
            "after: validate_pins(schema),",
        ),
        (
            "fn f() {\nlet Offer {\n@\n} = o;\n}",
            "seat: probe!(),",
            1,
            "other: validate_pins!(),",
        ),
        // Parameters, generic parameters and associated items.
        ("fn f(\n@\n) {}", "a: probe!(),", 1, "b: validate_pins!(),"),
        (
            "fn f<\n@\n>() {}",
            "const A: u8 = { probe!() },",
            1,
            "const B: u8 = { validate_pins!() },",
        ),
        (
            "impl S {\n@\n}",
            "fn t() {\n    probe();\n}",
            1,
            "fn p() {\n    validate_pins();\n}",
        ),
        (
            "trait S {\n@\n}",
            "fn t() {\n    probe();\n}",
            1,
            "fn p() {\n    validate_pins();\n}",
        ),
        (
            "extern \"C\" {\n@\n}",
            "static A: [u8; probe!()];",
            1,
            "static B: [u8; validate_pins!()];",
        ),
    ];
    for (around, node, probes, production) in nodes {
        let src = around.replace('@', &format!("#[cfg(test)]\n{node}\n{production}"));
        // A row that is not valid Rust would fail the classifier for the wrong reason.
        syn::parse_file(&src).unwrap_or_else(|e| panic!("fixture does not parse: {e}\n{src}"));
        assert_eq!(in_test(&src, "probe"), vec![true; probes], "inside:\n{src}");
        assert_eq!(in_test(&src, "validate_pins"), vec![false], "after:\n{src}");
    }

    // The last node of a list ends with the list.
    let src =
        "enum E {\n    A,\n    #[cfg(test)]\n    Probe\n}\nfn p() { validate_pins(schema); }\n";
    assert_eq!(in_test(src, "Probe"), vec![true]);
    assert_eq!(in_test(src, "validate_pins("), vec![false]);

    // A line the test node shares with production code stays in production.
    let src = "#[cfg(test)]\nmod tests {\n} fn p() { validate_pins(schema); }\n";
    assert_eq!(in_test(src, "validate_pins("), vec![false]);

    // An attribute only quoted in a comment is none, so neither line it precedes is scoped.
    let src = "// #[cfg(test)]\nmod tests {\n    fn t() { probe() }\n}\nfn p() { validate_pins(schema); }\n";
    assert_eq!(in_test(src, "probe()"), vec![false]);
    assert_eq!(in_test(src, "validate_pins("), vec![false]);
}

/// The offer anchor keeps the same boundary: a match inside a test module with a commented header
/// scores test, and one in the next unguarded item scores production.
#[test]
fn an_offer_read_in_a_commented_test_module_scores_test_and_the_next_item_production() {
    let bare = anchor();
    let src = format!(
        "#[cfg(test)]\n\
         mod tests {{ // fixtures\n\
         \x20   fn t(w: &WaitingFor) -> bool {{\n\
         \x20       matches!(w, {bare} .. }})\n\
         \x20   }}\n\
         }}\n\
         fn production(w: &WaitingFor) -> bool {{\n\
         \x20   matches!(w, {bare} .. }})\n\
         }}\n"
    );
    assert_eq!(in_test(&src, &bare), vec![true, false]);
}
