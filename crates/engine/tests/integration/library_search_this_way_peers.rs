//! CR 701.23a + CR 701.24a + CR 608.2c: printed peers of the "If you search your
//! library this way, shuffle." guard.
//!
//! The Hunger Tide Rises (chapter IV) is driven through the production Saga
//! path: the lore counter turn-based action adds counter four, the chapter-IV
//! `CounterAdded` trigger goes on the stack, the sacrifice choice and the
//! multi-zone search are answered through public actions, and the picked
//! creature enters the battlefield. When the library is searched the guarded
//! `Shuffle` runs exactly once and its `SearchedLibrary` event precedes it; a
//! printed Mindlock Orb ("Players can't search libraries.") leaves a graveyard
//! find with no library search, so neither `SearchedLibrary` nor
//! `ShuffledLibrary` is emitted.
//!
//! SYNTHETIC cabbage merchant: the cast/trigger/guard rows build a fictional
//! "Fictional Cabbage Merchant" from inline Oracle text
//! (`SYNTHETIC_CABBAGE_ORACLE`), not from card data. The text mirrors Unlucky
//! Cabbage Merchant's printed ability minus the trailing "then shuffle" the
//! parser cannot yet express, and the object keeps that card's printed {1}{G}
//! cost and Human Citizen type line so the production cast flow still runs. The
//! synthetic merchant is cast from hand, its ETB makes a Food, and the Food's
//! own "{2}, {T}, Sacrifice this token: You gain 3 life." is activated through
//! the production activation pipeline so the "Whenever you sacrifice a Food, you
//! may search your library for a basic land card..." trigger parks an
//! `OptionalEffectChoice`. Accepting searches the library, puts the land onto the
//! battlefield tapped and moves the merchant to its owner's library; declining
//! leaves it on the battlefield and performs no search. With a printed Mindlock
//! Orb the may-search is skipped and the merchant stays on the battlefield.
//! A save/restore at the parked choice (`PersistedGameState`) must produce the
//! same outcome.
//!
//! Unlucky Cabbage Merchant is NOT claimed here: its printed "then shuffle" is
//! unparsed (`confirmed_misparse: missing_effect`), so these rows prove the guard
//! and the optional search on the synthetic text, not the real card's ability.
//! They do not assert the final library order, and the accept rows cannot assert
//! a `ShuffledLibrary`. Under CR 608.2c / CR 701.24a the bottom placement
//! precedes the shuffle; the no-search rows assert zero `ShuffledLibrary`.
//!
//! Guidelight Pathmaker is cast from hand with its printed {4}{W}{U}, so its ETB
//! may-search arrives through the production cast/trigger pipeline. A found
//! artifact with mana value 2 or less enters the battlefield; one with mana
//! value 3 or more takes the printed else-branch to hand; both branches shuffle
//! exactly once after the search. Declining the may-search searches and shuffles
//! nothing. A printed Mindlock Orb prevents the optional search from being
//! offered, so there is no search record or guarded shuffle.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::ability::EffectKind;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{
    PersistedGameState, PersistedRestoreFinalization, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const SAGA_NAME: &str = "The Hunger Tide Rises";

/// SYNTHETIC: a fictional card name; no card in the data has this name.
const SYNTHETIC_CABBAGE_NAME: &str = "Fictional Cabbage Merchant";

/// SYNTHETIC: Unlucky Cabbage Merchant's printed text minus the trailing
/// "then shuffle" the parser cannot yet express. The real card is not claimed.
const SYNTHETIC_CABBAGE_ORACLE: &str = r####"When this creature enters, create a Food token. (It's an artifact with "{2}, {T}, Sacrifice this token: You gain 3 life.")
Whenever you sacrifice a Food, you may search your library for a basic land card and put it onto the battlefield tapped. If you search your library this way, put this creature on the bottom of its owner's library."####;

/// The controller's `action` events in an ordered event log.
fn count_action(events: &[GameEvent], action: PlayerActionKind) -> usize {
    let mut count = 0;
    for event in events {
        if let GameEvent::PlayerPerformedAction {
            player_id,
            action: kind,
            ..
        } = event
        {
            if *player_id == P0 && *kind == action {
                count += 1;
            }
        }
    }
    count
}

/// Index of the controller's first `action` event in an ordered event log.
fn first_action_index(events: &[GameEvent], action: PlayerActionKind) -> Option<usize> {
    for (index, event) in events.iter().enumerate() {
        if let GameEvent::PlayerPerformedAction {
            player_id,
            action: kind,
            ..
        } = event
        {
            if *player_id == P0 && *kind == action {
                return Some(index);
            }
        }
    }
    None
}

// ─────────────────────────── The Hunger Tide Rises ───────────────────────────

