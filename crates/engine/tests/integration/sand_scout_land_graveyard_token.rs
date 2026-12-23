//! Sand Scout (OTC, {1}{W} Creature — Human Scout, 2/2) runtime witness.
//!
//! Oracle text (verbatim, data/card-data.json key `sand scout`):
//!   When this creature enters, if an opponent controls more lands than you,
//!   search your library for a Desert card, put it onto the battlefield tapped,
//!   then shuffle.
//!   Whenever one or more land cards are put into your graveyard from anywhere,
//!   create a 1/1 red, green, and white Sand Warrior creature token. This
//!   ability triggers only once each turn.
//!
//! Sand Scout is absent from the integration fixture, so it is supplied through
//! the verbatim Oracle-text constructors. Supporting cards (Desert, Stone Rain,
//! Beast Within, Tome Scour, Mind Rot, Lightning Bolt, Grizzly Bears, Island)
//! are printed rows from the shared fixture.

use std::collections::BTreeSet;

use engine::database::CardDatabase;
use engine::game::layers::flush_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const SAND_SCOUT: &str = "Sand Scout";
const SAND_SCOUT_ORACLE: &str = "When this creature enters, if an opponent controls more lands than you, search your library for a Desert card, put it onto the battlefield tapped, then shuffle.\nWhenever one or more land cards are put into your graveyard from anywhere, create a 1/1 red, green, and white Sand Warrior creature token. This ability triggers only once each turn.";

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn add_sand_scout_to_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand_from_oracle(P0, SAND_SCOUT, 2, 2, SAND_SCOUT_ORACLE)
        .with_subtypes(vec!["Human", "Scout"])
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}"))
        .id()
}

fn add_sand_scout_to_battlefield(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, SAND_SCOUT, 2, 2, SAND_SCOUT_ORACLE)
        .with_subtypes(vec!["Human", "Scout"])
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}"))
        .id()
}

fn pool(colors: &[ManaType]) -> Vec<ManaUnit> {
    colors
        .iter()
        .map(|color| ManaUnit::new(*color, ObjectId(0), false, vec![]))
        .collect()
}

fn add_mana(runner: &mut GameRunner, player: PlayerId, colors: &[ManaType]) {
    for color in colors {
        runner
            .state_mut()
            .add_mana_to_pool(player, ManaUnit::new(*color, ObjectId(0), false, vec![]));
    }
}

/// Pass priority and drain trigger ordering until the stack is empty at a
/// priority window. Returns the events emitted while settling. Panics on any
/// prompt the scenarios below do not expect.
fn settle(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..200 {
        match &runner.state().waiting_for {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return events,
            WaitingFor::Priority { .. } => {
                let result = runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority is accepted");
                events.extend(result.events);
            }
            other => panic!("unexpected prompt while settling: {other:?}"),
        }
    }
    panic!("stack did not settle");
}

struct SandScoutCast {
    offers: Vec<ObjectId>,
}

/// Cast Sand Scout from hand through the production pipeline and answer the
/// ETB search prompt when the condition is true. Returns the full offer list,
/// or `None` when no search prompt was offered.
fn cast_sand_scout(
    runner: &mut GameRunner,
    scout: ObjectId,
    pick: ObjectId,
) -> Option<SandScoutCast> {
    runner.cast(scout).resolve();
    if let WaitingFor::SearchChoice { cards, .. } = &runner.state().waiting_for {
        let offers = cards.clone();
        assert!(
            offers.contains(&pick),
            "CR 701.23a: the chosen Desert must be a legal search candidate; got {offers:?}"
        );
        runner
            .act(GameAction::SelectCards { cards: vec![pick] })
            .expect("selecting the Desert is accepted");
        settle(runner);
        Some(SandScoutCast { offers })
    } else {
        None
    }
}

fn sand_warrior_tokens(state: &GameState) -> Vec<ObjectId> {
    let mut ids: Vec<ObjectId> = state
        .objects
        .values()
        .filter(|obj| {
            // Found by subtype, not by name: CR 111.4 gives this token a default
            // name, which the engine does not spell the way the rule does.
            obj.is_token
                && obj.zone == Zone::Battlefield
                && obj.controller == P0
                && obj
                    .card_types
                    .subtypes
                    .iter()
                    .any(|subtype| subtype == "Sand")
                && obj
                    .card_types
                    .subtypes
                    .iter()
                    .any(|subtype| subtype == "Warrior")
        })
        .map(|obj| obj.id)
        .collect();
    ids.sort_by_key(|id| id.0);
    ids
}

