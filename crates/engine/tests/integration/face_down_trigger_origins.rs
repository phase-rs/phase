//! An object's base triggers and their printed origins are two parallel lists.
//! Everything that clears, filters or extends the first has to do the same to
//! the second. When it doesn't, the object can't be loaded from a save, and a
//! face-down one panics when it is turned face up or leaves the battlefield.
//!
//! Every board here is built from real cards that are cast and resolved.

use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock};

use engine::database::card_db::CardDatabase;
use engine::game::object_reads::Reader;
use engine::game::printed_cards::{
    install_card_db, rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};
use engine::types::ability::{
    TriggerCondition, TriggerDefinitionOccurrenceRef, TriggerEntry, TriggerPrintedOrigin,
};
use engine::types::actions::AlternativeCastDecision;
use engine::types::game_state::{
    CastingVariant, GameState, PersistedGameState, PersistedRestoreFinalization, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;
use serde_json::Value;

fn db() -> &'static Arc<CardDatabase> {
    static DB: LazyLock<Arc<CardDatabase>> = LazyLock::new(|| {
        Arc::new(CardDatabase::from_integration_fixture_cached().expect("fixture loads"))
    });
    &DB
}

fn save(state: &GameState) -> Value {
    serde_json::to_value(PersistedGameState::capture(state.clone())).expect("the game saves")
}

/// The restore path of a local save: decode, prepare, rehydrate, finalize.
fn load(saved: Value) -> Result<GameState, String> {
    serde_json::from_value::<PersistedGameState>(saved)
        .map_err(|error| format!("decode: {error}"))?
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .map_err(|error| format!("prepare: {error:?}"))?
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                db(),
                CardDbRehydrationFinalization::Defer,
            );
            install_card_db(state, Arc::clone(db()));
            Ok(())
        })
        .map_err(|error| format!("finalize: {error:?}"))
}

fn scenario(players: u8) -> GameScenario {
    let mut scenario = if players == 2 {
        GameScenario::new()
    } else {
        GameScenario::new_n_player(players, 42)
    };
    scenario.at_phase(Phase::PostCombatMain);
    scenario
}

struct Board {
    runner: GameRunner,
}

impl Board {
    /// Four Forests go under each library, so that no draw empties one.
    fn new(mut scenario: GameScenario, players: u8) -> Self {
        for player in 0..players {
            for _ in 0..4 {
                scenario.add_real_card(PlayerId(player), "Forest", Zone::Library, db());
            }
        }
        let mut runner = scenario.build();
        install_card_db(runner.state_mut(), Arc::clone(db()));
        Board { runner }
    }

    fn state(&self) -> &GameState {
        self.runner.state()
    }

    /// The same game after a save and a load. Every object is checked before the
    /// save, so that nothing the load does can hide a fault of the running game.
    fn reloaded(&self) -> Self {
        self.assert_triggers_consistent();
        let state = load(save(self.state())).expect("the save loads");
        Board {
            runner: GameRunner::from_state(state),
        }
    }

    fn assert_triggers_consistent(&self) {
        for object in self.state().objects.values() {
            assert_eq!(
                object.validate_trigger_definitions(),
                Ok(()),
                "{:?} {:?}",
                object.id,
                object.name
            );
        }
    }

    fn fund(&mut self, player: PlayerId, mana: &[(ManaType, usize)]) {
        for &(color, amount) in mana {
            for _ in 0..amount {
                let unit = ManaUnit::new(color, ObjectId(0), false, vec![]);
                self.runner
                    .state_mut()
                    .add_mana_to_pool(player, unit)
                    .expect("the mana is added");
            }
        }
    }

    fn pass_until(&mut self, what: &str, done: impl Fn(&GameState) -> bool) {
        for _ in 0..12 {
            if done(self.state()) {
                return;
            }
            self.runner.pass_holding_team().expect("priority passes");
        }
        panic!("never reached: {what}");
    }

    fn priority_to(&mut self, player: PlayerId) {
        self.pass_until("priority", |state| {
            state.waiting_for == WaitingFor::Priority { player }
        });
    }

    /// Resolves everything and checks that a player then has priority.
    fn settle(&mut self) {
        self.runner.advance_until_stack_empty();
        assert!(self.state().stack.is_empty());
        assert!(
            matches!(self.state().waiting_for, WaitingFor::Priority { .. }),
            "{:?}",
            self.state().waiting_for
        );
    }

