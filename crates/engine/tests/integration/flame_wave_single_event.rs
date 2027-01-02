//! One damage event for a target player or planeswalker and each creature on that side.
//!
//! Flame Wave: "Flame Wave deals 4 damage to target player or planeswalker and each creature
//! that player or that planeswalker's controller controls."
//!
//! CR 608.2f: the target and those creatures are dealt damage simultaneously, so a planeswalker
//! that is also a creature is dealt it once (CR 120.3c + CR 120.3e). CR 115.10a: the creatures
//! are not targets. CR 608.2b: with its only target illegal, the spell deals nothing.
//!
//! Revert-to-red: deal the creatures' damage in a second instruction, and Chandra Nalaar as an
//! artifact creature is dealt 8 and dies.

use crate::support::shared_card_db;
use engine::database::{CardDatabase, ComboTable};
use engine::game::ability_utils::declared_targets_in_chain;
use engine::game::deck_loading::{DeckList, PlayerDeckList};
use engine::game::effects::search_library::is_zone_choice;
use engine::game::engine::apply;
use engine::game::object_reads::Reader;
use engine::game::replay::{reconstruct_initial_state, ReplayError, ReplayPlayer};
use engine::game::scenario::{CastOutcome, GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::{DebugAction, GameAction, MulliganChoice};
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    AutoPassMode, AutoPassRequest, CastPaymentMode, GameState, TurnBoundary, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
use engine::types::match_config::MatchConfig;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replay::{
    ReplayHeader, ReplayLog, REPLAY_FORMAT_VERSION, SOLVED_TRIGGER_FORMAT_VERSION,
    STACK_EXIT_EXILE_FORMAT_VERSION, TARGET_SWEEP_DAMAGE_FORMAT_VERSION,
};
use engine::types::zones::Zone;
use std::sync::Arc;

const P2: PlayerId = PlayerId(2);
const FLAME_WAVE: &str = "Flame Wave deals 4 damage to target player or planeswalker and each creature that player or that planeswalker's controller controls.";
const BONFIRE: &str = "Bonfire of the Damned deals X damage to target player or planeswalker and each creature that player or that planeswalker's controller controls.\nMiracle {X}{R} (You may cast this card for its miracle cost when you draw it if it's the first card you drew this turn.)";
const BOLD_PYROMANCER: &str = "[+1]: Add {R}{R}. Chandra deals 2 damage to target player.\n[−3]: Chandra deals 3 damage to target creature or planeswalker.\n[−7]: Chandra deals 10 damage to target player and each creature and planeswalker they control.";
const CHANDRAS_FLAME_WAVE: &str = "Chandra's Flame Wave deals 2 damage to target player and each creature that player controls. Search your library and/or graveyard for a card named Chandra, Flame's Fury, reveal it, and put it into your hand. If you search your library this way, shuffle.";

fn mana(color: ManaType, count: usize) -> Vec<ManaUnit> {
    vec![ManaUnit::new(color, ObjectId(0), false, vec![]); count]
}

/// Three players in P0's precombat main phase, with `oracle` as a sorcery in P0's hand and
/// `red` red mana to spend.
fn setup(name: &str, cost: &str, oracle: &str, red: usize) -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, false, oracle)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id();
    scenario.with_mana_pool(P0, mana(ManaType::Red, red));
    (scenario, spell)
}

fn flame_wave(red: usize) -> (GameScenario, ObjectId) {
    setup("Flame Wave", "{3}{R}{R}{R}{R}", FLAME_WAVE, red)
}

fn loyalty(state: &GameState, walker: ObjectId) -> Option<u32> {
    state.objects[&walker].loyalty(Reader::Outside)
}

/// `source` dealt exactly `expected`, all of it in one damage event.
fn assert_one_event(events: &[GameEvent], source: ObjectId, expected: &[(TargetRef, u32)]) {
    let (hits, batches): (Vec<_>, Vec<_>) = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                damage_batch_id,
                ..
            } if *source_id == source => Some(((target.clone(), *amount), *damage_batch_id.get())),
            _ => None,
        })
        .unzip();
    assert_eq!(hits.len(), expected.len(), "damage dealt: {hits:?}");
    for hit in expected {
        assert!(hits.contains(hit), "{hit:?} is missing from {hits:?}");
    }
    assert!(
        batches[0].is_some() && batches.iter().all(|batch| *batch == batches[0]),
        "one damage event, got batches {batches:?} for {hits:?}"
    );
}

fn assert_no_damage_from(outcome: &CastOutcome, source: ObjectId) {
    assert!(!outcome.events().iter().any(
        |event| matches!(event, GameEvent::DamageDealt { source_id, .. } if *source_id == source)
    ));
}

