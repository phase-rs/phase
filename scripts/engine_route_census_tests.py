#!/usr/bin/env python3
"""Tests for the engine route census: every rule must be able to fail.

Run:  python3 scripts/engine_route_census_tests.py
"""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path

import engine_route_census as census
from engine_route_census import DISPATCHER, GAME, RULES, Hit, Row, make_source
from zone_authority_census import CensusError

DISPATCH = """
fn resolve_effect_node(state: &mut GameState) -> Result<(), EffectError> {
    match effect {
        Effect::Token { .. } => token::resolve(state, ability, events),
        Effect::Draw { .. } if draw::is_empty(ability) => Ok(()),
        Effect::Draw { .. } => draw::resolve(state, ability, events),
    }
}
"""
HANDLERS = """
pub fn resolve(state: &mut GameState) -> Result<(), EffectError> { Ok(()) }
pub fn resolve_token(state: &mut GameState) -> Result<(), EffectError> { Ok(()) }
"""
# One bypass per rule, as the body of a function in game/planted.rs.
BYPASS = {
    "static-scans": "for s in battlefield_active_statics(state) {}",
    "handler-calls": "super::effects::token::resolve(state, ability, events)?;",
    "effect-errors": "let _ = resolve_token(state);",
    "zone-approvals": "let ok = zone_pipeline::ApprovedZoneChange::approve_post_replacement(event);",
    "replacement-delivery": "if let ReplacementResult::Execute(event) = replace_event(state) {}",
    "post-replacement-continuation": "state.install_ready_continuation(work);",
}
# The rules that count a function once: a second site is a second function of that name.
WHOLE_FN = {
    "pause-functions": "fn park_NAME() {}",
    "filter-answers": "fn NAME(o: &GameObject, p: &FilterProp) -> bool { matches!(p, FilterProp::Token) }",
    "cost-payers": "fn NAME(s: &GameState, c: &AbilityCost) { match c { AbilityCost::Tap => {} _ => {} } }",
}
RULE = {rule.name: rule for rule in RULES}


def tree(**files: str) -> dict[str, census.Source]:
    """The dispatcher, one handler module, and `files` under crates/engine/src/game."""
    texts = {DISPATCHER: DISPATCH, f"{GAME}/effects/token.rs": HANDLERS}
    texts |= {f"{GAME}/{name}.rs": text for name, text in files.items()}
    return {file: make_source(file, text) for file, text in texts.items()}


def planted(rule: str, fn: str = "planted", times: int = 1) -> str:
    whole_fn = WHOLE_FN.get(rule)
    if whole_fn:
        return "".join(f"mod m{i} {{\n{whole_fn.replace('NAME', fn)}\n}}\n" for i in range(times))
    return f"fn {fn}() {{\n" + f"    {BYPASS[rule]}\n" * times + "}\n"


def rows_for(rule: str, source: dict[str, census.Source]) -> str:
    """A complete, correctly laid out list for `source`."""
    status = (*RULE[rule].phases, "kept:route")[0]
    hits = census.census(RULE[rule], source)
    return census.render(RULE[rule], (Row(status, hit, n) for hit, n in hits.items()))


def report(rule: str, source: dict[str, census.Source], text: str) -> str:
    return "\n".join(census.check(RULE[rule], source, text))


def hits(rule: str, **files: str) -> dict[tuple[str, str], int]:
    return {(h.fn, h.pattern): n for h, n in census.census(RULE[rule], tree(**files)).items()
            if h.file != f"{GAME}/effects/token.rs"}


