//! Two effects are stored with the replacement effects of the card they are attached to: the
//! exile clause ("If it would leave the battlefield, exile it instead", CR 702.84a) and the
//! "can't become untapped for as long as you control" lock (CR 611.2b). A load and an undo write
//! the printed replacement effects again from the card data and have to keep both.
//!
//! The boards use real cards, and the effects come from cards that are cast or activated.

use std::sync::{Arc, LazyLock};

use engine::database::card_db::CardDatabase;
use engine::game::game_object::RoomDoor;
use engine::game::object_reads::Reader;
use engine::game::printed_cards::{
    install_card_db, rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    ReplacementCondition, ReplacementDefinition, RestrictionExpiry, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::game_state::{
    DayNight, GameState, PersistedGameState, PersistedRestoreFinalization, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

fn db() -> &'static Arc<CardDatabase> {
    static DB: LazyLock<Arc<CardDatabase>> = LazyLock::new(|| {
        Arc::new(CardDatabase::from_integration_fixture_cached().expect("fixture loads"))
    });
    &DB
}

/// The restore path of a local save: decode, prepare, rehydrate, finalize.
fn load(state: &GameState) -> GameState {
    let saved = serde_json::to_value(PersistedGameState::capture(state.clone())).expect("saves");
    serde_json::from_value::<PersistedGameState>(saved)
        .expect("the save decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("the save is accepted")
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                db(),
                CardDbRehydrationFinalization::Defer,
            );
            install_card_db(state, Arc::clone(db()));
            Ok(())
        })
        .expect("the save loads")
}

/// The game itself, after one load and after two, each with its number of loads.
fn with_loads(runner: &GameRunner) -> Vec<(usize, GameRunner)> {
    let once = load(runner.state());
    let twice = load(&once);
    [runner.state().clone(), once, twice]
        .into_iter()
        .map(GameRunner::from_state)
        .enumerate()
        .collect()
}

/// P0's first main phase with the named cards. Eight Forests go under each library, so that no
/// draw empties one.
fn board(cards: &[(PlayerId, &str, Zone)]) -> (GameRunner, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ids = cards
        .iter()
        .map(|&(player, name, zone)| scenario.add_real_card(player, name, zone, db()))
        .collect();
    for player in [P0, P1] {
        for _ in 0..8 {
            scenario.add_real_card(player, "Forest", Zone::Library, db());
        }
    }
    let mut runner = scenario.build();
    install_card_db(runner.state_mut(), Arc::clone(db()));
    (runner, ids)
}

fn fund(runner: &mut GameRunner) {
    for color in [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
    ] {
        for _ in 0..8 {
            runner
                .state_mut()
                .add_mana_to_pool(P0, ManaUnit::new(color, ObjectId(0), false, vec![]))
                .expect("the mana is added");
        }
    }
}

/// P0 casts a spell and everything resolves.
fn cast(runner: &mut GameRunner, spell: ObjectId, targets: &[ObjectId]) {
    fund(runner);
    runner.cast(spell).target_objects(targets).resolve();
    settle(runner);
}

fn settle(runner: &mut GameRunner) {
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
}

/// The rest of the turn without attacks, up to the upkeep of the next one.
fn play_to_next_upkeep(runner: &mut GameRunner) {
    let player = runner.state().active_player;
    for _ in 0..4 {
        runner.advance_to_end_step();
        if !matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ) {
            break;
        }
        runner.declare_attackers(&[]).expect("no attack");
    }
    assert_eq!(runner.state().phase, Phase::End);
    settle(runner);
    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_ne!(runner.state().active_player, player);
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn tapped(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id].tapped
}

fn is_exile_clause(def: &ReplacementDefinition) -> bool {
    matches!(def.expiry, Some(RestrictionExpiry::UntilHostLeavesPlay))
}

fn is_lock(def: &ReplacementDefinition) -> bool {
    matches!(
        def.condition,
        Some(ReplacementCondition::ControllerControlsSource { .. })
    )
}

/// How often the card has such an effect: in its base text, and in force.
fn count(
    runner: &GameRunner,
    id: ObjectId,
    effect: fn(&ReplacementDefinition) -> bool,
) -> (usize, usize) {
    let object = &runner.state().objects[&id];
    (
        object
            .base_replacement_definitions
            .iter()
            .filter(|def| effect(def))
            .count(),
        object
            .replacement_definitions
            .iter_all()
            .filter(|def| effect(def))
            .count(),
    )
}

/// How often the face that isn't shown has such an effect.
fn stored(runner: &GameRunner, id: ObjectId, effect: fn(&ReplacementDefinition) -> bool) -> usize {
    let object = &runner.state().objects[&id];
    let face = object.back_face.as_ref().expect("a double-faced card");
    face.replacement_definitions
        .iter_all()
        .filter(|def| effect(def))
        .count()
}

/// Dregscape Zombie, unearthed. "Unearth {B} ({B}: Return this card from your graveyard to the
/// battlefield. It gains haste. Exile it at the beginning of the next end step or if it would
/// leave the battlefield. Unearth only as a sorcery.)"
fn unearthed_zombie(hand: &[&str]) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut cards = vec![(P0, "Dregscape Zombie", Zone::Graveyard)];
    cards.extend(hand.iter().map(|&name| (P0, name, Zone::Hand)));
    let (mut runner, ids) = board(&cards);
    fund(&mut runner);
    runner.activate(ids[0], 0).resolve();
    settle(&mut runner);
    assert_eq!(zone(&runner, ids[0]), Zone::Battlefield);
    assert_eq!(count(&runner, ids[0], is_exile_clause), (1, 1));
    (runner, ids[0], ids[1..].to_vec())
}

/// A creature card of P1 that P0 put onto the battlefield with Gruesome Encore: "It gains haste.
/// Exile it at the beginning of the next end step. If that creature would leave the battlefield,
/// exile it instead of putting it anywhere else."
fn encored(creature: &str, hand: &[&str]) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut cards = vec![
        (P1, creature, Zone::Graveyard),
        (P0, "Gruesome Encore", Zone::Hand),
    ];
    cards.extend(hand.iter().map(|&name| (P0, name, Zone::Hand)));
    let (mut runner, ids) = board(&cards);
    cast(&mut runner, ids[1], &[ids[0]]);
    assert_eq!(zone(&runner, ids[0]), Zone::Battlefield);
    assert_eq!(count(&runner, ids[0], is_exile_clause), (1, 1));
    (runner, ids[0], ids[2..].to_vec())
}