fn lore_count(runner: &GameRunner, saga_id: ObjectId) -> u32 {
    runner
        .state()
        .objects
        .get(&saga_id)
        .and_then(|obj| {
            obj.counters(Reader::Outside)
                .get(&CounterType::Lore)
                .copied()
        })
        .unwrap_or(0)
}

/// Park the game so the next precombat main phase belongs to P0 again and CR
/// 715.3c can add the Saga's fourth lore counter (mirrors `issue_5977`).
fn park_for_next_p0_precombat_main(runner: &mut GameRunner) {
    let state = runner.state_mut();
    state.turn_number = 1;
    state.active_player = P0;
    state.phase = Phase::End;
    state.priority_player = P0;
    state.waiting_for = WaitingFor::Priority { player: P0 };
}

fn trigger_chapter_iv_via_saga_lore_counter(runner: &mut GameRunner, saga_id: ObjectId) {
    park_for_next_p0_precombat_main(runner);
    runner.advance_to_phase(Phase::PreCombatMain); // P1 precombat main (turn 2)
    runner.pass_both_players();
    runner.advance_to_phase(Phase::PreCombatMain); // P0 precombat main (turn 3)

    assert_eq!(
        lore_count(runner, saga_id),
        4,
        "CR 715.3c must add the Saga's fourth lore counter before chapter IV fires"
    );
    assert!(
        !runner.state().stack.is_empty(),
        "chapter IV CounterAdded trigger must be on the stack"
    );
}

fn pass_priority_while_legal(runner: &mut GameRunner, events: &mut Vec<GameEvent>) {
    if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        return;
    }
    for _ in 0..2 {
        match runner.act(GameAction::PassPriority) {
            Ok(result) => events.extend(result.events),
            Err(_) => return,
        }
    }
}

fn drain_order_triggers(runner: &mut GameRunner) {
    if matches!(runner.state().waiting_for, WaitingFor::OrderTriggers { .. }) {
        drain_order_triggers_with_identity(runner.state_mut());
    }
}

/// Answer chapter IV's sacrifice and search prompts with public actions. Returns
/// whether the public `SearchChoice` was actually offered (the reach guard).
fn resolve_chapter_iv_choices(
    runner: &mut GameRunner,
    sacrifice: &[ObjectId],
    search_pick: ObjectId,
    events: &mut Vec<GameEvent>,
) -> bool {
    let mut search_offered = false;
    for _ in 0..64 {
        drain_order_triggers(runner);

        let waiting = runner.state().waiting_for.clone();
        match waiting {
            WaitingFor::EffectZoneChoice {
                player,
                count,
                min_count,
                up_to,
                cards,
                ..
            } => {
                assert_eq!(player, P0);
                assert_eq!(min_count, 0, "any number includes zero (CR 107.1c)");
                assert!(up_to, "Sacrifice any number uses variable selection");
                assert!(
                    count >= sacrifice.len(),
                    "eligible sacrifice pool must cover chosen permanents"
                );
                for id in sacrifice {
                    assert!(
                        cards.contains(id),
                        "sacrifice candidate {id:?} must be legal, got {cards:?}"
                    );
                }
                let result = runner
                    .act(GameAction::SelectCards {
                        cards: sacrifice.to_vec(),
                    })
                    .expect("sacrifice selection accepted");
                events.extend(result.events);
                assert_eq!(
                    runner.state().last_effect_count,
                    Some(sacrifice.len() as i32),
                    "sacrificed-this-way count must stamp for the CMC cap"
                );
                for id in sacrifice {
                    assert!(
                        runner.state().players[0].graveyard.contains(id),
                        "sacrificed creature {id:?} must be in graveyard"
                    );
                }
            }
            // CR 608.2d: search every listed zone.
            WaitingFor::ChooseOneOfBranch { player, .. } => {
                assert_eq!(player, P0);
                let result = runner
                    .act(GameAction::ChooseBranch { index: 0 })
                    .expect("the zone choice is accepted");
                events.extend(result.events);
            }
            WaitingFor::SearchChoice {
                player,
                cards,
                count,
                ..
            } => {
                assert_eq!(player, P0);
                assert_eq!(count, 1, "chapter IV finds exactly one creature card");
                assert!(
                    cards.contains(&search_pick),
                    "picked card must be a legal search candidate, got {cards:?}"
                );
                search_offered = true;
                let result = runner
                    .act(GameAction::SelectCards {
                        cards: vec![search_pick],
                    })
                    .expect("search pick resolves the put-step continuation");
                events.extend(result.events);
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => pass_priority_while_legal(runner, events),
            _ => pass_priority_while_legal(runner, events),
        }
    }

    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "chapter IV must finish after the search put (and shuffle when applicable), got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().stack.is_empty(),
        "chapter IV must leave an empty game stack"
    );
    search_offered
}

