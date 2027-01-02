//! CR 709.5: a Room on the battlefield has two halves, and its unlocked
//! designations decide which half's text it has. The engine stores the triggers
//! and static abilities of both halves, each with its door. A load sets them again
//! from the card data and has to set both halves. Other kinds of text, such as
//! replacement effects, are not covered here.
//!
//! The boards use real cards. The Rooms are cast, manifested or returned in play.

use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock};

use engine::ai_support::legal_actions;
use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::game_object::{RoomDoor, RoomUnlockState};
use engine::game::layers::{flush_layers, mark_layers_full};
use engine::game::object_reads::Reader;
use engine::game::printed_cards::{
    apply_card_face_to_back_face, apply_card_face_to_object, install_card_db,
    populate_back_face_if_dfc, rehydrate_game_from_card_db_with_finalization,
    CardDbRehydrationFinalization,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    ContinuousModification, DoorLockOp, Effect, StaticDefinition, TargetRef,
    TriggerBaseSetInstanceRef, TriggerDefinition, TriggerDefinitionOccurrenceRef,
    TriggerDefinitionRef, TriggerPrintedOrigin,
};
use engine::types::actions::GameAction;
use engine::types::game_state::{
    CastPaymentMode, GameState, ManaChoice, PersistedGameState, PersistedRestoreFinalization,
    TriggerIndex, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

fn db() -> &'static Arc<CardDatabase> {
    static DB: LazyLock<Arc<CardDatabase>> = LazyLock::new(|| {
        Arc::new(CardDatabase::from_integration_fixture_cached().expect("fixture loads"))
    });
    &DB
}

/// Card data with the named faces only, changed by `change`.
fn other_db(names: &[&str], change: impl FnOnce(&mut serde_json::Value)) -> Arc<CardDatabase> {
    let names: BTreeSet<String> = names.iter().map(|name| name.to_string()).collect();
    let mut export = serde_json::from_str(&db().export_subset_json(&names)).expect("exports");
    change(&mut export);
    Arc::new(CardDatabase::from_json_str(&export.to_string()).expect("the card data loads"))
}

fn load(state: &GameState) -> GameState {
    load_with(state, db())
}

/// The restore path of a local save: decode, prepare, rehydrate, finalize.
fn load_with(state: &GameState, db: &Arc<CardDatabase>) -> GameState {
    let saved = serde_json::to_value(PersistedGameState::capture(state.clone())).expect("saves");
    serde_json::from_value::<PersistedGameState>(saved)
        .expect("the save decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("the save is accepted")
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                db,
                CardDbRehydrationFinalization::Defer,
            );
            install_card_db(state, Arc::clone(db));
            Ok(())
        })
        .expect("the save loads")
}

/// The text of a Room and the state of its doors, without the generation of its
/// trigger set.
#[derive(Debug, PartialEq)]
struct RoomText {
    name: String,
    unlocks: Option<RoomUnlockState>,
    triggers: Vec<TriggerDefinition>,
    origins: Vec<Option<TriggerPrintedOrigin>>,
    statics: Vec<StaticDefinition>,
    live_triggers: Vec<(usize, TriggerDefinition)>,
    live_statics: Vec<StaticDefinition>,
}

/// A game with one Room in it.
struct Game {
    runner: GameRunner,
    room: ObjectId,
}

impl Game {
    /// P0 has the named Room and the extra cards. Eight Forests go under each
    /// library, so that no draw empties one.
    fn new(room: (&str, Zone), extra: &[(&str, Zone)]) -> (Self, Vec<ObjectId>) {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let room = scenario.add_real_card(P0, room.0, room.1, db());
        let extra = extra
            .iter()
            .map(|&(name, zone)| scenario.add_real_card(P0, name, zone, db()))
            .collect();
        for player in [P0, P1] {
            for _ in 0..8 {
                scenario.add_real_card(player, "Forest", Zone::Library, db());
            }
        }
        let mut runner = scenario.build();
        install_card_db(runner.state_mut(), Arc::clone(db()));
        (Game { runner, room }, extra)
    }

    /// A Room cast from hand as its `door` half, with everything resolved.
    fn cast(room: &str, door: RoomDoor, extra: &[(&str, Zone)]) -> (Self, Vec<ObjectId>) {
        let (mut game, extra) = Self::new((room, Zone::Hand), extra);
        game.cast_room(door);
        game.settle();
        (game, extra)
    }

    /// Ritual Chamber cast, then Unholy Annex unlocked.
    fn annex_and_chamber_open() -> Self {
        let (mut game, _) = Self::cast("Unholy Annex", RoomDoor::Right, &[]);
        game.unlock(RoomDoor::Left);
        assert_eq!(
            game.doors(),
            [
                (TriggerMode::UnlockDoor, Some(RoomDoor::Right)),
                (TriggerMode::Phase, Some(RoomDoor::Left)),
            ]
        );
        assert_eq!(game.demons(), 1);
        game
    }

    /// CR 709.5d: Unholy Annex cast and blinked by Flicker of Fate, so that both
    /// doors are locked.
    fn annex_locked() -> Self {
        let (mut game, extra) = Self::cast(
            "Unholy Annex",
            RoomDoor::Left,
            &[("Flicker of Fate", Zone::Hand)],
        );
        game.cast_at_room(extra[0]);
        game.assert_unlocked(false, false);
        assert_eq!(game.state().objects[&game.room].name, "");
        game
    }

    fn state(&self) -> &GameState {
        self.runner.state()
    }

    fn fund(&mut self) {
        for color in [
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Green,
            ManaType::Colorless,
        ] {
            for _ in 0..5 {
                self.runner
                    .state_mut()
                    .add_mana_to_pool(P0, ManaUnit::new(color, ObjectId(0), false, vec![]))
                    .expect("the mana is added");
            }
        }
    }

    fn cast_room(&mut self, door: RoomDoor) {
        self.fund();
        self.runner
            .cast(self.room)
            .modal_back_face(door == RoomDoor::Right)
            .resolve();
    }

    fn cast_at_room(&mut self, spell: ObjectId) {
        self.fund();
        self.runner.cast(spell).target_object(self.room).resolve();
        self.settle();
    }