/// CR 400.7: an effect recorded for an earlier object under this id is not the current
/// object's: a load drops it.
#[test]
fn load_drops_an_effect_of_an_earlier_object() {
    let (mut runner, bears, _) = locked_bears(&[]);
    assert_eq!(
        count(
            &GameRunner::from_state(load(runner.state())),
            bears,
            is_lock
        ),
        (1, 1)
    );
    let state = runner.state_mut();
    let object = state.objects.get_mut(&bears).expect("the Bears");
    object.incarnation += 1;
    assert_eq!(
        count(
            &GameRunner::from_state(load(runner.state())),
            bears,
            is_lock
        ),
        (0, 0)
    );
}

/// Grizzly Bears of P1, tapped by Spider-Woman, Secret Agent of P0: "When Spider-Woman enters, tap
/// target creature an opponent controls. That creature can't become untapped for as long as you
/// control Spider-Woman." The other cards follow; the returned list starts with Spider-Woman.
fn locked_bears(extra: &[(PlayerId, &str, Zone)]) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut cards = vec![
        (P1, "Grizzly Bears", Zone::Battlefield),
        (P0, "Spider-Woman, Secret Agent", Zone::Hand),
    ];
    cards.extend_from_slice(extra);
    let (mut runner, ids) = board(&cards);
    cast(&mut runner, ids[1], &[ids[0]]);
    assert!(tapped(&runner, ids[0]));
    assert_eq!(count(&runner, ids[0], is_lock), (1, 1));
    (runner, ids[0], ids[1..].to_vec())
}

/// CR 702.84a: an unearthed creature that dies or returns to the hand is exiled instead, also
/// after loads.
#[test]
fn unearthed_creature_is_still_exiled() {
    for leaver in ["Murder", "Unsummon"] {
        let (runner, zombie, spells) = unearthed_zombie(&[leaver]);
        for (loads, mut game) in with_loads(&runner) {
            assert_eq!(
                count(&game, zombie, is_exile_clause),
                (1, 1),
                "{loads} loads"
            );
            cast(&mut game, spells[0], &[zombie]);
            assert_eq!(zone(&game, zombie), Zone::Exile, "{leaver}, {loads} loads");
        }
    }
}

/// CR 614.1a: the same clause from a spell.
#[test]
fn creature_from_gruesome_encore_is_still_exiled() {
    let (runner, bears, spells) = encored("Grizzly Bears", &["Murder"]);
    for (loads, mut game) in with_loads(&runner) {
        cast(&mut game, spells[0], &[bears]);
        assert_eq!(zone(&game, bears), Zone::Exile, "{loads} loads");
    }
}

/// CR 702.84a: a load keeps the saved text of a card with perpetual edits, which already holds
/// the clause, so the clause is there once after any number of loads. Rothga, Bonded Engulfer
/// gives the boon "When you cast a creature spell, it perpetually gets +X/+X, where X is its
/// power.", so the Zombie is 4/3 when it is unearthed.
#[test]
fn unearthed_creature_with_a_perpetual_edit_has_one_exile_clause() {
    let (mut runner, ids) = board(&[
        (P0, "Rothga, Bonded Engulfer", Zone::Hand),
        (P0, "Dregscape Zombie", Zone::Hand),
        (P0, "Murder", Zone::Hand),
        (P0, "Murder", Zone::Hand),
    ]);
    let zombie = ids[1];
    cast(&mut runner, ids[0], &[]);
    cast(&mut runner, zombie, &[]);
    cast(&mut runner, ids[2], &[zombie]);
    assert_eq!(zone(&runner, zombie), Zone::Graveyard);
    fund(&mut runner);
    runner.activate(zombie, 0).resolve();
    settle(&mut runner);
    assert_eq!(zone(&runner, zombie), Zone::Battlefield);

    for (loads, mut game) in with_loads(&runner) {
        let object = &game.state().objects[&zombie];
        assert_eq!(object.perpetual_mods.len(), 1, "{loads} loads");
        assert_eq!(
            (
                object.power(Reader::Outside),
                object.toughness(Reader::Outside)
            ),
            (Some(4), Some(3)),
            "{loads} loads"
        );
        assert_eq!(
            count(&game, zombie, is_exile_clause),
            (1, 1),
            "{loads} loads"
        );
        cast(&mut game, ids[3], &[zombie]);
        assert_eq!(zone(&game, zombie), Zone::Exile, "{loads} loads");
    }
}

/// CR 400.7: a load doesn't make the clause outlive the permanent. The Zombie that Cloudshift
/// returns is a new object. The first count is the part that needs the load to keep the clause.
#[test]
fn exile_clause_ends_when_the_creature_leaves_after_a_load() {
    let (runner, zombie, spells) = unearthed_zombie(&["Cloudshift", "Murder"]);
    for (loads, mut game) in with_loads(&runner) {
        assert_eq!(
            count(&game, zombie, is_exile_clause),
            (1, 1),
            "{loads} loads"
        );
        cast(&mut game, spells[0], &[zombie]);
        assert_eq!(zone(&game, zombie), Zone::Battlefield);
        for (more, mut game) in with_loads(&game) {
            assert_eq!(count(&game, zombie, is_exile_clause), (0, 0));
            cast(&mut game, spells[1], &[zombie]);
            assert_eq!(
                zone(&game, zombie),
                Zone::Graveyard,
                "{loads} loads, then {more}"
            );
        }
    }
}

/// CR 707.2: a Clone of the unearthed Zombie doesn't copy the clause that the load kept.
#[test]
fn copy_of_an_unearthed_creature_has_no_exile_clause_after_a_load() {
    let (runner, zombie, spells) = unearthed_zombie(&["Clone", "Murder"]);
    for (loads, mut game) in with_loads(&runner) {
        assert_eq!(
            count(&game, zombie, is_exile_clause),
            (1, 1),
            "{loads} loads"
        );
        fund(&mut game);
        game.cast(spells[0])
            .copy_target(zombie)
            .replacement_choice(0)
            .accept_optional()
            .resolve();
        settle(&mut game);
        for (more, mut game) in with_loads(&game) {
            assert_eq!(
                game.state().objects[&spells[0]].name,
                "Dregscape Zombie",
                "{loads} loads, then {more}"
            );
            assert_eq!(count(&game, zombie, is_exile_clause), (1, 1));
            assert_eq!(count(&game, spells[0], is_exile_clause), (0, 0));
            cast(&mut game, spells[1], &[spells[0]]);
            assert_eq!(zone(&game, spells[0]), Zone::Graveyard);
        }
    }
}