fn assert_sand_warriors(runner: &GameRunner, expected: usize) {
    let ids = sand_warrior_tokens(runner.state());
    assert_eq!(
        ids.len(),
        expected,
        "expected {expected} Sand Warrior token(s), found {:?}",
        ids.iter()
            .map(|id| {
                let obj = &runner.state().objects[id];
                (&obj.name, obj.controller, obj.zone)
            })
            .collect::<Vec<_>>()
    );
    for id in ids {
        let token = &runner.state().objects[&id];
        assert_eq!(token.controller, P0, "the token is controlled by P0");
        assert!(
            token.card_types.core_types.contains(&CoreType::Creature),
            "the token is a creature"
        );
        assert_eq!(token.power(Reader::Outside), Some(1), "token power");
        assert_eq!(token.toughness(Reader::Outside), Some(1), "token toughness");
        let colors: BTreeSet<ManaColor> = token.color.iter().copied().collect();
        let expected_colors: BTreeSet<ManaColor> =
            [ManaColor::Red, ManaColor::Green, ManaColor::White]
                .into_iter()
                .collect();
        assert_eq!(
            colors, expected_colors,
            "CR 105.1: the token has exactly red, green, and white, got {:?}",
            token.color
        );
        let subtypes: BTreeSet<&str> = token
            .card_types
            .subtypes
            .iter()
            .map(String::as_str)
            .collect();
        let expected_subtypes: BTreeSet<&str> = ["Sand", "Warrior"].into_iter().collect();
        assert_eq!(
            subtypes, expected_subtypes,
            "CR 111.4: the token has exactly subtypes Sand and Warrior, got {:?}",
            token.card_types.subtypes
        );
    }
}

fn library_ids(state: &GameState, player: PlayerId) -> Vec<ObjectId> {
    state
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("player exists")
        .library
        .iter()
        .copied()
        .collect()
}

struct EtbOutcome {
    search_offers: Option<Vec<ObjectId>>,
    desert_zone: Zone,
    painted_bluffs_zone: Zone,
    painted_bluffs_on_battlefield_tapped: bool,
    library_after: Vec<ObjectId>,
    desert_id: ObjectId,
    painted_bluffs_id: ObjectId,
    island_id: ObjectId,
    scout_on_battlefield: bool,
    sand_scout_trigger_on_stack: bool,
    events: Vec<GameEvent>,
}

