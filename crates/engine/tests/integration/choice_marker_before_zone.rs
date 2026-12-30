//! CR 400.1 + CR 608.2d: "a creature card of their choice from their graveyard"
//! is picked by that player, from that player's graveyard only.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const VISIONS_OF_DREAD: &str = "Target opponent puts a creature card of their choice from their \
graveyard onto the battlefield under your control.";

#[test]
fn visions_of_dread_takes_a_creature_from_the_opponents_graveyard() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mine = scenario
        .add_creature_to_graveyard(P0, "Hill Giant", 3, 3)
        .id();
    let theirs = ["Grizzly Bears", "Air Elemental"]
        .map(|name| scenario.add_creature_to_graveyard(P1, name, 2, 2).id());
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Visions of Dread", false, VISIONS_OF_DREAD)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    runner.cast(spell).target_player(P1).resolve();
    let WaitingFor::EffectZoneChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!("no pick: {:?}", runner.state().waiting_for);
    };
    assert_eq!(*player, P1);
    let mut offered = cards.to_vec();
    offered.sort();
    assert_eq!(offered, theirs);
    runner
        .act(GameAction::SelectCards {
            cards: vec![theirs[1]],
        })
        .expect("the opponent picks a creature card");
    let taken = &runner.state().objects[&theirs[1]];
    assert_eq!((taken.zone, taken.controller), (Zone::Battlefield, P0));
    assert_eq!(runner.state().objects[&mine].zone, Zone::Graveyard);
}
