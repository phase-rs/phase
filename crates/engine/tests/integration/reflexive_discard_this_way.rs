//! Regression coverage for **"if/when you discard a card this way, <effect>"**
//! conditions following a preceding "discard a card" instruction in the same
//! ability (CR 701.9a discard = hand → graveyard).
//!
//! Three cards motivate the class:
//!
//!   * **Talion's Messenger** — attack trigger body "draw a card, then discard a
//!     card. When you discard a card this way, put a +1/+1 counter on target
//!     Faerie you control."
//!   * **The Ancient One** — activated body "Draw a card, then discard a card.
//!     When you discard a card this way, target player mills cards equal to its
//!     mana value." ("its" = the discarded card → CR 202.3 mana value, resolved
//!     via the CR 608.2k/CR 400.7j anaphoric referent captured when the card
//!     reaches the public graveyard.)
//!   * **Silvan Reveler** (issue #8122) — ETB trigger body "draw a card, then
//!     discard a card. If you discard a land card this way, put it from your
//!     graveyard onto the battlefield tapped." Unlike the two cards above, this
//!     uses the **"if"** connector (not "when") and the consequent references
//!     the discarded card itself with a bare pronoun ("put **it** … onto the
//!     battlefield") rather than an independent target. Both were previously
//!     unhandled: (1) `strip_if_you_do_conditional` only tried the
//!     discard/sacrifice-this-way combinators under a `"when "` prefix, so the
//!     "if" phrasing produced no condition at all (`Condition_If` swallowed-
//!     clause warning); (2) even once the condition parses, the bare "it"
//!     parses to the generic `ParentTarget` fallback (no declared target to
//!     anaphor to), which a later trigger-lowering pass
//!     (`lift_parent_target_to_triggering_source_in_ability` in
//!     `oracle_trigger.rs`) blindly lifts to `TriggeringSource` for self-ETB
//!     triggers — naming Silvan Reveler itself rather than the discarded land.
//!     Fixed by `rebind_zone_changed_this_way_pronoun_to_moved_object` in
//!     `oracle_effect/lower.rs`, which rebinds the pronoun to
//!     `TargetFilter::LastZoneChanged` during assembly, before that later lift
//!     can run.
//!
//! Cragganwick Cremator pins the NEGATIVE space of that same rebind — its
//! `If` rider is still part of the entering trigger, so its damage recipient
//! is the trigger's `ParentTarget`, not the discarded card. Narset of the
//! Ancient Way's `When` rider is a separate reflexive triggered ability under
//! CR 603.12, so its `target creature or planeswalker` is announced when that
//! reflexive trigger is put on the stack:
//!
//!   * **Cragganwick Cremator** — ETB trigger body "discard a card at random.
//!     If you discard a creature card this way, this creature deals damage
//!     equal to that card's power to target player or planeswalker." The
//!     damage amount ("that card's power") legitimately reads the discarded
//!     creature via CR 608.2k demonstrative reference, but the damage
//!     RECIPIENT ("target player or planeswalker") is a fresh, independently
//!     declared target — parsed as `DealDamage { target: ParentTarget, .. }`
//!     for the ordinary reason `ParentTarget` is used throughout the engine
//!     (CR 601.2c: an ability's targets are all chosen once, when it is put
//!     on the stack, regardless of nesting depth — `ParentTarget` here means
//!     "the target chosen for this whole ability," not "the discarded card").
//!   * **Narset of the Ancient Way** (-2) — "Draw a card, then you may discard
//!     a card. When you discard a nonland card this way, Narset deals damage
//!     equal to that card's mana value to target creature or planeswalker."
//!     The amount reads the discarded card's mana value; the recipient is an
//!     independent "target creature or planeswalker" announced with the
//!     reflexive trigger itself.
//!
//!   A prior version of `rebind_zone_changed_this_way_pronoun_to_moved_object`
//!   walked EVERY `TargetFilter::ParentTarget` in the gated rider via
//!   `each_target_filter_mut` (which also visits `DealDamage.target`), so it
//!   rewrote the damage recipient from "target player or planeswalker" to
//!   `TargetFilter::LastZoneChanged` — hijacking the damage onto the
//!   discarded card instead of the chosen recipient. The fix narrows the
//!   rebind to `Effect::ChangeZone`'s own `target` field only (the shape that
//!   actually moves the referenced object per Silvan Reveler's "put it …
//!   onto the battlefield"), leaving `DealDamage` and every other sibling
//!   effect in the rider untouched. `cragganwick_cremator_damages_targeted_player_not_discarded_card`
//!   below pins the parsed `DealDamage.target` field directly (`ParentTarget`,
//!   not `LastZoneChanged`) — the precise AST-level regression the review
//!   flagged — then drives a full resolution as an end-to-end sanity check that
//!   a supplied target actually receives the damage. Narset's separate
//!   reflexive keeps its declared target, and `queen_parser_near_misses`
//!   drives that target choice through the production pipeline.
//!
//! These tests drive the REAL pipeline: the authoritative Oracle body is parsed
//! with `parse_effect_chain` (Talion's Messenger / The Ancient One) or the
//! full-card `parse_oracle_text` (Silvan Reveler, so the ETB trigger's subject
//! is stamped exactly as production does), routing the reflexive clause through
//! `strip_if_you_do_conditional` → `parse_you_discard_this_way_clause` →
//! `AbilityCondition::ZoneChangedThisWay`, built into a `ResolvedAbility`, and
//! resolved through `resolve_ability_chain`. On revert of either parser fix,
//! the "if"-phrased reflexive clause either parses to no condition at all (the
//! follow-up `ChangeZone` becomes unconditional and targets `TriggeringSource`)
//! or parses the condition but still targets `TriggeringSource`, the gated sub
//! moves the wrong object either way, and every positive assertion below flips.
//!
//! CR ANCHORS:
//!   * CR 603.12 — only the `When` variants are reflexive triggered abilities;
//!     they are checked immediately after creation against events earlier in the
//!     same resolution.
//!   * CR 701.9a — discard = move from hand to graveyard.
//!   * CR 202.3 — mana value (The Ancient One's "its mana value").
//!   * CR 608.2c — the controller follows a resolving ability's instructions in
//!     printed order, and later text may modify or refer back to earlier text
//!     (the "it"/anaphor back-reference governing rule).
//!   * CR 608.2k / CR 400.7j — an effect referring to the discarded object finds
//!     it in the public graveyard via the anaphoric referent.
//!   * CR 614.1d — "[Objects] enter [the battlefield] tapped" is a replacement
//!     effect on the zone-change instruction (Silvan Reveler's "... onto the
//!     battlefield tapped").

use std::collections::HashSet;

use engine::game::ability_utils::build_resolved_from_def;
use engine::game::effects::resolve_ability_chain;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::parser::oracle::parse_oracle_text;
use engine::parser::oracle_effect::parse_effect_chain;
use engine::types::ability::{
    AbilityCondition, AbilityKind, Effect, EffectKind, ResolvedAbility, TargetFilter, TargetRef,
};
use engine::types::card_type::{CardType, CoreType};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::GameAction;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);

const TALION_BODY: &str = "draw a card, then discard a card. When you discard a card this way, put a +1/+1 counter on target Faerie you control.";
const ANCIENT_BODY: &str = "Draw a card, then discard a card. When you discard a card this way, target player mills cards equal to its mana value.";
const SILVAN_REVELER_ORACLE: &str = "When this creature enters, draw a card, then discard a card. If you discard a land card this way, put it from your graveyard onto the battlefield tapped.";
const CRAGGANWICK_BODY: &str = "discard a card at random. If you discard a creature card this way, this creature deals damage equal to that card's power to target player or planeswalker.";
const NARSET_BODY: &str = "Draw a card, then you may discard a card. When you discard a nonland card this way, Narset deals damage equal to that card's mana value to target creature or planeswalker.";

/// Set an explicit printed mana cost on an already-created object so its mana
/// value is deterministic for "its mana value" assertions.
fn set_mv(runner: &mut GameRunner, id: ObjectId, generic: u32) {
    runner.state_mut().objects.get_mut(&id).unwrap().mana_cost = ManaCost::Cost {
        shards: Vec::new(),
        generic,
    };
}

fn p1p1_on(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn graveyard_len(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].graveyard.len()
}