fn etb_outcome(p0_lands: usize, p1_lands: usize, pick: &str) -> EtbOutcome {
    let db: &CardDatabase = shared_card_db().expect("fixture card database");
    let mut s = scenario();
    for _ in 0..p0_lands {
        s.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    for _ in 0..p1_lands {
        s.add_real_card(P1, "Island", Zone::Battlefield, db);
    }
    let desert = s.add_real_card(P0, "Desert", Zone::Library, db);
    let painted_bluffs = s.add_real_card(P0, "Painted Bluffs", Zone::Library, db);
    let island = s.add_real_card(P0, "Island", Zone::Library, db);
    for _ in 0..6 {
        s.add_card_to_library_top(P0, "Library Filler");
    }
    let scout = add_sand_scout_to_hand(&mut s);
    s.with_mana_pool(P0, pool(&[ManaType::White, ManaType::White]));
    let mut runner = s.build();
    let library_before = library_ids(runner.state(), P0);
    assert!(library_before.contains(&desert));
    assert!(library_before.contains(&painted_bluffs));
    assert!(library_before.contains(&island));
    let chosen = match pick {
        "Desert" => desert,
        "Painted Bluffs" => painted_bluffs,
        other => panic!("unexpected search pick {other}"),
    };
    // Drive the cast only to the trigger window, so the stack is read after
    // Sand Scout has entered and its spell has left the stack, but before any
    // Sand Scout trigger can resolve (CR 603.4, CR 603.2).
    let mut cast = runner.cast(scout).commit();
    let mut events = cast.events().to_vec();
    let mut reached_trigger_window = false;
    for _ in 0..16 {
        match cast.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(cast.state_mut());
            }
            WaitingFor::Priority { .. } => {
                let state = cast.state();
                let scout_on_battlefield = state.objects[&scout].zone == Zone::Battlefield;
                let scout_spell_on_stack = state.stack.iter().any(|entry| {
                    entry.source_id == scout && matches!(entry.kind, StackEntryKind::Spell { .. })
                });
                if scout_on_battlefield && !scout_spell_on_stack {
                    reached_trigger_window = true;
                    break;
                }
                let result = cast
                    .act(GameAction::PassPriority)
                    .expect("passing priority while Sand Scout resolves is accepted");
                events.extend(result.events);
            }
            other => {
                panic!("unexpected prompt while reaching Sand Scout's trigger window: {other:?}")
            }
        }
    }
    assert!(
        reached_trigger_window,
        "Sand Scout must be on the battlefield with its spell off the stack"
    );
    let (scout_on_battlefield, sand_scout_trigger_on_stack) = {
        let state = cast.state();
        let scout_on_battlefield = state.objects[&scout].zone == Zone::Battlefield;
        let sand_scout_trigger_on_stack = state.stack.iter().any(|entry| {
            entry.source_id == scout
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        });
        (scout_on_battlefield, sand_scout_trigger_on_stack)
    };
    let (mut resolved_events, search_prompted) = settle_recording_search(&mut runner);
    events.append(&mut resolved_events);
    let search_offers = if search_prompted {
        let offers = match &runner.state().waiting_for {
            WaitingFor::SearchChoice { cards, .. } => cards.clone(),
            other => panic!("settle_recording_search returned a SearchChoice, got {other:?}"),
        };
        assert!(
            offers.contains(&chosen),
            "CR 701.23a: the chosen Desert must be a legal search candidate; got {offers:?}"
        );
        let result = runner
            .act(GameAction::SelectCards {
                cards: vec![chosen],
            })
            .expect("selecting the Desert is accepted");
        events.extend(result.events);
        events.extend(settle(&mut runner));
        Some(offers)
    } else {
        None
    };
    let state = runner.state();
    let painted_obj = &state.objects[&painted_bluffs];
    EtbOutcome {
        search_offers,
        desert_zone: state.objects[&desert].zone,
        painted_bluffs_zone: painted_obj.zone,
        painted_bluffs_on_battlefield_tapped: painted_obj.zone == Zone::Battlefield
            && painted_obj.tapped
            && painted_obj.controller == P0,
        library_after: library_ids(state, P0),
        desert_id: desert,
        painted_bluffs_id: painted_bluffs,
        island_id: island,
        scout_on_battlefield,
        sand_scout_trigger_on_stack,
        events,
    }
}

/// B1 (CR 603.4, CR 603.6a): opponent controls more lands at entry -> search
/// the library for a Desert card and put it onto the battlefield tapped. Only
/// the two Desert cards are offered; the picked Desert (Painted Bluffs, a
/// differently named Desert) enters tapped under P0. P0 shuffles exactly once;
/// the test does not check that the shuffle comes after the move.
#[test]
fn b1_etb_condition_true_searches_desert_tapped_and_shuffles() {
    let outcome = etb_outcome(1, 3, "Painted Bluffs");
    let offers = outcome
        .search_offers
        .as_ref()
        .expect("the ETB search prompt must be offered");
    let offered_set: BTreeSet<ObjectId> = offers.iter().copied().collect();
    let expected_offers: BTreeSet<ObjectId> = [outcome.desert_id, outcome.painted_bluffs_id]
        .into_iter()
        .collect();
    assert_eq!(
        offers.len(),
        2,
        "CR 701.23a: exactly two Desert cards are offered; got {offers:?}"
    );
    assert_eq!(
        offered_set, expected_offers,
        "CR 701.23a: only Desert cards are offered (Island and fillers are not); got {offers:?}"
    );
    assert!(
        !offers.contains(&outcome.island_id),
        "the Island is not a Desert and must not be offered"
    );
    assert_eq!(
        outcome.painted_bluffs_zone,
        Zone::Battlefield,
        "the chosen Desert moves to the battlefield"
    );
    assert!(
        outcome.painted_bluffs_on_battlefield_tapped,
        "the fetched Desert enters tapped under P0"
    );
    assert!(
        !outcome.library_after.contains(&outcome.painted_bluffs_id),
        "the chosen Desert is no longer in the library"
    );
    assert!(
        outcome.library_after.contains(&outcome.desert_id),
        "the unchosen Desert stays in the library"
    );
    assert_eq!(
        outcome.library_after.len(),
        8,
        "only Painted Bluffs left the nine-card library"
    );
    let shuffles_for_p0 = outcome
        .events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::PlayerPerformedAction {
                    player_id,
                    action: PlayerActionKind::ShuffledLibrary,
                    ..
                } if *player_id == P0
            )
        })
        .count();
    assert_eq!(
        shuffles_for_p0, 1,
        "CR 701.24a: the search shuffles P0's library exactly once"
    );
}

