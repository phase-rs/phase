//! CR 107.14 + CR 122.1: energy counters are counters. To pay {E} a player removes
//! energy counters from themselves, so paying and losing energy feed one per-turn
//! tally, and an effect that makes a player lose all counters removes their energy.
//!
//! - Final Act: "Each opponent loses all counters." (ruling: "Counters that players
//!   could have include energy counters, experience counters, poison counters, rad
//!   counters, and ticket counters.")
//! - Izzet Generatorium: "{T}: Draw a card. Activate only if you've paid or lost four
//!   or more {E} this turn." (CR 602.1b + CR 602.5: the restriction gates activation.)

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::AbilityKind;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const FINAL_ACT: &str = "Choose one or more \u{2014}\n\
\u{2022} Destroy all creatures.\n\
\u{2022} Destroy all planeswalkers.\n\
\u{2022} Destroy all battles.\n\
\u{2022} Exile all graveyards.\n\
\u{2022} Each opponent loses all counters.";
/// Final Act's "Each opponent loses all counters." mode, in printed order.
const LOSES_ALL_COUNTERS_MODE: usize = 4;
const IZZET_GENERATORIUM: &str =
    "If you would get one or more {E} (energy counters), you get that many plus one {E} instead.\n\
{T}: Draw a card. Activate only if you've paid or lost four or more {E} this turn.";
const LONGTUSK_CUB: &str = "Whenever this creature deals combat damage to a player, you get {E}{E} (two energy counters).\nPay {E}{E}: Put a +1/+1 counter on this creature.";

fn energy(runner: &GameRunner, player: PlayerId) -> u32 {
    runner.state().players[player.0 as usize].energy
}

fn paid_or_lost(runner: &GameRunner, player: PlayerId) -> u32 {
    runner.state().players[player.0 as usize].energy_paid_or_lost_this_turn
}

fn hand_size(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].hand.len()
}

fn tapped(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id].tapped
}

/// Izzet Generatorium's "{T}: Draw a card." ability: its only activated ability. The
/// ability index is the position among all the card's abilities, so it is looked up
/// by kind rather than assumed.
fn draw_ability(runner: &GameRunner, generatorium: ObjectId) -> usize {
    let activated: Vec<usize> = runner.state().objects[&generatorium]
        .abilities
        .iter()
        .enumerate()
        .filter(|(_, ability)| matches!(ability.kind, AbilityKind::Activated))
        .map(|(index, _)| index)
        .collect();
    assert_eq!(
        activated.len(),
        1,
        "Izzet Generatorium has exactly one activated ability"
    );
    activated[0]
}

fn activate_generatorium(generatorium: ObjectId, ability_index: usize) -> GameAction {
    GameAction::ActivateAbility {
        source_id: generatorium,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    }
}

fn add_final_act(scenario: &mut GameScenario) -> ObjectId {
    // Scaffolding (not under test): Final Act costs {0} so no mana setup is needed.
    scenario
        .add_spell_to_hand_from_oracle(P0, "Final Act", false, FINAL_ACT)
        .with_mana_cost(ManaCost::generic(0))
        .id()
}

fn add_generatorium(scenario: &mut GameScenario, controller: PlayerId) -> ObjectId {
    scenario
        .add_artifact_from_oracle(controller, "Izzet Generatorium", IZZET_GENERATORIUM)
        .id()
}

fn assert_priority_with_empty_stack(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty(), "the stack must be empty");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected a priority window, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 122.1 + CR 107.14: Final Act's "Each opponent loses all counters" removes the
/// opponent's energy with its poison counters, the removal counts as energy lost this
/// turn, and the caster (not an opponent) keeps their energy.
#[test]
fn final_act_each_opponent_loses_energy_and_it_counts_as_lost() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let final_act = add_final_act(&mut scenario);
    let mut runner = scenario.build();
    runner.state_mut().players[P1.0 as usize].energy = 3;
    runner.state_mut().players[P1.0 as usize].poison_counters = 2;
    runner.state_mut().players[P0.0 as usize].energy = 4;

    runner
        .cast(final_act)
        .modes(&[LOSES_ALL_COUNTERS_MODE])
        .resolve();

    assert_eq!(
        energy(&runner, P1),
        0,
        "the opponent loses every energy counter"
    );
    assert_eq!(runner.state().players[P1.0 as usize].poison_counters, 0);
    assert_eq!(
        paid_or_lost(&runner, P1),
        3,
        "losing energy counts toward energy paid or lost this turn"
    );
    assert_eq!(energy(&runner, P0), 4, "the caster is not an opponent");
    assert_eq!(paid_or_lost(&runner, P0), 0);
    assert_priority_with_empty_stack(&runner);
}

