//! CR 800.4a: when a player leaves the game, all objects that player owns leave the game with
//! them. Outside the game is not a zone (CR 400.11), and nothing in the game can affect a card
//! there (CR 400.11c), so the leaver's cards are in no zone a query reads. An object the leaver
//! only controlled is exiled instead, and is an ordinary exiled card from then on.
//!
//! Pull from Eternity ("Put target face-up exiled card into its owner's graveyard.") and
//! Riftsweeper ("When this creature enters, choose target face-up exiled card. Its owner shuffles
//! it into their library.") read exile from both sides of that line.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{
    CastPaymentMode, GameState, PersistedGameState, WaitingFor, ZoneDeparture,
};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::{left_the_game, shared_card_db};

const P2: PlayerId = PlayerId(2);

/// P1 owns a card in every zone and controls P0's Hill Giant. P2 owns a card in exile. P0 holds
/// `spell` and has the lands for it.
struct Board {
    runner: GameRunner,
    spell: ObjectId,
    /// P1's cards, each with its name and where it is.
    owned: Vec<(ObjectId, &'static str, Zone)>,
    borrowed: ObjectId,
    survivors_exiled: ObjectId,
}

fn board(spell: &str, land: &str, lands: usize) -> Board {
    let db = shared_card_db().expect("the integration card fixture is committed");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, spell, Zone::Hand, db);
    for _ in 0..lands {
        scenario.add_real_card(P0, land, Zone::Battlefield, db);
    }
    let owned = [
        ("Shivan Dragon", Zone::Hand),
        ("Serra Angel", Zone::Library),
        ("Craw Wurm", Zone::Graveyard),
        ("Runeclaw Bear", Zone::Battlefield),
        ("Grizzly Bears", Zone::Exile),
    ]
    .into_iter()
    .map(|(name, zone)| (scenario.add_real_card(P1, name, zone, db), name, zone))
    .collect();
    let borrowed = scenario
        .add_creature(P0, "Hill Giant", 3, 3)
        .controlled_by(P1)
        .id();
    let survivors_exiled = scenario.add_real_card(P2, "Lightning Bolt", Zone::Exile, db);
    Board {
        runner: scenario.build(),
        spell,
        owned,
        borrowed,
        survivors_exiled,
    }
}

impl Board {
    fn owned_in(&self, zone: Zone) -> ObjectId {
        self.owned
            .iter()
            .find(|(_, _, at)| *at == zone)
            .map(|&(id, _, _)| id)
            .expect("P1 owns a card in this zone")
    }

    fn p1_concedes(&mut self) {
        self.runner
            .act(GameAction::Concede { player_id: P1 })
            .expect("a player may concede at any time");
        let state = self.runner.state();
        assert!(state.eliminated_players.contains(&P1), "reach: P1 left");
        assert!(
            !matches!(state.waiting_for, WaitingFor::GameOver { .. }),
            "reach: P0 and P2 play on"
        );
    }

