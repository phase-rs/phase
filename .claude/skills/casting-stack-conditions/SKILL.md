---
name: casting-stack-conditions
description: Use when modifying the casting flow, stack resolution, condition systems, WaitingFor/GameAction state machine, or adding optional costs, new casting steps, or conditional ability resolution.
---

# Casting, Stack & Condition Systems

> **Hard rules — casting, stack, and priority are the most rules-dense areas of MTG (see CLAUDE.md § Design Principles):**
> 1. **CR-correctness is non-negotiable.** Casting (CR 601), activated abilities (CR 602), triggered abilities (CR 603), static abilities (CR 604), mana abilities (CR 605), stack resolution (CR 608), and priority (CR 117) are precisely specified. Every implementation must be verified against the relevant CR section and annotated. If you cannot cite the CR that governs a behavior, you have not validated it.
> 2. **Build for the class, not the card.** Cost payment (`game/costs.rs`), targeting, and condition checks are shared building blocks used by every spell and ability. Changes here must work for the entire class — never special-case a single card's casting behavior.
> 3. **Test the exact rules behavior.** Every new WaitingFor state, casting step, or condition check needs tests that verify the CR-specified behavior, including edge cases (e.g., fizzle on illegal targets, intervening-if re-check at resolution). Test the building block, not one card's interaction.

Reference for the spell casting pipeline, stack resolution, sub_ability chaining, and all condition systems. Use this to understand how spells go from hand → stack → resolution, and where to extend for new casting features.

**Before you start:** Trace `Ward` for a casting-time interaction, or `TriggerCondition::GainedLife` for a condition that's checked at both trigger and resolution time.

---

## Casting Flow — `crates/engine/src/game/casting.rs`

Entry point: `handle_cast_spell(state, player, object_id, card_id, events)`. The steps follow CR 601.2:

1. `prepare_spell_cast()` — is the cast allowed? Zone, prohibitions (`is_blocked_from_casting_from_zone()`, `is_blocked_by_cant_cast_during_for()`, `is_blocked_by_per_turn_cast_limit_for()`, `is_blocked_by_cast_only_from_zones()`), timing, base cost.
2. `continue_with_prepared()` → `announce_spell_on_stack()` — pushes the `StackEntry` before any choice is made. The ability is filled in later.
3. Modes, then targets: `handle_select_modes()` and `handle_select_targets()` in `casting_targets.rs`.
4. `check_additional_cost_or_pay()` → `pay_and_push_with_lock()` → `enter_payment_step()` in `casting_costs.rs`. A chosen X is asked here with `WaitingFor::ChooseXValue`, or before targets when the targets depend on X.
5. `finalize_cast_with_phyrexian_choices_inner()` — updates the entry and moves the card to `Zone::Stack`.

`handle_cancel_cast()` removes the entry if the cast is withdrawn. Code that runs between steps 2 and 5 sees the entry on the stack while the card is still in its old zone.

---

## The X Channels — When X Is Fixed

- **Chosen X** (the player picks it, CR 107.3a), and an X fixed by the text "as you cast this spell" or "as you activate this ability": set at announcement (CR 601.2b, CR 602.2b). Read `chosen_x`; never measure it again.
- **X defined by the text** ("where X is the number of creatures you control"): its value can change while the object is on the stack (CR 107.3c). Carry the definition as a `QuantityExpr` and let it be evaluated on resolution.

There are **three carriers**. They are not interchangeable, and choosing wrong reads the
wrong X *by rule*, not merely a missing one:

| Carrier | Where | Rule | What it holds |
|---|---|---|---|
| `GameObject::cost_x_paid` (`game/game_object.rs`) | on the OBJECT | **CR 107.3m** — the cast-X channel; read by `QuantityRef::CostXPaid` | X paid for the object's **mana cost** as it was cast |
| `GameState::announced_source_x: Option<(ObjectId, u32)>` (`types/game_state.rs`) | on the STATE, keyed by object | **CR 107.3a** (activated ability) + **CR 107.3d** (special action: morph/suspend) | The X announced for an **in-flight cost**, so a trigger of that same object fired *by* the announcement reads the same X (CR 107.3i) |
| `ResolvedAbility::chosen_x: Option<u32>` (`types/ability.rs`) | on the ABILITY | **CR 107.3i** — all instances of X on an object have the same value | The object's single, published X channel. Every `QuantityRef::Variable("X")` reads it |

**Do NOT reuse `cost_x_paid` for an activated ability's announced X.** CR 107.3k makes an
activated ability's X *independent* of any other X chosen for that object — writing the
announced X into the cast-X channel would answer with the wrong number by rule.

