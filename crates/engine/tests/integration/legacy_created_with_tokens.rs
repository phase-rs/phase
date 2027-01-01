//! CR 607.2c: saves of the released v0.154.0 writer, which did not record which object's ability
//! created a token, restored under the "created with" abilities that read that link. Its six
//! frozen saves are described in fixtures/legacy_saves/v0_154_0.provenance. Every row restores
//! through the host path, which refreshes the printed faces and so installs the current abilities.

use std::sync::{Arc, LazyLock};

use engine::database::card_db::CardDatabase;
use engine::game::deck_loading::DeckEntry;
use engine::game::game_object::{GameObject, ObjectIncarnationRefExt};
use engine::game::merge::MergeSide;
use engine::game::printed_cards::{
    install_card_db, rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{CharacteristicSetRef, FaceDownCause, TargetRef};
use engine::types::actions::{AlternativeCastDecision, GameAction, OutsideGameSelection};
use engine::types::game_state::{
    is_incompatible_save_refusal, CastPaymentMode, CastingVariant, GameState, PayCostKind,
    PersistedGameState, PersistedRestoreError, PersistedRestoreFinalization, PlayerDeckPool,
    WaitingFor,
};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::{json, Value};

use crate::support::save;

const STAIRWELL: &[u8] =
    include_bytes!("../fixtures/legacy_saves/v0_154_0/stairwell_tombspawn.json.gz");
const EARLIER_SOLDIERS: &[u8] =
    include_bytes!("../fixtures/legacy_saves/v0_154_0/artisans_earlier_soldiers.json.gz");
const SAME_TURN_SOLDIERS: &[u8] =
    include_bytes!("../fixtures/legacy_saves/v0_154_0/artisans_same_turn_soldiers.json.gz");
const CLEANUP_WAITING: &[u8] =
    include_bytes!("../fixtures/legacy_saves/v0_154_0/stairwell_cleanup_waiting.json.gz");
const DELAYED_EXILE: &[u8] =
    include_bytes!("../fixtures/legacy_saves/v0_154_0/arcane_artisan_delayed_exile.json.gz");

const TOKEN_COPY: &[u8] =
    include_bytes!("../fixtures/legacy_saves/v0_154_0/artisans_token_copy.json.gz");

const ARTISANS: &str = "Faerie Artisans";
const BEARS: &str = "Grizzly Bears";
const GIANT: &str = "Hill Giant";
const SPITE: &str = "Kaervek's Spite";
const ALTAR: &str = "Ashnod's Altar";
const THRILL: &str = "Thrill of Possibility";

fn db() -> &'static Arc<CardDatabase> {
    static DB: LazyLock<Arc<CardDatabase>> =
        LazyLock::new(|| Arc::new(CardDatabase::from_integration_fixture_cached().unwrap()));
    &DB
}

fn released(save: &[u8]) -> Value {
    serde_json::from_reader(flate2::read::GzDecoder::new(save)).expect("the save inflates")
}

fn restore(save: &Value) -> Result<GameRunner, PersistedRestoreError> {
    serde_json::from_value::<PersistedGameState>(save.clone())
        .expect("the save decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)?
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                db(),
                CardDbRehydrationFinalization::Defer,
            );
            install_card_db(state, Arc::clone(db()));
            Ok(())
        })
        .map(GameRunner::from_state)
}

/// The refused token of a save that must not load.
fn refused_token(save: &Value) -> ObjectId {
    let error = restore(save).map(|_| ()).expect_err("the save is refused");
    assert!(is_incompatible_save_refusal(&error.to_string()), "{error}");
    let PersistedRestoreError::LegacyTokenCreatorNotRestorable { object_id } = error else {
        panic!("another refusal: {error}");
    };
    object_id
}

/// The source of the waiting or resolving ability for which a save must not load.
fn refused_ability(save: &Value) -> ObjectId {
    let error = restore(save).map(|_| ()).expect_err("the save is refused");
    assert!(is_incompatible_save_refusal(&error.to_string()), "{error}");
    let PersistedRestoreError::LegacyCreatedTokenAbilityNotRestorable { source_id } = error else {
        panic!("another refusal: {error}");
    };
    source_id
}

fn reads_created_tokens(object: &impl serde::Serialize) -> bool {
    serde_json::to_string(object)
        .expect("serializes")
        .contains("CreatedBySource")
}

/// The saved objects named `name` on the battlefield.
fn saved_permanents<'a>(save: &'a Value, name: &str) -> Vec<&'a Value> {
    let state = &save["state"];
    state["battlefield"]
        .as_array()
        .expect("a battlefield")
        .iter()
        .map(|id| &state["objects"][id.to_string()])
        .filter(|object| object["name"] == name)
        .collect()
}

/// `save` as the released writer wrote the same board: without the envelope marker, the token
/// links, the record of a merged permanent's own triggers and the "created with" property, and with
/// Faerie Artisans' "other" as `Another`.
fn as_old_writer(save: &Value) -> Value {
    fn age(value: &mut Value) {
        match value {
            Value::Object(map) => {
                map.remove("linked_ability_source");
                map.remove("merge_survivor_triggers");
                map.values_mut().for_each(age);
            }
            Value::Array(items) => {
                let current = items.len();
                items.retain(|item| item["type"] != "CreatedBySource");
                if items.len() < current {
                    for item in items
                        .iter_mut()
                        .filter(|item| item["type"] == "DistinctFrom")
                    {
                        *item = json!({ "type": "Another" });
                    }
                }
                items.iter_mut().for_each(age);
            }
            _ => {}
        }
    }
    let mut old = save.clone();
    assert!(
        reads_created_tokens(&old) && old["token_link_format"] == 1,
        "reach: the current writer"
    );
    old.as_object_mut().unwrap().remove("token_link_format");
    age(&mut old);
    assert!(!reads_created_tokens(&old), "reach: the older filter");
    old
}

fn permanents(runner: &GameRunner, keep: impl Fn(&GameObject) -> bool) -> Vec<ObjectId> {
    let state = runner.state();
    let mut found: Vec<ObjectId> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| keep(&state.objects[id]))
        .collect();
    found.sort();
    found
}

fn tokens(runner: &GameRunner, player: PlayerId, name: &str) -> Vec<ObjectId> {
    permanents(runner, |object| {
        object.is_token && object.controller == player && object.name == name
    })
}

fn only(found: Vec<ObjectId>) -> ObjectId {
    assert_eq!(found.len(), 1, "exactly one: {found:?}");
    found[0]
}

fn permanent(runner: &GameRunner, name: &str) -> ObjectId {
    only(permanents(runner, |object| object.name == name))
}

fn on_battlefield(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().battlefield.contains(&id)
}