#[derive(Debug)]
struct HungerOutcome {
    search_offered: bool,
    events: Vec<GameEvent>,
    completed: bool,
}

/// Run chapter IV with two fictional fodder creatures (mana value 3) sacrificed
/// so a mana-value-2 library/graveyard creature is legal. `found` places the
/// printed Grizzly Bears in the library (searchable) or graveyard; `muzzled`
/// adds the printed Mindlock Orb, which removes the library from the search.
fn hunger_tide_case(found: Zone, muzzled: bool) -> (GameRunner, HungerOutcome, ObjectId) {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let fodder_a = scenario
        .add_creature(P0, "Fodder A", 2, 2)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    let fodder_b = scenario
        .add_creature(P0, "Fodder B", 2, 2)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    let saga_id = scenario.add_real_card(P0, SAGA_NAME, Zone::Battlefield, db);
    let finder = scenario.add_real_card(P0, "Grizzly Bears", found, db);
    if muzzled {
        scenario.add_real_card(P1, "Mindlock Orb", Zone::Battlefield, db);
    }
    // CR 704.5b: the Saga helper advances turns, and an empty library would end
    // the game on the first draw step before P0's precombat main. Generic cover
    // cards keep both players alive; they have no card types, so the chapter IV
    // creature search cannot find them.
    const COVER: [&str; 10] = ["Cover Card"; 10];
    scenario.with_library_top(P0, &COVER);
    scenario.with_library_top(P1, &COVER);
    let mut runner = scenario.build();
    // The Saga entered through the production zone pipeline (CR 715.3a, a
    // CR 614.1c replacement, adds its first lore counter); park it at three so
    // the next counter fires chapter IV.
    runner
        .state_mut()
        .objects
        .get_mut(&saga_id)
        .unwrap()
        .counters_mut(Reader::Outside)
        .insert(CounterType::Lore, 3);

    trigger_chapter_iv_via_saga_lore_counter(&mut runner, saga_id);
    let mut events = Vec::new();
    let search_offered =
        resolve_chapter_iv_choices(&mut runner, &[fodder_a, fodder_b], finder, &mut events);
    let completed = runner.state().stack.is_empty()
        && runner.state().resolution_stack.is_empty()
        && matches!(runner.state().waiting_for, WaitingFor::Priority { .. });
    (
        runner,
        HungerOutcome {
            search_offered,
            events,
            completed,
        },
        finder,
    )
}

#[test]
fn hunger_tide_chapter_iv_library_search_shuffles_once_after_a_search() {
    let (runner, outcome, finder) = hunger_tide_case(Zone::Library, false);
    assert!(
        outcome.search_offered,
        "reach guard: chapter IV offered the public search choice"
    );
    assert_eq!(
        runner.state().objects[&finder].zone,
        Zone::Battlefield,
        "the searched creature card enters the battlefield"
    );

    let searched = count_action(&outcome.events, PlayerActionKind::SearchedLibrary);
    let shuffles = count_action(&outcome.events, PlayerActionKind::ShuffledLibrary);
    assert!(searched >= 1, "the library was searched: {outcome:?}");
    assert_eq!(
        shuffles, 1,
        "CR 701.24a: exactly one shuffle for the one library search: {outcome:?}"
    );
    let search_at = first_action_index(&outcome.events, PlayerActionKind::SearchedLibrary)
        .expect("a SearchedLibrary event is logged");
    let shuffle_at = first_action_index(&outcome.events, PlayerActionKind::ShuffledLibrary)
        .expect("a ShuffledLibrary event is logged");
    assert!(
        search_at < shuffle_at,
        "the search precedes the guarded shuffle: {outcome:?}"
    );
    assert!(
        outcome.completed,
        "chapter IV resolves to an empty stack at priority: {outcome:?}"
    );
}

#[test]
fn hunger_tide_chapter_iv_muzzled_graveyard_find_does_not_shuffle() {
    let (runner, outcome, finder) = hunger_tide_case(Zone::Graveyard, true);
    assert!(
        outcome.search_offered,
        "reach guard: the graveyard-only search was offered"
    );
    assert_eq!(
        runner.state().objects[&finder].zone,
        Zone::Battlefield,
        "the graveyard creature card still enters the battlefield"
    );
    assert_eq!(
        count_action(&outcome.events, PlayerActionKind::SearchedLibrary),
        0,
        "CR 701.23a: a muzzled library is not searched: {outcome:?}"
    );
    assert_eq!(
        count_action(&outcome.events, PlayerActionKind::ShuffledLibrary),
        0,
        "CR 701.24a + CR 608.2c: no library search this way, no shuffle: {outcome:?}"
    );
    assert!(
        outcome.completed,
        "chapter IV resolves to an empty stack at priority: {outcome:?}"
    );
}