/// CR 702.26b: Slip Out the Back phases the unearthed Zombie out, so its own end step can't exile
/// it. The layer pass skips a phased-out permanent; the load has to leave it complete by itself.
#[test]
fn phased_out_creature_keeps_its_exile_clause() {
    let (mut runner, zombie, spells) = unearthed_zombie(&["Slip Out the Back", "Murder"]);
    cast(&mut runner, spells[0], &[zombie]);
    assert!(runner.state().objects[&zombie].is_phased_out());
    for (loads, mut game) in with_loads(&runner) {
        assert!(game.state().objects[&zombie].is_phased_out());
        assert_eq!(
            count(&game, zombie, is_exile_clause),
            (1, 1),
            "{loads} loads"
        );
        play_to_next_upkeep(&mut game);
        play_to_next_upkeep(&mut game);
        assert!(!game.state().objects[&zombie].is_phased_out());
        assert_eq!(zone(&game, zombie), Zone::Battlefield);
        cast(&mut game, spells[1], &[zombie]);
        assert_eq!(zone(&game, zombie), Zone::Exile, "{loads} loads");
    }
}

/// CR 400.7: a load keeps the clause on permanents only. Grafdigger's Cage ("Creature cards in
/// graveyards and libraries can't enter the battlefield.") stops the unearth, but its last step
/// still puts the clause on the card in the graveyard. Raise Dead returns the Zombie to the hand
/// and P0 casts it: that card was never unearthed, so it enters, and Murder puts it into the
/// graveyard.
///
/// KNOWN FAULT, written down as it is today: without a load the clause stays, and it exiles the
/// Zombie as it would enter. A load prints the card again and ends the fault, in the graveyard and
/// in the hand.
#[test]
fn load_drops_the_clause_of_a_card_that_never_entered() {
    let (mut runner, ids) = board(&[
        (P0, "Dregscape Zombie", Zone::Graveyard),
        (P0, "Grafdigger's Cage", Zone::Battlefield),
        (P0, "Raise Dead", Zone::Hand),
        (P0, "Murder", Zone::Hand),
    ]);
    let zombie = ids[0];
    fund(&mut runner);
    runner.activate(zombie, 0).resolve();
    settle(&mut runner);
    assert_eq!(zone(&runner, zombie), Zone::Graveyard);
    assert_eq!(count(&runner, zombie, is_exile_clause), (1, 1));

    for (in_graveyard, mut game) in with_loads(&runner) {
        cast(&mut game, ids[2], &[zombie]);
        assert_eq!(zone(&game, zombie), Zone::Hand);
        for (in_hand, mut game) in with_loads(&game) {
            let loads = format!("{in_graveyard} loads in the graveyard, {in_hand} in the hand");
            let left = count(&game, zombie, is_exile_clause);
            cast(&mut game, zombie, &[]);
            if in_graveyard + in_hand == 0 {
                assert_eq!(left, (1, 1), "{loads}");
                assert_eq!(zone(&game, zombie), Zone::Exile, "{loads}");
                continue;
            }
            assert_eq!(left, (0, 0), "{loads}");
            assert_eq!(zone(&game, zombie), Zone::Battlefield, "{loads}");
            cast(&mut game, ids[3], &[zombie]);
            assert_eq!(zone(&game, zombie), Zone::Graveyard, "{loads}");
        }
    }
}

/// CR 614.12: Gruesome Encore returns Clone, and the entry waits for P0 to say whether and what it
/// copies. The clause is put on Clone only after it has entered, so loads at these prompts, while
/// the card may still be outside the battlefield, lose nothing.
///
/// The check is on the stored clause. KNOWN FAULT, with or without a load: the copy effect replaces
/// the effects in force, so the stored clause doesn't apply to a Clone that copies something.
#[test]
fn loads_while_a_creature_is_entering_keep_its_exile_clause() {
    let (runner, ids) = board(&[
        (P1, "Clone", Zone::Graveyard),
        (P1, "Grizzly Bears", Zone::Battlefield),
        (P0, "Gruesome Encore", Zone::Hand),
    ]);
    let (clone, bears) = (ids[0], ids[1]);
    for loads in 0..3 {
        let mut game = GameRunner::from_state(runner.state().clone());
        fund(&mut game);
        game.cast(ids[2]).target_object(clone).commit();
        let mut prompts = Vec::new();
        for _ in 0..12 {
            for _ in 0..loads {
                game = GameRunner::from_state(load(game.state()));
            }
            let action = match &game.state().waiting_for {
                WaitingFor::Priority { .. } if game.state().stack.is_empty() => break,
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                WaitingFor::ReplacementChoice { .. } => {
                    prompts.push("whether");
                    GameAction::ChooseReplacement { index: 0 }
                }
                WaitingFor::CopyTargetChoice { .. } => {
                    prompts.push("what");
                    GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(bears)),
                    }
                }
                other => panic!("{other:?}"),
            };
            if !matches!(action, GameAction::PassPriority) {
                assert_eq!(count(&game, clone, is_exile_clause), (0, 0), "{prompts:?}");
            }
            game.act(action).expect("the action is accepted");
        }
        settle(&mut game);
        assert_eq!(prompts, ["whether", "what"], "{loads} loads");
        assert_eq!(game.state().objects[&clone].name, "Grizzly Bears");
        assert_eq!(zone(&game, clone), Zone::Battlefield);
        assert_eq!(count(&game, clone, is_exile_clause).0, 1, "{loads} loads");
    }
}

/// CR 708.8: Cyber Conversion turns Weathered Bodyguards face down, and its morph cost turns it
/// face up again. The clause still applies then. A load during the face-down time never lost it;
/// the load after it did.
///
/// KNOWN LIMIT: while it is face down the engine doesn't apply the clause, with or without a load.
#[test]
fn exile_clause_survives_loads_around_a_face_down_time() {
    let (mut runner, guards, spells) =
        encored("Weathered Bodyguards", &["Cyber Conversion", "Murder"]);
    let printed = db()
        .get_face_by_name("Weathered Bodyguards")
        .expect("in the fixture")
        .replacements
        .len();
    assert_eq!(printed, 1);
    cast(&mut runner, spells[0], &[guards]);
    for (loads, mut game) in with_loads(&runner) {
        assert!(game.state().objects[&guards].face_down);
        assert_eq!(count(&game, guards, is_exile_clause), (0, 0));
        fund(&mut game);
        game.act(GameAction::TurnFaceUp {
            object_id: guards,
            x: Some(0),
        })
        .expect("turns face up for its morph cost");
        settle(&mut game);
        for (more, mut game) in with_loads(&game) {
            let object = &game.state().objects[&guards];
            assert_eq!(object.name, "Weathered Bodyguards");
            assert_eq!(object.base_replacement_definitions.len(), printed + 1);
            assert_eq!(
                count(&game, guards, is_exile_clause),
                (1, 1),
                "{loads} loads face down, then {more}"
            );
            cast(&mut game, spells[1], &[guards]);
            assert_eq!(zone(&game, guards), Zone::Exile);
        }
    }
}

