//! Druidic Satchel — "{2}, {T}: Reveal the top card of your library. If it's a
//! creature card, create a 1/1 green Saproling creature token. If it's a land
//! card, put that card onto the battlefield under your control. If it's a
//! noncreature, nonland card, you gain 2 life." (CR 608.2c + CR 701.20a +
//! CR 111.3).
//!
//! F9 move-referent card: the land branch must move the revealed card itself
//! (`ParentTarget`) onto the battlefield under the controller, while the
//! creature branch mints a token and leaves the revealed card in the library.
//! The three type gates are mutually exclusive, so each branch test is the
//! other's hostile fixture (a type-flip reroutes).
//!
//! Parser gap (pre-existing, out of scope for this measurement phase): the
//! third branch's compound "noncreature, nonland" gate does not parse
//! (`unrecognized_clause_head`), and the chain walker skips the unimplemented
//! tail node silently (no resolver warning, no telemetry). The SHAPE test
//! pins that marker and the spell-path test pins the degradation (no life
//! gain + empty telemetry); if the parser ever learns the gate, both fail
//! together and must be updated as one.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::ability::{AbilityCondition, AbilityKind, ControllerRef, Effect, TargetFilter};
use engine::types::card_type::CoreType;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const SATCHEL: &str = "{2}, {T}: Reveal the top card of your library. If it's a creature card, create a 1/1 green Saproling creature token. If it's a land card, put that card onto the battlefield under your control. If it's a noncreature, nonland card, you gain 2 life.";

fn pool(count: usize) -> Vec<ManaUnit> {
    vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); count]
}

fn setup(top_name: &str) -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_artifact_from_oracle(P0, "Druidic Satchel", SATCHEL)
        .id();
    scenario.with_mana_pool(P0, pool(2));
    for i in 0..5 {
        scenario.add_card_to_library_top(P0, &format!("Library Filler {i}"));
    }
    let top_card = scenario.add_card_to_library_top(P0, top_name);
    (scenario, source, top_card)
}

/// Stage `card_types` (+ base P/T for battlefield-bound cards) on a staged
/// library object, which `add_card_to_library_top` leaves typeless. Mirrors
/// the Archghoul staged-types pattern.
fn stage_types(
    runner: &mut GameRunner,
    top_card: ObjectId,
    core: CoreType,
    power: Option<i32>,
    toughness: Option<i32>,
) {
    let state = runner.state_mut();
    let obj = state.objects.get_mut(&top_card).unwrap();
    obj.card_types.core_types.push(core);
    obj.base_card_types = obj.card_types.clone();
    if let Some(p) = power {
        obj.set_copiable_base_power(Some(p));
    }
    if let Some(t) = toughness {
        obj.set_copiable_base_toughness(Some(t));
    }
}

fn assert_resolved_cleanly(runner: &GameRunner) {
    use engine::types::game_state::WaitingFor;
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty(),
        "activation resolves cleanly, got {:?}",
        runner.state().waiting_for
    );
}

fn revealed_gate(condition: &Option<AbilityCondition>, core: CoreType, what: &str) {
    match condition {
        Some(AbilityCondition::RevealedHasCardType { card_types, .. }) => {
            assert!(
                card_types.contains(&core),
                "{what} gate must read the revealed card's {core:?} type, got {card_types:?}"
            );
        }
        other => panic!("{what} gate must be RevealedHasCardType, got {other:?}"),
    }
}

/// SHAPE — the parsed Satchel ability is RevealTop feeding three gated
/// branches in written order (CR 608.2c): creature → Saproling token, land →
/// the revealed card itself onto the battlefield under the controller, and
/// the unrecognized spell branch. Static parse output only.
#[test]
fn druidic_satchel_parses_reveal_gates_and_move_referent() {
    let (scenario, _, top_card) = setup("Staged Spell");
    let mut runner = scenario.build();
    stage_types(&mut runner, top_card, CoreType::Instant, None, None);
    let state = runner.state();
    let source = state
        .battlefield
        .iter()
        .copied()
        .find(|id| state.objects[id].name == "Druidic Satchel")
        .expect("Druidic Satchel on the battlefield");
    let obj = &state.objects[&source];
    let activated: Vec<_> = obj
        .abilities
        .iter()
        .filter(|a| a.kind == AbilityKind::Activated)
        .collect();
    assert_eq!(
        activated.len(),
        1,
        "Satchel carries exactly one activated ability"
    );
    let root = activated[0];
    assert!(
        root.cost.is_some(),
        "the activated ability carries its {{2}}, {{T}} cost"
    );
    assert!(
        matches!(*root.effect, Effect::RevealTop { count: 1, .. }),
        "head of the chain reveals the top card, got {:?}",
        root.effect
    );

    let token = root.sub_ability.as_deref().expect("creature branch");
    revealed_gate(&token.condition, CoreType::Creature, "creature");
    match token.effect.as_ref() {
        Effect::Token {
            name,
            types,
            colors,
            ..
        } => {
            assert_eq!(name, "Saproling");
            assert!(
                types.iter().any(|i: &String| i == "Creature"),
                "token types: {types:?}"
            );
            assert!(
                types.iter().any(|i: &String| i == "Saproling"),
                "token types: {types:?}"
            );
            assert_eq!(
                colors,
                &vec![engine::types::mana::ManaColor::Green],
                "Saproling is green"
            );
        }
        other => panic!("creature branch must mint the Saproling token, got {other:?}"),
    }

    let mover = token.sub_ability.as_deref().expect("land branch");
    revealed_gate(&mover.condition, CoreType::Land, "land");
    match mover.effect.as_ref() {
        Effect::ChangeZone {
            destination,
            target,
            enters_under,
            ..
        } => {
            assert_eq!(*destination, Zone::Battlefield);
            assert!(
                matches!(target, TargetFilter::ParentTarget),
                "the land branch moves the revealed card itself, got {target:?}"
            );
            assert_eq!(*enters_under, Some(ControllerRef::You));
        }
        other => panic!("land branch must move the card to the battlefield, got {other:?}"),
    }

    let spell = mover.sub_ability.as_deref().expect("spell branch");
    match spell.effect.as_ref() {
        Effect::Unimplemented { name, .. } => {
            assert_eq!(name, "unrecognized_clause_head");
        }
        other => panic!("the noncreature-nonland branch is a known parser gap, got {other:?}"),
    }
}

