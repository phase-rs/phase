//! Bison Whistle — "{1}, {T}: Look at the top card of your library. If it's a
//! Bison card, you may put it onto the battlefield. If it's a creature card,
//! you may reveal it and put it into your hand. Otherwise, you may put it into
//! your graveyard." (CR 608.2c + CR 701.20a).
//!
//! F9 subtype-gate card: the Bison may-gate must open only for Bison cards,
//! the creature may-gate only for creatures, and the Otherwise fallback only
//! when neither gate's offer was taken. Gate enforcement is proved by
//! prompt-count × final-zone: the first prompt a declined ladder opens, plus
//! exactly one accept landing the card in the matching zone, discriminates
//! which gate opened (all may-prompts share one `WaitingFor` shape).

use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::ability::{AbilityCondition, AbilityKind, Effect, TargetFilter, TypeFilter};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const WHISTLE: &str = "{1}, {T}: Look at the top card of your library. If it's a Bison card, you may put it onto the battlefield. If it's a creature card, you may reveal it and put it into your hand. Otherwise, you may put it into your graveyard.";

fn setup(top_name: &str) -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_artifact_from_oracle(P0, "Bison Whistle", WHISTLE)
        .id();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        )],
    );
    for i in 0..5 {
        scenario.add_card_to_library_top(P0, &format!("Library Filler {i}"));
    }
    let top_card = scenario.add_card_to_library_top(P0, top_name);
    (scenario, source, top_card)
}

/// Stage types (+ base P/T for battlefield-bound cards) on a staged library
/// object. The name is only a label: "Appa, Loyal Sky Bison" is a Bison only
/// because the subtype is staged here.
fn stage_types(
    runner: &mut GameRunner,
    top_card: ObjectId,
    core: CoreType,
    subtypes: &[&str],
    power: Option<i32>,
    toughness: Option<i32>,
) {
    let state = runner.state_mut();
    let obj = state.objects.get_mut(&top_card).unwrap();
    obj.card_types.core_types.push(core);
    for subtype in subtypes {
        obj.card_types.subtypes.push(subtype.to_string());
    }
    obj.base_card_types = obj.card_types.clone();
    if let Some(p) = power {
        obj.set_copiable_base_power(Some(p));
    }
    if let Some(t) = toughness {
        obj.set_copiable_base_toughness(Some(t));
    }
}

fn stage_bison(runner: &mut GameRunner, top_card: ObjectId) {
    stage_types(
        runner,
        top_card,
        CoreType::Creature,
        &["Bison"],
        Some(2),
        Some(2),
    );
}

fn assert_optional_prompt(runner: &GameRunner, what: &str) {
    match &runner.state().waiting_for {
        WaitingFor::OptionalEffectChoice { player, .. } => {
            assert_eq!(
                *player, P0,
                "expected {what} optional prompt for P0, got {player:?}"
            );
        }
        other => panic!("expected {what} optional prompt, got {other:?}"),
    }
}

fn accept(runner: &mut GameRunner) {
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept");
    runner.advance_until_stack_empty();
}

fn decline(runner: &mut GameRunner) {
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline");
    runner.advance_until_stack_empty();
}

fn assert_resolved_cleanly(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty(),
        "activation resolves cleanly, got {:?}",
        runner.state().waiting_for
    );
}

fn activate_to_first_prompt(runner: &mut GameRunner, source: ObjectId) {
    runner.activate(source, 0).stop_at_optional().resolve();
}

fn subtype_gate(condition: &Option<AbilityCondition>, subtype: &str, what: &str) {
    match condition {
        Some(AbilityCondition::RevealedHasCardType { subtype_filter, .. }) => {
            let filter = subtype_filter
                .as_deref()
                .unwrap_or_else(|| panic!("{what} gate must carry a subtype filter"));
            match filter {
                TargetFilter::Typed(typed) => {
                    assert!(
                        typed
                            .type_filters
                            .contains(&TypeFilter::Subtype(subtype.to_string())),
                        "{what} gate must read the {subtype} subtype, got {:?}",
                        typed.type_filters
                    );
                }
                other => panic!("{what} gate filter must be Typed, got {other:?}"),
            }
        }
        other => panic!("{what} gate must be RevealedHasCardType, got {other:?}"),
    }
}