/// CR 608.2f + CR 115.10a: at a player, that player and their creatures share one event, hexproof ones included.
#[test]
fn player_and_their_creatures_are_dealt_one_event() {
    let db = shared_card_db().expect("integration card fixture");
    let (mut scenario, spell) = flame_wave(7);
    let [own, hit, other] = [P0, P1, P2].map(|p| scenario.add_vanilla(p, 2, 5));
    let walkers =
        [P0, P1, P2].map(|p| scenario.add_real_card(p, "Chandra Nalaar", Zone::Battlefield, db));
    let hexproof = scenario.add_real_card(P1, "Troll Ascetic", Zone::Battlefield, db);
    let protected = scenario.add_real_card(P1, "Silver Knight", Zone::Battlefield, db);
    let outcome = scenario.build().cast(spell).target_player(P1).resolve();

    assert_one_event(
        outcome.events(),
        spell,
        &[
            (TargetRef::Player(P1), 4),
            (TargetRef::Object(hit), 4),
            (TargetRef::Object(hexproof), 4),
        ],
    );
    outcome.assert_life_delta(P1, -4);
    assert_eq!(outcome.damage_marked(hit), 4);
    outcome.assert_zone(&[hexproof], Zone::Graveyard);
    // CR 702.16e: protection from red prevents the red spell's damage.
    outcome.assert_zone(&[protected], Zone::Battlefield);
    assert_eq!(outcome.damage_marked(protected), 0);
    for player in [P0, P2] {
        outcome.assert_life_delta(player, 0);
    }
    for creature in [own, other] {
        assert_eq!(outcome.damage_marked(creature), 0);
    }
    for walker in walkers {
        assert_eq!(loyalty(outcome.state(), walker), Some(6));
    }
}

