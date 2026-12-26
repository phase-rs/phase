//! A player leaving the game while another player's zone choice is open
//! (CR 104.3a + CR 800.4a) brings that choice back in line with the objects
//! still in the game, by what the choice's instruction does with the pick.
//!
//! Bolster (CR 701.39a) chooses among the creatures tied for least toughness,
//! so its candidates are recomputed from the live battlefield rather than
//! filtered: Elite Scaleguard gets both counters when the creatures it was
//! tied with leave, and a tie that is still open offers only the creatures
//! tied now.
//!
//! Plargg and Nassari's cast window covers only "the other cards exiled this
//! way" (CR 608.2c): when every nonland card exiled this way leaves with its
//! owner before the opponent chooses (CR 608.2d + CR 609.3), the window offers
//! nothing, and a card exiled on an earlier upkeep stays where it is.

use engine::game::engine::apply;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastOfferKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::left_the_game;

const P2: PlayerId = PlayerId(2);

/// Rise of the Dark Realms {7}{B}{B} Sorcery (Scryfall Oracle text).
const RISE_OF_THE_DARK_REALMS: &str =
    "Put all creature cards from all graveyards onto the battlefield under your control.";

/// Elite Scaleguard {4}{W} Creature — Human Soldier 2/3 (Scryfall Oracle text).
const ELITE_SCALEGUARD: &str = "When this creature enters, bolster 2. (Choose a creature with the least toughness among creatures you control and put two +1/+1 counters on it.)\nWhenever a creature you control with a +1/+1 counter on it attacks, tap target creature defending player controls.";

/// Pinion Feast {4}{G} Instant (Scryfall Oracle text).
const PINION_FEAST: &str = "Destroy target creature with flying. Bolster 2. (Choose a creature with the least toughness among creatures you control and put two +1/+1 counters on it.)";

/// Plargg and Nassari {3}{R}{R} Legendary Creature — Orc Wizard 5/5 (Scryfall
/// Oracle text).
const PLARGG_AND_NASSARI: &str = "At the beginning of your upkeep, each player exiles cards from the top of their library until they exile a nonland card. An opponent chooses a nonland card exiled this way. You may cast up to two spells from among the other cards exiled this way without paying their mana costs.";

/// CR 104.3a: `player` concedes, which they may do at any time.
fn concede(runner: &mut GameRunner, player: PlayerId) {
    apply(
        runner.state_mut(),
        player,
        GameAction::Concede { player_id: player },
    )
    .expect("a player may concede at any time");
}

/// Pass priority, declaring no attackers or blockers and ordering triggers in
/// identity order, until `reached` holds. Panics on any other prompt, and when
/// `what` is not reached within 96 actions.
fn pass_until(runner: &mut GameRunner, what: &str, reached: impl Fn(&GameRunner) -> bool) {
    for _ in 0..96 {
        if reached(runner) {
            return;
        }
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
                continue;
            }
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: Vec::new(),
                bands: Vec::new(),
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: Vec::new(),
            },
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("the pass is accepted");
                continue;
            }
            other => panic!("unexpected prompt before {what}: {other:?}"),
        };
        runner.act(action).expect("the game advances");
    }
    panic!(
        "{what} never came: stuck in {:?} waiting for {:?}",
        runner.state().phase,
        runner.state().waiting_for
    );
}

fn sorted(mut ids: Vec<ObjectId>) -> Vec<ObjectId> {
    ids.sort();
    ids
}

fn plus_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

/// The active player holds priority on an empty stack with no live
/// resolution: the instruction finished (CR 117.3b).
fn assert_resolution_finished(runner: &GameRunner) {
    let state = runner.state();
    assert_eq!(
        state.waiting_for,
        WaitingFor::Priority {
            player: state.active_player
        },
        "the active player receives priority once the ability has resolved"
    );
    assert!(state.stack.is_empty(), "the stack is empty");
    assert!(state.resolution_stack.is_empty(), "no resolution is live");
}