/// The two Soldiers of Raise the Alarm.
fn soldiers(runner: &GameRunner) -> Vec<ObjectId> {
    let soldiers = tokens(runner, P0, "Soldier");
    assert_eq!(soldiers.len(), 2, "Raise the Alarm's Soldiers");
    soldiers
}

fn assert_unlinked(runner: &GameRunner, ids: &[ObjectId]) {
    for id in ids {
        assert_eq!(runner.state().objects[id].linked_ability_source, None);
    }
}

fn at(state: &GameState, player: PlayerId, phase: Phase) -> bool {
    state.active_player == player
        && state.phase == phase
        && state.stack.is_empty()
        && matches!(state.waiting_for, WaitingFor::Priority { .. })
}

/// Plays on through real turns to `player`'s `phase` with an empty stack, attacking and blocking
/// with nothing.
fn play_until(runner: &mut GameRunner, player: PlayerId, phase: Phase) {
    for _ in 0..200 {
        if at(runner.state(), player, phase) {
            return;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("play on");
    }
    panic!("{player:?} never reached {phase:?}");
}

fn give_priority(runner: &mut GameRunner, player: PlayerId) {
    if !matches!(runner.state().waiting_for, WaitingFor::Priority { player: holder } if holder == player)
    {
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player: holder } if holder == player)
    );
}

/// `player` casts `spell` with their lands or floating mana, and the stack resolves.
fn cast(runner: &mut GameRunner, player: PlayerId, spell: ObjectId, target: Option<ObjectId>) {
    give_priority(runner, player);
    let mut cast = runner.cast(spell);
    if let Some(target) = target {
        cast = cast.target_object(target);
    }
    cast.commit();
    settle(runner);
}

fn settle(runner: &mut GameRunner) {
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the stack settles: {:?}",
        runner.state().waiting_for
    );
}

/// Gives `player` five mana of each color.
fn fund(runner: &mut GameRunner, player: PlayerId) {
    for color in [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
    ] {
        for _ in 0..5 {
            let _ = runner
                .state_mut()
                .add_mana_to_pool(player, ManaUnit::new(color, ObjectId(0), false, vec![]));
        }
    }
}

fn hand_card(runner: &GameRunner, player: PlayerId, name: &str) -> ObjectId {
    *runner.state().players[usize::from(player.0)]
        .hand
        .iter()
        .find(|id| runner.state().objects[id].name == name)
        .unwrap_or_else(|| panic!("{player:?} holds {name}"))
}

/// Tombstone Stairwell in P1's precombat main phase, with one Tombspawn for P0, two for P1 and two
/// Soldiers made after them that turn.
struct Stairwell {
    runner: GameRunner,
    stairwell: ObjectId,
    soldiers: Vec<ObjectId>,
}

fn stairwell_board(save: &Value) -> Stairwell {
    let runner = restore(save).expect("the Stairwell save restores");
    let stairwell = permanent(&runner, "Tombstone Stairwell");
    assert!(
        reads_created_tokens(&runner.state().objects[&stairwell]),
        "reach: the refreshed Stairwell reads the link"
    );
    let tombspawn = [P0, P1].map(|player| tokens(&runner, player, "Tombspawn").len());
    assert_eq!(tombspawn, [1, 2]);
    let soldiers = soldiers(&runner);
    assert_unlinked(&runner, &soldiers);
    Stairwell {
        runner,
        stairwell,
        soldiers,
    }
}

/// "destroy all tokens created with this enchantment": the Tombspawn of both players and no Soldier.
fn assert_swept(board: &Stairwell) {
    for player in [P0, P1] {
        assert_eq!(tokens(&board.runner, player, "Tombspawn"), vec![]);
    }
    assert_eq!(soldiers(&board.runner), board.soldiers);
}

fn released_stairwell() -> Value {
    let save = released(STAIRWELL);
    assert_eq!(save.get("token_link_format"), None);
    assert_eq!(saved_permanents(&save, "Tombspawn").len(), 3);
    assert!(
        !save.to_string().contains("linked_ability_source"),
        "reach: no saved token has a link"
    );
    let [stairwell] = saved_permanents(&save, "Tombstone Stairwell")[..] else {
        panic!("one Stairwell");
    };
    assert!(
        stairwell.to_string().contains("DestroyAll") && !reads_created_tokens(stairwell),
        "reach: the saved sweep destroys every token"
    );
    save
}

#[test]
fn released_stairwell_save_sweeps_its_tombspawn_at_the_end_step() {
    let mut board = stairwell_board(&released_stairwell());
    play_until(&mut board.runner, P1, Phase::End);
    assert!(on_battlefield(&board.runner, board.stairwell));
    assert_swept(&board);
}

#[test]
fn released_stairwell_save_sweeps_its_tombspawn_when_it_leaves() {
    let mut board = stairwell_board(&released_stairwell());
    let disenchant = hand_card(&board.runner, P0, "Disenchant");
    cast(&mut board.runner, P0, disenchant, Some(board.stairwell));
    assert!(!on_battlefield(&board.runner, board.stairwell));
    assert_eq!(board.runner.state().phase, Phase::PreCombatMain);
    assert_swept(&board);
}

/// CR 113.7a + CR 607.2c: the released writer saved with Stairwell's end-step trigger on the stack.
/// That trigger still held "destroy all tokens", and it must destroy only Stairwell's.
#[test]
fn released_save_with_the_cleanup_waiting_sweeps_only_its_tombspawn() {
    let save = released(CLEANUP_WAITING);
    let [waiting] = &save["state"]["stack"].as_array().unwrap()[..] else {
        panic!("one waiting ability");
    };
    assert!(
        waiting.to_string().contains("DestroyAll") && !reads_created_tokens(waiting),
        "reach: the saved trigger destroys every token"
    );
    let mut board = stairwell_board(&save);
    assert_eq!(board.runner.state().stack.len(), 1);
    let ability = board.runner.state().stack[0].ability();
    assert!(reads_created_tokens(&ability.expect("an ability").effect));
    settle(&mut board.runner);
    assert!(on_battlefield(&board.runner, board.stairwell));
    assert_swept(&board);
}

/// CR 603.7e: Arcane Artisan died, and its "exile all tokens created with it at the beginning of the
/// next end step" waits. The released writer did not record which object that ability names.
#[test]
fn released_save_with_a_delayed_exile_waiting_is_refused() {
    let save = released(DELAYED_EXILE);
    assert_eq!(saved_permanents(&save, "Arcane Artisan").len(), 0);
    assert_eq!(saved_permanents(&save, BEARS).len(), 1);
    assert_eq!(saved_permanents(&save, "Soldier").len(), 2);
    let source = refused_ability(&save);
    assert_eq!(
        save["state"]["objects"][source.0.to_string()]["name"],
        "Arcane Artisan"
    );
}