**`publish_announced_x()` (`game/ability_utils.rs`)** handles the "as you cast" and "as you
activate" case. It evaluates the expression once and calls `set_chosen_x_recursive`, so the
target count (CR 601.2c), a divided-damage pool (CR 601.2d) and every later amount use the
same number. A chosen X is written with `set_chosen_x_recursive` too. Two contracts:

- **Call it BEFORE target selection.** CR 601.2b precedes CR 601.2c;
  `resolve_multi_target_bounds` fails closed rather than counting an unresolved X as 0.
- **It is idempotent** (gated on `chosen_x.is_some()`), so a resumed/re-announced cast
  cannot re-measure the count against a board that has since changed.

An effect that needs a fixed X reads `QuantityRef::Variable("X")`. Do not add a new channel.

---

## Paying Costs

`game/costs.rs` pays an ability's cost. Check with `can_pay()`, then pay through the entry point for the moment: `pay_ability_cost_for_activation()`, `pay_ability_cost_for_resolution()`, `pay_ability_cost_for_replacement_may_cost()` or `pay_ability_cost_for_turn_face_up()`. A new `AbilityCost` variant needs an arm in both the check and the payment there. `can_pay()` also relies on `is_payable_in()` in `cost_payability.rs`, and payment on resolution refuses a cost that `supported_at_resolution()` in `types/ability.rs` does not accept. Do not match on `AbilityCost` to pay it anywhere else.

A spell's additional costs go through `casting_costs.rs::pay_additional_cost_with_source()`. If a spell can have the new cost, add an arm there that calls the same payment function as `costs.rs`.

### Spell costs: one table
`spell_cost_support(&AbilityCost)` in `game/cost_payability.rs` says whether the engine has a payment for a cost on a
spell. The offer (`is_payable_for_spell`, `declaration_offerable_reserving`), payment (`pay_additional_cost_with_source`)
and coverage all ask it. To support a new cost, write its payment arm and change its row in the same PR. A cost that is an
instruction (`EffectCost`) is recognized only by `AbilityCost::spell_effect_cost`; add a named shape there. A cost that
asks its question at the payment commit follows `pay_deferred_counter_cost_at_commit`. Never add a `_`
arm to either match, and never test for one cost variant at a call site.

An activated ability (`handle_activate_ability()`) announces in the same order as a spell (CR 602.2b): modes, then targets, then costs.

### Casting Authority / Provenance Checklist

For any new or modified casting permission, alternate cost, additional cost, spend restriction, "cast this way" rider, "as though" permission, face-down / turn-face-up path, or timing permission:

- Carry the selected permission / source / cost through prepared-cast and finalized-cast state. Do not rescan all matching statics later unless a multi-authority fixture proves the rescan is equivalent.
- Add a hostile test with two active permissions or sources for the same object where only one has the rider, cost, restriction, or frequency. The selected variant must determine the result.
- Face-down, turn-face-up, and spend-restriction changes must prove the actual `GameAction` path reaches payment / restriction logic. Direct `ManaPool`, `SpellMeta`, or helper tests are not enough by themselves.
- For "your", "you don't control", "opponent", source-controller, owner, or controller-relative text, include a negative fixture with source/controller/owner divergence when that divergence is production-reachable.
- For "this way" costs or riders, name the field that stores the consumed permission/rider and the function that consumes it during finalization.
- A cost paid with objects or other players' actions is chosen or paid at the payment commit, after mana abilities (CR 601.2g-h). Copy the deferred life-gain cost.

---

## Stack Model

`PendingCast`, `StackEntry` and `StackEntryKind` are in `crates/engine/src/types/game_state.rs`. `PendingCast` holds the choices made so far during a cast. Only a `TriggeredAbility` entry carries a condition (its intervening-if).

### Stack Resolution — `crates/engine/src/game/stack.rs::resolve_top()`

1. Pop top entry from stack
2. **Intervening-if:** If `TriggeredAbility` with `condition`, call `recheck_trigger_condition_with_source()` — if it fails, the ability is removed and does nothing (CR 603.4)
3. Extract `ResolvedAbility` from entry kind
4. **Fizzle check:** If targets exist, validate them; all illegal → fizzle (move to graveyard)
5. Execute: `effects::resolve_ability_chain(state, ability, events, 0)`
6. Post-resolution: move spell to graveyard (or battlefield for permanents)

---

## Sub-Ability Chain Resolution — `crates/engine/src/game/effects/mod.rs`

`resolve_ability_chain(state, ability, events, depth)`:

