---
name: add-engine-effect
description: Use when adding a new effect, mechanic, or parser capability to the engine. Covers the full lifecycle from types → parser → resolver → targeting → frontend → AI → tests.
---

# Adding a New Effect to the Engine

This is the authoritative checklist for adding a new effect (mechanic, keyword action, etc.) to the phase.rs engine. Every step has a **file path** and a **what to do**. Missing any step causes silent failures — effects parse but don't resolve, resolve but don't target, target but don't animate, etc.

**Before you start:** Read the existing effect most similar to yours. Trace it through every file below. This is how you learn the patterns — not by guessing.

> **CR Verification Rule:** Every CR number in annotations MUST be verified by grepping `docs/MagicCompRules.txt` before writing. Do NOT rely on memory — 701.x and 702.x numbers are arbitrary sequential assignments that LLMs consistently hallucinate. Run `grep -n "^701.21" docs/MagicCompRules.txt` (etc.) for every number. If you cannot find it, do not write the annotation.

---

## Design Philosophy — Composability Over Completeness

**The single most important principle:** An effect should do ONE thing. Multi-step card abilities are composed from chains of single-purpose effects linked by `sub_ability`.

### Compose, don't monolith

When a card says "Search your library for a creature card, reveal it, put it into your hand, then shuffle your library," that's **three** effects composed:

1. `SearchLibrary { filter, count, reveal }` — find the card
2. `ChangeZone { destination: Hand }` — put it into hand (injected as sub_ability)
3. `Shuffle {}` — shuffle library (parsed from ", then shuffle")

Each is a reusable building block. `SearchLibrary` works for tutors, `ChangeZone` works for bounce/exile/reanimate, `Shuffle` works independently. The composition unlocks hundreds of cards, not just one.

**Anti-pattern:** Creating `Effect::SearchAndPutInHandAndShuffle` — handles exactly one card template, can't be recomposed.

### Building blocks unlock future cards

Before implementing a specific card's text, ask: "What is the **general pattern** here?" Recent examples from this codebase:

- `contains_possessive()` / `starts_with_possessive()` — match "your"/"their"/"its owner's" variants in Oracle text. One helper, used by `SearchLibrary`, `Shuffle`, `ChangeZone`, and future effects.
- `contains_object_pronoun()` — match "it"/"them"/"that card"/"those cards". Unlocks ~2000+ card patterns.
- `match_phrase_variants()` — shared logic that eliminated duplication across all phrase-matching helpers.

When you build a helper like this, you're not adding complexity — you're **reducing** the cost of every future effect.

### Sub-ability chains: how multi-step effects work

`parse_effect_chain()` splits Oracle text on sentence boundaries and links each parsed effect as a `sub_ability` on the previous one. At runtime, `resolve_ability_chain()` walks this chain, executing each step.

**Target propagation:** Parent targets flow to sub-abilities automatically. "Exile target creature. Its controller gains life equal to its power" → the sub-ability for `GainLife` receives the creature target from the parent `ChangeZone`, without duplicating target data.

**Continuation pattern:** For interactive effects (reveal hand → choose card → exile it), follow [add-interactive-effect](../add-interactive-effect/SKILL.md). Remaining abilities live in typed frames on `GameState::resolution_stack`, parked through the existing continuation helpers. Resolution-choice handlers finish through the shared resume path; preserve source/target bindings, parent events, and empty/decline results there.

### When to extend an effect vs. compose a new one

- **Extend:** The new behavior is a variation of an existing effect (e.g., a new `QuantityRef` that `DealDamage { amount: QuantityExpr }` can already carry).
- **Compose:** The new behavior is a sequence of existing effects (e.g., "exile then return" = `ChangeZone` to exile + `ChangeZone` to battlefield).
- **New effect:** The behavior is genuinely novel and can't be expressed by existing variants (e.g., `Explore`, `Proliferate`).

---

## The Checklist

### Phase 1 — Type Definition

**Goal:** The effect exists as a typed variant in the data model.