fn life_total(runner: &GameRunner, player: PlayerId) -> i32 {
    runner.state().players[player.0 as usize].life
}

/// CR 603.12 + CR 603.3d: drive the reflexive triggered ability a "When you
/// discard … this way" head created through the real stack — its target is
/// chosen as it is put on the stack (after the discard), then it resolves.
/// Returns how many reflexive target prompts opened (0 when its single legal
/// target was auto-selected) and whether a reflexive reached the stack at all.
fn resolve_created_reflexive(runner: &mut GameRunner, target: TargetRef) -> (usize, bool) {
    let mut prompts = 0;
    let mut reached_stack = false;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TriggerTargetSelection { .. } => {
                prompts += 1;
                reached_stack = true;
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(target.clone()),
                    })
                    .expect("choose the reflexive's target");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                reached_stack = true;
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    assert!(
        runner.state().stack.is_empty(),
        "reflexive did not finish resolving: {:?}",
        runner.state().waiting_for
    );
    (prompts, reached_stack)
}

/// CR 601.2c + CR 603.12 + CR 701.9a — Cragganwick Cremator's reflexive
/// damage keeps its independently selected player target. The discarded card
/// is only the value referent for the damage amount; it is not the recipient.
#[test]
fn cragganwick_cremator_damages_selected_player_not_discarded_card() {
    let mut scenario = GameScenario::new();
    let source = scenario.add_creature(P0, "Cragganwick Cremator", 5, 4).id();
    let discarded = scenario.add_card_to_hand(P0, "Force of Nature");
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&discarded)
        .unwrap()
        .card_types = CardType {
        supertypes: vec![],
        core_types: vec![CoreType::Creature],
        subtypes: vec![],
    };
    runner
        .state_mut()
        .objects
        .get_mut(&discarded)
        .unwrap()
        .set_power(Some(6));

    let def = parse_effect_chain(CRAGGANWICK_BODY, AbilityKind::Spell);
    let ability = ResolvedAbility {
        targets: vec![TargetRef::Player(P1)],
        ..build_resolved_from_def(&def, source, P0)
    };
    let before = life_total(&runner, P1);
    let mut events = Vec::new();
    resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("discard and reflexive damage resolve");

    assert_eq!(life_total(&runner, P1), before - 6);
    assert_eq!(runner.state().objects[&discarded].zone, Zone::Graveyard);
}

/// CR 603.12 + CR 603.3d: Narset's reflexive ability announces its own target
/// when the trigger is put on the stack; its demonstrative mana-value amount
/// refers to the card discarded this way.
#[test]
fn narset_reflexive_keeps_its_declared_target() {
    let def = parse_effect_chain(NARSET_BODY, AbilityKind::Spell);
    let reflexive = def
        .sub_ability
        .as_deref()
        .and_then(|discard| discard.sub_ability.as_deref())
        .expect("draw, discard, then the reflexive clause");
    assert!(
        matches!(
            def.sub_ability.as_deref().map(|d| d.effect.as_ref()),
            Some(Effect::Discard { .. })
        ),
        "reach guard: the reflexive rides the discard"
    );
    assert!(
        matches!(
            reflexive.effect.as_ref(),
            Effect::DealDamage {
                target: TargetFilter::Or { filters },
                ..
            } if filters.len() == 2
        ),
        "got {:?}",
        reflexive.effect
    );
}

/// CR 603.12 + CR 701.9a: Talion's Messenger — after the forced single discard,
/// the reflexive "When you discard a card this way" sub puts a +1/+1 counter on
/// the target Faerie. DISCRIMINATION: on revert the sub is `Unimplemented`, so
/// the Faerie keeps 0 counters and this assertion fails.
#[test]
fn talion_messenger_discard_this_way_puts_counter_on_faerie() {
    let mut scenario = GameScenario::new();

    // Target Faerie the controller controls.
    let faerie = scenario
        .add_creature(P0, "Faerie Token", 1, 1)
        .with_subtypes(vec!["Faerie"])
        .id();

    // Empty hand pre-draw + a single library card: "draw a card" pulls it into
    // hand, "discard a card" then force-discards the ONLY hand card (no choice
    // prompt — the discard resolves inline and populates last_zone_changed_ids
    // synchronously so the reflexive gate sees it).
    scenario.with_library_top(P0, &["Drawn Card"]);

    let mut runner = scenario.build();

    let def = parse_effect_chain(TALION_BODY, AbilityKind::Spell);
    // CR 603.3d: no target is supplied up front — the reflexive chooses
    // "target Faerie you control" as it is put on the stack, after the discard.
    let ability: ResolvedAbility = build_resolved_from_def(&def, faerie, P0);

    assert_eq!(
        p1p1_on(&runner, faerie),
        0,
        "Faerie starts with no counters"
    );

    let mut events = Vec::new();
    resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("draw→discard→reflexive chain resolves");
    assert_eq!(
        p1p1_on(&runner, faerie),
        0,
        "the counter waits for the reflexive's own resolution"
    );
    let (_, reached_stack) = resolve_created_reflexive(&mut runner, TargetRef::Object(faerie));
    assert!(reached_stack, "reach: the reflexive was put on the stack");

    assert_eq!(
        p1p1_on(&runner, faerie),
        1,
        "reflexive 'When you discard a card this way' must place a +1/+1 counter on the Faerie"
    );
    assert_eq!(
        graveyard_len(&runner, P0),
        1,
        "exactly one card was discarded this way"
    );
}

/// CR 603.12: NEGATIVE — when no discard occurs (empty hand AND empty library so
/// the draw fails too), the reflexive condition is false and NO counter lands.
/// This proves the counter is gated on the discard event, not on the trigger
/// firing. Reach guards: the body parses to the supported reflexive gate (so
/// a fail-closed parse can't pass vacuously) and the discard instruction
/// itself resolved.
#[test]
fn talion_messenger_no_discard_no_counter() {
    let mut scenario = GameScenario::new();
    let faerie = scenario
        .add_creature(P0, "Faerie Token", 1, 1)
        .with_subtypes(vec!["Faerie"])
        .id();
    // No library and no hand → draw is a no-op, discard finds an empty hand.
    let mut runner = scenario.build();

    let def = parse_effect_chain(TALION_BODY, AbilityKind::Spell);
    // Reach guard: the body is the supported reflexive shape, so "no counter"
    // can't come from a fail-closed parse.
    let mut node = Some(&def);
    let mut gated = false;
    while let Some(current) = node {
        assert!(
            !matches!(current.effect.as_ref(), Effect::Unimplemented { .. }),
            "supported chain: {def:?}"
        );
        gated |= current.condition.as_ref().is_some_and(|condition| {
            condition.has_when_you_do_marker() && condition.zone_changed_this_way_head().is_some()
        });
        node = current.sub_ability.as_deref();
    }
    assert!(gated, "the counter is gated by the zone-change reflexive");
    let ability = build_resolved_from_def(&def, faerie, P0);

    let mut events = Vec::new();
    resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("chain resolves even with nothing to discard");
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::Discard | EffectKind::DiscardCard,
                ..
            }
        )),
        "reach: the discard instruction resolved, discarding nothing"
    );
    assert!(
        runner.state().stack.is_empty()
            && !matches!(
                runner.state().waiting_for,
                WaitingFor::TriggerTargetSelection { .. }
            ),
        "CR 603.12: with no discard the reflexive never triggers"
    );

    assert_eq!(
        p1p1_on(&runner, faerie),
        0,
        "with no discard the reflexive gate is false — no counter may land"
    );
    assert_eq!(graveyard_len(&runner, P0), 0, "nothing was discarded");
}