class EveryRule(unittest.TestCase):
    """The ratchet, run against each rule."""

    def test_a_listed_site_passes(self):
        for rule in RULE:
            with self.subTest(rule=rule):
                source = tree(planted=planted(rule))
                self.assertEqual(report(rule, source, rows_for(rule, source)), "")

    def test_a_planted_site_fails(self):
        for rule in RULE:
            with self.subTest(rule=rule):
                listed = rows_for(rule, tree(planted=planted(rule)))
                source = tree(planted=planted(rule), other=planted(rule))
                self.assertIn("new bypass", report(rule, source, listed))

    def test_a_second_use_in_a_listed_function_fails(self):
        for rule in RULE:
            with self.subTest(rule=rule):
                listed = rows_for(rule, tree(planted=planted(rule)))
                self.assertIn("1 -> 2", report(rule, tree(planted=planted(rule, times=2)), listed))

    def test_removing_one_site_does_not_pay_for_another(self):
        for rule in RULE:
            with self.subTest(rule=rule):
                listed = rows_for(rule, tree(planted=planted(rule)))
                result = report(rule, tree(other=planted(rule)), listed)
                self.assertIn("new bypass", result)
                self.assertIn("listed sites are gone", result)

    def test_a_stale_row_fails_and_prune_removes_it(self):
        for rule in RULE:
            with self.subTest(rule=rule):
                listed = rows_for(rule, tree(planted=planted(rule, times=2)))
                source = tree(planted=planted(rule))
                self.assertIn("2 -> 1", report(rule, source, listed))
                pruned = census.prune(census.parse(RULE[rule], listed), census.census(RULE[rule], source))
                self.assertEqual(report(rule, source, census.render(RULE[rule], pruned)), "")

    def test_prune_never_adds_or_raises_a_row(self):
        for rule in RULE:
            with self.subTest(rule=rule):
                listed = census.parse(RULE[rule], rows_for(rule, tree(planted=planted(rule))))
                grown = census.census(RULE[rule], tree(planted=planted(rule, times=2), other=planted(rule)))
                self.assertEqual(census.prune(listed, grown), listed)

    def test_test_items_comments_and_literals_are_not_sites(self):
        for rule in RULE:
            with self.subTest(rule=rule):
                site = planted(rule)
                commented = "".join(f"// {line}\n" for line in site.splitlines())
                quiet = (f"{commented}/* {site} */\nconst S: &str = r#\"{site}\"#;\n"
                         f"#[cfg(test)]\nmod tests {{\n{site}}}\n#[cfg(test)]\n{site}")
                self.assertEqual(hits(rule, planted=quiet), {})

    def test_production_code_after_a_test_module_is_still_read(self):
        for rule in RULE:
            with self.subTest(rule=rule):
                text = "#[cfg(test)]\nmod tests { fn t() {} }\n" + planted(rule)
                self.assertIn("new bypass", report(rule, tree(planted=text), rows_for(rule, tree())))


class Lists(unittest.TestCase):
    RULE = RULE["zone-approvals"]
    ROW = f"4a\t{GAME}/planted.rs\tplanted\tapprove_post_replacement\t1\n"

    def test_a_row_names_an_open_phase_or_a_reason_to_stay(self):
        for status in ("", "kept", "4z", "standing"):
            with self.subTest(status=status), self.assertRaisesRegex(CensusError, "neither an open"):
                census.parse(self.RULE, self.ROW.replace("4a", status, 1))
        self.assertEqual(len(census.parse(self.RULE, self.ROW)), 1)

    def test_a_closed_rule_rejects_an_open_row_and_keeps_its_kept_rows(self):
        closed = self.RULE._replace(phases=())
        with self.assertRaisesRegex(CensusError, "closed"):
            census.parse(closed, self.ROW)
        kept = census.parse(self.RULE, self.ROW.replace("4a", "kept:route", 1))
        source = tree(planted=planted("zone-approvals"))
        self.assertEqual(census.check(closed, source, census.render(closed, kept)), [])

    def test_a_rule_with_no_open_row_left_must_be_closed(self):
        self.assertIn("Set its `phases` to ()", "".join(census.check(self.RULE, tree(), "")))
        self.assertEqual(census.check(self.RULE._replace(phases=()), tree(), ""), [])

    def test_malformed_and_duplicate_rows_fail(self):
        for text in ("4a\tfile\tfn\n", self.ROW.replace("\t1\n", "\t0\n"),
                     self.ROW + self.ROW.replace("4a", "kept:route", 1)):
            with self.subTest(text=text), self.assertRaises(CensusError):
                census.parse(self.RULE, text)

    def test_a_kept_row_may_cover_a_whole_function(self):
        rule = RULE["cost-payers"]._replace(phases=())
        body = "match c { AbilityCost::Tap => {} AbilityCost::Mana { .. } => {} }"
        source = tree(planted=f"fn f(s: &GameState, c: &AbilityCost) {{ {body} }}")
        row = f"kept:inspects\t{GAME}/planted.rs\tf\t*\t1\n"
        text = census.render(rule, census.parse(rule, row))
        self.assertEqual(census.check(rule, source, text), [])
        self.assertIn("are gone", "".join(census.check(rule, tree(), text)))
        with self.assertRaisesRegex(CensusError, "only a kept row"):
            census.parse(RULE["cost-payers"], row.replace("kept:inspects", "13a"))

    def test_a_phase_keeps_its_comment_when_its_rows_are_gone(self):
        self.assertEqual(census.render(RULE["filter-answers"], []),
                         "# 6a\n# 6b\n# kept:inspects\n# kept:route\n# kept:builds\n")

    def test_an_unsorted_list_fails(self):
        hit = Hit(f"{GAME}/a.rs", "planted", "approve_post_replacement")
        text = census.render(self.RULE, [Row("4a", hit, 1),
                                         Row("4a", hit._replace(file=f"{GAME}/b.rs"), 1)])
        comment, first, second, *rest = text.splitlines(keepends=True)
        source = tree(a=planted("zone-approvals"), b=planted("zone-approvals"))
        self.assertEqual(census.check(self.RULE, source, text), [])
        self.assertIn("not sorted", "".join(census.check(
            self.RULE, source, "".join([comment, second, first, *rest]))))