/// CR 113.7a + CR 607.2c: Dual Nature's "When this enchantment leaves the battlefield, exile all
/// tokens created with this enchantment" waits after Dual Nature left, so no permanent refers to
/// created tokens. Soldiers of the same turn stay. The origin of an earlier turn's is unknown.
#[test]
fn a_waiting_leaves_trigger_exiles_only_its_own_tokens() {
    for same_turn in [true, false] {
        let mut runner = board(&["Dual Nature"], &["Raise the Alarm", BEARS, "Disenchant"]);
        let dual_nature = permanent(&runner, "Dual Nature");
        p0_casts(&mut runner, "Raise the Alarm", None);
        p0_casts(&mut runner, BEARS, None);
        let made = soldiers(&runner);
        let copy = only(tokens(&runner, P0, BEARS));
        if !same_turn {
            play_until(&mut runner, P1, Phase::PreCombatMain);
        }
        let disenchant = hand_card(&runner, P0, "Disenchant");
        give_priority(&mut runner, P0);
        fund(&mut runner, P0);
        runner.cast(disenchant).target_object(dual_nature).commit();
        runner.pass_both_players();
        assert!(!on_battlefield(&runner, dual_nature));
        assert_eq!(runner.state().stack.len(), 1, "reach: the trigger waits");

        let old = as_old_writer(&save(&runner));
        if same_turn {
            let mut runner = restore(&old).expect("the older save restores");
            settle(&mut runner);
            assert!(!on_battlefield(&runner, copy), "created with Dual Nature");
            assert_eq!(soldiers(&runner), made);
        } else {
            let refused = refused_token(&old);
            assert!(refused == copy || made.contains(&refused));
        }
    }
}

/// Tetravus's "you may exile any number of tokens created with this creature" is refused while it is
/// resolving, because its offer may already exist. While it waits under the other upkeep trigger,
/// the save loads.
#[test]
fn an_older_save_made_while_the_ability_resolves_is_refused() {
    let mut runner = board(&["Tetravus"], &[]);
    let tetravus = permanent(&runner, "Tetravus");
    play_until(&mut runner, P1, Phase::End);
    let (mut waiting, mut resolving) = (0, 0);
    while !at(runner.state(), P0, Phase::PreCombatMain) {
        let action = match &runner.state().waiting_for {
            WaitingFor::OptionalEffectChoice { .. } => {
                let saved = save(&runner);
                let old = as_old_writer(&saved);
                let instruction =
                    |entry: &Value| entry["kind"]["data"]["ability"]["effect"].clone();
                if reads_created_tokens(&instruction(&saved["state"]["resolving_stack_entry"])) {
                    resolving += 1;
                    assert_eq!(refused_ability(&old), tetravus);
                } else if reads_created_tokens(&instruction(&saved["state"]["stack"][0])) {
                    waiting += 1;
                    let restored = restore(&old).expect("the waiting ability is restored");
                    let ability = restored.state().stack[0].ability().expect("an ability");
                    assert!(reads_created_tokens(&ability.effect));
                }
                GameAction::DecideOptionalEffect { accept: false }
            }
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).rev().collect(),
            },
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("play the upkeep");
    }
    assert_eq!((waiting, resolving), (1, 1), "reach: both prompts");
}

/// CR 603.10a: Artisan's Sorrow destroyed Dual Nature and is scrying. Dual Nature's leaves trigger
/// will look back at the abilities it had, in their older form, so the save is refused.
#[test]
fn an_older_save_made_while_the_source_is_leaving_is_refused() {
    let mut runner = board(&["Dual Nature"], &[BEARS, "Artisan's Sorrow"]);
    let dual_nature = permanent(&runner, "Dual Nature");
    p0_casts(&mut runner, BEARS, None);
    let copy = only(tokens(&runner, P0, BEARS));
    let sorrow = hand_card(&runner, P0, "Artisan's Sorrow");
    give_priority(&mut runner, P0);
    fund(&mut runner, P0);
    runner.cast(sorrow).target_object(dual_nature).commit();
    runner.pass_both_players();
    assert!(!on_battlefield(&runner, dual_nature) && on_battlefield(&runner, copy));
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ScryChoice { .. }
    ));
    let saved = save(&runner);
    assert_eq!(refused_ability(&as_old_writer(&saved)), dual_nature);
    restore(&saved).expect("a current save restores");
}

/// CR 704.5g + CR 603.10a: nothing resolves while the death of Arcane Artisan waits for Jinnie Fay's
/// choice about Kalitas's Zombie, but its leaves trigger is still to come. The oldest writers kept no
/// copiable values of a permanent that left, so only its abilities in the record of the move show it.
#[test]
fn an_older_save_made_while_a_replaced_death_waits_is_refused() {
    fn without_departure_copies(value: &mut Value) {
        match value {
            Value::Object(fields) => {
                fields.remove("departure_copy");
                fields.values_mut().for_each(without_departure_copies);
            }
            Value::Array(items) => items.iter_mut().for_each(without_departure_copies),
            _ => {}
        }
    }
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let artisan = scenario.add_real_card(P0, "Arcane Artisan", Zone::Battlefield, db());
    for name in ["Kalitas, Traitor of Ghet", "Jinnie Fay, Jetmir's Second"] {
        scenario.add_real_card(P1, name, Zone::Battlefield, db());
    }
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    let mut runner = scenario.build();
    install_card_db(runner.state_mut(), Arc::clone(db()));
    fund(&mut runner, P0);
    runner.cast(bolt).target_object(artisan).commit();
    runner.pass_both_players();
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
        "reach: Jinnie Fay's choice, not {:?}",
        state.waiting_for
    );
    assert_eq!(state.objects[&artisan].zone, Zone::Exile);
    assert!(state.resolving_stack_entry.is_none() && state.stack.is_empty());
    let saved = save(&runner);
    let mut old = as_old_writer(&saved);
    without_departure_copies(&mut old);
    assert_eq!(refused_ability(&old), artisan);
    restore(&saved).expect("a current save restores");
}

/// CR 707.2 + CR 607.2c: Cackling Counterpart's token copy of Faerie Artisans is no printed card to
/// refresh. The released writer saved its "exile all other tokens created with this creature" as
/// "exile every other token".
#[test]
fn released_save_with_a_token_copy_of_the_artisans_spares_other_tokens() {
    let save = released(TOKEN_COPY);
    let copies = saved_permanents(&save, ARTISANS);
    let [copy] = copies
        .iter()
        .filter(|artisans| artisans["is_token"] == true)
        .collect::<Vec<_>>()[..]
    else {
        panic!("one token copy");
    };
    assert!(copy.to_string().contains("ChangeZoneAll") && !reads_created_tokens(copy));
    let copy = ObjectId(copy["id"].as_u64().unwrap());

    let mut runner = restore(&save).expect("the save restores");
    assert!(reads_created_tokens(&runner.state().objects[&copy]));
    let before = soldiers(&runner);
    fund(&mut runner, P1);
    let bears = hand_card(&runner, P1, BEARS);
    cast(&mut runner, P1, bears, None);
    assert_eq!(tokens(&runner, P0, BEARS).len(), 2, "one for each Artisans");
    assert!(on_battlefield(&runner, copy));
    assert_eq!(soldiers(&runner), before);
}