/// CR 603.12 + CR 202.3 + CR 608.2k: The Ancient One — "target player mills
/// cards equal to its mana value", where "its" = the card discarded this way.
/// The drawn card (MV 5) is the only hand card and is force-discarded, so the
/// reflexive mill count must equal 5. DISCRIMINATION: on revert the sub is
/// `Unimplemented` and the target player mills 0; a wrong referent ("its" → the
/// source, MV 0) also mills 0. MV 5 (not 0/1) makes both failure modes visible.
#[test]
fn the_ancient_one_mills_equal_to_discarded_card_mana_value() {
    let mut scenario = GameScenario::new();

    let source = scenario.add_creature(P0, "The Ancient One", 8, 8).id();

    // Drawn-then-discarded card (the referent for "its mana value"). It is the
    // only card the controller will hold after the draw, so the discard is
    // forced and resolves inline. Its mana value (5) is set after build.
    let drawn = scenario.add_card_to_library_top(P0, "MV5 Card");

    // Mill target: the opponent, with enough library to mill 5.
    let opp_lib: Vec<&str> = vec![
        "Opp Lib 0",
        "Opp Lib 1",
        "Opp Lib 2",
        "Opp Lib 3",
        "Opp Lib 4",
        "Opp Lib 5",
        "Opp Lib 6",
        "Opp Lib 7",
    ];
    scenario.with_library_top(P1, &opp_lib);

    let mut runner = scenario.build();
    set_mv(&mut runner, drawn, 5);
    let opp_lib_before = runner.state().players[P1.0 as usize].library.len();

    let def = parse_effect_chain(ANCIENT_BODY, AbilityKind::Spell);
    let ability = build_resolved_from_def(&def, source, P0);

    let mut events = Vec::new();
    resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("draw→discard→reflexive mill chain resolves");
    // CR 603.3d: the mill's player is chosen as the reflexive is put on the
    // stack, after the discard.
    let (prompts, _) = resolve_created_reflexive(&mut runner, TargetRef::Player(P1));
    assert_eq!(
        prompts, 1,
        "reach: the reflexive asked for its player target"
    );

    let opp_lib_after = runner.state().players[P1.0 as usize].library.len();
    let milled = opp_lib_before - opp_lib_after;
    assert_eq!(
        milled, 5,
        "target player must mill exactly the discarded card's mana value (5), got {milled}"
    );
    assert_eq!(
        graveyard_len(&runner, P0),
        1,
        "the controller discarded exactly one card this way"
    );
}

/// CR 601.2c + CR 603.12: through the real cast and target-announcement pipeline the mill's player
/// is announced on the mill node itself, where the hand-built tests above place it.
#[test]
fn the_ancient_one_cast_announces_the_mill_player_on_its_own_node() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Ancient Body", false, ANCIENT_BODY)
        .id();
    let drawn = scenario.add_card_to_library_top(P0, "MV5 Card");
    let opp_lib: Vec<&str> = vec!["O0", "O1", "O2", "O3", "O4", "O5", "O6", "O7"];
    scenario.with_library_top(P1, &opp_lib);
    let mut runner = scenario.build();
    set_mv(&mut runner, drawn, 5);
    let before = runner.state().players[P1.0 as usize].library.len();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast");
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(P1)),
                    })
                    .expect("target");
            }
            WaitingFor::DiscardChoice { cards, count, .. } => {
                runner
                    .act(GameAction::SelectCards {
                        cards: cards.into_iter().take(count).collect(),
                    })
                    .expect("discard");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    let after = runner.state().players[P1.0 as usize].library.len();
    assert_eq!(
        before - after,
        5,
        "the chosen player milled the discarded card's mana value"
    );
    assert_eq!(
        graveyard_len(&runner, P0),
        2,
        "the cast spell and the discarded card"
    );
}

/// CR 603.12 + CR 701.9a — INTERACTIVE discard path. With ≥2 cards in hand after
/// the draw the controller must CHOOSE which card to discard, so the discard
/// pauses at `WaitingFor::DiscardChoice` instead of resolving inline. The
/// reflexive "When you discard a card this way" sub must still fire AFTER the
/// player answers the choice through the real `apply()` pipeline
/// (`GameAction::SelectCards`).
///
/// DISCRIMINATION: if the gated `ZoneChangedThisWay` sub is not stashed across
/// the `DiscardChoice` pause (or `last_zone_changed_ids` is not populated when
/// the choice resolves), the reflexive gate reads an empty ledger, the counter
/// never lands, and `p1p1_on(faerie)` stays 0 — this `assert_eq!(.., 1)` flips.
#[test]
fn talion_messenger_interactive_discard_puts_counter_on_faerie() {
    let mut scenario = GameScenario::new();

    let faerie = scenario
        .add_creature(P0, "Faerie Token", 1, 1)
        .with_subtypes(vec!["Faerie"])
        .id();

    // Pre-existing hand card + a library card the draw pulls in → hand has TWO
    // cards when "discard a card" runs, forcing an interactive DiscardChoice.
    let hand_card = scenario.add_card_to_hand(P0, "Pre-Existing Hand Card");
    scenario.with_library_top(P0, &["Drawn Card"]);

    let mut runner = scenario.build();

    let def = parse_effect_chain(TALION_BODY, AbilityKind::Spell);
    let ability = build_resolved_from_def(&def, faerie, P0);

    assert_eq!(
        p1p1_on(&runner, faerie),
        0,
        "Faerie starts with no counters"
    );

    // Start the chain: draw resolves inline, then the discard pauses for the
    // controller's choice (hand size 2 > 1).
    let mut events = Vec::new();
    resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("draw resolves; discard pauses for choice");

    assert!(
        matches!(runner.state().waiting_for, WaitingFor::DiscardChoice { .. }),
        "interactive discard must pause at DiscardChoice, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        p1p1_on(&runner, faerie),
        0,
        "no counter may land before the discard choice is answered"
    );

    // Answer the choice through the REAL production pipeline. Discard the
    // pre-existing card (any eligible card discharges the reflexive identically).
    runner
        .act(GameAction::SelectCards {
            cards: vec![hand_card],
        })
        .expect("discard choice resolves and the reflexive sub fires");
    let (_, reached_stack) = resolve_created_reflexive(&mut runner, TargetRef::Object(faerie));
    assert!(reached_stack, "reach: the reflexive was put on the stack");

    assert_eq!(
        p1p1_on(&runner, faerie),
        1,
        "reflexive 'When you discard a card this way' must place a +1/+1 counter \
         on the Faerie AFTER the interactive discard choice is answered"
    );
    assert_eq!(
        graveyard_len(&runner, P0),
        1,
        "exactly one card was discarded this way"
    );
}

/// CR 603.12 + CR 202.3 + CR 608.2k — INTERACTIVE discard for The Ancient One.
/// The controller holds two cards after the draw, so the discard is a choice;
/// the controller discards the MV-5 card. The reflexive mill count must equal
/// the discarded card's mana value (5), resolved AFTER the choice is answered.
///
/// DISCRIMINATION: if the reflexive does not fire across the interactive
/// discard the target player mills 0; if "its" binds to the wrong referent the
/// count differs from 5. Discarding the MV-5 card while a MV-0 card stays in
/// hand makes "wrong card discarded" and "reflexive dropped" both visible.
#[test]
fn the_ancient_one_interactive_discard_mills_discarded_card_mana_value() {
    let mut scenario = GameScenario::new();

    let source = scenario.add_creature(P0, "The Ancient One", 8, 8).id();

    // Two hand cards distinguish the discard choice. The MV-5 card is the one
    // the controller will discard; the MV-0 card is the decoy that stays in hand.
    let keep = scenario.add_card_to_hand(P0, "Keep MV0");
    let discard_target = scenario.add_card_to_hand(P0, "Discard MV5");
    // Library card the draw pulls in (gives the third hand card so the discard
    // is still interactive after the draw).
    scenario.with_library_top(P0, &["Drawn Card"]);

    let opp_lib: Vec<&str> = vec![
        "Opp Lib 0",
        "Opp Lib 1",
        "Opp Lib 2",
        "Opp Lib 3",
        "Opp Lib 4",
        "Opp Lib 5",
        "Opp Lib 6",
        "Opp Lib 7",
    ];
    scenario.with_library_top(P1, &opp_lib);

    let mut runner = scenario.build();
    set_mv(&mut runner, discard_target, 5);
    set_mv(&mut runner, keep, 0);
    let opp_lib_before = runner.state().players[P1.0 as usize].library.len();

    let def = parse_effect_chain(ANCIENT_BODY, AbilityKind::Spell);
    let ability = build_resolved_from_def(&def, source, P0);

    let mut events = Vec::new();
    resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("draw resolves; discard pauses for choice");

    assert!(
        matches!(runner.state().waiting_for, WaitingFor::DiscardChoice { .. }),
        "interactive discard must pause at DiscardChoice, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().players[P1.0 as usize].library.len(),
        opp_lib_before,
        "no mill may happen before the discard choice is answered"
    );

    runner
        .act(GameAction::SelectCards {
            cards: vec![discard_target],
        })
        .expect("discard choice resolves and the reflexive mill fires");
    let (prompts, _) = resolve_created_reflexive(&mut runner, TargetRef::Player(P1));
    assert_eq!(
        prompts, 1,
        "reach: the reflexive asked for its player target"
    );

    let opp_lib_after = runner.state().players[P1.0 as usize].library.len();
    let milled = opp_lib_before - opp_lib_after;
    assert_eq!(
        milled, 5,
        "target player must mill exactly the discarded card's mana value (5) \
         after the interactive discard choice, got {milled}"
    );
    assert_eq!(
        graveyard_len(&runner, P0),
        1,
        "the controller discarded exactly one card this way"
    );
}