    fn unlock(&mut self, door: RoomDoor) {
        self.fund();
        self.runner
            .act(GameAction::UnlockRoomDoor {
                object_id: self.room,
                door,
            })
            .expect("the door unlocks");
        self.settle();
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

    /// Goes to P0's end step and resolves what triggers there.
    fn play_end_step(&mut self) {
        self.runner.advance_to_end_step();
        assert_eq!(self.state().phase, Phase::End);
        self.settle();
    }

    /// P0's hand size, P0's life, P1's life.
    fn totals(&self) -> (usize, i32, i32) {
        let players = &self.state().players;
        (players[0].hand.len(), players[0].life, players[1].life)
    }

    fn demons(&self) -> usize {
        self.state()
            .battlefield
            .iter()
            .filter(|id| {
                let types = &self.state().objects[id].card_types;
                types.subtypes.iter().any(|subtype| subtype == "Demon")
            })
            .count()
    }

    /// The base triggers of the Room and the door each belongs to.
    fn doors(&self) -> Vec<(TriggerMode, Option<RoomDoor>)> {
        self.state().objects[&self.room]
            .base_trigger_definitions
            .iter()
            .map(|trigger| (trigger.mode.clone(), trigger.room_door))
            .collect()
    }

    /// The card face and slot that each base trigger of the Room is printed on.
    fn origins(&self) -> Vec<Option<(&str, usize)>> {
        self.state().objects[&self.room]
            .base_trigger_printed_origins
            .iter()
            .map(|origin| {
                origin
                    .as_ref()
                    .map(|o| (o.printed_ref.face_name.as_str(), o.printed_occurrence))
            })
            .collect()
    }

    /// The doors that the player with priority may unlock now, of any permanent.
    fn doors_to_unlock(&self) -> Vec<(ObjectId, RoomDoor)> {
        let mut doors: Vec<_> = legal_actions(self.state())
            .into_iter()
            .filter_map(|action| {
                if let GameAction::UnlockRoomDoor { object_id, door } = action {
                    Some((object_id, door))
                } else {
                    None
                }
            })
            .collect();
        doors.sort_by_key(|&(object_id, door)| (object_id, door == RoomDoor::Right));
        doors
    }

    fn assert_unlocked(&self, left_unlocked: bool, right_unlocked: bool) {
        assert_eq!(
            self.state().objects[&self.room].room_unlocks,
            Some(RoomUnlockState {
                left_unlocked,
                right_unlocked
            })
        );
    }

    fn text(&self) -> RoomText {
        let room = &self.state().objects[&self.room];
        assert_eq!(room.zone, Zone::Battlefield);
        assert_eq!(room.validate_trigger_definitions(), Ok(()));
        RoomText {
            name: room.name.clone(),
            unlocks: room.room_unlocks,
            triggers: room.base_trigger_definitions.to_vec(),
            origins: room.base_trigger_printed_origins.clone(),
            statics: room.base_static_definitions.to_vec(),
            live_triggers: room
                .trigger_definitions
                .iter_all()
                .map(|entry| match entry.occurrence {
                    TriggerDefinitionOccurrenceRef::Printed { printed_index, .. } => {
                        (printed_index, entry.definition.clone())
                    }
                    TriggerDefinitionOccurrenceRef::CopiedValue { .. }
                    | TriggerDefinitionOccurrenceRef::KeywordCompanion { .. }
                    | TriggerDefinitionOccurrenceRef::CopyRetained { .. }
                    | TriggerDefinitionOccurrenceRef::Granted { .. }
                    | TriggerDefinitionOccurrenceRef::ExpandedGrant { .. }
                    | TriggerDefinitionOccurrenceRef::Unmaterialized => {
                        panic!("a trigger the card doesn't print: {:?}", entry.occurrence)
                    }
                })
                .collect(),
            live_statics: room.static_definitions.iter_all().cloned().collect(),
        }
    }

    fn loaded_with(&self, db: &Arc<CardDatabase>) -> Self {
        Game {
            runner: GameRunner::from_state(load_with(self.state(), db)),
            room: self.room,
        }
    }

    fn generation(&self) -> TriggerBaseSetInstanceRef {
        self.state().objects[&self.room].trigger_base_set_instance
    }

    /// The game after one load. The Room has to have the `expected` text, and the
    /// same trigger set as in the save, so that references to it stay valid.
    fn loaded_as(&self, expected: &RoomText) -> Self {
        let loaded = self.loaded_with(db());
        assert_eq!(&loaded.text(), expected);
        assert_eq!(loaded.generation(), self.generation());
        loaded
    }

    /// The game after one load and after two.
    fn loaded_twice_as(&self, expected: &RoomText) -> [Self; 2] {
        let once = self.loaded_as(expected);
        let twice = once.loaded_as(expected);
        [once, twice]
    }

    /// Resolves Teferi's Protection, which phases out all permanents of P0, and goes to
    /// P1's upkeep.
    fn phase_out(&mut self, protection: ObjectId) {
        self.fund();
        self.runner.cast(protection).resolve();
        self.settle();
        self.runner.advance_to_end_step();
        self.runner.advance_to_upkeep();
        assert_eq!(self.state().active_player, P1);
    }

    /// Goes on to P0's upkeep, where P0's permanents have phased in.
    fn phase_in(&mut self) {
        self.runner.advance_to_end_step();
        self.runner.advance_to_upkeep();
        assert_eq!(self.state().active_player, P0);
    }

    /// Whether the game's cast history names the Room's object.
    fn was_cast(&self) -> bool {
        let mut casts = self
            .state()
            .spells_cast_this_game_by_player
            .values()
            .flatten();
        casts.any(|cast| cast.spell_object_id == Some(self.room))
    }

    fn copy(&self) -> Self {
        Game {
            runner: GameRunner::from_state(self.state().clone()),
            room: self.room,
        }
    }

    /// This game, and the same after one load and after two.
    fn and_loaded(self) -> [Self; 3] {
        let [once, twice] = self.loaded_twice_as(&self.text());
        [self, once, twice]
    }

    /// Leaves the Room as a load that restores the shown half alone does: that
    /// half's text without a door, in a new trigger set. Returns its text before.
    fn damage(&mut self) -> RoomText {
        let before = self.text();
        let state = self.runner.state_mut();
        let room = state.objects.get_mut(&self.room).unwrap();
        let shown = &room.printed_ref.as_ref().expect("a printed card").face_name;
        let face = db().get_face_by_name(shown).expect("in the fixture");
        apply_card_face_to_object(room, face);
        mark_layers_full(state);
        TriggerIndex::rebuild_from_battlefield(state);
        assert_eq!(self.doors(), [(before.triggers[0].mode.clone(), None)]);
        assert_eq!(self.origins(), []);
        before
    }

    /// The reference to its definition that a waiting trigger of the Room carries.
    fn waiting_reference(&self) -> TriggerDefinitionRef {
        let state = self.state();
        let ability = match &state.pending_trigger {
            Some(pending) => &*pending.ability,
            None => {
                assert_eq!(state.stack.len(), 1);
                state.stack[0].ability().expect("an ability")
            }
        };
        ability
            .trigger_definition_ref
            .clone()
            .expect("the trigger names its definition")
    }

    /// The waiting trigger names the Room's current definition in slot 0.
    fn assert_waiting_trigger_is_current(&self, mode: TriggerMode) -> TriggerDefinitionRef {
        let reference = self.waiting_reference();
        let room = &self.state().objects[&self.room];
        let entry = &room.trigger_definitions[0];
        assert_eq!(entry.definition.mode, mode);
        assert_eq!(
            entry.occurrence,
            TriggerDefinitionOccurrenceRef::Printed {
                base_set: room.trigger_base_set_instance,
                printed_index: 0,
            }
        );
        assert_eq!(reference, room.trigger_definition_ref(entry));
        reference
    }

    /// Goes to P0's end step, where the trigger of Unholy Annex waits.
    fn reach_waiting_annex_trigger(&mut self) -> TriggerDefinitionRef {
        self.runner.advance_to_end_step();
        assert_eq!(self.state().phase, Phase::End);
        assert_eq!(self.state().stack.len(), 1);
        self.assert_waiting_trigger_is_current(TriggerMode::Phase)
    }
}

/// Unholy Annex ("At the beginning of your end step, draw a card. If you control
/// a Demon, each opponent loses 2 life and you gain 2 life. Otherwise, you lose 2
/// life.") is the half that was not cast.
#[test]
fn half_unlocked_later_keeps_its_trigger() {
    for mut game in Game::annex_and_chamber_open().and_loaded() {
        assert_eq!(game.totals(), (0, 20, 20));
        game.play_end_step();
        assert_eq!(game.totals(), (1, 22, 18));
        assert_eq!(game.demons(), 1);
    }
}

/// CR 709.5h: Ritual Chamber ("When you unlock this door, create a 6/6 black
/// Demon creature token with flying.") is unlocked after the load.
#[test]
fn half_still_locked_can_be_unlocked_after_a_load() {
    let (game, _) = Game::cast("Unholy Annex", RoomDoor::Left, &[]);
    for mut game in game.and_loaded() {
        assert_eq!(game.demons(), 0);
        game.unlock(RoomDoor::Right);
        assert_eq!(game.demons(), 1);
        game.assert_unlocked(true, true);
    }
}

/// Greenhouse ("Lands you control have "{T}: Add one mana of any color."") is the
/// half that was not cast. Rickety Gazebo mills four cards and may return two.
#[test]
fn half_unlocked_later_keeps_its_static_ability() {
    let (mut game, extra) = Game::new(("Greenhouse", Zone::Hand), &[("Forest", Zone::Battlefield)]);
    game.cast_room(RoomDoor::Right);
    game.runner.advance_until_stack_empty();
    assert!(
        matches!(
            game.state().waiting_for,
            WaitingFor::EffectZoneChoice {
                player: P0,
                up_to: true,
                ..
            }
        ),
        "{:?}",
        game.state().waiting_for
    );
    game.runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("nothing is returned");
    game.settle();
    let forest = extra[0];
    assert_eq!(game.state().objects[&forest].abilities.len(), 1);
    game.unlock(RoomDoor::Left);
    for mut game in game.and_loaded() {
        let red = |game: &Game| {
            let pool = &game.state().players[0].mana_pool;
            pool.count_color(ManaType::Red)
        };
        assert_eq!(red(&game), 0);
        game.runner
            .act(GameAction::ActivateAbility {
                source_id: forest,
                ability_index: 1,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("the Forest has the ability from Greenhouse");
        game.runner
            .act(GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Red),
                count: 1,
            })
            .expect("red is one of the colors");
        assert_eq!(red(&game), 1);
        assert!(game.state().objects[&forest].tapped);
    }
}

/// CR 709.5 + CR 709.5d: a Room that wasn't cast has neither half's text, until a
/// door is unlocked.
#[test]
fn locked_halves_stay_silent_after_a_load() {
    for mut game in Game::annex_locked().and_loaded() {
        let mut unlocked = game.copy();
        game.play_end_step();
        assert_eq!(game.totals(), (0, 20, 20));

        unlocked.unlock(RoomDoor::Left);
        unlocked.play_end_step();
        assert_eq!(unlocked.totals(), (1, 18, 20));
    }
}

/// CR 709.5g: Keys to the House ("Lock or unlock a door of target Room you
/// control.") locks Unholy Annex again.
#[test]
fn half_locked_again_stays_silent_after_a_load() {
    let (mut game, extra) = Game::cast(
        "Unholy Annex",
        RoomDoor::Left,
        &[("Keys to the House", Zone::Battlefield)],
    );
    game.unlock(RoomDoor::Right);
    game.fund();
    let room = game.room;
    game.runner
        .activate(extra[0], 1)
        .target_object(room)
        .resolve();
    let WaitingFor::ChooseRoomDoor {
        object_id, options, ..
    } = &game.state().waiting_for
    else {
        panic!("{:?}", game.state().waiting_for);
    };
    assert_eq!(*object_id, room);
    assert!(options.contains(&(DoorLockOp::Lock, RoomDoor::Left)));
    game.runner
        .act(GameAction::ChooseRoomDoor {
            object_id: room,
            op: DoorLockOp::Lock,
            door: RoomDoor::Left,
        })
        .expect("the door locks");
    game.settle();
    game.assert_unlocked(false, true);
    for mut game in game.and_loaded() {
        game.play_end_step();
        assert_eq!(game.totals(), (0, 20, 20));
        assert_eq!(game.demons(), 1);
    }
}

/// A save whose Room has lost a half gets it back once, and no trigger happens
/// again.
#[test]
fn damaged_room_gets_its_other_half_back_once() {
    let mut game = Game::annex_and_chamber_open();
    let whole = game.damage();
    for mut game in game.loaded_twice_as(&whole) {
        assert_eq!(
            game.origins(),
            [Some(("Ritual Chamber", 0)), Some(("Unholy Annex", 0))]
        );
        assert_eq!(game.demons(), 1);
        game.play_end_step();
        assert_eq!(game.totals(), (1, 22, 18));
        assert_eq!(game.demons(), 1);
    }
}

/// A load that gives a Room its other half back unlocks no door.
#[test]
fn damaged_room_keeps_its_doors_locked() {
    let mut game = Game::annex_locked();
    let whole = game.damage();
    for mut game in game.loaded_twice_as(&whole) {
        game.assert_unlocked(false, false);
        assert_eq!(game.state().objects[&game.room].name, "");
        assert_eq!(
            game.doors(),
            [
                (TriggerMode::Phase, Some(RoomDoor::Left)),
                (TriggerMode::UnlockDoor, Some(RoomDoor::Right)),
            ]
        );
        game.play_end_step();
        assert_eq!(game.totals(), (0, 20, 20));
        assert_eq!(game.demons(), 0);
    }
}

/// A trigger of a damaged Room that waits on the stack resolves once after the load
/// (CR 113.7a: it exists independently of its source). The engine also keeps a
/// reference from it to its definition, and that has to stay valid.
#[test]
fn waiting_trigger_of_a_damaged_room_stays_linked() {
    let (mut game, _) = Game::cast("Unholy Annex", RoomDoor::Left, &[]);
    let whole = game.damage();
    let reference = game.reach_waiting_annex_trigger();
    for mut game in game.loaded_twice_as(&whole) {
        assert_eq!(
            game.assert_waiting_trigger_is_current(TriggerMode::Phase),
            reference
        );
        game.settle();
        assert_eq!(game.totals(), (1, 18, 20));
    }
}

/// The same with a Room that was never damaged.
#[test]
fn waiting_trigger_of_a_room_stays_linked() {
    let (mut game, _) = Game::cast("Unholy Annex", RoomDoor::Left, &[]);
    let reference = game.reach_waiting_annex_trigger();
    for mut game in game.and_loaded() {
        assert_eq!(
            game.assert_waiting_trigger_is_current(TriggerMode::Phase),
            reference
        );
        game.settle();
        assert_eq!(game.totals(), (1, 18, 20));
    }
}

/// Bottomless Pool ("When you unlock this door, return up to one target creature
/// to its owner's hand.") waits for its target at the save.
#[test]
fn trigger_waiting_for_its_target_stays_linked() {
    let (mut game, extra) = Game::new(
        ("Bottomless Pool", Zone::Hand),
        &[("Bear Cub", Zone::Battlefield)],
    );
    let bear = extra[0];
    game.fund();
    let room = game.room;
    game.runner.cast(room).modal_back_face(false).commit();
    for _ in 0..4 {
        if !matches!(game.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        game.runner.pass_holding_team().expect("priority passes");
    }
    let prompt = game.state().waiting_for.clone();
    assert!(
        matches!(
            prompt,
            WaitingFor::TriggerTargetSelection { player: P0, .. }
        ),
        "{prompt:?}"
    );
    let reference = game.assert_waiting_trigger_is_current(TriggerMode::UnlockDoor);
    for mut game in game.and_loaded() {
        assert_eq!(game.state().waiting_for, prompt);
        assert_eq!(
            game.assert_waiting_trigger_is_current(TriggerMode::UnlockDoor),
            reference
        );
        game.runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bear)),
            })
            .expect("the bear is a legal target");
        game.settle();
        assert_eq!(game.state().objects[&bear].zone, Zone::Hand);
        assert_eq!(game.totals(), (1, 20, 20));
    }
}

