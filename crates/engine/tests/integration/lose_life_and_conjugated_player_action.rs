//! CR 608.2c: "<player> loses N life and <mills | discards | reveals their hand>"
//! is two instructions to the same player. All cards use verbatim printed text.

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::PlayerId;

const THOUGHTCUTTER_AGENT: &str = "{U}{B}, {T}: Target player loses 1 life and reveals their hand.";
const LICH_LORD_OF_UNX: &str = "{U}{B}, {T}: Create a 1/1 blue and black Zombie Wizard creature token.\n{U}{U}{B}{B}: Target player loses X life and mills X cards, where X is the number of Zombies you control.";
const GIBBERING_DESCENT: &str = "At the beginning of each player's upkeep, that player loses 1 life and discards a card.\nHellbent — Skip your upkeep step if you have no cards in hand.\nMadness {2}{B}{B} (If you discard this card, discard it into exile. When you do, cast it for its madness cost or put it into your graveyard.)";
const KRYDLE: &str = "Whenever Krydle deals combat damage to a player, that player loses 1 life and mills a card, then you gain 1 life and scry 1.\nWhenever you attack, you may pay {2}. If you do, target creature can't be blocked this turn.";

fn mana(types: &[ManaType]) -> Vec<ManaUnit> {
    types
        .iter()
        .map(|&t| ManaUnit::new(t, ObjectId(0), false, vec![]))
        .collect()
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn act(runner: &mut GameRunner, action: GameAction, events: &mut Vec<GameEvent>) {
    let result = runner.act(action).expect("the engine accepts the action");
    events.extend(result.events);
}

fn assert_resolved(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "no prompt may be left open, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
}

/// CR 602.2b + CR 601.2c + CR 115.3: one "target" is one choice on activation.
/// CR 608.2c: that player loses the life first, then reveals the hand.
fn assert_thoughtcutter_binds_to(target: PlayerId, other: PlayerId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let agent = scenario
        .add_creature_from_oracle(P0, "Thoughtcutter Agent", 1, 1, THOUGHTCUTTER_AGENT)
        .as_artifact_creature()
        .id();
    scenario.with_mana_pool(P0, mana(&[ManaType::Blue, ManaType::Black]));
    let mut target_hand = vec![
        scenario.add_card_to_hand(target, "Target card A"),
        scenario.add_card_to_hand(target, "Target card B"),
    ];
    scenario.add_card_to_hand(other, "Other card");
    let mut runner = scenario.build();
    let (target_life, other_life) = (runner.life(target), runner.life(other));
    let mut events = Vec::new();

    act(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: agent,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
        &mut events,
    );
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "activation must ask for its target, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(target_slots.len(), 1, "one \"target\" is one slot");
    assert!(!target_slots[0].optional);
    let legal = &target_slots[0].legal_targets;
    assert_eq!(legal.len(), 2);
    assert!([P0, P1]
        .iter()
        .all(|&player| legal.contains(&TargetRef::Player(player))));

    act(
        &mut runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(target)),
        },
        &mut events,
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "one choice completes the activation, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().stack.len(), 1);
    // CR 601.2h: {U}{B} and {T} are paid.
    assert_eq!(runner.state().players[P0.0 as usize].mana_pool.total(), 0);
    assert!(runner.state().objects[&agent].tapped);

    // Both players pass, so the ability resolves.
    for _ in 0..2 {
        act(&mut runner, GameAction::PassPriority, &mut events);
    }
    assert_resolved(&runner);

    assert_eq!(runner.life(target), target_life - 1);
    assert_eq!(runner.life(other), other_life);
    let losses: Vec<(usize, PlayerId, i32)> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            GameEvent::LifeChanged {
                player_id, amount, ..
            } => Some((index, *player_id, *amount)),
            _ => None,
        })
        .collect();
    let mut reveals: Vec<(usize, PlayerId, Vec<ObjectId>)> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            GameEvent::CardsRevealed {
                player, card_ids, ..
            } => Some((index, *player, card_ids.clone())),
            _ => None,
        })
        .collect();
    reveals.iter_mut().for_each(|(.., ids)| ids.sort_unstable());
    target_hand.sort_unstable();
    let [(loss_index, loser, amount)] = losses[..] else {
        panic!("exactly one life change, got {losses:?}");
    };
    let [(reveal_index, revealer, revealed)] = &reveals[..] else {
        panic!("exactly one reveal, got {reveals:?}");
    };
    assert_eq!((loser, amount), (target, -1));
    assert_eq!((*revealer, revealed), (target, &target_hand));
    assert!(
        loss_index < *reveal_index,
        "the life loss precedes the reveal: {loss_index} vs {reveal_index}"
    );
}