// ─────────────────────── Synthetic cabbage merchant ─────────────────────────

fn mana_pool() -> Vec<ManaUnit> {
    let mut units = Vec::new();
    for _ in 0..4 {
        units.push(ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]));
    }
    for _ in 0..6 {
        units.push(ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    units
}

fn food_on_battlefield(runner: &GameRunner) -> ObjectId {
    let foods: Vec<ObjectId> = runner
        .state()
        .objects
        .iter()
        .filter(|(_, obj)| {
            obj.zone == Zone::Battlefield
                && obj.controller == P0
                && obj.is_token
                && obj.card_types.subtypes.iter().any(|s| s == "Food")
        })
        .map(|(id, _)| *id)
        .collect();
    assert_eq!(foods.len(), 1, "the ETB creates exactly one Food token");
    foods[0]
}

/// Pass priority until the game stack is empty and the game is back at priority.
fn settle_to_priority(runner: &mut GameRunner, events: &mut Vec<GameEvent>) {
    for _ in 0..32 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "unexpected prompt while settling to priority: {:?}",
            runner.state().waiting_for
        );
        let result = runner
            .act(GameAction::PassPriority)
            .expect("pass priority to settle");
        events.extend(result.events);
    }
    panic!("the game did not settle back to priority");
}

/// The engine's own save/restore pipeline (`PersistedGameState`), not a bare
/// `serde_json::from_str::<GameState>`.
fn round_trip(runner: &GameRunner) -> GameRunner {
    let json = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("state serializes");
    let state = serde_json::from_str::<PersistedGameState>(&json)
        .expect("persisted state decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("persisted state is admissible")
        .finalize_after_rehydration(|_| Ok(()))
        .expect("restored state is publishable");
    GameRunner::from_state(state)
}

#[derive(Debug)]
struct MerchantObs {
    /// The Food activation and the merchant's sacrifice trigger both went on
    /// the stack. Nothing else on this board triggers, so two pushes after
    /// the activation mean the merchant triggered.
    triggered: bool,
    optional_offered: bool,
    /// Some(true/false) once the engine accepted the decision action.
    decision: Option<bool>,
    search_offered: bool,
    searched: usize,
    shuffles: usize,
    merchant_to_library: usize,
    merchant_zone: Option<Zone>,
    land: Option<ObjectId>,
    land_zone: Option<Zone>,
    land_tapped: bool,
    /// Basic lands that moved from the library to the battlefield.
    library_lands_entered: usize,
    completed: bool,
}

/// Answer the accepted search and then drain the parked Food ability. The
/// printed basic land is picked when offered; a fail-to-find prompt is answered
/// with no cards.
fn answer_search_and_settle(
    runner: &mut GameRunner,
    events: &mut Vec<GameEvent>,
    forests: &[ObjectId],
    obs: &mut MerchantObs,
) {
    for _ in 0..32 {
        let waiting = runner.state().waiting_for.clone();
        match waiting {
            WaitingFor::SearchChoice { player, cards, .. } => {
                assert_eq!(player, P0);
                let pick = cards.iter().copied().find(|id| forests.contains(id));
                let selection = match pick {
                    Some(id) => {
                        obs.search_offered = true;
                        vec![id]
                    }
                    None => Vec::new(),
                };
                let result = runner
                    .act(GameAction::SelectCards { cards: selection })
                    .expect("the search selection resolves");
                events.extend(result.events);
                if let Some(id) = pick {
                    obs.land = Some(id);
                }
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    return;
                }
                let result = runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to settle");
                events.extend(result.events);
            }
            other => panic!("unexpected prompt after the may-search: {other:?}"),
        }
    }
    panic!("the search continuation did not settle");
}

