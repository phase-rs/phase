//! Runtime coverage for Jhoira, Weatherlight Corsair (FRC).
//!
//! Oracle text (Scryfall):
//! "Whenever Jhoira enters or attacks, target opponent reveals cards from the
//! top of their library until they reveal a historic permanent card. You put
//! that card onto the battlefield under your control and lose life equal to
//! that permanent's mana value. That player puts the rest of the revealed cards
//! on the bottom of their library in a random order."

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const JHOIRA_ORACLE: &str = "Whenever Jhoira enters or attacks, target opponent reveals cards from the top of their library until they reveal a historic permanent card. You put that card onto the battlefield under your control and lose life equal to that permanent's mana value. That player puts the rest of the revealed cards on the bottom of their library in a random order.";
const SCULPTING_STEEL_ORACLE: &str =
    "You may have this artifact enter as a copy of any artifact on the battlefield.";
const WURMCOIL_ENGINE_ORACLE: &str = "Deathtouch, lifelink";

fn jhoira_mana_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::Black, ManaCostShard::Black],
        generic: 4,
    }
}

fn fund_jhoira_cast(scenario: &mut GameScenario) {
    let mut mana = vec![
        ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]),
        ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]),
    ];
    mana.extend((0..4).map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![])));
    scenario.with_mana_pool(P0, mana);
}

/// Resolve Jhoira's attack trigger after `declare_attackers`, checking that its
/// only legal target is the opponent, and return the events of that resolution.
fn resolve_jhoira_attack_trigger(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TriggerTargetSelection { target_slots, .. } => {
                assert_eq!(target_slots.len(), 1);
                assert_eq!(
                    target_slots[0].legal_targets,
                    vec![TargetRef::Player(P1)],
                    "the attack trigger targets an opponent, never Jhoira's controller"
                );
                let result = runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(P1)),
                    })
                    .expect("choose the opponent");
                events.extend(result.events);
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                let result = runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority resolving Jhoira's attack trigger");
                events.extend(result.events);
            }
            other => panic!("unexpected prompt resolving Jhoira's attack trigger: {other:?}"),
        }
    }
    events
}

fn has_reveal_until_resolved(events: &[GameEvent]) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::RevealUntil,
                ..
            }
        )
    })
}

#[test]
fn jhoira_enters_reveals_historic_puts_it_under_your_control_and_loses_life() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let jhoira = scenario
        .add_creature_to_hand_from_oracle(P0, "Jhoira, Weatherlight Corsair", 4, 4, JHOIRA_ORACLE)
        .with_mana_cost(jhoira_mana_cost())
        .id();
    fund_jhoira_cast(&mut scenario);
    // Top of P1's library is a non-historic creature (the miss); beneath it is
    // a legendary permanent with mana value 3 (the historic hit).
    let historic = scenario
        .add_creature_to_library_top(P1, "Historic Relic", 1, 1)
        .as_legendary()
        .with_mana_cost(ManaCost::generic(3))
        .id();
    let miss = scenario
        .add_creature_to_library_top(P1, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::generic(2))
        .id();

    let mut runner = scenario.build();
    let outcome = runner.cast(jhoira).target_player(P1).resolve();
    assert!(
        outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::CardsRevealed { player, card_ids, .. }
                if *player == P1 && card_ids.contains(&historic)
        )),
        "reach guard: Jhoira's trigger revealed the historic card"
    );

    let state = runner.state();
    assert_eq!(state.objects[&jhoira].zone, Zone::Battlefield);
    assert_eq!(state.objects[&jhoira].controller, P0);
    assert_eq!(
        state.objects[&historic].zone,
        Zone::Battlefield,
        "the revealed historic permanent card is put onto the battlefield"
    );
    assert_eq!(
        state.objects[&historic].controller, P0,
        "the revealed card enters under Jhoira's controller's control"
    );
    assert_eq!(
        state.players[0].life, 17,
        "Jhoira's controller loses life equal to the permanent's mana value (3)"
    );
    assert_eq!(state.players[1].life, 20);
    assert_eq!(state.objects[&miss].zone, Zone::Library);
    assert_eq!(
        state.players[1].library.iter().copied().collect::<Vec<_>>(),
        vec![miss],
        "the rest of the revealed cards goes to the bottom of that player's library"
    );
}