    /// `caster` casts a one-target spell and everything resolves.
    fn cast_at(
        &mut self,
        caster: PlayerId,
        spell: ObjectId,
        mana: &[(ManaType, usize)],
        target: ObjectId,
    ) {
        self.priority_to(caster);
        self.fund(caster, mana);
        self.runner.cast(spell).target_object(target).resolve();
        self.settle();
    }

    fn token_named(&self, name: &str) -> ObjectId {
        token_named(self.state(), name)
            .unwrap_or_else(|| panic!("no token {name}: {:?}", self.runner.battlefield_names()))
    }

    /// Name, controller, face-down status, size and number of live triggers of
    /// everything on the battlefield.
    fn battlefield(&self) -> Vec<String> {
        let mut rows: Vec<_> = self
            .state()
            .battlefield
            .iter()
            .map(|id| {
                let object = &self.state().objects[id];
                format!(
                    "{:?} {:?} down={} {:?}/{:?} triggers={}",
                    object.name,
                    object.controller,
                    object.face_down,
                    object.power(Reader::Outside),
                    object.toughness(Reader::Outside),
                    object.trigger_definitions.len(),
                )
            })
            .collect();
        rows.sort();
        rows
    }

    fn count(&self, name: &str) -> usize {
        self.runner
            .battlefield_names()
            .iter()
            .filter(|on_battlefield| *on_battlefield == name)
            .count()
    }

    fn assert_size(&self, id: ObjectId, power: i32, toughness: i32) {
        let object = &self.state().objects[&id];
        assert_eq!(
            (
                object.power(Reader::Outside),
                object.toughness(Reader::Outside)
            ),
            (Some(power), Some(toughness))
        );
    }
}

fn token_named(state: &GameState, name: &str) -> Option<ObjectId> {
    state.battlefield.iter().copied().rfind(|id| {
        let object = &state.objects[id];
        object.is_token && object.name == name
    })
}

/// How many triggers the object has, and how many of them carry an origin.
fn list_lengths(state: &GameState, id: ObjectId) -> (usize, usize) {
    let object = &state.objects[&id];
    (
        object.base_trigger_definitions.len(),
        object.base_trigger_printed_origins.len(),
    )
}

fn printed_origins(state: &GameState, id: ObjectId) -> Vec<Option<(String, usize)>> {
    state.objects[&id]
        .base_trigger_printed_origins
        .iter()
        .map(|origin| {
            origin.as_ref().map(
                |TriggerPrintedOrigin {
                     printed_ref,
                     printed_occurrence,
                 }| (printed_ref.face_name.clone(), *printed_occurrence),
            )
        })
        .collect()
}

const CYBER: &[(ManaType, usize)] = &[(ManaType::Blue, 2)];
const MYTHOS: &[(ManaType, usize)] = &[(ManaType::Blue, 4)];
const BREAK_OPEN: &[(ManaType, usize)] = &[(ManaType::Red, 2)];
const MURDER: &[(ManaType, usize)] = &[(ManaType::Black, 3)];

/// CR 708.2a + CR 113.7a: Mythos of Illuna copies Goblin Instigator ("When this
/// creature enters, create a 1/1 red Goblin creature token."), and Cyber
/// Conversion ("Turn target creature face down. It's a 2/2 Cyberman artifact
/// creature.") turns the token face down while that trigger waits on the stack.
/// The trigger still resolves, once, in the running game and after a load.
fn waiting_trigger_resolves_once(players: u8) {
    let converter = PlayerId(players - 1);
    let mut s = scenario(players);
    let donor = s.add_real_card(P1, "Goblin Instigator", Zone::Battlefield, db());
    let mythos = s.add_real_card(P0, "Mythos of Illuna", Zone::Hand, db());
    let cyber = s.add_real_card(converter, "Cyber Conversion", Zone::Hand, db());
    let mut board = Board::new(s, players);
    board.fund(P0, MYTHOS);
    board.runner.cast(mythos).target_object(donor).commit();
    board.pass_until("the token", |state| {
        token_named(state, "Goblin Instigator").is_some()
    });
    let token = board.token_named("Goblin Instigator");
    assert_eq!(board.state().stack.len(), 1, "the enters trigger waits");

    board.priority_to(converter);
    board.fund(converter, CYBER);
    board.runner.cast(cyber).target_object(token).commit();
    board.pass_until("the token face down", |state| {
        state.objects[&token].face_down
    });
    assert_eq!(
        board.state().stack.len(),
        1,
        "the enters trigger still waits"
    );
    assert_eq!(list_lengths(board.state(), token), (0, 0));

    let mut loaded = board.reloaded();
    for game in [&mut board, &mut loaded] {
        assert_eq!(game.count("Goblin"), 0);
        game.settle();
        assert_eq!(game.count("Goblin"), 1, "the trigger resolved exactly once");
        assert!(game.state().objects[&token].face_down);
    }
    assert_eq!(board.battlefield(), loaded.battlefield());
}

