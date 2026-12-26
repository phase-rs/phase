# Legacy compatibility tripwires

This file indexes every deliberate legacy-compat shim in the engine: where the
shim lives, why it exists, and what deadline forces its removal. Each entry has
a grep token so an audit pass can find every site without manual recall.

Add a new entry whenever you introduce a `serde(alias)`, a `deserialize_with`
that handles a legacy on-disk shape, or any "accept both old and new" code path.
Removing a shim means deleting both the entry here AND the corresponding
tripwire const in the source.

## Format

Each entry MUST include:

- **Grep token** — a unique `LEGACY_*` constant name that appears verbatim both
  in the source tripwire const and in this index.
- **What it covers** — the on-disk shape being accepted in addition to the
  current one.
- **Added in** — workspace version when the shim landed.
- **Removal trigger** — the version boundary at which the tripwire `assert!`
  fires (usually `+14` patch releases as a soft window for downstream catch-up).
- **Source** — file:line of the tripwire const.

## Active shims

Fixed Blight counts retain their canonical numeric representation in card data
and checkpoints. An announced Blight X uses a tagged count with an explicit
maximum expression. A checkpoint containing a numeric Blight count resumes
with that fixed amount. Fresh Oracle parsing supplies bounded X to newly
created card definitions.

### `LEGACY_ABILITY_TARGETER_KIND_2026Q4`

- **Covers:** the targeter of a `BecomesTarget` event as it was written before
  it named the ability's stack entry:
  `{"type":"Ability","data":"Triggered"}`. `AbilityTargeterWire` (the
  `#[serde(from)]` deserialize mirror of `AbilityTargeter`) reads it with
  `stack_entry: None`. Restore then names the entry where the saved stack
  establishes it, and refuses the save when a trigger that counters "that spell
  or ability" (ward) is left without one, for example because another ability of
  the same source may have targeted and left the stack
  (`GameState::restore_or_refuse_legacy_targeting_events`). Resolution wire
  versions up to 16 did not all record a triggered ability that left the stack,
  so the wire decoder refuses such a save unless no ability has left it
  (`GameState::refuse_unproven_legacy_targeting_events`). The same steps handle
  the older events that carry no targeter at all.
- **Added in:** 0.152.0.
- **Removal trigger:** the compile-time check fails after 0.164.x.
- **Source:** `crates/phase-ast/src/types/ability.rs`
  (`_LEGACY_ABILITY_TARGETER_KIND_2026Q4`).

### `LEGACY_ORIGIN_DROPPED_SELF_LIBRARY_COST_2026Q4`