/// CR 109.4: at a planeswalker, its controller's creatures are hit and its controller is not.
#[test]
fn planeswalker_and_its_controllers_creatures_are_dealt_one_event() {
    let db = shared_card_db().expect("integration card fixture");
    let (mut scenario, spell) = flame_wave(7);
    let [own, other, hit] = [P0, P1, P2].map(|p| scenario.add_vanilla(p, 2, 5));
    let chandra = scenario.add_real_card(P2, "Chandra Nalaar", Zone::Battlefield, db);
    let jace = scenario.add_real_card(P2, "Jace Beleren", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let jace_loyalty = loyalty(runner.state(), jace);
    let outcome = runner.cast(spell).target_object(chandra).resolve();

    assert_one_event(
        outcome.events(),
        spell,
        &[(TargetRef::Object(chandra), 4), (TargetRef::Object(hit), 4)],
    );
    assert_eq!(loyalty(outcome.state(), chandra), Some(2));
    assert_eq!(loyalty(outcome.state(), jace), jace_loyalty);
    assert_eq!(outcome.damage_marked(hit), 4);
    for player in [P0, P1, P2] {
        outcome.assert_life_delta(player, 0);
    }
    for creature in [own, other] {
        assert_eq!(outcome.damage_marked(creature), 0);
    }
}

/// CR 608.2h: the planeswalker's controller is read on resolution, so its new controller's creatures are hit.
#[test]
fn planeswalkers_new_controller_supplies_the_creatures() {
    let db = shared_card_db().expect("integration card fixture");
    let (mut scenario, spell) = flame_wave(7);
    let [own, former, current] = [P0, P1, P2].map(|p| scenario.add_vanilla(p, 2, 5));
    let chandra = scenario.add_real_card(P1, "Chandra Nalaar", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let mut commit = runner.cast(spell).target_object(chandra).commit();
    let object = commit.state_mut().objects.get_mut(&chandra).unwrap();
    object.base_controller = Some(P2);
    object.controller = P2;
    let outcome = commit.resolve();

    assert_one_event(
        outcome.events(),
        spell,
        &[
            (TargetRef::Object(chandra), 4),
            (TargetRef::Object(current), 4),
        ],
    );
    assert_eq!(outcome.damage_marked(own), 0);
    assert_eq!(outcome.damage_marked(former), 0);
}

/// CR 120.3c + CR 120.3e: a planeswalker that is also a creature is dealt 4 once: 4 loyalty lost and 4 damage marked.
#[test]
fn creature_planeswalker_is_dealt_damage_once() {
    let db = shared_card_db().expect("integration card fixture");
    let (mut scenario, spell) = flame_wave(8);
    let coating = scenario.add_real_card(P0, "Liquimetal Coating", Zone::Battlefield, db);
    let karn = scenario.add_real_card(P0, "Karn, Silver Golem", Zone::Battlefield, db);
    let chandra = scenario.add_real_card(P1, "Chandra Nalaar", Zone::Battlefield, db);
    let creature = scenario.add_vanilla(P1, 2, 5);
    let mut runner = scenario.build();
    runner.activate(coating, 0).target_object(chandra).resolve();
    runner.activate(karn, 0).target_object(chandra).resolve();

    // CR 205.1b: "artifact creature" keeps her planeswalker type.
    let types = &runner.state().objects[&chandra].card_types.core_types;
    assert!(types.contains(&CoreType::Creature) && types.contains(&CoreType::Planeswalker));
    assert_eq!(loyalty(runner.state(), chandra), Some(6));

    let outcome = runner.cast(spell).target_object(chandra).resolve();

    outcome.assert_zone(&[chandra], Zone::Battlefield);
    outcome.assert_power_toughness(chandra, 5, 5);
    assert_eq!(loyalty(outcome.state(), chandra), Some(2));
    assert_eq!(outcome.damage_marked(chandra), 4);
    assert_eq!(outcome.damage_marked(creature), 4);
    outcome.assert_life_delta(P1, 0);
}

/// CR 608.2b: Boomerang returns the target planeswalker, so Flame Wave deals nothing to its controller's creatures.
#[test]
fn illegal_planeswalker_target_stops_all_the_damage() {
    let db = shared_card_db().expect("integration card fixture");
    for leaves in [false, true] {
        let (mut scenario, spell) = flame_wave(7);
        let chandra = scenario.add_real_card(P1, "Chandra Nalaar", Zone::Battlefield, db);
        let creature = scenario.add_vanilla(P1, 2, 5);
        let boomerang = scenario.add_real_card(P1, "Boomerang", Zone::Hand, db);
        scenario.with_mana_pool(P1, mana(ManaType::Blue, 2));
        let mut runner = scenario.build();
        let mut commit = runner.cast(spell).target_object(chandra).commit();
        let outcome = if leaves {
            commit
                .act(GameAction::PassPriority)
                .expect("P0 passes so P1 can respond");
            commit.cast(boomerang).target_object(chandra).resolve()
        } else {
            commit.resolve()
        };

        outcome.assert_zone(&[spell], Zone::Graveyard);
        outcome.assert_life_delta(P1, 0);
        if leaves {
            outcome.assert_zone(&[chandra], Zone::Hand);
            assert_no_damage_from(&outcome, spell);
            assert_eq!(outcome.damage_marked(creature), 0);
        } else {
            assert_eq!(loyalty(outcome.state(), chandra), Some(2));
            assert_eq!(outcome.damage_marked(creature), 4);
        }
    }
}

/// Bonfire of the Damned ruling: preventing damage to the player does not change the damage dealt to each creature.
#[test]
fn preventing_the_players_damage_leaves_the_creatures_damage() {
    let db = shared_card_db().expect("integration card fixture");
    let (mut scenario, spell) = flame_wave(7);
    // "If a source would deal damage to you, prevent 1 of that damage."
    scenario.add_real_card(P1, "Urza's Armor", Zone::Battlefield, db);
    let creatures = [5, 6].map(|toughness| scenario.add_vanilla(P1, 2, toughness));
    let outcome = scenario.build().cast(spell).target_player(P1).resolve();

    outcome.assert_life_delta(P1, -3);
    for creature in creatures {
        assert_eq!(outcome.damage_marked(creature), 4);
    }
}

/// Bonfire of the Damned: the X chosen for {X}{X}{R} is dealt to the player and to each of their creatures.
#[test]
fn bonfire_of_the_damned_deals_its_x_to_each() {
    let (mut scenario, spell) = setup("Bonfire of the Damned", "{X}{X}{R}", BONFIRE, 5);
    let [own, hit, other] = [P0, P1, P2].map(|p| scenario.add_vanilla(p, 2, 5));
    let outcome = scenario
        .build()
        .cast(spell)
        .x(2)
        .target_player(P1)
        .resolve();

    outcome.assert_life_delta(P1, -2);
    assert_eq!(outcome.damage_marked(hit), 2);
    assert_eq!(outcome.mana_pool_total(P0), 0);
    for player in [P0, P2] {
        outcome.assert_life_delta(player, 0);
    }
    for creature in [own, other] {
        assert_eq!(outcome.damage_marked(creature), 0);
    }
}

/// Chandra, Bold Pyromancer: "Chandra deals 10 damage to target player and each creature and planeswalker they control."
#[test]
fn bold_pyromancer_hits_the_player_their_creatures_and_their_planeswalkers() {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let pyromancer = scenario
        .add_planeswalker_from_oracle(
            P0,
            "Chandra, Bold Pyromancer",
            "Chandra",
            8,
            BOLD_PYROMANCER,
        )
        .id();
    let [own, hit, other] = [P0, P1, P2].map(|p| scenario.add_vanilla(p, 2, 11));
    let [own_walker, hit_walker, other_walker] =
        [P0, P1, P2].map(|p| scenario.add_real_card(p, "Chandra Nalaar", Zone::Battlefield, db));
    let outcome = scenario
        .build()
        .activate(pyromancer, 2)
        .target_player(P1)
        .resolve();

    assert_one_event(
        outcome.events(),
        pyromancer,
        &[
            (TargetRef::Player(P1), 10),
            (TargetRef::Object(hit), 10),
            (TargetRef::Object(hit_walker), 10),
        ],
    );
    outcome.assert_life_delta(P1, -10);
    assert_eq!(outcome.damage_marked(hit), 10);
    outcome.assert_zone(&[hit_walker], Zone::Graveyard);
    for player in [P0, P2] {
        outcome.assert_life_delta(player, 0);
    }
    for creature in [own, other] {
        assert_eq!(outcome.damage_marked(creature), 0);
    }
    for walker in [own_walker, other_walker] {
        assert_eq!(loyalty(outcome.state(), walker), Some(6));
    }
    assert_eq!(loyalty(outcome.state(), pyromancer), Some(1));
}

/// Chandra's Flame Wave: the search after the damage still happens.
#[test]
fn chandras_flame_wave_deals_one_event_then_searches() {
    let (mut scenario, spell) = setup("Chandra's Flame Wave", "{3}{R}{R}", CHANDRAS_FLAME_WAVE, 5);
    let [own, hit, other] = [P0, P1, P2].map(|p| scenario.add_vanilla(p, 2, 5));
    scenario.with_library_top(P0, &["Mountain", "Mountain"]);
    let fury = scenario.add_card_to_library_top(P0, "Chandra, Flame's Fury");
    let mut runner = scenario.build();
    let outcome = runner.cast(spell).target_player(P1).resolve();

    assert_one_event(
        outcome.events(),
        spell,
        &[(TargetRef::Player(P1), 2), (TargetRef::Object(hit), 2)],
    );
    outcome.assert_life_delta(P1, -2);
    assert_eq!(outcome.damage_marked(hit), 2);
    for creature in [own, other] {
        assert_eq!(outcome.damage_marked(creature), 0);
    }

    if is_zone_choice(&runner.state().waiting_for) {
        runner
            .act(GameAction::ChooseBranch { index: 0 })
            .expect("search both zones");
    }
    let WaitingFor::SearchChoice { cards, .. } = &runner.state().waiting_for else {
        panic!("expected the search, got {:?}", runner.state().waiting_for);
    };
    assert!(cards.contains(&fury));
    runner
        .act(GameAction::SelectCards { cards: vec![fury] })
        .expect("find Chandra, Flame's Fury");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&fury].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
}

/// CR 715.2b + CR 715.3a: three spells let Urabrask transform into The Great Work, whose first
/// chapter targets one of two opponents and deals its damage to that player and their creatures as
/// one event.
#[test]
fn the_great_works_first_chapter_deals_one_event() {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let urabrask = scenario.add_real_card(P0, "Urabrask", Zone::Battlefield, db);
    let bolts = [(); 3].map(|()| scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db));
    let [own, other, hit] = [P0, P1, P2].map(|p| scenario.add_vanilla(p, 2, 5));
    scenario.with_mana_pool(P0, mana(ManaType::Red, 4));
    let mut runner = scenario.build();

    for bolt in bolts {
        let cast = cast_action(runner.state(), bolt);
        runner.act(cast).expect("cast Lightning Bolt");
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .expect("aim Lightning Bolt");
        resolve_aiming_triggers_at(&mut runner, P1);
    }
    assert_eq!(runner.state().players[1].life, 8);

    runner
        .act(GameAction::ActivateAbility {
            source_id: urabrask,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("transform Urabrask");
    let events = resolve_aiming_triggers_at(&mut runner, P2);

    let state = runner.state();
    assert_eq!(state.objects[&urabrask].name, "The Great Work");
    assert_eq!(state.objects[&urabrask].zone, Zone::Battlefield);
    assert_one_event(
        &events,
        urabrask,
        &[(TargetRef::Player(P2), 3), (TargetRef::Object(hit), 3)],
    );
    assert_eq!([state.players[1].life, state.players[2].life], [8, 17]);
    for creature in [own, other] {
        assert_eq!(state.objects[&creature].damage_marked(Reader::Outside), 0);
    }
}

/// Resolves the stack, choosing `player` for each trigger with a target, and returns the events.
fn resolve_aiming_triggers_at(runner: &mut GameRunner, player: PlayerId) -> Vec<GameEvent> {
    let mut events = Vec::new();
    loop {
        let action = match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Player(player)),
            },
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return events,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt: {other:?}"),
        };
        events.extend(runner.act(action).expect("a legal action").events);
    }
}