#[test]
fn trigger_of_a_token_turned_face_down_still_resolves_once_after_a_load() {
    waiting_trigger_resolves_once(2);
}

/// The same with the fourth player turning the token face down.
#[test]
fn trigger_of_a_token_turned_face_down_resolves_once_with_four_players() {
    waiting_trigger_resolves_once(4);
}

/// CR 701.40a + CR 708.5: Soul Summons ("Manifest the top card of your
/// library.") manifests Bottomless Pool // Locker Room. Its controller may look
/// at the card. An opponent or a spectator learns neither half's name.
#[test]
fn manifested_room_loads_and_stays_hidden() {
    let mut s = scenario(2);
    let room = s.add_real_card(P0, "Bottomless Pool", Zone::Library, db());
    let summons = s.add_real_card(P0, "Soul Summons", Zone::Hand, db());
    let mut board = Board::new(s, 2);
    board.fund(P0, &[(ManaType::White, 2)]);
    board.runner.cast(summons).resolve();
    board.settle();
    assert_eq!(board.state().objects[&room].zone, Zone::Battlefield);
    assert!(board.state().objects[&room].face_down);
    assert_eq!(list_lengths(board.state(), room), (0, 0));

    let loaded = board.reloaded();
    for game in [&board, &loaded] {
        let seen_by = |view: GameState| {
            serde_json::to_string(&view.objects[&room]).expect("the view serializes")
        };
        let controller = seen_by(filter_state_for_viewer(game.state(), P0));
        let opponent = seen_by(filter_state_for_viewer(game.state(), P1));
        let spectator = seen_by(filter_state_for_unseated_viewer(game.state()));
        for half in ["Bottomless Pool", "Locker Room"] {
            assert!(controller.contains(half), "the controller sees {half}");
            assert!(!opponent.contains(half), "an opponent sees {half}");
            assert!(!spectator.contains(half), "a spectator sees {half}");
        }
    }
}

/// Agate Instigator's offspring token, and one Cyber Conversion, Break Open and
/// Murder in the opponent's hand.
struct Offspring {
    board: Board,
    parent: ObjectId,
    token: ObjectId,
    bears: ObjectId,
    cyber: ObjectId,
    break_open: ObjectId,
    murder: ObjectId,
}

fn offspring() -> Offspring {
    let mut s = scenario(2);
    let parent = s.add_real_card(P0, "Agate Instigator", Zone::Hand, db());
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Hand, db());
    let cyber = s.add_real_card(P1, "Cyber Conversion", Zone::Hand, db());
    let break_open = s.add_real_card(P1, "Break Open", Zone::Hand, db());
    let murder = s.add_real_card(P1, "Murder", Zone::Hand, db());
    let mut board = Board::new(s, 2);
    board.fund(P0, &[(ManaType::Red, 4)]);
    board.runner.cast(parent).accept_optional().resolve();
    board.settle();
    let token = board.token_named("Agate Instigator");
    Offspring {
        board,
        parent,
        token,
        bears,
        cyber,
        break_open,
        murder,
    }
}