- [ ] **`crates/phase-ast/src/types/ability.rs` — `Effect` enum**
  Add the new variant with typed fields. Follow these rules:
  - Use enum fields for semantically distinct data (e.g., `QuantityExpr::Fixed { value }` vs `QuantityExpr::Ref { qty }`). **Never use boolean flags** as substitutes for proper enum variants.
  - Mark optional/new fields `#[serde(default)]` so existing `card-data.json` stays deserializable.
  - If the effect targets something, include a `target: TargetFilter` field.
  - If the effect has a duration, include a `duration: Option<Duration>` field.

- [ ] **`crates/phase-ast/src/types/ability.rs` — `effect_variant_name()`**
  Add a match arm returning the variant's string name (e.g., `"RevealHand"`). Used in coverage reports and parser diagnostics.

- [ ] **`crates/phase-ast/src/types/ability.rs` — `EffectKind` enum + `From<&Effect>`**
  Add an `EffectKind` variant and the corresponding `From<&Effect>` match arm. `EffectKind` is used for effect categorization and coverage tracking.

- [ ] **Does the effect carry an amount that can be X?** Use a `QuantityExpr` field — never a bare `i32` you resolve yourself.
  A chosen X (CR 107.3a), and an X fixed "as you cast" or "as you activate", is set at announcement: read it with `QuantityRef::Variable("X")`, which reads `ResolvedAbility::chosen_x`. An X that the text defines can change until resolution (CR 107.3c): carry its definition as a `QuantityExpr`. See `/casting-stack-conditions` § "The X Channels".

### Phase 2 — Effect Handler (Resolver)

**Goal:** The engine can execute the effect at runtime.

- [ ] **`crates/engine/src/game/effects/<name>.rs` — Create resolver module**
  Write `pub(super) fn resolve(state, ability, events) -> Result<EffectStep, EffectError>`. Build the `EffectStep` as the `Effect::RollDie` arm of `resolve_effect_node()` does, with `tail: TailOwnership::Caller`. Set `progress` to `Waiting` when you opened a prompt, `Queued` when work is left on the resolution stack, and `Complete` otherwise. If a later "if you do" can follow, add an arm to `mandatory_parent_effect_performed()` that looks for your event; its default says the action happened. Leave `result` as `None` unless a `CompletePlayerAction` reads it.
  - Match the typed fields from `&ability.effect`.
  - Find the objects with `resolved_effect_object_ids(state, ability, target)` and the player with `resolve_player_for_context_ref(state, ability, target)`. Do not read `ability.targets` directly: it can hold objects this effect does not affect.
  - An instruction that is impossible or has nothing to do is `Ok`, not `Err` (CR 101.3, CR 609.3). The chain driver silently drops an `Err`.
  - Move objects with `zone_pipeline::move_object` or `move_objects_simultaneously`, never with the movers in `game/zones.rs`. Both are paused, with the prompt already open, on `NeedsChoice(_)`; `move_object` also on `NeedsAuraAttachmentChoice`.
  - Push your events, then `GameEvent::EffectResolved` when the instruction has finished; triggers read it.
    - If a call pauses, park that event and return `Waiting`: take `state.resolution_stack.capture_child_boundary()` before you start, and pass it to `counters::park_pending_counter_completion_at_child_boundary`, as `gift_delivery::resolve` does. Also add your effect beside `Effect::GiftDelivery` in the tail-parking check in `resolve_chain_body()`, or the next instruction can run before the event. If you have not reached some counters, park them with the event, as `counters::resolve_add` does.
    - If you open a prompt of your own (not a replacement choice), park nothing: its answer handler works on the frame on top. The handler pushes the event. If you reuse a prompt whose handler does not, push it before you return.
  - For any other event a replacement effect can change, call the function that already proposes and applies it. If it paused, report `Waiting`. Do not call `replace_event` and deliver the result yourself.
    - `life::apply_life_gain`, `life::apply_life_loss`: paused on `Err(_)`.
    - `counters::add_counter_with_replacement`: paused on `false`.
    - `draw::start_draw_sequence`: paused on `ReplacementResult::NeedsChoice(_)`.
    - `tap_untap::process_one_tap`: paused on `Ok(TapUntapOutcome::NeedsChoice(player))`. Open the prompt yourself: `state.set_waiting_for(replacement_choice_waiting_for(player, state))`.
    - To sacrifice: `perform_collected_player_scope_sacrifices_with_completion`, with your `effect_kind` in the completion. Paused on `PausedForReplacement`. It opens the prompt and pushes `EffectResolved` itself, so do neither. It does not check control: pass only permanents that the player controls (CR 701.21a).
  - **Never access card data or parse text** in resolvers — only process the typed `ResolvedAbility`.