/// P0 mutates Gemrazer from hand over `target`.
fn mutate_gemrazer_onto(runner: &mut GameRunner, target: ObjectId) {
    let gemrazer = hand_card(runner, P0, "Gemrazer");
    give_priority(runner, P0);
    fund(runner, P0);
    runner
        .cast(gemrazer)
        .casting_variant(CastingVariant::Mutate)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(target)
        .commit();
    runner.pass_both_players();
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Top,
        })
        .expect("place the spell");
    settle(runner);
}

/// CR 702.140e: the same for Faerie Artisans under Gemrazer, whose abilities come from the merge.
#[test]
fn an_older_save_of_a_mutated_artisans_spares_other_tokens() {
    let mut runner = board(&[ARTISANS], &["Gemrazer", "Raise the Alarm"]);
    let artisans = permanent(&runner, ARTISANS);
    mutate_gemrazer_onto(&mut runner, artisans);
    assert_eq!(runner.state().objects[&artisans].name, "Gemrazer");
    play_until(&mut runner, P1, Phase::PreCombatMain);
    p0_casts(&mut runner, "Raise the Alarm", None);
    let made = soldiers(&runner);

    let mut runner = restore(&as_old_writer(&save(&runner))).expect("the older save restores");
    for name in [GIANT, "Goblin Piker"] {
        fund(&mut runner, P1);
        let creature = hand_card(&runner, P1, name);
        cast(&mut runner, P1, creature, None);
        only(tokens(&runner, P0, name));
    }
    assert_eq!(tokens(&runner, P0, GIANT), vec![], "its own token");
    assert_eq!(soldiers(&runner), made);
}

/// CR 707.2 + CR 734.1: a Phantasmal Image sacrificed to Kaervek's Spite has its copied ability only
/// in the record that canceling the cast would apply, in its older form.
#[test]
fn an_older_save_whose_cancelled_cast_would_return_a_copy_is_refused() {
    for copied in [ARTISANS, "Tetravus"] {
        let mut runner = board(&[copied], &["Phantasmal Image", SPITE, GIANT, BEARS]);
        let real = permanent(&runner, copied);
        let image = hand_card(&runner, P0, "Phantasmal Image");
        fund(&mut runner, P0);
        runner
            .cast(image)
            .replacement_choice(0)
            .copy_target(real)
            .resolve();
        settle(&mut runner);
        assert_eq!(runner.state().objects[&image].name, copied, "reach");
        spite_at_the_discard(&mut runner, &[real, image]);
        let saved = save(&runner);
        let error = restore(&as_old_writer(&saved))
            .map(|_| ())
            .expect_err("the save is refused");
        assert!(is_incompatible_save_refusal(&error.to_string()), "{error}");
        assert!(
            matches!(&error, PersistedRestoreError::LegacyCreatedTokenCopyNotRestorable { name } if name == copied),
            "{error}"
        );
        restore(&saved).expect("a current save restores");
    }
}

/// CR 608.2h + CR 707.2: P1's Faerie Artisans left the battlefield while P0's waits to copy it. The
/// token made after the load has the abilities from the last-known copy, in their current form.
#[test]
fn an_older_save_gives_a_departed_artisans_its_current_ability() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, ARTISANS, Zone::Battlefield, db());
    let swords = scenario.add_real_card(P0, "Swords to Plowshares", Zone::Hand, db());
    let alarm = scenario.add_real_card(P0, "Raise the Alarm", Zone::Hand, db());
    let entering = scenario.add_real_card(P1, ARTISANS, Zone::Hand, db());
    let bears = scenario.add_real_card(P1, BEARS, Zone::Hand, db());
    for player in [P0, P1] {
        for _ in 0..4 {
            scenario.add_real_card(player, "Plains", Zone::Library, db());
        }
    }
    let mut runner = scenario.build();
    install_card_db(runner.state_mut(), Arc::clone(db()));
    play_until(&mut runner, P1, Phase::PreCombatMain);
    fund(&mut runner, P1);
    runner.cast(entering).commit();
    runner.pass_both_players();
    assert!(on_battlefield(&runner, entering));
    assert_eq!(runner.state().stack.len(), 1, "reach: P0's trigger waits");
    give_priority(&mut runner, P0);
    fund(&mut runner, P0);
    runner.cast(swords).target_object(entering).commit();
    runner.pass_both_players();
    assert!(!on_battlefield(&runner, entering));
    assert_eq!(runner.state().stack.len(), 1, "reach: it still waits");

    let mut runner = restore(&as_old_writer(&save(&runner))).expect("the older save restores");
    settle(&mut runner);
    let copy = only(tokens(&runner, P0, ARTISANS));
    assert!(reads_created_tokens(&runner.state().objects[&copy]));
    p0_casts(&mut runner, "Raise the Alarm", None);
    assert_eq!(runner.state().objects[&alarm].zone, Zone::Graveyard);
    let made = soldiers(&runner);
    fund(&mut runner, P1);
    cast(&mut runner, P1, bears, None);
    assert_eq!(tokens(&runner, P0, BEARS).len(), 2, "one for each Artisans");
    assert_eq!(soldiers(&runner), made);
}