/// CR 702.175a: the 1/1 offspring token of Agate Instigator was not cast, so it
/// has no "if its offspring cost was paid" trigger. It keeps "Whenever another
/// creature you control enters, this creature deals 1 damage to each opponent."
#[test]
fn offspring_token_keeps_its_own_trigger_through_a_load() {
    let Offspring {
        board,
        parent,
        token,
        bears,
        ..
    } = offspring();
    board.assert_size(token, 1, 1);
    assert_eq!(list_lengths(board.state(), parent).0, 2);
    assert_eq!(
        printed_origins(board.state(), token),
        [Some(("Agate Instigator".to_string(), 0))]
    );

    let mut loaded = board.reloaded();
    assert_eq!(
        damage_when_bears_enter(&mut loaded, bears),
        2,
        "the creature and its token deal 1 damage each"
    );
}

/// Player 0 casts Grizzly Bears and everything resolves. Returns the life that
/// player 1 lost.
fn damage_when_bears_enter(board: &mut Board, bears: ObjectId) -> i32 {
    let life = board.runner.life(P1);
    board.priority_to(P0);
    board.fund(P0, &[(ManaType::Green, 2)]);
    board.runner.cast(bears).resolve();
    board.settle();
    assert_eq!(board.count("Grizzly Bears"), 1);
    life - board.runner.life(P1)
}

/// CR 708.8: Break Open ("Turn target face-down creature an opponent controls
/// face up.") gives a face-down offspring token its own 1/1 body and trigger
/// back. No save is involved: this used to crash the running game.
#[test]
fn face_down_offspring_token_turns_face_up() {
    let Offspring {
        mut board,
        token,
        bears,
        cyber,
        break_open,
        ..
    } = offspring();
    board.cast_at(P1, cyber, CYBER, token);
    assert!(board.state().objects[&token].face_down);
    board.cast_at(P1, break_open, BREAK_OPEN, token);
    let object = &board.state().objects[&token];
    assert!(!object.face_down);
    assert_eq!(object.name, "Agate Instigator");
    assert_eq!(object.trigger_definitions.len(), 1);
    board.assert_size(token, 1, 1);
    assert_eq!(
        printed_origins(board.state(), token),
        [Some(("Agate Instigator".to_string(), 0))]
    );
    board.reloaded();
    assert_eq!(
        damage_when_bears_enter(&mut board, bears),
        2,
        "the creature and its token deal 1 damage each"
    );
}

/// CR 708.9: Murder ("Destroy target creature.") reveals a face-down offspring
/// token as it leaves, which puts its real face back. No save is involved: this
/// used to crash the running game.
#[test]
fn face_down_offspring_token_dies() {
    let Offspring {
        mut board,
        token,
        bears,
        cyber,
        murder,
        ..
    } = offspring();
    board.cast_at(P1, cyber, CYBER, token);
    assert!(board.state().objects[&token].face_down);
    board.cast_at(P1, murder, MURDER, token);
    assert!(!board.state().battlefield.contains(&token));
    board.reloaded();
    assert_eq!(
        damage_when_bears_enter(&mut board, bears),
        1,
        "only the creature itself is left"
    );
}

/// A token copy of `card` made by Mythos of Illuna and turned face down by Cyber
/// Conversion, with Break Open and Murder in the opponent's hand.
struct FaceDownCopy {
    board: Board,
    token: ObjectId,
    break_open: ObjectId,
    murder: ObjectId,
}

fn face_down_copy(card: &str) -> FaceDownCopy {
    let mut s = scenario(2);
    let donor = s.add_real_card(P1, card, Zone::Battlefield, db());
    let mythos = s.add_real_card(P0, "Mythos of Illuna", Zone::Hand, db());
    let cyber = s.add_real_card(P1, "Cyber Conversion", Zone::Hand, db());
    let break_open = s.add_real_card(P1, "Break Open", Zone::Hand, db());
    let murder = s.add_real_card(P1, "Murder", Zone::Hand, db());
    let mut board = Board::new(s, 2);
    board.cast_at(P0, mythos, MYTHOS, donor);
    let token = board.token_named(card);
    board.cast_at(P1, cyber, CYBER, token);
    assert!(board.state().objects[&token].face_down);
    FaceDownCopy {
        board,
        token,
        break_open,
        murder,
    }
}