1. **Safety:** `depth > 20` → `ChainTooDeep` error
2. **Resolve current:** `resolve_effect_node()` calls the effect's handler
3. **Process sub_ability (if present):**
   - If state entered interactive `WaitingFor` (Scry/Dig/Surveil/Reveal/Search) → park the rest in a frame on `state.resolution_stack`, return
   - Otherwise → propagate parent targets to sub if sub has none → recurse

**Target propagation:** Parent targets flow to sub_abilities automatically. "Exile target creature. Its controller gains life" → sub_ability receives creature target from parent `ChangeZone`.

**Continuation pattern:** see [add-interactive-effect](../add-interactive-effect/SKILL.md).

---

## Condition Systems

Three existing condition types, each for a different ability category:

| System | Enum | Used by | Check location |
|--------|------|---------|---------------|
| **TriggerCondition** (`types/ability.rs`) | `GainedLife { minimum }` | `StackEntryKind::TriggeredAbility { condition }` | Trigger discovery AND resolution (intervening-if) |
| **ReplacementCondition** | `UnlessControlsSubtype { subtypes }` | Replacement effects | Replacement applicability check |
| **StaticCondition** | `DevotionGE`, `IsPresent`, `DuringYourTurn`, etc. | Static abilities | Layers system evaluation |

Replacement modes (mandatory, optional, "you may pay"): see [add-replacement-effect](../add-replacement-effect/SKILL.md).

---

## WaitingFor / GameAction State Machine

Casting-relevant states:

| WaitingFor | Triggered by | Responded with |
|------------|-------------|---------------|
| `Priority { player }` | Normal priority | `CastSpell`, `ActivateAbility`, `TapLandForMana`, `PassPriority` |
| `TargetSelection { player, pending_cast, target_slots, .. }` | Multiple legal targets during cast | `SelectTargets { targets }` |
| `ModeChoice { player, modal, pending_cast }` | Modal spell ("Choose one —") detected via `obj.modal` | `SelectModes { indices }` |
| `ChooseXValue { player, min, max, pending_cast, .. }` | The player must choose X | `ChooseX { value }` |
| `ManaPayment { player, .. }` | Manual mana payment | Mana actions |

The public reducer entry point remains `engine.rs::apply()`, but casting/stack state-machine ownership is now split across helper families:

- `engine.rs` — top-level `(WaitingFor, GameAction)` routing facade
- `engine_casting.rs` — cast/target/continuation reducer helpers
- `engine_stack.rs` — trigger-target and stack-entry continuation helpers
- `engine_modes.rs` — `AbilityModeChoice` routing for activated and triggered modal abilities
- `engine_payment_choices.rs` — optional-effect, opponent-may, unless-payment, and ward-payment reducer helpers
- `engine_replacement.rs` — replacement-choice execution, post-replacement side effects, and copy-target follow-up
- `engine_resolution_choices.rs` — resolution-time interactive choice handlers that resume continuations or yield replacement choices
- `engine_priority.rs` — priority-pass and post-resolution resume helpers

### Adding a new WaitingFor state

Follow [add-interactive-effect](../add-interactive-effect/SKILL.md). For a prompt answered during casting, the response arm in `engine.rs::apply()` calls the helper family above.

---

## Modal System — Cast-Time vs Resolution-Time

### Cast-time modals (currently supported)

The existing modal system is **tightly coupled to spell casting**. The data flow:

```
CardFace.modal (parsed from "Choose one —" Oracle text)
  → GameObject.modal (copied at deck load)
  → casting::handle_cast_spell() detects obj.modal.is_some()
  → WaitingFor::ModeChoice { modal, pending_cast: Box<PendingCast> }
  → GameAction::SelectModes { indices }
  → casting_targets::handle_select_modes() builds chained ResolvedAbility
  → build_chained_resolved(card.abilities, indices) — indexes card's abilities array
  → ResolvedAbility with nested sub_abilities pushed to stack
  → resolve_ability_chain() walks the chain at resolution
```

`WaitingFor::ModeChoice` needs a `PendingCast`, so it is only for spells. `build_chained_resolved()` (`game/ability_utils.rs`) builds the chain for spells and abilities alike, and `generate_modal_index_sequences()` lists the legal mode combinations.

**Frontend** (`ModeChoiceModal.tsx`): Renders `mode_descriptions` as clickable buttons, tracks selected indices, enforces min/max constraints. Single-choice modals auto-submit on click.

### Resolution-time modals (now supported via `AbilityModeChoice`)

Activated and triggered modal abilities are no longer forced through `PendingCast`. The current path is:

```rust
AbilityDefinition.modal
  -> WaitingFor::AbilityModeChoice {
       player,
       modal,
       source_id,
       mode_abilities,
       is_activated,
       ability_index,
       ability_cost,
     }
  -> GameAction::SelectModes { indices }
  -> engine_modes::handle_ability_mode_choice() validates indices + target constraints
  -> build_chained_resolved(mode_abilities, indices)
  -> push to stack (activated) or replace pending trigger ability (triggered)
```

This is the correct extension point for permanent-based "Choose one/Choose one or more" abilities. Do not try to squeeze them through `WaitingFor::ModeChoice`.

### Target constraints on modal choices

Modal abilities can now carry cross-target rules such as `DifferentTargetPlayers`.

- `game/ability_utils.rs::target_constraints_from_modal()` derives them from `ModalChoice`
- `generate_modal_index_sequences()` is used to enumerate valid mode combinations
- `validate_selected_targets()` / `choose_target()` enforce them during selection
- Triggered modal abilities carry the same constraints through `TriggerTargetSelection`

---

## "You May"

`AbilityDefinition.optional` marks an optional instruction, and `optional_player` or `optional_for` names who decides. `resolve_ability_chain()` asks; a handler never asks again.

---

## Common Pitfalls

| Pitfall | Consequence |
|---------|-------------|
| Data on `PendingCast` not propagated to `StackEntry` | Data lost after casting completes |
| New `WaitingFor` without an `engine.rs::apply()` routing arm | Game hangs — response never processed |
| New `WaitingFor` without AI candidate generation in `ai_support/` | AI hangs on the choice |
| New field on `StackEntry` without `#[serde(default)]` | Deserialization breaks for in-progress games |
| Condition check only at resolution, not at trigger time | Violates MTG intervening-if rules (triggers only) |
| New prompt missing from `waits_for_resolution_choice()` | Sub_ability chain breaks when player choice interrupts resolution |
| Modifying `abilities[0]` selection in casting.rs | Changes which ability goes on stack for ALL spells |
| Modal spell/ability targeting ignores modal target constraints | Illegal same-player or same-object selections slip through | Derive constraints with `target_constraints_from_modal()` and validate them during selection |
| Measuring a chosen X again when the ability resolves | Wrong number: CR 107.3a fixes it at announcement | Read `chosen_x` through `QuantityRef::Variable("X")` |
| Writing an activated ability's announced X into `GameObject::cost_x_paid` | Reads the wrong X **by rule** — CR 107.3k makes an activated ability's X independent of the object's cast-X | Use `announced_source_x` (CR 107.3a/d); `cost_x_paid` is the CR 107.3m cast channel |
| Publishing X after target selection | `resolve_multi_target_bounds` fails closed ("target count requires a resolved quantity") | CR 601.2b precedes CR 601.2c — publish before targeting |

---

## Verification

```bash
rg -q "fn handle_cast_spell" crates/engine/src/game/casting.rs && \
rg -q "fn pay_and_push_with_lock" crates/engine/src/game/casting_costs.rs && \
rg -q "fn announce_spell_on_stack" crates/engine/src/game/casting.rs && \
rg -q "fn pay_ability_cost_for_activation" crates/engine/src/game/costs.rs && \
rg -q "fn can_pay\b" crates/engine/src/game/costs.rs && \
rg -q "fn requires_untapped" crates/engine/src/game/casting.rs && \
rg -q "fn handle_ability_mode_choice" crates/engine/src/game/engine_modes.rs && \
rg -q "fn publish_announced_x" crates/engine/src/game/ability_utils.rs && \
rg -q "fn set_chosen_x_recursive" crates/engine/src/types/ability.rs && \
rg -q "announced_source_x" crates/engine/src/types/game_state.rs && \
rg -q "cost_x_paid" crates/engine/src/game/game_object.rs && \
test -f crates/engine/src/game/engine_casting.rs && \
test -f crates/engine/src/game/engine_resolution_choices.rs && \
test -f crates/engine/src/game/engine_payment_choices.rs && \
test -f crates/engine/src/game/engine_replacement.rs && \
test -f crates/engine/src/game/engine_stack.rs && \
rg -q "fn resolve_top" crates/engine/src/game/stack.rs && \
rg -q "fn resolve_ability_chain" crates/engine/src/game/effects/mod.rs && \
rg -q "struct PendingCast" crates/engine/src/types/game_state.rs && \
rg -q "struct StackEntry" crates/engine/src/types/game_state.rs && \
rg -q "enum StackEntryKind" crates/engine/src/types/game_state.rs && \
rg -q "enum TriggerCondition" crates/phase-ast/src/types/ability.rs && \
rg -q "enum WaitingFor" crates/engine/src/types/game_state.rs && \
echo "✓ casting-stack-conditions skill references valid" || \
echo "✗ STALE — update skill references"
```