/// Parse Silvan Reveler's real ETB trigger through the FULL production
/// pipeline (`parse_oracle_text`, not the bare-body `parse_effect_chain` the
/// Talion/Ancient One tests above use), so the trigger condition stamps the
/// exact `ParseContext.subject` a self-ETB creature trigger gets in production
/// (`extract_trigger_subject_for_context` on "this creature enters"). That
/// shape — a *typed*, non-`SelfRef` trigger subject — is exactly what exposed
/// the `TriggeringSource` misbinding on the bare "it" pronoun (issue #8122);
/// parsing only the effect body would default `ParseContext.subject` to `None`
/// and miss that failure mode entirely.
fn silvan_reveler_ability() -> engine::types::ability::AbilityDefinition {
    let types: Vec<String> = vec!["Creature".to_string()];
    let subtypes: Vec<String> = vec!["Elf".to_string(), "Citizen".to_string()];
    let parsed = parse_oracle_text(
        SILVAN_REVELER_ORACLE,
        "Silvan Reveler",
        &[],
        &types,
        &subtypes,
    );
    let trigger = parsed
        .triggers
        .into_iter()
        .next()
        .expect("Silvan Reveler's ETB trigger must parse");
    *trigger
        .execute
        .expect("the ETB trigger must carry a draw/discard/conditional-move effect chain")
}

/// CR 701.9a + CR 614.1d — Silvan Reveler (issue #8122), POSITIVE
/// case: the forced single discard is a land, so "If you discard a land card
/// this way, put it from your graveyard onto the battlefield tapped." must
/// move that exact card out of the graveyard and onto the battlefield tapped.
///
/// DISCRIMINATION: on revert of `strip_if_you_do_conditional`'s "if"-prefix
/// fix, the reflexive clause parses to no condition at all (the follow-up
/// `ChangeZone` becomes unconditional against `TargetFilter::TriggeringSource`
/// — Silvan Reveler itself, which is not in the graveyard), so the land never
/// leaves the graveyard and every assertion below flips. On revert of
/// `rebind_zone_changed_this_way_pronoun_to_moved_object` alone (condition
/// parses, pronoun rebind does not run), the gated `ChangeZone` still targets
/// `TriggeringSource` instead of the discarded land, producing the same
/// failure.
#[test]
fn silvan_reveler_discards_land_onto_battlefield_tapped() {
    let mut scenario = GameScenario::new();

    let source = scenario.add_creature(P0, "Silvan Reveler", 3, 2).id();
    // Empty hand pre-draw + a single library card: "draw a card" pulls it into
    // hand, "discard a card" then force-discards the ONLY hand card (no choice
    // prompt), mirroring the Talion's Messenger fixture above.
    let land = scenario.add_card_to_library_top(P0, "Forest");

    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&land)
        .unwrap()
        .card_types = CardType {
        supertypes: vec![],
        core_types: vec![CoreType::Land],
        subtypes: vec!["Forest".to_string()],
    };

    let def = silvan_reveler_ability();
    let ability = build_resolved_from_def(&def, source, P0);

    assert_eq!(
        runner.state().objects[&land].zone,
        Zone::Library,
        "the land starts on top of the library, pre-draw"
    );

    let mut events = Vec::new();
    resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("draw→discard→reflexive land-to-battlefield chain resolves");

    assert_eq!(
        runner.state().objects[&land].zone,
        Zone::Battlefield,
        "the land discarded this way must be put onto the battlefield, not \
         left in the graveyard"
    );
    assert!(
        runner.state().objects[&land].tapped,
        "Silvan Reveler puts the discarded land onto the battlefield TAPPED"
    );
    assert!(
        !runner.state().players[P0.0 as usize]
            .graveyard
            .iter()
            .any(|&id| id == land),
        "the land must have LEFT the graveyard"
    );
}

/// CR 701.9a — Silvan Reveler (issue #8122), NEGATIVE control: the
/// forced single discard is a NONLAND card, so the "if you discard a land card
/// this way" gate must stay false and the card must remain in the graveyard —
/// it must NOT be moved to the battlefield. Pairs with the positive test above
/// to pin that the battlefield move is gated on the discarded card's type, not
/// unconditional (which is exactly the pre-fix "if"-prefix-swallowed / wrong-
/// pronoun-target failure mode that this issue reports).
#[test]
fn silvan_reveler_discards_nonland_stays_in_graveyard() {
    let mut scenario = GameScenario::new();

    let source = scenario.add_creature(P0, "Silvan Reveler", 3, 2).id();
    let nonland = scenario.add_card_to_library_top(P0, "Elvish Scout");

    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&nonland)
        .unwrap()
        .card_types = CardType {
        supertypes: vec![],
        core_types: vec![CoreType::Creature],
        subtypes: vec!["Elf".to_string()],
    };

    let def = silvan_reveler_ability();
    let ability = build_resolved_from_def(&def, source, P0);

    let mut events = Vec::new();
    resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("draw→discard chain resolves even when the gate stays false");

    assert_eq!(
        runner.state().objects[&nonland].zone,
        Zone::Graveyard,
        "a discarded NONLAND card must stay in the graveyard — the battlefield \
         move is gated on the discarded card being a land"
    );
    assert!(
        runner.state().players[P0.0 as usize]
            .graveyard
            .iter()
            .any(|&id| id == nonland),
        "the nonland card must remain in the graveyard"
    );
    assert!(
        !runner.state().objects[&nonland].tapped,
        "a card sitting in the graveyard is never tapped"
    );
}

fn life(runner: &GameRunner, p: PlayerId) -> i32 {
    runner.state().players[p.0 as usize].life
}

const CRAGGANWICK_ORACLE: &str = "When this creature enters, discard a card at random. If you discard a creature card this way, this creature deals damage equal to that card's power to target player or planeswalker.";

/// Parse Cragganwick Cremator's real ETB trigger through the FULL production
/// pipeline (`parse_oracle_text`), mirroring `silvan_reveler_ability()` above.
/// A bare-body `parse_effect_chain` call does NOT reproduce the bug/fix
/// distinction here: the "target player or planeswalker" declaration is
/// collapsed onto `TargetFilter::ParentTarget` by a stage that, on the bare
/// `parse_effect_chain` path, runs AFTER `rebind_zone_changed_this_way_pronoun_to_moved_object`
/// — so a bare-body probe never observes the field as `ParentTarget` at the
/// moment the rebind pass runs, and the test would pass identically whether
/// the rebind is narrow or blanket. The full trigger-lowering pipeline used in
/// production performs that collapse BEFORE the rebind runs, which is exactly
/// what the regression is about — so the test must use the same pipeline.
fn cragganwick_cremator_ability() -> engine::types::ability::AbilityDefinition {
    let types: Vec<String> = vec!["Creature".to_string()];
    let subtypes: Vec<String> = vec!["Giant".to_string(), "Shaman".to_string()];
    let parsed = parse_oracle_text(
        CRAGGANWICK_ORACLE,
        "Cragganwick Cremator",
        &[],
        &types,
        &subtypes,
    );
    let trigger = parsed
        .triggers
        .into_iter()
        .next()
        .expect("Cragganwick Cremator's ETB trigger must parse");
    *trigger
        .execute
        .expect("the ETB trigger must carry a discard/reflexive-damage effect chain")
}