/// CR 608.2b: with its player illegal, Chandra's Flame Wave deals no damage and searches for nothing.
#[test]
fn chandras_flame_wave_with_an_illegal_player_does_nothing() {
    let db = shared_card_db().expect("integration card fixture");
    let (mut scenario, spell) = setup("Chandra's Flame Wave", "{3}{R}{R}", CHANDRAS_FLAME_WAVE, 5);
    let creature = scenario.add_vanilla(P1, 2, 5);
    let fury = scenario.add_card_to_library_top(P0, "Chandra, Flame's Fury");
    let gilded_light = scenario.add_real_card(P1, "Gilded Light", Zone::Hand, db);
    scenario.with_mana_pool(P1, mana(ManaType::White, 2));
    let mut runner = scenario.build();
    let mut commit = runner.cast(spell).target_player(P1).commit();
    let ability = commit.state().stack[0]
        .ability()
        .expect("the spell on the stack");
    assert_eq!(declared_targets_in_chain(ability), [TargetRef::Player(P1)]);
    commit
        .act(GameAction::PassPriority)
        .expect("P0 passes so P1 can respond");
    let outcome = commit.cast(gilded_light).resolve();

    outcome.assert_zone(&[spell, gilded_light], Zone::Graveyard);
    assert_no_damage_from(&outcome, spell);
    outcome.assert_life_delta(P1, 0);
    assert_eq!(outcome.damage_marked(creature), 0);
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    outcome.assert_zone(&[fury], Zone::Library);
}

