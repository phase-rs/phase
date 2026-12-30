//! CR 400.1 + CR 608.2d: "a creature card of their choice from their graveyard"
//! is picked by that player, from that player's graveyard only.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::keywords::{Keyword, WardCost};
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const VISIONS_OF_DREAD: &str = "Target opponent puts a creature card of their choice from their graveyard onto the battlefield under your control.\nFlashback {8}{B}{B}. This spell costs {X} less to cast this way, where X is the greatest mana value of a commander you own on the battlefield or in the command zone. (You may cast this card from your graveyard for its flashback cost. Then exile it.)";
const TASHA: &str = "[+1]: Until your next turn, whenever a creature attacks you or Tasha, put a -1/-1 counter on that creature.\n[−2]: Target opponent puts a creature card of their choice from their graveyard onto the battlefield under your control. That creature gains ward {2}.\n[−6]: Target opponent reveals cards from the top of their library until they reveal three creature cards. Put those cards onto the battlefield under your control. That player puts the rest into their graveyard.";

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

/// Tasha's -2 in a three-player game. The opponent picks from their own
/// graveyard and the creature gains ward {2}. If they concede instead, their
/// cards leave with them (CR 800.4a): the ability finishes with nothing moved
/// (CR 609.3) before anyone gets priority (CR 117.2e).
#[test]
fn tasha_finishes_whether_the_opponent_picks_or_concedes() {
    for concedes in [false, true] {
        let mut scenario = GameScenario::new_n_player(3, 7);
        scenario.at_phase(Phase::PreCombatMain);
        let tasha = scenario
            .add_planeswalker_from_oracle(P0, "Tasha, Unholy Archmage", "Tasha", 4, TASHA)
            .id();
        let mine = scenario
            .add_creature_to_graveyard(P0, "Hill Giant", 3, 3)
            .id();
        let theirs = ["Grizzly Bears", "Air Elemental"]
            .map(|name| scenario.add_creature_to_graveyard(P1, name, 2, 2).id());
        let mut runner = scenario.build();

        runner.activate(tasha, 1).target_player(P1).resolve();
        let WaitingFor::EffectZoneChoice { player, cards, .. } = &runner.state().waiting_for else {
            panic!("no pick: {:?}", runner.state().waiting_for);
        };
        assert_eq!(*player, P1);
        let mut offered = cards.to_vec();
        offered.sort();
        assert_eq!(offered, theirs);

        if concedes {
            runner
                .act(GameAction::Concede { player_id: P1 })
                .expect("a player may concede at any time");
            assert!(theirs
                .iter()
                .all(|id| !runner.state().battlefield.contains(id)));
            assert!(
                !runner.state().objects[&tasha]
                    .has_keyword(&Keyword::Ward(WardCost::Mana(ManaCost::generic(2)))),
                "without a creature, nothing gains ward"
            );
        } else {
            runner
                .act(GameAction::SelectCards {
                    cards: vec![theirs[1]],
                })
                .expect("the opponent picks a creature card");
            let taken = &runner.state().objects[&theirs[1]];
            assert_eq!((taken.zone, taken.controller), (Zone::Battlefield, P0));
            assert!(taken.has_keyword(&Keyword::Ward(WardCost::Mana(ManaCost::generic(2)))));
        }
        let state = runner.state();
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
            "{:?}",
            state.waiting_for
        );
        assert!(state.stack.is_empty() && state.resolving_stack_entry.is_none());
        assert!(state.resolution_stack.is_empty(), "nothing stays parked");
        assert_eq!(state.objects[&mine].zone, Zone::Graveyard);
        assert!(state.battlefield.contains(&tasha));
        runner.pass_both_players();
    }
}

/// Tasha's controller concedes while the opponent is choosing. No creature can
/// enter under a departed player's control (CR 800.4b), so there is no legal
/// option left (CR 608.2d) and the ability finishes with nothing moved
/// (CR 609.3) without asking the opponent for an answer.
#[test]
fn tasha_finishes_when_her_controller_concedes_during_the_choice() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let tasha = scenario
        .add_planeswalker_from_oracle(P0, "Tasha, Unholy Archmage", "Tasha", 4, TASHA)
        .id();
    let theirs = ["Grizzly Bears", "Air Elemental"]
        .map(|name| scenario.add_creature_to_graveyard(P1, name, 2, 2).id());
    let mut runner = scenario.build();

    runner.activate(tasha, 1).target_player(P1).resolve();
    let WaitingFor::EffectZoneChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!("no pick: {:?}", runner.state().waiting_for);
    };
    assert_eq!((*player, cards.len()), (P1, 2));
    runner
        .act(GameAction::Concede { player_id: P0 })
        .expect("a player may concede at any time");

    let state = runner.state();
    let WaitingFor::Priority { player } = state.waiting_for else {
        panic!("the choice is still open: {:?}", state.waiting_for);
    };
    assert_ne!(player, P0, "a living player has priority");
    assert!(state.stack.is_empty() && state.resolving_stack_entry.is_none());
    assert!(state.resolution_stack.is_empty(), "nothing stays parked");
    for id in theirs {
        let card = &state.objects[&id];
        assert_eq!(card.zone, Zone::Graveyard);
        assert!(!card.has_keyword(&Keyword::Ward(WardCost::Mana(ManaCost::generic(2)))));
    }
    runner.pass_both_players();
}