/// CR 709.5c: only a permanent on the battlefield has unlocked designations. A card
/// fresh from the card data, or loaded in another zone, has the shown half's triggers
/// in its base without a door. A load keeps it that way, and casting the card gives
/// both halves.
#[test]
fn room_off_the_battlefield_has_no_doors() {
    let (game, extra) = Game::new(
        ("Unholy Annex", Zone::Hand),
        &[("Bottomless Pool", Zone::Library)],
    );
    let once = Game {
        runner: GameRunner::from_state(load(game.state())),
        room: game.room,
    };
    let twice = Game {
        runner: GameRunner::from_state(load(once.state())),
        room: game.room,
    };
    for mut game in [game, once, twice] {
        assert_eq!(game.doors(), [(TriggerMode::Phase, None)]);
        let in_library = &game.state().objects[&extra[0]];
        assert_eq!(in_library.zone, Zone::Library);
        assert_eq!(in_library.base_trigger_definitions.len(), 1);
        assert_eq!(in_library.base_trigger_definitions[0].room_door, None);

        game.cast_room(RoomDoor::Right);
        game.settle();
        assert_eq!(
            game.doors(),
            [
                (TriggerMode::UnlockDoor, Some(RoomDoor::Right)),
                (TriggerMode::Phase, Some(RoomDoor::Left)),
            ]
        );
        assert_eq!(game.demons(), 1);
    }
}