    fn cast_spell(&mut self) -> Result<(), String> {
        let card_id = self.runner.state().objects[&self.spell].card_id;
        self.runner
            .act(GameAction::CastSpell {
                object_id: self.spell,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .map(|_| ())
            .map_err(|error| format!("{error:?}"))
    }

    fn pass_until_the_stack_is_empty(&mut self) {
        for _ in 0..12 {
            if self.runner.state().stack.is_empty() {
                return;
            }
            self.runner
                .act(GameAction::PassPriority)
                .expect("passing priority is legal");
        }
        panic!("the stack never resolved");
    }
}

/// The objects P0 is asked to choose a target among.
fn offered_targets(state: &GameState) -> Vec<ObjectId> {
    let (WaitingFor::TargetSelection {
        player: P0,
        selection,
        ..
    }
    | WaitingFor::TriggerTargetSelection {
        player: P0,
        selection,
        ..
    }) = &state.waiting_for
    else {
        panic!("expected P0's target prompt, got {:?}", state.waiting_for);
    };
    let mut offered: Vec<ObjectId> = selection
        .current_legal_targets
        .iter()
        .map(|target| match target {
            TargetRef::Object(id) => *id,
            TargetRef::Player(player) => panic!("{player:?} is no exiled card"),
        })
        .collect();
    offered.sort_by_key(|id| id.0);
    offered
}

fn assert_only_the_owned_cards_left(state: &GameState, board: &Board) {
    for &(id, name, zone) in &board.owned {
        assert!(left_the_game(state, id), "{name} left from {zone:?}");
        // CR 603.10a + CR 608.2h: what happened is still on record, with the card as it was.
        let record = state
            .zone_changes_this_turn
            .iter()
            .find(|record| record.object_id == id && record.departure.left_game())
            .expect("the departure is recorded");
        assert_eq!(record.name, name);
        assert_eq!(record.owner, P1);
        assert_eq!(record.from_zone, Some(zone));
        assert_eq!(record.departure, ZoneDeparture::LeftGame, "{name}");
    }
    assert!(
        state.objects.values().all(|object| object.owner != P1),
        "CR 800.4a: nothing P1 owns is still an object of the game"
    );

    let borrowed = &state.objects[&board.borrowed];
    assert_eq!(borrowed.owner, P0);
    assert_eq!(borrowed.zone, Zone::Exile);
    assert!(
        state.exile.contains(&board.borrowed),
        "CR 800.4a: the creature P1 only controlled is exiled"
    );
    assert!(state.zone_changes_this_turn.iter().any(
        |record| record.object_id == board.borrowed && record.departure == ZoneDeparture::Moved
    ));
    assert!(
        state.exile.contains(&board.survivors_exiled),
        "P2's exiled card is not touched"
    );
}

/// CR 800.4a: the leaver's cards leave every zone, exile included. The creature they controlled
/// but did not own is exiled and stays there. A save made afterwards brings nothing back.
#[test]
fn owned_cards_leave_every_zone_and_a_controlled_one_is_exiled() {
    let mut board = board("Pull from Eternity", "Plains", 1);
    board.p1_concedes();
    assert_only_the_owned_cards_left(board.runner.state(), &board);

    let save = serde_json::to_value(PersistedGameState::capture(board.runner.state().clone()))
        .expect("the game saves");
    let restored = serde_json::from_value::<PersistedGameState>(save)
        .expect("the save parses")
        .into_game_state()
        .expect("the save restores");
    assert_only_the_owned_cards_left(&restored, &board);
}

/// Pull from Eternity while P1 is in the game: their exiled card is a target like P2's.
#[test]
fn pull_from_eternity_targets_a_present_players_exiled_card() {
    let mut board = board("Pull from Eternity", "Plains", 1);
    board.cast_spell().expect("two exiled cards are targets");
    let mut expected = [board.owned_in(Zone::Exile), board.survivors_exiled];
    expected.sort_by_key(|id| id.0);
    assert_eq!(offered_targets(board.runner.state()), expected);
}

/// CR 800.4a + CR 400.11c: once P1 left, Pull from Eternity can target the creature exiled
/// because P1 controlled it, and P2's card, but no card P1 owned, whichever zone it left from.
/// It moves the creature to its owner's graveyard like any exiled card.
#[test]
fn pull_from_eternity_cannot_target_a_departed_players_card() {
    let mut board = board("Pull from Eternity", "Plains", 1);
    board.p1_concedes();
    board.cast_spell().expect("two exiled cards are targets");
    let mut expected = [board.borrowed, board.survivors_exiled];
    expected.sort_by_key(|id| id.0);
    assert_eq!(offered_targets(board.runner.state()), expected);
    let departed = board.owned_in(Zone::Exile);
    assert!(
        board
            .runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(departed)),
            })
            .is_err(),
        "naming the departed card is refused"
    );

    board
        .runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(board.borrowed)),
        })
        .expect("the exiled creature is a legal target");
    board.pass_until_the_stack_is_empty();
    let state = board.runner.state();
    assert_eq!(state.objects[&board.borrowed].zone, Zone::Graveyard);
    assert!(state.players[usize::from(P0.0)]
        .graveyard
        .contains(&board.borrowed));
    assert!(state.players[usize::from(P1.0)].graveyard.is_empty());
}

/// CR 601.2c: with nothing in exile but what a departed player owned, there is no target, so
/// Pull from Eternity can't be cast.
#[test]
fn a_departed_players_card_is_no_reason_to_cast_pull_from_eternity() {
    for p1_leaves in [false, true] {
        let db = shared_card_db().expect("the integration card fixture is committed");
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let pull = scenario.add_real_card(P0, "Pull from Eternity", Zone::Hand, db);
        scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Grizzly Bears", Zone::Exile, db);
        scenario.add_real_card(P1, "Shivan Dragon", Zone::Hand, db);
        let mut runner = scenario.build();
        if p1_leaves {
            runner
                .act(GameAction::Concede { player_id: P1 })
                .expect("a player may concede at any time");
            assert!(runner.state().exile.is_empty());
        }
        let card_id = runner.state().objects[&pull].card_id;
        let cast = runner.act(GameAction::CastSpell {
            object_id: pull,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        });
        assert_eq!(cast.is_ok(), !p1_leaves, "p1_leaves = {p1_leaves}");
        if p1_leaves {
            assert_eq!(runner.state().objects[&pull].zone, Zone::Hand);
        }
    }
}