/// CR 616.1: a prompt names its replacement effects by their position. Darksteel Colossus has
/// one of each kind: its printed one ("If Darksteel Colossus would be put into a graveyard from
/// anywhere, reveal Darksteel Colossus and shuffle it into its owner's library instead."), the
/// clause of Gruesome Encore, and the one of Obliterating Bolt ("If that creature or planeswalker
/// would die this turn, exile it instead."). Diabolic Edict makes P0 sacrifice it.
#[test]
fn replacement_prompt_names_the_same_effects_after_loads() {
    let (mut runner, colossus, spells) = encored(
        "Darksteel Colossus",
        &["Obliterating Bolt", "Diabolic Edict"],
    );
    cast(&mut runner, spells[0], &[colossus]);
    fund(&mut runner);
    runner.cast(spells[1]).target_player(P0).commit();
    for _ in 0..4 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("passes");
    }

    // The effects the prompt offers, looked up by the positions it saved.
    let offered = |game: &GameRunner| -> Vec<ReplacementDefinition> {
        let state = game.state();
        assert!(
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
            "{:?}",
            state.waiting_for
        );
        let pending = state.pending_replacement.as_ref().expect("a prompt");
        pending
            .candidates
            .iter()
            .map(|candidate| {
                assert_eq!(candidate.source, colossus);
                state.objects[&colossus]
                    .replacement_definitions
                    .iter_all()
                    .nth(candidate.index as usize)
                    .expect("the position is in use")
                    .clone()
            })
            .collect()
    };
    let in_force = |game: &GameRunner| -> Vec<ReplacementDefinition> {
        game.state().objects[&colossus]
            .replacement_definitions
            .iter_all()
            .cloned()
            .collect()
    };
    let before = in_force(&runner);
    let printed = &db()
        .get_face_by_name("Darksteel Colossus")
        .expect("in the fixture")
        .replacements;
    assert_eq!(before.len(), 3);
    assert_eq!(before[..1], printed[..]);
    assert!(is_exile_clause(&before[1]));
    assert_eq!(before[2].expiry, Some(RestrictionExpiry::EndOfTurn));
    assert_eq!(offered(&runner), before);

    for (loads, game) in with_loads(&runner) {
        assert_eq!(in_force(&game), before, "{loads} loads");
        assert_eq!(offered(&game), before, "{loads} loads");
        assert_eq!(
            *game.state().objects[&colossus].base_replacement_definitions,
            before[..2],
            "{loads} loads"
        );
        for first in 0..before.len() {
            let mut game = GameRunner::from_state(game.state().clone());
            game.act(GameAction::ChooseReplacement { index: first })
                .expect("the choice is accepted");
            while matches!(
                game.state().waiting_for,
                WaitingFor::ReplacementChoice { .. }
            ) {
                game.act(GameAction::ChooseReplacement { index: 0 })
                    .expect("the choice is accepted");
            }
            settle(&mut game);
            assert_eq!(
                zone(&game, colossus),
                Zone::Exile,
                "{loads} loads, first choice {first}"
            );
        }
    }
}

/// CR 611.2b: the locked creature stays tapped in its controller's untap step, also after loads.
#[test]
fn creature_locked_by_spider_woman_stays_tapped() {
    let (runner, bears, _) = locked_bears(&[]);
    for (loads, mut game) in with_loads(&runner) {
        assert_eq!(count(&game, bears, is_lock), (1, 1), "{loads} loads");
        play_to_next_upkeep(&mut game);
        assert_eq!(game.state().active_player, P1);
        assert!(tapped(&game, bears), "{loads} loads");
    }
}

/// CR 611.2b: a lock that a load kept still ends when P0 no longer controls Spider-Woman, because
/// she dies or because Switcheroo ("Exchange control of two target creatures.") gives her to P1.
/// The Bears untap with and without the fix; the first count is the part that needs it.
#[test]
fn lock_kept_by_a_load_ends_with_control_of_spider_woman() {
    let (runner, bears, others) = locked_bears(&[
        (P1, "Grizzly Bears", Zone::Battlefield),
        (P0, "Murder", Zone::Hand),
        (P0, "Switcheroo", Zone::Hand),
    ]);
    let [spider_woman, other_bears, murder, switcheroo] = others[..] else {
        panic!("four other cards");
    };
    for (loads, game) in with_loads(&runner) {
        for (spell, targets) in [
            (murder, vec![spider_woman]),
            (switcheroo, vec![spider_woman, other_bears]),
        ] {
            let mut game = GameRunner::from_state(game.state().clone());
            assert_eq!(count(&game, bears, is_lock), (1, 1), "{loads} loads");
            cast(&mut game, spell, &targets);
            assert_eq!(count(&game, bears, is_lock), (0, 0), "{loads} loads");
            play_to_next_upkeep(&mut game);
            assert!(!tapped(&game, bears), "{loads} loads");
        }
    }
}

/// Delver of Secrets with Gruesome Encore, front face up at the load.
#[test]
fn double_faced_card_keeps_an_effect_on_the_face_that_is_up() {
    let (runner, delver, spells) = encored("Delver of Secrets", &["Murder"]);
    for (loads, mut game) in with_loads(&runner) {
        cast(&mut game, spells[0], &[delver]);
        assert_eq!(zone(&game, delver), Zone::Exile, "{loads} loads");
    }
}

/// P1's Delver of Secrets, transformed by Moonmist ("Transform all Humans.") and then locked by
/// Spider-Woman as Insectile Aberration.
fn locked_aberration(extra: &[(PlayerId, &str, Zone)]) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut cards = vec![
        (P1, "Delver of Secrets", Zone::Battlefield),
        (P0, "Moonmist", Zone::Hand),
        (P0, "Spider-Woman, Secret Agent", Zone::Hand),
    ];
    cards.extend_from_slice(extra);
    let (mut runner, ids) = board(&cards);
    cast(&mut runner, ids[1], &[]);
    assert_eq!(runner.state().objects[&ids[0]].name, "Insectile Aberration");
    cast(&mut runner, ids[2], &[ids[0]]);
    assert!(tapped(&runner, ids[0]));
    assert_eq!(count(&runner, ids[0], is_lock), (1, 1));
    (runner, ids[0], ids[3..].to_vec())
}