/// A Room cast as its right half and then blinked comes back showing its left half. After
/// a load it has each half once, whatever text it had before.
#[test]
fn room_cast_as_its_right_half_and_blinked_has_each_half_once_after_a_load() {
    let (mut game, extra) = Game::cast(
        "Unholy Annex",
        RoomDoor::Right,
        &[("Flicker of Fate", Zone::Hand)],
    );
    game.cast_at_room(extra[0]);
    game.assert_unlocked(false, false);

    let once = Game {
        runner: GameRunner::from_state(load(game.state())),
        room: game.room,
    };
    let twice = once.loaded_as(&once.text());
    for mut game in [once, twice] {
        assert_eq!(
            game.doors(),
            [
                (TriggerMode::Phase, Some(RoomDoor::Left)),
                (TriggerMode::UnlockDoor, Some(RoomDoor::Right)),
            ]
        );
        assert_eq!(
            game.origins(),
            [Some(("Unholy Annex", 0)), Some(("Ritual Chamber", 0))]
        );
        game.assert_unlocked(false, false);
        assert_eq!(game.demons(), 1, "from the cast");
        game.unlock(RoomDoor::Right);
        assert_eq!(game.demons(), 2);
        game.play_end_step();
        assert_eq!(game.totals(), (0, 20, 20));
    }
}

/// CR 701.40a: Soul Summons ("Manifest the top card of your library.") manifests
/// Bottomless Pool // Locker Room, and Cloudshift ("Exile target creature you
/// control, then return that card to the battlefield under your control.")
/// returns it face up, without a stored other half. After a load, Locker Room
/// ("Whenever one or more creatures you control deal combat damage to a player, draw
/// a card.") can be unlocked and works.
#[test]
fn room_that_was_manifested_keeps_both_halves() {
    let (mut game, extra) = Game::new(
        ("Bottomless Pool", Zone::Library),
        &[
            ("Soul Summons", Zone::Hand),
            ("Cloudshift", Zone::Hand),
            ("Bear Cub", Zone::Battlefield),
        ],
    );
    game.fund();
    game.runner.cast(extra[0]).resolve();
    game.settle();
    assert!(game.state().objects[&game.room].face_down);
    game.cast_at_room(extra[1]);
    let room = &game.state().objects[&game.room];
    assert!(!room.face_down);
    assert!(room.back_face.is_none());
    assert!(!game.was_cast(), "the Room was put onto the battlefield");
    let games = game.and_loaded();
    for game in &games {
        game.assert_unlocked(false, false);
        assert_eq!(
            game.doors(),
            [
                (TriggerMode::UnlockDoor, Some(RoomDoor::Left)),
                (
                    TriggerMode::DamageDoneOnceByController,
                    Some(RoomDoor::Right)
                ),
            ]
        );
        assert_eq!(
            game.origins(),
            [Some(("Bottomless Pool", 0)), Some(("Locker Room", 0))]
        );
    }

    // Before a load the right door can't be unlocked, because the stored other half is
    // missing. That is a separate fault.
    let [_, once, twice] = games;
    for mut game in [once, twice] {
        game.unlock(RoomDoor::Right);
        game.assert_unlocked(false, true);
        assert_eq!(game.totals(), (0, 20, 20));
        game.runner.advance_to_combat();
        game.runner
            .declare_attackers(&[(extra[2], AttackTarget::Player(P1))])
            .expect("Bear Cub attacks");
        game.runner.combat_damage();
        game.settle();
        assert_eq!(game.totals(), (1, 20, 18));
    }
}