/// CR 708.8: Faerie Artisans is face down in the older save, manifested by Soul Summons or turned
/// face down by Cyber Conversion. Turned face up after the load, it exiles only its own tokens.
#[test]
fn an_older_save_gives_a_face_down_artisans_its_current_ability() {
    for hider in ["Soul Summons", "Cyber Conversion"] {
        let manifested = hider == "Soul Summons";
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        // The first card added is the top card of the library.
        let zone = if manifested {
            Zone::Library
        } else {
            Zone::Battlefield
        };
        let artisans = scenario.add_real_card(P0, ARTISANS, zone, db());
        for player in [P0, P1] {
            for _ in 0..4 {
                scenario.add_real_card(player, "Plains", Zone::Library, db());
            }
        }
        let ixidor =
            scenario.add_real_card(P0, "Ixidor, Reality Sculptor", Zone::Battlefield, db());
        scenario.add_real_card(P0, hider, Zone::Hand, db());
        scenario.add_real_card(P0, "Raise the Alarm", Zone::Hand, db());
        let bears = scenario.add_real_card(P1, BEARS, Zone::Hand, db());
        let giant = scenario.add_real_card(P1, GIANT, Zone::Hand, db());
        let mut runner = scenario.build();
        install_card_db(runner.state_mut(), Arc::clone(db()));
        p0_casts(&mut runner, hider, (!manifested).then_some(artisans));
        let hidden = &runner.state().objects[&artisans];
        assert!(
            hidden.face_down && on_battlefield(&runner, artisans),
            "reach: {hider}"
        );

        let mut runner = restore(&as_old_writer(&save(&runner))).expect("the older save restores");
        assert!(runner.state().objects[&artisans].face_down);
        p0_casts(&mut runner, "Raise the Alarm", None);
        let made = soldiers(&runner);
        fund(&mut runner, P0);
        if manifested {
            runner
                .act(GameAction::TurnFaceUp {
                    object_id: artisans,
                    x: Some(0),
                })
                .expect("P0 turns the manifested card face up for its mana cost");
        } else {
            runner.activate(ixidor, 0).target_object(artisans).resolve();
        }
        settle(&mut runner);
        assert_eq!(runner.state().objects[&artisans].name, ARTISANS, "{hider}");

        play_until(&mut runner, P1, Phase::PreCombatMain);
        for (spell, name, other) in [(bears, BEARS, GIANT), (giant, GIANT, BEARS)] {
            fund(&mut runner, P1);
            cast(&mut runner, P1, spell, None);
            assert_eq!(tokens(&runner, P0, name).len(), 1, "{hider}: {name}");
            assert_eq!(tokens(&runner, P0, other).len(), 0, "{hider}: {other}");
            assert_eq!(soldiers(&runner), made, "{hider}: {name}");
        }
    }
}

fn refused_copy(save: &Value) -> String {
    match restore(save).map(|_| ()) {
        Err(PersistedRestoreError::LegacyCreatedTokenCopyNotRestorable { name }) => name,
        other => panic!("another outcome: {other:?}"),
    }
}

/// CR 707.2: the waiting trigger of a token copy of Gemrazer over Faerie Artisans does not say which
/// of the two cards prints it, so its older form cannot be replaced.
#[test]
fn an_older_save_with_a_copied_piles_trigger_waiting_is_refused() {
    let mut runner = board(
        &[ARTISANS],
        &["Gemrazer", "Cackling Counterpart", "Raise the Alarm"],
    );
    let pile = permanent(&runner, ARTISANS);
    mutate_gemrazer_onto(&mut runner, pile);
    p0_casts(&mut runner, "Cackling Counterpart", Some(pile));
    let copy = only(tokens(&runner, P0, "Gemrazer"));
    play_until(&mut runner, P1, Phase::PreCombatMain);
    p0_casts(&mut runner, "Raise the Alarm", None);
    give_priority(&mut runner, P1);
    fund(&mut runner, P1);
    let giant = hand_card(&runner, P1, GIANT);
    runner.cast(giant).commit();
    runner.pass_both_players();
    if let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for {
        let order = (0..triggers.len()).collect();
        runner
            .act(GameAction::OrderTriggers { order })
            .expect("order the two triggers");
    }
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == copy),
        "reach: the copy's trigger waits"
    );
    assert_eq!(refused_copy(&as_old_writer(&save(&runner))), ARTISANS);
}

/// CR 613.1f: Koh, the Face Stealer has the abilities of the exiled Faerie Artisans it chose. The
/// older save loads while none of them waits, and is refused while one does.
#[test]
fn an_older_save_with_a_borrowed_trigger_waiting_is_refused() {
    let mut runner = board(&[ARTISANS], &["Koh, the Face Stealer", "Raise the Alarm"]);
    let artisans = permanent(&runner, ARTISANS);
    let koh = hand_card(&runner, P0, "Koh, the Face Stealer");
    let answer = |runner: &mut GameRunner| {
        for _ in 0..40 {
            let action = match &runner.state().waiting_for {
                WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                WaitingFor::TriggerTargetSelection { .. } => GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(artisans)),
                },
                WaitingFor::ChooseFromZoneChoice { .. } => GameAction::SelectCards {
                    cards: vec![artisans],
                },
                other => panic!("unexpected prompt {other:?}"),
            };
            runner.act(action).expect("a legal answer");
        }
        panic!("the stack never emptied");
    };
    fund(&mut runner, P0);
    runner.cast(koh).commit();
    answer(&mut runner);
    assert_eq!(runner.state().objects[&artisans].zone, Zone::Exile);
    runner
        .act(GameAction::ActivateAbility {
            source_id: koh,
            ability_index: 0,
            payment_mode: CastPaymentMode::default(),
        })
        .expect("pay 1 life");
    answer(&mut runner);
    play_until(&mut runner, P1, Phase::PreCombatMain);
    p0_casts(&mut runner, "Raise the Alarm", None);
    restore(&as_old_writer(&save(&runner))).expect("nothing waits, so the older save restores");

    give_priority(&mut runner, P1);
    fund(&mut runner, P1);
    let giant = hand_card(&runner, P1, GIANT);
    runner.cast(giant).commit();
    runner.pass_both_players();
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == koh),
        "reach: the borrowed trigger waits"
    );
    assert_eq!(refused_copy(&as_old_writer(&save(&runner))), ARTISANS);
}

/// CR 400.11b: Living Wish brings Faerie Artisans in from the sideboard of an older save, which
/// holds the card as that version read it.
#[test]
fn a_card_from_an_older_saves_sideboard_has_its_current_ability() {
    let mut runner = board(&[], &["Living Wish", "Raise the Alarm"]);
    runner.state_mut().deck_pools = vec![PlayerDeckPool {
        player: P0,
        current_sideboard: Arc::new(vec![DeckEntry {
            card: db().get_face_by_name(ARTISANS).expect("the card").clone(),
            count: 1,
        }]),
        ..Default::default()
    }];
    let mut runner = restore(&as_old_writer(&save(&runner))).expect("the older save restores");
    let wish = hand_card(&runner, P0, "Living Wish");
    fund(&mut runner, P0);
    runner.cast(wish).commit();
    for _ in 0..10 {
        let action = match &runner.state().waiting_for {
            WaitingFor::OutsideGameChoice { .. } => GameAction::ChooseOutsideGameCards {
                selections: vec![OutsideGameSelection::Sideboard { sideboard_index: 0 }],
            },
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt {other:?}"),
        };
        runner.act(action).expect("a legal answer");
    }
    p0_casts(&mut runner, ARTISANS, None);
    p0_casts(&mut runner, "Raise the Alarm", None);
    let made = soldiers(&runner);
    play_until(&mut runner, P1, Phase::PreCombatMain);
    fund(&mut runner, P1);
    let giant = hand_card(&runner, P1, GIANT);
    cast(&mut runner, P1, giant, None);
    only(tokens(&runner, P0, GIANT));
    assert_eq!(soldiers(&runner), made);
}