fn run_synthetic_merchant_case(
    accept: bool,
    restore_at_optional: bool,
    muzzled: bool,
) -> MerchantObs {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // SYNTHETIC: fictional card built from inline Oracle text. The text mirrors
    // Unlucky Cabbage Merchant's printed ability minus the unparsed trailing
    // "then shuffle"; the printed {1}{G} cost and Human Citizen type line are
    // kept so the production cast flow still runs.
    let merchant = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            SYNTHETIC_CABBAGE_NAME,
            2,
            2,
            SYNTHETIC_CABBAGE_ORACLE,
        )
        .with_subtypes(vec!["Human", "Citizen"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        })
        .id();
    let mut forests = Vec::new();
    for _ in 0..3 {
        forests.push(scenario.add_real_card(P0, "Forest", Zone::Library, db));
    }
    if muzzled {
        scenario.add_real_card(P1, "Mindlock Orb", Zone::Battlefield, db);
    }
    scenario.with_mana_pool(P0, mana_pool());
    let mut runner = scenario.build();
    let mut events = Vec::new();

    // Cast the synthetic card through the production cast pipeline; the pool
    // pays its modeled {1}{G}. The ETB trigger then makes the Food token.
    let cast = runner.cast(merchant).resolve();
    events.extend_from_slice(cast.events());
    assert!(
        matches!(cast.final_waiting_for(), WaitingFor::Priority { .. }),
        "the synthetic merchant spell resolves to priority: {:?}",
        cast.final_waiting_for()
    );
    settle_to_priority(&mut runner, &mut events);
    assert_eq!(
        runner.state().objects[&merchant].zone,
        Zone::Battlefield,
        "the cast synthetic merchant is on the battlefield"
    );
    let food = food_on_battlefield(&runner);
    let activation_start = events.len();

    // The Food's printed "{2}, {T}, Sacrifice this token: You gain 3 life." is
    // ability 0 of the predefined token. The sacrifice is an object cost paid
    // through `.pay_with`, and the {2} comes from the pool. Paying it triggers
    // the merchant's "you may search", which parks when searching is permitted.
    let activation = runner
        .activate(food, 0)
        .pay_with(&[food])
        .stop_at_optional()
        .resolve();
    events.extend_from_slice(activation.events());
    let optional_offered = matches!(
        activation.final_waiting_for(),
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    );
    let mut obs = MerchantObs {
        triggered: false,
        optional_offered,
        decision: None,
        search_offered: false,
        searched: 0,
        shuffles: 0,
        merchant_to_library: 0,
        merchant_zone: None,
        land: None,
        land_zone: None,
        land_tapped: false,
        library_lands_entered: 0,
        completed: false,
    };

    if restore_at_optional {
        runner = round_trip(&runner);
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { player: P0, .. }
            ),
            "the parked may-search restores from PersistedGameState: {:?}",
            runner.state().waiting_for
        );
    }

    if !optional_offered {
        settle_to_priority(&mut runner, &mut events);
    } else if accept {
        let result = runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("accept the may-search");
        events.extend(result.events);
        obs.decision = Some(true);
        answer_search_and_settle(&mut runner, &mut events, &forests, &mut obs);
    } else {
        let result = runner
            .act(GameAction::DecideOptionalEffect { accept: false })
            .expect("decline the may-search");
        events.extend(result.events);
        obs.decision = Some(false);
        settle_to_priority(&mut runner, &mut events);
    }

    obs.triggered = events[activation_start..]
        .iter()
        .filter(|event| matches!(event, GameEvent::StackPushed { .. }))
        .count()
        == 2;
    obs.searched = count_action(&events, PlayerActionKind::SearchedLibrary);
    obs.shuffles = count_action(&events, PlayerActionKind::ShuffledLibrary);
    obs.merchant_to_library = 0;
    obs.library_lands_entered = 0;
    for event in &events {
        if let GameEvent::ZoneChanged {
            object_id,
            from,
            to,
            ..
        } = event
        {
            if *object_id == merchant && *from == Some(Zone::Battlefield) && *to == Zone::Library {
                obs.merchant_to_library += 1;
            }
            if matches!(*from, Some(Zone::Library))
                && *to == Zone::Battlefield
                && forests.contains(object_id)
            {
                obs.library_lands_entered += 1;
            }
        }
    }
    obs.merchant_zone = runner.state().objects.get(&merchant).map(|obj| obj.zone);
    if let Some(land) = obs.land {
        let obj = &runner.state().objects[&land];
        obs.land_zone = Some(obj.zone);
        obs.land_tapped = obj.tapped;
    }
    obs.completed = runner.state().stack.is_empty()
        && runner.state().resolution_stack.is_empty()
        && matches!(runner.state().waiting_for, WaitingFor::Priority { .. });
    obs
}

#[test]
fn synthetic_cabbage_merchant_search_puts_the_land_and_moves_to_library() {
    let o = run_synthetic_merchant_case(true, false, false);
    assert!(
        o.optional_offered,
        "reach guard: the Food sacrifice offered the may-search"
    );
    assert!(
        o.search_offered,
        "reach guard: the accepted may-search offered the basic land"
    );
    assert_eq!(
        o.land_zone,
        Some(Zone::Battlefield),
        "the found basic land enters the battlefield: {o:?}"
    );
    assert!(o.land_tapped, "CR 608.2c: the land enters tapped: {o:?}");
    assert_eq!(
        o.merchant_zone,
        Some(Zone::Library),
        "the searched synthetic merchant moves to its owner's library: {o:?}"
    );
    // The guarded put-on-bottom is asserted as the one battlefield-to-library
    // move; final order is not asserted (the synthetic text omits the printed
    // "then shuffle" tail the parser cannot express, and CR 608.2c / CR 701.24a
    // put the bottom placement before it).
    assert_eq!(
        o.merchant_to_library, 1,
        "exactly one battlefield-to-library move: {o:?}"
    );
    assert!(
        o.searched >= 1,
        "CR 701.23a: the library was searched: {o:?}"
    );
    // The synthetic text ends at the bottom placement, so this row cannot
    // assert a ShuffledLibrary; the real card's printed shuffle is unparsed.
    assert!(o.completed, "the game finished at priority: {o:?}");
}