/// CR 611.2a + CR 514.2: Mirage Mirror ("{2}: This artifact becomes a copy of target
/// artifact, creature, enchantment, or land until end of turn.") copies Ritual Chamber,
/// and only the Mirror's right door is unlocked. The game is loaded one to three times,
/// during the copy and after it. Then the Mirror is Mirage Mirror again, with no door to
/// unlock, and the Room beside it still has both halves.
#[test]
fn copy_of_a_room_ends_cleanly_after_loads() {
    for (during, after) in [(1, 0), (2, 0), (1, 1), (3, 0), (2, 1), (1, 2)] {
        let case = format!("loads during the copy: {during}, after it: {after}");
        let (mut game, extra) = Game::cast(
            "Unholy Annex",
            RoomDoor::Right,
            &[("Mirage Mirror", Zone::Battlefield)],
        );
        let (room, mirror) = (game.room, extra[0]);
        game.fund();
        game.runner
            .activate(mirror, 0)
            .target_object(room)
            .resolve();
        game.settle();
        assert_eq!(
            game.doors_to_unlock(),
            [
                (room, RoomDoor::Left),
                (mirror, RoomDoor::Left),
                (mirror, RoomDoor::Right)
            ],
            "{case}"
        );
        game.room = mirror;
        game.unlock(RoomDoor::Right);
        game.assert_unlocked(false, true);
        assert_eq!(game.demons(), 2, "one from each unlocked Ritual Chamber");
        for _ in 0..during {
            game = game.loaded_with(db());
            assert_eq!(
                game.state().objects[&mirror].name,
                "Ritual Chamber",
                "{case}"
            );
        }

        game.runner.advance_to_end_step();
        game.runner.advance_to_upkeep();
        assert_eq!(game.state().active_player, P1, "{case}");
        for _ in 0..after {
            game = game.loaded_with(db());
        }
        game.runner.advance_to_end_step();
        game.runner.advance_to_upkeep();
        game.runner.advance_to_phase(Phase::PreCombatMain);
        assert_eq!(game.state().phase, Phase::PreCombatMain, "{case}");
        assert_eq!(game.state().active_player, P0, "{case}");
        game.fund();
        assert_eq!(game.doors_to_unlock(), [(room, RoomDoor::Left)], "{case}");
        game.runner.advance_to_combat();
        game.runner.declare_attackers(&[]).expect("no attack");
        game.runner.advance_to_end_step();
        assert_eq!(game.state().phase, Phase::End, "{case}");
        assert!(game.state().stack.is_empty(), "{case}");
        // One card from the draw step.
        assert_eq!(game.totals(), (1, 20, 20), "{case}");

        let face = db().get_face_by_name("Mirage Mirror").unwrap();
        let object = &game.state().objects[&mirror];
        assert_eq!(object.name, "Mirage Mirror", "{case}");
        assert_eq!(object.base_name, "Mirage Mirror", "{case}");
        assert_eq!(object.card_types, face.card_type, "{case}");
        assert_eq!(object.base_card_types, face.card_type, "{case}");
        assert_eq!(*object.abilities, face.abilities, "{case}");
        assert_eq!(*object.base_abilities, face.abilities, "{case}");
        assert!(object.base_trigger_definitions.is_empty(), "{case}");
        assert_eq!(object.trigger_definitions.iter_all().count(), 0, "{case}");
        assert!(object.base_static_definitions.is_empty(), "{case}");
        assert_eq!(object.static_definitions.iter_all().count(), 0, "{case}");
        assert!(object.back_face.is_none(), "{case}");

        game.room = room;
        game.assert_unlocked(false, true);
        assert_eq!(game.text().name, "Ritual Chamber", "{case}");
        assert_eq!(
            game.doors(),
            [
                (TriggerMode::UnlockDoor, Some(RoomDoor::Right)),
                (TriggerMode::Phase, Some(RoomDoor::Left)),
            ],
            "{case}"
        );
    }
}

/// CR 707.2 + CR 709.5: the board above, saved by a version that could not read Ritual
/// Chamber's trigger ("When you unlock this door, create a 6/6 black Demon creature token with
/// flying."). That version is synthetic: this one reads the trigger, so the test takes its
/// effect out of the copy by hand before the save. The load reads it again from the card, and
/// it stays in the Mirror's right half: unlocking Unholy Annex there makes no Demon.
#[test]
fn copied_room_trigger_that_was_unread_returns_to_its_own_door() {
    let (mut game, extra) = Game::cast(
        "Unholy Annex",
        RoomDoor::Right,
        &[("Mirage Mirror", Zone::Battlefield)],
    );
    let (room, mirror) = (game.room, extra[0]);
    game.fund();
    game.runner
        .activate(mirror, 0)
        .target_object(room)
        .resolve();
    game.settle();
    game.room = mirror;
    let copied = |game: &Game| -> Vec<(TriggerDefinition, bool)> {
        let object = &game.state().objects[&mirror];
        object
            .trigger_definitions
            .iter_all()
            .map(|entry| {
                let trigger = entry.definition.clone();
                let unread = trigger
                    .execute
                    .as_ref()
                    .is_some_and(|ability| matches!(*ability.effect, Effect::Unimplemented { .. }));
                (trigger, unread)
            })
            .collect()
    };
    let read = copied(&game);
    assert_eq!(
        read.iter()
            .map(|(trigger, unread)| (trigger.mode.clone(), trigger.room_door, *unread))
            .collect::<Vec<_>>(),
        [
            (TriggerMode::UnlockDoor, Some(RoomDoor::Right), false),
            (TriggerMode::Phase, Some(RoomDoor::Left), false),
        ]
    );

    let state = game.runner.state_mut();
    let mut taken_out = 0;
    for effect in state.transient_continuous_effects.iter_mut() {
        for modification in effect.modifications.iter_mut() {
            let ContinuousModification::CopyValues { values, .. } = modification else {
                continue;
            };
            for trigger in Arc::make_mut(&mut values.trigger_definitions) {
                if trigger.mode == TriggerMode::UnlockDoor {
                    let ability = trigger.execute.as_mut().expect("it creates a token");
                    *ability.effect = Effect::unimplemented(
                        "create",
                        "a 6/6 black Demon creature token with flying",
                    );
                    taken_out += 1;
                }
            }
        }
    }
    assert_eq!(taken_out, 1);
    mark_layers_full(state);
    flush_layers(state);
    let unread: Vec<_> = copied(&game).iter().map(|(_, unread)| *unread).collect();
    assert_eq!(unread, [true, false], "the save holds the unread trigger");

    let once = game.loaded_with(db());
    let twice = once.loaded_with(db());
    for mut game in [once, twice] {
        assert_eq!(copied(&game), read);
        assert_eq!(game.demons(), 1, "from the cast");
        game.unlock(RoomDoor::Left);
        game.assert_unlocked(true, false);
        assert_eq!(game.demons(), 1, "Ritual Chamber's door is still locked");
        game.unlock(RoomDoor::Right);
        game.assert_unlocked(true, true);
        assert_eq!(game.demons(), 2);
    }
}

