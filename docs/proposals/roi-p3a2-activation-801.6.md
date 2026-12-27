# ROI P3a2: CR 801.6 activation gates — plan

Branch: `multiplayer-star-pentagram-format` @ `a897bb7dfa` (P3a1 landed).
Status: plan only; no code changed.

## 1. Rule scope (verified, not assumed)

CR 801.6 (`docs/MagicCompRules.txt:6502`):

> 801.6. A player can't activate the activated abilities of an object outside
> of their range of influence.

Consequences, each checked against the CR text:

- **Subject is the ACTIVATOR, object is the ability source.** Single-observer
  predicate: `source ∈ activator.range`. This is NOT the 801.5 dual-range
  shape (chooser ∩ controller); there is no second conjunct. The activator
  is the player performing the activation (CR 602.2a: "Its controller is
  the player who activated the ability"), which normally equals the source
  controller but need not (activator Filter `All`/`Opponent`, e.g. Land's
  Edge, Oft-Nabbed Goat, Mercenaries).
- **No fallback.** 801.6 has no 801.5c analog: nobody activates "instead".
  The gate is a flat refusal, exactly as P3a1's C17 comment anticipates
  (`crates/engine/src/game/engine_resolution_choices.rs:5869`: "the
  choice-side analog of P3a2's 801.6 refusal"). Refusal reuses the existing
  `EngineError` taxonomy — no `WaitingFor`/`GameAction` shape change.
- **Activated abilities only (CR 602).** Anything routed through the
  activation path that is NOT an activated ability must be exempt:
  plot (special action, CR 702.170b, verified `docs/MagicCompRules.txt`),
  suspend (static + triggered, CR 702.62a), morph face-up (special action,
  CR 116.2b). Triggered abilities are CR 801.7 — a different slice,
  explicitly out of P3a2 scope. Casting (CR 601) is out of scope.
- **No-entry semantics inherit P1/P2.** `object_in_range` returns false for
  an observer with no snapshot entry
  (`crates/engine/src/game/range.rs:200-205`); P3a2 does not invent its
  own rule there.

## 2. Seam enumeration (every activation path in the tree)

Method: enumerated every `GameAction` variant in
`crates/engine/src/types/actions.rs`, traced each activation-shaped variant
to its handler, and read each handler's activator check. Result: **1 real
seam, 10 analyzed-vacuous/excluded paths, 0 un-gateable paths.**

### 2.1 The one real seam: generic `ActivateAbility`

Non-controller activation exists ONLY here. The engine models
"unless the object specifically says otherwise" via `activator_filter`
(`Controller`/`All`/`Opponent`) in `player_may_begin_activating`
(`crates/engine/src/game/casting.rs:35070-35085`), consulted by the shared
choke point `activation_structural_eligibility`
(`crates/engine/src/game/casting.rs:35120-35169`).

That choke point is shared by every consumer layer:

| Consumer | Site | How it reaches the choke point |
|---|---|---|
| Legality authority | `activation_verdict_inner`, `casting.rs:36932-36937` | direct call |
| Execution | `activate_with_cost_carrier_inner`, `casting.rs:38799-38816` | direct call (exhaustive match) |
| Priority offers | `priority_activate_ability_announcements_inner`, `casting.rs:2415-2445` | via `activation_offer_payment_mode` → verdict (`casting.rs:35316-35366`) |
| AI/human candidates | `ai_support/candidates.rs:4971-5008` (battlefield), `:5037+` (command zone) | via `activation_offer_payment_mode` (`candidates.rs:4990`); pre-filter `object_permits_non_controller_activation` (`casting.rs:35033-35049`) |
| Display read-out | `activation_cost_block_reason`, `casting.rs:45257-45283` ← `ai_support::activation_block_reasons` | verdict view (`BlockReason` mode) |
| Payoff discovery | `activation_source_and_activator_are_structurally_eligible`, `casting.rs:35174-35184` ← `ai_support/mod.rs:3026`, `phase-ai tactical_gate.rs:640` | direct call (`player`/`caster` is the prospective activator in both) |
| Mana-payment window | `engine.rs:18586-18641` | mana abilities only → mana path (§2.2), not this seam |
| Flat action lists | `flat_priority_actions`, `ai_support/mod.rs:2615-2628` | same validated-candidate pipeline |

Also covered by inheritance: loyalty-with-mana-tax delegation
(`planeswalker.rs:305-314` → `handle_activate_ability_with_payment_mode`),
modal mode choice (`engine_modes.rs:200-218`, mid-announcement
continuation), `resume_loyalty_activation` (`planeswalker.rs:616`,
continuation), crew/saddle/station announcement continuations.

**Gate:** single-observer refusal inside `activation_structural_eligibility`,
after the `NinjutsuFamily` early-return (ninjutsu must keep its dedicated
route error) and after the zone check (preserve existing error taxonomy):

```rust
// CR 801.6 (P3a2): skip plot/suspend special actions (not activated abilities).
if !is_plot_special_action(ability_def)
    && !is_suspend_special_action(Some(obj), ability_def)
    && !crate::game::range::object_in_range_opt(
        state, state.range_snapshot.as_ref(), player, source_id,
    )
{
    return ActivationStructuralEligibility::OutOfRange; // new variant
}
```

- Predicate reused, not duplicated: `object_in_range_opt`
  (`range.rs:233-240`), `None`-transparent per P1 convention.
- New enum variant `OutOfRange` on `ActivationStructuralEligibility`
  (`casting.rs:35087-35093`); the ONLY exhaustive match is
  `activate_with_cost_carrier_inner` (`casting.rs:38799-38816`) — add one
  arm returning `EngineError::InvalidAction` with a range message mirroring
  C17's shape (`engine_resolution_choices.rs:5879-5883`). All other use
  sites are `matches!(… Eligible)` and need no edit. `player` at every
  call site is the prospective activator (verified at `casting.rs:36932`,
  `:38799`, `ai_support/mod.rs:3026`, `tactical_gate.rs:640`).
- Exemption helpers exist and are in scope: `is_plot_special_action`
  (`casting.rs:44483`), `is_suspend_special_action` (`casting.rs:44523`);
  both take what structural eligibility already holds (`obj`, `ability_def`).
- `WrongActivator` keeps mapping to `NotYourPriority` (`casting.rs:38801`);
  `OutOfRange` maps to `InvalidAction` (refusal, C17 precedent).
- Composition with the `Opponent` permission arm is a pure conjunct:
  `is_opponent` is the pairwise topology relation
  (`players.rs:441-444`), range-independent (the range-narrowed list is the
  separate `opponents()`, `players.rs:328-336`), so an out-of-range opponent
  passes permission and then fails range. Order-independent, no interaction bug.
- Display stays truthful: an out-of-range ability yields `Illegal`, never
  `CostNotPayableNow`, so it is correctly absent from the "withheld solely
  for cost" read-out (`casting.rs:45277-45281`).

Keywords covered by this seam (all route generic — no dedicated `GameAction`
exists for any of them): cycling (CR 702.29a), unearth (CR 702.84a),
embalm/eternalize/encore (tests call `handle_activate_ability` directly:
`database/embalm_eternalize_tests.rs:320`,
`database/encore_tests.rs:171`), fortify, reconfigure (CR 702.151a; zero
hits in `engine.rs`), monstrosity, adapt, outlast, channel, transmute,
forecast, bloodrush, equip-as-ability-text (`derived_views.rs:3311-3348`
renders it; execution is the dedicated Equip route, §2.2).

### 2.2 Analyzed-vacuous: controller/owner-only paths (no gate; proof cited)

Each path below enforces activator == controller (or owner) BEFORE any
range question arises, and an own object is always in range by construction
(CR 801.2d via `object_authorities`, `range.rs:155-188`, + CR 801.2b
self-insert). A gate there could never fire; adding one would be dead code.
No test can distinguish "no gate" from "vacuous gate", so these get
analysis pins, not test rows.

| Path | Controller-only proof (read) |
|---|---|
| Mana execution | `begin_mana_ability_activation`, `mana_abilities.rs:1561-1563` (`controller_or_owner() != player` → `NotYourPriority`) |
| Mana readiness | `mana_ability_ready_without_simulation_gated`, `mana_abilities.rs:2632-2634` (same check) |
| Mana legality shims | `can_activate_mana_ability_now_gated`, `mana_abilities.rs:2840-2891` (funnels through readiness at `:2851` or simulation through `activate_mana_ability` at `:2903` — both controller-gated) |
| Mana offers | `mana_actions_for_player`, `mana_sources.rs:466-470` (`controller_or_owner() != player` → skip; shared by human + AI per `:440-441`); `mana_source_selections`, `mana_sources.rs:644`; `current_mana_source_options`, `mana_sources.rs:678` |
| Land tap | `handle_tap_land_for_mana`, `engine.rs:23558-23580` ("activates their own mana ability", `:23566-23567`; revalidates against the per-player option list at `:23570`) |
| Loyalty fast path | `can_activate_loyalty_ability_impl`, `planeswalker.rs:150-152` (`obj.controller != player` → false); execution re-checks at `handle_activate_loyalty_with_payment_mode`, `planeswalker.rs:261-265` |
| Equip | `equip_activation_targets`, `engine.rs:23912-23916` (`obj.controller != player` → Err); entry `handle_equip_activation`, `engine.rs:23968-24003`; dispatch `engine.rs:19608-19612` |
| Crew | `handle_crew_activation`, `engine.rs:24163-24167`; dispatch `engine.rs:19614-19617` |
| Saddle | `handle_saddle_activation`, `engine.rs:24605-24609`; dispatch `engine.rs:19683-19686` |
| Station | `handle_station_activation`, `engine.rs:24432-24436`; revalidation `engine.rs:24515`; enumeration controller-scoped, `crew_payment.rs:127-129`; dispatch `engine.rs:19646-19656` |
| Ninjutsu | `activate_ninjutsu`, `keywords.rs:2119-2121` (owner-only) + own-hand-or-command-zone at `:2110`; offers owner-scoped, `ninjutsu_family_activatable_sources`, `keywords.rs:2479-2507`; dispatch `engine.rs:19746-19772` |
| Transform game action | inline check, `engine.rs:19725-19729` (controller-only; and not an activated-ability announcement in any case) |

Dispatch trifurcation for `GameAction::ActivateAbility` at priority
(`engine.rs:15980-16072`): mana → `:16007`, loyalty → `:16043`, general →
`:16054`. `begin_non_mana_activation` (`engine.rs:7502-7504`) is mana-undo
bookkeeping only, not a seam.

### 2.3 Out of scope by rule classification (not activated abilities)

Casting in all forms (`CastSpell*`, sneak per `engine.rs:19773-19776`
"cast a spell from hand", web-slinging, miracle, madness — CR 601);
special actions: morph face-up (CR 116.2b), plot/suspend (routed through
the generic path but EXEMPT per §2.1), foretell, unlock-room-door,
roll-planar-die; triggered abilities (CR 801.7 — separate slice);
`UntapLandForMana` (undo, `engine.rs:23583-23593`); `CipherEncode`
(triggered encode choice); `UnAction` (no activation arms —
`un_actions.rs` has only trigger-collection mentions at `:19`, `:643`);
debug/test scaffolding actions; all mid-resolution continuations
(`ChooseActivationCostBranch`, `PayManaAbilityMana`, `SelectModes`),
which inherit the entry gate. `actor_candidates`
(`interaction.rs:7944-7985`) is per-player UI projection over the same
validated candidates — not a cross-player path.

## 3. Fallback: none (explicit)

CR 801.6 names no substitute activator (contrast 801.5c's "closest
appropriate player"). P3a2 therefore does NOT reuse P3a1's C13 fallback
authority (`closest_chooser_left`, `players.rs:286-318`) and adds no
fallback. Every out-of-range activation is refused at the seam.

## 4. P3a1 reuse (reused, not duplicated)

- REUSE: `object_in_range_opt` single-observer predicate (`range.rs:233-240`);
  turn-frozen snapshot discipline (P1); `None`-transparent convention
  (`range.rs:220-240`); refusal-error message shape (C17,
  `engine_resolution_choices.rs:5879-5883`); `card-test` fixtures
  (N-seat limited + `begin_limited`, `range_choice_tests.rs:74-118`).
- NOT reused (correctly): dual-range offer gates (801.5a shape — 801.6 is
  single-observer); C13 801.5c fallback (§3); voter-ballot machinery (C17).
- P3a1's C1-C17 gates are untouched: P3a2 edits one function
  (`activation_structural_eligibility`) plus one enum variant plus one match
  arm, none of which intersect P3a1's choice seams.

## 5. Star / Beleren lanes untouched (proof)

- Star (`dd279f06b2`): `derived_views.rs`, `starter_decks.rs`,
  `phase-ai/{combat_ai,eval,policies/anti_self_harm}.rs`,
  `engine-wasm/lib.rs`, `phase-server/main.rs`. The only
  activation-adjacent Star code is `activation_preview_text`
  (`derived_views.rs:3306-3362`), which renders card text for previews —
  it computes no legality (read in full). P3a2's gate site
  (`casting.rs:35120-35169`) is in none of these files.
- Beleren (`639247b1b9`): sector-choice route (U4). Its hunks in shared
  files are all `FilterProp::IsChosenSector` match-arm additions in filter
  classification (`casting.rs` ×4, `ability_utils.rs:7942`,
  `ai_support/filter.rs:1216`, `game/filter.rs`, etc.) — nowhere near the
  activation choke points. Verified via the commit diff, not the message.

## 6. Tests: V-P3a-22-24 (reserved rows)

Reservation: `range_choice_tests.rs:29` ("V-P3a-22-24 are P3a2's rows
(activation 801.6 stays ungated here)"). Fixture precedent exists:
verbatim Land's Edge Oracle with "Any player may activate this ability" →
`activator_filter == Some(PlayerFilter::All)`, cross-player activated via
`GameAction::ActivateAbility` (`ability_utils.rs:17164-17203`; also in
`integration_cards/l.jsonl`).

| Row | Shape (P3a1 conventions: 6-seat r1, `begin_limited`, named reach-guard) |
|---|---|
| V-P3a-22 | NEGATIVE: P0 controls Land's Edge; out-of-range P3 submits `ActivateAbility` → refused with the 801.6 message. Same-board pins: absent from `priority_activate_ability_announcements` and `flat_priority_actions` for P3; `can_activate_ability_now` false; `activation_block_reasons` carries no entry (not a cost problem). |
| V-P3a-23 | POSITIVE reach-guard: same board, in-range P1 activates → proceeds to target selection and resolves (targeting still P2-gated). Unlimited-parity sub-case: same cross-activation on an unlimited board allowed. P0 self-activation parity pin on the limited board. |
| V-P3a-24 | Exemption pin: plot from library (special action, CR 702.170b) still initiates under the same limited snapshot — proves the §2.1 exemption. Mechanic-level, same convention as P3a1's mechanic rows. Optional (b): `Opponent`-filter ability ("Only your opponents may activate", cf. `candidates.rs:4977`) out-of-range refusal, proving the permission-then-range composition. |

No new rows beyond 22-24: offer-exclusion is asserted inside V-22 on the
same board. No `WaitingFor`/`GameAction` changes (structural pin, same as
V-P3a-25/P3a1). Estimated ~9-12 tests at P3a1 density.

## 7. Sizing, sizing-gate, and STOP conditions (honest)

- **No P3a split record exists in-tree.** Searched commit messages
  (`--grep='P3a'`, `--grep='801'`), `docs/`, and code comments: the only
  P3a2 pointers are the reservation at `range_choice_tests.rs:29` and the
  refusal note at `engine_resolution_choices.rs:5869`. The "~4 paths"
  expectation most plausibly counts either the four activation `GameAction`
  families (`ActivateAbility`, `ActivateManaSource`, `ActivateStation`,
  `ActivateNinjutsu`) or the four consumer layers (verdict, execution,
  offers, AI) — under either reading the tree shows **4 families examined,
  4 layers covered, 1 gate site**. Reconciliation, not contradiction.
- **Size:** ~15 lines of gate + comments, 1 enum variant, 1 match arm,
  3 V-rows (~9-12 tests). Work is UNDER the "~4 paths" expectation, not
  over it.
- **Sizing-gate: no trip.** No `WaitingFor`/`GameAction` shape change, no
  fallback machinery, no new predicate, no lane intersection.
- **STOP conditions: none found.** No un-gateable path (every activation
  routes through a read, classified handler); no ambiguous rule text
  (801.6 is one sentence); fixture and precedent exist. The one genuine
  surprise — that mana/station/ninjutsu/loyalty/equip/crew/saddle are all
  controller-only and therefore vacuous — REDUCES scope and is documented
  with per-path proof in §2.2 rather than trusted.

## 8. Implementation checklist

1. Add `OutOfRange` variant to `ActivationStructuralEligibility`
   (`casting.rs:35087-35093`).
2. Gate in `activation_structural_eligibility` (`casting.rs:35120-35169`)
   per §2.1, with plot/suspend exemption.
3. `OutOfRange` arm in `activate_with_cost_carrier_inner`
   (`casting.rs:38799-38816`) → `InvalidAction` (C17 message shape).
4. V-P3a-22-24 in `range_choice_tests.rs` per §6 (Land's Edge fixture).
5. Candidate gate: engine lib + integration + AI lib green, clippy/fmt
   clean, zero existing-test edits (same bar as P3a1's commit message).