class Patterns(unittest.TestCase):
    def test_importing_a_scan_under_another_name_is_a_site(self):
        self.assertEqual(
            hits("static-scans", planted="use super::functioning_abilities::battlefield_active_statics as s;"),
            {("<module>", "battlefield_active_statics"): 1})

    def test_the_owner_of_a_pattern_is_not_a_site(self):
        self.assertEqual(hits("static-scans", functioning_abilities=planted("static-scans")), {})
        self.assertEqual(hits("zone-approvals", zone_pipeline=planted("zone-approvals")), {})

    def test_a_handler_is_what_the_dispatcher_runs(self):
        body = "draw::is_empty(ability); draw::resolve(\n    state, ability, events); other::resolve(state);"
        self.assertEqual(hits("handler-calls", planted=f"fn f() {{ {body} }}"), {("f", "draw::resolve"): 1})

    def test_a_renamed_dispatcher_fails_loudly(self):
        with self.assertRaisesRegex(CensusError, "update DISPATCH_FNS"):
            list(census.find_handler_calls({DISPATCHER: make_source(DISPATCHER, "fn f() {}")}))

    def test_a_cost_kind_is_a_site_where_it_is_matched_on(self):
        for body in ("match c { AbilityCost::Tap => {} _ => {} }",
                     "match c { AbilityCost::Mana { .. } | AbilityCost::Tap if x => {} _ => {} }",
                     "if let Some(AbilityCost::Tap) = c {}", "let y = matches!(c, AbilityCost::Tap);",
                     "match (a, c) { (Some(_), AbilityCost::Tap) => {} _ => {} }"):
            with self.subTest(body=body):
                found = hits("cost-payers", planted=f"fn f(s: &GameState) {{ {body} }}")
                self.assertEqual(found.get(("f", "Tap")), 1)

    def test_building_a_cost_or_reading_it_without_the_game_is_not_a_site(self):
        for fn in ("fn f(s: &GameState) { pay(s, AbilityCost::Tap); if c == AbilityCost::Tap {} }",
                   "fn f(s: &GameState) { let c = AbilityCost::Mana { cost }; vec![AbilityCost::Tap] }",
                   "fn f(c: &AbilityCost) -> bool { matches!(c, AbilityCost::Tap) }"):
            with self.subTest(fn=fn):
                self.assertEqual(hits("cost-payers", planted=fn), {})

    def test_an_after_prompt_arm_is_a_site_of_its_event(self):
        arm = "fn handle_replacement_choice_inner() { match e { ProposedEvent::Tap { .. } => {} _ => {} } }"
        self.assertEqual(hits("replacement-delivery", engine_replacement=arm),
                         {("handle_replacement_choice_inner", "ProposedEvent::Tap"): 1})
        self.assertEqual(hits("replacement-delivery", other=arm), {})

    def test_every_way_to_drop_an_effect_error(self):
        for body, pattern in {
            "let _ = resolve_token(state);": "let _ = resolve_token",
            "let _ = super::effects::token::resolve(state);": "let _ = resolve",
            "if let Ok(()) = resolve_token(state) {}": "let Ok = resolve_token",
            "resolve_token(state).ok();": "resolve_token.ok",
            "let x = resolve_token(\n    state,\n)\n.unwrap_or_default();": "resolve_token.unwrap_or_default",
            "match resolve_token(state) { Ok(()) => {} Err(_) => {} }": "match resolve_token Err(_)",
            "match resolve_token(state) { Ok(()) => {} _ => {} }": "match resolve_token Err(_)",
            "match wrap(|| resolve_token(state)) { Ok(()) | Err(_) => {} }": "match resolve_token Err(_)",
            "match wrap(|| { resolve_token(state)?; Ok(()) }) { Ok(()) | Err(_) => {} }":
                "match resolve_token Err(_)",
            "let r = resolve_token(state); match r { Ok(()) => {} Err(_) => {} }":
                "match resolve_token Err(_)",
        }.items():
            with self.subTest(body=body):
                self.assertEqual(hits("effect-errors", planted=f"fn f() {{ {body} }}"), {("f", pattern): 1})

    def test_a_handled_error_or_another_functions_result_is_not_a_site(self):
        for body in (
            "resolve_token(state)?;",
            "match resolve_token(state) { Ok(()) => {} Err(e) => return Err(e) }",
            "match resolve_token(state) { Ok(()) => match x { _ => {} }, Err(e) => return Err(e) }",
            "match resolve_token(state)? { () => {} _ => {} }",
            "let _ = other::resolve(state);",
            "let _ = parse(x).ok();",
            "let r = resolve_token(state)?; match r { () => {} _ => {} }",
        ):
            with self.subTest(body=body):
                self.assertEqual(hits("effect-errors", planted=f"fn f() {{ {body} }}",
                                      other="fn resolve() {}"), {})


