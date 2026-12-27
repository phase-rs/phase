#!/usr/bin/env python3
"""Whole-tree gate on engine code that bypasses the one route for a kind of change.

Each rule names a pattern, the files that may use it, and the route new code must
take. Every other site is a row of `scripts/engine-routes/<rule>.tsv`:

    status <TAB> file <TAB> function <TAB> pattern <TAB> count

`status` says why the site may still exist:

    3a               open: the phase of the engine one-route plan that removes it
    kept:inspects    kept: it only reads or classifies
    kept:route       kept: it is the route itself
    kept:builds      kept: it constructs or recomputes the thing the route reads

    a site with no row, or more sites than its row counts   -> fails: take the route
    fewer sites than a row counts                           -> fails: run --prune
    no open row left while the rule still names phases      -> fails: close the rule

A kept row may name the whole function with pattern `*` and count 1. Closing a
rule (`phases=()`) makes any open row an error, for good; kept rows stay as the
allowlist.

There is no total, so removing one site never makes room for another. A row is
keyed on the enclosing function, not the line, so it survives line drift. Within
one function two uses of the same pattern are the same row: swapping one for
another there is invisible to this gate.

"Production code" (test items skipped wherever they sit in the file, comments and
literals removed, loud failure on a brace desync) is defined once, by
zone_authority_census.py, and reused here.

Usage:
    scripts/engine_route_census.py --check   # gate (check-engine-authorities.sh, section F)
    scripts/engine_route_census.py --list    # print every site found, listed or not
    scripts/engine_route_census.py --prune   # delete stale rows; never adds or raises one
"""

from __future__ import annotations

import argparse
import re
import sys
from bisect import bisect_right
from collections import Counter
from collections.abc import Callable, Iterable, Iterator
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path
from typing import NamedTuple

from zone_authority_census import (
    REPO_ROOT,
    TEST_SUPPORT_FILES,
    CensusError,
    is_feature_gated_test_support_module,
    iter_production_lines,
)

KEPT = ("kept:inspects", "kept:route", "kept:builds")
LISTS = REPO_ROOT / "scripts" / "engine-routes"
GAME = "crates/engine/src/game"
DISPATCHER = f"{GAME}/effects/mod.rs"
DISPATCH_FNS = ("resolve_effect_node", "resolve_legacy_effect")


class Source(NamedTuple):
    """One file's production code, joined so that a pattern may span lines."""

    file: str
    code: str
    starts: list[int]  # offset of each production line in `code`
    fns: list[str]  # enclosing function of each production line

    def fn_at(self, offset: int) -> str:
        return self.fns[bisect_right(self.starts, offset) - 1]


class Hit(NamedTuple):
    file: str
    fn: str
    pattern: str


class Rule(NamedTuple):
    name: str  # the list is engine-routes/<name>.tsv
    phases: tuple[str, ...]  # phases an open row may name; () once the rule is closed
    allowed: frozenset[str]  # `file` or `file::function` that may use the pattern
    find: Callable[[dict[str, Source]], Iterator[tuple[Source, int, str]]]
    needle: str  # regex; a file outside the engine crate without a match is not read
    route: str  # what new code must do instead


def make_source(file: str, text: str) -> Source:
    rows = [(code, fn) for _i, _raw, code, fn in
            iter_production_lines(file, text.splitlines(), skip_cfg_test_items=True)]
    starts, offset = [], 0
    for code, _fn in rows:
        starts.append(offset)
        offset += len(code) + 1
    return Source(file, "\n".join(code for code, _fn in rows), starts, [fn for _code, fn in rows])


def module_name(file: str) -> str:
    """The module a file defines: its stem, or its directory for `mod.rs`."""
    path = Path(file)
    return path.parent.name if path.name == "mod.rs" else path.stem


def balanced_end(code: str, start: int) -> int:
    """Offset just past the bracket that closes the one at `start`."""
    close = {"(": ")", "{": "}", "[": "]", "<": ">"}[code[start]]
    depth = 0
    for i in range(start, len(code)):
        if code[i] == code[start]:
            depth += 1
        elif code[i] == close and not (close == ">" and code[i - 1] in "-="):
            depth -= 1
            if depth == 0:
                return i + 1
    raise CensusError(f"unclosed `{code[start]}`")


CALL = re.compile(r"(?<!\w)(?P<path>(?:\w+::)*)(?P<name>\w+)\s*\(")
FN_NAME = re.compile(r"\bfn\s+(\w+)\s*")


def signature(source: Source, declaration: re.Match[str]) -> str:
    """A function's generics, parameters and return type."""
    return re.compile(r"[^{;]*").match(source.code, declaration.end()).group()


