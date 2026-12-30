//! CR 700.2: "their graveyard" in a chosen mode names that mode's own target
//! player, whichever modes were chosen before it.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const DONNIE_AND_APRIL: &str = "When Donnie & April enter, choose one or both. Each mode must \
target a different player.\n\
• Target player draws two cards.\n\
• Target player returns an artifact, instant, or sorcery card from their graveyard to their hand.";

#[test]
fn donnie_and_april_second_mode_reads_its_own_player() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let [mine, theirs] = [P0, P1].map(|player| {
        [(); 2].map(|()| scenario.add_spell_to_graveyard(player, "Shock", true).id())
    });
    scenario.with_library_top(P0, &["A", "B", "C"]);
    let duo = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "Donnie & April, Adorkable Duo",
            2,
            2,
            DONNIE_AND_APRIL,
        )
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    runner.cast(duo).resolve();
    runner
        .act(GameAction::SelectModes {
            indices: vec![0, 1],
        })
        .expect("both modes are chosen");
    for player in [P0, P1] {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(player)),
            })
            .expect("each mode targets its player");
    }
    runner.advance_until_stack_empty();
    let WaitingFor::EffectZoneChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!("no pick: {:?}", runner.state().waiting_for);
    };
    assert_eq!(*player, P1);
    assert_eq!(cards.to_vec(), theirs.to_vec());
    runner
        .act(GameAction::SelectCards {
            cards: vec![theirs[0]],
        })
        .expect("the second mode's player picks a card");
    let zone = |id| runner.state().objects[&id].zone;
    assert_eq!(theirs.map(zone), [Zone::Hand, Zone::Graveyard]);
    assert_eq!(mine.map(zone), [Zone::Graveyard; 2]);
}