/// B2 (CR 603.4): when P0 controls at least as many lands as P1 at entry
/// (opponent controls fewer lands, or equal lands), Sand Scout is on the
/// battlefield, no Sand Scout trigger is on the stack, no search happens, and
/// the Desert stays in the library. The condition-true re-run is the positive
/// reach guard.
#[test]
fn b2_etb_condition_false_does_not_search() {
    for (p0_lands, p1_lands, label) in [
        (2, 1, "opponent controls fewer lands"),
        (2, 2, "equal lands"),
    ] {
        let false_case = etb_outcome(p0_lands, p1_lands, "Desert");
        assert!(
            false_case.scout_on_battlefield,
            "{label}: Sand Scout must be on the battlefield after it enters"
        );
        assert!(
            !false_case.sand_scout_trigger_on_stack,
            "{label}: no Sand Scout trigger may be on the stack"
        );
        assert!(
            false_case.search_offers.is_none(),
            "{label}: no search prompt may be offered when P0 controls at least as many lands"
        );
        assert_eq!(
            false_case.desert_zone,
            Zone::Library,
            "{label}: the Desert must stay in the library"
        );
        assert!(false_case.library_after.contains(&false_case.desert_id));
    }

    let reach = etb_outcome(1, 3, "Desert");
    assert!(
        reach.search_offers.is_some(),
        "reach guard: the condition-true ETB searches"
    );
    assert_eq!(reach.desert_zone, Zone::Battlefield);
}

#[derive(Clone, Copy, Debug)]
enum InterveningIfCase {
    /// Respond to the trigger by destroying a P1 land, so P1 no longer controls
    /// more lands than P0 when the ability resolves.
    RespondDestroyOpponentLand,
    /// No response: the condition stays true at resolution (positive reach guard).
    NoResponseConditionStaysTrue,
}

struct InterveningIfOutcome {
    search_offered: bool,
    search_offers: Vec<ObjectId>,
    desert_zone: Zone,
}

/// Drive to a priority window with an empty stack, recording whether a search
/// prompt was offered instead of panicking on it.
fn settle_recording_search(runner: &mut GameRunner) -> (Vec<GameEvent>, bool) {
    let mut events = Vec::new();
    for _ in 0..400 {
        match &runner.state().waiting_for {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::SearchChoice { .. } => return (events, true),
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                return (events, false)
            }
            WaitingFor::Priority { .. } => {
                let result = runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority is accepted");
                events.extend(result.events);
            }
            other => panic!("unexpected prompt while settling: {other:?}"),
        }
    }
    panic!("stack did not settle");
}