/// CR 608.2f: earlier formats dealt Flame Wave's damage in two events, which killed Chandra as an
/// artifact creature. A recording from one is refused where Flame Wave goes onto the stack, even
/// if automatic passes resolve it in the same step.
#[test]
fn older_recordings_are_refused_when_flame_wave_goes_onto_the_stack() {
    for auto_pass in [false, true] {
        assert_older_recordings_are_refused(auto_pass);
    }
}

fn header(initial: &GameState) -> ReplayHeader {
    ReplayHeader {
        format_config: initial.format_config.clone(),
        match_config: initial.match_config,
        player_count: initial.players.len() as u8,
        first_player: Some(0),
        seed: initial.rng_seed,
        deck_data: None,
        accepted_registrations: None,
    }
}

/// Records `first`, then what `next` answers to each state, until it answers nothing. Also returns
/// the index of the action that gave the first priority with a spell on the stack.
fn record(
    runner: &mut GameRunner,
    first: GameAction,
    mut next: impl FnMut(&GameState) -> Option<GameAction>,
) -> (ReplayLog, u32) {
    let initial = runner.state();
    let mut log = ReplayLog::new(header(initial));
    let mut cast_at = None;
    let mut action = first;
    loop {
        let actor = runner
            .state()
            .waiting_for
            .acting_player()
            .expect("a recorded actor");
        let result = runner.act(action.clone()).expect("a legal recorded action");
        log.push_action_with_events(actor, action, &result.events);
        if cast_at.is_none() && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            cast_at = Some(log.actions.len() as u32 - 1);
        }
        match next(runner.state()) {
            Some(answer) => action = answer,
            None => return (log, cast_at.expect("the spell went onto the stack")),
        }
    }
}

fn cast_action(state: &GameState, spell: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id: spell,
        card_id: state.objects[&spell].card_id,
        targets: Vec::new(),
        payment_mode: CastPaymentMode::Auto,
    }
}

fn assert_older_recordings_are_refused(auto_pass: bool) {
    let db = shared_card_db().expect("integration card fixture");
    let (mut scenario, spell) = flame_wave(8);
    let coating = scenario.add_real_card(P0, "Liquimetal Coating", Zone::Battlefield, db);
    let karn = scenario.add_real_card(P0, "Karn, Silver Golem", Zone::Battlefield, db);
    let chandra = scenario.add_real_card(P1, "Chandra Nalaar", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.activate(coating, 0).target_object(chandra).resolve();
    runner.activate(karn, 0).target_object(chandra).resolve();

    if auto_pass {
        for player in [P0, P1, P2] {
            runner.state_mut().auto_pass.insert(
                player,
                AutoPassMode::UntilStackEmpty {
                    initial_stack_len: 1,
                    policy: Default::default(),
                },
            );
        }
    }
    let initial = runner.state().clone();
    let (log, cast_at) = record(
        &mut runner,
        cast_action(&initial, spell),
        |state| match &state.waiting_for {
            WaitingFor::TargetSelection { .. } => Some(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(chandra)),
            }),
            WaitingFor::Priority { .. } if !state.stack.is_empty() => {
                Some(GameAction::PassPriority)
            }
            WaitingFor::Priority { .. } => None,
            other => panic!("unexpected prompt: {other:?}"),
        },
    );
    assert_eq!(loyalty(runner.state(), chandra), Some(2));
    assert_eq!(cast_at + 1 == log.actions.len() as u32, auto_pass);

    for version in [
        SOLVED_TRIGGER_FORMAT_VERSION,
        STACK_EXIT_EXILE_FORMAT_VERSION,
        REPLAY_FORMAT_VERSION,
    ] {
        let mut log = log.clone();
        log.format_version = Some(version);
        let mut player = ReplayPlayer::from_test_checkpoint(log, initial.clone());
        if version == REPLAY_FORMAT_VERSION {
            let replayed = player.seek(player.len()).expect("a current recording");
            assert_eq!(replayed.objects[&chandra].zone, Zone::Battlefield);
            assert_eq!(loyalty(replayed, chandra), Some(2));
            continue;
        }
        player
            .seek(cast_at)
            .expect("the actions before Flame Wave replay");
        let Err(ReplayError::Desync { index, message }) = player.seek(cast_at + 1) else {
            panic!("format {version} should stop at Flame Wave");
        };
        assert_eq!(index, cast_at);
        assert!(
            message.contains(&format!("version {TARGET_SWEEP_DAMAGE_FORMAT_VERSION}")),
            "{message}"
        );
    }
}