/// A three-player precombat main where P0 casts Rise of the Dark Realms,
/// returning P1's two Grizzly Bears under P0's control, then casts Elite
/// Scaleguard, whose bolster 2 finds the Bears tied for least toughness and
/// asks P0 to choose. Returns `(runner, scaleguard, bears)`.
fn bolster_tied_with_borrowed_bears(
    extra_p0_creature: Option<(&str, i32, i32)>,
) -> (GameRunner, ObjectId, Vec<ObjectId>, Option<ObjectId>) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let rise = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Rise of the Dark Realms",
            false,
            RISE_OF_THE_DARK_REALMS,
        )
        .id();
    let scaleguard = scenario
        .add_creature_to_hand_from_oracle(P0, "Elite Scaleguard", 2, 3, ELITE_SCALEGUARD)
        .id();
    let bears = vec![
        scenario
            .add_creature_to_graveyard(P1, "Grizzly Bears", 2, 2)
            .id(),
        scenario
            .add_creature_to_graveyard(P1, "Grizzly Bears", 2, 2)
            .id(),
    ];
    let extra = extra_p0_creature
        .map(|(name, power, toughness)| scenario.add_creature(P0, name, power, toughness).id());
    let mut runner = scenario.build();

    let _ = runner.cast(rise).resolve();
    for bear in &bears {
        let object = &runner.state().objects[bear];
        assert_eq!(object.zone, Zone::Battlefield, "Rise returned the Bears");
        assert_eq!(object.controller, P0, "under P0's control");
        assert_eq!(object.owner, P1, "still owned by P1");
    }

    let _ = runner.cast(scaleguard).resolve();
    pass_until(&mut runner, "the bolster choice", |runner| {
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        )
    });
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice {
            player,
            cards,
            count,
            ..
        } => {
            assert_eq!(*player, P0, "CR 701.39a: the bolster's controller chooses");
            assert_eq!(*count, 1);
            assert_eq!(
                sorted(cards.clone()),
                sorted(bears.clone()),
                "the Bears are tied for least toughness"
            );
        }
        other => panic!("expected the bolster choice, got {other:?}"),
    }
    (runner, scaleguard, bears, extra)
}

/// CR 800.4a + CR 701.39a: P1 concedes while P0 breaks Elite Scaleguard's
/// bolster tie between P1's two Grizzly Bears. The Bears leave the game with
/// their owner, so Elite Scaleguard is now the creature P0 controls with the
/// least toughness, and it gets both +1/+1 counters with no prompt.
#[test]
fn elite_scaleguard_gets_its_bolster_when_the_tied_bears_leave_with_their_owner() {
    let (mut runner, scaleguard, bears, _) = bolster_tied_with_borrowed_bears(None);

    concede(&mut runner, P1);

    for bear in &bears {
        assert!(
            left_the_game(runner.state(), *bear),
            "CR 800.4a: the Bears left the game with P1"
        );
    }
    assert_eq!(
        plus_counters(&runner, scaleguard),
        2,
        "CR 701.39a: the only creature left gets both counters"
    );
    assert_resolution_finished(&runner);
}

/// CR 800.4a + CR 701.39a: with Hill Giant (3/3) also on P0's side, the Bears
/// leaving makes Elite Scaleguard (2/3) and Hill Giant tied for least
/// toughness. The open bolster prompt offers exactly those two, rejects a
/// departed Bear, and puts both counters on the creature P0 chooses.
#[test]
fn an_open_bolster_choice_offers_only_the_creatures_tied_after_a_departure() {
    let (mut runner, scaleguard, bears, giant) =
        bolster_tied_with_borrowed_bears(Some(("Hill Giant", 3, 3)));
    let giant = giant.expect("Hill Giant is on P0's side");

    concede(&mut runner, P1);

    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
            assert_eq!(
                *player, P0,
                "P0 still breaks the tie, with no priority between"
            );
            assert_eq!(
                sorted(cards.clone()),
                sorted(vec![scaleguard, giant]),
                "CR 701.39a: only the creatures tied for least toughness now"
            );
        }
        other => panic!("expected the refreshed bolster choice, got {other:?}"),
    }
    assert!(
        runner
            .act(GameAction::SelectCards {
                cards: vec![bears[0]],
            })
            .is_err(),
        "a Bear that left the game can't be chosen"
    );
    runner
        .act(GameAction::SelectCards { cards: vec![giant] })
        .expect("P0 chooses Hill Giant");

    assert_eq!(
        plus_counters(&runner, giant),
        2,
        "Hill Giant got both counters"
    );
    assert_eq!(plus_counters(&runner, scaleguard), 0);
    assert_resolution_finished(&runner);
}