- **Covers:** the activated-ability cost of Daniels, Temporal Agent ("{2},
  Put this card from your graveyard on the bottom of your library: You gain 2
  life.") as the v0.139.0–v0.143.0 card exports wrote it:
  `EffectCost{PutAtLibraryPosition{SelfRef, Fixed 1, Bottom}}` with no origin,
  the shape of Timestream Navigator's battlefield cost. `AbilityDefinition`'s
  decoder rewrites that exact description-and-cost pair to the current
  strict-failure leg. So a `card-data.json` kept on a data volume, a restored
  save, or a copy's serialized abilities cannot pay it from the battlefield
  (CR 113.6m).
- **Added in:** 0.144.0.
- **Removal trigger:** the compile-time check fails after 0.158.x.
- **Source:** `crates/phase-ast/src/types/ability.rs:41116`
  (`_LEGACY_ORIGIN_DROPPED_SELF_LIBRARY_COST_2026Q4`).

### `LEGACY_COULD_PRODUCE_MANA_TAGS_2026Q4`

- **Covers:** the `ManaProduction` tags merged into `AnyProduceableBy`
  (#11883). `"type":"OpponentLandColors"` reads as `AnyProduceableBy` with
  `measure: Colors` over "a land an opponent controls";
  `"type":"AnyTypeProduceableBy"` reads as `AnyProduceableBy` with
  `measure: Types` and its own `land_filter`.
- **Added in:** 0.142.0.
- **Removal trigger:** the compile-time check fails after 0.156.x.
- **Source:** `crates/phase-ast/src/types/ability.rs`
  (`_LEGACY_COULD_PRODUCE_MANA_TAGS_2026Q4`). Committed `.json.gz` dumps
  carry the old tags; rewrite them in place when the shim is removed.

### `LEGACY_ENTERS_CAUSE_CORE_TYPES_2026Q4`

- **Covers:** the entering cause of trigger doublers and ability-triggered
  observers as it was written before it carried its entrant as one filter:
  `{"EntersBattlefield":{"core_types":[...]}}`. `TriggerCauseWire` (the
  `#[serde(try_from)]` deserialize mirror of `TriggerCause`) reads `[]` as
  `entrant_filter: Typed(Permanent)`, one type `T` as `Typed(T)`, and several
  as `Typed(AnyOf[...])`: the meaning the list had when it was saved. Restore
  then re-applies each printed card's face from current card data
  (`rehydrate_game_from_card_db`), so a printed Traveling Chocobo or Naban, Dean
  of Iteration plays today's filter after restore. A copy saved in the old shape
  keeps the old doubling (lands only, and every permanent): a token copy's
  characteristics and a copy effect's latched copiable values are not
  re-derived on restore. A list holding a type the old parser never wrote is
  refused. Frozen
  `.json.gz` saves carry the old shape; committed integration-card fixtures
  were regenerated to `entrant_filter`.
- **Added in:** 0.149.0.
- **Removal trigger:** the compile-time check fails after 0.162.x. Remove the
  legacy `core_types` arm (or the whole `TriggerCauseWire` mirror and
  `#[serde(try_from)]`) and the tripwire, and rewrite the committed dumps in
  place.
- **Source:** `crates/phase-ast/src/types/statics.rs:972`
  (`_LEGACY_ENTERS_CAUSE_CORE_TYPES_2026Q4`).

### `LEGACY_ASSIGN_DAMAGE_FROM_TOUGHNESS_2026Q4`

- **Covers:** the pre-typed `{"type":"AssignDamageFromToughness"}` unit tag,
  read as `AssignDamageFrom { basis: Toughness }`; the legacy
  `assigns_damage_from_toughness: true` object field, read as
  `damage_assignment_basis: Some(Toughness)`. Frozen `.json.gz` saves and
  scenarios carry the old tag/bool; committed integration-card fixtures were
  regenerated to the typed form.
- **Added in:** 0.147.0.
- **Removal trigger:** the compile-time check fails after 0.161.x.
- **Source:** `crates/phase-ast/src/types/ability.rs`
  (`_LEGACY_ASSIGN_DAMAGE_FROM_TOUGHNESS_2026Q4`) and
  `crates/engine/src/game/game_object.rs` (`damage_assignment_basis_serde`).

## Removed shims

### `LEGACY_TAP_COUNT_X_2026Q4` — REMOVED after v0.149.0

- **Covers:** numeric and tagged tap counts of `u32::MAX` in activated
  ability definitions and resolution `PayCost` effects, read as an announced
  X or a resolution selection according to the owning field.
- **Added in:** 0.136.0 (first released in v0.137.0).
- **Removed after:** 0.149.0. `normalize_legacy_tap_count`,
  `is_legacy_tap_count_x`, their calls in `AbilityDefinition` and
  `deserialize_pay_cost_compat`, the checkpoint check for a legacy count on a
  saved activation, and the tripwire were deleted. A tap count of `u32::MAX`
  now fails to decode wherever it appears. Committed fixtures were rewritten
  in place, in either key order: a count of `4294967295` became
  `"requirement":{"requirement":"announced_x"}` on activated costs
  (`sprout_witherbloom_realistic_lands_4p`, `witherbloom_sprout_lumaret_simple_4p`,
  `combo_infinite_pile_4p_offer`, `mycoloth_devour_wedge_turn20`) and
  `"requirement":{"requirement":"resolution_x"}` on Myr Battlesphere's
  resolution cost (`sprout_swarm_upkeep_turn20_4p`,
  `vanquish_the_horde_manapayment_4p`).
- **Kept:** the checkpoint check that a saved variable tap prompt sits beside
  a payment authority that binds its count, and that every saved tap prompt
  names its selection mode. Both refuse a shape rather than accept one, so no
  deadline applies.

### `LEGACY_CONSPIRE_PAYMENT_ORIGIN_2026Q4` — REMOVED after v0.149.0

- **Covers:** saved Conspire offers and tap selections recorded under the
  generic `Other` payment origin.
- **Added in:** 0.135.0 (first released in v0.136.0).
- **Removed after:** 0.149.0, whose release tripped the tripwire.
  `restore_conspire_payment_origin`, its call in `finalize_persisted_restore`,
  and the tripwire were deleted. No committed fixture carried the old form.

### `LEGACY_DESER_TRIGGER_CAUSE_CONTROLLED_CREATURE_2026Q4` — REMOVED after v0.141.0

- **Covers:** the unit `TriggerCause::ControlledCreatureDealtDamage`, read as
  `ControlledCreature { event: DealtDamage }`.
- **Added in:** 0.130.0 (first released in v0.131.0).
- **Removed after:** 0.141.0, whose release tripped the tripwire. The
  `TriggerCauseWire` deserialize mirror, its `#[serde(from)]`, and the tripwire
  were deleted. Committed fixtures were rewritten in place:
  `"cause":"ControlledCreatureDealtDamage"` →
  `"cause":{"ControlledCreature":{"event":"DealtDamage"}}`.

### `LEGACY_SPELLS_CAST_LAST_TURN_2026Q4` — REMOVED after v0.141.0

- **Covers:** the unit tag `SpellsCastLastTurn` and the `SpellsCastThisTurn` /
  `LifeLostThisTurn` tags.
- **Added in:** 0.128.0 (first released in v0.129.0).
- **Removed after:** 0.141.0. The `SpellsCastLastTurn` arm of
  `quantity_ref_from_value`, the two serde aliases on `QuantityRef`, and the
  tripwire were deleted. Committed fixtures were rewritten in place:
  `"type":"SpellsCastThisTurn"` → `"type":"SpellsCast"`,
  `"type":"LifeLostThisTurn"` → `"type":"LifeLost"` (no committed fixture
  carried `SpellsCastLastTurn`). A `scripts/migrate-dump-fixture.sh --control`
  run on a fixture it produced now differs by these tags.
- **Kept:** the `GameStateDecode` refusal of a nonzero table-wide
  `spells_cast_last_turn` (`LEGACY_SPELLS_CAST_LAST_TURN_ERROR`). It refuses a
  shape rather than accepting one, so no deadline applies.

### `LEGACY_DESER_ETB_CONTROLLER_2026Q2` — REMOVED in v0.1.54

- **Covers:** the pre-2026-Q2 `under_your_control: bool` shape at three layers
  (`Effect::ChangeZone.enters_under`, `PendingChangeZoneIteration.enters_under_player`,
  `WaitingFor::EffectZoneChoice.enters_under_player`).
- **Added in:** 0.1.39.
- **Removed in:** 0.1.54 — deserializers, serde aliases, and tripwire deleted.