/// Seeks to the end of `log` as if the format `version` had recorded it.
fn replay_as(
    version: u32,
    mut log: ReplayLog,
    initial: GameState,
) -> Result<GameState, ReplayError> {
    log.format_version = Some(version);
    let mut player = ReplayPlayer::from_test_checkpoint(log, initial);
    let end = player.len();
    player.seek(end).cloned()
}

/// The recording is refused for its sweep, and one from the current format replays.
fn assert_refused_for_its_sweep(log: ReplayLog, initial: GameState) {
    match replay_as(
        STACK_EXIT_EXILE_FORMAT_VERSION,
        log.clone(),
        initial.clone(),
    ) {
        Err(ReplayError::Desync { message, .. }) => assert!(
            message.contains(&format!("version {TARGET_SWEEP_DAMAGE_FORMAT_VERSION}")),
            "{message}"
        ),
        other => panic!("expected a refusal, got {:?}", other.map(|_| "a replay")),
    }
    replay_as(REPLAY_FORMAT_VERSION, log, initial).expect("a current recording");
}

/// Everyone passes automatically from here on, `until` the given point.
fn pass_automatically(runner: &mut GameRunner, until: AutoPassMode) {
    let state = runner.state_mut();
    for player in state
        .players
        .iter()
        .map(|player| player.id)
        .collect::<Vec<_>>()
    {
        state.auto_pass.insert(player, until);
    }
}

fn until_stack_empty(initial_stack_len: usize) -> AutoPassMode {
    AutoPassMode::UntilStackEmpty {
        initial_stack_len,
        policy: Default::default(),
    }
}

/// A game started from `decks`, recorded from its first action, the way a client writes it.
struct RecordedGame {
    db: Arc<CardDatabase>,
    log: ReplayLog,
    live: GameState,
}

impl RecordedGame {
    fn start(decks: [&[&str]; 2]) -> Self {
        let names = decks
            .concat()
            .into_iter()
            .chain(["Forest"])
            .map(str::to_owned)
            .collect();
        let db = shared_card_db().expect("integration card fixture");
        let db = Arc::new(
            CardDatabase::from_json_str(&db.export_subset_json(&names)).expect("these cards"),
        );
        let [player, opponent] = decks.map(|cards| {
            let mut main_deck: Vec<String> = cards.iter().copied().map(str::to_owned).collect();
            main_deck.resize(60, "Forest".to_owned());
            PlayerDeckList {
                main_deck,
                ..Default::default()
            }
        });
        let header = ReplayHeader {
            format_config: FormatConfig::standard(),
            match_config: MatchConfig::default(),
            player_count: 2,
            first_player: Some(0),
            seed: 7,
            deck_data: Some(DeckList {
                player,
                opponent,
                ..Default::default()
            }),
            accepted_registrations: None,
        };
        let live = reconstruct_initial_state(&header, Some(&db), &ComboTable::default())
            .expect("the game starts");
        let mut game = Self {
            db,
            log: ReplayLog::new(header),
            live,
        };
        while game.live.phase != Phase::PreCombatMain {
            if let WaitingFor::MulliganDecision { pending, .. } = &game.live.waiting_for {
                let player = pending[0].player;
                let choice = MulliganChoice::Keep;
                game.act_as(player, GameAction::MulliganDecision { choice });
            } else {
                game.act(GameAction::PassPriority);
            }
        }
        game
    }

    fn act_as(&mut self, actor: PlayerId, action: GameAction) {
        let result = apply(&mut self.live, actor, action.clone()).expect("a legal action");
        self.log
            .push_action_with_events(actor, action, &result.events);
    }

    fn act(&mut self, action: GameAction) {
        let actor = self.live.waiting_for.acting_player().expect("an actor");
        self.act_as(actor, action);
    }

    fn debug(&mut self, action: DebugAction) {
        self.act_as(P0, GameAction::Debug(action));
    }

