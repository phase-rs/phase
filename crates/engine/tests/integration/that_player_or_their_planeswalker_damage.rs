//! "~ deals damage to that player or a planeswalker that player controls" (#9846).
//!
//! The player is already determined (chosen at random, or the enchanted player
//! whose upkeep it is) and nothing is targeted (CR 115.10a). "That player" in the
//! second recipient is that same player (CR 608.2c), and the ability's
//! controller chooses between the player and that player's planeswalkers while
//! the ability resolves (CR 608.2d).

use engine::game::effects::attach::attach_to_player;
use engine::game::keywords::has_hexproof;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::trigger_index::reindex_object_triggers;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const P2: PlayerId = PlayerId(2);

const VIAL_SMASHER: &str = "Whenever you cast your first spell each turn, choose an opponent at random. Vial Smasher deals damage equal to that spell's mana value to that player or a planeswalker that player controls.\nPartner (You can have two commanders if both have partner.)";
const CURSE_OF_THE_PIERCED_HEART: &str = "Enchant player\nAt the beginning of enchanted player's upkeep, this Aura deals 1 damage to that player or a planeswalker that player controls.";
const DIVINATION: &str = "Draw two cards.";
const SHALAI: &str = "Flying\nYou, planeswalkers you control, and other creatures you control have hexproof.\n{4}{G}{G}: Put a +1/+1 counter on each creature you control.";
const JACE_BELEREN: &str = "[+2]: Each player draws a card.\n[\u{2212}1]: Target player draws a card.\n[\u{2212}10]: Target player mills twenty cards.";
const LILIANA_VESS: &str = "[+1]: Target player discards a card.\n[\u{2212}2]: Search your library for a card, then shuffle and put that card on top.\n[\u{2212}8]: Put all creature cards from all graveyards onto the battlefield under your control.";
const CHANDRA_NALAAR: &str = "[+1]: Chandra Nalaar deals 1 damage to target player or planeswalker.\n[\u{2212}X]: Chandra Nalaar deals X damage to target creature.\n[\u{2212}8]: Chandra Nalaar deals 10 damage to target player or planeswalker and each creature that player or that planeswalker's controller controls.";

fn walker(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    subtype: &str,
    loyalty: u32,
    oracle: &str,
    cost: ManaCost,
) -> ObjectId {
    scenario
        .add_planeswalker_from_oracle(player, name, subtype, loyalty, oracle)
        .with_mana_cost(cost)
        .id()
}

fn cost(generic: u32, shards: Vec<ManaCostShard>) -> ManaCost {
    ManaCost::Cost { shards, generic }
}

fn loyalty(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Loyalty)
        .copied()
        .unwrap_or(0)
}

fn lives(runner: &GameRunner) -> Vec<i32> {
    runner.state().players.iter().map(|p| p.life).collect()
}

/// The pending recipient prompt: who chooses, and among what.
fn prompt(runner: &GameRunner) -> (PlayerId, Vec<TargetRef>) {
    match &runner.state().waiting_for {
        WaitingFor::ChooseObjectsSelection {
            player,
            eligible,
            min,
            max,
            ..
        } => {
            assert_eq!((*min, *max), (1, Some(1)));
            (*player, eligible.clone())
        }
        other => panic!("expected the recipient prompt, got {other:?}"),
    }
}

fn pick(runner: &mut GameRunner, target: TargetRef) {
    runner
        .act(GameAction::SelectTargets {
            targets: vec![target],
        })
        .unwrap_or_else(|error| panic!("the pick must be accepted: {error:?}"));
}

/// Three players: P0 has Vial Smasher and Jace Beleren. With
/// `opposing_walkers`, each opponent has one planeswalker.
struct Smasher {
    runner: GameRunner,
    divination: ObjectId,
    own_walker: ObjectId,
    opposing: Vec<(PlayerId, ObjectId)>,
}

impl Smasher {
    /// The chosen opponent and their planeswalker, read from the prompt: the
    /// controller is asked, and offered exactly one opponent and only that
    /// opponent's planeswalker.
    fn chosen(&self) -> (PlayerId, ObjectId) {
        let (chooser, eligible) = prompt(&self.runner);
        assert_eq!(chooser, P0, "the ability's controller chooses");
        let &(player, walker) = self
            .opposing
            .iter()
            .find(|(player, _)| eligible.contains(&TargetRef::Player(*player)))
            .expect("one opponent is offered");
        assert_eq!(
            eligible,
            vec![TargetRef::Object(walker), TargetRef::Player(player)]
        );
        (player, walker)
    }

    fn divination_is_on_the_stack(&self) -> bool {
        self.runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == self.divination)
    }
}