#[test]
fn double_faced_card_keeps_a_lock_on_its_back_face() {
    let (runner, delver, _) = locked_aberration(&[]);
    for (loads, mut game) in with_loads(&runner) {
        assert_eq!(count(&game, delver, is_lock), (1, 1), "{loads} loads");
        play_to_next_upkeep(&mut game);
        assert_eq!(game.state().active_player, P1);
        assert!(tapped(&game, delver), "{loads} loads");
    }
}

/// Icy Manipulator taps the creature and Hijack ("Untap it.") untaps it: no lock is left.
fn assert_can_be_untapped(
    game: &mut GameRunner,
    creature: ObjectId,
    icy: ObjectId,
    hijack: ObjectId,
) {
    assert!(!tapped(game, creature));
    fund(game);
    game.activate(icy, 0).target_object(creature).resolve();
    settle(game);
    assert!(tapped(game, creature));
    cast(game, hijack, &[creature]);
    assert_eq!(count(game, creature, is_lock), (0, 0));
    assert!(!tapped(game, creature));
}

/// CR 400.7 + CR 712.6a: the locked Insectile Aberration dies. The card turns to its front as it
/// leaves, so the lock is in the stored back face when the effects of the old object end. Gruesome
/// Encore returns the card and Moonmist transforms it: the new object isn't the creature that
/// Spider-Woman tapped.
#[test]
fn lock_on_a_transformed_back_face_ends_with_its_object() {
    let (runner, delver, others) = locked_aberration(&[
        (P0, "Murder", Zone::Hand),
        (P0, "Gruesome Encore", Zone::Hand),
        (P0, "Moonmist", Zone::Hand),
        (P0, "Hijack", Zone::Hand),
        (P0, "Icy Manipulator", Zone::Battlefield),
    ]);
    let [murder, encore, moonmist, hijack, icy] = others[..] else {
        panic!("five other cards");
    };
    for (loads, mut game) in with_loads(&runner) {
        cast(&mut game, murder, &[delver]);
        assert_eq!(zone(&game, delver), Zone::Graveyard);
        assert_eq!(game.state().objects[&delver].name, "Delver of Secrets");
        assert_eq!(count(&game, delver, is_lock), (0, 0));
        assert_eq!(stored(&game, delver, is_lock), 0, "{loads} loads");

        cast(&mut game, encore, &[delver]);
        cast(&mut game, moonmist, &[]);
        assert_eq!(game.state().objects[&delver].name, "Insectile Aberration");
        assert_can_be_untapped(&mut game, delver, icy, hijack);
    }
}

/// CR 400.7 + CR 708.9: a guard, green without the fix. A departing face-down permanent is revealed
/// as it moves. The engine restores its stored identity before pruning the old object's lock,
/// whether it was locked before Cyber Conversion turned it down or after.
#[test]
fn lock_on_a_face_down_creature_ends_with_its_object() {
    for locked_first in [true, false] {
        let (mut runner, ids) = board(&[
            (P1, "Grizzly Bears", Zone::Battlefield),
            (P0, "Spider-Woman, Secret Agent", Zone::Hand),
            (P0, "Cyber Conversion", Zone::Hand),
            (P0, "Murder", Zone::Hand),
            (P0, "Gruesome Encore", Zone::Hand),
            (P0, "Hijack", Zone::Hand),
            (P0, "Icy Manipulator", Zone::Battlefield),
        ]);
        let [bears, spider_woman, conversion, murder, encore, hijack, icy] = ids[..] else {
            panic!("seven cards");
        };
        let order = if locked_first {
            [spider_woman, conversion]
        } else {
            [conversion, spider_woman]
        };
        for spell in order {
            cast(&mut runner, spell, &[bears]);
        }
        assert!(runner.state().objects[&bears].face_down);
        assert!(tapped(&runner, bears));
        assert_eq!(count(&runner, bears, is_lock).0, usize::from(!locked_first));
        assert_eq!(stored(&runner, bears, is_lock), usize::from(locked_first));
        for (_, mut game) in with_loads(&runner) {
            cast(&mut game, murder, &[bears]);
            cast(&mut game, encore, &[bears]);
            assert_eq!(game.state().objects[&bears].name, "Grizzly Bears");
            assert_can_be_untapped(&mut game, bears, icy, hijack);
        }
    }
}

/// P0 casts the back face of a modal double-faced card.
fn cast_back_face(runner: &mut GameRunner, card: ObjectId, back: &str) {
    fund(runner);
    runner.cast(card).modal_face(true).resolve();
    settle(runner);
    assert_eq!(zone(runner, card), Zone::Battlefield);
    assert_eq!(runner.state().objects[&card].name, back);
}

/// P1 casts Spider-Woman, who has flash, in P0's main phase and locks P0's creature.
fn spider_woman_of_p1(runner: &mut GameRunner, spider_woman: ObjectId, creature: ObjectId) {
    runner.act(GameAction::PassPriority).expect("P0 passes");
    for color in [ManaType::White, ManaType::Blue] {
        for _ in 0..4 {
            runner
                .state_mut()
                .add_mana_to_pool(P1, ManaUnit::new(color, ObjectId(0), false, vec![]))
                .expect("the mana is added");
        }
    }
    runner.cast(spider_woman).target_object(creature).resolve();
    settle(runner);
    assert!(tapped(runner, creature));
    assert_eq!(count(runner, creature, is_lock), (1, 1));
}