/// CR 702.26f: a copy effect that ends while a permanent is phased out doesn't apply when
/// it phases in. A duplicate of Kithkin Zealot, conjured by Kithkin Brinefarer, has no
/// printed reference of its own. Mirrorweave makes it a copy of Ritual Chamber, which Zur
/// has turned into a creature, and the duplicate's right door is unlocked. Teferi's
/// Protection phases it out. Loads while it is phased out and after it has phased in must
/// leave it Kithkin Zealot, without a trigger or a door of the Room.
///
/// Kithkin Brinefarer is Arena-only. No paper card fits: this needs a permanent that isn't a
/// token and has no printed reference of its own, and only conjuring makes one. Paper cards
/// make copies that are tokens, or change a card that has its own reference.
#[test]
fn phased_out_duplicate_that_was_a_copy_of_a_room_is_its_own_card_again() {
    let (mut game, extra) = Game::new(
        ("Unholy Annex", Zone::Hand),
        &[
            ("Kithkin Zealot", Zone::Library),
            ("Kithkin Brinefarer", Zone::Battlefield),
            ("Zur, Eternal Schemer", Zone::Battlefield),
            ("Divination", Zone::Hand),
            ("Mirrorweave", Zone::Hand),
            ("Teferi's Protection", Zone::Hand),
        ],
    );
    let [zealot, _, zur, divination, mirrorweave, protection] = extra[..] else {
        panic!("six cards");
    };
    game.fund();
    game.runner.cast(divination).resolve();
    game.settle();
    let duplicate = *game.state().players[0]
        .hand
        .iter()
        .find(|id| **id != zealot && game.state().objects[id].name == "Kithkin Zealot")
        .expect("Brinefarer conjures a duplicate");
    game.fund();
    game.runner.cast(duplicate).target_player(P1).resolve();
    game.settle();
    game.cast_room(RoomDoor::Right);
    game.settle();
    let room = game.room;
    game.fund();
    game.runner.activate(zur, 0).target_object(room).resolve();
    game.settle();
    game.cast_at_room(mirrorweave);

    game.room = duplicate;
    game.unlock(RoomDoor::Right);
    game.assert_unlocked(false, true);
    game.phase_out(protection);
    let object = &game.state().objects[&duplicate];
    assert!(object.is_phased_out_permanent());
    assert!(!object.is_token);
    assert_eq!(object.name, "Ritual Chamber");
    assert!(object.printed_ref.is_some());
    assert_eq!(object.base_printed_ref, None);

    let zealot = db().get_face_by_name("Kithkin Zealot").unwrap();
    for (while_out, after) in [(0, 0), (1, 0), (2, 0), (0, 1), (1, 1)] {
        let mut game = game.copy();
        for _ in 0..while_out {
            game = game.loaded_with(db());
        }
        game.phase_in();
        for _ in 0..after {
            game = game.loaded_with(db());
        }
        let loads = format!("{while_out} loads while phased out, {after} after");
        let object = &game.state().objects[&duplicate];
        assert!(!object.is_phased_out(), "{loads}");
        assert_eq!(object.name, "Kithkin Zealot", "{loads}");
        assert_eq!(object.base_name, "Kithkin Zealot", "{loads}");
        assert_eq!(object.card_types, zealot.card_type, "{loads}");
        let triggers: Vec<_> = object
            .trigger_definitions
            .iter_all()
            .map(|entry| entry.definition.clone())
            .collect();
        assert_eq!(triggers, zealot.triggers, "{loads}");
        assert_eq!(*object.base_trigger_definitions, zealot.triggers, "{loads}");

        game.runner.advance_to_phase(Phase::PreCombatMain);
        game.fund();
        assert_eq!(game.doors_to_unlock(), [(room, RoomDoor::Left)], "{loads}");
        let before = game.totals();
        game.runner.advance_to_combat();
        game.runner.declare_attackers(&[]).expect("no attack");
        game.runner.advance_to_end_step();
        assert_eq!(game.state().phase, Phase::End);
        assert!(game.state().stack.is_empty(), "{loads}");
        assert_eq!(game.totals(), before, "{loads}");
    }
}

/// Saves from before `base_printed_ref` existed lack it on every object. There is no such
/// save with a phased-out permanent here, so this test removes the field from a current
/// game. Bear Cub shows its own card, so the load has to fill the field in while Bear Cub is
/// phased out. Otherwise phasing in would clear `printed_ref` too, and no later load could
/// bring it back.
#[test]
fn phased_out_card_without_its_own_reference_gets_it_back() {
    let (mut game, extra) = Game::new(
        ("Unholy Annex", Zone::Hand),
        &[
            ("Bear Cub", Zone::Battlefield),
            ("Teferi's Protection", Zone::Hand),
        ],
    );
    let bear = extra[0];
    game.phase_out(extra[1]);
    let object = game.runner.state_mut().objects.get_mut(&bear).unwrap();
    assert!(object.is_phased_out_permanent());
    let own = object.base_printed_ref.take();
    assert!(own.is_some());
    assert_eq!(object.printed_ref, own);

    let mut game = game.loaded_with(db());
    game.phase_in();
    let loaded = game.loaded_with(db());
    for game in [game, loaded] {
        let object = &game.state().objects[&bear];
        assert!(!object.is_phased_out());
        assert_eq!(object.name, "Bear Cub");
        assert_eq!(object.printed_ref, own);
        assert_eq!(object.base_printed_ref, own);
    }
}

/// The same for a manifested Bear Cub (CR 701.40a). The releases without the field also
/// kept `printed_ref` on a face-down card, so this test sets it again on a current game. A
/// face-down card has no name, so the name can't tell that it shows itself. The load still
/// has to set the stored face again from the card data: the save has a wrong power of 3, and
/// Bear Cub is a 2/2.
#[test]
fn phased_out_face_down_card_without_its_own_reference_is_still_loaded() {
    let (mut game, extra) = Game::new(
        ("Bear Cub", Zone::Library),
        &[
            ("Soul Summons", Zone::Hand),
            ("Teferi's Protection", Zone::Hand),
        ],
    );
    let bear = game.room;
    game.fund();
    game.runner.cast(extra[0]).resolve();
    game.settle();
    game.phase_out(extra[1]);
    let object = game.runner.state_mut().objects.get_mut(&bear).unwrap();
    assert!(object.is_phased_out_permanent());
    assert!(object.face_down);
    assert_eq!(object.base_printed_ref, None);
    let stored = object.back_face.as_mut().unwrap();
    assert_eq!(stored.power, Some(2));
    stored.power = Some(3);
    let own = stored.printed_ref.clone();
    assert!(own.is_some());
    object.printed_ref = own.clone();

    let mut game = game.loaded_with(db());
    game.phase_in();
    let loaded = game.loaded_with(db());
    for mut game in [game, loaded] {
        let object = &game.state().objects[&bear];
        assert!(!object.is_phased_out());
        assert!(object.face_down);
        assert_eq!(object.name, "");
        assert_eq!(object.power(Reader::Outside), Some(2));
        game.runner.advance_to_phase(Phase::PreCombatMain);
        game.fund();
        game.runner
            .act(GameAction::TurnFaceUp {
                object_id: bear,
                x: Some(0),
            })
            .expect("Bear Cub turns face up");
        let object = &game.state().objects[&bear];
        assert_eq!(object.name, "Bear Cub");
        assert_eq!(object.power(Reader::Outside), Some(2));
        assert_eq!(object.printed_ref, own);
        assert_eq!(object.base_printed_ref, own);
    }
}

/// What the load of v0.149.0 did to the cards on a board: each one got the printed face it
/// showed as its own, also while it was a copy, and the other printed face if it had none.
fn load_as_an_older_version(state: &mut GameState) {
    let ids: Vec<_> = state.objects.keys().copied().collect();
    for id in ids {
        let object = state.objects.get_mut(&id).unwrap();
        assert!(!object.face_down, "no board here has a face-down card");
        let shown = object.printed_ref.as_ref();
        let Some(face) = shown.and_then(|shown| db().get_face_by_printed_ref(shown)) else {
            continue;
        };
        if object.is_token {
            continue;
        }
        apply_card_face_to_object(object, face);
        if let Some(back) = object.back_face.as_mut() {
            let other = back.printed_ref.clone().expect("a printed other face");
            let other = db().get_face_by_printed_ref(&other);
            apply_card_face_to_back_face(back, other.expect("in the fixture"));
        }
        populate_back_face_if_dfc(object, db(), face);
    }
    mark_layers_full(state);
    TriggerIndex::rebuild_from_battlefield(state);
}

