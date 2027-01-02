//! Stack entries are edited in place only through `stack::edit_stack_entry`'s authority
//! (CR 405.2: an entry keeps its position) or at an allowlisted site.
//!
//! The walk parses every production file under `crates/engine/src` with `syn` (`*_tests.rs`,
//! `#![cfg(test)]` files, and `#[cfg(test)]` / `#[test]` items skipped), renders each function
//! body to tokens with every bracket group collapsed to one `[_]` token (its contents walked as a
//! body of their own), and reports an in-place write to a `stack` entry: a mutating method on
//! `stack`, `stack[_].ability_mut` / `.kind`, an assignment through `stack[_]` and any receiver
//! chain of fields and indexes, and `&mut` of an entry or of the whole stack. A write inside a
//! `macro_rules!` body or through a renamed binding is not seen.

use std::collections::BTreeSet;
use std::path::Path;

use syn::__private::ToTokens;
use syn::parse::Parser;
use syn::{Attribute, ImplItem, Item, TraitItem};

use super::loop_shortcut_offer_writer_census::rs_files;

const METHODS: &[&str] = &[
    "iter_mut",
    "back_mut",
    "front_mut",
    "get_mut",
    "last_mut",
    "first_mut",
    "focus_mut",
    "set",
    "update",
];

/// The census `assign` class (`scripts/cr733_mutation_census.py::build_write_regexes`).
const ASSIGN_OPS: &[&str] = &[
    "=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=",
];

/// The `(file, fn)` sites allowed to write a stack entry in place.
const ALLOWLIST: &[(&str, &str)] = &[
    // The edit authority and the cast and cycling finalizations, all journaled.
    ("game/stack.rs", "apply_resolved_stack_entry_edit"),
    ("game/stack.rs", "apply_resolved_stack_entry_finalize"),
    ("game/stack.rs", "finalize_completed_cycle"),
    (
        "game/casting_costs.rs",
        "finalize_cast_with_phyrexian_choices_inner",
    ),
    // Filtered copies for a viewer.
    ("game/visibility.rs", "redact_activation_records"),
    ("game/visibility.rs", "filter_state_for_scope"),
    (
        "game/visibility.rs",
        "redact_hidden_library_identity_carriers",
    ),
    // Analysis clones.
    ("analysis/resource.rs", "cover_projection"),
    ("analysis/resource.rs", "stack_pin_liveness"),
    ("analysis/resource.rs", "set_aside_unread_trigger_events"),
    ("analysis/resource.rs", "project_out_resources"),
    // Loop-equivalence normalization of clones.
    ("types/game_state.rs", "normalize_for_loop_with_rank"),
    (
        "types/game_state.rs",
        "canonicalize_lki_incarnations_for_loop",
    ),
    ("types/game_state.rs", "for_each_loop_ability_carrier_mut"),
    ("types/game_state.rs", "visit_loop_keyword_pins_mut"),
    (
        "types/game_state.rs",
        "for_each_trigger_event_carrier_mut_with",
    ),
    // A `serde_json::Value` bound to `stack`.
    (
        "types/resolution.rs",
        "migrate_legacy_change_zone_member_entries",
    ),
    (
        "types/resolution.rs",
        "migrate_legacy_change_zone_performers",
    ),
    ("types/resolution.rs", "migrate_legacy_prospective_entrants"),
    // Recovery of a decoded state before it is live.
    (
        "types/game_state.rs",
        "validate_or_recover_legacy_damage_each_player_source",
    ),
    (
        "types/game_state.rs",
        "resolve_legacy_give_control_recipients_untargeted",
    ),
    ("game/exile_links.rs", "restore_waiting_abilities"),
    ("game/exile_links.rs", "restore_departed_triggers"),
];

fn is_cfg_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("test")
            || (attr.path().is_ident("cfg") && {
                let meta = attr.meta.to_token_stream().to_string().replace(' ', "");
                meta == "cfg(test)" || meta.starts_with("cfg(all(test")
            })
    })
}