/// CR 603.12 + CR 701.9a + CR 601.2c — Cragganwick Cremator (PR #8250 review,
/// negative space of the Silvan Reveler rebind): "When this creature enters,
/// discard a card at random. If you discard a creature card this way, this
/// creature deals damage equal to that card's power to target player or
/// planeswalker." CR 601.2c requires "target player or planeswalker" to be
/// chosen when the triggered ability is put on the stack — BEFORE the discard
/// (and therefore the reflexive condition) has happened.
///
/// DISCRIMINATION: a blanket `each_target_filter_mut` walk (the pre-#8250-fix
/// shape) rewrites `DealDamage.target` from `ParentTarget` (the declared
/// "target player or planeswalker", CR 601.2c — resolved from the whole
/// ability's chosen targets when it goes on the stack) to
/// `TargetFilter::LastZoneChanged` (the discarded creature). The first
/// assertion below pins the AST field directly: on a revert to the blanket
/// walk it reads `LastZoneChanged` instead of `ParentTarget` and fails
/// immediately. (Verified locally: reinstating the blanket walk flips this
/// assertion.) The runtime resolution afterward is an additional sanity check
/// that a supplied target actually receives the damage.
#[test]
fn cragganwick_cremator_damages_targeted_player_not_discarded_card() {
    let mut scenario = GameScenario::new();

    let source = scenario.add_creature(P0, "Cragganwick Cremator", 5, 4).id();
    // The only hand card: a 4-power creature, so "discard a card at random"
    // force-discards it inline (no interactive choice, mirroring the
    // Talion's Messenger / Silvan Reveler single-hand-card fixtures above).
    scenario.add_creature_to_hand(P0, "Doomed Creature", 4, 4);

    let mut runner = scenario.build();

    let def = cragganwick_cremator_ability();

    // Parse-level check — the actual discriminating assertion, pinning the
    // exact field the #8250 review flagged.
    let reflexive_damage = def
        .sub_ability
        .as_deref()
        .expect("the reflexive damage sub-ability must exist");
    assert!(
        matches!(
            reflexive_damage.condition,
            Some(AbilityCondition::ZoneChangedThisWay {
                destination: None,
                ..
            })
        ),
        "the reflexive 'if you discard a creature card this way' gate must be present, got {:?}",
        reflexive_damage.condition
    );
    match reflexive_damage.effect.as_ref() {
        Effect::DealDamage { target, .. } => assert_eq!(
            *target,
            TargetFilter::ParentTarget,
            "Cragganwick Cremator's damage recipient ('target player or \
             planeswalker') must remain the ability's own declared target — \
             not be redirected to the discarded card (LastZoneChanged)"
        ),
        other => panic!("expected a DealDamage reflexive rider, got {other:?}"),
    }

    // End-to-end sanity check: once a target is supplied, the damage lands
    // there (confirming `ParentTarget` resolves through `ability.targets` as
    // expected, and is not incidentally short-circuited elsewhere).
    let ability = build_resolved_from_def(&def, source, P0);
    let ability = ResolvedAbility {
        targets: vec![TargetRef::Player(P1)],
        ..ability
    };

    let life_before = life(&runner, P1);
    let mut events = Vec::new();
    resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("discard→reflexive damage chain resolves");

    assert_eq!(
        life(&runner, P1) - life_before,
        -4,
        "damage must hit the TARGETED player (losing 4 life, equal to the \
         discarded creature's power) — not be redirected to the discarded \
         card itself"
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].graveyard.len(),
        1,
        "exactly one card was discarded this way"
    );
}

const NARSET_ORACLE: &str = "+1: You gain 2 life. Add {U}, {R}, or {W}. Spend this mana only to cast a noncreature spell.\n\u{2212}2: Draw a card, then you may discard a card. When you discard a nonland card this way, Narset deals damage equal to that card's mana value to target creature or planeswalker.\n\u{2212}6: You get an emblem with \"Whenever you cast a noncreature spell, this emblem deals 2 damage to any target.\"";

/// Parse Narset of the Ancient Way's real loyalty abilities through the FULL
/// production pipeline and return the -2 ability (index 1 of 3), for the same
/// reason `cragganwick_cremator_ability()` above uses the full pipeline rather
/// than a bare `parse_effect_chain` body.
fn narset_minus_two_ability() -> engine::types::ability::AbilityDefinition {
    let types: Vec<String> = vec!["Planeswalker".to_string()];
    let subtypes: Vec<String> = vec!["Narset".to_string()];
    let parsed = parse_oracle_text(
        NARSET_ORACLE,
        "Narset of the Ancient Way",
        &[],
        &types,
        &subtypes,
    );
    let mut abilities = parsed.abilities.into_iter();
    let minus_two = abilities
        .nth(1)
        .expect("Narset must parse three loyalty abilities; the -2 is the second");
    assert!(
        matches!(
            *minus_two.effect,
            engine::types::ability::Effect::Draw { .. }
        ),
        "the -2 ability must be the 'draw a card, then discard' loyalty ability, got {:?}",
        minus_two.effect
    );
    minus_two
}

/// CR 603.12 + CR 701.9a: the full printed Narset −2 keeps its independently
/// announced target on the reflexive trigger. The #8250 recipient-rebind
/// regression stays pinned on its supported "If" sibling,
/// `cragganwick_cremator_damages_targeted_player_not_discarded_card`.
#[test]
fn narset_printed_minus_two_reflexive_keeps_its_declared_target() {
    let def = narset_minus_two_ability();
    let reflexive = def
        .sub_ability
        .as_deref()
        .and_then(|discard| discard.sub_ability.as_deref())
        .expect("the reflexive clause must exist under Draw -> Discard");
    assert!(
        matches!(
            reflexive.effect.as_ref(),
            Effect::DealDamage {
                target: TargetFilter::Or { filters },
                damage_source: None,
                ..
            } if filters.len() == 2
        ),
        "got {:?}",
        reflexive.effect
    );
}

/// Murder, verbatim from Scryfall.
const MURDER_ORACLE: &str = "Destroy target creature.";

/// Library of Leng, verbatim from Scryfall.
const LIBRARY_OF_LENG_ORACLE: &str = "You have no maximum hand size.\n\
If an effect causes you to discard a card, discard it, but you may put it on top of your library instead of into your graveyard.";

/// Courser of Kruphix, verbatim from Scryfall.
const COURSER_OF_KRUPHIX_ORACLE: &str = "Play with the top card of your library revealed.\n\
You may play lands from the top of your library.\n\
Landfall — Whenever a land you control enters, you gain 1 life.";

/// Chandra, Torch of Defiance, verbatim from Scryfall.
const CHANDRA_TORCH_OF_DEFIANCE_ORACLE: &str = "+1: Exile the top card of your library. You may cast that card. If you don't, Chandra deals 2 damage to each opponent.\n\
+1: Add {R}{R}.\n\
\u{2212}3: Chandra deals 4 damage to target creature.\n\
\u{2212}7: You get an emblem with \"Whenever you cast a spell, this emblem deals 5 damage to any target.\"";

struct NarsetFixture {
    runner: GameRunner,
    narset: ObjectId,
    murder: ObjectId,
    forest: ObjectId,
    baloth: ObjectId,
    chandra: ObjectId,
}

#[derive(Debug, Default)]
struct NarsetDrive {
    discard_choices: usize,
    replacement_prompts: usize,
    target_prompts: usize,
    reflexive_on_stack: usize,
    offered_targets: Vec<TargetRef>,
    damage_events: Vec<(ObjectId, TargetRef, u32)>,
}

fn build_narset_fixture(with_library_of_leng: bool) -> NarsetFixture {
    build_narset_fixture_with_options(with_library_of_leng, false, false)
}

fn build_narset_fixture_with_courser(
    with_library_of_leng: bool,
    with_courser: bool,
) -> NarsetFixture {
    build_narset_fixture_with_options(with_library_of_leng, with_courser, false)
}

fn build_narset_forced_discard_fixture() -> NarsetFixture {
    build_narset_fixture_with_options(true, true, true)
}