- [ ] **`crates/engine/src/game/effects/mod.rs` — `resolve_effect_node()` match arm**
  Add `mod your_module;` and the arm `Effect::YourEffect { .. } => your_module::resolve(state, ability, events),`. If the handler can run a replacement, clean up in the arm, as the reflexive `Attach` arm does: `LegacyEffectBoundary::capture(state)` before the call, `retire_empty_replacement_frames(state, &boundary)` after it. A replaced draw can leave an empty frame that counts as unfinished work. Do not run the effect from `resolve_legacy_effect()`: it reports no progress, so the engine has to guess. List the variant there as `unreachable!`, as `RollDie` is.
  Code outside `game/effects/` runs effects through `resolve_ability_chain()`, never through a handler.

### Phase 3 — Targeting Integration

**Goal:** The engine correctly requests and validates targets for this effect.

- [ ] **`crates/phase-ast/src/types/ability.rs` — `Effect::target_filter()`**
  The compiler asks for an arm. Return the filter if the card says "target"; return `None` if the choice is made on resolution. `extract_target_filter_from_effect()` calls it. Return the `target` field even if it can hold `Controller`: that function drops context references. Add the same arm to `target_filter_mut()`.

- [ ] **`crates/engine/src/game/targeting.rs` — verify `find_legal_targets()`**
  Check that the `TargetFilter` values your effect uses are actually resolvable. Common gaps:
  - Custom `FilterProp` values → ensure they're handled in the filter matching logic.
  - **Zone-aware targeting:** If the effect targets cards in non-battlefield zones (graveyard, exile, hand, library), the parser should produce `FilterProp::InZone { zone }` in the target filter properties. When `InZone` is present, `find_legal_targets` searches ONLY that zone exclusively. Hexproof, shroud and protection on a permanent do not apply there (CR 702.11b, 702.18a, 702.16b).

### Phase 4 — Parser

**Goal:** Oracle text for this effect produces the correct typed `Effect` variant.

- [ ] **`crates/phase-parser/src/parser/oracle_effect/` — the right `parse_*_ast()` helper**
  Most new effect parser work now belongs in a typed imperative-family helper, not directly in a flat verb list. Register the pattern in the smallest matching parser:
  - `parse_numeric_imperative_ast()`
  - `parse_zone_counter_ast()`
  - `parse_cost_resource_ast()`
  - `parse_targeted_action_ast()`
  - `parse_search_and_creation_ast()`
  - `parse_hand_reveal_ast()`
  - `parse_choose_ast()`
  - `parse_put_ast()`
  - `parse_shuffle_ast()`
  - `parse_utility_imperative_ast()`

- [ ] **`crates/phase-parser/src/parser/oracle_effect/` — subject-preserving helpers (if needed)**
  If the subject of the sentence carries game-relevant information (who does it, who it targets), preserve it before fallback subject stripping. The current pattern is `try_parse_targeted_controller_gain_life()` in `lower_imperative_clause()`. See the `/oracle-parser` skill § "Subject Stripping" for the full rationale.

- [ ] **`crates/phase-parser/src/parser/oracle_effect/` — `parse_effect_chain()` integration**
  If the effect commonly appears as part of a multi-sentence ability (e.g., "Look at target opponent's hand. You may choose a nonland card from it. Exile that card."), ensure the sentence splitting and `sub_ability` chaining produces the right structure. The engine composes effects via `sub_ability` chains — don't create mega-effects that do multiple things.

  **Absorption pattern:** Some sentences modify a preceding effect rather than creating a new sub_ability. Examples: RevealHand absorbs card filters, SearchLibrary absorbs destinations, `Effect::Mana` absorbs "Spend this mana only to cast..." clauses as `ManaSpendRestriction`, and `Effect::Counter` can absorb follow-up `source_static`. If your new effect has modifier sentences, add absorption logic in `parse_effect_chain()` — don't emit them as separate sub_abilities.