/// CR 602.5 + CR 107.14: Izzet Generatorium can't be activated until its controller has
/// paid or lost four or more {E} this turn; energy merely held doesn't count, and two
/// paid is not four.
#[test]
fn izzet_generatorium_needs_four_energy_paid_or_lost_this_turn() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let generatorium = add_generatorium(&mut scenario, P0);
    let cub = {
        let mut builder = scenario.add_creature_from_oracle(P0, "Longtusk Cub", 2, 2, LONGTUSK_CUB);
        builder.with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        });
        builder.id()
    };
    scenario.add_card_to_library_top(P0, "Island");
    let mut runner = scenario.build();
    runner.state_mut().players[P0.0 as usize].energy = 6;
    let hand = hand_size(&runner, P0);
    let draw = draw_ability(&runner, generatorium);

    // Six energy held, none paid this turn: refused.
    assert!(
        runner
            .act(activate_generatorium(generatorium, draw))
            .is_err(),
        "energy held but not paid or lost this turn does not satisfy the restriction"
    );
    assert!(!tapped(&runner, generatorium));
    assert_eq!(hand_size(&runner, P0), hand);

    // CR 107.14: paying {E}{E} removes two energy counters; two is not four.
    runner.activate(cub, 0).resolve();
    assert_eq!(paid_or_lost(&runner, P0), 2);
    assert!(
        runner
            .act(activate_generatorium(generatorium, draw))
            .is_err(),
        "two energy paid this turn is fewer than four"
    );
    assert!(!tapped(&runner, generatorium));
    assert_eq!(hand_size(&runner, P0), hand);

    runner.activate(cub, 0).resolve();
    assert_eq!(paid_or_lost(&runner, P0), 4);
    assert_eq!(energy(&runner, P0), 2);

    runner.activate(generatorium, draw).resolve();
    assert!(tapped(&runner, generatorium));
    assert_eq!(
        hand_size(&runner, P0),
        hand + 1,
        "Generatorium draws a card"
    );
    assert_priority_with_empty_stack(&runner);
}

/// CR 107.14 + CR 122.1 + CR 602.5: energy lost to Final Act counts for Izzet
/// Generatorium exactly as paid energy does, and the restriction reads the tally of
/// the player activating it, not the spell's caster.
#[test]
fn izzet_generatorium_counts_energy_lost_to_final_act() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let final_act = add_final_act(&mut scenario);
    let generatorium = add_generatorium(&mut scenario, P1);
    scenario.add_card_to_library_top(P1, "Island");
    let mut runner = scenario.build();
    runner.state_mut().players[P1.0 as usize].energy = 4;
    runner.state_mut().players[P0.0 as usize].energy = 2;
    let hand = hand_size(&runner, P1);
    let draw = draw_ability(&runner, generatorium);

    let mut commit = runner
        .cast(final_act)
        .modes(&[LOSES_ALL_COUNTERS_MODE])
        .commit();
    commit
        .act(GameAction::PassPriority)
        .expect("Final Act's caster passes priority");
    assert!(
        matches!(commit.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "the opponent receives priority with Final Act on the stack"
    );
    // Four energy held, none paid or lost yet: refused.
    assert!(
        commit
            .act(activate_generatorium(generatorium, draw))
            .is_err(),
        "energy held but not yet lost does not satisfy the restriction"
    );
    assert!(!commit.state().objects[&generatorium].tapped);
    assert_eq!(commit.state().players[P1.0 as usize].hand.len(), hand);
    commit
        .act(GameAction::PassPriority)
        .expect("the opponent passes and Final Act resolves");

    assert_eq!(energy(&runner, P1), 0);
    assert_eq!(paid_or_lost(&runner, P1), 4);
    assert_eq!(energy(&runner, P0), 2, "the caster is not an opponent");
    assert_eq!(paid_or_lost(&runner, P0), 0);
    assert_priority_with_empty_stack(&runner);

    runner
        .act(GameAction::PassPriority)
        .expect("the active player passes on an empty stack");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "the opponent receives priority on the empty stack"
    );
    runner.activate(generatorium, draw).resolve();
    assert!(tapped(&runner, generatorium));
    assert_eq!(
        hand_size(&runner, P1),
        hand + 1,
        "Generatorium draws a card"
    );
}