#[test]
fn synthetic_cabbage_merchant_declining_the_may_search_keeps_it_and_does_not_search() {
    let o = run_synthetic_merchant_case(false, false, false);
    assert!(
        o.optional_offered,
        "reach guard: the Food sacrifice offered the may-search"
    );
    assert!(
        !o.search_offered,
        "the declined may-search offers no search: {o:?}"
    );
    assert_eq!(
        o.merchant_zone,
        Some(Zone::Battlefield),
        "CR 608.2c: a declined may-search leaves the synthetic merchant on the battlefield: {o:?}"
    );
    assert_eq!(
        o.merchant_to_library, 0,
        "no battlefield-to-library move: {o:?}"
    );
    assert_eq!(o.searched, 0, "CR 701.23a: no search: {o:?}");
    assert_eq!(
        o.shuffles, 0,
        "CR 701.24a + CR 608.2c: no search this way, no shuffle: {o:?}"
    );
    assert!(o.completed, "the game finished at priority: {o:?}");
}

#[test]
fn synthetic_cabbage_merchant_muzzled_library_keeps_it_on_the_battlefield() {
    // CR 101.2 + CR 608.2d: Mindlock Orb prevents the may-search from being
    // offered. The merchant stays on the battlefield because no search occurred.
    let o = run_synthetic_merchant_case(true, false, true);
    assert!(
        o.triggered,
        "reach guard: the Food sacrifice triggered the merchant: {o:?}"
    );
    assert!(
        !o.optional_offered,
        "the prohibited may-search is skipped: {o:?}"
    );
    assert_eq!(
        o.decision, None,
        "no optional decision was submitted: {o:?}"
    );
    assert_eq!(
        o.searched, 0,
        "CR 701.23a: Mindlock Orb prevents the library search: {o:?}"
    );
    assert_eq!(
        o.shuffles, 0,
        "CR 701.24a + CR 608.2c: no library search this way, no shuffle: {o:?}"
    );
    assert_eq!(
        o.merchant_zone,
        Some(Zone::Battlefield),
        "CR 608.2c: the gate keeps the synthetic merchant on the battlefield: {o:?}"
    );
    assert_eq!(
        o.merchant_to_library, 0,
        "no battlefield-to-library move: {o:?}"
    );
    assert!(
        !o.search_offered,
        "the muzzled search offers no basic land: {o:?}"
    );
    assert_eq!(
        o.library_lands_entered, 0,
        "no basic land entered from the library: {o:?}"
    );
    assert!(o.completed, "the game finished at priority: {o:?}");
}

#[test]
fn synthetic_cabbage_merchant_round_trip_at_the_optional_choice_preserves_the_outcome() {
    let o = run_synthetic_merchant_case(true, true, false);
    assert!(
        o.optional_offered,
        "reach guard: the Food sacrifice offered the may-search"
    );
    assert!(
        o.search_offered,
        "reach guard: the restored may-search offers the basic land"
    );
    assert_eq!(
        o.land_zone,
        Some(Zone::Battlefield),
        "the found basic land enters the battlefield after restore: {o:?}"
    );
    assert!(o.land_tapped, "CR 608.2c: the land enters tapped: {o:?}");
    assert_eq!(
        o.merchant_zone,
        Some(Zone::Library),
        "the restored search still moves the synthetic merchant to its library: {o:?}"
    );
    assert_eq!(
        o.merchant_to_library, 1,
        "exactly one battlefield-to-library move: {o:?}"
    );
    assert!(
        o.searched >= 1,
        "CR 701.23a: the restored search still searches the library: {o:?}"
    );
    assert!(o.completed, "the game finished at priority: {o:?}");
}

// ─────────────────────────── Guidelight Pathmaker ────────────────────────────

const PATHMAKER_NAME: &str = "Guidelight Pathmaker";
const PATHMAKER_SMALL_ARTIFACT: &str = "Ornithopter";
const PATHMAKER_LARGE_ARTIFACT: &str = "Darksteel Ingot";

/// The printed {4}{W}{U} paid from the scenario pool.
fn pathmaker_mana_pool() -> Vec<ManaUnit> {
    let mut units = Vec::new();
    for _ in 0..4 {
        units.push(ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    units.push(ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]));
    units.push(ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]));
    units
}