/// Tokens of one body; each bracket group becomes `[_]` and its contents are pushed to
/// `bodies`. Joint punctuation is glued, so `+=` is one token and `==` is never `=`.
fn render(ts: impl ToTokens, bodies: &mut Vec<Vec<String>>) -> Vec<String> {
    let parser = |input: syn::parse::ParseStream| {
        input.step(|cursor| {
            let mut out = Vec::new();
            walk_cursor(*cursor, &mut out, bodies);
            let mut end = *cursor;
            while let Some((_, next)) = end.token_tree() {
                end = next;
            }
            Ok((out, end))
        })
    };
    parser
        .parse2(ts.to_token_stream())
        .expect("token stream re-parses")
}

fn walk_cursor(mut c: syn::buffer::Cursor, out: &mut Vec<String>, bodies: &mut Vec<Vec<String>>) {
    let mut joint = false;
    loop {
        if let Some((punct, next)) = c.punct() {
            match out.last_mut() {
                Some(last) if joint => last.push(punct.as_char()),
                _ => out.push(punct.as_char().to_string()),
            }
            joint = format!("{:?}", punct.spacing()) == "Joint";
            c = next;
            continue;
        }
        joint = false;
        if let Some((ident, next)) = c.ident() {
            out.push(ident.to_string());
            c = next;
        } else if let Some((inner, delimiter, _, next)) = c.any_group() {
            let delimiter = format!("{delimiter:?}");
            if delimiter == "Bracket" {
                let mut contents = Vec::new();
                walk_cursor(inner, &mut contents, bodies);
                bodies.push(contents);
                out.push("[_]".to_string());
            } else {
                out.push(format!("<{delimiter}"));
                walk_cursor(inner, out, bodies);
                out.push(format!("{delimiter}>"));
            }
            c = next;
        } else if let Some((lit, next)) = c.literal() {
            out.push(lit.to_string());
            c = next;
        } else if let Some((_, next)) = c.lifetime() {
            out.push("'_".to_string());
            c = next;
        } else {
            break;
        }
    }
}