/// SHAPE — the parsed Whistle ability is a look feeding the Bison→battlefield
/// may-gate, the creature→hand may-gate with its Otherwise→graveyard fallback
/// arm, and the hand move. Static parse output only.
#[test]
fn bison_whistle_parses_subtype_gate_ladder() {
    let (scenario, _, top_card) = setup("Appa, Loyal Sky Bison");
    let mut runner = scenario.build();
    stage_bison(&mut runner, top_card);
    let state = runner.state();
    let source = state
        .battlefield
        .iter()
        .copied()
        .find(|id| state.objects[id].name == "Bison Whistle")
        .expect("Bison Whistle on the battlefield");
    let obj = &state.objects[&source];
    let activated: Vec<_> = obj
        .abilities
        .iter()
        .filter(|a| a.kind == AbilityKind::Activated)
        .collect();
    assert_eq!(activated.len(), 1, "Whistle carries one activated ability");
    let root = activated[0];
    assert!(
        matches!(*root.effect, Effect::Dig { .. }),
        "head of the chain looks at the top card, got {:?}",
        root.effect
    );

    let bison = root.sub_ability.as_deref().expect("Bison branch");
    assert!(bison.optional, "the Bison move is a may");
    subtype_gate(&bison.condition, "Bison", "Bison");
    match bison.effect.as_ref() {
        Effect::ChangeZone {
            destination,
            target,
            ..
        } => {
            assert_eq!(*destination, Zone::Battlefield);
            assert!(
                matches!(target, TargetFilter::ParentTarget),
                "the Bison branch moves the looked-at card itself, got {target:?}"
            );
        }
        other => panic!("Bison branch must move to the battlefield, got {other:?}"),
    }

    let hand = bison.sub_ability.as_deref().expect("hand branch");
    assert!(hand.optional, "the hand move is a may");
    match &hand.condition {
        Some(AbilityCondition::RevealedHasCardType { card_types, .. }) => {
            assert!(
                card_types.contains(&CoreType::Creature),
                "hand gate reads Creature, got {card_types:?}"
            );
        }
        other => panic!("hand gate must be RevealedHasCardType, got {other:?}"),
    }
    assert!(
        matches!(*hand.effect, Effect::RevealTop { .. }),
        "hand branch reveals, got {:?}",
        hand.effect
    );
    let fallback = hand
        .else_ability
        .as_deref()
        .expect("Otherwise fallback arm");
    match fallback.effect.as_ref() {
        Effect::ChangeZone {
            destination,
            target,
            ..
        } => {
            assert_eq!(*destination, Zone::Graveyard);
            assert!(
                matches!(target, TargetFilter::ParentTarget),
                "the fallback moves the looked-at card itself, got {target:?}"
            );
        }
        other => panic!("Otherwise arm must move to the graveyard, got {other:?}"),
    }

    let hand_move = hand.sub_ability.as_deref().expect("hand move");
    match hand_move.effect.as_ref() {
        Effect::ChangeZone {
            destination,
            target,
            ..
        } => {
            assert_eq!(*destination, Zone::Hand);
            assert!(
                matches!(target, TargetFilter::TrackedSet { .. }),
                "the hand move reads the revealed set, got {target:?}"
            );
        }
        other => panic!("hand move must put into hand, got {other:?}"),
    }
}

/// A Bison on top: accepting the battlefield may-gate puts it onto the
/// battlefield; the creature and Otherwise follow-ups are declined so it
/// stays there.
#[test]
fn bison_whistle_bison_accept_puts_onto_battlefield() {
    let (scenario, source, top_card) = setup("Appa, Loyal Sky Bison");
    let mut runner = scenario.build();
    stage_bison(&mut runner, top_card);

    activate_to_first_prompt(&mut runner, source);
    assert_optional_prompt(&runner, "Bison battlefield");
    accept(&mut runner);

    // The looked-at Bison is still a creature card after the move, so the
    // creature gate's hand offer opens for it; declining the hand offer in
    // turn opens the Otherwise graveyard offer (decline cascades down the
    // ladder). Declining both keeps the Bison where the first accept put it.
    assert_optional_prompt(&runner, "creature hand follow-up");
    decline(&mut runner);
    assert_optional_prompt(&runner, "graveyard follow-up");
    decline(&mut runner);
    assert_resolved_cleanly(&runner);

    let state = runner.state();
    let bison = &state.objects[&top_card];
    assert_eq!(bison.zone, Zone::Battlefield);
    assert_eq!(bison.controller, P0);
    assert!(bison
        .card_types
        .subtypes
        .iter()
        .any(|i: &String| i == "Bison"));
    assert!(
        !state.players[0].hand.contains(&top_card),
        "the Bison never touches the hand"
    );
    assert!(
        !state.players[0].graveyard.contains(&top_card),
        "the Bison never touches the graveyard"
    );
}

