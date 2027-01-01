//! What an opponent can learn from the list on a spellbook instruction.
//!
//! Spellbooks are digital-only and have no Comprehensive Rules entry. A list names
//! the card it is printed on, so wherever a view hides the card (CR 400.2, CR 406.3,
//! CR 708.5) it hides the list too.
//!
//! Cards (verbatim Oracle text):
//!
//! * Arms Scavenger — "At the beginning of your upkeep, draft a card from Arms
//!   Scavenger's spellbook, then exile it. Until end of turn, you may play that
//!   card.\nEquip abilities you activate cost {1} less to activate."
//! * Adaptive Armorer — "Vigilance\nWhen this creature enters, draft a card from
//!   Adaptive Armorer's spellbook and put it onto the battlefield. When an Equipment
//!   enters this way, attach it to target creature you control."
//! * Soul Summons — "Manifest the top card of your library."
//! * Kayla's Music Box — "{W}, {T}: Look at the top card of your library, then exile
//!   it face down. (You may look at it any time.)\n{T}: Until end of turn, you may
//!   play cards you own exiled with Kayla's Music Box."
//! * Gemrazer — "Mutate {1}{G}{G}\nReach, trample\nWhenever this creature mutates,
//!   destroy target artifact or enchantment an opponent controls."
//! * Mirror Image — "You may have this creature enter as a copy of any creature you
//!   control."
//! * Cyber Conversion — "Turn target creature face down. It's a 2/2 Cyberman artifact
//!   creature."
//! * Stifle — "Counter target activated or triggered ability."
//! * Unsummon — "Return target creature to its owner's hand."
//! * Griptide — "Put target creature on top of its owner's library."

use engine::game::merge::MergeSide;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::game_state::{CastingVariant, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::Value;

use crate::support::shared_card_db;

const SPECTATOR: PlayerId = PlayerId(u8::MAX);

/// Creatures with a spellbook, and one without.
const SECRETS: [&str; 4] = [
    "Grizzly Bears",
    "Arms Scavenger",
    "Adaptive Armorer",
    "Oyaminartok, Polar Werebear",
];

/// P0's first main phase with `cards` and mana for them. A card for the library is its top card.
fn game(cards: &[(&str, Zone)]) -> (GameRunner, Vec<ObjectId>) {
    let db = shared_card_db().expect("these tests require the integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        for _ in 0..8 {
            scenario.add_real_card(player, "Island", Zone::Library, db);
        }
    }
    let mana = [ManaType::White, ManaType::Blue, ManaType::Green]
        .into_iter()
        .flat_map(|kind| std::iter::repeat_n(kind, 8))
        .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect();
    scenario.with_mana_pool(P0, mana);
    let ids: Vec<ObjectId> = cards
        .iter()
        .map(|(name, zone)| scenario.add_real_card(P0, name, *zone, db))
        .collect();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    let library = &mut runner.state_mut().players[0].library;
    for (id, (_, zone)) in ids.iter().zip(cards) {
        if *zone == Zone::Library {
            library.retain(|card| card != id);
            library.insert(0, *id);
        }
    }
    (runner, ids)
}

fn view(state: &GameState, viewer: PlayerId) -> Value {
    serde_json::to_value(filter_state_for_viewer(state, viewer)).unwrap()
}