/// A save in which a Mirage Mirror has become a Room for good. P0 cast `room` as its `door`
/// half, Mirage Mirror became a copy of it, and only the Mirror's right door was unlocked. An
/// older version loaded the game during the copy, and the copy has ended. It is P0's next main
/// phase, and P0 also has a Bear Cub. Returns the game with the Mirror as its Room, the cast
/// Room and Bear Cub.
fn mirror_that_an_older_version_made_a_room(
    room: &str,
    door: RoomDoor,
) -> (Game, ObjectId, ObjectId) {
    let (mut game, extra) = Game::new(
        (room, Zone::Hand),
        &[
            ("Mirage Mirror", Zone::Battlefield),
            ("Bear Cub", Zone::Battlefield),
        ],
    );
    let (room, mirror, bear) = (game.room, extra[0], extra[1]);
    game.fund();
    game.runner
        .cast(room)
        .modal_back_face(door == RoomDoor::Right)
        .commit();
    for _ in 0..8 {
        if matches!(
            game.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player: P0, .. }
        ) {
            game.runner
                .act(GameAction::ChooseTarget { target: None })
                .expect("Bottomless Pool returns up to one creature");
        } else if !game.state().stack.is_empty() {
            game.runner.pass_holding_team().expect("priority passes");
        }
    }
    game.settle();
    game.fund();
    game.runner
        .activate(mirror, 0)
        .target_object(room)
        .resolve();
    game.settle();
    game.room = mirror;
    game.unlock(RoomDoor::Right);

    load_as_an_older_version(game.runner.state_mut());
    game.runner.advance_to_combat();
    game.runner.declare_attackers(&[]).expect("no attack");
    game.runner.advance_to_end_step();
    game.runner.advance_to_upkeep();
    game.runner.advance_to_end_step();
    game.runner.advance_to_upkeep();
    game.runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(game.state().active_player, P0);
    assert_eq!(game.state().phase, Phase::PreCombatMain);
    let object = &game.state().objects[&mirror];
    assert_eq!(object.base_printed_ref, object.printed_ref);
    assert_ne!(
        object.base_name, "Mirage Mirror",
        "the Mirror's own card is lost"
    );
    assert!(object.back_face.is_some(), "as in a save of that version");
    game.assert_unlocked(false, true);
    (game, room, bear)
}

/// Mirage Mirror was a copy of Bottomless Pool. The unlocked door is Locker Room's ("Whenever
/// one or more creatures you control deal combat damage to a player, draw a card."), but a load
/// must not give the Mirror that trigger. Bottomless Pool beside it lost the same half in the
/// same load and gets it back, because it was cast as a Room.
#[test]
fn mirror_that_was_bottomless_pool_gets_no_locker_room() {
    let (game, room, bear) =
        mirror_that_an_older_version_made_a_room("Bottomless Pool", RoomDoor::Left);
    let mirror = game.room;
    let once = game.loaded_with(db());
    let twice = once.loaded_with(db());
    for mut game in [once, twice] {
        assert_eq!(game.doors(), [(TriggerMode::UnlockDoor, None)]);
        game.room = room;
        assert_eq!(
            game.doors(),
            [
                (TriggerMode::UnlockDoor, Some(RoomDoor::Left)),
                (
                    TriggerMode::DamageDoneOnceByController,
                    Some(RoomDoor::Right)
                ),
            ]
        );
        let mut opened = game.copy();
        opened.unlock(RoomDoor::Right);
        // One card from the draw step. Locker Room draws another for the cast Room only.
        for (mut game, cards) in [(game, 1), (opened, 2)] {
            game.runner.advance_to_combat();
            game.runner
                .declare_attackers(&[(bear, AttackTarget::Player(P1))])
                .expect("Bear Cub attacks");
            game.runner.combat_damage();
            game.settle();
            assert_eq!(game.totals(), (cards, 20, 18));
            assert!(game.state().battlefield.contains(&mirror));
        }
    }
}

/// Card data of a board with Unholy Annex, from before the export recorded which half of a card
/// is printed first.
fn annex_data_without_printed_order() -> Arc<CardDatabase> {
    let names = ["Unholy Annex", "Ritual Chamber", "Mirage Mirror", "Forest"];
    other_db(&names, |export| {
        for half in ["unholy annex", "ritual chamber"] {
            let order = export[half].as_object_mut().unwrap().remove("face_index");
            assert!(order.is_some_and(|order| order.is_u64()));
        }
    })
}

/// Mirage Mirror was a copy of Ritual Chamber. The unlocked right door is Ritual Chamber's, but
/// the Mirror's stored orientation says left. A load must not put Unholy Annex's trigger behind
/// that door, also with older card data that doesn't record which half is printed first.
#[test]
fn mirror_that_was_ritual_chamber_gets_no_unholy_annex() {
    let without_order = annex_data_without_printed_order();
    let (game, _, _) = mirror_that_an_older_version_made_a_room("Unholy Annex", RoomDoor::Right);
    for data in [db(), &without_order] {
        let once = game.loaded_with(data);
        let twice = once.loaded_with(data);
        for mut game in [game.copy(), once, twice] {
            assert_eq!(game.state().objects[&game.room].base_name, "Ritual Chamber");
            game.assert_unlocked(false, true);
            assert_eq!(game.doors(), [(TriggerMode::UnlockDoor, None)]);
            game.runner.advance_to_combat();
            game.runner.declare_attackers(&[]).expect("no attack");
            game.runner.advance_to_end_step();
            assert_eq!(game.state().phase, Phase::End);
            assert!(game.state().stack.is_empty());
            // One card from the draw step.
            assert_eq!(game.totals(), (1, 20, 20));
        }
    }
}

/// Ritual Chamber was cast and then lost Unholy Annex's text in the load of an older version. It
/// gets that text back only from card data that records which half is printed first. Without
/// that, the load leaves the Room as it is.
#[test]
fn damaged_room_needs_a_known_printed_order() {
    let (mut game, room, _) =
        mirror_that_an_older_version_made_a_room("Unholy Annex", RoomDoor::Right);
    game.room = room;
    assert!(game.was_cast());
    let unordered = game.loaded_with(&annex_data_without_printed_order());
    assert_eq!(unordered.doors(), [(TriggerMode::UnlockDoor, None)]);
    for repaired in [game.loaded_with(db()), unordered.loaded_with(db())] {
        assert_eq!(
            repaired.doors(),
            [
                (TriggerMode::UnlockDoor, Some(RoomDoor::Right)),
                (TriggerMode::Phase, Some(RoomDoor::Left)),
            ]
        );
    }
}