#[test]
fn recovered_links_survive_the_next_save() {
    let board = stairwell_board(&released_stairwell());
    let saved = save(&board.runner);
    assert_eq!(saved["token_link_format"], 1);
    let mut board = stairwell_board(&saved);
    let creator =
        ObjectIncarnationRef::from_object(&board.runner.state().objects[&board.stairwell]);
    for player in [P0, P1] {
        for token in tokens(&board.runner, player, "Tombspawn") {
            let link = board.runner.state().objects[&token].linked_ability_source;
            let link = link.expect("the Tombspawn is linked");
            assert_eq!(link.creator, creator);
            assert_eq!(link.characteristic_set, CharacteristicSetRef::Own);
        }
    }
    play_until(&mut board.runner, P1, Phase::End);
    assert_swept(&board);
}

/// Raise the Alarm's Soldiers of the turn before have no record left. They could be the Artisans'
/// own tokens, so its "exile all other tokens created with this creature" has no answer.
#[test]
fn released_save_with_a_token_of_unknown_origin_beside_its_reader_is_refused() {
    let save = released(EARLIER_SOLDIERS);
    let [artisans] = saved_permanents(&save, ARTISANS)[..] else {
        panic!("one Artisans");
    };
    assert!(!reads_created_tokens(artisans));
    assert!(reads_created_tokens(
        db().get_face_by_name(ARTISANS).unwrap()
    ));
    let refused = refused_token(&save);
    assert!(saved_permanents(&save, "Soldier")
        .iter()
        .any(|soldier| soldier["id"] == refused.0));
}

/// The same Soldiers made this turn were created by a spell, so the Artisans leaves them alone.
#[test]
fn released_save_with_tokens_of_a_spell_loads() {
    let mut runner = restore(&released(SAME_TURN_SOLDIERS)).expect("the save restores");
    let artisans = permanent(&runner, ARTISANS);
    assert!(reads_created_tokens(&runner.state().objects[&artisans]));
    let before = soldiers(&runner);
    assert_unlinked(&runner, &before);

    let bears = hand_card(&runner, P1, BEARS);
    cast(&mut runner, P1, bears, None);
    let copy = only(tokens(&runner, P0, BEARS));
    let link = runner.state().objects[&copy].linked_ability_source;
    assert_eq!(link.unwrap().creator.object_id, artisans);
    assert_eq!(soldiers(&runner), before);
}

/// A game in P0's precombat main phase with `battlefield` and `hand` (real cards) for P0 and a
/// Grizzly Bears on the battlefield and a Hill Giant in hand for P1.
fn board(battlefield: &[&str], hand: &[&str]) -> GameRunner {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        for _ in 0..12 {
            scenario.add_real_card(player, "Plains", Zone::Library, db());
        }
    }
    for name in battlefield {
        scenario.add_real_card(P0, name, Zone::Battlefield, db());
    }
    for name in hand {
        scenario.add_real_card(P0, name, Zone::Hand, db());
    }
    scenario.add_real_card(P1, BEARS, Zone::Battlefield, db());
    scenario.add_real_card(P1, GIANT, Zone::Hand, db());
    scenario.add_real_card(P1, "Goblin Piker", Zone::Hand, db());
    let mut runner = scenario.build();
    install_card_db(runner.state_mut(), Arc::clone(db()));
    runner
}

/// P0 casts `name` from hand with floating mana.
fn p0_casts(runner: &mut GameRunner, name: &str, target: Option<ObjectId>) {
    let spell = hand_card(runner, P0, name);
    give_priority(runner, P0);
    fund(runner, P0);
    cast(runner, P0, spell, target);
}

/// A current save marks its tokens as linked at birth, so an unlinked one is known to be nobody's.
#[test]
fn current_save_with_an_unlinked_earlier_token_beside_a_reader_loads() {
    let mut runner = board(&[ARTISANS], &["Raise the Alarm"]);
    let giant = hand_card(&runner, P1, GIANT);
    p0_casts(&mut runner, "Raise the Alarm", None);
    play_until(&mut runner, P1, Phase::PreCombatMain);
    let saved = save(&runner);
    assert!(
        soldiers(&runner).contains(&refused_token(&as_old_writer(&saved))),
        "reach: the older writer's save of this board is refused"
    );

    let mut runner = restore(&saved).expect("the current save restores");
    let before = soldiers(&runner);
    assert_unlinked(&runner, &before);
    fund(&mut runner, P1);
    cast(&mut runner, P1, giant, None);
    only(tokens(&runner, P0, GIANT));
    assert_eq!(soldiers(&runner), before);
}

#[test]
fn token_link_marker_is_validated_and_an_old_save_is_not_upgraded_on_decode() {
    let state = GameScenario::new().build().state().clone();
    let current = serde_json::to_value(PersistedGameState::capture(state.clone())).unwrap();
    assert_eq!(current["token_link_format"], 1);
    assert_eq!(
        serde_json::to_value(&state)
            .unwrap()
            .get("token_link_format"),
        None
    );
    let mut old = current.clone();
    old.as_object_mut().unwrap().remove("token_link_format");
    let decoded: PersistedGameState = serde_json::from_value(old).unwrap();
    assert_eq!(
        serde_json::to_value(&decoded)
            .unwrap()
            .get("token_link_format"),
        None
    );
    for malformed in [
        json!(null),
        json!(0),
        json!(2),
        json!("1"),
        json!(true),
        json!({}),
        json!(1.0),
    ] {
        let mut invalid = current.clone();
        invalid["token_link_format"] = malformed;
        assert!(serde_json::from_value::<PersistedGameState>(invalid).is_err());
    }
}