/// A creature on top: the token branch fires, the revealed card stays in the
/// library, and life is untouched.
#[test]
fn druidic_satchel_creature_top_creates_saproling() {
    let (scenario, source, top_card) = setup("Staged Bear");
    let mut runner = scenario.build();
    stage_types(&mut runner, top_card, CoreType::Creature, Some(2), Some(2));
    let life_before = runner.state().players[0].life;

    runner.activate(source, 0).resolve();
    assert_resolved_cleanly(&runner);

    let state = runner.state();
    assert_eq!(state.players[0].life, life_before, "no life change");
    assert!(
        state.players[0].library.contains(&top_card),
        "the revealed creature stays in the library"
    );
    let tokens: Vec<_> = state
        .objects
        .values()
        .filter(|o| o.is_token && o.zone == Zone::Battlefield && o.controller == PlayerId(0))
        .collect();
    assert_eq!(tokens.len(), 1, "exactly one token is created");
    let token = tokens[0];
    assert_eq!(token.name, "Saproling");
    assert_eq!(token.copiable_base_power(Reader::Outside), Some(1));
    assert_eq!(token.copiable_base_toughness(Reader::Outside), Some(1));
    assert!(token
        .card_types
        .subtypes
        .iter()
        .any(|i: &String| i == "Saproling"));
}

/// A land on top: the revealed card itself moves to the battlefield under the
/// controller (F9 move referent); no token, no life change.
#[test]
fn druidic_satchel_land_top_moves_land_to_battlefield() {
    let (scenario, source, top_card) = setup("Staged Land");
    let mut runner = scenario.build();
    stage_types(&mut runner, top_card, CoreType::Land, None, None);
    let life_before = runner.state().players[0].life;

    runner.activate(source, 0).resolve();
    assert_resolved_cleanly(&runner);

    let state = runner.state();
    assert_eq!(state.players[0].life, life_before, "no life change");
    let moved = &state.objects[&top_card];
    assert_eq!(moved.zone, Zone::Battlefield, "the land moves itself");
    assert_eq!(moved.controller, P0, "under its controller");
    assert!(
        !state.players[0].library.contains(&top_card),
        "the land left the library"
    );
    assert!(
        !state.players[0].hand.contains(&top_card),
        "the land never touches the hand"
    );
    assert!(
        state.objects.values().all(|o| !o.is_token),
        "the token branch must not fire for a land"
    );
}

/// A spell on top: the unrecognized third branch is skipped silently — no life
/// gain, the card stays on top, and the unsupported telemetry stays empty
/// (the resolver's `Unimplemented` arm never runs for the skipped tail node).
/// Pinned alongside the SHAPE marker.
#[test]
fn druidic_satchel_spell_top_is_silent_noop_without_life_gain() {
    let (scenario, source, top_card) = setup("Staged Spell");
    let mut runner = scenario.build();
    stage_types(&mut runner, top_card, CoreType::Instant, None, None);
    let life_before = runner.state().players[0].life;

    runner.activate(source, 0).resolve();
    assert_resolved_cleanly(&runner);

    let state = runner.state();
    assert_eq!(
        state.players[0].life, life_before,
        "the unrecognized spell branch gains no life"
    );
    assert!(
        state.players[0].library.contains(&top_card),
        "the spell stays in the library"
    );
    assert!(
        state.unimplemented_oracle_ids.is_empty(),
        "the skipped tail node records nothing, got {:?}",
        state.unimplemented_oracle_ids
    );
    assert!(
        state.objects.values().all(|o| !o.is_token),
        "neither the token nor the land branch fires for a spell"
    );
}