class Shapes(unittest.TestCase):
    """Each shape a rule sees beyond its plain form: planted, gone again, and beside a neighbour."""

    def shape(self, rule: str, site: str, pattern: str, neighbour: str, fn: str = "f") -> None:
        with self.subTest(rule=rule, site=site):
            source, quiet = tree(planted=site), tree(planted=neighbour)
            hit = Hit(f"{GAME}/planted.rs", fn, pattern)
            self.assertIn(f"{fn}  {pattern}  0 -> 1", report(rule, source, rows_for(rule, tree())))
            listed = rows_for(rule, source)
            self.assertEqual(report(rule, source, listed), "")
            self.assertIn("are gone", report(rule, quiet, listed))
            self.assertNotIn(hit, census.census(RULE[rule], quiet))

    def test_reading_an_objects_definitions(self):
        neighbour = "fn f(o: &mut GameObject) { o.static_definitions.push(d); let n = o.static_definitions.len(); }"
        for use in ("o.static_definitions.iter_all().any(g)", "for d in &o.static_definitions {}",
                    "o.static_definitions[0]", "o.static_definitions.as_slice()"):
            self.shape("static-scans", f"fn f(o: &GameObject) {{ {use} }}", "static_definitions", neighbour)
        self.shape("static-scans", "fn f(o: &GameObject) { o.base_static_definitions.iter() }",
                   "base_static_definitions", neighbour)
        self.shape("static-scans", "fn f(own_statics: &Definitions) { own_statics.iter_all() }",
                   "static_definitions", neighbour)

    def test_asking_each_of_many_objects_for_its_statics(self):
        one = "fn f(s: &GameState, o: &GameObject) { active_static_definitions(s, o); }"
        for walk, read in (("s.battlefield.iter()", "active_static_definitions"),
                           ("s.command_zone.iter()", "object_functioning_statics"),
                           ("s.objects.values()", "active_static_definitions_indexed"),
                           ("s.battlefield_phased_in_ids()", "active_static_definitions"),
                           ("&s.objects", "active_static_definitions"),
                           ("zone_object_ids(s, Zone::Battlefield)", "active_static_definitions")):
            self.shape("static-scans", f"fn f(s: &GameState) {{ for o in {walk} {{ {read}(s, o); }} }}",
                       "per-object scan", one + "\nfn g(s: &GameState) { s.battlefield.len(); }")

    def test_a_handler_reached_by_another_path(self):
        neighbour = "use super::effects::{token::Spec, draw}; fn f() { other::resolve(s); x.resolve(s); }"
        for site, fn in (("fn f() { run(token::resolve); }", "f"),
                         ("use super::effects::token as t;\nfn f() { t::resolve(s); }", "f"),
                         ("use super::effects::token::{resolve, Spec};", "<module>")):
            self.shape("handler-calls", site, "token::resolve", neighbour, fn)

    def test_a_handler_called_inside_its_own_module(self):
        own = {(h.fn, h.pattern) for h in census.census(RULE["handler-calls"], {
            DISPATCHER: make_source(DISPATCHER, DISPATCH),
            f"{GAME}/effects/token.rs": make_source(f"{GAME}/effects/token.rs",
                                                    HANDLERS + "fn again() { resolve(s); x.resolve(s); }")})}
        self.assertEqual(own, {("again", "token::resolve")})

    def test_an_effect_error_dropped_another_way(self):
        handled = ("fn f() { let r = resolve_token(state); log(&r); r?; drop(resolve_token(state)?); "
                   "if let Err(e) = resolve_token(state) { return Err(e); } }")
        for body, pattern in {
            "resolve_token(state).map(drop).ok();": "resolve_token.ok",
            "if let Err(e) = resolve_token(state) { log(e); }": "let Err = resolve_token",
            "drop(resolve_token(state));": "let _ = resolve_token",
            "_ = resolve_token(state);": "let _ = resolve_token",
            "let r = resolve_token(state); if r.is_err() {}": "resolve_token.is_err",
        }.items():
            self.shape("effect-errors", f"fn f() {{ {body} }}", pattern, handled)

    def test_a_cost_matched_by_a_function_that_reaches_the_game_indirectly(self):
        body = "match c { AbilityCost::Tap => {} _ => {} }"
        neighbour = f"struct V {{ n: u8 }} impl V {{ fn f(&self, c: &AbilityCost) {{ {body} }} }}"
        for site in (f"fn f<'a, T: Into<u8>>(s: &GameState) {{ {body} }}",
                     f"struct V<'a> {{ state: &'a GameState }}\nimpl V<'_> {{\n    fn f(&self) {{ {body} }}\n}}\n",
                     f"struct V {{ state: GameState }}\nfn f(v: &V) {{ {body} }}"):
            self.shape("cost-payers", site, "Tap", neighbour)

    def test_an_enum_imported_under_another_name(self):
        self.shape("cost-payers", "use x::AbilityCost as C;\nfn f(s: &GameState) { match c { C::Tap => {} } }",
                   "Tap", "use x::Other as C;\nfn f(s: &GameState) { match c { C::Tap => {} } }")

    def test_a_function_that_puts_work_aside_under_another_name(self):
        for name in ("park", "repark_batch", "stash_tail", "pause_payment", "defer_rest", "hold_entry"):
            self.shape("pause-functions", f"fn {name}(state: &mut GameState) {{}}", "fn",
                       f"fn {name.replace('park', 'spark')}(state: &GameState) {{}} fn holds(s: &mut GameState) {{}}",
                       name)