/// A `\w+` token: an identifier, or a tuple index such as the `0` of `projected.0.stack`.
fn is_word(token: &str) -> bool {
    !token.is_empty() && token.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// Whether `tokens[at]` (a `stack`) starts an in-place write.
fn writes_entry(tokens: &[String], at: usize) -> bool {
    let next = |offset: usize| tokens.get(at + offset).map(String::as_str);
    if next(1) == Some(".")
        && next(2).is_some_and(|m| METHODS.contains(&m))
        && next(3) == Some("<Parenthesis")
    {
        return true;
    }
    if next(1) == Some("[_]") {
        if next(2) == Some(".") && matches!(next(3), Some("ability_mut" | "kind")) {
            return true;
        }
        let mut cursor = at + 2;
        loop {
            match tokens.get(cursor).map(String::as_str) {
                Some(".") if tokens.get(cursor + 1).is_some_and(|t| is_word(t)) => cursor += 2,
                Some("[_]") => cursor += 1,
                Some(op) if ASSIGN_OPS.contains(&op) => return true,
                _ => break,
            }
        }
    }
    // `& mut` then a receiver chain ending in `stack`, of an entry or of the whole stack.
    let mut start = at;
    while start >= 2 && tokens[start - 1] == "." && is_word(&tokens[start - 2]) {
        start -= 2;
    }
    let borrowed = start >= 2 && tokens[start - 1] == "mut" && tokens[start - 2] == "&";
    borrowed && (next(1) == Some("[_]") || start < at)
}

fn check(file: &str, function: &str, body: impl ToTokens, hits: &mut BTreeSet<(String, String)>) {
    let mut bodies = Vec::new();
    let top = render(body, &mut bodies);
    bodies.push(top);
    for tokens in &bodies {
        if (0..tokens.len()).any(|at| tokens[at] == "stack" && writes_entry(tokens, at)) {
            hits.insert((file.to_string(), function.to_string()));
        }
    }
}

fn walk(items: &[Item], file: &str, hits: &mut BTreeSet<(String, String)>) {
    for item in items {
        match item {
            Item::Fn(f) if !is_cfg_test(&f.attrs) => {
                check(file, &f.sig.ident.to_string(), &f.block, hits)
            }
            Item::Impl(block) if !is_cfg_test(&block.attrs) => {
                for item in &block.items {
                    if let ImplItem::Fn(f) = item {
                        if !is_cfg_test(&f.attrs) {
                            check(file, &f.sig.ident.to_string(), &f.block, hits);
                        }
                    }
                }
            }
            Item::Trait(t) if !is_cfg_test(&t.attrs) => {
                for item in &t.items {
                    if let TraitItem::Fn(f) = item {
                        if let (Some(body), false) = (&f.default, is_cfg_test(&f.attrs)) {
                            check(file, &f.sig.ident.to_string(), body, hits);
                        }
                    }
                }
            }
            Item::Mod(module) if !is_cfg_test(&module.attrs) => {
                if let Some((_, items)) = &module.content {
                    walk(items, file, hits);
                }
            }
            _ => {}
        }
    }
}

fn walk_source(file: &str, source: &str, hits: &mut BTreeSet<(String, String)>) -> bool {
    let parsed = syn::parse_file(source).unwrap_or_else(|e| panic!("{file}: {e}"));
    if is_cfg_test(&parsed.attrs) {
        return false;
    }
    walk(&parsed.items, file, hits);
    true
}

fn pairs(hits: &BTreeSet<(String, String)>) -> BTreeSet<(&str, &str)> {
    hits.iter().map(|(f, n)| (f.as_str(), n.as_str())).collect()
}

#[test]
fn stack_entries_are_edited_only_through_the_edit_authority() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut hits = BTreeSet::new();
    let mut parsed = 0;
    for path in rs_files(&src) {
        let file = path
            .strip_prefix(&src)
            .expect("walked under src")
            .to_string_lossy()
            .replace('\\', "/");
        if file.ends_with("_tests.rs") {
            continue;
        }
        let source = std::fs::read_to_string(&path).expect("source reads");
        parsed += usize::from(walk_source(&file, &source, &mut hits));
    }
    assert!(parsed > 0, "no production file was parsed");
    assert!(
        hits.contains(&(
            "game/stack.rs".to_string(),
            "apply_resolved_stack_entry_edit".to_string()
        )),
        "the walk must see the edit authority's own write: {hits:?}"
    );
    let allowed: BTreeSet<(&str, &str)> = ALLOWLIST.iter().copied().collect();
    assert_eq!(pairs(&hits), allowed);
}

#[test]
fn the_walk_reports_each_walked_shape_once() {
    let mut writers = Vec::new();
    for method in METHODS {
        writers.push(format!("fn w() {{ state.stack.{method}(0); }}"));
    }
    for body in [
        "if let Some(a) = state.stack[i].ability_mut() { a.x = 1; }",
        "state.stack[i].kind = k;",
        "state.stack[i] = e;",
        "state.stack[i].f = 1;",
        "state.stack[i].f += 1;",
        "state.stack[i].a.b -= 1;",
        "state.stack[i].f[j] = x;",
        "state.stack[idx[0]].f = 1;",
        "let e = &mut state.stack[i];",
        "let s = &mut state.stack;",
    ] {
        writers.push(format!("fn w() {{ {body} }}"));
    }
    writers.push("impl S { fn w(&mut self) { self.stack.set(0, e); } }".to_string());
    writers.push("mod inner { fn w() { state.stack.iter_mut(); } }".to_string());
    writers.push("trait T { fn w(&mut self) { self.stack.get_mut(0); } }".to_string());
    for source in &writers {
        let mut hits = BTreeSet::new();
        walk_source("hostile.rs", source, &mut hits);
        assert_eq!(hits.len(), 1, "{source}");
    }

    for source in [
        "fn r() { if state.stack[i].x == 1 {} }",
        "fn r() { if state.stack[i].x <= 1 {} }",
        "fn r() { let n = state.stack.iter().count(); }",
        "#[cfg(test)] mod tests { fn t() { state.stack.iter_mut(); } }",
        "#[test] fn t() { state.stack[0] = e; }",
        "#![cfg(test)] fn t() { state.stack.iter_mut(); }",
    ] {
        let mut hits = BTreeSet::new();
        walk_source("control.rs", source, &mut hits);
        assert!(hits.is_empty(), "{source}");
    }
}