def calls(source: Source) -> Iterator[tuple[re.Match[str], str | None]]:
    """Every call token and its last path segment (`None` when unqualified)."""
    for m in CALL.finditer(source.code):
        if source.code[max(0, m.start() - 3):m.start()] != "fn ":
            segments = m.group("path").split("::")
            yield m, segments[-2] if len(segments) > 1 else None


def enclosing_open(code: str, offset: int) -> int | None:
    """Offset of the `(` directly around `offset`, or `None` outside a parenthesis."""
    depth = 0
    for i in range(offset - 1, -1, -1):
        if code[i] in ")]}":
            depth += 1
        elif code[i] in "([{":
            if depth == 0:
                return i if code[i] == "(" else None
            depth -= 1
        elif code[i] == ";" and depth == 0:
            return None
    return None


PATTERN_END = re.compile(r"\s*(?:=>|\|(?!\|)|if\b|=(?!=))")
GROUP_GOES_ON = re.compile(r"\s*[,)]")


def in_pattern(code: str, start: int, end: int) -> bool:
    """Whether the path at `start..end` is matched on, not built or compared.

    Skips the variant's own fields, then steps out of enclosing parentheses
    (`Some(X)`, a tuple) until it finds what follows the whole pattern.
    """
    if code[:start].rstrip().endswith(("==", "!=")):
        return False
    fields = re.compile(r"\s*[({]").match(code, end)
    if fields:
        end = balanced_end(code, fields.end() - 1)
    while not PATTERN_END.match(code, end):
        group = enclosing_open(code, start) if GROUP_GOES_ON.match(code, end) else None
        if group is None:
            return False
        if code[:group].endswith("matches!"):
            return True
        start, end = group, balanced_end(code, group)
    return True


def matched_variants(source: Source, enums: str) -> Iterator[tuple[int, str]]:
    """Each variant of `enums` matched on, also where the enum is imported under another name."""
    names = "|".join((enums, *re.findall(rf"\b(?:{enums})\s+as\s+([A-Z]\w*)", source.code)))
    for m in re.finditer(rf"\b(?:{names})::([A-Z]\w*)", source.code):
        if in_pattern(source.code, m.start(), m.end()):
            yield m.start(), m.group(1)


def home_of(source: Source, offset: int) -> int:
    """Offset of the declaration of the function around `offset`, or -1 at module level."""
    declaration = f"fn {source.fn_at(offset)}"
    home = source.code.rfind(declaration, 0, offset)
    while home >= 0 and re.match(r"\w", source.code[home + len(declaration):]):
        home = source.code.rfind(declaration, 0, home)
    return home


STRUCT = re.compile(r"\bstruct\s+(\w+)[^;{(]*[{(]")
TOP_LEVEL_IMPL = re.compile(r"^(?:impl\b[^{;]*\{|\})", re.M)


def seeing(tree: dict[str, Source], *facts: str) -> re.Pattern[str]:
    """One of the types `facts`, or a struct with a `GameState` in a field."""
    views = {m.group(1) for source in tree.values() for m in STRUCT.finditer(source.code)
             if re.search(r"\bGameState\b", source.code[m.end():balanced_end(source.code, m.end() - 1)])}
    return re.compile(rf"\b(?:{'|'.join((*facts, *sorted(views)))})\b")


def takes(source: Source, home: int, types: re.Pattern[str]) -> bool:
    """Whether the function declared at `home` has a parameter, or a `self`, of one of `types`."""
    if home < 0:
        return False
    params = FN_NAME.match(source.code, home).end()
    if source.code[params] == "<":
        params = balanced_end(source.code, params)
    end = balanced_end(source.code, params)
    if types.search(source.code, params, end):
        return True
    if not re.search(r"\bself\b", source.code[params:end]):
        return False
    impl = "}"
    for m in TOP_LEVEL_IMPL.finditer(source.code, 0, home):
        impl = m.group()
    return types.search(impl) is not None


# --- rule: static-scans -----------------------------------------------------
def named(*names: str) -> Callable[[dict[str, Source]], Iterator[tuple[Source, int, str]]]:
    """Any mention, so importing a function under another name is a site too."""
    pattern = re.compile(rf"\b({'|'.join(names)})\b")

    def find(tree: dict[str, Source]) -> Iterator[tuple[Source, int, str]]:
        for source in tree.values():
            for m in pattern.finditer(source.code):
                yield source, m.start(), m.group(1)

    return find


RAW_STATICS = re.compile(
    r"\b(?P<read>(?:base_)?static_definitions)\s*"
    r"(?:\.\s*(?:iter|iter_all|iter_unchecked|into_iter|as_slice|as_ref|get|first|last|0)\b|\[)"
    r"|\bin\s+&?[\w.]*?\b(?P<loop>(?:base_)?static_definitions)\s*\{"
    r"|\b\w*statics\s*\.\s*(?:iter_all|iter_unchecked|as_slice)\b")