fn smasher(opposing_walkers: bool, shalai: bool) -> Smasher {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Vial Smasher the Fierce", 2, 3, VIAL_SMASHER);
    let own_walker = walker(
        &mut scenario,
        P0,
        "Jace Beleren",
        "Jace",
        3,
        JACE_BELEREN,
        cost(1, vec![ManaCostShard::Blue, ManaCostShard::Blue]),
    );
    let mut opposing = Vec::new();
    if opposing_walkers {
        let liliana = walker(
            &mut scenario,
            P1,
            "Liliana Vess",
            "Liliana",
            5,
            LILIANA_VESS,
            cost(3, vec![ManaCostShard::Black, ManaCostShard::Black]),
        );
        let chandra = walker(
            &mut scenario,
            P2,
            "Chandra Nalaar",
            "Chandra",
            6,
            CHANDRA_NALAAR,
            cost(3, vec![ManaCostShard::Red, ManaCostShard::Red]),
        );
        opposing = vec![(P1, liliana), (P2, chandra)];
    }
    if shalai {
        for player in [P1, P2] {
            scenario.add_creature_from_oracle(player, "Shalai, Voice of Plenty", 3, 4, SHALAI);
        }
    }
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    // Other permanents of the chosen opponent, which must never be offered.
    for player in [P1, P2] {
        scenario.add_basic_land(player, ManaColor::Green);
        scenario.add_creature(player, "Grizzly Bears", 2, 2);
    }
    for _ in 0..6 {
        scenario.add_card_to_library_top(P0, "Island");
    }
    let divination = scenario
        .add_spell_to_hand_from_oracle(P0, "Divination", false, DIVINATION)
        .with_mana_cost(cost(2, vec![ManaCostShard::Blue]))
        .id();
    let mut runner = scenario.build();
    runner.cast(divination).commit();
    runner.advance_until_stack_empty();
    Smasher {
        runner,
        divination,
        own_walker,
        opposing,
    }
}

#[test]
fn vial_smasher_damages_the_chosen_opponents_planeswalker() {
    let mut board = smasher(true, false);
    let (_, picked) = board.chosen();
    let (life, own) = (lives(&board.runner), board.own_walker);
    let before: Vec<u32> = board
        .opposing
        .iter()
        .map(|&(_, id)| loyalty(&board.runner, id))
        .collect();
    let own_before = loyalty(&board.runner, own);

    pick(&mut board.runner, TargetRef::Object(picked));

    for (&(_, id), before) in board.opposing.iter().zip(before) {
        let lost = if id == picked { 3 } else { 0 };
        assert_eq!(loyalty(&board.runner, id), before - lost);
    }
    assert_eq!(loyalty(&board.runner, own), own_before);
    assert_eq!(lives(&board.runner), life);
    assert!(
        board.divination_is_on_the_stack(),
        "the trigger resolves before the spell that caused it"
    );
}

#[test]
fn vial_smasher_damages_the_chosen_opponent() {
    let mut board = smasher(true, false);
    let (player, _) = board.chosen();
    let life = lives(&board.runner);
    let walkers: Vec<ObjectId> = board
        .opposing
        .iter()
        .map(|&(_, id)| id)
        .chain([board.own_walker])
        .collect();
    let before: Vec<u32> = walkers
        .iter()
        .map(|&id| loyalty(&board.runner, id))
        .collect();

    pick(&mut board.runner, TargetRef::Player(player));

    for (index, total) in lives(&board.runner).into_iter().enumerate() {
        let lost = if index == usize::from(player.0) { 3 } else { 0 };
        assert_eq!(total, life[index] - lost);
    }
    let after: Vec<u32> = walkers
        .iter()
        .map(|&id| loyalty(&board.runner, id))
        .collect();
    assert_eq!(after, before);
}

/// CR 115.10a: nothing is targeted, so hexproof does not restrict the choice.
#[test]
fn hexproof_does_not_restrict_the_recipient_choice() {
    let mut board = smasher(true, true);
    evaluate_layers(board.runner.state_mut());
    let (player, picked) = board.chosen();
    assert!(
        has_hexproof(&board.runner.state().objects[&picked]),
        "reach-guard: the offered planeswalker has hexproof"
    );
    let before = loyalty(&board.runner, picked);
    pick(&mut board.runner, TargetRef::Object(picked));
    assert_eq!(loyalty(&board.runner, picked), before - 3, "{player:?}");
}

#[test]
fn vial_smasher_without_opposing_planeswalkers_damages_one_opponent() {
    let board = smasher(false, false);
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ),
        "{:?}",
        board.runner.state().waiting_for
    );
    assert!(board.runner.state().stack.is_empty());
    let mut opponents = [board.runner.life(P1), board.runner.life(P2)];
    opponents.sort_unstable();
    assert_eq!(opponents, [17, 20]);
    assert_eq!(board.runner.life(P0), 20);
}