/// CR 400.7 + CR 712.6a: a modal double-faced card. P0 casts Kianne, Dean of Substance as
/// Imbraham, Dean of Theory, P1 locks him, Unsummon returns him and P0 casts him again. The new
/// Imbraham untaps in P0's untap step although P1 still controls Spider-Woman.
#[test]
fn lock_on_a_modal_back_face_ends_with_its_object() {
    let (mut runner, ids) = board(&[
        (P0, "Kianne, Dean of Substance", Zone::Hand),
        (P0, "Unsummon", Zone::Hand),
        (P0, "Icy Manipulator", Zone::Battlefield),
        (P1, "Spider-Woman, Secret Agent", Zone::Hand),
    ]);
    let [dean, unsummon, icy, spider_woman] = ids[..] else {
        panic!("four cards");
    };
    cast_back_face(&mut runner, dean, "Imbraham, Dean of Theory");
    spider_woman_of_p1(&mut runner, spider_woman, dean);
    for (loads, mut game) in with_loads(&runner) {
        cast(&mut game, unsummon, &[dean]);
        assert_eq!(zone(&game, dean), Zone::Hand);
        assert_eq!(
            game.state().objects[&dean].name,
            "Kianne, Dean of Substance"
        );
        assert_eq!(stored(&game, dean, is_lock), 0, "{loads} loads");

        cast_back_face(&mut game, dean, "Imbraham, Dean of Theory");
        fund(&mut game);
        game.activate(icy, 0).target_object(dean).resolve();
        settle(&mut game);
        assert!(tapped(&game, dean));
        play_to_next_main_of_p0(&mut game);
        assert_eq!(zone(&game, dean), Zone::Battlefield);
        assert_eq!(zone(&game, spider_woman), Zone::Battlefield);
        assert!(!tapped(&game, dean), "{loads} loads");
    }
}

/// CR 400.7 + CR 710.4: a flip card, which goes back to its normal half as it leaves. Nezumi
/// Graverobber of P0 flips when its ability ("Exile target card from an opponent's graveyard. If
/// no cards are in that graveyard, flip this creature.") empties P1's graveyard. P1 locks
/// Nighteyes the Desecrator, Unsummon returns the card, and it flips again.
#[test]
fn lock_on_a_flipped_half_ends_with_its_object() {
    let (mut runner, ids) = board(&[
        (P0, "Nezumi Graverobber", Zone::Battlefield),
        (P0, "Unsummon", Zone::Hand),
        (P0, "Murder", Zone::Hand),
        (P0, "Icy Manipulator", Zone::Battlefield),
        (P1, "Spider-Woman, Secret Agent", Zone::Hand),
        (P1, "Forest", Zone::Graveyard),
        (P1, "Grizzly Bears", Zone::Battlefield),
    ]);
    let [nezumi, unsummon, murder, icy, spider_woman, forest, bears] = ids[..] else {
        panic!("seven cards");
    };
    let flip = |runner: &mut GameRunner, last_card: ObjectId| {
        fund(runner);
        runner
            .activate(nezumi, 0)
            .target_object(last_card)
            .resolve();
        settle(runner);
        assert_eq!(
            runner.state().objects[&nezumi].name,
            "Nighteyes the Desecrator"
        );
    };
    flip(&mut runner, forest);
    spider_woman_of_p1(&mut runner, spider_woman, nezumi);
    for (loads, mut game) in with_loads(&runner) {
        cast(&mut game, unsummon, &[nezumi]);
        assert_eq!(zone(&game, nezumi), Zone::Hand);
        assert_eq!(game.state().objects[&nezumi].name, "Nezumi Graverobber");
        assert_eq!(stored(&game, nezumi, is_lock), 0, "{loads} loads");

        cast(&mut game, nezumi, &[]);
        cast(&mut game, murder, &[bears]);
        flip(&mut game, bears);
        fund(&mut game);
        game.activate(icy, 0).target_object(nezumi).resolve();
        settle(&mut game);
        assert!(tapped(&game, nezumi));
        play_to_next_main_of_p0(&mut game);
        assert_eq!(zone(&game, spider_woman), Zone::Battlefield);
        assert!(!tapped(&game, nezumi), "{loads} loads");
    }
}

/// CR 611.2b: the lock is on the front of a Delver of Secrets that has transformed since. It ends
/// when Spider-Woman leaves, so it can't come back with her and the front face.
#[test]
fn lock_in_a_stored_face_ends_when_spider_woman_leaves() {
    let (mut runner, ids) = board(&[
        (P1, "Delver of Secrets", Zone::Battlefield),
        (P0, "Spider-Woman, Secret Agent", Zone::Hand),
        (P0, "Moonmist", Zone::Hand),
        (P0, "Murder", Zone::Hand),
    ]);
    let [delver, spider_woman, moonmist, murder] = ids[..] else {
        panic!("four cards");
    };
    cast(&mut runner, spider_woman, &[delver]);
    cast(&mut runner, moonmist, &[]);
    assert_eq!(runner.state().objects[&delver].name, "Insectile Aberration");
    assert_eq!(stored(&runner, delver, is_lock), 1);
    cast(&mut runner, murder, &[spider_woman]);
    assert_eq!(stored(&runner, delver, is_lock), 0);
}

/// CR 611.2b + CR 712.15: P1's Spider-Woman locks P0's Delver of Secrets, then Moonmist
/// transforms it. P0 takes Spider-Woman with Act of Treason until end of turn, so the lock ends
/// although it is stored in the face that isn't up. Control of Spider-Woman returns to P1 at
/// cleanup, and in P1's turn P0 casts Moonmist again, turning Delver's front up. The lock stays gone with
/// 0, 1 and 2 loads, and Delver untaps in P0's next untap step. Uninterrupted control is covered
/// by `creature_locked_by_spider_woman_stays_tapped` and
/// `double_faced_card_keeps_a_lock_on_its_back_face`.
#[test]
fn lock_in_a_stored_face_ends_when_control_of_spider_woman_lapses() {
    let (mut runner, ids) = board(&[
        (P0, "Delver of Secrets", Zone::Battlefield),
        (P1, "Spider-Woman, Secret Agent", Zone::Hand),
        (P0, "Moonmist", Zone::Hand),
        (P0, "Act of Treason", Zone::Hand),
        (P0, "Moonmist", Zone::Hand),
    ]);
    let [delver, spider_woman, first_moonmist, act_of_treason, second_moonmist] = ids[..] else {
        panic!("five cards");
    };
    spider_woman_of_p1(&mut runner, spider_woman, delver);
    cast(&mut runner, first_moonmist, &[]);
    assert_eq!(runner.state().objects[&delver].name, "Insectile Aberration");
    assert_eq!(stored(&runner, delver, is_lock), 1);

    cast(&mut runner, act_of_treason, &[spider_woman]);
    assert_eq!(stored(&runner, delver, is_lock), 0);

    play_to_next_upkeep(&mut runner);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().objects[&spider_woman].controller, P1);
    runner.act(GameAction::PassPriority).expect("P1 passes");
    cast(&mut runner, second_moonmist, &[]);
    assert_eq!(runner.state().objects[&delver].name, "Delver of Secrets");
    assert!(tapped(&runner, delver));
    assert_eq!(count(&runner, delver, is_lock), (0, 0));
    assert_eq!(stored(&runner, delver, is_lock), 0);

    for (loads, mut game) in with_loads(&runner) {
        assert_eq!(game.state().objects[&delver].name, "Delver of Secrets");
        assert!(tapped(&game, delver), "{loads} loads");
        assert_eq!(count(&game, delver, is_lock), (0, 0), "{loads} loads");
        assert_eq!(stored(&game, delver, is_lock), 0, "{loads} loads");

        play_to_next_upkeep(&mut game);
        assert_eq!(game.state().active_player, P0, "{loads} loads");
        assert!(!tapped(&game, delver), "{loads} loads");
    }
}