/// Cast the printed Vehicle from hand (CR 601) and pass priority until its ETB
/// may-search parks at `OptionalEffectChoice` or the trigger settles at priority.
fn cast_pathmaker_to_may_search(
    runner: &mut GameRunner,
    pathmaker: ObjectId,
) -> (Vec<GameEvent>, bool) {
    let mut events = Vec::new();
    let mut triggered = false;
    runner.cast(pathmaker).commit();
    for _ in 0..16 {
        triggered |= runner.state().stack.iter().any(|entry| {
            entry.source_id == pathmaker
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        });
        if matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ) {
            return (events, triggered);
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "unexpected prompt before the ETB may-search: {:?}",
            runner.state().waiting_for
        );
        if runner.state().stack.is_empty() && runner.state().resolution_stack.is_empty() {
            return (events, triggered);
        }
        let result = runner
            .act(GameAction::PassPriority)
            .expect("pass priority to resolve the Vehicle and its ETB");
        events.extend(result.events);
    }
    panic!("the ETB may-search neither offered a choice nor settled");
}

#[derive(Debug)]
struct PathmakerObs {
    /// The Vehicle's ETB trigger went on the stack.
    triggered: bool,
    optional_offered: bool,
    search_offered: bool,
    searched: usize,
    shuffles: usize,
    search_before_shuffle: bool,
    /// The trigger executed its `SearchLibrary` instruction.
    search_effect_resolved: bool,
    found_zone: Option<Zone>,
    completed: bool,
}

fn run_pathmaker_case(found_name: &str, accept: bool, muzzled: bool) -> PathmakerObs {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let pathmaker = scenario.add_real_card(P0, PATHMAKER_NAME, Zone::Hand, db);
    let found = scenario.add_real_card(P0, found_name, Zone::Library, db);
    if muzzled {
        scenario.add_real_card(P1, "Mindlock Orb", Zone::Battlefield, db);
    }
    scenario.with_mana_pool(P0, pathmaker_mana_pool());
    let mut runner = scenario.build();

    let (mut events, triggered) = cast_pathmaker_to_may_search(&mut runner, pathmaker);
    let optional_offered = matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    );
    let mut search_offered = false;
    if optional_offered && accept {
        let result = runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("accept the may-search");
        events.extend(result.events);
        for _ in 0..32 {
            match runner.state().waiting_for.clone() {
                WaitingFor::SearchChoice { player, cards, .. } => {
                    assert_eq!(player, P0);
                    assert!(
                        cards.contains(&found),
                        "the library artifact must be a legal search pick, got {cards:?}"
                    );
                    search_offered = true;
                    let result = runner
                        .act(GameAction::SelectCards { cards: vec![found] })
                        .expect("the search pick resolves the destination and guard");
                    events.extend(result.events);
                }
                WaitingFor::Priority { .. } => {
                    if runner.state().stack.is_empty() && runner.state().resolution_stack.is_empty()
                    {
                        break;
                    }
                    let result = runner
                        .act(GameAction::PassPriority)
                        .expect("pass priority after the search");
                    events.extend(result.events);
                }
                other => panic!("unexpected prompt after accepting the may-search: {other:?}"),
            }
        }
    } else if optional_offered {
        let result = runner
            .act(GameAction::DecideOptionalEffect { accept: false })
            .expect("decline the may-search");
        events.extend(result.events);
        settle_to_priority(&mut runner, &mut events);
    }

    let searched = count_action(&events, PlayerActionKind::SearchedLibrary);
    let shuffles = count_action(&events, PlayerActionKind::ShuffledLibrary);
    let search_before_shuffle = matches!(
        (
            first_action_index(&events, PlayerActionKind::SearchedLibrary),
            first_action_index(&events, PlayerActionKind::ShuffledLibrary),
        ),
        (Some(search_at), Some(shuffle_at)) if search_at < shuffle_at
    );
    let search_effect_resolved = events.iter().any(|event| {
        matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::SearchLibrary,
                source_id,
                ..
            } if *source_id == pathmaker
        )
    });

    PathmakerObs {
        triggered,
        optional_offered,
        search_offered,
        searched,
        shuffles,
        search_before_shuffle,
        search_effect_resolved,
        found_zone: runner.state().objects.get(&found).map(|obj| obj.zone),
        completed: runner.state().stack.is_empty()
            && runner.state().resolution_stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
    }
}