# `statics_of` is what phase 3a names the per-object read.
OBJECT_STATICS = re.compile(r"\b(?:active_static_definitions(?:_indexed|_for_attack)?"
                            r"|object_functioning_statics|statics_of)\s*\(")
MANY_OBJECTS = re.compile(r"\.\s*(?:battlefield\w*|command_zone)\b|\bobjects\s*(?:\.\s*(?:values|iter)\b|\{)"
                          r"|\bzone_object_ids\s*\(")
SYNTAX_CRATES = ("crates/phase-ast/", "crates/phase-parser/")  # they never see a game


def find_static_scans(tree: dict[str, Source]) -> Iterator[tuple[Source, int, str]]:
    """The battlefield-only scans, raw reads of an object's definitions, and per-object reads
    in a function that also walks many objects."""
    yield from named("battlefield_active_statics", "battlefield_functioning_statics",
                     "battlefield_statics_matching")(tree)
    for source in tree.values():
        if source.file.startswith(SYNTAX_CRATES):
            continue
        for m in RAW_STATICS.finditer(source.code):
            yield source, m.start(), m.group("read") or m.group("loop") or "static_definitions"
        walks = {home_of(source, m.start()) for m in MANY_OBJECTS.finditer(source.code)}
        for m in OBJECT_STATICS.finditer(source.code):
            if home_of(source, m.start()) in walks:
                yield source, m.start(), "per-object scan"


# --- rule: filter-answers ---------------------------------------------------
FILTER_FACTS = ("GameState", "GameObject", "CardFace", "ObjectStatus", "StackEntry", r"\w+Record")


def find_filter_answers(tree: dict[str, Source]) -> Iterator[tuple[Source, int, str]]:
    """Functions that match on a filter property and can see facts to answer it with."""
    facts = seeing(tree, *FILTER_FACTS)
    for source in tree.values():
        seen: set[int] = set()
        for offset, _variant in matched_variants(source, "FilterProp"):
            home = home_of(source, offset)
            if home not in seen and takes(source, home, facts):
                seen.add(home)
                yield source, offset, "FilterProp"


# --- rule: replacement-delivery ---------------------------------------------
AFTER_PROMPT = (f"{GAME}/engine_replacement.rs", "handle_replacement_choice_inner")


def find_replacement_deliveries(tree: dict[str, Source]) -> Iterator[tuple[Source, int, str]]:
    """Callers that deliver a replacement answer themselves, and each after-prompt arm."""
    for source in tree.values():
        for offset, variant in matched_variants(source, "ReplacementResult"):
            if variant == "Execute":
                yield source, offset, "ReplacementResult::Execute"
        if source.file == AFTER_PROMPT[0]:
            for offset, variant in matched_variants(source, "ProposedEvent"):
                if source.fn_at(offset) == AFTER_PROMPT[1]:
                    yield source, offset, f"ProposedEvent::{variant}"


# --- rule: cost-payers ------------------------------------------------------
def find_cost_payers(tree: dict[str, Source]) -> Iterator[tuple[Source, int, str]]:
    """Each cost kind a function matches on while it can see the game to pay or check it."""
    facts = seeing(tree, "GameState", "PolicyContext")
    for source in tree.values():
        seen: set[tuple[int, str]] = set()
        for offset, kind in matched_variants(source, "AbilityCost|WardCost"):
            home = home_of(source, offset)
            if (home, kind) not in seen and takes(source, home, facts):
                seen.add((home, kind))
                yield source, offset, kind


# --- rule: pause-functions --------------------------------------------------
PARK_FN = re.compile(r"(?:re)?park(?:_\w+)?")
# Other names given to functions that put work aside. They count when they can change the game.
SET_ASIDE_FN = re.compile(r"(?:stash|pause|defer|hold)_\w+")
CHANGES_GAME = re.compile(r"&\s*(?:'\w+\s+)?mut\s+(?:self\b|(?:\w+::)*GameState\b)")


def find_park_fns(tree: dict[str, Source]) -> Iterator[tuple[Source, int, str]]:
    for source in tree.values():
        for m in FN_NAME.finditer(source.code):
            if PARK_FN.fullmatch(m.group(1)) or (SET_ASIDE_FN.fullmatch(m.group(1))
                                                 and CHANGES_GAME.search(signature(source, m))):
                yield source, m.start(), "fn"