fn intervening_if_outcome(case: InterveningIfCase) -> InterveningIfOutcome {
    let db: &CardDatabase = shared_card_db().expect("fixture card database");
    let mut s = scenario();
    s.add_real_card(P0, "Island", Zone::Battlefield, db);
    let p1_land_a = s.add_real_card(P1, "Island", Zone::Battlefield, db);
    s.add_real_card(P1, "Island", Zone::Battlefield, db);
    let desert = s.add_real_card(P0, "Desert", Zone::Library, db);
    for _ in 0..4 {
        s.add_card_to_library_top(P0, "Library Filler");
    }
    let scout = add_sand_scout_to_hand(&mut s);
    let beast = match case {
        InterveningIfCase::RespondDestroyOpponentLand => {
            Some(s.add_real_card(P0, "Beast Within", Zone::Hand, db))
        }
        InterveningIfCase::NoResponseConditionStaysTrue => None,
    };
    s.with_mana_pool(
        P0,
        pool(&[
            ManaType::White,
            ManaType::White,
            ManaType::Green,
            ManaType::Green,
            ManaType::Green,
        ]),
    );
    let mut runner = s.build();

    match case {
        InterveningIfCase::NoResponseConditionStaysTrue => {
            let cast = cast_sand_scout(&mut runner, scout, desert);
            let (search_offered, search_offers) = match cast {
                Some(cast) => (true, cast.offers),
                None => (false, Vec::new()),
            };
            InterveningIfOutcome {
                search_offered,
                search_offers,
                desert_zone: runner.state().objects[&desert].zone,
            }
        }
        InterveningIfCase::RespondDestroyOpponentLand => {
            // Pass priority until Sand Scout has resolved and its ETB trigger is
            // the only object on the stack.
            {
                let mut cast = runner.cast(scout).commit();
                let mut reached = false;
                for _ in 0..16 {
                    let state = cast.state();
                    if state.stack.len() == 1
                        && state.stack[0].source_id == scout
                        && matches!(state.stack[0].kind, StackEntryKind::TriggeredAbility { .. })
                        && matches!(state.waiting_for, WaitingFor::Priority { .. })
                    {
                        reached = true;
                        break;
                    }
                    cast.act(GameAction::PassPriority)
                        .expect("passing priority while Sand Scout resolves is accepted");
                }
                assert!(reached, "reach guard: the ETB trigger must reach the stack");
            }

            // CR 603.4: respond to the trigger by removing one P1 land, so P1 no
            // longer controls more lands than P0 when the ability resolves.
            let beast = beast.expect("Beast Within is in hand");
            runner.cast(beast).target_object(p1_land_a).resolve();
            let (_, search_offered) = settle_recording_search(&mut runner);
            assert_eq!(
                runner.state().objects[&p1_land_a].zone,
                Zone::Graveyard,
                "reach guard: Beast Within destroyed P1's land"
            );
            InterveningIfOutcome {
                search_offered,
                search_offers: Vec::new(),
                desert_zone: runner.state().objects[&desert].zone,
            }
        }
    }
}

/// B3 (CR 603.4): condition true when the trigger fires, false at resolution
/// (a P1 land is destroyed in response) -> the ability does nothing and the
/// Desert stays in the library. Positive reach guard: the same setup without
/// the response finds the Desert.
#[test]
fn b3_intervening_if_rechecked_at_resolution() {
    let false_at_resolution = intervening_if_outcome(InterveningIfCase::RespondDestroyOpponentLand);
    assert!(
        !false_at_resolution.search_offered,
        "the ability must do nothing when condition is false"
    );
    assert_eq!(
        false_at_resolution.desert_zone,
        Zone::Library,
        "the Desert stays in the library when the intervening-if fails"
    );

    let stays_true = intervening_if_outcome(InterveningIfCase::NoResponseConditionStaysTrue);
    assert!(
        stays_true.search_offered,
        "reach guard: condition true at resolution searches"
    );
    assert_eq!(stays_true.desert_zone, Zone::Battlefield);
    assert!(
        !stays_true.search_offers.is_empty(),
        "reach guard: the search prompt offered the Desert"
    );
}

/// B4 (CR 603.2, CR 111.1): Mind Rot discards two land cards at once into
/// P0's graveyard -> exactly one Sand Warrior token. This test does not
/// independently witness event batching: the once-per-turn constraint masks
/// a split-batch mutation (splitting the event still leaves one token).
#[test]
fn b4_one_batched_event_creates_exactly_one_token() {
    let db: &CardDatabase = shared_card_db().expect("fixture card database");
    let mut s = scenario();
    add_sand_scout_to_battlefield(&mut s);
    let rot = s.add_real_card(P0, "Mind Rot", Zone::Hand, db);
    let land_a = s.add_real_card(P0, "Island", Zone::Hand, db);
    let land_b = s.add_real_card(P0, "Island", Zone::Hand, db);
    s.with_mana_pool(
        P0,
        pool(&[ManaType::Black, ManaType::Black, ManaType::Black]),
    );
    let mut runner = s.build();

    runner
        .cast(rot)
        .target_player(P0)
        .discard(&[land_a, land_b])
        .resolve();
    settle(&mut runner);

    assert_eq!(runner.state().objects[&land_a].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&land_b].zone, Zone::Graveyard);
    assert_sand_warriors(&runner, 1);
}