#[test]
fn recipients_outside_the_offered_pool_are_rejected() {
    let mut board = smasher(true, false);
    let (player, _) = board.chosen();
    let &(other, _) = board
        .opposing
        .iter()
        .find(|(candidate, _)| *candidate != player)
        .expect("a second opponent");
    let offered = prompt(&board.runner);

    for illegal in [
        TargetRef::Object(board.own_walker),
        TargetRef::Player(other),
    ] {
        assert!(board
            .runner
            .act(GameAction::SelectTargets {
                targets: vec![illegal],
            })
            .is_err());
        assert_eq!(prompt(&board.runner), offered, "the prompt stays");
    }
}

/// Curse of the Pierced Heart, controlled by P0, at `enchanted`'s upkeep. Each
/// listed player has a planeswalker.
struct Curse {
    runner: GameRunner,
    walkers: Vec<ObjectId>,
}

fn curse(enchanted: PlayerId, walker_owners: &[PlayerId]) -> Curse {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    let curse = {
        let mut builder = scenario.add_creature_from_oracle(
            P0,
            "Curse of the Pierced Heart",
            0,
            0,
            CURSE_OF_THE_PIERCED_HEART,
        );
        builder.as_enchantment();
        builder.with_subtypes(vec!["Aura", "Curse"]);
        builder.id()
    };
    let walkers = walker_owners
        .iter()
        .map(|&player| {
            walker(
                &mut scenario,
                player,
                "Jace Beleren",
                "Jace",
                3,
                JACE_BELEREN,
                cost(1, vec![ManaCostShard::Blue, ManaCostShard::Blue]),
            )
        })
        .collect();
    for _ in 0..5 {
        scenario.add_card_to_library_top(P0, "Plains");
        scenario.add_card_to_library_top(P1, "Plains");
    }
    // Other permanents of the enchanted player, which must never be offered.
    scenario.add_basic_land(enchanted, ManaColor::Green);
    scenario.add_creature(enchanted, "Grizzly Bears", 2, 2);
    let mut runner = scenario.build();
    runner.state_mut().active_player = enchanted;
    runner.state_mut().priority_player = enchanted;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: enchanted };
    attach_to_player(runner.state_mut(), curse, enchanted);
    evaluate_layers(runner.state_mut());
    reindex_object_triggers(runner.state_mut(), curse);
    runner.advance_to_upkeep();
    assert!(
        runner.state().stack.iter().any(|e| e.source_id == curse),
        "reach-guard: the upkeep trigger is on the stack"
    );
    runner.advance_until_stack_empty();
    Curse { runner, walkers }
}

/// CR 608.2d: the Curse's controller chooses, even in the opponent's upkeep.
#[test]
fn curse_controller_chooses_between_the_enchanted_player_and_their_planeswalker() {
    for pick_walker in [true, false] {
        let mut board = curse(P1, &[P0, P1]);
        let (own, theirs) = (board.walkers[0], board.walkers[1]);
        assert_eq!(
            prompt(&board.runner),
            (P0, vec![TargetRef::Object(theirs), TargetRef::Player(P1)])
        );
        let answer = if pick_walker {
            TargetRef::Object(theirs)
        } else {
            TargetRef::Player(P1)
        };
        pick(&mut board.runner, answer);
        assert_eq!(
            loyalty(&board.runner, theirs),
            if pick_walker { 2 } else { 3 }
        );
        assert_eq!(board.runner.life(P1), if pick_walker { 20 } else { 19 });
        assert_eq!(loyalty(&board.runner, own), 3);
        assert_eq!(board.runner.life(P0), 20);
    }
}

#[test]
fn curse_without_an_enchanted_players_planeswalker_damages_that_player() {
    let board = curse(P1, &[P0]);
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ),
        "{:?}",
        board.runner.state().waiting_for
    );
    assert_eq!(board.runner.life(P1), 19);
    assert_eq!(board.runner.life(P0), 20);
    assert_eq!(loyalty(&board.runner, board.walkers[0]), 3);
}

#[test]
fn a_curse_on_its_controller_offers_that_player_and_their_planeswalker() {
    for pick_walker in [true, false] {
        let mut board = curse(P0, &[P0]);
        let own = board.walkers[0];
        assert_eq!(
            prompt(&board.runner),
            (P0, vec![TargetRef::Object(own), TargetRef::Player(P0)])
        );
        let answer = if pick_walker {
            TargetRef::Object(own)
        } else {
            TargetRef::Player(P0)
        };
        pick(&mut board.runner, answer);
        assert_eq!(loyalty(&board.runner, own), if pick_walker { 2 } else { 3 });
        assert_eq!(board.runner.life(P0), if pick_walker { 20 } else { 19 });
        assert_eq!(board.runner.life(P1), 20);
    }
}
