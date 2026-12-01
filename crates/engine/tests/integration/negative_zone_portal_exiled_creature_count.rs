//! CR 406.6 + CR 607.2a + CR 205.2a + CR 603.4: Negative Zone Portal —
//! "At the beginning of your upkeep, if there are four or more creature cards
//! exiled with this artifact, flip a coin." The intervening-if counts only
//! CREATURE cards among the source-linked exiled pile, not every linked card.
//!
//! Drives verbatim Oracle text through the production pipeline: the activated
//! ability exiles cards from the opponent's graveyard (creating the links),
//! then the game advances to the controller's next upkeep where the trigger
//! either fires or fails its intervening-if. REVERT-FAIL: without the
//! card_types narrowing the comparison cannot even be built — the whole
//! trigger parses Unimplemented and never fires in either row.

use super::rules::{GameScenario, Phase, P0, P1};
use engine::game::scenario::GameRunner;
use engine::types::ability::AbilityKind;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::zones::Zone;

/// Negative Zone Portal — verbatim Oracle text (Scryfall).
const PORTAL_ORACLE: &str = concat!(
    "{2}, {T}: Exile target card from an opponent's graveyard. ",
    "If it's a creature card, draw a card.\n",
    "At the beginning of your upkeep, if there are four or more creature cards ",
    "exiled with this artifact, flip a coin. If you lose the flip, sacrifice ",
    "this artifact and return a card exiled with it at random to its owner's hand.",
);

fn generic_mana(n: usize) -> Vec<ManaUnit> {
    (0..n)
        .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
        .collect()
}

fn activated_index(runner: &GameRunner, source: ObjectId) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|a| matches!(a.kind, AbilityKind::Activated))
        .expect("the portal has one activated ability")
}

/// Portal on P0's battlefield, P1's graveyard stocked with `creatures`
/// creature cards and `lands` land cards, libraries stocked so turns pass,
/// and a funded mana pool. Returns the runner, the portal, and the stocked
/// graveyard card ids (creatures first).
fn setup(creatures: usize, lands: usize) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let portal = scenario
        .add_artifact_from_oracle(P0, "Negative Zone Portal", PORTAL_ORACLE)
        .id();
    let mut stocked = Vec::new();
    for i in 0..creatures {
        stocked.push(
            scenario
                .add_creature_to_graveyard(P1, &format!("Grizzly Bears {i}"), 2, 2)
                .id(),
        );
    }
    for i in 0..lands {
        stocked.push(
            scenario
                .add_land_to_graveyard(P1, &format!("Forest {i}"))
                .id(),
        );
    }
    // Stocked past the Portal draws plus turn draws so nobody decks out.
    for i in 0..12 {
        scenario.add_card_to_library_top(P0, &format!("P0 Library Card {i}"));
        scenario.add_card_to_library_top(P1, &format!("P1 Library Card {i}"));
    }
    scenario.with_mana_pool(P0, generic_mana(10));
    (scenario.build(), portal, stocked)
}

/// Exile each of `cards` with the portal's activated ability through the
/// production activation pipeline (untapping between activations so all of
/// them resolve on the same turn).
fn exile_all(runner: &mut GameRunner, portal: ObjectId, cards: &[ObjectId]) {
    let idx = activated_index(runner, portal);
    for &card in cards {
        runner.activate(portal, idx).target_object(card).resolve();
        runner.advance_until_stack_empty();
        runner.state_mut().objects.get_mut(&portal).unwrap().tapped = false;
    }
    for &card in cards {
        assert_eq!(
            runner.state().objects[&card].zone,
            Zone::Exile,
            "reach-guard: every activated exile must resolve"
        );
    }
}

/// Advance to P0's next upkeep (through P1's intervening turn).
/// `advance_to_upkeep` is a no-op when already at an upkeep, so step off a
/// foreign upkeep before advancing again.
fn advance_to_p0_next_upkeep(runner: &mut GameRunner) {
    for _ in 0..4 {
        runner.advance_to_upkeep();
        if runner.state().active_player == P0 && runner.state().phase == Phase::Upkeep {
            break;
        }
        runner.advance_to_phase(Phase::End);
    }
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::Upkeep);
}