/// Only a permanent that can have created a token of unknown origin, and whose "created with"
/// ability would miss it, blocks a load. Every board is played under the current engine and saved
/// as the older writer would have.
#[test]
fn only_a_possible_creator_blocks_an_older_save() {
    // A token copy and a nontoken copy of a departed Artisans are no printed card to refresh, and
    // refer to the tokens created with them all the same.
    for (copier, same_turn) in [
        ("Cackling Counterpart", true),
        ("Cackling Counterpart", false),
        ("Phantasmal Image", true),
        ("Phantasmal Image", false),
    ] {
        let mut runner = board(
            &[ARTISANS],
            &[copier, "Swords to Plowshares", "Raise the Alarm"],
        );
        let real = permanent(&runner, ARTISANS);
        match copier {
            "Cackling Counterpart" => p0_casts(&mut runner, copier, Some(real)),
            _ => {
                let image = hand_card(&runner, P0, copier);
                fund(&mut runner, P0);
                runner
                    .cast(image)
                    .replacement_choice(0)
                    .copy_target(real)
                    .resolve();
                settle(&mut runner);
            }
        }
        p0_casts(&mut runner, "Swords to Plowshares", Some(real));
        let copy = permanent(&runner, ARTISANS);
        assert_ne!(copy, real, "reach: only the copy is left");
        if same_turn {
            play_until(&mut runner, P1, Phase::PreCombatMain);
        }
        p0_casts(&mut runner, "Raise the Alarm", None);
        let made = soldiers(&runner);
        play_until(&mut runner, P1, Phase::PreCombatMain);
        let old = as_old_writer(&save(&runner));
        if !same_turn {
            assert!(made.contains(&refused_token(&old)), "{copier}");
            continue;
        }
        let mut restored = restore(&old).unwrap_or_else(|error| panic!("{copier}: {error}"));
        assert!(reads_created_tokens(&restored.state().objects[&copy]));
        for name in [GIANT, "Goblin Piker"] {
            fund(&mut restored, P1);
            let creature = hand_card(&restored, P1, name);
            cast(&mut restored, P1, creature, None);
            only(tokens(&restored, P0, name));
        }
        assert_eq!(tokens(&restored, P0, GIANT), vec![], "{copier}'s own token");
        assert_eq!(soldiers(&restored), made, "{copier}");
    }

    // Academy Manufactor replaces Wily Goblin's Treasure this turn: neither is the Artisans.
    let mut runner = board(&[ARTISANS, "Academy Manufactor"], &["Wily Goblin"]);
    p0_casts(&mut runner, "Wily Goblin", None);
    let made = permanents(&runner, |object| object.is_token);
    let mut names: Vec<_> = made
        .iter()
        .map(|id| runner.state().objects[id].name.as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["Clue", "Food", "Treasure"], "reach");
    let restored = restore(&as_old_writer(&save(&runner))).expect("the Goblin's tokens load");
    assert!(reads_created_tokens(
        &restored.state().objects[&permanent(&restored, ARTISANS)]
    ));
    assert_unlinked(&restored, &made);

    // The Artisans shows another face now, and gets its current ability when that ends.
    for disguise in ["Mirrorweave", "Cyber Conversion"] {
        let mut runner = board(&[ARTISANS], &["Raise the Alarm", disguise]);
        let artisans = permanent(&runner, ARTISANS);
        let bears = permanent(&runner, BEARS);
        p0_casts(&mut runner, "Raise the Alarm", None);
        let made = soldiers(&runner);
        play_until(&mut runner, P1, Phase::PreCombatMain);
        let target = if disguise == "Mirrorweave" {
            bears
        } else {
            artisans
        };
        p0_casts(&mut runner, disguise, Some(target));
        let shown = &runner.state().objects[&artisans];
        assert!(
            shown
                .trigger_definitions
                .iter_all()
                .all(|entry| !reads_created_tokens(&entry.definition)),
            "reach: {disguise} hides the ability"
        );
        assert!(reads_created_tokens(shown), "reach: its own face has it");
        if disguise == "Mirrorweave" {
            assert_eq!(shown.name, BEARS);
            assert_eq!(
                shown.base_printed_ref.as_ref().unwrap().face_name,
                ARTISANS,
                "reach: the copied card keeps its own reference"
            );
        } else {
            assert!(shown.face_down && shown.base_printed_ref.is_none());
            assert_eq!(shown.face_down_cause, Some(FaceDownCause::TurnedFaceDown));
            let stored = shown.back_face.as_ref().unwrap();
            assert_eq!(stored.printed_ref.as_ref().unwrap().face_name, ARTISANS);
        }
        assert!(
            made.contains(&refused_token(&as_old_writer(&save(&runner)))),
            "{disguise}"
        );
    }
}

/// CR 607.2c: "Then exile all other tokens created with this creature" finds the copy that the
/// Artisans made earlier this turn, before the save, and not the Soldiers of the same turn.
#[test]
fn a_copy_token_made_this_turn_is_linked_again() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let artisans = scenario.add_real_card(P1, ARTISANS, Zone::Battlefield, db());
    let bears = scenario.add_real_card(P0, BEARS, Zone::Hand, db());
    let giant = scenario.add_real_card(P0, GIANT, Zone::Hand, db());
    let alarm = scenario.add_real_card(P0, "Raise the Alarm", Zone::Hand, db());
    let mut runner = scenario.build();
    install_card_db(runner.state_mut(), Arc::clone(db()));
    fund(&mut runner, P0);
    cast(&mut runner, P0, bears, None);
    let first = only(tokens(&runner, P1, BEARS));
    let born = runner.state().objects[&first].linked_ability_source;
    assert_eq!(born.unwrap().creator.object_id, artisans);
    cast(&mut runner, P0, alarm, None);

    let mut runner = restore(&as_old_writer(&save(&runner))).expect("the older save restores");
    assert_eq!(runner.state().objects[&first].linked_ability_source, born);
    fund(&mut runner, P0);
    cast(&mut runner, P0, giant, None);
    only(tokens(&runner, P1, GIANT));
    assert!(!on_battlefield(&runner, first), "the first copy is exiled");
    soldiers(&runner);
}

/// Plays Kaervek's Spite ("As an additional cost to cast this spell, sacrifice all permanents you
/// control and discard your hand.") up to its hand-discard prompt, with `sacrificed` already in the
/// graveyard.
fn spite_at_the_discard(runner: &mut GameRunner, sacrificed: &[ObjectId]) {
    let spite = hand_card(runner, P0, SPITE);
    give_priority(runner, P0);
    fund(runner, P0);
    let card_id = runner.state().objects[&spite].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spite,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the cast is offered");
    for _ in 0..4 {
        let action = match &runner.state().waiting_for {
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            },
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                choices,
                ..
            } => GameAction::SelectCards {
                cards: choices.clone(),
            },
            _ => break,
        };
        runner.act(action).expect("the cast goes on");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::PayCost {
                kind: PayCostKind::Discard,
                ..
            }
        ),
        "reach: the hand discard, got {:?}",
        runner.state().waiting_for
    );
    for id in sacrificed {
        assert_eq!(
            runner.state().objects[id].zone,
            Zone::Graveyard,
            "reach: the sacrifice is paid"
        );
    }
}