#[test]
fn thoughtcutter_agent_target_opponent_loses_life_and_reveals_hand() {
    assert_thoughtcutter_binds_to(P1, P0);
}

#[test]
fn thoughtcutter_agent_target_controller_loses_life_and_reveals_hand() {
    assert_thoughtcutter_binds_to(P0, P1);
}

/// CR 107.3i: one X for both instructions, counting the controller's Zombies.
#[test]
fn lich_lord_of_unx_target_loses_x_life_and_mills_x_cards() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let lich_lord = scenario
        .add_creature(P0, "Lich Lord of Unx", 2, 2)
        .with_subtypes(vec!["Zombie", "Wizard"])
        .from_oracle_text(LICH_LORD_OF_UNX)
        .id();
    for player in [P0, P1, P1, P1] {
        scenario
            .add_creature(player, "Walking Corpse", 2, 2)
            .with_subtypes(vec!["Zombie"]);
    }
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Black,
        ]),
    );
    let third = scenario.add_card_to_library_top(P1, "Third");
    let second = scenario.add_card_to_library_top(P1, "Second");
    let first = scenario.add_card_to_library_top(P1, "First");
    let own = scenario.add_card_to_library_top(P0, "Own top");
    let mut runner = scenario.build();

    let outcome = runner.activate(lich_lord, 1).target_player(P1).resolve();

    outcome.assert_life_delta(P1, -2);
    outcome.assert_life_delta(P0, 0);
    outcome.assert_zone(&[first, second], Zone::Graveyard);
    outcome.assert_zone(&[third, own], Zone::Library);
    assert_resolved(&runner);
}

/// "That player" is the upkeep's player, not the enchantment's controller.
#[test]
fn gibbering_descent_upkeep_player_loses_life_and_discards() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    scenario.add_enchantment_from_oracle(P0, "Gibbering Descent", GIBBERING_DESCENT);
    let discarded = scenario.add_card_to_hand(P1, "Discarded");
    let kept = scenario.add_card_to_hand(P1, "Kept");
    let own = scenario.add_card_to_hand(P0, "Own card");
    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    let (life_p0, life_p1) = (runner.life(P0), runner.life(P1));

    runner.advance_to_upkeep();
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: the upkeep trigger is on the stack, at {:?} with {:?}",
        runner.state().phase,
        runner.state().waiting_for
    );
    runner.advance_until_stack_empty();

    match &runner.state().waiting_for {
        WaitingFor::DiscardChoice {
            player,
            count,
            cards,
            up_to,
            unless_filter,
            ..
        } => {
            assert_eq!((*player, *count, *up_to), (P1, 1, false));
            assert!(unless_filter.is_none());
            assert!(cards.contains(&discarded) && cards.contains(&kept));
        }
        other => panic!("P1 must choose a discard, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards {
            cards: vec![discarded],
        })
        .expect("discard the chosen card");

    assert_eq!(runner.life(P1), life_p1 - 1);
    assert_eq!(runner.life(P0), life_p0);
    assert_eq!(zone(&runner, discarded), Zone::Graveyard);
    assert_eq!(zone(&runner, kept), Zone::Hand);
    assert_eq!(zone(&runner, own), Zone::Hand);
    assert_resolved(&runner);
}

/// The damaged player loses life and mills; "then you" returns to the controller.
#[test]
fn krydle_damaged_player_loses_life_and_mills_then_controller_gains_and_scries() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let krydle = scenario
        .add_creature_from_oracle(P0, "Krydle of Baldur's Gate", 1, 3, KRYDLE)
        .id();
    let kept = scenario.add_card_to_library_top(P1, "Second");
    let milled = scenario.add_card_to_library_top(P1, "First");
    let own = scenario.add_card_to_library_top(P0, "Own top");
    let mut runner = scenario.build();
    let (life_p0, life_p1) = (runner.life(P0), runner.life(P1));

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(krydle, AttackTarget::Player(P1))])
        .expect("Krydle attacks");
    let mut scried = None;
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ScryChoice { player, cards } => {
                scried = Some((player, cards));
                break;
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(krydle)),
                    })
                    .expect("target Krydle with the attack trigger");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: false })
                    .expect("decline to pay {2}");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blocks");
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }

    assert_eq!(scried, Some((P0, vec![own])), "P0 scries 1");
    // One combat damage plus one life lost.
    assert_eq!(runner.life(P1), life_p1 - 2);
    assert_eq!(runner.life(P0), life_p0 + 1);
    assert_eq!(zone(&runner, milled), Zone::Graveyard);
    assert_eq!(zone(&runner, kept), Zone::Library);

    runner
        .act(GameAction::SelectCards { cards: vec![own] })
        .expect("keep the scried card on top");
    assert_eq!(zone(&runner, own), Zone::Library);
    assert_resolved(&runner);
}