fn portal_trigger_on_stack(runner: &GameRunner, portal: ObjectId) -> bool {
    runner
        .state()
        .stack
        .iter()
        .any(|entry| entry.source_id == portal)
}

/// Four exiled creature cards meet the threshold: the upkeep trigger fires.
#[test]
fn portal_fires_with_four_exiled_creature_cards() {
    let (mut runner, portal, stocked) = setup(4, 1);
    exile_all(&mut runner, portal, &stocked[..4]);
    advance_to_p0_next_upkeep(&mut runner);
    // Pass priority so the upkeep trigger (if any) goes on the stack.
    for _ in 0..4 {
        if portal_trigger_on_stack(&runner, portal) {
            break;
        }
        if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            runner.act(GameAction::PassPriority).expect("pass priority");
        } else {
            break;
        }
    }
    assert!(
        portal_trigger_on_stack(&runner, portal),
        "four exiled creature cards must fire the upkeep trigger"
    );
}

/// Three exiled creatures plus one exiled land do NOT meet the threshold:
/// only creature cards count, so the trigger stays home. The absence is
/// checked after EVERY priority pass: an unconditional trigger would appear
/// transiently and then resolve away, so a single end-state check would pass
/// vacuously on the old unparsed-condition shape.
#[test]
fn portal_silent_with_three_creatures_and_a_land() {
    let (mut runner, portal, stocked) = setup(3, 1);
    exile_all(&mut runner, portal, &stocked);
    advance_to_p0_next_upkeep(&mut runner);
    for _ in 0..6 {
        assert!(
            !portal_trigger_on_stack(&runner, portal),
            "the trigger must never fire with only three exiled creatures"
        );
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert!(
        runner.state().stack.is_empty(),
        "three creatures plus a land must not fire the trigger"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach-guard: the upkeep priority window must actually run, got {:?}",
        runner.state().waiting_for
    );
}

/// SHAPE: the full Portal text parses the upkeep trigger with a
/// `QuantityComparison(CardsExiledBySource{[Creature]} GE 4)` intervening-if
/// and no `Effect::Unimplemented` anywhere — the old shape left the
/// condition null and the whole body unimplemented.
#[test]
fn portal_upkeep_trigger_shape_has_filtered_count_condition() {
    use engine::parser::oracle::parse_oracle_text;
    use engine::types::ability::{
        Comparator, Effect, QuantityExpr, QuantityRef, TriggerCondition, TypeFilter,
    };

    let parsed = parse_oracle_text(
        PORTAL_ORACLE,
        "Negative Zone Portal",
        &[],
        &["Artifact".to_string()],
        &[],
    );
    assert_eq!(parsed.abilities.len(), 1, "one activated ability");
    assert_eq!(parsed.triggers.len(), 1, "one upkeep trigger");
    let trigger = &parsed.triggers[0];
    let Some(TriggerCondition::QuantityComparison {
        lhs,
        comparator,
        rhs,
    }) = trigger.condition.as_ref()
    else {
        panic!(
            "the upkeep trigger must carry a quantity comparison, got {:?}",
            trigger.condition
        );
    };
    assert!(
        matches!(comparator, Comparator::GE),
        "four-or-more must be GE, got {comparator:?}"
    );
    assert!(
        matches!(
            lhs,
            QuantityExpr::Ref {
                qty: QuantityRef::CardsExiledBySource { card_types },
            } if card_types == &vec![TypeFilter::Creature]
        ),
        "the count must narrow to creature cards, got {lhs:?}"
    );
    assert!(
        matches!(rhs, QuantityExpr::Fixed { value: 4 }),
        "the threshold must be 4, got {rhs:?}"
    );
    let mut node = trigger.execute.as_deref();
    while let Some(def) = node {
        assert!(
            !matches!(def.effect.as_ref(), Effect::Unimplemented { .. }),
            "reach-guard: no Unimplemented allowed, got {:?}",
            def.effect
        );
        node = def.sub_ability.as_deref();
    }
}
