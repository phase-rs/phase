//! phase issue #11065: the player who controls an "each player/opponent gets
//! ... counters" spell is the one putting those counters, not each recipient.
//! CR 614.1a replacements that care who puts counters (Vorinclex, Monstrous
//! Raider) must see that player.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::{PlayerCounterKind, PlayerId};

const VORINCLEX: &str = "Trample, haste\nIf you would put one or more counters on a permanent or player, put twice that many of each of those kinds of counters on that permanent or player instead.\nIf an opponent would put one or more counters on a permanent or player, they put half that many of each of those kinds of counters on that permanent or player instead, rounded down.";

const PROLOGUE: &str = "Each opponent gets a poison counter.\nDraw a card.";
const ICHOR_RATS: &str = "Infect\nWhen this creature enters, each player gets a poison counter.";

const TWINCAST: &str =
    "Copy target instant or sorcery spell. You may choose new targets for the copy.";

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

/// CR 707.10 + CR 109.5: the copy's controller puts its counters, not the
/// original's caster and not the recipient.
#[test]
fn an_opponents_copy_has_the_copier_put_the_counters() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P1, "Vorinclex, Monstrous Raider", 6, 6, VORINCLEX);
    let prologue = scenario
        .add_spell_to_hand_from_oracle(P0, "Prologue to Phyresis", true, PROLOGUE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let twincast = scenario
        .add_spell_to_hand_from_oracle(P1, "Twincast", true, TWINCAST)
        .with_mana_cost(ManaCost::zero())
        .id();
    // Both spells draw a card.
    for player in [P0, P1] {
        scenario.add_card_to_library_top(player, "Island");
    }
    let mut runner = scenario.build();

    runner.cast(prologue).commit();
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.cast(twincast).target_object(prologue).resolve();
    if matches!(runner.state().waiting_for, WaitingFor::CopyRetarget { .. }) {
        runner
            .act(GameAction::KeepAllCopyTargets)
            .expect("keep the copy's targets");
    }
    runner.advance_until_stack_empty();

    // P1's copy poisons P0, doubled by P1's own Vorinclex. P0's spell poisons
    // P1, halved because P0 is that Vorinclex controller's opponent.
    assert_eq!(counters(&runner, P0, PlayerCounterKind::Poison), 2);
    assert_eq!(counters(&runner, P1, PlayerCounterKind::Poison), 0);
}

/// CR 102.3 + CR 109.5: in Two-Headed Giant a teammate is not an opponent, and
/// a teammate's Vorinclex is not "you", so the counters arrive unchanged.
#[test]
fn a_teammates_vorinclex_leaves_the_casters_poison_alone() {
    const P2: PlayerId = PlayerId(2);
    const P3: PlayerId = PlayerId(3);
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P1, "Vorinclex, Monstrous Raider", 6, 6, VORINCLEX);
    let prologue = scenario
        .add_spell_to_hand_from_oracle(P0, "Prologue to Phyresis", true, PROLOGUE)
        .with_mana_cost(ManaCost::zero())
        .id();
    scenario.add_card_to_library_top(P0, "Island");
    let mut runner = scenario.build();

    runner.cast(prologue).resolve();

    for (player, poison) in [(P0, 0), (P1, 0), (P2, 1), (P3, 1)] {
        assert_eq!(counters(&runner, player, PlayerCounterKind::Poison), poison);
    }
}