/// Turns the copy of `card` face up. It is a 1/1 again with `triggers` triggers.
fn face_down_copy_turns_face_up(card: &str, triggers: usize) {
    let FaceDownCopy {
        mut board,
        token,
        break_open,
        ..
    } = face_down_copy(card);
    board.cast_at(P1, break_open, BREAK_OPEN, token);
    let object = &board.state().objects[&token];
    assert!(!object.face_down);
    assert_eq!(object.name, card);
    assert_eq!(object.trigger_definitions.len(), triggers);
    assert_eq!(list_lengths(board.state(), token), (triggers, triggers));
    board.assert_size(token, 1, 1);
    board.reloaded();
}

/// Destroys the copy of `card`. Only the copied creature is left.
fn face_down_copy_dies(card: &str) {
    let FaceDownCopy {
        mut board,
        token,
        murder,
        ..
    } = face_down_copy(card);
    board.cast_at(P1, murder, MURDER, token);
    assert!(!board.state().battlefield.contains(&token));
    assert_eq!(board.count(card), 1);
    board.reloaded();
}

/// CR 708.8: the same crash with a token copy of Goblin Bushwhacker, which has
/// no trigger left: "When this creature enters, if it was kicked, ..." can't be
/// true of a token.
#[test]
fn face_down_copy_of_a_kicker_creature_turns_face_up() {
    face_down_copy_turns_face_up("Goblin Bushwhacker", 0);
}

/// CR 708.9: the same token destroyed.
#[test]
fn face_down_copy_of_a_kicker_creature_dies() {
    face_down_copy_dies("Goblin Bushwhacker");
}

/// Control: a token copy without such a trigger never crashed.
#[test]
fn face_down_copy_of_an_ordinary_creature_turns_face_up() {
    face_down_copy_turns_face_up("Goblin Instigator", 1);
}

/// Control: a token copy without such a trigger never crashed.
#[test]
fn face_down_copy_of_an_ordinary_creature_dies() {
    face_down_copy_dies("Goblin Instigator");
}

/// CR 707.2: "If a card or token enters as a copy of a permanent, the new
/// permanent isn't kicked, even if the original was" (Goblin Bushwhacker
/// ruling). Its token copy has no trigger left, and no origin either.
#[test]
fn token_copy_of_a_kicker_creature_loads() {
    let mut s = scenario(2);
    let donor = s.add_real_card(P1, "Goblin Bushwhacker", Zone::Battlefield, db());
    let mythos = s.add_real_card(P0, "Mythos of Illuna", Zone::Hand, db());
    let mut board = Board::new(s, 2);
    assert_eq!(list_lengths(board.state(), donor).0, 1);
    board.cast_at(P0, mythos, MYTHOS, donor);
    let token = board.token_named("Goblin Bushwhacker");
    assert_eq!(list_lengths(board.state(), token), (0, 0));
    board.assert_size(token, 1, 1);
    assert_eq!(board.battlefield(), board.reloaded().battlefield());
}

/// CR 707.9a: Chandra, Flameshaper's +1 ("Create a token that's a copy of target
/// creature you control, except it has haste and "At the beginning of the end
/// step, sacrifice this token."") on Goblin Bushwhacker. The copied trigger in
/// slot 0 goes, and the sacrifice trigger moves from slot 1 to slot 0.
///
/// The next layer pass numbers the object's live triggers afresh, so the object
/// can't show whether the move was right. The record of its entry can: it is
/// written before that pass.
#[test]
fn trigger_kept_behind_a_dropped_one_names_its_new_slot() {
    let mut s = scenario(2);
    let chandra = s.add_real_card(P0, "Chandra, Flameshaper", Zone::Battlefield, db());
    let donor = s.add_real_card(P0, "Goblin Bushwhacker", Zone::Battlefield, db());
    let mut board = Board::new(s, 2);
    let donor_triggers = &board.state().objects[&donor].base_trigger_definitions;
    assert_eq!(donor_triggers.len(), 1);
    assert!(matches!(
        donor_triggers[0].condition,
        Some(TriggerCondition::AdditionalCostPaid { .. })
    ));

    board
        .runner
        .activate(chandra, 1)
        .target_object(donor)
        .resolve();
    board.settle();
    let token = board.token_named("Goblin Bushwhacker");
    let object = &board.state().objects[&token];
    assert_eq!(object.base_trigger_definitions.len(), 1);
    assert_eq!(object.base_trigger_definitions[0].mode, TriggerMode::Phase);
    assert_eq!(object.base_trigger_printed_origins.len(), 1);

    let entry = board
        .state()
        .zone_changes_this_turn
        .iter()
        .find(|change| change.object_id == token && change.to_zone == Zone::Battlefield)
        .expect("the token's entry is on record");
    assert_eq!(
        entry.trigger_definitions,
        [TriggerEntry::new(
            TriggerDefinitionOccurrenceRef::Printed {
                base_set: object.trigger_base_set_instance,
                printed_index: 0,
            },
            object.base_trigger_definitions[0].clone(),
        )]
    );

    let mut loaded = board.reloaded();
    for game in [&mut board, &mut loaded] {
        assert_eq!(game.count("Goblin Bushwhacker"), 2);
        game.runner.advance_to_end_step();
        game.settle();
        assert_eq!(game.state().phase, Phase::End);
        assert!(!game.state().battlefield.contains(&token));
        assert_eq!(game.count("Goblin Bushwhacker"), 1);
    }
}