# --- rule: post-replacement-continuation ------------------------------------
CONTINUATION = (
    ("template", re.compile(r"PostReplacementContinuation::Template\s*\(")),
    ("resolved", re.compile(r"PostReplacementContinuation::Resolved\s*\(")),
    ("install", re.compile(r"\.install_ready_continuation\s*\(")),
    ("stash", re.compile(r"(?<!fn )stash_post_replacement_continuation\s*\(")),
    ("consumer", re.compile(r"(?<!fn )(?:apply|dispatch)_pending_post_replacement_effect\s*\(")),
)


def find_continuations(tree: dict[str, Source]) -> Iterator[tuple[Source, int, str]]:
    for source in tree.values():
        for family, pattern in CONTINUATION:
            for m in pattern.finditer(source.code):
                yield source, m.start(), family


# --- rule: handler-calls ----------------------------------------------------
HANDLER = re.compile(r"\b(?:\w+::)*([a-z]\w*)::(\w+)\s*\(\s*state\s*,")


HANDLER_PATH = re.compile(r"\b(\w+)\s*::\s*(?=(\w+)\b)")
IMPORT_GROUP = re.compile(r"\b(\w+)\s*::\s*\{([^{}]*)\}")
IMPORT_ALIAS = re.compile(r"\b(\w+)\s+as\s+(\w+)")


def dispatched_handlers(tree: dict[str, Source]) -> frozenset[tuple[str, str]]:
    """`(module, function)` of every handler the dispatcher's match calls."""
    dispatcher = tree[DISPATCHER]
    return frozenset(
        m.group(1, 2) for m in HANDLER.finditer(dispatcher.code)
        if dispatcher.fn_at(m.start()) in DISPATCH_FNS
    )


def find_handler_calls(tree: dict[str, Source]) -> Iterator[tuple[Source, int, str]]:
    handlers = dispatched_handlers(tree)
    if not handlers:
        raise CensusError(f"no handler found in {DISPATCHER} ({', '.join(DISPATCH_FNS)}); "
                          "update DISPATCH_FNS")
    modules = {module for module, _name in handlers}
    for source in tree.values():
        module, parent = module_name(source.file), Path(source.file).parent.name
        owner = {"self": module, "super": parent}
        owner |= {alias: name for name, alias in IMPORT_ALIAS.findall(source.code) if name in modules}
        for m in HANDLER_PATH.finditer(source.code):
            handler = (owner.get(m.group(1), m.group(1)), m.group(2))
            if handler in handlers:
                yield source, m.start(), "::".join(handler)
        for m in IMPORT_GROUP.finditer(source.code):
            for name in re.findall(r"\w+", m.group(2)):
                if (m.group(1), name) in handlers:
                    yield source, m.start(), f"{m.group(1)}::{name}"
        for m, qualifier in calls(source) if module in modules else ():
            if (qualifier is None and (module, m.group("name")) in handlers
                    and source.code[m.start() - 1] != "."):
                yield source, m.start(), f"{module}::{m.group('name')}"


# --- rule: effect-errors ----------------------------------------------------
DISCARD = re.compile(r"(?:\blet\s+_\w*\s*(?::[^=;]*)?|(?:^|[;{}])\s*_\s*)=\s*$|\bdrop\s*\(\s*$")
IF_LET_OK = re.compile(r"\blet\s+Ok\s*\([^=;]*=\s*$")
SWALLOW = re.compile(r"\s*\.\s*(ok|is_ok|is_err|is_ok_and|is_err_and|unwrap_or|unwrap_or_default"
                     r"|unwrap_or_else|map_or|map_or_else)\s*\(")
ADAPTOR = re.compile(r"\s*\.\s*(?:inspect|inspect_err|map|map_err|and_then)\s*\(")
IF_LET_ERR = re.compile(r"\blet\s+Err\s*\([^=;]*=\s*$")
PASSED_ON = re.compile(r"\bErr\s*\(|\)\s*\?")
LOCAL = re.compile(r"\blet\s+(?:mut\s+)?(\w+)\s*(?::[^=;]*)?=\s*$")
MATCH = re.compile(r"\bmatch\b")
PROPAGATED = re.compile(r"\s*\?")
ERR_ARM = re.compile(r"(?:^|[{},|])\s*(?:Err\s*\(\s*(?:_\w*|\.\.)\s*\)|_)\s*(?:\||=>|if\b)")


def fallible_fns(tree: dict[str, Source]) -> tuple[set[tuple[str, str]], set[str]]:
    """Functions returning `EffectError`: as `(module, name)`, and the names no other
    function shares, which a call may use without a resolvable path."""
    fallible, others = set(), set()
    for source in tree.values():
        for m in FN_NAME.finditer(source.code):
            at = m.end()
            if source.code[at:at + 1] == "<":
                at = balanced_end(source.code, at)
            if source.code[at:at + 1] != "(":
                continue
            at = balanced_end(source.code, at)
            signature = re.match(r"[^{;]*", source.code[at:]).group()
            if "EffectError" in signature:
                fallible.add((module_name(source.file), m.group(1)))
            else:
                others.add(m.group(1))
    return fallible, {name for _module, name in fallible} - others