/// B5 (CR 400.1, CR 404.1): a land put into P1's graveyard creates no token; a land put
/// into P0's graveyard creates one (positive reach guard).
#[test]
fn b5_only_your_graveyard_triggers() {
    let db: &CardDatabase = shared_card_db().expect("fixture card database");
    let mut s = scenario();
    add_sand_scout_to_battlefield(&mut s);
    let p1_land = s.add_real_card(P1, "Island", Zone::Battlefield, db);
    let p0_land = s.add_real_card(P0, "Island", Zone::Battlefield, db);
    let rain_a = s.add_real_card(P0, "Stone Rain", Zone::Hand, db);
    let rain_b = s.add_real_card(P0, "Stone Rain", Zone::Hand, db);
    let mut mana_units = pool(&[ManaType::Red; 6]);
    s.with_mana_pool(P0, mana_units.split_off(0));
    let mut runner = s.build();

    runner.cast(rain_a).target_object(p1_land).resolve();
    settle(&mut runner);
    assert_eq!(
        runner.state().objects[&p1_land].zone,
        Zone::Graveyard,
        "reach guard: P1's land was destroyed"
    );
    assert_sand_warriors(&runner, 0);

    runner.cast(rain_b).target_object(p0_land).resolve();
    settle(&mut runner);
    assert_eq!(
        runner.state().objects[&p0_land].zone,
        Zone::Graveyard,
        "reach guard: P0's land was destroyed"
    );
    assert_sand_warriors(&runner, 1);
}

/// B6 (CR 603.6, CR 603.6c): a land card milled from the library into P0's
/// graveyard triggers the token.
#[test]
fn b6_land_from_library_triggers() {
    let db: &CardDatabase = shared_card_db().expect("fixture card database");
    let mut s = scenario();
    add_sand_scout_to_battlefield(&mut s);
    for _ in 0..4 {
        s.add_card_to_library_top(P0, "Library Filler");
    }
    let land = s.add_real_card(P0, "Island", Zone::Library, db);
    let scour = s.add_real_card(P0, "Tome Scour", Zone::Hand, db);
    s.with_mana_pool(P0, pool(&[ManaType::Blue]));
    let mut runner = s.build();

    runner.cast(scour).target_player(P0).resolve();
    settle(&mut runner);
    assert_eq!(
        runner.state().objects[&land].zone,
        Zone::Graveyard,
        "reach guard: Tome Scour milled the Island into the graveyard"
    );
    assert_sand_warriors(&runner, 1);
}

/// B7: a nonland card put into P0's graveyard creates no token; a land put into
/// P0's graveyard creates one (positive reach guard).
#[test]
fn b7_nonland_card_does_not_trigger() {
    let db: &CardDatabase = shared_card_db().expect("fixture card database");
    let mut s = scenario();
    add_sand_scout_to_battlefield(&mut s);
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let land = s.add_real_card(P0, "Island", Zone::Battlefield, db);
    let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let rain = s.add_real_card(P0, "Stone Rain", Zone::Hand, db);
    s.with_mana_pool(P0, pool(&[ManaType::Red; 4]));
    let mut runner = s.build();

    runner.cast(bolt).target_object(bears).resolve();
    settle(&mut runner);
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Graveyard,
        "reach guard: Lightning Bolt killed Grizzly Bears"
    );
    assert_sand_warriors(&runner, 0);

    runner.cast(rain).target_object(land).resolve();
    settle(&mut runner);
    assert_eq!(
        runner.state().objects[&land].zone,
        Zone::Graveyard,
        "reach guard: P0's land was destroyed"
    );
    assert_sand_warriors(&runner, 1);
}