/// CR 702.152a: Kithkin Brinefarer conjures a duplicate of a drawn Gallant
/// Fowlknight, and Henzie "Toolbox" Torre gives it blitz. The duplicate carries
/// origins, so the added "When this permanent is put into a graveyard from the
/// battlefield, draw a card" gets one too: none, because no card prints it.
#[test]
fn blitzed_duplicate_loads_and_draws_one_card() {
    let mut s = scenario(2);
    s.add_real_card(P0, "Kithkin Brinefarer", Zone::Battlefield, db());
    s.add_real_card(P0, "Henzie \"Toolbox\" Torre", Zone::Battlefield, db());
    let divination = s.add_real_card(P0, "Divination", Zone::Hand, db());
    let drawn = s.add_real_card(P0, "Gallant Fowlknight", Zone::Library, db());
    let mut board = Board::new(s, 2);
    board.fund(P0, &[(ManaType::Blue, 3)]);
    board.runner.cast(divination).resolve();
    board.settle();
    let duplicate = board
        .state()
        .players
        .iter()
        .find(|player| player.id == P0)
        .expect("player 0")
        .hand
        .iter()
        .copied()
        .find(|id| *id != drawn && board.state().objects[id].name == "Gallant Fowlknight")
        .expect("the duplicate is in hand");
    assert_eq!(list_lengths(board.state(), duplicate), (1, 1));

    board.priority_to(P0);
    board.fund(P0, &[(ManaType::White, 4)]);
    board
        .runner
        .cast(duplicate)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .casting_variant(CastingVariant::Blitz)
        .resolve();
    board.settle();
    assert_eq!(list_lengths(board.state(), duplicate), (2, 2));
    assert_eq!(printed_origins(board.state(), duplicate)[1], None);

    let mut loaded = board.reloaded();
    for game in [&mut board, &mut loaded] {
        let hand = |game: &Board| {
            game.state()
                .players
                .iter()
                .find(|player| player.id == P0)
                .expect("player 0")
                .hand
                .len()
        };
        let before = hand(game);
        game.runner.advance_to_end_step();
        game.settle();
        assert!(!game.state().battlefield.contains(&duplicate));
        assert_eq!(hand(game), before + 1, "the dies trigger draws one card");
    }
}

/// An ordinary Ravenous Chupacabra cast for blitz has no list of origins: its
/// triggers are its printed ones, so they are derived. The added trigger does
/// not start a list. This keeps an ordinary card as it was, on purpose.
#[test]
fn blitzed_printed_card_still_carries_no_origins() {
    let mut s = scenario(2);
    s.add_real_card(P0, "Henzie \"Toolbox\" Torre", Zone::Battlefield, db());
    let creature = s.add_real_card(P0, "Ravenous Chupacabra", Zone::Hand, db());
    let mut board = Board::new(s, 2);
    board.fund(P0, &[(ManaType::Black, 4)]);
    board
        .runner
        .cast(creature)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .casting_variant(CastingVariant::Blitz)
        .resolve();
    board.settle();
    assert_eq!(list_lengths(board.state(), creature), (2, 0));
    let live: BTreeSet<_> = board.state().objects[&creature]
        .trigger_definitions
        .iter_all()
        .map(|entry| entry.occurrence.clone())
        .collect();
    assert_eq!(live.len(), 2);
    board.reloaded();
}