/// KNOWN LIMIT, written down as it is today. By CR 712.15 the clause of Gruesome Encore applies to
/// the permanent whichever face is up. The engine keeps it with the face that was up: the back
/// doesn't have it, with or without a load, and a load while the back is up removes it from the
/// stored front for good.
#[test]
fn known_limit_exile_clause_stays_with_the_stored_front() {
    let (mut runner, delver, spells) =
        encored("Delver of Secrets", &["Moonmist", "Moonmist", "Murder"]);
    cast(&mut runner, spells[0], &[]);
    assert_eq!(runner.state().objects[&delver].name, "Insectile Aberration");
    for (loads, game) in with_loads(&runner) {
        let kept = usize::from(loads == 0);
        assert_eq!(count(&game, delver, is_exile_clause), (0, 0));
        assert_eq!(stored(&game, delver, is_exile_clause), kept);

        let mut back_up = GameRunner::from_state(game.state().clone());
        cast(&mut back_up, spells[2], &[delver]);
        assert_eq!(zone(&back_up, delver), Zone::Graveyard, "{loads} loads");

        let mut front_up = game;
        cast(&mut front_up, spells[1], &[]);
        assert_eq!(front_up.state().objects[&delver].name, "Delver of Secrets");
        cast(&mut front_up, spells[2], &[delver]);
        let expected = if loads == 0 {
            Zone::Exile
        } else {
            Zone::Graveyard
        };
        assert_eq!(zone(&front_up, delver), expected, "{loads} loads");
    }
}

/// CR 614.1a + CR 400.7 + CR 712.6a: P1's Kessig Naturalist is in the graveyard and it is night
/// (CR 702.145b). Gruesome Encore returns it with the exile clause, and the daybound card enters
/// as Lord of the Ulvenwald. Cloudshift exiles it and returns it. During departure
/// the engine puts the old back face into storage, where cleanup removes the clause. The returned
/// Lord of the Ulvenwald is a new object under CR 400.7 and has no clause. Murder puts that permanent into the graveyard, with
/// zero and one load.
#[test]
fn exile_clause_of_a_nightbound_creature_ends_with_the_object() {
    let (mut runner, ids) = board(&[
        (P1, "Kessig Naturalist", Zone::Graveyard),
        (P0, "Gruesome Encore", Zone::Hand),
        (P0, "Cloudshift", Zone::Hand),
        (P0, "Murder", Zone::Hand),
    ]);
    let [naturalist, encore, cloudshift, murder] = ids[..] else {
        panic!("four cards");
    };
    runner.state_mut().day_night = Some(DayNight::Night);

    cast(&mut runner, encore, &[naturalist]);
    assert_eq!(zone(&runner, naturalist), Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&naturalist].name,
        "Lord of the Ulvenwald"
    );
    assert_eq!(count(&runner, naturalist, is_exile_clause), (1, 1));
    assert_eq!(stored(&runner, naturalist, is_exile_clause), 0);

    // A save taken before Cloudshift keeps the live clause on the back face that is up.
    for (loads, mut game) in [
        GameRunner::from_state(runner.state().clone()),
        GameRunner::from_state(load(runner.state())),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            count(&game, naturalist, is_exile_clause),
            (1, 1),
            "{loads} loads"
        );
        cast(&mut game, murder, &[naturalist]);
        assert_eq!(zone(&game, naturalist), Zone::Exile, "{loads} loads");
    }

    cast(&mut runner, cloudshift, &[naturalist]);
    assert_eq!(zone(&runner, naturalist), Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&naturalist].name,
        "Lord of the Ulvenwald"
    );
    assert_eq!(
        count(&runner, naturalist, is_exile_clause),
        (0, 0),
        "the returned permanent has no clause in base or in force"
    );
    assert_eq!(
        stored(&runner, naturalist, is_exile_clause),
        0,
        "nor in its stored back face"
    );

    for (loads, mut game) in [
        GameRunner::from_state(runner.state().clone()),
        GameRunner::from_state(load(runner.state())),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            count(&game, naturalist, is_exile_clause),
            (0, 0),
            "{loads} loads"
        );
        assert_eq!(
            stored(&game, naturalist, is_exile_clause),
            0,
            "{loads} loads"
        );
        cast(&mut game, murder, &[naturalist]);
        assert_eq!(zone(&game, naturalist), Zone::Graveyard, "{loads} loads");
    }
}

/// Where a save is loaded in [`fable_twice`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoadAt {
    Never,
    FirstReflectionLocked,
    FableInHand,
    SagaOnBattlefield,
    SecondReflectionEntered,
}

/// Plays to P0's next precombat main phase and resolves the chapter triggered by the lore
/// counter placed as that phase begins (CR 715.3c). Nobody attacks, and chapter II is declined.
fn play_to_next_main_of_p0(runner: &mut GameRunner) {
    let turn = runner.state().turn_number;
    for _ in 0..200 {
        let state = runner.state();
        let action = match &state.waiting_for {
            WaitingFor::Priority { .. } => {
                if state.turn_number > turn
                    && state.active_player == P0
                    && state.phase == Phase::PreCombatMain
                    && state.stack.is_empty()
                {
                    return;
                }
                GameAction::PassPriority
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: false }
            }
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            other => panic!("not expected: {other:?}"),
        };
        runner.act(action).expect("the game goes on");
    }
    panic!("the next main phase of P0 isn't reached");
}

/// P0 casts Fable of the Mirror-Breaker and has it on the battlefield as Reflection of Kiki-Jiki
/// two turns of P0 later: "III — Exile this Saga, then return it to the battlefield transformed
/// under your control."
fn play_fable(runner: &mut GameRunner, fable: ObjectId, load_as_saga: bool) {
    cast(runner, fable, &[]);
    assert_eq!(
        runner.state().objects[&fable].name,
        "Fable of the Mirror-Breaker"
    );
    if load_as_saga {
        *runner = GameRunner::from_state(load(runner.state()));
    }
    play_to_next_main_of_p0(runner);
    play_to_next_main_of_p0(runner);
    assert_eq!(zone(runner, fable), Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&fable].name,
        "Reflection of Kiki-Jiki"
    );
    assert!(!tapped(runner, fable));
}