    fn put(&mut self, name: &str, to_zone: Zone) -> ObjectId {
        let object_id = self
            .live
            .objects
            .values()
            .find(|object| object.name == name)
            .expect("a card of one of the decks")
            .id;
        self.debug(DebugAction::MoveToZone {
            object_id,
            to_zone,
            library_position: None,
            simulate: false,
        });
        object_id
    }

    fn aim(&mut self, target: TargetRef) {
        self.act(GameAction::ChooseTarget {
            target: Some(target),
        });
    }

    fn activate(&mut self, source_id: ObjectId, ability_index: usize) {
        self.act(GameAction::ActivateAbility {
            source_id,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        });
    }

    fn empty_the_stack(&mut self) {
        while !self.live.stack.is_empty()
            && matches!(self.live.waiting_for, WaitingFor::Priority { .. })
        {
            self.act(GameAction::PassPriority);
        }
    }

    /// The public loader reads the saved recording as one from format `version`.
    fn load(&self, version: u32) -> ReplayPlayer {
        let mut log = self.log.clone();
        log.format_version = Some(version);
        let saved = serde_json::to_vec(&log).expect("the recording is saved");
        let log = serde_json::from_slice(&saved).expect("and read back");
        ReplayPlayer::load(log, Some(&self.db), &ComboTable::default()).expect("it loads")
    }
}

/// CR 113.7a + CR 704.5i: Spark Double as Chandra, Pyrogenius pays all its loyalty for the last
/// ability and is a plain Spark Double in the graveyard when automatic passes resolve it, in the
/// action that chose the target. The refusal still finds the sweep.
#[test]
fn older_recordings_of_a_departed_copys_loyalty_ability_are_refused() {
    let mut game = RecordedGame::start([
        &[
            "Chandra, Pyrogenius",
            "Spark Double",
            "Liquimetal Coating",
            "Karn, Silver Golem",
        ],
        &["Chandra Nalaar"],
    ]);
    let pyrogenius = game.put("Chandra, Pyrogenius", Zone::Battlefield);
    let coating = game.put("Liquimetal Coating", Zone::Battlefield);
    let karn = game.put("Karn, Silver Golem", Zone::Battlefield);
    let nalaar = game.put("Chandra Nalaar", Zone::Battlefield);
    let spark = game.put("Spark Double", Zone::Hand);
    game.debug(DebugAction::AddMana {
        player_id: P0,
        mana: vec![ManaType::Blue; 5],
    });

    let cast = cast_action(&game.live, spark);
    game.act(cast);
    game.empty_the_stack();
    game.act(GameAction::ChooseReplacement { index: 0 });
    game.aim(TargetRef::Object(pyrogenius));
    assert_eq!(loyalty(&game.live, spark), Some(6));
    // As if Chandra's "+2" had been used twice, and Chandra Nalaar's "+1" once.
    for (object_id, delta) in [(spark, 4), (nalaar, 1)] {
        game.debug(DebugAction::ModifyCounters {
            object_id,
            counter_type: CounterType::Loyalty,
            delta,
        });
    }
    for source in [coating, karn] {
        game.activate(source, 0);
        game.aim(TargetRef::Object(nalaar));
        game.empty_the_stack();
    }
    game.activate(spark, 2);
    for player in [P0, P1] {
        game.act_as(
            player,
            GameAction::SetAutoPass {
                mode: AutoPassRequest::UntilStackEmpty,
            },
        );
    }
    let aimed_at = game.log.actions.len() as u32;
    game.aim(TargetRef::Object(nalaar));

    let state = &game.live;
    assert!(state.stack.is_empty());
    assert_eq!(state.objects[&spark].zone, Zone::Graveyard);
    assert_eq!(state.objects[&spark].name, "Spark Double");
    assert_eq!(loyalty(state, nalaar), Some(1));

    let mut older = game.load(STACK_EXIT_EXILE_FORMAT_VERSION);
    older.seek(aimed_at).expect("the actions before the sweep");
    match older.seek(aimed_at + 1) {
        Err(ReplayError::Desync { index, message }) => {
            assert_eq!(index, aimed_at);
            assert!(
                message.contains(&format!("version {TARGET_SWEEP_DAMAGE_FORMAT_VERSION}")),
                "{message}"
            );
        }
        other => panic!("expected a refusal, got {:?}", other.map(|_| "a replay")),
    }
    let mut current = game.load(REPLAY_FORMAT_VERSION);
    let replayed = current.seek(aimed_at + 1).expect("a current recording");
    assert_eq!(loyalty(replayed, nalaar), Some(1));
}