fn advance_to_precombat_main_of(runner: &mut GameRunner, player: PlayerId, after_turn: u32) {
    for _ in 0..600 {
        let state = runner.state();
        if state.turn_number > after_turn
            && state.active_player == player
            && state.phase == Phase::PreCombatMain
            && state.stack.is_empty()
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        let waiting = state.waiting_for.clone();
        match waiting {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority while advancing turns is accepted");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: vec![],
                        bands: vec![],
                    })
                    .expect("declaring no attackers is accepted");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("declaring no blockers is accepted");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::DiscardChoice { .. } => {
                runner
                    .act(GameAction::SelectCards { cards: vec![] })
                    .expect("no-op cleanup discard is accepted");
            }
            other => panic!("unexpected prompt while advancing turns: {other:?}"),
        }
    }
    panic!(
        "never reached {player:?}'s precombat main with an empty stack; state: turn {} phase {:?} waiting {:?}",
        runner.state().turn_number,
        runner.state().phase,
        runner.state().waiting_for
    );
}

fn advance_to_next_p0_precombat_main(runner: &mut GameRunner, start_turn: u32) {
    advance_to_precombat_main_of(runner, P0, start_turn);
}

/// B8 (CR 603.2; the once-per-turn restriction comes from the ability's own
/// text): first land-to-graveyard event creates one token, a second event in
/// the same turn creates none, and a later turn's event creates one again.
#[test]
fn b8_triggers_only_once_each_turn() {
    let db: &CardDatabase = shared_card_db().expect("fixture card database");
    let mut s = scenario();
    add_sand_scout_to_battlefield(&mut s);
    // Keep both libraries stocked so advancing two turns does not deck out the
    // active player before the later-turn land event.
    for _ in 0..10 {
        s.add_card_to_library_top(P0, "Library Filler");
        s.add_card_to_library_top(P1, "Library Filler");
    }
    let land_a = s.add_real_card(P0, "Island", Zone::Battlefield, db);
    let land_b = s.add_real_card(P0, "Island", Zone::Battlefield, db);
    let land_c = s.add_real_card(P0, "Island", Zone::Battlefield, db);
    let rain_a = s.add_real_card(P0, "Stone Rain", Zone::Hand, db);
    let rain_b = s.add_real_card(P0, "Stone Rain", Zone::Hand, db);
    let rain_c = s.add_real_card(P0, "Stone Rain", Zone::Hand, db);
    s.with_mana_pool(P0, pool(&[ManaType::Red; 9]));
    let mut runner = s.build();
    let start_turn = runner.state().turn_number;

    runner.cast(rain_a).target_object(land_a).resolve();
    settle(&mut runner);
    assert_sand_warriors(&runner, 1);

    runner.cast(rain_b).target_object(land_b).resolve();
    settle(&mut runner);
    assert_eq!(runner.state().objects[&land_b].zone, Zone::Graveyard);
    assert_sand_warriors(&runner, 1);

    advance_to_next_p0_precombat_main(&mut runner, start_turn);
    add_mana(
        &mut runner,
        P0,
        &[ManaType::Red, ManaType::Red, ManaType::Red],
    );
    runner.cast(rain_c).target_object(land_c).resolve();
    settle(&mut runner);
    assert_eq!(runner.state().objects[&land_c].zone, Zone::Graveyard);
    assert_sand_warriors(&runner, 2);
}