/// P0's first Reflection is locked by P1's Spider-Woman, and P0 returns it to the hand and plays
/// the card again. Returns whether the first Reflection was still locked when it left, and
/// whether the second one stays tapped in P0's untap step after its ability was used once.
fn fable_twice(load_at: LoadAt) -> (bool, bool) {
    let (mut runner, ids) = board(&[
        (P0, "Fable of the Mirror-Breaker", Zone::Hand),
        (P0, "Unsummon", Zone::Hand),
        (P1, "Spider-Woman, Secret Agent", Zone::Hand),
    ]);
    let [fable, unsummon, spider_woman] = ids[..] else {
        panic!("three cards");
    };
    let load_here = |runner: &mut GameRunner, here: LoadAt| {
        if load_at == here {
            *runner = GameRunner::from_state(load(runner.state()));
        }
    };
    play_fable(&mut runner, fable, false);

    spider_woman_of_p1(&mut runner, spider_woman, fable);
    load_here(&mut runner, LoadAt::FirstReflectionLocked);
    let first_locked = count(&runner, fable, is_lock) == (1, 1);

    cast(&mut runner, unsummon, &[fable]);
    assert_eq!(zone(&runner, fable), Zone::Hand);
    load_here(&mut runner, LoadAt::FableInHand);

    play_fable(&mut runner, fable, load_at == LoadAt::SagaOnBattlefield);
    assert_eq!(zone(&runner, spider_woman), Zone::Battlefield);
    load_here(&mut runner, LoadAt::SecondReflectionEntered);

    // "{1}, {T}: Create a token that's a copy of another target nonlegendary creature you
    // control, except it has haste. Sacrifice it at the beginning of the next end step."
    play_to_next_main_of_p0(&mut runner);
    let goblins = |runner: &GameRunner| -> Vec<ObjectId> {
        let state = runner.state();
        state
            .battlefield
            .iter()
            .copied()
            .filter(|id| state.objects[id].name == "Goblin Shaman Token")
            .collect()
    };
    let before = goblins(&runner);
    assert_eq!(before.len(), 2, "one from each chapter I");
    fund(&mut runner);
    runner.activate(fable, 0).target_object(before[0]).resolve();
    settle(&mut runner);
    assert_eq!(goblins(&runner).len(), 3, "{load_at:?}");
    assert!(tapped(&runner, fable));

    play_to_next_main_of_p0(&mut runner);
    assert_eq!(zone(&runner, fable), Zone::Battlefield);
    assert_eq!(zone(&runner, spider_woman), Zone::Battlefield);
    (first_locked, tapped(&runner, fable))
}

/// CR 400.7: the case of `lock_on_a_transformed_back_face_ends_with_its_object` with a single copy
/// of a much played card. The second Reflection of Kiki-Jiki isn't the creature that Spider-Woman
/// tapped, so it untaps although P1 still controls her, with a load at any point and without one.
/// The first Reflection stays locked over a load.
#[test]
fn second_fable_returns_without_the_lock_of_the_first() {
    for load_at in [
        LoadAt::Never,
        LoadAt::FirstReflectionLocked,
        LoadAt::FableInHand,
        LoadAt::SagaOnBattlefield,
        LoadAt::SecondReflectionEntered,
    ] {
        assert_eq!(
            fable_twice(load_at),
            (true, false),
            "{load_at:?}: (first Reflection locked, second Reflection stays tapped)"
        );
    }
}

/// CR 611.2b + CR 709.5: a Room that Opalescence makes a creature and Spider-Woman locks stays
/// tapped through its controller's next untap step after loads, and both halves remain: Unholy
/// Annex's end step trigger resolves, and Ritual Chamber still unlocks and creates its Demon.
#[test]
fn room_creature_locked_by_spider_woman_keeps_its_lock_and_halves() {
    let (mut runner, ids) = board(&[
        (P0, "Unholy Annex", Zone::Hand),
        (P0, "Opalescence", Zone::Battlefield),
        (P1, "Spider-Woman, Secret Agent", Zone::Hand),
    ]);
    let [room, _, spider_woman] = ids[..] else {
        panic!("three cards");
    };
    fund(&mut runner);
    runner.cast(room).modal_back_face(false).resolve();
    settle(&mut runner);

    // Spider-Woman has flash: P1 casts her in P0's main phase.
    runner.act(GameAction::PassPriority).expect("P0 passes");
    for color in [ManaType::White, ManaType::Blue] {
        for _ in 0..4 {
            runner
                .state_mut()
                .add_mana_to_pool(P1, ManaUnit::new(color, ObjectId(0), false, vec![]))
                .expect("the mana is added");
        }
    }
    runner.cast(spider_woman).target_object(room).resolve();
    settle(&mut runner);
    assert!(tapped(&runner, room));
    assert_eq!(count(&runner, room, is_lock), (1, 1));

    let demons = |game: &GameRunner| -> usize {
        let state = game.state();
        state
            .battlefield
            .iter()
            .filter(|id| {
                let types = &state.objects[id].card_types;
                types.subtypes.iter().any(|subtype| subtype == "Demon")
            })
            .count()
    };

    for (loads, mut game) in with_loads(&runner) {
        assert_eq!(count(&game, room, is_lock), (1, 1), "{loads} loads");
        // Turns go on by passing priority. `advance_to_upkeep`, called inside an end step, would
        // run that step's triggers a second time.
        play_to_next_main_of_p0(&mut game);
        assert!(tapped(&game, room), "{loads} loads");

        // Unholy Annex's half still triggers, once, in P0's end step (CR 603.2c): P0 drew a card
        // and lost 2 life. The second card is the draw of this turn (CR 504.1).
        assert_eq!(game.state().players[0].hand.len(), 2, "{loads} loads");
        assert_eq!(game.state().players[0].life, 18, "{loads} loads");

        // Ritual Chamber's half still unlocks and creates its Demon.
        assert_eq!(demons(&game), 0, "{loads} loads");
        fund(&mut game);
        game.act(GameAction::UnlockRoomDoor {
            object_id: room,
            door: RoomDoor::Right,
        })
        .expect("Ritual Chamber unlocks");
        settle(&mut game);
        assert_eq!(demons(&game), 1, "{loads} loads");
    }
}