/// The paths at which two views differ.
fn differences(left: &Value, right: &Value, path: &str, out: &mut Vec<String>) {
    match (left, right) {
        (Value::Object(a), Value::Object(b)) => {
            for key in a.keys().chain(b.keys().filter(|key| !a.contains_key(*key))) {
                let (a, b) = (a.get(key), b.get(key));
                differences(
                    a.unwrap_or(&Value::Null),
                    b.unwrap_or(&Value::Null),
                    &format!("{path}.{key}"),
                    out,
                );
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (index, (a, b)) in a.iter().zip(b).enumerate() {
                differences(a, b, &format!("{path}[{index}]"), out);
            }
        }
        _ if left != right => out.push(format!("{path}: {left} / {right}")),
        _ => {}
    }
}

/// The places in `value` that hold a spellbook list.
fn lists(value: &Value) -> Vec<String> {
    fn walk(value: &Value, path: &str, out: &mut Vec<String>) {
        match value {
            Value::Object(fields) => {
                if fields.get("type").and_then(Value::as_str) == Some("DraftFromSpellbook")
                    && fields.get("book").is_some_and(|book| !book.is_null())
                {
                    out.push(path.to_string());
                }
                for (key, field) in fields {
                    walk(field, &format!("{path}.{key}"), out);
                }
            }
            Value::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    walk(item, &format!("{path}[{index}]"), out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(value, "", &mut out);
    out
}

/// Plays the same game once with each secret card and compares what the others see.
fn assert_secret_stays_secret(play: impl Fn(&str) -> GameRunner) {
    let games = SECRETS.map(|secret| (secret, play(secret)));
    for (secret, runner) in &games[1..] {
        let state = serde_json::to_value(runner.state()).unwrap();
        assert!(
            !lists(&state).is_empty(),
            "{secret} has its list in the game"
        );
        for viewer in [P1, SPECTATOR] {
            let mut found = Vec::new();
            differences(
                &view(games[0].1.state(), viewer),
                &view(runner.state(), viewer),
                "",
                &mut found,
            );
            assert!(found.is_empty(), "{secret} for {viewer:?}: {found:#?}");
        }
    }
}

#[test]
fn a_spellbook_card_in_a_hand_or_library_looks_like_any_other() {
    for zone in [Zone::Hand, Zone::Library] {
        assert_secret_stays_secret(|secret| game(&[(secret, zone)]).0);
    }
}

fn manifested(secret: &str) -> GameRunner {
    let (mut runner, ids) = game(&[(secret, Zone::Library), ("Soul Summons", Zone::Hand)]);
    runner.cast(ids[1]).resolve();
    let card = &runner.state().objects[&ids[0]];
    assert!(card.face_down && card.zone == Zone::Battlefield);
    runner
}

/// CR 708.5: only its controller may look at a manifested card.
#[test]
fn a_manifested_spellbook_card_looks_like_any_other() {
    assert_secret_stays_secret(manifested);
}

/// CR 406.3: a card exiled face down can't be examined by the other players.
#[test]
fn a_spellbook_card_exiled_face_down_looks_like_any_other() {
    assert_secret_stays_secret(|secret| {
        let (mut runner, ids) = game(&[
            (secret, Zone::Library),
            ("Kayla's Music Box", Zone::Battlefield),
        ]);
        runner.activate(ids[1], 0).resolve();
        let card = &runner.state().objects[&ids[0]];
        assert!(card.face_down && card.zone == Zone::Exile);
        runner
    });
}

fn mutate_over(runner: &mut GameRunner, gemrazer: ObjectId, target: ObjectId) {
    runner
        .cast(gemrazer)
        .casting_variant(CastingVariant::Mutate)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(target)
        .commit();
    runner.advance_until_stack_empty();
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Top,
        })
        .unwrap();
    // CR 500.2: the merge settled the spell, so these passes end the main phase.
    runner.act(GameAction::PassPriority).unwrap();
    runner.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().objects[&target].name, "Gemrazer");
}

/// CR 702.140e: the pile has the abilities of a face-up card under it, so everyone sees them.
#[test]
fn a_pile_shows_the_list_of_a_face_up_card_under_it() {
    let (mut runner, ids) = game(&[
        ("Oyaminartok, Polar Werebear", Zone::Battlefield),
        ("Gemrazer", Zone::Hand),
    ]);
    mutate_over(&mut runner, ids[1], ids[0]);
    let opponent = filter_state_for_viewer(runner.state(), P1);
    let abilities = serde_json::to_value(&opponent.objects[&ids[0]].abilities).unwrap();
    assert_eq!(lists(&abilities).len(), 1);
}

/// CR 113.7a: the trigger waits on the stack while its source goes where others can't see it.
#[test]
fn a_waiting_trigger_shows_no_list_once_its_source_is_hidden() {
    for (response, zone) in [("Unsummon", Zone::Hand), ("Griptide", Zone::Library)] {
        let (mut runner, ids) = game(&[("Adaptive Armorer", Zone::Hand), (response, Zone::Hand)]);
        runner.cast(ids[0]).commit();
        runner.pass_both_players();
        assert_eq!(runner.state().stack.len(), 1);
        assert!(
            !lists(&view(runner.state(), P1)).is_empty(),
            "a public source"
        );

        runner.cast(ids[1]).target_object(ids[0]).commit();
        runner.pass_both_players();
        assert_eq!(runner.state().objects[&ids[0]].zone, zone, "{response}");
        let waiting = serde_json::to_value(runner.state().stack.back().unwrap()).unwrap();
        assert!(
            !lists(&waiting).is_empty(),
            "{response}: the game keeps the list"
        );
        for viewer in [P1, SPECTATOR] {
            let found = lists(&view(runner.state(), viewer));
            assert!(found.is_empty(), "{response} for {viewer:?}: {found:#?}");
        }
    }
}

/// CR 708.5: the same when the source is turned face down. Its upkeep trigger waits, so no record
/// of an entry this turn names it.
#[test]
fn a_waiting_trigger_shows_no_list_once_its_source_is_face_down() {
    let db = shared_card_db().expect("these tests require the integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    let arms = scenario.add_real_card(P0, "Arms Scavenger", Zone::Battlefield, db);
    let conversion = scenario.add_real_card(P1, "Cyber Conversion", Zone::Hand, db);
    let stifle = scenario.add_real_card(P1, "Stifle", Zone::Hand, db);
    for player in [P0, P1] {
        for _ in 0..8 {
            scenario.add_real_card(player, "Island", Zone::Library, db);
        }
        for _ in 0..3 {
            scenario.add_real_card(player, "Island", Zone::Battlefield, db);
        }
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    // The permanents came in on an earlier turn.
    runner.state_mut().zone_changes_this_turn.clear();
    runner.advance_to_upkeep();
    assert_eq!(runner.state().stack.len(), 1);
    assert!(
        !lists(&view(runner.state(), P1)).is_empty(),
        "a public source"
    );

    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(conversion).target_object(arms).commit();
    runner.pass_both_players();
    assert!(runner.state().objects[&arms].face_down);
    assert_eq!(runner.state().stack.len(), 1);
    // The game also remembers a trigger that was countered.
    let mut countered = GameRunner::from_state(runner.state().clone());
    let trigger = countered.state().stack.back().unwrap().id;
    countered.act(GameAction::PassPriority).unwrap();
    countered.cast(stifle).target_object(trigger).commit();
    countered.pass_both_players();
    assert!(countered.state().stack.is_empty());
    for state in [runner.state(), countered.state()] {
        for viewer in [P1, SPECTATOR] {
            let found = lists(&view(state, viewer));
            assert!(found.is_empty(), "{viewer:?}: {found:#?}");
        }
    }
    runner.pass_both_players();
    let WaitingFor::SpellbookDraft { options, .. } = &runner.state().waiting_for else {
        panic!("the trigger drafts: {:?}", runner.state().waiting_for);
    };
    let book = &db
        .get_face_by_name("Arms Scavenger")
        .unwrap()
        .metadata
        .spellbook;
    assert!(options.iter().all(|card| book.contains(card)));
}

/// CR 707.2 + CR 708.5: a copy effect stays on a permanent that is turned face down.
#[test]
fn a_copy_turned_face_down_shows_no_list_in_its_copy_effect() {
    let (mut runner, ids) = game(&[
        ("Arms Scavenger", Zone::Battlefield),
        ("Mirror Image", Zone::Hand),
        ("Cyber Conversion", Zone::Hand),
        ("Cyber Conversion", Zone::Hand),
    ]);
    runner
        .cast(ids[1])
        .replacement_choice(0)
        .copy_target(ids[0])
        .resolve();
    assert_eq!(runner.state().objects[&ids[1]].name, "Arms Scavenger");
    for (spell, target) in [(ids[2], ids[0]), (ids[3], ids[1])] {
        runner.cast(spell).target_object(target).resolve();
        assert!(runner.state().objects[&target].face_down);
    }
    let effects = |state: &GameState| {
        lists(&serde_json::to_value(&state.transient_continuous_effects).unwrap())
    };
    assert!(
        !effects(runner.state()).is_empty(),
        "the game keeps the list"
    );
    for viewer in [P1, SPECTATOR] {
        let view = filter_state_for_viewer(runner.state(), viewer);
        assert!(effects(&view).is_empty());
        for id in &ids[..2] {
            let permanent = serde_json::to_value(&view.objects[id]).unwrap();
            assert!(lists(&permanent).is_empty());
        }
    }
}