def arm_text(body: str) -> str:
    """A match body with nested blocks blanked, so only its own arms remain."""
    out, depth = [], 0
    for ch in body:
        depth -= ch == "}"
        out.append(ch if depth <= 1 else " ")
        depth += ch == "{"
    return "".join(out)


def scrutinee_end(code: str, start: int) -> int | None:
    """Offset of the `{` that opens the body of the `match` at `start`."""
    i = start
    while i < len(code):
        if code[i] == "{":
            return i
        if code[i] in "([":
            i = balanced_end(code, i)
        elif code[i] == ";":
            return None
        else:
            i += 1
    return None


def statement_end(code: str, start: int) -> int:
    """Offset of the `;` that ends the statement holding `start`."""
    i = start
    while i < len(code) and code[i] != ";":
        i = balanced_end(code, i) if code[i] in "([{" else i + 1
    return i


def matched_value(source: Source, start: int, end: int) -> tuple[int, int]:
    """The span a `match` inspects: its scrutinee, or the initializer of the local it names."""
    local = source.code[start:end].strip()
    if not local.isidentifier():
        return start, end
    home = max(home_of(source, start), 0)
    binding = None
    for binding in re.finditer(rf"\blet\s+(?:mut\s+)?{local}\b[^=;]*=(?!=)",
                               source.code[home:start]):
        pass
    if binding is None:
        return start, end
    begin = home + binding.end()
    return begin, statement_end(source.code, begin)


def call_end(code: str, paren: int) -> int:
    """Offset just past the call whose arguments open at `paren`, and past the adaptors on its result."""
    end = balanced_end(code, paren)
    while adaptor := ADAPTOR.match(code, end):
        end = balanced_end(code, adaptor.end() - 1)
    return end


def is_propagated(code: str, lo: int, start: int, end: int) -> bool:
    """`call()?` leaves the function, unless a closure in the same span catches it."""
    return PROPAGATED.match(code, end) is not None and "|" not in code[lo:start]


def swallowed_later(code: str, before: str, end: int) -> str | None:
    """How a result kept in a local is dropped, when that is the only use the local gets."""
    local = LOCAL.search(before)
    if not local or code[end:end + 1] != ";":
        return None
    stop = end
    while stop < len(code) and code[stop] != "}":
        stop = balanced_end(code, stop) if code[stop] in "([{" else stop + 1
    uses = list(re.finditer(rf"\b{local.group(1)}\b", code[end:stop]))
    if len(uses) != 1:
        return None
    swallowed = SWALLOW.match(code, end + uses[0].end())
    if swallowed:
        return swallowed.group(1)
    return "ok" if IF_LET_OK.search(code[end:end + uses[0].start()]) else None


def find_dropped_errors(tree: dict[str, Source]) -> Iterator[tuple[Source, int, str]]:
    fallible, unshared = fallible_fns(tree)
    if not fallible:
        raise CensusError("no function returns EffectError; delete the effect-errors rule")
    for source in tree.values():
        module, parent = module_name(source.file), Path(source.file).parent.name
        found: list[tuple[int, int, str]] = []  # start, end and name of each fallible call
        for m, qualifier in calls(source):
            name = m.group("name")
            owner = {None: module, "self": module, "Self": module, "super": parent}.get(
                qualifier, module if qualifier and qualifier[0].isupper() else qualifier)
            if name in unshared or (owner, name) in fallible:
                found.append((m.start(), call_end(source.code, m.end() - 1), name))
        for start, end, name in found:
            if PROPAGATED.match(source.code, end):
                continue
            before = source.code[max(0, start - 200):start]
            swallowed = SWALLOW.match(source.code, end)
            if DISCARD.search(before):
                yield source, start, f"let _ = {name}"
            elif IF_LET_OK.search(before):
                yield source, start, f"let Ok = {name}"
            elif IF_LET_ERR.search(before):
                body = scrutinee_end(source.code, end)
                if body is not None and not PASSED_ON.search(
                        source.code, body, balanced_end(source.code, body)):
                    yield source, start, f"let Err = {name}"
            elif how := swallowed.group(1) if swallowed else swallowed_later(source.code, before, end):
                yield source, start, f"{name}.{how}"
        for m in MATCH.finditer(source.code):
            body = scrutinee_end(source.code, m.end())
            if body is None:
                continue
            if not ERR_ARM.search(arm_text(source.code[body:balanced_end(source.code, body)])):
                continue
            lo, hi = matched_value(source, m.end(), body)
            name = next((n for start, end, n in found if lo <= start < hi
                         and not is_propagated(source.code, lo, start, end)), None)
            if name:
                yield source, m.start(), f"match {name} Err(_)"