/// (1) A printed artifact with mana value 2 or less enters the battlefield, and
/// exactly one library search precedes exactly one guarded shuffle.
#[test]
fn guidelight_pathmaker_search_puts_a_cheap_artifact_onto_the_battlefield_and_shuffles_once() {
    let o = run_pathmaker_case(PATHMAKER_SMALL_ARTIFACT, true, false);
    assert!(
        o.optional_offered,
        "reach guard: the ETB may-search was offered: {o:?}"
    );
    assert!(
        o.search_offered,
        "reach guard: the accepted search offered the artifact: {o:?}"
    );
    assert_eq!(
        o.found_zone,
        Some(Zone::Battlefield),
        "CR 608.2c: a mana value 2-or-less artifact enters the battlefield: {o:?}"
    );
    assert!(
        o.completed,
        "the trigger resolves to an empty stack at priority: {o:?}"
    );
    assert_eq!(
        o.searched, 1,
        "CR 701.23a: exactly one library search is recorded: {o:?}"
    );
    assert_eq!(
        o.shuffles, 1,
        "CR 701.24a: exactly one guarded shuffle: {o:?}"
    );
    assert!(
        o.search_before_shuffle,
        "the search precedes the guarded shuffle (CR 608.2c): {o:?}"
    );
}

/// (2) A printed artifact with mana value 3 or more takes the printed else
/// branch to hand, and the else branch still shuffles exactly once.
///
/// Discriminating: if the parsed guard sentence (its `Shuffle` sub-ability) is
/// not stamped into `else_ability` — the committed fixture's
/// `/triggers/0/execute/sub_ability/else_ability/sub_ability` — the hand branch
/// reaches no `Shuffle` node, so this row's one-shuffle assertion fails even
/// though the search happened.
#[test]
fn guidelight_pathmaker_search_moves_an_expensive_artifact_to_hand_and_the_else_branch_shuffles_once(
) {
    let o = run_pathmaker_case(PATHMAKER_LARGE_ARTIFACT, true, false);
    assert!(
        o.optional_offered,
        "reach guard: the ETB may-search was offered: {o:?}"
    );
    assert!(
        o.search_offered,
        "reach guard: the accepted search offered the artifact: {o:?}"
    );
    assert_eq!(
        o.found_zone,
        Some(Zone::Hand),
        "CR 608.2c: a mana value 3-or-more artifact takes the else branch to hand: {o:?}"
    );
    assert!(
        o.completed,
        "the trigger resolves to an empty stack at priority: {o:?}"
    );
    assert_eq!(
        o.searched, 1,
        "CR 701.23a: exactly one library search is recorded: {o:?}"
    );
    assert_eq!(
        o.shuffles, 1,
        "the else-branch shuffle is reached through else_ability: {o:?}"
    );
    assert!(
        o.search_before_shuffle,
        "the search precedes the guarded shuffle (CR 608.2c): {o:?}"
    );
}

/// (3) Declining the optional search: no search, no shuffle, completion.
#[test]
fn guidelight_pathmaker_declining_the_may_search_does_not_search_or_shuffle() {
    let o = run_pathmaker_case(PATHMAKER_SMALL_ARTIFACT, false, false);
    assert!(
        o.optional_offered,
        "reach guard: the ETB may-search was offered: {o:?}"
    );
    assert!(
        o.completed,
        "CR 608.2d: the decline settles to priority: {o:?}"
    );
    assert!(
        !o.search_offered,
        "the declined may-search offers no pick: {o:?}"
    );
    assert!(
        !o.search_effect_resolved,
        "the declined trigger runs no SearchLibrary instruction: {o:?}"
    );
    assert_eq!(o.searched, 0, "CR 701.23a: no search: {o:?}");
    assert_eq!(
        o.shuffles, 0,
        "CR 701.24a + CR 608.2c: no search this way, no shuffle: {o:?}"
    );
    assert_eq!(
        o.found_zone,
        Some(Zone::Library),
        "no destination moved the card: {o:?}"
    );
}

/// (4) CR 101.2 + CR 608.2d: Mindlock Orb prevents the may-search from being
/// offered. The trigger settles without a search or a guarded shuffle.
#[test]
fn guidelight_pathmaker_muzzled_search_does_not_shuffle() {
    let o = run_pathmaker_case(PATHMAKER_SMALL_ARTIFACT, true, true);
    assert!(
        o.triggered,
        "reach guard: the Vehicle's ETB triggered: {o:?}"
    );
    assert!(
        !o.optional_offered,
        "the prohibited ETB may-search is skipped: {o:?}"
    );
    assert!(
        o.completed,
        "the muzzled trigger settles to priority: {o:?}"
    );
    assert!(
        !o.search_offered,
        "CR 701.23a: Mindlock Orb removes the library, so no pick is offered: {o:?}"
    );
    assert!(
        !o.search_effect_resolved,
        "the prohibited search instruction did not run: {o:?}"
    );
    assert_eq!(
        o.searched, 0,
        "CR 701.23a: Mindlock Orb prevents the library search: {o:?}"
    );
    assert_eq!(
        o.shuffles, 0,
        "CR 701.24a + CR 608.2c: no search this way, no shuffle: {o:?}"
    );
    assert_eq!(
        o.found_zone,
        Some(Zone::Library),
        "no branch moved the found card: {o:?}"
    );
}