class Messages(unittest.TestCase):
    def test_a_new_cost_or_event_kind_is_told_its_row(self):
        for rule, phase in (("cost-payers", "13j"), ("replacement-delivery", "12o")):
            with self.subTest(rule=rule):
                result = report(rule, tree(planted=planted(rule)), "")
                self.assertRegex(result, rf"kind of (?:cost|event)[^`]*`{phase}` row")
                self.assertIn(phase, RULE[rule].phases)

    def test_prune_settles_a_row_both_sides_of_a_merge_lowered(self):
        rule = RULE["zone-approvals"]
        row = Lists.ROW.replace("\t1\n", "\t3\n")
        both = row + row.replace("\t3\n", "\t2\n")
        with self.assertRaisesRegex(CensusError, "run --prune"):
            census.parse(rule, both)
        self.assertEqual([r.count for r in census.parse(rule, both, merging=True)], [2])


class Tree(unittest.TestCase):
    def test_every_crate_is_read_and_test_only_files_are_not(self):
        with tempfile.TemporaryDirectory() as root:
            files = {
                "crates/engine/src/lib.rs": "mod a;\n#[cfg(test)]\nmod fixtures;\n",
                "crates/engine/src/a.rs": "fn f() {}\n",
                "crates/engine/src/a_tests.rs": "fn f() {}\n",
                "crates/engine/src/fixtures.rs": "fn f() {}\n",
                "crates/engine/src/fixtures/deep.rs": "fn f() {}\n",
                "crates/phase-ai/src/lib.rs": "fn f() { battlefield_active_statics(s); }\n",
            }
            for name, text in files.items():
                path = Path(root, name)
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, encoding="utf-8")
            census.REPO_ROOT, saved = Path(root), census.REPO_ROOT
            try:
                found = census.read_tree()
            finally:
                census.REPO_ROOT = saved
        self.assertEqual(sorted(found), ["crates/engine/src/a.rs", "crates/engine/src/lib.rs",
                                         "crates/phase-ai/src/lib.rs"])


if __name__ == "__main__":
    sys.exit(0 if unittest.main(exit=False).result.wasSuccessful() else 1)