/// CR 707.10a: a Twincast copy of Pyroclasm is made, resolves and ceases to exist in the action
/// that chose Twincast's target, and an older recording of that replays. A copy of Flame Wave is
/// refused in the same step.
#[test]
fn a_copy_that_comes_and_goes_in_one_action_is_judged_by_its_own_ability() {
    let db = shared_card_db().expect("integration card fixture");
    for name in ["Pyroclasm", "Flame Wave"] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let sweep = scenario.add_real_card(P0, name, Zone::Hand, db);
        let twincast = scenario.add_real_card(P0, "Twincast", Zone::Hand, db);
        let bear = scenario.add_vanilla(P1, 2, 4);
        let mut pool = mana(ManaType::Red, 7);
        pool.extend(mana(ManaType::Blue, 2));
        scenario.with_mana_pool(P0, pool);
        let mut runner = scenario.build();
        let cast = cast_action(runner.state(), sweep);
        runner.act(cast).expect("cast the sweep");
        if name == "Flame Wave" {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(P1)),
                })
                .expect("aim Flame Wave");
        }
        let cast = cast_action(runner.state(), twincast);
        runner.act(cast).expect("cast Twincast");
        pass_automatically(&mut runner, until_stack_empty(2));
        let initial = runner.state().clone();
        let chosen = GameAction::ChooseTarget {
            target: Some(TargetRef::Object(sweep)),
        };
        let result = runner.act(chosen.clone()).expect("aim Twincast");
        let mut log = ReplayLog::new(header(&initial));
        log.push_action_with_events(P0, chosen, &result.events);

        if name == "Flame Wave" {
            assert_refused_for_its_sweep(log, initial);
            continue;
        }
        assert!(runner.state().stack.is_empty());
        assert_eq!(runner.state().objects[&bear].zone, Zone::Graveyard);
        let replayed = replay_as(STACK_EXIT_EXILE_FORMAT_VERSION, log, initial)
            .expect("no target-player sweep");
        assert_eq!(replayed.objects[&bear].zone, Zone::Graveyard);
    }
}

/// The turn change after Flame Wave empties the journal the refusal reads, in the same action.
#[test]
fn a_sweep_before_a_turn_change_in_its_own_action_is_refused() {
    let db = shared_card_db().expect("integration card fixture");
    for name in ["Pyroclasm", "Flame Wave"] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let sweep = scenario.add_real_card(P0, name, Zone::Hand, db);
        for player in [P0, P1] {
            scenario.with_library_top(player, &["Mountain", "Mountain"]);
        }
        scenario.with_mana_pool(P0, mana(ManaType::Red, 7));
        let mut runner = scenario.build();
        pass_automatically(
            &mut runner,
            AutoPassMode::UntilTurnBoundary {
                until: TurnBoundary::MyNextTurnStart,
            },
        );
        let initial = runner.state().clone();
        let cast = cast_action(&initial, sweep);
        let (log, _) = record(&mut runner, cast, |state| {
            matches!(state.waiting_for, WaitingFor::TargetSelection { .. }).then_some(
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(P1)),
                },
            )
        });
        let state = runner.state();
        assert!(state.turn_number > initial.turn_number);
        assert_eq!(state.objects[&sweep].zone, Zone::Graveyard);

        if name == "Flame Wave" {
            assert_eq!(state.players[1].life, 16);
            assert_refused_for_its_sweep(log, initial);
        } else {
            replay_as(STACK_EXIT_EXILE_FORMAT_VERSION, log, initial)
                .expect("no target-player sweep");
        }
    }
}

/// Only target-player sweeps are refused: an older recording of a copied Pyroclasm still replays,
/// though the copy is gone once it resolves (CR 707.10a).
#[test]
fn older_recordings_of_a_copied_pyroclasm_still_replay() {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let pyroclasm = scenario.add_real_card(P0, "Pyroclasm", Zone::Hand, db);
    let twincast = scenario.add_real_card(P0, "Twincast", Zone::Hand, db);
    let bear = scenario.add_vanilla(P1, 2, 4);
    let mut pool = mana(ManaType::Red, 2);
    pool.extend(mana(ManaType::Blue, 2));
    scenario.with_mana_pool(P0, pool);
    let mut runner = scenario.build();
    let initial = runner.state().clone();
    let (mut log, _) = record(
        &mut runner,
        cast_action(&initial, pyroclasm),
        |state| match &state.waiting_for {
            WaitingFor::TargetSelection { .. } => Some(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(pyroclasm)),
            }),
            WaitingFor::Priority { player: P0 } if state.objects[&twincast].zone == Zone::Hand => {
                Some(cast_action(state, twincast))
            }
            WaitingFor::Priority { .. } if !state.stack.is_empty() => {
                Some(GameAction::PassPriority)
            }
            WaitingFor::Priority { .. } => None,
            other => panic!("unexpected prompt: {other:?}"),
        },
    );
    assert_eq!(runner.state().objects[&bear].zone, Zone::Graveyard);

    log.format_version = Some(STACK_EXIT_EXILE_FORMAT_VERSION);
    let mut player = ReplayPlayer::from_test_checkpoint(log, initial);
    let replayed = player.seek(player.len()).expect("an older recording");
    assert_eq!(replayed.objects[&bear].zone, Zone::Graveyard);
}