RULES = (
    Rule(
        "static-scans",
        ("3a", "3b", "3c", "3d", "3e", "3g"),
        frozenset({f"{GAME}/functioning_abilities.rs"}),
        find_static_scans,
        r"battlefield_(?:active|functioning)_statics|battlefield_statics_matching|static_definitions"
        r"|object_functioning_statics|statics_of|\biter_all\b|\biter_unchecked\b",
        "A battlefield-only scan misses planes, schemes and emblems, and a raw read of an object's\n"
        "definitions skips the test that the ability functions there. Use\n"
        "functioning_abilities::game_active_statics (or game_functioning_statics when the\n"
        "condition is evaluated later), static_abilities::check_static_ability, or\n"
        "active_static_definitions for one object. A function that only classifies the printed\n"
        "ability takes a `kept:inspects` row; one that copies, installs or recomputes definitions,\n"
        "`kept:builds`; one that picks permanents and asks each for its own ability, `kept:route`.",
    ),
    Rule(
        "handler-calls",
        ("5b", "5c"),
        frozenset(f"{DISPATCHER}::{fn}" for fn in DISPATCH_FNS),
        find_handler_calls,
        r"\beffects::",
        "Only the dispatcher in game/effects/mod.rs runs an effect handler. Build a\n"
        "sub-instruction and call effects::resolve_ability_chain, or move the shared part into\n"
        "a function both callers use. A handler that only passes its arguments to another function of\n"
        "its own module takes a `kept:route` row.",
    ),
    Rule(
        "effect-errors",
        ("5b",),
        frozenset(),
        find_dropped_errors,
        r"EffectError|\beffects::",
        "This drops an EffectError. Return it with `?`. An outcome the rules allow\n"
        "(nothing to do, an impossible instruction, CR 101.3) is Ok, not an error.",
    ),
    Rule(
        "zone-approvals",
        ("4a",),
        frozenset({f"{GAME}/zone_pipeline.rs"}),
        named("approve_post_replacement"),
        "approve_post_replacement",
        "Only the replacement step approves a zone change. Call zone_pipeline::move_object\n"
        "or one of its batch forms and use the result.",
    ),
    Rule(
        "filter-answers",
        ("6a", "6b"),
        frozenset(),
        find_filter_answers,
        "FilterProp",
        "One function per object form answers a filter property, in game/filter.rs. Call\n"
        "filter::matches_target_filter or the entry point for the record you hold. A function\n"
        "that only inspects the filter's shape takes a `kept:inspects` row.",
    ),
    Rule(
        "replacement-delivery",
        ("4b", "4c", "12a", "12b", "12c", "12d", "12e", "12f", "12g", "12h", "12i", "12j", "12k",
         "12l", "12m", "12n", "12o"),
        frozenset(),
        find_replacement_deliveries,
        "ReplacementResult",
        "This applies an event the replacement step answered, beside the function that already\n"
        "delivers that kind of event. Call that function (its row is in the list); do not match\n"
        "on the answer again. A preview that changes no real game takes a `kept:inspects` row. A new\n"
        "kind of event has no such function yet: write one, and give it and its arm in\n"
        "handle_replacement_choice_inner a `12o` row each.",
    ),
    Rule(
        "cost-payers",
        ("13a", "13b", "13c", "13d", "13e", "13f", "13g", "13h", "13i", "13j"),
        frozenset(),
        find_cost_payers,
        "AbilityCost|WardCost",
        "This checks or pays a cost beside costs::can_pay, costs::pay_ability_cost_for_* and the\n"
        "is_payable_for_* functions in game/cost_payability.rs. Call those. A function that only\n"
        "reads the cost's shape takes a `kept:inspects` row; one that rewrites the cost,\n"
        "`kept:builds`. Use pattern `*`. When you add a kind of cost, each function already in the\n"
        "list that must match on it takes a `13j` row for that kind.",
    ),
    Rule(
        "pause-functions",
        ("12d", "15b", "15e", "15f", "15g", "15h", "15i", "15j", "15k", "15l"),
        frozenset(),
        find_park_fns,
        r"\b(?:(?:re)?park|(?:stash|pause|defer|hold)_)",
        "Paused work lives in a types::resolution::ResolutionFrame. Push or insert a frame on\n"
        "state.resolution_stack; do not park work in a GameState field. A new function that only\n"
        "places a frame takes a `kept:route` row; one that puts no work aside, `kept:builds`.",
    ),
    Rule(
        "post-replacement-continuation",
        (),
        frozenset(),
        find_continuations,
        r"PostReplacementContinuation|install_ready_continuation|post_replacement_(?:continuation|effect)",
        "A continuation can hold arbitrary delayed ability work, including a draw\n"
        "(CR 121.2, 616.1g), so no use is safe to waive by local inspection. Have the new\n"
        "construction, installation, stash or dispatch site reviewed, then add its row by hand\n"
        "with status `kept:route`.",
    ),
)