/// A Bison on top: declining the battlefield gate falls through to the
/// creature gate, whose accept puts it into the hand.
#[test]
fn bison_whistle_bison_decline_falls_to_hand_gate() {
    let (scenario, source, top_card) = setup("Appa, Loyal Sky Bison");
    let mut runner = scenario.build();
    stage_bison(&mut runner, top_card);

    activate_to_first_prompt(&mut runner, source);
    assert_optional_prompt(&runner, "Bison battlefield");
    decline(&mut runner);

    assert_optional_prompt(&runner, "creature hand");
    accept(&mut runner);
    assert_resolved_cleanly(&runner);

    let state = runner.state();
    assert!(
        state.players[0].hand.contains(&top_card),
        "the declined Bison reaches the hand"
    );
    assert!(
        !state.players[0].graveyard.contains(&top_card),
        "nothing falls through to the graveyard"
    );
    assert_eq!(state.objects[&top_card].zone, Zone::Hand);
}

/// A non-Bison creature: the Bison gate withholds its offer — the first
/// prompt is the hand may-gate, and one accept lands the card in the hand
/// (had the first prompt been the battlefield gate, the accept would have
/// put it onto the battlefield instead).
#[test]
fn bison_whistle_creature_accept_puts_into_hand() {
    let (scenario, source, top_card) = setup("Staged Bear");
    let mut runner = scenario.build();
    stage_types(
        &mut runner,
        top_card,
        CoreType::Creature,
        &["Bear"],
        Some(2),
        Some(2),
    );

    activate_to_first_prompt(&mut runner, source);
    assert_optional_prompt(&runner, "creature hand");
    accept(&mut runner);
    assert_resolved_cleanly(&runner);

    let state = runner.state();
    assert!(
        state.players[0].hand.contains(&top_card),
        "the creature reaches the hand"
    );
    assert_eq!(state.objects[&top_card].zone, Zone::Hand);
    assert!(
        !state.players[0].graveyard.contains(&top_card),
        "nothing falls through to the graveyard"
    );
}

/// A non-Bison creature: declining the hand gate offers the graveyard.
#[test]
fn bison_whistle_creature_decline_falls_to_graveyard() {
    let (scenario, source, top_card) = setup("Staged Bear");
    let mut runner = scenario.build();
    stage_types(
        &mut runner,
        top_card,
        CoreType::Creature,
        &["Bear"],
        Some(2),
        Some(2),
    );

    activate_to_first_prompt(&mut runner, source);
    assert_optional_prompt(&runner, "creature hand");
    decline(&mut runner);

    assert_optional_prompt(&runner, "graveyard fallback");
    accept(&mut runner);
    assert_resolved_cleanly(&runner);

    let state = runner.state();
    assert!(
        state.players[0].graveyard.contains(&top_card),
        "the declined creature goes to the graveyard"
    );
    assert!(
        !state.players[0].hand.contains(&top_card),
        "the declined creature is not in hand"
    );
}

/// A noncreature, non-Bison card: both type gates withhold their offers and
/// the first prompt is the Otherwise graveyard may-gate.
#[test]
fn bison_whistle_noncreature_skips_to_graveyard() {
    let (scenario, source, top_card) = setup("Staged Instant");
    let mut runner = scenario.build();
    stage_types(&mut runner, top_card, CoreType::Instant, &[], None, None);

    activate_to_first_prompt(&mut runner, source);
    assert_optional_prompt(&runner, "graveyard fallback");
    accept(&mut runner);
    assert_resolved_cleanly(&runner);

    let state = runner.state();
    assert!(
        state.players[0].graveyard.contains(&top_card),
        "the noncreature goes to the graveyard"
    );
    assert!(
        !state.players[0].hand.contains(&top_card),
        "the noncreature is never put into hand"
    );
    assert_eq!(state.objects[&top_card].zone, Zone::Graveyard);
}

/// A noncreature, non-Bison card: declining the graveyard fallback leaves it
/// on top of the library and the activation settles.
#[test]
fn bison_whistle_noncreature_decline_stays_on_top() {
    let (scenario, source, top_card) = setup("Staged Instant");
    let mut runner = scenario.build();
    stage_types(&mut runner, top_card, CoreType::Instant, &[], None, None);

    activate_to_first_prompt(&mut runner, source);
    assert_optional_prompt(&runner, "graveyard fallback");
    decline(&mut runner);
    assert_resolved_cleanly(&runner);

    let state = runner.state();
    assert_eq!(
        state.players[0].library.front(),
        Some(&top_card),
        "the declined card stays on top"
    );
}