/// CR 734.1 + CR 607.2c: an older save holds the Artisans and its copy token in the graveyard, paid
/// as a cost. Canceling the cast brings both back, and "exile all other tokens created with this
/// creature" still finds the copy.
#[test]
fn a_token_returned_by_a_cancelled_cast_is_linked_again() {
    let mut runner = board(&[ARTISANS], &[SPITE, GIANT, BEARS]);
    let artisans = permanent(&runner, ARTISANS);
    play_until(&mut runner, P1, Phase::PreCombatMain);
    fund(&mut runner, P1);
    let giant = hand_card(&runner, P1, GIANT);
    cast(&mut runner, P1, giant, None);
    let copy = only(tokens(&runner, P0, GIANT));
    let born = runner.state().objects[&copy].linked_ability_source;
    assert_eq!(born.unwrap().creator.object_id, artisans);
    spite_at_the_discard(&mut runner, &[artisans, copy]);

    let mut runner = restore(&as_old_writer(&save(&runner))).expect("the older save restores");
    runner
        .act(GameAction::CancelCast)
        .expect("the cast is canceled");
    assert!(on_battlefield(&runner, artisans) && on_battlefield(&runner, copy));
    assert!(reads_created_tokens(&runner.state().objects[&artisans]));
    assert_eq!(runner.state().objects[&copy].linked_ability_source, born);
}

/// The Soldiers of an earlier turn have no record, so the save is refused although neither they nor
/// the Artisans is on the battlefield: canceling the cast would bring them back together. Those of
/// the same turn were created by a spell, so that save loads.
#[test]
fn a_token_of_unknown_origin_that_a_cancelled_cast_would_return_is_refused() {
    for same_turn in [false, true] {
        let mut runner = board(&[ARTISANS], &["Raise the Alarm", SPITE, GIANT, BEARS]);
        let artisans = permanent(&runner, ARTISANS);
        p0_casts(&mut runner, "Raise the Alarm", None);
        let made = soldiers(&runner);
        if !same_turn {
            play_until(&mut runner, P1, Phase::PreCombatMain);
        }
        spite_at_the_discard(&mut runner, &[artisans, made[0], made[1]]);
        let old = as_old_writer(&save(&runner));
        if same_turn {
            let mut runner = restore(&old).expect("the save of the spell's turn restores");
            runner
                .act(GameAction::CancelCast)
                .expect("the cast is canceled");
            assert!(on_battlefield(&runner, artisans));
            assert_eq!(soldiers(&runner), made);
            assert_unlinked(&runner, &made);
        } else {
            assert!(made.contains(&refused_token(&old)));
        }
    }
}

/// CR 601.2g + CR 734.1: the copy token is sacrificed for mana while Thrill of Possibility ("As an
/// additional cost to cast this spell, discard a card.") still waits for its other payments. The
/// save's inverse applies only once one of them is made, after the load.
#[test]
fn a_token_sacrificed_in_the_mana_window_is_linked_again() {
    for same_turn in [true, false] {
        let mut runner = board(&[ARTISANS, ALTAR], &[THRILL, BEARS, "Plains"]);
        let [artisans, altar] = [ARTISANS, ALTAR].map(|name| permanent(&runner, name));
        play_until(&mut runner, P1, Phase::PreCombatMain);
        fund(&mut runner, P1);
        let giant = hand_card(&runner, P1, GIANT);
        cast(&mut runner, P1, giant, None);
        let copy = only(tokens(&runner, P0, GIANT));
        let born = runner.state().objects[&copy].linked_ability_source;
        assert_eq!(born.unwrap().creator.object_id, artisans);
        if !same_turn {
            play_until(&mut runner, P0, Phase::PreCombatMain);
        }
        let thrill = hand_card(&runner, P0, THRILL);
        give_priority(&mut runner, P0);
        fund(&mut runner, P0);
        let card_id = runner.state().objects[&thrill].card_id;
        for action in [
            GameAction::CastSpell {
                object_id: thrill,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Manual,
            },
            GameAction::ActivateAbility {
                source_id: altar,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            },
            GameAction::SelectCards { cards: vec![copy] },
        ] {
            runner.act(action).expect("the cast goes on");
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
            "reach: the mana window, got {:?}",
            runner.state().waiting_for
        );
        assert_eq!(runner.state().objects[&copy].zone, Zone::Graveyard, "reach");

        let old = as_old_writer(&save(&runner));
        if !same_turn {
            assert_eq!(refused_token(&old), copy);
            continue;
        }
        let mut runner = restore(&old).expect("the older save restores");
        runner
            .act(GameAction::PassPriority)
            .expect("the mana is paid");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::PayCost {
                    kind: PayCostKind::Discard,
                    ..
                }
            ),
            "reach: the discard, got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::CancelCast)
            .expect("the cast is canceled");
        assert!(
            on_battlefield(&runner, copy),
            "reach: the cancel returns it"
        );
        assert_eq!(runner.state().objects[&copy].linked_ability_source, born);
    }
}

/// CR 734.1 + CR 613.1f: the inverse edits were recorded against granted keywords, which the
/// refreshed card faces lack until the layers are applied again. The Artisans stays in the library,
/// so no permanent here refers to created tokens and the save must load. Knighthood ("Creatures
/// you control have first strike.") and Mass Hysteria ("All creatures have haste.") grant the
/// keywords of P1's Bears.
#[test]
fn an_open_cast_that_ended_a_granted_keyword_still_loads() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        for _ in 0..12 {
            scenario.add_real_card(player, "Plains", Zone::Library, db());
        }
    }
    scenario.add_real_card(P0, ARTISANS, Zone::Library, db());
    scenario.add_real_card(P1, "Knighthood", Zone::Battlefield, db());
    let bears = scenario.add_real_card(P1, BEARS, Zone::Battlefield, db());
    let hysteria = scenario.add_real_card(P0, "Mass Hysteria", Zone::Battlefield, db());
    for name in ["Raise the Alarm", SPITE, GIANT, BEARS] {
        scenario.add_real_card(P0, name, Zone::Hand, db());
    }
    let mut runner = scenario.build();
    install_card_db(runner.state_mut(), Arc::clone(db()));
    p0_casts(&mut runner, "Raise the Alarm", None);
    let made = soldiers(&runner);
    play_until(&mut runner, P1, Phase::PreCombatMain);
    let keywords = |runner: &GameRunner| runner.state().objects[&bears].keywords.clone();
    let granted = keywords(&runner);
    assert_eq!(
        granted.to_vec(),
        [Keyword::FirstStrike, Keyword::Haste],
        "reach: haste is the later of the two entries"
    );
    spite_at_the_discard(&mut runner, &[hysteria, made[0], made[1]]);
    assert_eq!(
        keywords(&runner).to_vec(),
        [Keyword::FirstStrike],
        "reach: the sacrifice ended the later grant"
    );

    let old = as_old_writer(&save(&runner));
    let mut runner = restore(&old).expect("no permanent reads the link");
    runner
        .act(GameAction::CancelCast)
        .expect("the cast is canceled");
    assert_eq!(soldiers(&runner), made);
    assert_eq!(keywords(&runner), granted);
}