TEST_MOD = re.compile(
    r"^[ \t]*#\[cfg\(test\)\]\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;", re.M)


def test_only_paths(path: Path, text: str) -> Iterator[Path]:
    """Files and directories that `path` declares as `#[cfg(test)] mod name;`."""
    home = path.parent if path.name in ("lib.rs", "main.rs", "mod.rs") else path.with_suffix("")
    for m in TEST_MOD.finditer(text):
        yield home / f"{m.group(1)}.rs"
        yield home / m.group(1)


def read_tree() -> dict[str, Source]:
    """Production sources of the whole workspace, keyed by repository path."""
    texts: dict[Path, str] = {}
    test_only: set[Path] = set()
    for scope in sorted((REPO_ROOT / "crates").glob("*/src")):
        for path in sorted(scope.rglob("*.rs")):
            text = path.read_text(encoding="utf-8")
            test_only.update(test_only_paths(path, text))
            if (path.name in TEST_SUPPORT_FILES or path.name == "tests.rs"
                    or path.name.endswith("_tests.rs")
                    or is_feature_gated_test_support_module(path)):
                continue
            texts[path] = text
    needle = re.compile("|".join(rule.needle for rule in RULES))
    engine = REPO_ROOT / "crates" / "engine"
    read = {
        path.relative_to(REPO_ROOT).as_posix(): text for path, text in texts.items()
        if test_only.isdisjoint((path, *path.parents))
        and (engine in path.parents or needle.search(text))
    }
    with ProcessPoolExecutor() as pool:
        return dict(zip(read, pool.map(make_source, read, read.values(), chunksize=16)))


def census(rule: Rule, tree: dict[str, Source]) -> Counter[Hit]:
    """Count a rule's sites outside the files and functions that may use its pattern."""
    hits: Counter[Hit] = Counter()
    for source, offset, pattern in rule.find(tree):
        fn = source.fn_at(offset)
        if source.file not in rule.allowed and f"{source.file}::{fn}" not in rule.allowed:
            hits[Hit(source.file, fn, pattern)] += 1
    return hits


class Row(NamedTuple):
    status: str
    hit: Hit
    count: int


def render(rule: Rule, rows: Iterable[Row]) -> str:
    """The one accepted layout: a comment per status, then that status's rows, sorted.

    Every status keeps its comment even with no rows, so two PRs that each delete
    their own phase's rows always have an unchanged line between them.
    """
    ordered = sorted(rows)
    lines: list[str] = []
    for status in (*rule.phases, *KEPT):
        lines.append(f"# {status}")
        lines += ["\t".join((status, *row.hit, str(row.count)))
                  for row in ordered if row.status == status]
    return "".join(f"{line}\n" for line in lines)


def parse(rule: Rule, text: str, *, merging: bool = False) -> list[Row]:
    """The list's rows. `merging` settles a row both sides of a merge lowered: the lower count wins."""
    rows: list[Row] = []
    for number, line in enumerate(text.splitlines(), 1):
        if line.startswith("#"):
            continue
        columns = line.split("\t")
        if len(columns) != 5 or not columns[4].isdigit() or columns[4] == "0":
            raise CensusError(f"{rule.name}.tsv:{number}: expected status, file, function, pattern "
                              "and a count, tab-separated")
        if columns[0] not in (*rule.phases, *KEPT):
            raise CensusError(f"{rule.name}.tsv:{number}: status `{columns[0]}` is neither an open "
                              f"phase of this rule ({', '.join(rule.phases) or 'closed'}) nor one of "
                              f"{', '.join(KEPT)}")
        if columns[3] == "*" and columns[0] not in KEPT:
            raise CensusError(f"{rule.name}.tsv:{number}: only a kept row may list a whole function")
        rows.append(Row(columns[0], Hit(*columns[1:4]), int(columns[4])))
    if merging:
        rows = list({(row.status, row.hit): row for row in sorted(rows, key=lambda row: -row.count)}.values())
    for hit, n in Counter(row.hit for row in rows).items():
        if n > 1:
            raise CensusError(f"{rule.name}.tsv: {n} rows name {hit.file}::{hit.fn}  {hit.pattern}. After a "
                              "merge, run --prune; if the rows differ in status, delete the wrong one")
    return rows


