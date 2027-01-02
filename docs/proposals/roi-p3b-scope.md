# ROI P3b: remaining CR 801 scope — map + proposal

Branch: `multiplayer-star-pentagram-format` @ `a897bb7dfa` (P3a1 landed).
Status: scope only; no code changed.

## 0. Assumptions (read first)

- **P3a2 lands as-is.** At task start the tree held uncommitted P3a2 hunks
  (`casting.rs` 801.6 gate + `OutOfRange` arm, V-P3a-22/23/24 tests);
  mid-task they were moved to `stash@{0}` ("p3a2-base-check", same
  2 files / +503/-3). This scope assumes that stash lands verbatim. The
  casting.rs gate was read in full before the stash; the 9 test names were
  read from the stash read-only (stash NOT popped — parent owns the tree).
- Star P3 (`dd279f06b2`) and Beleren P3 (`639247b1b9`) lanes untouched.
- Rule text: `docs/MagicCompRules.txt:6470-6541` (CR 801.1–801.18), read in full.
- Every `file:line` below was read, not inferred. Absence claims ("no range
  read in file X") are full-file `range_snapshot|object_in_range|player_in_range|801\.`
  searches with zero hits.

## 1. Full subrule map

| Subrule | Verdict | Proof / seam |
|---|---|---|
| 801.1 (option exists) | COVERED | `RangeOfInfluenceConfig` (`crates/phase-ast/src/types/format.rs:197-204`); wired into `FormatConfig.range_of_influence` (`crates/engine/src/types/format.rs:1658-1659`); ingress refusal is the temporary gate (`format.rs:4777-4785`), opened by P3b §3.9 |
| 801.2 + 801.2a (distance, per-seat radii) | COVERED | `range.rs:47-53` (`radius_for`, per-seat overrides), `range.rs:61-110` (`distance_in_seats`, living-ring walk) |
| 801.2b (self always in range) | COVERED | `range.rs:68-72` (self distance 0), `range.rs:129-131` (self-insert) |
| 801.2c (determined each turn) | COVERED | `range.rs:118-147` (`snapshot`); call sites `turns.rs:2310` (committed turn-begin path), `engine.rs:25047` + `engine.rs:25104` (turn-1 seeds) |
| 801.2d (object authorities + protector) | COVERED | `range.rs:155-188` (`object_authorities`: controller/stack/owner + battlefield battle protector), `range.rs:194-240` (`object_in_range`, `player_in_range`, `None`-transparent `*_opt`) |
| 801.3 (attack) | COVERED | `combat.rs:9140-9159` (`attack_target_in_range`: player/PW-controller/battle-PROTECTOR authority), pairing gate `combat.rs:9271-9282`, defender universe + entry-attack destinations `combat.rs:13775-13818` |
| 801.4 (targeting) | COVERED | `targeting.rs:417` (player targets), `targeting.rs:440-444` (with-source-name), `targeting.rs:4736-4742` (stack abilities), `targeting.rs:5144-5150` (stack spells); object/player filter legs `filter.rs:5564`, `filter.rs:8995-8999`, `filter.rs:16357-16359` |
| 801.5 (header) | N/A | Introductory sentence; all content in 801.5a–c |
| 801.5a (choose in range) | COVERED | P3a1 C1–C17 dual-range offer gates, e.g. `effects/choose.rs:1316-1320` + `:1477`/`:1514`, `effects/choose_from_zone.rs:502-504`, `effects/vote.rs:163-203` |
| 801.5b (options exempt) | COVERED | Never gated by construction (P3a1); documented `range.rs:15-22` |
| 801.5c (fallback chooser) | COVERED | `players.rs:305-318` (`closest_chooser_left`) + per-seam call sites (P3a1) |
| 801.6 (activation) | COVERED | P3a2 (stash): `casting.rs` `OutOfRange` variant + `activation_structural_eligibility` gate + `activate_with_cost_carrier_inner` refusal arm; plot/suspend exemptions |
| 801.7 (trigger containment) | **GAP** | §3.1 — zero range reads in `triggers.rs` / `trigger_matchers.rs` / `trigger_index.rs` |
| 801.7a (before/after state) | **GAP** | §3.1 — explicitly reserved: `range_gates_tests.rs:1091-1108` ("P3b owns 801.7a"), `filter.rs:8999` |
| 801.8 (Aura attach) | **GAP** | §3.2 — `sba.rs:2116` / `sba.rs:3322` / `effects/attach.rs:3291`, no range conjunct (Aura *spell* targeting already 801.4-covered) |
| 801.9 (Equip/Fortify attach) | **GAP** | §3.3 — `sba.rs:2247` SBA conjunct; equip *targeting* already covered via `targeting::find_legal_targets` (`engine.rs:23928-23945`) |
| 801.10 (can't affect) | COVERED | P2 central gates: `filter.rs:2192-2204` (`range_observer`), `effects/mod.rs:25348` (`resolve_player_for_context_ref` top-gate), `effects/mod.rs:603`, `targeting.rs:4109-4113`, `players.rs:328-336`, `effects/deal_damage.rs:9289` + `:9764`, `effects/speed_effects.rs:410` |
| 801.11 (information) | COVERED | P2: `filter.rs` scan legs, `quantity.rs` aggregates (`:6543`, `:8401`, `:11067-11279`, `:11780-11825`), `layers.rs:3068` + `:3449` (static reads) |
| 801.12 (world rule) | **GAP** | §3.4 — `check_world_rule` (`sba.rs:2480-2508`) is one global pass, no range narrowing |
| 801.13a (replacement redirect) | **GAP** | §3.5 — `apply_replacement_with` (`replacement.rs:17132`), `commit_redirect` (`replacement.rs:9348`) |
| 801.13b (prevention scope) | **GAP** | §3.6 — damage-prevention application (`replacement.rs:7895` `batch_prevention_capacity`, damage applier arms `:4026-4810`) |
| 801.14 (win → in-range lose) | COVERED-BY-INHERITANCE, pin needed | §3.7 — `win_by_effect`/`settle_event_outcomes` eliminate via range-gated `players::opponents` (`elimination.rs:455-460` → `players.rs:328-336`); `check_game_over` (`elimination.rs:4675-4780`) continues the game while out-of-range seats live. No test pins it |
| 801.15 (effect-stated draw) | VACUOUS (no seam) | No `DrawTheGame`/`GameDraw` effect variant exists (`types/ability.rs` has only card-draw `Effect::Draw`); no "draw the game" string in engine. Nothing to gate. Tripwire note in §3.9 |
| 801.16 (loop partial draw) | **GAP** | §3.8 — `declare_mandatory_loop_draw` (`effects/mod.rs:3572-3574`) + auto-pass loop `engine.rs:13152-13159` both whole-game `end_game(state, None)` |
| 801.17 (restart exempt) | VACUOUS (no seam) | No CR 727 restart-game effect: no `Restart` in `types/`; only between-games restarts (`match_flow.rs`). Nothing to exempt. Tripwire note in §3.9 |
| 801.18 (planechase exempt) | **GAP** (decision needed) | §3.10 — planar abilities resolve through ordinary machinery (`planechase.rs:516-520` chaos → command-zone triggers → normal stack), so every P2/P3a/P3b gate would wrongly apply |

## 2. Verdict

**NOT nothing-remaining.** 8 gaps + 1 unpinned inheritance + ingress flip:

- G1: 801.7/801.7a trigger containment (largest slice)
- G2: 801.8 Aura attach range
- G3: 801.9 Equipment/Fortification attach range
- G4: 801.12 world-rule narrowing
- G5: 801.13a replacement modified-event containment
- G6: 801.13b prevention source/recipient scope
- G7: 801.16 loop partial draws
- G8: 801.18 planechase exemption (exempt-vs-refuse decision)
- P1: 801.14 pin test (behavior already correct via P2)
- P2: ingress flip (`reject_unimplemented_range_of_influence`) + stale-comment updates

801.15/801.17 are vacuous with proof; they need tripwire comments, not code.

## 3. Gap details with seams

### 3.1 G1 — CR 801.7/801.7a trigger containment (largest)

Rule: a triggered ability doesn't trigger unless its trigger event happens
*entirely* within its source controller's range; 801.7a uses before/after
state for zone-move legs (the Runeclaw Bear / Extractor Demon examples).

State: no range read anywhere in the trigger subsystem. The registry shape
helps: every matcher has signature
`fn(&GameEvent, &TriggerDefinition, &TriggerSourceContext, &GameState) -> bool`
(`triggers.rs:86-91`), and all collection funnels through
`collect_pending_triggers_with_collection` (`triggers.rs:9389-...`; 15+
call sites, zero range reads).

Paths:
1. **Participant-enumeration predicate** (new, `range.rs` or `triggers.rs`):
   `trigger_event_in_range(state, snapshot, observer, event) -> bool` —
   every object/player the event implicates must be in range, via
   `object_authorities`/`player_in_range`. Must cover the CR 801.7 Aura
   example shape (first Aura's "becomes blocked" fires; second Aura's
   "blocked BY A CREATURE" doesn't — the blocker leg is out of range).
   GameEvent is a large enum; each variant needs a participant decision
   (exhaustive match, no wildcard).
2. **Funnel gate** (preferred): filter at the single funnel —
   `collect_pending_triggers_with_collection` return, observer = latched
   source controller. Verify during implementation that delayed paths
   (`delayed_whenever_event_firings` `:23696`, `delayed_trigger_event_with_index`
   `:24746`, `delayed_when_next_event_matches` `:24977`,
   `collect_latched_batched_zone_triggers` `:9081`) all flow through the
   funnel; fallback is per-site gates at the 5 matcher call sites
   (`:4973` in `collect_matching_triggers_inner` `:4537`, `:9091`,
   `:23715`, `:24926`, `:25004`).
3. **801.7a before/after-state**: zone-move legs read authorities from the
   correct side of the move (before-state for leaves-the-battlefield
   observers like Carissa's Extractor Demon; after-state for enters).
   Reuse the existing LKI/look-back carriers (`matches_target_filter_on_departure`
   bypass pinned at `range_gates_tests.rs:1091-1108` — that bypass STAYS;
   801.7a is new logic, not a change to it).
4. **Delayed/reflexive triggers**: same predicate; contexts carry
   `trigger_event` (`PendingTrigger.controller` + `trigger_event`,
   `triggers.rs:95-109`).
5. **AI/candidates**: trigger *prediction* (`candidates.rs`, tactical gates)
   must not offer lines that assume an out-of-range trigger fires — audit,
   gate only if a seam reads firing without collecting.

Tests (V-P3b-01–06, ~12–15 tests at P3a1 density):
- V-P3b-01: the CR 801.7 Aura pair verbatim (first fires, second suppressed).
- V-P3b-02: the CR 801.7a Extractor Demon pair verbatim (before/after state).
- V-P3b-03: in-range positive + unlimited-parity pins.
- V-P3b-04: delayed trigger containment (one-shot + WheneverEvent).
- V-P3b-05: phase/turn-cycle triggers with out-of-range subjects.
- V-P3b-06: damage-event trigger with out-of-range source leg.

### 3.2 G2 — CR 801.8 Aura attach range

Rule: an Aura can't enchant an out-of-range object/player; illegal attachment
→ owner's graveyard as SBA.

State: attach legality has no range conjunct. Aura *spell* targeting is
already 801.4-covered (normal targeting path), so the gap is (a) the SBA
conjunct when a host drifts out of range (seats change at turn begin), and
(b) non-target attach ("attach to" effects, ETB attach choices).

Paths:
1. **SBA conjunct**: `check_unattached_auras` (`sba.rs:2116-2234`) via the
   shared authority `is_valid_attachment_target_for_attacher`
   (`sba.rs:3322-...`) for object hosts + `can_attach_to_player`
   (`effects/attach.rs:3291-...)` for player hosts (Curse class).
   Observer = Aura's controller. Careful: the shared authority also serves
   Equipment (G3) — one conjunct with per-subtype tests.
2. **Non-target attach resolution**: `attach_to` (`attach.rs:2445-...`),
   `attach_to_player` (`attach.rs:3331-...`), `resolve_attach_target`
   (`attach.rs:1843-...`) — out-of-range attach fizzles per 801.10 (the
   effect can't affect the host). Verify each caller; Aura-cast resolution
   already rechecks via the targeting authority.

Tests (V-P3b-07–08, ~5–6 tests): out-of-range host → graveyard at SBA;
in-range stays; Curse on out-of-range player; non-target attach fizzle;
turn-begin seat-drift case (host leaves range when a seat is eliminated).

### 3.3 G3 — CR 801.9 Equipment/Fortification attach range

Rule: can't equip/fortify out-of-range; illegal attachment → unattach (SBA).

State: equip *activation targeting* already covered — `equip_activation_targets`
routes through `targeting::find_legal_targets` (`engine.rs:23928-23945`), so
801.4 refuses out-of-range hosts. Gap = SBA conjunct + non-target attach.

Paths:
1. **SBA conjunct**: `check_unattached_equipment` (`sba.rs:2247-...`),
   sharing the G2 authority conjunct.
2. **Non-target attach**: same `attach.rs` seams as G2 (Living Weapon-class
   ETB attach, "attach to target" effects that bypass targeting).

Tests (V-P3b-09, ~3–4 tests): out-of-range host → unattach stays on
battlefield; Fortification/land analog; non-target attach fizzle.

### 3.4 G4 — CR 801.12 world-rule narrowing

Rule: the world rule applies to a permanent only if other world permanents
are within its controller's range.

State: `check_world_rule` (`sba.rs:2480-2508`) is explicitly "one global
pass — no controller grouping" (`sba.rs:2509-2512`).

Paths:
1. **Per-observer grouping**: under an active snapshot, partition world
   permanents by controller-reach (a world permanent joins the rule check
   only with worlds in its controller's range) and run the existing
   newest-survives/tie-kills-all logic per group. `None` snapshot ⟹ today's
   global pass untouched (fast path + existing tests in `sba.rs:8996+`).

Tests (V-P3b-10, ~3 tests): two worlds with out-of-range controllers both
survive; in-range pair still kills older; three-world mixed-range grouping.

### 3.5 G5 — CR 801.13a replacement modified-event containment

Rule: if a replacement effect tries to cause a spell/ability to affect an
out-of-range object/player, that portion does nothing (Captain's Maneuver
example: 2 to Rob, 0 to out-of-range Carissa).

State: the pipeline has no range read. Choke points exist:
`pipeline_loop` (`replacement.rs:21984`), `apply_single_replacement` /
`apply_replacement_with` (`replacement.rs:17103` / `:17132`), discovery
`find_applicable_replacements_on_entry_board` (`replacement.rs:14570`),
redirect `commit_redirect` (`replacement.rs:9348`). Controller authority
exists: `replacement_ability_controller` (`replacement.rs:205-218`).

Paths:
1. **Redirect containment** (the CR example): `commit_redirect` — a redirect
   target outside the *original spell/ability* controller's range is dropped
   (that portion does nothing), not re-prompted.
2. **General modified-event containment**: post-application check in
   `apply_replacement_with` — participants the modified `ProposedEvent`
   newly affects outside the replacement controller's range are excised
   (partial events) or the application degrades to no-op, per-variant.
   This needs a per-`ProposedEvent`-variant participant table (sized like
   G1's GameEvent table but smaller).
3. **Discovery note**: do NOT filter at discovery — the replacement still
   *applies* (ordering, shields spent); only its out-of-range *portion*
   does nothing.

Tests (V-P3b-11–12, ~6–8 tests): Captain's Maneuver example verbatim;
token-doubling with out-of-range affected player; zone-change substitute
destination; shield-spend-still-consumed pin.

### 3.6 G6 — CR 801.13b prevention source/recipient scope

Rule: three clauses — source-specified shields see only in-range sources;
recipient-specified shields see only in-range recipients; neither-specified
(Fog) requires BOTH in range. All three CR examples are damage-prevention.

Paths (all in `replacement.rs` damage-prevention application):
1. **Source clause**: prevention matching consults the damage source's
   range membership (observer = shield controller) — seam at
   `batch_prevention_capacity` (`replacement.rs:7895`) + damage applier
   arms (`:4026-4810`).
2. **Recipient clause**: same for the would-be recipient.
3. **Fog clause**: neither-specified shields require both.
4. The three CR examples map 1:1 to test rows.

Tests (V-P3b-13, ~5–6 tests): the three CR 801.13b examples verbatim
(Carissa's creature hits Rob through Alex's "prevent all damage by
creatures"; Mending Hands on in-range Rob still prevents out-of-range
Carissa's Lightning Blast — recipient clause; Fog doesn't stop
Carissa↔Rob combat damage); + in-range positive.

### 3.7 P1 — CR 801.14 pin (behavior already correct)

Rule: "you win" → in-range opponents lose instead; others keep playing.

State: COVERED-BY-INHERITANCE — `win_by_effect` (`elimination.rs:393-405`)
and `settle_event_outcomes` (`elimination.rs:414-453`) enumerate victims via
`living_opponents` (`elimination.rs:455-460`) → P2's range-gated
`players::opponents` (`players.rs:328-336`), observer = winner, exactly the
801.14 shape. `check_game_over` (`elimination.rs:4675-4780`) ends the game
only at ≤1 living (non-team), so out-of-range survivors keep playing.

Paths:
1. **Pin test** (V-P3b-14, ~2–3 tests): "you win" with an out-of-range
   opponent → in-range opponents eliminated, winner + out-of-range seats
   continue; all-opponents-in-range → winner crowned (104.2a).
2. **Comment touch**: `players::opponents`'s conjunct comment cites only
   801.10 — add the 801.14 citation so a later reader doesn't "fix" the win
   path by bypassing it.

### 3.8 G7 — CR 801.16 loop partial draws

Rule: mandatory-loop draw applies to each player controlling an involved
object + everyone in their ranges; the rest keep playing.

State: both loop-draw sites whole-game draw: `declare_mandatory_loop_draw`
(`effects/mod.rs:3572-3574`, via `repeat_until_verdict` `:3500-...`) and
the auto-pass detector (`engine.rs:13152-13159`). Both carry "N/A while
range is None" comments (`effects/mod.rs:3497-3499`, `engine.rs:13154-13155`)
that P3b must retire.

Paths:
1. **Involved-controller computation**: from the loop witness
   (`RepeatUntilStopWitness` / `loop_fingerprint` window) derive the set of
   objects involved → their controllers. This is the genuinely new work;
   size it as its own spike: if the witness can't name objects, the fallback
   is controllers-of-stack-entries + active player.
2. **Partial elimination**: eliminate involved controllers + all players in
   each involved controller's range (union over per-observer snapshot sets),
   then `check_game_over` decides (continues if ≥2 living teams remain).
   `None` snapshot ⟹ today's whole-game draw untouched.

Tests (V-P3b-15, ~3–4 tests): loop wholly inside one range pocket → only the
pocket draws, outsiders continue; loop spanning the table → whole-game draw;
unlimited-parity pin.

### 3.9 P2 — Ingress flip + stale comments + tripwires

Paths:
1. **Flip** `reject_unimplemented_range_of_influence`
   (`crates/engine/src/types/format.rs:4777-4785`): allow range configs once
   G1–G7 land (narrow to refuse Planechase+ROI only if G8 goes the refuse
   route — see §3.10).
2. **Retire stale comments**: `effects/mod.rs:3497-3499` (801.16 N/A),
   `engine.rs:13154-13155` (801.16 N/A), `crates/phase-ast/src/types/format.rs:193-195`
   ("engine does not implement limited-range rules yet"), `range.rs:10-13`
   ("Production-dead until the range gate opens").
3. **Tripwires for vacuous rules**: short comments at the win/lose effect
   dispatcher (`effects/win_lose.rs`) and the Effect-enum extension site
   noting that a future `DrawTheGame` (801.15) / `RestartGame` (801.17)
   variant must carry range semantics. No code, no tests (absence pins
   would be tautological).
4. **Candidate gate** (same bar as P3a1/P3a2): engine lib + integration +
   AI lib green, clippy/fmt clean, zero existing-test edits.

### 3.10 G8 — CR 801.18 planechase exemption (decision needed)

Rule: plane/phenomenon cards are exempt — their abilities affect all
applicable objects/players.

State: planar abilities resolve through ORDINARY machinery — chaos emits
`ChaosEnsued` (`planechase.rs:516-520`), matched by command-zone triggers
(`planechase.rs:21-23`), resolving on the normal stack with controller =
planar controller (`restamp_planar_objects_to_controller`,
`planechase.rs:96-116`). Every P2/P3a gate and every G1–G7 gate would
therefore apply to them. Zero range reads in `planechase.rs` today.

Options:
- **(a) Exempt** (rules-faithful): a `is_planar_ability_source` predicate
  (`is_planar_object`, `planechase.rs:84-91`, + planar sentinel range
  `PLANAR_ABILITY_SENTINEL_BASE`, `:586-601`) consulted as a bypass at each
  gate's observer derivation (filter `range_observer`, trigger predicate,
  replacement controller, SBA conjuncts). ~8 bypass sites + tests.
- **(b) Refuse** (pragmatic): `reject_unimplemented_range_of_influence`
  (or the Planechase ingress) refuses the Planechase×ROI *combination*
  with a clear error; 801.18 becomes "no such game exists". 1 site + 1 test.

Recommendation: (b) for P3b unless a stakeholder needs combined games —
(a)'s bypass must touch every gate P3b adds, doubling G1–G7 review surface
for a combination no test fixture exercises. Either way, decide BEFORE G1–G7
implementation starts, and record the decision here.

**DECISION (2026-12-26, user):** **(a) Exempt** — full rules completeness;
Planechase plane/phenomenon abilities affect all applicable objects and players
(CR 801.18).

Tests (V-P3b-16, ~1–3 tests): (a) chaos ability hits out-of-range player; or
(b) combination refused at ingress with the named error.

## 4. Sizing

| Item | Paths | Test rows | Tests (est.) |
|---|---|---|---|
| G1 801.7/7a triggers | 5 | V-P3b-01–06 | 12–15 |
| G2 801.8 Auras | 2 | V-P3b-07–08 | 5–6 |
| G3 801.9 Equip/Fortify | 2 | V-P3b-09 | 3–4 |
| G4 801.12 world rule | 1 | V-P3b-10 | 3 |
| G5 801.13a replacement | 3 | V-P3b-11–12 | 6–8 |
| G6 801.13b prevention | 4 | V-P3b-13 | 5–6 |
| P1 801.14 pin | 2 | V-P3b-14 | 2–3 |
| G7 801.16 loop draws | 2 | V-P3b-15 | 3–4 |
| G8 801.18 (a) exempt / (b) refuse | 8 / 1 | V-P3b-16 | 3 / 1 |
| P2 ingress flip | 4 | — (existing matrices) | 0 |
| **Total** | **~26–33** | **V-P3b-01–16** | **~40–52** |

G1 dominates (new exhaustive event-participant predicate). G2+G3 share one
authority conjunct — implement together. G5 needs a per-`ProposedEvent`
participant table — second-largest design surface after G1.

STOP conditions found: none structural. G7's involved-controller derivation
is the one spike that could resize (fallback documented in §3.8). G8 is a
product decision, not a technical blocker.

## 5. Star / Beleren lanes untouched (by construction)

All seams are in `game/{triggers,trigger_matchers,sba,replacement,elimination,effects,engine}.rs`
and `types/format.rs` — none in Star (`derived_views.rs`, `starter_decks.rs`,
`phase-ai/*`, `engine-wasm/lib.rs`, `phase-server/main.rs`) or Beleren
sector-choice arms. Same verification method as P3a2 §5 (diff inspection at
implementation time).