- [ ] **`crates/phase-parser/src/parser/oracle_effect/` — parser tests**
  Every new pattern **must** have a `#[test]` in the inline test module:
  ```rust
  #[test]
  fn effect_your_new_pattern() {
      let e = parse_effect("Oracle text here");
      assert!(matches!(e, Effect::YourEffect { field: expected, .. }));
  }
  ```

#### Parser Helpers Reference

These helpers live in `oracle_effect/`, `oracle_util.rs`, and `oracle_nom/`. Know them — they eliminate entire classes of edge cases.

**Nom combinators** (`oracle_nom/primitives.rs`) — all parser branches delegate to these for atomic operations:

| Combinator | What it does | When to use |
|-----------|-------------|-------------|
| `parse_number` | Digits + English + "a"/"an" with word-boundary guard | Number extraction (rejects "another") |
| `parse_number_or_x` | Same + "x" → 0 | Costs, P/T, counters where X is variable |
| `parse_color` | "white"/"blue"/etc. → `ManaColor` | Color word extraction |
| `parse_mana_cost` | `{2}{W}{U}` → `ManaCost` | Full mana cost parsing |
| `parse_pt_modifier` | "+2/+3" → `(i32, i32)` | P/T modification |
| `parse_counter_type` | "+1/+1", "loyalty", etc. | Counter identification |

**Mixed-case bridging** (`oracle_nom/bridge.rs`) — Oracle text is mixed-case but nom `tag()` requires exact matching. Use these when you need to run nom combinators on lowercase input and preserve the original-case remainder:

| Function | Signature | When to use |
|----------|-----------|-------------|
| `nom_on_lower` | `(text, lower, parser) -> Option<(T, &str)>` | Standard case — returns `Some((value, original_case_rest))` |
| `nom_on_lower_required` | `(text, lower, parser) -> Result<(T, &str), String>` | When failure should propagate as a diagnostic error |
| `nom_parse_lower` | `(lower, parser) -> Option<T>` | When you only need the value and discard the remainder |

**Possessive helpers** — detect who "owns" something without requiring explicit targeting:

| Helper | Matches | Example Oracle text |
|--------|---------|---------------------|
| `contains_possessive(s)` | "your", "their", "its owner's", "his or her" | "Look at your library" |
| `starts_with_possessive(s)` | same, anchored at start | "Your hand is revealed" |
| `contains_object_pronoun(s)` | "it", "them", "that card", "those cards", "the card" | "Exile it" / "Return them" |

**Targeting helper** — use when Oracle text says "target …":

```
parse_target(text) -> (TargetFilter, &str)
```

Returns the matched `TargetFilter` **and the remaining text** after consuming the "target …" phrase. The leftover is discarded or fed to further parsing. Example:

- Input: `"target opponent's hand"`
- Consumes: `"target opponent"` (matches `TargetFilter::Typed { controller: Opponent, .. }`)
- Leftover: `"'s hand"` — discard

**The possessive vs. targeting fork** — the single most important parser decision:

```
"Look at your/their hand"         → contains_possessive matches
                                  → target = Controller or Any (no WaitingFor needed)

"Look at target opponent's hand"  → parse_target matches "target opponent"
                                  → target = TargetFilter::Typed { controller: Opponent }
                                  → requires targeting phase (triggers.rs + stack.rs)
```

Getting this wrong produces silent failures: possessive forms that fall through to `parse_target` will silently produce no target (or `Unimplemented`); targeting forms that match `contains_possessive` will skip the targeting phase entirely.

**`match_phrase_variants()`** — shared backbone for all phrase helpers. If you need a new phrase helper (e.g., `contains_sacrifice_clause`), implement it via `match_phrase_variants` rather than duplicating the normalization logic.

**Damage-to-players helper path** — for damage phrases, exact player-set text is not a `parse_target()` job:

- Use `parse_damage_each_player_scope()` in `oracle_effect/lower.rs` for exact `each player`, `each opponent`, or `each foe` damage text.
- Reuse `parse_damage_player_scope()` when a compound damage parser needs the same noun parse, such as `each opponent and each creature they control`.
- Do not push these phrases into `parse_target()`. `DamageEachPlayer` vs. `DamageAll` is an effect-layer semantic distinction, and moving it into generic target parsing causes player damage to be misclassified as object damage.

### Phase 5 — Interactive Effects

If the effect pauses for player input (scry, dig, reveal and choose, search), follow [add-interactive-effect](../add-interactive-effect/SKILL.md). It owns the whole list, from `WaitingFor` to the UI.

### Phase 5b — Multiplayer State Filtering (if applicable)

**Goal:** Hidden information is correctly filtered in multiplayer games.

Only needed if the effect reveals or hides information (hands, face-down cards, library contents).

- [ ] **`crates/engine/src/game/visibility.rs`**, reached only through `engine::game::client_view`
  New state is visible to everyone unless you hide it here. Hide what only some players may see, and check the result as the entitled player and as an opponent. `state.revealed_cards` is only for cards revealed to all. The server and the browser call `client_view`; add no filter of your own there.

- [ ] **A new `GameEvent` needs a class in `event_audience` (`crates/engine/src/game/visibility.rs`).** It does not compile without one. `Everyone`: no field tells a player something they may not know, including through an object id that names a hidden card. `ByHand`: add an arm to `event_visible_to_viewer`, or the event is withheld. The game log is separate: leave a line out in `resolve_log_entries` if it names a hidden card.

### Phase 6 — Frontend Events & Animations (if applicable)

**Goal:** The frontend reacts visually to the effect.

- [ ] **`crates/engine/src/types/events.rs` — `GameEvent` enum**
  Add an event variant if the effect needs to be visible in the game log or trigger animations.

- [ ] **`client/src/adapter/types.ts` — `GameEvent` type**
  Add the TypeScript variant.

- [ ] **`crates/engine/src/game/log.rs` — log text**
  Add arms for the event in `format_segments_inner()`, `categorize()`, `importance()` and `tone()`; the compiler asks for them. If the event reveals hidden information, also handle it in `visibility()`, which defaults to public. The client only renders the segments.

### Phase 7 — AI (if applicable)

**Goal:** The AI can make reasonable decisions when this effect is in play.

- [ ] **`crates/phase-ai/src/eval.rs` — effect evaluation**
  If the effect materially changes board evaluation (e.g., exile vs. destroy), ensure the AI's state evaluator accounts for it.

- [ ] **`crates/engine/src/ai_support/candidates.rs` — action generation**
  If the effect introduces a new `WaitingFor` / `GameAction` pair, the AI needs to generate legal responses. Legal action generation lives in `engine::ai_support::legal_actions()` → `candidate_actions()`.

### Phase 8 — Verification

Tilt-preferred / direct-cargo fallback (see `/project-reference` § "Verification cadence (risk-scaled)"):