def fold(rows: list[Row], hits: Counter[Hit]) -> Counter[Hit]:
    """Merge a function's sites into one where a kept row lists it with pattern `*`."""
    whole = {row.hit for row in rows if row.hit.pattern == "*"}
    folded: Counter[Hit] = Counter()
    for hit, n in hits.items():
        anything = hit._replace(pattern="*")
        folded[anything if anything in whole else hit] = 1 if anything in whole else n
    return folded


def problems(rows: list[Row], hits: Counter[Hit]) -> tuple[list[str], list[str]]:
    """`(new, stale)`: sites no row covers, and rows that count sites now gone."""
    hits = fold(rows, hits)
    listed = {row.hit: row.count for row in rows}

    def describe(hit: Hit, was: int, now: int) -> str:
        return f"  {hit.file}::{hit.fn}  {hit.pattern}  {was} -> {now}"

    new = [describe(hit, listed.get(hit, 0), n) for hit, n in sorted(hits.items())
           if n > listed.get(hit, 0)]
    stale = [describe(hit, n, hits[hit]) for hit, n in sorted(listed.items()) if hits[hit] < n]
    return new, stale


def prune(rows: list[Row], hits: Counter[Hit]) -> list[Row]:
    hits = fold(rows, hits)
    return [row._replace(count=min(row.count, hits[row.hit])) for row in rows if hits[row.hit]]


def is_finished(rule: Rule, rows: list[Row]) -> bool:
    """Every open row is gone, so the rule must be closed."""
    return bool(rule.phases) and all(row.status in KEPT for row in rows)


def list_text(rule: Rule) -> str:
    """The rule's list. A missing file is an empty list: the pattern is banned outright."""
    path = LISTS / f"{rule.name}.tsv"
    return path.read_text(encoding="utf-8") if path.exists() else ""


def check(rule: Rule, tree: dict[str, Source], text: str) -> list[str]:
    rows = parse(rule, text)
    new, stale = problems(rows, census(rule, tree))
    report = []
    if rows and text != render(rule, rows):
        report.append(f"ERROR: {rule.name}.tsv is not sorted as scripts/engine_route_census.py --prune "
                      "writes it; run that.\n")
    if is_finished(rule, rows):
        report.append(f"ERROR: engine route `{rule.name}`: no open row is left. Set its `phases` to () "
                      "in RULES,\nso that no open row can return.\n")
    if new:
        report.append(f"ERROR: engine route `{rule.name}`: new bypass (listed -> found).\n"
                      + "\n".join(new) + f"\n\n{rule.route}\n\n"
                      f"Where that allows a row, type it into scripts/engine-routes/{rule.name}.tsv (status, file,\n"
                      "function, pattern, count, with tabs between) and run --prune to sort it.\n")
    if stale:
        report.append(f"ERROR: engine route `{rule.name}`: listed sites are gone (listed -> found).\n"
                      + "\n".join(stale)
                      + "\n\nLists only shrink. Run scripts/engine_route_census.py --prune and commit\n"
                      "the result. If you renamed or moved the function, edit its row instead.\n")
    return report


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    mode = ap.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check", action="store_true", help="fail on a new site or a stale row")
    mode.add_argument("--list", action="store_true", help="print every site found")
    mode.add_argument("--prune", action="store_true", help="delete stale rows")
    args = ap.parse_args()
    try:
        unknown = sorted(p.name for p in LISTS.glob("*") if p.name not in
                         {f"{rule.name}.tsv" for rule in RULES})
        if unknown:
            raise CensusError(f"scripts/engine-routes holds files no rule reads: {', '.join(unknown)}")
        tree = read_tree()
        failures: list[str] = []
        for rule in RULES:
            hits = census(rule, tree)
            if args.list:
                for hit, n in sorted(hits.items()):
                    print("\t".join((rule.name, *hit, str(n))))
            elif args.prune:
                path = LISTS / f"{rule.name}.tsv"
                rows = prune(parse(rule, list_text(rule), merging=True), hits)
                if rows:
                    path.write_text(render(rule, rows), encoding="utf-8")
                else:
                    path.unlink(missing_ok=True)
            else:
                failures += check(rule, tree, list_text(rule))
    except CensusError as e:
        print(f"ERROR: {e}", file=sys.stderr)
        return 1
    if failures:
        print("\n".join(failures), file=sys.stderr)
        return 1
    if args.check:
        print(f"Gate F PASS: {len(RULES)} engine routes, no new bypass and no stale row")
    return 0


if __name__ == "__main__":
    sys.exit(main())