/// The same for a triggered ability: Riftsweeper offers the two cards still in exile, and
/// shuffles the chosen one into its owner's library. P1's library stays empty.
#[test]
fn riftsweeper_cannot_choose_a_departed_players_card() {
    let mut board = board("Riftsweeper", "Forest", 2);
    board.p1_concedes();
    board.cast_spell().expect("Riftsweeper can be cast");
    for _ in 0..4 {
        if !matches!(
            board.runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ) {
            break;
        }
        board
            .runner
            .act(GameAction::PassPriority)
            .expect("passing priority is legal");
    }
    let mut expected = [board.borrowed, board.survivors_exiled];
    expected.sort_by_key(|id| id.0);
    assert_eq!(offered_targets(board.runner.state()), expected);

    board
        .runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(board.survivors_exiled)),
        })
        .expect("P2's exiled card is a legal target");
    board.pass_until_the_stack_is_empty();
    let state = board.runner.state();
    assert_eq!(state.objects[&board.survivors_exiled].zone, Zone::Library);
    assert!(state.library_of(P2).contains(&board.survivors_exiled));
    assert!(state.library_of(P1).is_empty());
}

/// CR 113.7a + CR 608.2h: an ability on the stack outlives its source. P0 controls P1's creature
/// and has activated it when P1 leaves; the ability deals damage equal to the power the creature
/// last had, though the creature is no longer an object of the game.
#[test]
fn a_departed_sources_ability_uses_its_last_known_power() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_creature_from_oracle(
            P1,
            "Borrowed Thrower",
            3,
            3,
            "{0}: This creature deals damage equal to its power to any target.",
        )
        .controlled_by(P0)
        .id();
    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 may activate the creature they control");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P2)),
        })
        .expect("P2 is a legal target");
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach: the ability is on the stack"
    );

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("a player may concede at any time");
    assert!(left_the_game(runner.state(), source));
    assert_eq!(runner.state().stack.len(), 1, "CR 113.7a: it stays there");
    let before = runner.state().players[usize::from(P2.0)].life;
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().players[usize::from(P2.0)].life, before - 3);
}

/// CR 800.4a + CR 707.10: a copy of a spell is owned by the player under whose control it was put
/// on the stack. No zone but the stack ever holds it, and it leaves the game from there. The
/// journal of the turn records that, so the game can still be saved and restored.
#[test]
fn a_leavers_spell_copy_leaves_the_stack_and_the_game_can_be_saved() {
    let db = shared_card_db().expect("the integration card fixture is committed");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    let twincast = scenario.add_real_card(P1, "Twincast", Zone::Hand, db);
    for land in ["Mountain", "Island", "Island"] {
        scenario.add_real_card(P1, land, Zone::Battlefield, db);
    }
    for player in [P0, P1, P2] {
        scenario.add_real_card(player, "Forest", Zone::Library, db);
    }
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
    }
    runner.cast(bolt).target_player(P0).commit();
    runner.cast(twincast).target_object(bolt).commit();
    let copy = |state: &GameState| {
        state
            .stack
            .iter()
            .map(|entry| entry.id)
            .find(|id| ![bolt, twincast].contains(id))
    };
    for _ in 0..4 {
        if copy(runner.state()).is_some() {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority is legal");
    }
    let copy = copy(runner.state()).expect("reach: Twincast put a copy on the stack");
    assert_eq!(runner.state().objects[&copy].owner, P1);

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("a player may concede at any time");
    let state = runner.state();
    assert!(state.stack.is_empty());
    for id in [bolt, twincast, copy] {
        assert!(left_the_game(state, id));
    }
    let save =
        serde_json::to_value(PersistedGameState::capture(state.clone())).expect("the game saves");
    serde_json::from_value::<PersistedGameState>(save)
        .expect("the save parses")
        .into_game_state()
        .expect("the save restores");
    assert_eq!(state.players[usize::from(P0.0)].life, 20);
}