/// CR 701.39a: Pinion Feast's bolster chooses among the creatures its
/// controller controls, never the flyer the spell targeted. Whether the flyer
/// is destroyed (Serra Angel) or survives as indestructible (Darksteel
/// Gargoyle), P0's Grizzly Bears (the least toughness) gets both counters and
/// the flyer gets none.
#[test]
fn pinion_feast_bolsters_your_creature_not_the_flyer_it_targeted() {
    for indestructible in [false, true] {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let feast = scenario
            .add_spell_to_hand_from_oracle(P0, "Pinion Feast", true, PINION_FEAST)
            .id();
        let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
        let flyer = if indestructible {
            let mut gargoyle = scenario.add_creature(P1, "Darksteel Gargoyle", 3, 3);
            gargoyle.flying();
            gargoyle.indestructible();
            gargoyle.id()
        } else {
            let mut angel = scenario.add_creature(P1, "Serra Angel", 4, 4);
            angel.flying();
            angel.id()
        };
        let mut runner = scenario.build();

        let _ = runner.cast(feast).target_object(flyer).resolve();

        assert_eq!(
            runner.state().objects[&flyer].zone,
            if indestructible {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            }
        );
        assert_eq!(
            plus_counters(&runner, flyer),
            0,
            "the flyer is not bolstered"
        );
        assert_eq!(
            plus_counters(&runner, bears),
            2,
            "CR 701.39a: the creature P0 controls with the least toughness"
        );
        assert_eq!(plus_counters(&runner, giant), 0);
        assert_resolution_finished(&runner);
    }
}

/// Answer the opponent-chooser prompt of Plargg and Nassari's trigger.
fn choose_choosing_opponent(runner: &mut GameRunner, opponent: PlayerId) {
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneOpponentChooser { player, .. } => {
            assert_eq!(
                *player, P0,
                "Plargg and Nassari's controller picks the opponent"
            )
        }
        other => panic!("expected the choice of an opponent, got {other:?}"),
    }
    runner
        .act(GameAction::ChooseZoneOpponentChooser { opponent })
        .expect("the opponent is chosen");
}

/// A three-player game where P0 controls Plargg and Nassari and has passed
/// P0's first upkeep with it: P2's Hill Giant was exiled, P1 chose P0's card,
/// and P0 cast nothing, so Hill Giant stays in exile, linked to Plargg and
/// Nassari. On P0's next upkeep P0 and P2 exile only a land; P1 exiles
/// `p1_second_upkeep_nonland` (a nonland card) when it is set, and otherwise a
/// land too. Returns `(runner, giant, p1_second)` with the second trigger
/// resolving.
fn plargg_second_upkeep(p1_second_upkeep_nonland: bool) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Plargg and Nassari", 5, 4, PLARGG_AND_NASSARI);
    // Libraries, bottom card first. P0: the first upkeep's nonland card, the
    // card drawn that turn, then only a land for the second upkeep.
    scenario.add_land_to_library_top(P0, "Mountain");
    scenario.add_card_to_library_top(P0, "P0 Draw");
    let p0_first = scenario
        .add_creature_to_library_top(P0, "Runeclaw Bear", 2, 2)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    // P1: a draw, the first upkeep's card, a draw, the second upkeep's card.
    let p1_second = if p1_second_upkeep_nonland {
        scenario
            .add_creature_to_library_top(P1, "Grizzly Bears", 2, 2)
            .with_mana_cost(ManaCost::generic(2))
            .id()
    } else {
        scenario.add_land_to_library_top(P1, "Island").id()
    };
    scenario.add_card_to_library_top(P1, "P1 Draw 2");
    let p1_first = scenario
        .add_creature_to_library_top(P1, "Gray Ogre", 2, 2)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    scenario.add_card_to_library_top(P1, "P1 Draw 1");
    // P2: a draw, the first upkeep's Hill Giant, a draw, then only a land.
    scenario.add_land_to_library_top(P2, "Swamp");
    scenario.add_card_to_library_top(P2, "P2 Draw 2");
    let giant = scenario
        .add_creature_to_library_top(P2, "Hill Giant", 3, 3)
        .with_mana_cost(ManaCost::generic(4))
        .id();
    scenario.add_card_to_library_top(P2, "P2 Draw 1");
    let mut runner = scenario.build();

    // P0's next upkeep: the first trigger.
    pass_until(
        &mut runner,
        "P0's first Plargg and Nassari trigger",
        |runner| {
            matches!(
                runner.state().waiting_for,
                WaitingFor::ChooseFromZoneOpponentChooser { .. }
            )
        },
    );
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    choose_choosing_opponent(&mut runner, P1);
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
            assert_eq!(*player, P1);
            assert_eq!(
                sorted(cards.clone()),
                sorted(vec![p0_first, p1_first, giant])
            );
        }
        other => panic!("expected P1's choice of a nonland card, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards {
            cards: vec![p0_first],
        })
        .expect("P1 chooses P0's card");
    match &runner.state().waiting_for {
        WaitingFor::CastOffer {
            player,
            kind: CastOfferKind::FreeCastWindow { candidates, .. },
        } => {
            assert_eq!(*player, P0);
            assert!(candidates.contains(&giant), "Hill Giant may be cast");
        }
        other => panic!("expected the first upkeep's cast window, got {other:?}"),
    }
    runner
        .act(GameAction::FreeCastWindowChoice { selection: None })
        .expect("P0 casts nothing");
    assert_eq!(
        runner.state().objects[&giant].zone,
        Zone::Exile,
        "Hill Giant stays exiled"
    );

    // P0's following upkeep: its trigger resolves until it asks for input or,
    // having exiled P1's card, finishes.
    let first_upkeep_turn = runner.state().turn_number;
    pass_until(
        &mut runner,
        "P0's second Plargg and Nassari trigger",
        |runner| {
            let state = runner.state();
            let exiled = state
                .objects
                .get(&p1_second)
                .is_some_and(|object| object.zone == Zone::Exile);
            state.turn_number > first_upkeep_turn
                && state.active_player == P0
                && state.phase == Phase::Upkeep
                && (!matches!(state.waiting_for, WaitingFor::Priority { .. })
                    || (exiled && state.stack.is_empty()))
        },
    );
    (runner, giant, p1_second)
}