/// CR 119.3 + CR 107.2: with Jhoira at {4}{B}{B} (mana value 6), a whiff must
/// not charge her controller her own mana value when the opponent's library has
/// several non-historic cards.
#[test]
fn jhoira_whiff_does_not_lose_life_and_keeps_the_revealed_cards_on_the_bottom() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let jhoira = scenario
        .add_creature_to_hand_from_oracle(P0, "Jhoira, Weatherlight Corsair", 4, 4, JHOIRA_ORACLE)
        .with_mana_cost(jhoira_mana_cost())
        .id();
    let top = scenario
        .add_creature_to_library_top(P1, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let second = scenario
        .add_creature_to_library_top(P1, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    fund_jhoira_cast(&mut scenario);

    let mut runner = scenario.build();
    assert_eq!(
        runner.state().objects[&jhoira].mana_cost.mana_value(),
        6,
        "precondition: Jhoira is a 6-mana-value permanent"
    );
    let outcome = runner.cast(jhoira).target_player(P1).resolve();
    assert!(
        outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::CardsRevealed { player, card_ids, .. }
                if *player == P1 && card_ids.contains(&top) && card_ids.contains(&second)
        )),
        "reach guard: the reveal-until instruction actually revealed both misses"
    );
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "the trigger must finish resolving: {:?}",
        outcome.final_waiting_for()
    );

    let state = runner.state();
    assert_eq!(
        state.players[0].life, 20,
        "no historic card was put onto the battlefield, so no life is lost"
    );
    assert_eq!(state.objects[&top].zone, Zone::Library);
    assert_eq!(state.objects[&second].zone, Zone::Library);
    let mut remaining: Vec<_> = state.players[1].library.iter().copied().collect();
    remaining.sort_by_key(|id| id.0);
    let mut expected = vec![top, second];
    expected.sort_by_key(|id| id.0);
    assert_eq!(remaining, expected);
}

/// CR 119.3 + CR 107.2: a single-card library that is not historic also finds
/// nothing; the miss itself must not become the linked "that permanent".
#[test]
fn jhoira_single_card_whiff_does_not_lose_life_from_the_miss() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let jhoira = scenario
        .add_creature_to_hand_from_oracle(P0, "Jhoira, Weatherlight Corsair", 4, 4, JHOIRA_ORACLE)
        .with_mana_cost(jhoira_mana_cost())
        .id();
    let only_card = scenario
        .add_creature_to_library_top(P1, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    fund_jhoira_cast(&mut scenario);

    let mut runner = scenario.build();
    let outcome = runner.cast(jhoira).target_player(P1).resolve();
    assert!(
        outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::CardsRevealed { player, card_ids, .. }
                if *player == P1 && card_ids == &vec![only_card]
        )),
        "reach guard: the reveal-until instruction revealed the single miss"
    );
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));

    let state = runner.state();
    assert_eq!(
        state.players[0].life, 20,
        "finding no historic card means no permanent was put, so no life is lost"
    );
    assert_eq!(state.objects[&only_card].zone, Zone::Library);
    assert_eq!(
        state.players[1].library.iter().copied().collect::<Vec<_>>(),
        vec![only_card]
    );
}

#[test]
fn jhoira_attack_trigger_targets_an_opponent_and_reveals_historic() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let jhoira = scenario
        .add_creature_from_oracle(P0, "Jhoira, Weatherlight Corsair", 4, 4, JHOIRA_ORACLE)
        .with_mana_cost(jhoira_mana_cost())
        .id();
    let historic = scenario
        .add_creature_to_library_top(P1, "Historic Relic", 1, 1)
        .as_legendary()
        .with_mana_cost(ManaCost::generic(2))
        .id();

    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(jhoira, AttackTarget::Player(P1))])
        .expect("Jhoira attacks");

    // P1 is the only legal opponent, so the attack trigger auto-selects it. If
    // a target prompt were offered it would mean the controller (P0) was also
    // legal; any prompt must offer that opponent and only that opponent.
    let events = resolve_jhoira_attack_trigger(&mut runner);
    assert!(
        has_reveal_until_resolved(&events),
        "reach guard: Jhoira's attack trigger resolved RevealUntil"
    );
    let state = runner.state();
    assert_eq!(state.objects[&historic].zone, Zone::Battlefield);
    assert_eq!(state.objects[&historic].controller, P0);
    assert_eq!(state.players[0].life, 18);
}

