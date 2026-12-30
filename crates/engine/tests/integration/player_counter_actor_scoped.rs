//! phase issue #11065: the player who controls an "each player/opponent gets
//! ... counters" spell is the one putting those counters, not each recipient.
//! CR 614.1a replacements that care who puts counters (Vorinclex, Monstrous
//! Raider) must see that player.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::{PlayerCounterKind, PlayerId};

const VORINCLEX: &str = "Trample, haste\nIf you would put one or more counters on a permanent or player, put twice that many of each of those kinds of counters on that permanent or player instead.\nIf an opponent would put one or more counters on a permanent or player, they put half that many of each of those kinds of counters on that permanent or player instead, rounded down.";

const PROLOGUE: &str = "Each opponent gets a poison counter.\nDraw a card.";
const ICHOR_RATS: &str = "Infect\nWhen this creature enters, each player gets a poison counter.";

/// `vorinclex` controls Vorinclex and P0 casts Prologue to Phyresis for free.
fn p0_casts_prologue(vorinclex: PlayerId) -> GameRunner {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(vorinclex, "Vorinclex, Monstrous Raider", 6, 6, VORINCLEX);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Prologue to Phyresis", false, PROLOGUE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    runner.cast(spell).resolve();
    runner
}

fn counters(runner: &GameRunner, player: PlayerId, kind: PlayerCounterKind) -> u32 {
    runner.state().players[player.0 as usize].player_counter(&kind)
}

#[test]
fn each_opponent_gets_poison_is_doubled_for_the_casters_vorinclex() {
    let runner = p0_casts_prologue(P0);
    assert_eq!(counters(&runner, P1, PlayerCounterKind::Poison), 2);
}

#[test]
fn each_opponent_gets_poison_is_halved_for_the_recipients_vorinclex() {
    let runner = p0_casts_prologue(P1);
    assert_eq!(counters(&runner, P1, PlayerCounterKind::Poison), 0);
}

#[test]
fn ichor_rats_gives_every_player_poison_from_its_controller() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Vorinclex, Monstrous Raider", 6, 6, VORINCLEX);
    let rats = scenario
        .add_creature_to_hand_from_oracle(P0, "Ichor Rats", 2, 1, ICHOR_RATS)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    runner.cast(rats).resolve();
    runner.advance_until_stack_empty();

    assert_eq!(counters(&runner, P0, PlayerCounterKind::Poison), 2);
    assert_eq!(counters(&runner, P1, PlayerCounterKind::Poison), 2);
}