/// CR 800.4a + CR 608.2c + CR 609.3: Plargg and Nassari's cast window covers
/// only the cards exiled by the current resolution. On P0's second upkeep P1's
/// card is the only nonland card exiled; P0 has P2 choose, and P1 concedes
/// while P2 is choosing, taking that card out of the game. Nothing is left to
/// choose or cast, so the ability finishes with no cast offer and the Hill
/// Giant exiled on the earlier upkeep stays in exile.
#[test]
fn plargg_and_nassari_offers_nothing_when_this_upkeeps_batch_leaves_with_its_owner() {
    let (mut runner, giant, p1_second) = plargg_second_upkeep(true);
    choose_choosing_opponent(&mut runner, P2);
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
            assert_eq!(*player, P2);
            assert_eq!(cards, &vec![p1_second], "only P1's card is nonland");
        }
        other => panic!("expected P2's choice of a nonland card, got {other:?}"),
    }

    // P1 concedes while P2 is choosing: P1's card leaves the game.
    concede(&mut runner, P1);

    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::CastOffer { .. }),
        "nothing exiled this upkeep is left to cast, got {:?}",
        runner.state().waiting_for
    );
    assert_resolution_finished(&runner);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(
        runner.state().objects[&giant].zone,
        Zone::Exile,
        "the card exiled on the earlier upkeep stays in exile"
    );
}

/// CR 608.2c + CR 609.3: the same window when the upkeep exiles no nonland
/// card at all. No opponent has a card to choose and nothing exiled this way
/// can be cast, so the ability finishes with no cast offer, and the cards
/// exiled on the earlier upkeep stay in exile.
#[test]
fn plargg_and_nassari_offers_nothing_when_this_upkeep_exiles_no_nonland_card() {
    let (runner, giant, p1_second) = plargg_second_upkeep(false);

    assert_eq!(
        runner.state().objects[&p1_second].zone,
        Zone::Exile,
        "the second upkeep exiled P1's land"
    );
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::CastOffer { .. }),
        "nothing exiled this upkeep can be cast, got {:?}",
        runner.state().waiting_for
    );
    assert_resolution_finished(&runner);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(
        runner.state().objects[&giant].zone,
        Zone::Exile,
        "the card exiled on the earlier upkeep stays in exile"
    );
}