/// CR 119.3 + CR 107.2: when Jhoira attacks alone and finds nothing, her
/// controller must not lose her own mana value.
#[test]
fn jhoira_attack_whiff_does_not_lose_life() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let jhoira = scenario
        .add_creature_from_oracle(P0, "Jhoira, Weatherlight Corsair", 4, 4, JHOIRA_ORACLE)
        .with_mana_cost(jhoira_mana_cost())
        .id();
    let top = scenario
        .add_creature_to_library_top(P1, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let second = scenario
        .add_creature_to_library_top(P1, "Grizzly Bears", 2, 2)
        .with_mana_cost(ManaCost::generic(2))
        .id();

    let mut runner = scenario.build();
    assert_eq!(
        runner.state().objects[&jhoira].mana_cost.mana_value(),
        6,
        "precondition: Jhoira is a 6-mana-value permanent"
    );
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(jhoira, AttackTarget::Player(P1))])
        .expect("Jhoira attacks alone");
    assert!(
        !runner.state().stack.is_empty()
            || matches!(
                runner.state().waiting_for,
                WaitingFor::TriggerTargetSelection { .. }
            ),
        "reach guard: Jhoira's attack trigger fired and awaits resolution"
    );

    let events = resolve_jhoira_attack_trigger(&mut runner);
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::CardsRevealed { player, card_ids, .. }
                if *player == P1 && card_ids.contains(&top) && card_ids.contains(&second)
        )),
        "reach guard: the attack trigger revealed both misses"
    );
    assert!(
        has_reveal_until_resolved(&events),
        "reach guard: the attack trigger resolved RevealUntil"
    );
    assert_eq!(
        runner.state().players[0].life,
        20,
        "no historic card was put onto the battlefield, so no life is lost"
    );
}

/// CR 707.2 + CR 608.2h: Sculpting Steel enters as a copy of a 6-mana-value
/// artifact; its current mana value on the battlefield is 6, not the printed 3.
#[test]
fn jhoira_copy_entry_life_loss_reads_the_current_battlefield_mana_value() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let model = scenario
        .add_creature_from_oracle(P0, "Wurmcoil Engine", 6, 6, WURMCOIL_ENGINE_ORACLE)
        .as_artifact_creature()
        .with_mana_cost(ManaCost::generic(6))
        .id();
    let jhoira = scenario
        .add_creature_to_hand_from_oracle(P0, "Jhoira, Weatherlight Corsair", 4, 4, JHOIRA_ORACLE)
        .with_mana_cost(jhoira_mana_cost())
        .id();
    let steel = scenario
        .add_creature_to_library_top(P1, "Sculpting Steel", 0, 0)
        .as_artifact()
        .with_mana_cost(ManaCost::generic(3))
        .from_oracle_text(SCULPTING_STEEL_ORACLE)
        .id();
    fund_jhoira_cast(&mut scenario);

    let mut runner = scenario.build();
    let outcome = runner
        .cast(jhoira)
        .target_player(P1)
        .replacement_choice(0)
        .copy_target(model)
        .resolve();
    assert!(
        outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::CardsRevealed { player, card_ids, .. }
                if *player == P1 && card_ids.contains(&steel)
        )),
        "reach guard: Jhoira's trigger revealed Sculpting Steel"
    );
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));

    let state = runner.state();
    assert_eq!(state.objects[&steel].zone, Zone::Battlefield);
    assert_eq!(state.objects[&steel].controller, P0);
    assert_eq!(state.objects[&steel].name, "Wurmcoil Engine");
    assert_eq!(
        state.objects[&steel].mana_cost,
        ManaCost::generic(6),
        "Sculpting Steel copied Wurmcoil Engine's 6-mana-value mana cost"
    );
    assert_eq!(
        state.players[0].life, 14,
        "life loss is the copied permanent's current mana value (6), not Sculpting Steel's printed 3"
    );
}
