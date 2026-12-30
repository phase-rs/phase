//! phase issue #10843: in Two-Headed Giant, poison counters are shared by the
//! team, so proliferate may give a team only one more poison counter
//! (CR 701.34b) and a teammate of a poisoned player has poison to proliferate
//! (CR 810.10d).

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::{PlayerCounterKind, PlayerId};

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);
const STEADY_PROGRESS: &str = "Proliferate. (Choose any number of permanents and/or players, then give each another counter of each kind already there.)\nDraw a card.";

/// P0 and P1 face P2 and P3. Casts Steady Progress for free as P0 and stops at its
/// choice, returning who is offered.
fn proliferate_against(
    p2_poison: u32,
    p3_poison: u32,
    experience: &[PlayerId],
) -> (GameRunner, Vec<TargetRef>) {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Steady Progress", true, STEADY_PROGRESS)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    let players = &mut runner.state_mut().players;
    players[P2.0 as usize].add_player_counters(&PlayerCounterKind::Poison, p2_poison);
    players[P3.0 as usize].add_player_counters(&PlayerCounterKind::Poison, p3_poison);
    for player in experience {
        players[player.0 as usize].add_player_counters(&PlayerCounterKind::Experience, 1);
    }
    let outcome = runner.cast(spell).resolve();
    let WaitingFor::ProliferateChoice { eligible, .. } = outcome.final_waiting_for() else {
        panic!("expected a proliferate choice");
    };
    let eligible = eligible.clone();
    (runner, eligible)
}

fn choose(runner: &mut GameRunner, players: &[PlayerId]) {
    runner
        .act(GameAction::SelectTargets {
            targets: players.iter().copied().map(TargetRef::Player).collect(),
        })
        .expect("proliferate selection");
}

fn poison(runner: &GameRunner, player: PlayerId) -> u32 {
    runner.state().players[player.0 as usize].poison_counters
}

fn experience(runner: &GameRunner, player: PlayerId) -> u32 {
    runner.state().players[player.0 as usize].player_counter(&PlayerCounterKind::Experience)
}

#[test]
fn choosing_both_heads_gives_the_team_one_poison_counter_to_the_first_chosen() {
    for order in [[P2, P3], [P3, P2]] {
        let (mut runner, _) = proliferate_against(3, 2, &[P2, P3]);
        choose(&mut runner, &order);

        let [first, second] = order;
        let before = |player| if player == P2 { 3 } else { 2 };
        assert_eq!(poison(&runner, first), before(first) + 1);
        assert_eq!(poison(&runner, second), before(second));
        // Counters the team does not share still go to each chosen player.
        assert_eq!(experience(&runner, P2), 2);
        assert_eq!(experience(&runner, P3), 2);
    }
}

#[test]
fn a_teammate_of_a_poisoned_player_can_be_given_the_poison_counter() {
    let (mut runner, eligible) = proliferate_against(3, 0, &[]);
    assert!(eligible.contains(&TargetRef::Player(P2)));
    assert!(eligible.contains(&TargetRef::Player(P3)));
    assert!(!eligible.contains(&TargetRef::Player(P0)));
    assert!(!eligible.contains(&TargetRef::Player(P1)));

    choose(&mut runner, &[P3]);

    assert_eq!(poison(&runner, P2), 3);
    assert_eq!(poison(&runner, P3), 1);
}