/// B9 (CR 603.6c, CR 603.10): Ashaya, Soul of the Wild makes Grizzly Bears a
/// Forest land on the battlefield, but the ability is "put into a graveyard
/// from anywhere" and is checked after the move, when the card is only a
/// creature card in the graveyard. Destroying it must not trigger Sand Scout.
/// A land card put into P0's graveyard later that same turn triggers exactly
/// one Sand Warrior token (positive reach guard).
#[test]
fn b9_creature_that_was_a_land_on_battlefield_does_not_trigger_from_graveyard() {
    let db: &CardDatabase = shared_card_db().expect("fixture card database");
    let mut s = scenario();
    add_sand_scout_to_battlefield(&mut s);
    s.add_real_card(P0, "Ashaya, Soul of the Wild", Zone::Battlefield, db);
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let island = s.add_real_card(P0, "Island", Zone::Battlefield, db);
    let rain_bears = s.add_real_card(P1, "Stone Rain", Zone::Hand, db);
    let rain_island = s.add_real_card(P1, "Stone Rain", Zone::Hand, db);
    for _ in 0..10 {
        s.add_card_to_library_top(P0, "Library Filler");
        s.add_card_to_library_top(P1, "Library Filler");
    }
    let mut runner = s.build();
    let start_turn = runner.state().turn_number;
    // Pass priority so SBAs run and the layer system recomputes Ashaya's static.
    runner.act(GameAction::PassPriority).ok();

    // Reach guard: Ashaya's static makes Grizzly Bears a land on the battlefield.
    assert!(
        runner.state().objects[&bears]
            .card_types
            .core_types
            .contains(&CoreType::Land),
        "premise broken: Ashaya must make Grizzly Bears a Land"
    );

    advance_to_precombat_main_of(&mut runner, P1, start_turn);
    add_mana(&mut runner, P1, &[ManaType::Red; 6]);

    runner.cast(rain_bears).target_object(bears).resolve();
    settle(&mut runner);
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Graveyard,
        "reach guard: Stone Rain destroyed Grizzly Bears"
    );
    assert!(
        !runner.state().objects[&bears]
            .card_types
            .core_types
            .contains(&CoreType::Land),
        "reach guard: in the graveyard Grizzly Bears is only a creature card"
    );
    assert_sand_warriors(&runner, 0);

    runner.cast(rain_island).target_object(island).resolve();
    settle(&mut runner);
    assert_eq!(
        runner.state().objects[&island].zone,
        Zone::Graveyard,
        "reach guard: Stone Rain destroyed the Island"
    );
    assert_sand_warriors(&runner, 1);
}

/// B10 (F2, CR 603.6c, CR 603.10, CR 608.2c): Come Back Wrong destroys an Ashaya-animated
/// Grizzly Bears and returns it to the battlefield in the same spell. Sand
/// Scout checks the zone-change event after the spell finishes; the returned
/// creature is a land on the battlefield again, not a land card in the
/// graveyard, so it must not create a token. A later land destroyed in the
/// same turn still creates exactly one Sand Warrior (positive reach guard).
#[test]
fn b10_creature_returned_by_same_spell_does_not_trigger_from_graveyard() {
    let db: &CardDatabase = shared_card_db().expect("fixture card database");
    let mut s = scenario();
    add_sand_scout_to_battlefield(&mut s);
    s.add_real_card(P0, "Ashaya, Soul of the Wild", Zone::Battlefield, db);
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let island = s.add_real_card(P0, "Island", Zone::Battlefield, db);
    let come_back_wrong = s.add_real_card(P0, "Come Back Wrong", Zone::Hand, db);
    let rain = s.add_real_card(P0, "Stone Rain", Zone::Hand, db);
    for _ in 0..10 {
        s.add_card_to_library_top(P0, "Library Filler");
        s.add_card_to_library_top(P1, "Library Filler");
    }
    s.with_mana_pool(
        P0,
        pool(&[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Black,
            ManaType::Red,
        ]),
    );
    let mut runner = s.build();
    flush_layers(runner.state_mut());

    assert!(
        runner.state().objects[&bears]
            .card_types
            .core_types
            .contains(&CoreType::Land),
        "premise broken: Ashaya must make Grizzly Bears a Land"
    );

    runner.cast(come_back_wrong).target_object(bears).resolve();
    settle(&mut runner);
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Battlefield,
        "reach guard: Come Back Wrong returned Grizzly Bears to the battlefield"
    );
    assert_eq!(
        runner.state().objects[&bears].controller,
        P0,
        "reach guard: Grizzly Bears returned under P0's control"
    );
    assert_sand_warriors(&runner, 0);

    runner.cast(rain).target_object(island).resolve();
    settle(&mut runner);
    assert_eq!(
        runner.state().objects[&island].zone,
        Zone::Graveyard,
        "reach guard: Stone Rain destroyed the Island"
    );
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Battlefield,
        "reach guard: Grizzly Bears stayed on the battlefield"
    );
    assert_sand_warriors(&runner, 1);
}