fn build_narset_fixture_with_options(
    with_library_of_leng: bool,
    with_courser: bool,
    forced_single_discard: bool,
) -> NarsetFixture {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    // P0 controls printed Narset of the Ancient Way (MV 4 != Murder's MV 3, loyalty 4).
    let narset = scenario
        .add_planeswalker_from_oracle(P0, "Narset of the Ancient Way", "Narset", 4, NARSET_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![
                ManaCostShard::Blue,
                ManaCostShard::Red,
                ManaCostShard::White,
            ],
            generic: 1,
        })
        .id();

    if with_library_of_leng {
        scenario.add_artifact_from_oracle(P0, "Library of Leng", LIBRARY_OF_LENG_ORACLE);
    }
    if with_courser {
        scenario.add_creature_from_oracle(
            P0,
            "Courser of Kruphix",
            2,
            4,
            COURSER_OF_KRUPHIX_ORACLE,
        );
    }

    // Standard fixture: P0 holds Murder (MV 3) + Forest, with Plains on top of
    // library so after drawing P0 holds 3 cards (>= 2) and routes through
    // interactive DiscardChoice. Forced-discard fixture: P0 starts empty-handed
    // and draws Murder, so accepting the optional discard takes the forced
    // Standard batch path at the replacement prompt.
    let (murder, forest) = if forced_single_discard {
        let forest = scenario.add_land_to_library_top(P0, "Forest").id();
        let murder = scenario
            .add_spell_to_library_top(P0, "Murder", true)
            .from_oracle_text(MURDER_ORACLE)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Black, ManaCostShard::Black],
                generic: 1,
            })
            .id();
        (murder, forest)
    } else {
        let murder = scenario
            .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER_ORACLE)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Black, ManaCostShard::Black],
                generic: 1,
            })
            .id();
        let forest = scenario.add_land_to_hand(P0, "Forest").id();
        scenario.add_land_to_library_top(P0, "Plains");
        (murder, forest)
    };

    // P1 controls printed Rumbling Baloth (4/4) and Chandra, Torch of Defiance (loyalty 4).
    let baloth = scenario
        .add_creature(P1, "Rumbling Baloth", 4, 4)
        .with_subtypes(vec!["Beast"])
        .id();
    let chandra = scenario
        .add_planeswalker_from_oracle(
            P1,
            "Chandra, Torch of Defiance",
            "Chandra",
            4,
            CHANDRA_TORCH_OF_DEFIANCE_ORACLE,
        )
        .id();

    NarsetFixture {
        runner: scenario.build(),
        narset,
        murder,
        forest,
        baloth,
        chandra,
    }
}

