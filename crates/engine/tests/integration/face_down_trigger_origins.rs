//! An object's base triggers and their printed origins are two parallel lists.
//! Everything that clears, filters or extends the first has to do the same to
//! the second. When it doesn't, the object can't be loaded from a save, and a
//! face-down one panics when it is turned face up or leaves the battlefield.
//!
//! Every board here is built from real cards that are cast and resolved.

use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock};

use engine::ai_support::legal_actions;
use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::merge::MergeSide;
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
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::game_state::{
    CastPaymentMode, CastingVariant, GameState, PersistedGameState, PersistedRestoreFinalization,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;
use serde_json::{json, Map, Value};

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

    /// Plays on without attacking until `done`.
    fn play_until(&mut self, what: &str, done: impl Fn(&GameState) -> bool) {
        for _ in 0..80 {
            if done(self.state()) {
                return;
            }
            if matches!(
                self.state().waiting_for,
                WaitingFor::DeclareAttackers { .. }
            ) {
                self.runner.declare_attackers(&[]).expect("no attack");
            } else {
                self.runner.pass_holding_team().expect("priority passes");
            }
        }
        panic!("never reached: {what}");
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

/// The lengths of the object's two lists: base triggers and their origins. A
/// slot without a known origin counts too.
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
fn waiting_trigger(players: u8) -> (Board, ObjectId, ObjectId) {
    let converter = PlayerId(players - 1);
    let mut s = scenario(players);
    let donor = s.add_real_card(P1, "Goblin Instigator", Zone::Battlefield, db());
    let mythos = s.add_real_card(P0, "Mythos of Illuna", Zone::Hand, db());
    let cyber = s.add_real_card(converter, "Cyber Conversion", Zone::Hand, db());
    let break_open = s.add_real_card(P1, "Break Open", Zone::Hand, db());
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
    (board, token, break_open)
}

fn waiting_trigger_resolves_once(players: u8) {
    let (mut board, token, _) = waiting_trigger(players);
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

/// CR 702.175a: the 1/1 offspring token of Agate Instigator was not cast, so the
/// trigger "if its offspring cost was paid" can never do anything on it, and the
/// engine drops it. The token keeps "Whenever another creature you control
/// enters, this creature deals 1 damage to each opponent."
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

/// CR 708.8: the same crash with a token copy of Goblin Bushwhacker. "When this
/// creature enters, if it was kicked, ..." can never do anything on a token that
/// copies a permanent, so the engine drops it and no trigger is left.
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
/// ruling). The engine drops the trigger from the token copy, and its origin with
/// it.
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
    assert_eq!(printed_origins(board.state(), token), [None]);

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

    assert_gone_at_the_end_step(board, token);
}

/// The token leaves at the end step, in this game and after a save and a load,
/// and the load changes neither its origins nor anything on the battlefield.
fn assert_gone_at_the_end_step(mut board: Board, token: ObjectId) {
    let mut loaded = board.reloaded();
    assert_eq!(board.battlefield(), loaded.battlefield());
    assert_eq!(
        printed_origins(board.state(), token),
        printed_origins(loaded.state(), token)
    );
    let others = board.state().battlefield.len() - 1;
    for game in [&mut board, &mut loaded] {
        assert!(game.state().battlefield.contains(&token));
        game.runner.advance_to_end_step();
        game.settle();
        assert_eq!(game.state().phase, Phase::End);
        assert!(!game.state().battlefield.contains(&token));
        assert_eq!(game.state().battlefield.len(), others);
    }
}

/// CR 707.9a: Heat Shimmer ("Create a token that's a copy of target creature,
/// except it has haste and "At the beginning of the end step, exile this
/// token."") on Goblin Instigator. The copied trigger keeps its origin, and the
/// added one is printed on no card.
#[test]
fn trigger_added_by_a_copy_effect_has_no_printed_origin() {
    let (board, token) = heat_shimmer_copy("Goblin Instigator");
    assert_eq!(
        printed_origins(board.state(), token),
        [Some(("Goblin Instigator".to_string(), 0)), None]
    );
    assert_gone_at_the_end_step(board, token);
}

/// CR 707.9a: the same with Grizzly Bears, which has no trigger. Without a list
/// the added trigger would count as the first one printed on Grizzly Bears.
#[test]
fn trigger_added_to_a_copy_of_a_card_without_triggers_has_no_printed_origin() {
    let (board, token) = heat_shimmer_copy("Grizzly Bears");
    assert_eq!(printed_origins(board.state(), token), [None]);
    assert_gone_at_the_end_step(board, token);
}

/// CR 707.9a: the same with Barkhide Troll ("This creature enters with a +1/+1
/// counter on it."). A copy that enters with counters gets the added trigger
/// while its entry is being completed, in another place in the engine.
#[test]
fn trigger_added_to_a_copy_that_enters_with_counters_has_no_printed_origin() {
    let (board, token) = heat_shimmer_copy("Barkhide Troll");
    board.assert_size(token, 3, 3);
    assert_eq!(printed_origins(board.state(), token), [None]);
    assert_gone_at_the_end_step(board, token);
}

fn heat_shimmer_copy(creature: &str) -> (Board, ObjectId) {
    let mut s = scenario(2);
    let donor = s.add_real_card(P0, creature, Zone::Battlefield, db());
    let shimmer = s.add_real_card(P0, "Heat Shimmer", Zone::Hand, db());
    let mut board = Board::new(s, 2);
    board.cast_at(P0, shimmer, &[(ManaType::Red, 3)], donor);
    let token = board.token_named(creature);
    (board, token)
}

/// CR 707.9a + CR 707.10f: Choreographed Sparks copies a creature spell, "The copy
/// gains haste and "At the beginning of the end step, sacrifice this token."" The
/// trigger is added to the spell and stays with the token it becomes.
#[test]
fn trigger_added_to_a_copied_creature_spell_has_no_printed_origin() {
    for (creature, mana, copied) in [
        (
            "Goblin Instigator",
            ManaType::Red,
            vec![Some(("Goblin Instigator".to_string(), 0))],
        ),
        ("Grizzly Bears", ManaType::Green, vec![]),
    ] {
        let mut s = scenario(2);
        let spell = s.add_real_card(P0, creature, Zone::Hand, db());
        let sparks = s.add_real_card(P0, "Choreographed Sparks", Zone::Hand, db());
        let mut board = Board::new(s, 2);
        board.fund(P0, &[(mana, 2)]);
        board.runner.cast(spell).commit();
        board.fund(P0, &[(ManaType::Red, 2)]);
        board
            .runner
            .cast(sparks)
            .modes(&[1])
            .target_object(spell)
            .resolve();
        board.settle();
        let token = board.token_named(creature);
        let origins = printed_origins(board.state(), token);
        assert!(origins.starts_with(&copied));
        // The card data lists the one added trigger twice.
        let added = &origins[copied.len()..];
        assert!(!added.is_empty() && added.iter().all(Option::is_none));
        assert_gone_at_the_end_step(board, token);
    }
}

/// CR 702.152a: Kithkin Brinefarer conjures a duplicate of a drawn Gallant
/// Fowlknight, and Henzie "Toolbox" Torre gives it blitz. The duplicate carries
/// origins, so the added "When this permanent is put into a graveyard from the
/// battlefield, draw a card" gets one too: `None`, because it is no card's printed slot.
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

/// An ordinary Ravenous Chupacabra cast for blitz has no list of origins: they
/// are derived from the card, for the added trigger as well, although that one is
/// not a printed slot. The added trigger does not start a list. This keeps an
/// ordinary card as it was, on purpose.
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

// Saves written before the fix.

const ORIGINS: &str = "base_trigger_printed_origins";
const BASE: &str = "base_trigger_definitions";

fn saved_object(saved: &mut Value, id: ObjectId) -> &mut Map<String, Value> {
    saved["state"]["objects"][id.0.to_string()]
        .as_object_mut()
        .expect("the object is in the save")
}

/// The save as an earlier build wrote it: the origins of the real face are still
/// beside the empty base list of the face-down permanent.
fn stuck_save(board: &Board, id: ObjectId) -> Value {
    board.assert_triggers_consistent();
    let mut saved = save(board.state());
    let object = saved_object(&mut saved, id);
    assert!(!object.contains_key(BASE), "it has no base trigger");
    assert!(!object.contains_key(ORIGINS));
    let origins = object["back_face"]["trigger_printed_origins"].clone();
    assert!(origins.as_array().is_some_and(|list| !list.is_empty()));
    object.insert(ORIGINS.to_string(), origins);
    saved
}

/// Loads the stuck save and checks that it holds the very object that a save of
/// today's game holds.
fn load_stuck(board: &Board, id: ObjectId) -> Board {
    let state = load(stuck_save(board, id)).expect("the stuck save loads");
    assert_eq!(state.objects[&id], board.reloaded().state().objects[&id]);
    Board {
        runner: GameRunner::from_state(state),
    }
}

/// Checks that both games hold the same object, as far as its face and its
/// triggers go, now and after one more save and load. Returns the two games as
/// they are after that load.
fn assert_same_card(played: &Board, loaded: &Board, id: ObjectId) -> [Board; 2] {
    assert_same_triggers(played, loaded, id);
    let again = [played.reloaded(), loaded.reloaded()];
    assert_same_triggers(&again[0], &again[1], id);
    again
}

fn assert_same_triggers(played: &Board, loaded: &Board, id: ObjectId) {
    let [a, b] = [played, loaded].map(|board| &board.state().objects[&id]);
    assert_eq!(a.name, b.name);
    assert_eq!(a.zone, b.zone);
    assert_eq!(a.face_down, b.face_down);
    assert_eq!(a.base_trigger_definitions, b.base_trigger_definitions);
    assert_eq!(
        a.base_trigger_printed_origins,
        b.base_trigger_printed_origins
    );
    assert_eq!(a.trigger_definitions, b.trigger_definitions);
    assert_eq!(played.battlefield(), loaded.battlefield());
}

/// Refused because of the two lists, not for another reason.
fn assert_refused(saved: Value) {
    let error = load(saved).expect_err("the save is refused");
    assert!(
        error.contains("copiable trigger origins do not align with the active base set"),
        "{error}"
    );
}

/// CR 708.8: a stuck Goblin Instigator token loads, and Break Open turns it up
/// as it does in a game that was never saved. It enters only once, so its
/// trigger makes no second Goblin.
#[test]
fn stuck_token_copy_loads_and_turns_face_up() {
    let FaceDownCopy {
        mut board,
        token,
        break_open,
        ..
    } = face_down_copy("Goblin Instigator");

    let mut loaded = load_stuck(&board, token);
    for game in [&mut board, &mut loaded] {
        game.cast_at(P1, break_open, BREAK_OPEN, token);
        assert!(!game.state().objects[&token].face_down);
        game.assert_size(token, 1, 1);
        assert_eq!(
            printed_origins(game.state(), token),
            [Some(("Goblin Instigator".to_string(), 0))]
        );
        assert_eq!(game.count("Goblin"), 1);
        assert_eq!(game.battlefield(), game.reloaded().battlefield());
    }
    assert_same_card(&board, &loaded, token);
}

/// CR 113.7a + CR 708.8: the same token, saved while its enters trigger still
/// waits. The trigger makes one Goblin, and turning the token up afterwards or
/// loading the game once more makes no second one.
#[test]
fn stuck_token_copy_with_a_waiting_trigger_makes_one_goblin() {
    let (mut board, token, break_open) = waiting_trigger(2);
    let mut loaded = load_stuck(&board, token);
    for game in [&mut board, &mut loaded] {
        assert_eq!(game.state().stack.len(), 1);
        assert_eq!(game.count("Goblin"), 0);
        game.settle();
        assert_eq!(game.count("Goblin"), 1);
        game.cast_at(P1, break_open, BREAK_OPEN, token);
        assert!(!game.state().objects[&token].face_down);
        assert_eq!(game.count("Goblin"), 1);
    }
    for mut game in assert_same_card(&board, &loaded, token) {
        assert_eq!(
            printed_origins(game.state(), token),
            [Some(("Goblin Instigator".to_string(), 0))]
        );
        game.settle();
        assert_eq!(game.count("Goblin"), 1);
    }
}

/// A granted trigger is live on a face-down permanent, so a live trigger must
/// not stop the load. Bear Umbra: "Enchanted creature gets +2/+2 and has
/// 'Whenever this creature attacks, untap all lands you control.'" After the
/// attack the token is turned face up and has both triggers.
#[test]
fn stuck_token_copy_with_a_granted_trigger_loads_and_attacks() {
    let mut s = scenario(2);
    let donor = s.add_real_card(P1, "Goblin Instigator", Zone::Battlefield, db());
    let forest = s.add_real_card(P0, "Forest", Zone::Battlefield, db());
    let mythos = s.add_real_card(P0, "Mythos of Illuna", Zone::Hand, db());
    let umbra = s.add_real_card(P0, "Bear Umbra", Zone::Hand, db());
    let cyber = s.add_real_card(P1, "Cyber Conversion", Zone::Hand, db());
    let break_open = s.add_real_card(P1, "Break Open", Zone::Hand, db());
    let mut board = Board::new(s, 2);
    board.cast_at(P0, mythos, MYTHOS, donor);
    let token = board.token_named("Goblin Instigator");
    board.cast_at(P0, umbra, &[(ManaType::Green, 4)], token);
    board.cast_at(P1, cyber, CYBER, token);
    assert_eq!(list_lengths(board.state(), token), (0, 0));
    assert_eq!(board.state().objects[&token].trigger_definitions.len(), 1);

    let mut loaded = load_stuck(&board, token);
    for game in [&mut board, &mut loaded] {
        let turn = game.state().turn_number;
        game.play_until("P0's next main phase", |state| {
            state.turn_number > turn
                && state.active_player == P0
                && state.phase == Phase::PreCombatMain
        });
        game.runner
            .act(GameAction::ActivateAbility {
                source_id: forest,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("tap the Forest for mana");
        assert!(game.state().objects[&forest].tapped);
        game.play_until("P0's attack", |state| {
            matches!(&state.waiting_for, WaitingFor::DeclareAttackers { valid_attacker_ids, .. }
                if valid_attacker_ids.contains(&token))
        });
        game.runner
            .declare_attackers(&[(token, AttackTarget::Player(P1))])
            .expect("the face-down token attacks");
        game.settle();
        assert!(!game.state().objects[&forest].tapped, "the lands untap");
        game.cast_at(P1, break_open, BREAK_OPEN, token);
        let object = &game.state().objects[&token];
        assert!(!object.face_down);
        assert_eq!(object.base_trigger_definitions.len(), 1);
        assert_eq!(object.trigger_definitions.len(), 2);
        game.assert_size(token, 3, 3);
    }
    for game in assert_same_card(&board, &loaded, token) {
        let modes: Vec<_> = game.state().objects[&token]
            .trigger_definitions
            .iter_all()
            .map(|entry| entry.definition().mode.clone())
            .collect();
        assert_eq!(
            modes,
            [TriggerMode::ChangesZone, TriggerMode::Attacks],
            "its own enters trigger, then the granted attack trigger"
        );
    }
}

/// A Room manifested by Soul Summons, with Murder in the opponent's hand and
/// Cloudshift in its controller's.
fn manifested_room() -> (Board, ObjectId, ObjectId, ObjectId) {
    let mut s = scenario(2);
    let room = s.add_real_card(P0, "Bottomless Pool", Zone::Library, db());
    let summons = s.add_real_card(P0, "Soul Summons", Zone::Hand, db());
    let murder = s.add_real_card(P1, "Murder", Zone::Hand, db());
    let cloudshift = s.add_real_card(P0, "Cloudshift", Zone::Hand, db());
    let mut board = Board::new(s, 2);
    board.fund(P0, &[(ManaType::White, 2)]);
    board.runner.cast(summons).resolve();
    board.settle();
    assert!(board.state().objects[&room].face_down);
    (board, room, murder, cloudshift)
}

/// The two triggers of Bottomless Pool // Locker Room ("When you unlock this
/// door, ..." and "Whenever one or more creatures you control deal combat damage
/// to a player, draw a card."), each with its own origin.
fn assert_both_halves(board: &Board, room: ObjectId) {
    let card = &board.state().objects[&room];
    let modes: Vec<_> = card
        .base_trigger_definitions
        .iter()
        .map(|trigger| trigger.mode.clone())
        .collect();
    assert_eq!(
        modes,
        [
            TriggerMode::UnlockDoor,
            TriggerMode::DamageDoneOnceByController
        ]
    );
    assert_eq!(
        printed_origins(board.state(), room),
        [
            Some(("Bottomless Pool".to_string(), 0)),
            Some(("Locker Room".to_string(), 0))
        ]
    );
}

/// An older fault, not a wish: restoring the printed text at load gives a Room
/// only the face its printed reference names, with or without a stuck save. When
/// that is fixed, this has to become `assert_both_halves`.
fn assert_load_lost_the_other_half(board: &Board, room: ObjectId) {
    let triggers = &board.state().objects[&room].base_trigger_definitions;
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].mode, TriggerMode::UnlockDoor);
}

/// CR 708.9: a stuck manifested Room loads, and Murder puts the same card into
/// the graveyard as in a game that was never saved.
#[test]
fn stuck_manifested_room_loads_and_dies() {
    let (mut board, room, murder, _) = manifested_room();
    let mut loaded = load_stuck(&board, room);
    for game in [&mut board, &mut loaded] {
        game.cast_at(P1, murder, MURDER, room);
        let card = &game.state().objects[&room];
        assert_eq!(card.zone, Zone::Graveyard);
        assert_eq!(card.name, "Bottomless Pool");
        assert_both_halves(game, room);
    }
    for game in assert_same_card(&board, &loaded, room) {
        assert_load_lost_the_other_half(&game, room);
    }
}

/// The same with Cloudshift ("Exile target creature you control, then return
/// that card to the battlefield under your control."): the Room comes back face
/// up.
#[test]
fn stuck_manifested_room_loads_and_blinks() {
    let (mut board, room, _, cloudshift) = manifested_room();
    let mut loaded = load_stuck(&board, room);
    for game in [&mut board, &mut loaded] {
        game.cast_at(P0, cloudshift, &[(ManaType::White, 1)], room);
        let card = &game.state().objects[&room];
        assert_eq!(card.zone, Zone::Battlefield);
        assert!(!card.face_down);
        assert_both_halves(game, room);
    }
    for game in assert_same_card(&board, &loaded, room) {
        assert_load_lost_the_other_half(&game, room);
    }
}

/// The shape an earlier build saved for an offspring token: one trigger, two
/// origins. No field of the save proves which of the two origins belongs to the
/// trigger that is left.
#[test]
fn offspring_token_with_a_leftover_origin_stays_refused() {
    let Offspring { board, token, .. } = offspring();
    board.reloaded();
    let mut saved = save(board.state());
    let origins = &mut saved_object(&mut saved, token)[ORIGINS];
    add_offspring_origin(origins);
    assert_refused(saved);
}

/// Adds the origin of the card's second trigger, "When this permanent enters, if
/// its offspring cost was paid, ...", to a list that has only the first.
fn add_offspring_origin(origins: &mut Value) {
    let origins = origins.as_array_mut().expect("a list of origins");
    assert_eq!(origins.len(), 1);
    let mut second = origins[0].clone();
    second["printed_occurrence"] = json!(1);
    origins.push(second);
}

/// The shape an earlier build saved for a token copy of Goblin Bushwhacker: no
/// trigger, one origin, and no stored face to compare it with.
#[test]
fn token_copy_of_a_kicker_creature_with_a_leftover_origin_stays_refused() {
    let mut s = scenario(2);
    let donor = s.add_real_card(P1, "Goblin Bushwhacker", Zone::Battlefield, db());
    let mythos = s.add_real_card(P0, "Mythos of Illuna", Zone::Hand, db());
    let mut board = Board::new(s, 2);
    board.cast_at(P0, mythos, MYTHOS, donor);
    let token = board.token_named("Goblin Bushwhacker");
    board.reloaded();
    let leftover = TriggerPrintedOrigin {
        printed_ref: board.state().objects[&donor]
            .base_printed_ref
            .clone()
            .expect("a printed card"),
        printed_occurrence: 0,
    };
    let mut saved = save(board.state());
    saved_object(&mut saved, token).insert(ORIGINS.to_string(), json!([leftover]));
    assert_refused(saved);
}

/// CR 702.143a: a foretold Grizzly Bears (Dream Devourer: "Each nonland card in
/// your hand without foretell has foretell.") is face down in exile, but nothing
/// cleared its characteristics. An origin on it is other damage. Both the zone
/// and the missing stored face keep the repair away.
#[test]
fn foretold_card_with_a_stray_origin_stays_refused() {
    let mut s = scenario(2);
    s.add_real_card(P0, "Dream Devourer", Zone::Battlefield, db());
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Hand, db());
    let mut board = Board::new(s, 2);
    board.fund(P0, &[(ManaType::Black, 2)]);
    let foretell = legal_actions(board.state())
        .into_iter()
        .find(|action| matches!(action, GameAction::Foretell { object_id, .. } if *object_id == bears))
        .expect("Grizzly Bears can be foretold");
    board.runner.act(foretell).expect("foretell the card");
    board.settle();
    let card = &board.state().objects[&bears];
    assert_eq!(card.zone, Zone::Exile);
    assert!(card.face_down);
    assert!(card.back_face.is_none());
    board.reloaded();
    let mut saved = save(board.state());
    saved_object(&mut saved, bears).insert(ORIGINS.to_string(), json!([null]));
    assert_refused(saved);
}

/// An offspring token that an earlier build turned face down: the stored face
/// has one trigger and two origins as well. Loaded, it could neither be turned
/// face up nor leave the battlefield.
#[test]
fn face_down_offspring_token_with_a_damaged_stored_face_stays_refused() {
    let Offspring {
        mut board,
        token,
        cyber,
        ..
    } = offspring();
    board.cast_at(P1, cyber, CYBER, token);
    load_stuck(&board, token);
    let mut saved = save(board.state());
    let object = saved_object(&mut saved, token);
    add_offspring_origin(&mut object["back_face"]["trigger_printed_origins"]);
    let damaged = object["back_face"]["trigger_printed_origins"].clone();
    object.insert(ORIGINS.to_string(), damaged);
    assert_refused(saved);
}

/// CR 702.140c: Gemrazer mutated over or under a face-down Goblin Instigator
/// token, as its controller chooses.
fn face_down_pile(side: MergeSide) -> (Board, ObjectId) {
    let mut s = scenario(2);
    let donor = s.add_real_card(P1, "Goblin Instigator", Zone::Battlefield, db());
    let mythos = s.add_real_card(P0, "Mythos of Illuna", Zone::Hand, db());
    let gemrazer = s.add_real_card(P0, "Gemrazer", Zone::Hand, db());
    let cyber = s.add_real_card(P1, "Cyber Conversion", Zone::Hand, db());
    let mut board = Board::new(s, 2);
    board.cast_at(P0, mythos, MYTHOS, donor);
    let token = board.token_named("Goblin Instigator");
    board.cast_at(P1, cyber, CYBER, token);
    board.priority_to(P0);
    board.fund(P0, &[(ManaType::Green, 3)]);
    board
        .runner
        .cast(gemrazer)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .casting_variant(CastingVariant::Mutate)
        .target_object(token)
        .resolve();
    board
        .runner
        .act(GameAction::ChooseMutateMergeSide { side })
        .expect("choose the side");
    board.settle();
    // A save right after the choice is refused for another reason: the spell is
    // still recorded as resolving until a player passes priority.
    board.runner.pass_holding_team().expect("priority passes");
    assert_eq!(board.state().objects[&token].merged_components.len(), 2);
    (board, token)
}

/// A merged permanent's saved copy values can hold a wrong origin too, so a pile
/// is not repaired. With Gemrazer on top, the pile is face up and only the token
/// under it is face down.
#[test]
fn pile_over_a_face_down_token_with_leftover_origins_stays_refused() {
    let (board, token) = face_down_pile(MergeSide::Top);
    let pile = &board.state().objects[&token];
    assert!(!pile.face_down);
    assert_eq!(pile.component_face_down, Some(true));
    board.reloaded();
    assert_refused(stuck_save(&board, token));
}

/// The same with Gemrazer under the token: the pile itself is face down.
#[test]
fn pile_under_a_face_down_token_with_leftover_origins_stays_refused() {
    let (board, token) = face_down_pile(MergeSide::Bottom);
    assert!(board.state().objects[&token].face_down);
    board.reloaded();
    assert_refused(stuck_save(&board, token));
}

/// The stuck manifested Room loads, and stops loading as soon as the leftover
/// origins can't be matched with its real face.
#[test]
fn manifested_room_whose_origins_do_not_match_its_stored_face_stays_refused() {
    let (board, room, ..) = manifested_room();
    load_stuck(&board, room);
    let stuck = stuck_save(&board, room);

    // The stored face names the same origins in another order.
    let mut other_origins = stuck.clone();
    saved_object(&mut other_origins, room)["back_face"]["trigger_printed_origins"]
        .as_array_mut()
        .expect("a list of origins")
        .reverse();
    assert_ne!(other_origins, stuck);
    assert_refused(other_origins);

    // There is no stored face.
    let mut no_face = stuck.clone();
    saved_object(&mut no_face, room).insert("back_face".to_string(), Value::Null);
    assert_refused(no_face);

    // One trigger is left on the face-down permanent.
    let mut one_trigger = stuck;
    let object = saved_object(&mut one_trigger, room);
    let first = object["back_face"]["trigger_definitions"][0].clone();
    assert!(first.is_object());
    object.insert(BASE.to_string(), json!([first]));
    assert_refused(one_trigger);
}