- [ ] **Discriminating runtime test** — At least one test drives the real pipeline via the `/card-test` recipe (`GameScenario` + `GameRunner::cast(..).resolve()` + `CastOutcome` deltas, verbatim Oracle text) and would FAIL if the change were reverted. Parser AST-shape tests (Phase 4) and snapshots do NOT satisfy this — they are shape tests, not regression tests. Negative assertions need a paired positive reach-guard (see `/card-test` foot-gun 6).
- [ ] **`cargo fmt --all`** — Always direct (Tilt doesn't auto-format).
- [ ] **Clippy + tests** — If `tilt get uiresource clippy >/dev/null 2>&1` succeeds: `./scripts/tilt-wait.sh --timeout 240 clippy test-engine`. Otherwise: `cargo clippy --all-targets -- -D warnings` followed by `cargo test -p phase-engine`.
- [ ] **Snapshot test** — If the effect changes a card's parsed abilities, update or add an `insta` snapshot in `crates/engine/tests/integration/oracle_parser.rs`.
- [ ] **`cargo coverage`** — One-shot binary (always direct). Verifies the new effect reduces `Unimplemented` count for the target cards.

---

## Common Mistakes

| Mistake | Consequence | Fix |
|---------|-------------|-----|
| Wrong `Effect::target_filter()` arm | The spell or ability asks for no target, or asks for one the card does not | Return the `target` field; return `None` when the choice is made on resolution |
| Creating a mega-effect instead of composing | One-off solution that handles one card pattern | Decompose into building blocks with `sub_ability` chains |
| Boolean flags on `Effect` variants | Undefined combinations, unclear intent | Use enum variants (see `QuantityExpr`) |
| Added parser logic in the wrong AST helper | Pattern parses inconsistently or bypasses continuation absorption | Register it in the smallest matching `parse_*_ast()` helper |
| Imperative fallback only, no subject preservation | "Its controller gains life equal to its power" loses context | Preserve the subject before fallback subject stripping |
| Using `parse_target` for possessive forms ("your hand") | Silently produces no target or `Unimplemented` | Use `contains_possessive` → `target: Controller` instead |
| Using `contains_possessive` for targeting forms ("target opponent's hand") | Skips targeting phase, effect fires with no target | Use `parse_target` → `TargetFilter::Typed { controller: Opponent }` |
| Hardcoding `amount: 1` as fallback | Silently wrong behavior, not visible in coverage | Return `Unimplemented` so the gap shows up |
| Forgetting `#[serde(default)]` on new fields | Old `card-data.json` files fail to deserialize | Always default new optional fields |
| New hidden information, no `visibility.rs` change | Every opponent sees it | Hide it in `filter_state_for_scope` (`crates/engine/src/game/visibility.rs`) |
| Missing AI legal action generation | AI hangs on `WaitingFor` with no valid response | Add the `WaitingFor` variant to `engine/src/ai_support/candidates.rs` |
| Shape-only or vacuous-negative tests | Effect parses but is never proven to resolve; negatives pass via `Effect::Unimplemented` early-returns | Add a `/card-test` runtime test with a revert-failing assertion; pair every negative with a positive reach-guard |
| New field on an existing variant dropped at one seam | Field parses but is a silent no-op in production (resume paths, batch handlers, adapter constructors) | Grep every construction/consumption site of the variant; thread the field or justify the default at each |
| Measuring a chosen X in the effect handler | Wrong number: CR 107.3a fixes it at announcement | Read `QuantityRef::Variable("X")`. See `/casting-stack-conditions` § "The X Channels" |

---

## Architecture Refresher

```
Oracle text (MTGJSON)
  │
  ▼
Parser (oracle_effect/) ──► Effect variant (types/ability.rs)
  │                              │
  ▼                              ▼
AbilityDefinition ──────► card-data.json (exported)
                              │
                              ▼
                         GameState loads card DB
                              │
                              ▼
                    Card is cast/triggered → goes on stack
                              │
                              ▼
                    Stack resolves → targets re-checked (CR 608.2b)
                              │
                              ▼
                    resolve_ability_chain → resolve_effect_node (effects/mod.rs) → your handler
                              │
                              ▼
                    GameEvent emitted → frontend renders
                              │
                              ▼
                    WaitingFor (if interactive) → GameAction response → engine.rs::apply() dispatch → engine_resolution_choices.rs → shared resume path
```

---

## Reference: Existing Effects Worth Studying

| Pattern | Example Effect | Why it's useful |
|---------|---------------|-----------------|
| Simple targeted | `Destroy { target }` | Minimal example of target → resolve |
| All-permanents | `DestroyAll { target }` | No targeting, filter-based |
| Interactive choice | `Scry { count }` | WaitingFor + GameAction round-trip |
| Multi-step chain | `SearchLibrary` → `ChangeZone` → `Shuffle` | Sub-ability composition |
| Player targeting | `RevealHand { target }` | Targets a player, not an object |
| Computed amount | `DealDamage { amount: QuantityExpr }` | Dynamic value resolution |
| Self-referencing | `PutCounter { target: SelfRef }` | `~` normalization in parser |