fn drive_narset_minus_two(
    fx: &mut NarsetFixture,
    discard_card: Option<ObjectId>,
    apply_leng_replacement: Option<bool>,
    chosen_target: Option<TargetRef>,
) -> NarsetDrive {
    let mut out = NarsetDrive::default();
    let mut seen_reflexives = HashSet::new();

    let record_events = |out: &mut NarsetDrive, events: &[GameEvent]| {
        for event in events {
            if let GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                ..
            } = event
            {
                out.damage_events
                    .push((*source_id, target.clone(), *amount));
            }
        }
    };

    let res = fx
        .runner
        .act(GameAction::ActivateAbility {
            source_id: fx.narset,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Narset -2");
    record_events(&mut out, &res.events);

    for _ in 0..40 {
        for entry in &fx.runner.state().stack {
            if matches!(
                entry.kind,
                StackEntryKind::TriggeredAbility { source_id, .. } if source_id == fx.narset
            ) && seen_reflexives.insert(entry.id)
            {
                out.reflexive_on_stack += 1;
            }
        }

        match fx.runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { .. } => {
                let res = fx
                    .runner
                    .act(GameAction::DecideOptionalEffect {
                        accept: discard_card.is_some(),
                    })
                    .expect("decide optional discard");
                record_events(&mut out, &res.events);
            }
            WaitingFor::DiscardChoice { cards, .. } => {
                let card = discard_card.expect("DiscardChoice should open only when discarding");
                assert!(
                    cards.contains(&card),
                    "expected discard card {card:?} in offered hand {cards:?}"
                );
                out.discard_choices += 1;
                let res = fx
                    .runner
                    .act(GameAction::SelectCards { cards: vec![card] })
                    .expect("discard chosen card");
                record_events(&mut out, &res.events);
            }
            WaitingFor::ReplacementChoice { candidates, .. } => {
                let apply = apply_leng_replacement
                    .expect("unexpected ReplacementChoice without Library of Leng policy");
                out.replacement_prompts += 1;
                let index = candidates
                    .iter()
                    .position(|candidate| (candidate.description == "Decline") != apply)
                    .expect("matching replacement candidate");
                let res = fx
                    .runner
                    .act(GameAction::ChooseReplacement { index })
                    .expect("choose Library of Leng replacement");
                record_events(&mut out, &res.events);
            }
            WaitingFor::TriggerTargetSelection { target_slots, .. } => {
                assert_eq!(target_slots.len(), 1);
                out.target_prompts += 1;
                out.offered_targets = target_slots[0].legal_targets.clone();
                let target = chosen_target
                    .clone()
                    .expect("unexpected reflexive TriggerTargetSelection");
                assert!(
                    out.offered_targets.contains(&target),
                    "chosen target {target:?} must be legal in {:?}",
                    out.offered_targets
                );
                let res = fx
                    .runner
                    .act(GameAction::ChooseTarget {
                        target: Some(target),
                    })
                    .expect("choose Narset reflexive target");
                record_events(&mut out, &res.events);
            }
            WaitingFor::Priority { .. } if fx.runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                let res = fx
                    .runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority");
                record_events(&mut out, &res.events);
            }
            other => panic!("unexpected waiting state while resolving Narset -2: {other:?}"),
        }
    }

    assert!(fx.runner.state().stack.is_empty());
    assert!(matches!(
        fx.runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    out
}

/// CR 115.1d + CR 603.12 + CR 603.3d: Printed Narset of the Ancient Way −2
/// activated through the real pipeline prompts for "target creature or
/// planeswalker" after discarding Murder (MV 3 != Narset MV 4), offers both
/// opponent's Rumbling Baloth (4/4) and Chandra, Torch of Defiance (loyalty 4),
/// and deals 3 damage from Narset to whichever recipient is chosen.
#[test]
fn narset_minus_two_public_nonland_discard_prompts_creature_or_planeswalker_and_deals_mv_damage() {
    // Run 1: choose opponent's Rumbling Baloth (4/4 creature).
    let mut fx_creature = build_narset_fixture(false);
    let murder_c = fx_creature.murder;
    let baloth_c = fx_creature.baloth;
    let chandra_c = fx_creature.chandra;
    let out_c = drive_narset_minus_two(
        &mut fx_creature,
        Some(murder_c),
        None,
        Some(TargetRef::Object(baloth_c)),
    );
    assert_eq!(out_c.discard_choices, 1);
    assert_eq!(out_c.reflexive_on_stack, 1);
    assert_eq!(out_c.target_prompts, 1);
    assert!(
        out_c.offered_targets.contains(&TargetRef::Object(baloth_c))
            && out_c
                .offered_targets
                .contains(&TargetRef::Object(chandra_c)),
        "CR 115.1d: Narset -2 reflexive must offer both creature and planeswalker targets: {:?}",
        out_c.offered_targets
    );
    assert!(
        out_c.damage_events.iter().any(|(src, tgt, amt)| {
            *src == fx_creature.narset && *tgt == TargetRef::Object(baloth_c) && *amt == 3
        }),
        "Narset must deal 3 damage (Murder's MV) to Rumbling Baloth; got {:?}",
        out_c.damage_events
    );
    assert_eq!(
        fx_creature.runner.state().objects[&baloth_c].zone,
        Zone::Battlefield
    );
    assert_eq!(
        fx_creature.runner.state().objects[&baloth_c].damage_marked(Reader::Outside),
        3
    );
    assert_eq!(
        fx_creature.runner.state().objects[&chandra_c].loyalty(Reader::Outside),
        Some(4)
    );
    assert_eq!(
        fx_creature.runner.state().objects[&fx_creature.narset].loyalty(Reader::Outside),
        Some(2)
    );

    // Run 2: choose opponent's Chandra, Torch of Defiance (loyalty 4 planeswalker).
    let mut fx_pw = build_narset_fixture(false);
    let murder_p = fx_pw.murder;
    let baloth_p = fx_pw.baloth;
    let chandra_p = fx_pw.chandra;
    let out_p = drive_narset_minus_two(
        &mut fx_pw,
        Some(murder_p),
        None,
        Some(TargetRef::Object(chandra_p)),
    );
    assert_eq!(out_p.discard_choices, 1);
    assert_eq!(out_p.reflexive_on_stack, 1);
    assert_eq!(out_p.target_prompts, 1);
    assert!(
        out_p.offered_targets.contains(&TargetRef::Object(baloth_p))
            && out_p
                .offered_targets
                .contains(&TargetRef::Object(chandra_p)),
        "CR 115.1d: Narset -2 reflexive must offer both creature and planeswalker targets: {:?}",
        out_p.offered_targets
    );
    assert!(
        out_p.damage_events.iter().any(|(src, tgt, amt)| {
            *src == fx_pw.narset && *tgt == TargetRef::Object(chandra_p) && *amt == 3
        }),
        "Narset must deal 3 damage (Murder's MV) to Chandra; got {:?}",
        out_p.damage_events
    );
    assert_eq!(
        fx_pw.runner.state().objects[&chandra_p].zone,
        Zone::Battlefield
    );
    assert_eq!(
        fx_pw.runner.state().objects[&chandra_p].loyalty(Reader::Outside),
        Some(1)
    );
    assert_eq!(
        fx_pw.runner.state().objects[&baloth_p].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(
        fx_pw.runner.state().objects[&fx_pw.narset].loyalty(Reader::Outside),
        Some(2)
    );
}

/// CR 701.9c + CR 603.12: Discarding Murder to the top of the hidden library
/// via Library of Leng leaves its characteristics undefined, so Narset −2's
/// "When you discard a nonland card this way" reflexive does NOT trigger.
#[test]
fn narset_minus_two_hidden_library_of_leng_murder_creates_no_reflexive_trigger() {
    let mut fx = build_narset_fixture(true);
    let murder = fx.murder;
    let baloth = fx.baloth;
    let chandra = fx.chandra;

    let out = drive_narset_minus_two(&mut fx, Some(murder), Some(true), None);
    assert_eq!(out.discard_choices, 1, "reach guard: DiscardChoice opened");
    assert_eq!(
        out.replacement_prompts, 1,
        "reach guard: Library of Leng replacement opened"
    );
    assert_eq!(
        fx.runner.state().objects[&murder].zone,
        Zone::Library,
        "reach guard: Murder moved to hidden library"
    );
    assert_eq!(out.reflexive_on_stack, 0);
    assert_eq!(out.target_prompts, 0);
    assert!(out.damage_events.is_empty());
    assert_eq!(
        fx.runner.state().objects[&baloth].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(
        fx.runner.state().objects[&chandra].loyalty(Reader::Outside),
        Some(4)
    );
}

/// CR 701.9c + CR 401.5 + CR 603.12: Library of Leng puts Murder on top of P0's
/// library while Courser of Kruphix keeps that top card revealed, so Murder's
/// characteristics are defined. The gate recognizes the nonland discard and the
/// reflexive damage amount reads Murder's mana value (3) from the same settled
/// discard record, dealing 3 damage from Narset to Rumbling Baloth.
#[test]
fn narset_minus_two_revealed_library_of_leng_murder_deals_mv_damage() {
    let mut fx = build_narset_fixture_with_courser(true, true);
    let murder = fx.murder;
    let baloth = fx.baloth;

    let out = drive_narset_minus_two(
        &mut fx,
        Some(murder),
        Some(true),
        Some(TargetRef::Object(baloth)),
    );
    assert_eq!(out.discard_choices, 1, "reach guard: DiscardChoice opened");
    assert_eq!(
        out.replacement_prompts, 1,
        "reach guard: Library of Leng replacement opened"
    );
    assert_eq!(
        fx.runner.state().objects[&murder].zone,
        Zone::Library,
        "reach guard: Murder moved to the library"
    );
    assert_eq!(
        fx.runner.state().players[0].library.front().copied(),
        Some(murder),
        "reach guard: Murder is the revealed top card"
    );
    assert_eq!(out.reflexive_on_stack, 1);
    assert_eq!(out.target_prompts, 1);
    assert!(
        out.damage_events.iter().any(|(src, tgt, amt)| {
            *src == fx.narset && *tgt == TargetRef::Object(baloth) && *amt == 3
        }),
        "Narset must deal 3 damage (revealed Murder's MV) to Rumbling Baloth; got {:?}",
        out.damage_events
    );
    assert_eq!(
        fx.runner.state().objects[&baloth].damage_marked(Reader::Outside),
        3
    );
}

/// CR 701.9c + CR 401.5 + CR 603.12: starting empty-handed, Narset −2 draws
/// Murder and accepting the optional discard makes it the sole card in hand, so
/// the forced Standard discard batch reaches Library of Leng's replacement.
/// Courser of Kruphix reveals Murder on top of the library; the shared settled
/// receipt binds it for the reflexive's mana-value read, dealing 3 damage.
#[test]
fn narset_minus_two_forced_revealed_library_of_leng_murder_deals_mv_damage() {
    let mut fx = build_narset_forced_discard_fixture();
    let murder = fx.murder;
    let baloth = fx.baloth;

    let out = drive_narset_minus_two(
        &mut fx,
        Some(murder),
        Some(true),
        Some(TargetRef::Object(baloth)),
    );
    assert_eq!(
        out.discard_choices, 0,
        "reach guard: sole card in hand takes the forced discard path, not DiscardChoice"
    );
    assert_eq!(
        out.replacement_prompts, 1,
        "reach guard: Library of Leng replacement opened"
    );
    assert_eq!(
        fx.runner.state().objects[&murder].zone,
        Zone::Library,
        "reach guard: Murder moved to the library"
    );
    assert_eq!(
        fx.runner.state().players[0].library.front().copied(),
        Some(murder),
        "reach guard: Murder is the revealed top card"
    );
    assert_eq!(out.reflexive_on_stack, 1);
    assert_eq!(out.target_prompts, 1);
    assert!(
        out.damage_events.iter().any(|(src, tgt, amt)| {
            *src == fx.narset && *tgt == TargetRef::Object(baloth) && *amt == 3
        }),
        "Narset must deal 3 damage (revealed Murder's MV) to Rumbling Baloth; got {:?}",
        out.damage_events
    );
    assert_eq!(
        fx.runner.state().objects[&baloth].damage_marked(Reader::Outside),
        3
    );
}

/// Paired positive control for Library of Leng on Narset −2: declining Library
/// of Leng sends Murder publicly to the graveyard, triggering the reflexive and
/// dealing 3 damage.
#[test]
fn narset_minus_two_declined_library_of_leng_murder_still_triggers_reflexive() {
    let mut fx = build_narset_fixture(true);
    let murder = fx.murder;
    let baloth = fx.baloth;

    let out = drive_narset_minus_two(
        &mut fx,
        Some(murder),
        Some(false),
        Some(TargetRef::Object(baloth)),
    );
    assert_eq!(out.discard_choices, 1);
    assert_eq!(out.replacement_prompts, 1);
    assert_eq!(fx.runner.state().objects[&murder].zone, Zone::Graveyard);
    assert_eq!(out.reflexive_on_stack, 1);
    assert_eq!(out.target_prompts, 1);
    assert!(out.damage_events.iter().any(|(src, tgt, amt)| {
        *src == fx.narset && *tgt == TargetRef::Object(baloth) && *amt == 3
    }));
    assert_eq!(
        fx.runner.state().objects[&baloth].damage_marked(Reader::Outside),
        3
    );
}

/// CR 603.12 + CR 608.2c: Discarding a public land (Forest) or declining the
/// optional discard creates no reflexive trigger and prompts no targets.
#[test]
fn narset_minus_two_land_discard_and_declined_discard_create_no_reflexive_trigger() {
    // Public land discard.
    let mut fx_land = build_narset_fixture(false);
    let forest = fx_land.forest;
    let baloth_l = fx_land.baloth;
    let chandra_l = fx_land.chandra;
    let out_land = drive_narset_minus_two(&mut fx_land, Some(forest), None, None);
    assert_eq!(out_land.discard_choices, 1);
    assert_eq!(
        fx_land.runner.state().objects[&forest].zone,
        Zone::Graveyard
    );
    assert_eq!(out_land.reflexive_on_stack, 0);
    assert_eq!(out_land.target_prompts, 0);
    assert!(out_land.damage_events.is_empty());
    assert_eq!(
        fx_land.runner.state().objects[&baloth_l].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(
        fx_land.runner.state().objects[&chandra_l].loyalty(Reader::Outside),
        Some(4)
    );

    // Declined optional discard.
    let mut fx_decline = build_narset_fixture(false);
    let baloth_d = fx_decline.baloth;
    let chandra_d = fx_decline.chandra;
    let out_decline = drive_narset_minus_two(&mut fx_decline, None, None, None);
    assert_eq!(out_decline.discard_choices, 0);
    assert_eq!(out_decline.reflexive_on_stack, 0);
    assert_eq!(out_decline.target_prompts, 0);
    assert!(out_decline.damage_events.is_empty());
    assert_eq!(
        fx_decline.runner.state().objects[&baloth_d].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(
        fx_decline.runner.state().objects[&chandra_d].loyalty(Reader::Outside),
        Some(4)
    );
}

/// CR 701.9c + CR 608.2c: Public Strongarm Tactics + Library of Leng fixture.
/// P0 casts Strongarm Tactics with a two-card hand (Grizzly Bears + Forest), so
/// the one-card discard is an interactive choice and accepting Library of Leng
/// moves Grizzly Bears to the unrevealed library top. P1 is empty-handed.
fn cast_strongarm_with_library_of_leng(apply_leng: bool) -> (GameRunner, ObjectId, ObjectId) {
    let db = crate::support::shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Library of Leng", Zone::Battlefield, db);
    let strongarm = scenario.add_real_card(P0, "Strongarm Tactics", Zone::Hand, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        [
            ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ]
        .into_iter()
        .collect(),
    );

    let mut runner = scenario.build();
    drop(runner.cast(strongarm).commit());

    let mut saw_discard_choice = false;
    let mut saw_library_replacement = false;
    for _ in 0..80 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DiscardChoice { player, cards, .. } => {
                assert_eq!(player, P0, "P0 is the only player with cards to discard");
                assert!(
                    cards.contains(&bears),
                    "reach guard: Grizzly Bears must be in P0's two-card discard pool: {cards:?}"
                );
                runner
                    .act(GameAction::SelectCards { cards: vec![bears] })
                    .expect("P0 discards Grizzly Bears");
                saw_discard_choice = true;
            }
            WaitingFor::ReplacementChoice { candidates, .. } => {
                let index = candidates
                    .iter()
                    .position(|candidate| (candidate.description == "Decline") != apply_leng)
                    .unwrap_or_else(|| {
                        panic!(
                            "Library of Leng must offer both polarities, got {:?}",
                            candidates
                                .iter()
                                .map(|candidate| candidate.description.clone())
                                .collect::<Vec<_>>()
                        )
                    });
                runner
                    .act(GameAction::ChooseReplacement { index })
                    .expect("answer Library of Leng");
                saw_library_replacement = true;
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => {
                panic!("unexpected waiting state while resolving Strongarm Tactics: {other:?}")
            }
        }
    }
    assert!(
        saw_discard_choice,
        "reach guard: interactive discard opened"
    );
    assert!(
        saw_library_replacement,
        "reach guard: Library of Leng replacement opened"
    );
    (runner, bears, strongarm)
}

/// CR 701.9c + CR 608.2c: Strongarm Tactics's "didn't discard a creature card
/// this way" gate cannot read the creature type of a Grizzly Bears that
/// Library of Leng puts onto the unrevealed library top - its characteristics
/// are undefined - so P0 loses 4 life.
#[test]
fn strongarm_tactics_hidden_library_of_leng_discard_loses_four_life() {
    let (runner, bears, strongarm) = cast_strongarm_with_library_of_leng(true);
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Library,
        "reach guard: Grizzly Bears moved from hand to the hidden library"
    );
    assert_eq!(
        runner.state().players[0].library.front().copied(),
        Some(bears),
        "reach guard: Library of Leng put Grizzly Bears on top"
    );
    assert_eq!(
        runner.state().objects[&strongarm].zone,
        Zone::Graveyard,
        "reach guard: Strongarm Tactics finished resolving"
    );
    assert_eq!(
        life_total(&runner, P0),
        16,
        "an unrevealed hidden discard is not a creature card for \"this way\""
    );
    assert_eq!(
        life_total(&runner, P1),
        16,
        "empty-handed P1 also failed to discard a creature card"
    );
}

/// Paired positive control: declining Library of Leng puts Grizzly Bears
/// publicly into the graveyard, so P0 did discard a creature card this way and
/// avoids Strongarm Tactics's 4-life loss while empty-handed P1 still loses 4.
#[test]
fn strongarm_tactics_public_creature_discard_avoids_four_life_loss() {
    let (runner, bears, _strongarm) = cast_strongarm_with_library_of_leng(false);
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Graveyard,
        "reach guard: Grizzly Bears was publicly discarded to the graveyard"
    );
    assert_eq!(
        life_total(&runner, P0),
        20,
        "a publicly discarded creature card satisfies the gate"
    );
    assert_eq!(
        life_total(&runner, P1),
        16,
        "empty-handed P1 still failed to discard a creature card"
    );
}

/// CR 608.2c + CR 608.2f + CR 101.4: both players answer Strongarm Tactics's
/// discard across the interactive pause and each reader sees only its own
/// public discard. P0 discards a Grizzly Bears (creature) and P1 discards a
/// Forest (noncreature), so P1 loses 4 life while P0 does not. P0 answers
/// first, so a settlement that kept only the latest seat's result would leave
/// P0 with no creature discard and cost P0 4 life.
#[test]
fn strongarm_tactics_two_player_pause_keeps_both_seats_discards_for_their_own_readers() {
    let db = crate::support::shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let strongarm = scenario.add_real_card(P0, "Strongarm Tactics", Zone::Hand, db);
    let p0_bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let p0_forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    let p1_bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Hand, db);
    let p1_forest = scenario.add_real_card(P1, "Forest", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        [
            ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ]
        .into_iter()
        .collect(),
    );

    let mut runner = scenario.build();
    drop(runner.cast(strongarm).commit());

    let mut p0_discard_prompts = 0;
    let mut p1_discard_prompts = 0;
    for _ in 0..80 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DiscardChoice { player, cards, .. } => {
                let choose = if player == P0 {
                    assert!(
                        cards.contains(&p0_bears) && cards.contains(&p0_forest),
                        "reach guard: P0's discard pool holds both cards: {cards:?}"
                    );
                    p0_discard_prompts += 1;
                    p0_bears
                } else {
                    assert_eq!(player, P1, "only P0 and P1 take part: {player:?}");
                    assert!(
                        cards.contains(&p1_bears) && cards.contains(&p1_forest),
                        "reach guard: P1's discard pool holds both cards: {cards:?}"
                    );
                    p1_discard_prompts += 1;
                    p1_forest
                };
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![choose],
                    })
                    .expect("answer the player's discard choice");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => {
                panic!("unexpected waiting state while resolving Strongarm Tactics: {other:?}")
            }
        }
    }

    assert_eq!(
        p0_discard_prompts, 1,
        "reach guard: P0 answered a discard pause"
    );
    assert_eq!(
        p1_discard_prompts, 1,
        "reach guard: P1 answered a discard pause"
    );
    assert_eq!(
        runner.state().objects[&p0_bears].zone,
        Zone::Graveyard,
        "P0 publicly discarded the Grizzly Bears"
    );
    assert_eq!(runner.state().objects[&p0_forest].zone, Zone::Hand);
    assert_eq!(
        runner.state().objects[&p1_forest].zone,
        Zone::Graveyard,
        "P1 publicly discarded the Forest, not the creature"
    );
    assert_eq!(runner.state().objects[&p1_bears].zone, Zone::Hand);
    assert_eq!(
        life_total(&runner, P0),
        20,
        "P0's earlier creature discard survives the pause, so P0 avoids the 4-life loss"
    );
    assert_eq!(
        life_total(&runner, P1),
        16,
        "P1's own discard was a noncreature card, so P1 loses 4 life"
    );
}