/// Opalescence ("Each other non-Aura enchantment is a creature in addition to its other types
/// and has base power and base toughness each equal to its mana value.") makes two Rooms
/// creatures: Unholy Annex, and a second copy of the card that was cast as Ritual Chamber.
/// Mirrorweave ("Each other creature becomes a copy of target nonlegendary creature until end
/// of turn.") makes the first a copy of the second, and an older version loads the game. The
/// first Room then shows Ritual Chamber for good, but it was cast as its left half. A load must
/// not put Unholy Annex's trigger behind its right door.
#[test]
fn room_that_an_older_version_turned_to_its_other_half_gets_no_second_half() {
    let (mut game, extra) = Game::new(
        ("Unholy Annex", Zone::Hand),
        &[
            ("Unholy Annex", Zone::Hand),
            ("Opalescence", Zone::Battlefield),
            ("Mirrorweave", Zone::Hand),
        ],
    );
    let (annex, chamber) = (game.room, extra[0]);
    game.cast_room(RoomDoor::Left);
    game.settle();
    game.room = chamber;
    game.cast_room(RoomDoor::Right);
    game.settle();
    game.cast_at_room(extra[2]);
    game.room = annex;
    load_as_an_older_version(game.runner.state_mut());
    game.runner.advance_to_end_step();
    game.runner.advance_to_upkeep();
    game.runner.advance_to_end_step();
    game.runner.advance_to_upkeep();
    game.runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(game.state().active_player, P0);
    assert_eq!(game.state().phase, Phase::PreCombatMain);
    assert_eq!(game.state().objects[&annex].base_name, "Ritual Chamber");
    assert!(!game.state().objects[&annex].modal_back_face);
    assert!(game.was_cast());
    game.assert_unlocked(true, false);

    let once = game.loaded_with(db());
    let twice = once.loaded_with(db());
    for mut game in [once, twice] {
        assert_eq!(game.doors(), [(TriggerMode::UnlockDoor, None)]);
        game.unlock(RoomDoor::Right);
        let before = game.totals();
        game.runner.advance_to_combat();
        game.runner.declare_attackers(&[]).expect("no attack");
        game.runner.advance_to_end_step();
        assert_eq!(game.state().phase, Phase::End);
        assert!(game.state().stack.is_empty());
        assert_eq!(game.totals(), before);
    }
}

/// Mythos of Illuna ("Create a token that's a copy of target permanent.") copies a Room
/// that was cast as its right half. A load leaves the token both halves, each at its
/// door.
#[test]
fn token_copy_of_a_room_cast_as_its_right_half_keeps_both_halves() {
    let (mut game, extra) = Game::cast(
        "Unholy Annex",
        RoomDoor::Right,
        &[("Mythos of Illuna", Zone::Hand)],
    );
    let original = game.room;
    game.cast_at_room(extra[0]);
    let state = game.state();
    game.room = *state
        .battlefield
        .iter()
        .find(|&&id| {
            let types = &state.objects[&id].card_types;
            id != original && types.subtypes.iter().any(|subtype| subtype == "Room")
        })
        .expect("a token Room");
    assert!(game.state().objects[&game.room].is_token);
    game.assert_unlocked(false, false);
    let doors = game.doors();
    assert_eq!(doors.len(), 2);
    assert!(doors.contains(&(TriggerMode::Phase, Some(RoomDoor::Left))));
    assert!(doors.contains(&(TriggerMode::UnlockDoor, Some(RoomDoor::Right))));

    for mut game in game.and_loaded() {
        assert_eq!(game.demons(), 1, "from the original");
        game.unlock(RoomDoor::Right);
        assert_eq!(game.demons(), 2);
        game.unlock(RoomDoor::Left);
        game.play_end_step();
        assert_eq!(game.totals(), (1, 22, 18));
    }
}

/// The card data has Unholy Annex but not Ritual Chamber, and the Room was cast as
/// Ritual Chamber and blinked. The save's text for the missing half then has Unholy
/// Annex's trigger too, which is a separate fault. The load must not add that text:
/// Unholy Annex works once.
///
/// A fault remains: such a load restores the shown half alone. Ritual Chamber's own
/// trigger is gone, and Unholy Annex has no door. This test doesn't check either.
#[test]
fn half_without_card_data_adds_no_second_trigger() {
    let (mut game, extra) = Game::cast(
        "Unholy Annex",
        RoomDoor::Right,
        &[("Flicker of Fate", Zone::Hand)],
    );
    game.cast_at_room(extra[0]);
    let stored = game.state().objects[&game.room].back_face.as_ref().unwrap();
    assert_eq!(stored.name, "Ritual Chamber");
    assert!(
        stored
            .trigger_definitions
            .iter_all()
            .any(|trigger| trigger.mode == TriggerMode::Phase),
        "without Unholy Annex's trigger in the stored half, this board proves nothing"
    );
    let half = other_db(&["Unholy Annex", "Flicker of Fate", "Forest"], |_| {});
    assert!(half.get_face_by_name("Unholy Annex").is_some());
    assert!(half.get_face_by_name("Ritual Chamber").is_none());

    let mut game = game.loaded_with(&half);
    game.unlock(RoomDoor::Left);
    game.unlock(RoomDoor::Right);
    assert!(game.demons() > 0);
    game.play_end_step();
    assert_eq!(game.totals(), (1, 22, 18));
}

/// The save is made with a trigger of Ritual Chamber on the stack, and the new card data
/// has no trigger for Ritual Chamber, as if its text was no longer understood. Unholy
/// Annex's trigger then takes the first slot. The waiting trigger's reference must not
/// lead to it, and the ability still resolves (CR 113.7a).
#[test]
fn changed_card_data_leaves_no_reference_to_another_trigger() {
    let (mut game, _) = Game::new(("Unholy Annex", Zone::Hand), &[]);
    game.fund();
    let room = game.room;
    game.runner.cast(room).modal_back_face(true).commit();
    for _ in 0..4 {
        if game.state().objects[&room].zone == Zone::Battlefield {
            break;
        }
        game.runner.pass_holding_team().expect("priority passes");
    }
    let reference = game.assert_waiting_trigger_is_current(TriggerMode::UnlockDoor);
    let changed = other_db(&["Unholy Annex", "Ritual Chamber", "Forest"], |export| {
        let triggers = &mut export["ritual chamber"]["triggers"];
        assert_eq!(triggers.as_array().map(Vec::len), Some(1));
        *triggers = serde_json::json!([]);
    });

    let once = game.loaded_with(&changed);
    let twice = once.loaded_with(&changed);
    assert_eq!(twice.text(), once.text());
    assert_eq!(twice.generation(), once.generation());
    let mut annex = db().get_face_by_name("Unholy Annex").unwrap().triggers[0].clone();
    annex.room_door = Some(RoomDoor::Left);
    for mut game in [once, twice] {
        assert_eq!(game.text().triggers, [annex.clone()]);
        assert_eq!(game.origins(), [Some(("Unholy Annex", 0))]);
        let object = &game.state().objects[&room];
        for entry in object.trigger_definitions.iter_all() {
            assert_ne!(object.trigger_definition_ref(entry), reference);
        }
        assert_eq!(game.demons(), 0);
        game.settle();
        assert_eq!(game.demons(), 1);
        assert_eq!(game.totals(), (0, 20, 20));
    }
}
