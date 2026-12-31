//! Game log privacy, naming and dedupe across the cast, activation and elimination pipelines.

use crate::support::shared_card_db;
use engine::game::casting::spell_objects_available_to_cast;
use engine::game::combat::AttackTarget;
use engine::game::effects::search_library::is_zone_choice;
use engine::game::engine::{apply_with_rejection, select_priority_passing_mode};
use engine::game::game_object::{AttachTarget, BackFaceData, DisplaySource};
use engine::game::log::resolve_log_entries;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::game::visibility::{filter_events_for_viewer, filter_state_for_viewer};
use engine::types::ability::{
    AbilityDefinition, AbilityKind, CardPlayMode, CastingPermission, Duration, Effect,
    PlayFromExileProvenance, QuantityExpr, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::card::TokenImageRef;
use engine::types::card_type::{CardType, CoreType};
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PlayerActionKind, StackResolutionOutcome};
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    ActionResult, AutoPassRequest, CastPaymentMode, CastingVariant, ExileLinkKind, FaceState,
    GameState, LookGrant, PersistedGameState, PersistedRestoreError, PersistedRestoreFinalization,
    PriorityPassingMode, StackEntryKind, TriggerSourceContext, TurnBoundary, WaitingFor,
};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::keywords::{Keyword, WardCost};
use engine::types::log::{GameLogEntry, LogSegment, LogVisibility};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::CastFrequency;
use engine::types::zones::{EtbTapState, Zone};
use engine::types::ActionRejectionCode;
use serde_json::Value;

const P2: PlayerId = PlayerId(2);
const SPECTATOR: PlayerId = PlayerId(u8::MAX);
const EXILE_HAND_THEN_DRAW: &str = "Exile all cards from target player's hand, then that player draws a card. That player loses 1 life.";

fn names(entry: &GameLogEntry, id: ObjectId) -> bool {
    entry.segments.iter().any(
        |segment| matches!(segment, LogSegment::CardName { object_id, .. } if *object_id == id),
    )
}

fn entries_naming(entries: &[GameLogEntry], id: ObjectId) -> Vec<&GameLogEntry> {
    entries.iter().filter(|entry| names(entry, id)).collect()
}

fn is_move_line(
    entry: &GameLogEntry,
    id: ObjectId,
    from: Zone,
    to: Zone,
    expected_name: Option<&str>,
) -> bool {
    matches!(
        entry.segments.as_slice(),
        [
            LogSegment::CardName { object_id, name },
            LogSegment::Text(moves),
            LogSegment::Zone(logged_from),
            LogSegment::Text(_),
            LogSegment::Zone(logged_to),
        ] if *object_id == id && moves == " moves from " && *logged_from == from && *logged_to == to && expected_name.is_none_or(|n| name == n)
    )
}

fn has_loss_line(entries: &[GameLogEntry], player: PlayerId, expected: &str) -> bool {
    entries.iter().any(|entry| {
        matches!(
            entry.segments.as_slice(),
            [LogSegment::PlayerName { player_id, .. }, LogSegment::Text(text)]
                if *player_id == player && text == expected
        )
    })
}

fn has_resolution_line(entries: &[GameLogEntry], spell: ObjectId) -> bool {
    entries.iter().any(|entry| {
        matches!(
            entry.segments.as_slice(),
            [LogSegment::CardName { object_id, .. }, LogSegment::Text(text)]
                if *object_id == spell && text == "'s effect resolves"
        )
    })
}

/// The moves of `id` whose record names it `name`.
fn named_moves(events: &[GameEvent], id: ObjectId, name: &str) -> Vec<(Zone, Zone)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                from: Some(from),
                to,
                record,
            } if *object_id == id && record.name == name => Some((*from, *to)),
            _ => None,
        })
        .collect()
}

/// The moves of `id` named `name` that `viewer` receives on the raw event channel.
fn viewer_named_moves(
    events: &[GameEvent],
    state: &GameState,
    viewer: PlayerId,
    id: ObjectId,
    name: &str,
) -> Vec<(Zone, Zone)> {
    named_moves(&filter_events_for_viewer(events, state, viewer), id, name)
}

fn event_position(result: &ActionResult, predicate: impl Fn(&GameEvent) -> bool) -> Option<usize> {
    result.events.iter().position(predicate)
}

fn move_position(result: &ActionResult, id: ObjectId, from: Zone, to: Zone) -> Option<usize> {
    event_position(result, |event| {
        matches!(event, GameEvent::ZoneChanged { object_id, from: Some(f), to: t, .. }
            if *object_id == id && *f == from && *t == to)
    })
}

fn eliminated_position(result: &ActionResult, player: PlayerId) -> Option<usize> {
    event_position(
        result,
        |event| matches!(event, GameEvent::PlayerEliminated { player_id } if *player_id == player),
    )
}

fn turn_started_position(result: &ActionResult) -> Option<usize> {
    event_position(result, |event| {
        matches!(event, GameEvent::TurnStarted { .. })
    })
}

fn pass_until_elimination(runner: &mut GameRunner, mut result: ActionResult) -> ActionResult {
    for _ in 0..6 {
        if eliminated_position(&result, P2).is_some() {
            return result;
        }
        result = runner.act(GameAction::PassPriority).unwrap();
    }
    panic!("no elimination batch; waiting for {:?}", result.waiting_for);
}

fn arm_auto_pass_and_reach_end_step(runner: &mut GameRunner) {
    runner.act(GameAction::PassPriority).unwrap();
    for player in [P1, P2] {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: holder } if holder == player
        ));
        runner
            .act(GameAction::SetAutoPass {
                mode: AutoPassRequest::UntilTurnBoundary {
                    until: TurnBoundary::MyNextTurnStart,
                    first_pass: Default::default(),
                },
            })
            .unwrap();
    }
    while runner.state().phase != Phase::End {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ));
        runner.act(GameAction::PassPriority).unwrap();
    }
}

/// CR 400.2 + CR 701.17c: a card leaving the library face up into a public zone is public.
#[test]
fn library_departures_into_public_zones_are_logged() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let milled = scenario.add_card_to_library_top(P0, "Probe Milled");
    let mill = scenario
        .add_spell_to_hand_from_oracle(P0, "Probe Mill", false, "Mill a card.")
        .id();
    let mut runner = scenario.build();
    let before = runner.state().clone();
    let outcome = runner.cast(mill).resolve();
    outcome.assert_zone(&[milled], Zone::Graveyard);
    let entries = resolve_log_entries(outcome.events(), &before, outcome.state());
    let milled_entries = entries_naming(&entries, milled);
    assert_eq!(milled_entries.len(), 1, "{entries:?}");
    assert!(is_move_line(
        milled_entries[0],
        milled,
        Zone::Library,
        Zone::Graveyard,
        None
    ));

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let found = scenario.add_card_to_library_top(P0, "Probe Found");
    let search = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Probe Search",
            false,
            "Search your library for a card, put it onto the battlefield, then shuffle.",
        )
        .id();
    let mut runner = scenario.build();
    let before = runner.state().clone();
    let outcome = runner.cast(search).search_first_legal().resolve();
    outcome.assert_zone(&[found], Zone::Battlefield);
    let entries = resolve_log_entries(outcome.events(), &before, outcome.state());
    assert!(entries.iter().any(|entry| is_move_line(
        entry,
        found,
        Zone::Library,
        Zone::Battlefield,
        None
    )));
}

/// CR 406.3 + CR 400.2: face-down exile and a draw keep the card's identity out of the public log.
#[test]
fn face_down_exile_and_draw_stay_unnamed() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let hidden = scenario.add_card_to_library_top(P0, "Probe Hidden Top");
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Probe Hideaway",
            false,
            "Exile the top card of your library face down.",
        )
        .id();
    let mut runner = scenario.build();
    let before = runner.state().clone();
    let outcome = runner.cast(spell).resolve();
    outcome.assert_zone(&[hidden], Zone::Exile);
    assert!(outcome.state().objects[&hidden].face_down);
    let entries = resolve_log_entries(outcome.events(), &before, outcome.state());
    assert!(has_resolution_line(&entries, spell), "{entries:?}");
    assert!(entries_naming(&entries, hidden).is_empty(), "{entries:?}");

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let drawn = scenario.add_card_to_library_top(P0, "Probe Drawn");
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Probe Draw", false, "Draw a card.")
        .id();
    let mut runner = scenario.build();
    let before = runner.state().clone();
    let outcome = runner.cast(spell).resolve();
    outcome.assert_zone(&[drawn], Zone::Hand);
    let entries = resolve_log_entries(outcome.events(), &before, outcome.state());
    assert!(has_resolution_line(&entries, spell), "{entries:?}");
    assert!(entries
        .iter()
        .filter(|entry| entry.presentation.visibility == LogVisibility::Public)
        .all(|entry| !names(entry, drawn)));
}

const DISCOVER: &str = "Look at the top five cards of your library. Exile one of them face down and put the rest on the bottom of your library in a random order. You may cast the exiled card without paying its mana cost if it's an instant spell with mana value 2 or less. If you don't, put that card into your hand.";

/// CR 406.3: a card leaving face-down exile for a hidden zone is not revealed.
#[test]
fn discover_decline_keeps_the_card_unnamed() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for index in 0..4 {
        scenario.add_card_to_library_top(P0, &format!("Probe Deck {index}"));
    }
    let found = scenario.add_card_to_library_top(P0, "Probe Discovered");
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Probe Discover", false, DISCOVER)
        .id();
    let mut runner = scenario.build();
    let _ = runner.cast(spell).commit();
    for _ in [P0, P1] {
        runner.act(GameAction::PassPriority).unwrap();
    }
    let chosen = runner
        .act(GameAction::SelectCards { cards: vec![found] })
        .unwrap();
    assert!(move_position(&chosen, found, Zone::Library, Zone::Exile).is_some());

    let declined = runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .unwrap();

    assert!(move_position(&declined, found, Zone::Exile, Zone::Hand).is_some());
    assert_eq!(runner.state().objects[&found].zone, Zone::Hand);
    let exile_to_hand = vec![(Zone::Exile, Zone::Hand)];
    assert_eq!(
        named_moves(&declined.events, found, "Probe Discovered"),
        exile_to_hand
    );
    for viewer in [P1, SPECTATOR] {
        assert!(viewer_named_moves(
            &declined.events,
            runner.state(),
            viewer,
            found,
            "Probe Discovered"
        )
        .is_empty());
    }
    assert_eq!(
        viewer_named_moves(
            &declined.events,
            runner.state(),
            P0,
            found,
            "Probe Discovered"
        ),
        exile_to_hand
    );
    assert!(declined.log_entries.iter().any(|entry| matches!(
        entry.segments.as_slice(),
        [LogSegment::CardName { object_id, .. }, LogSegment::Text(text)]
            if *object_id == spell && text == "'s effect resolves"
    )));
    assert!(
        entries_naming(&declined.log_entries, found).is_empty(),
        "{:?}",
        declined.log_entries
    );
}

/// CR 400.2 + CR 406.3: cards exiled face up from the library are public.
#[test]
fn face_up_library_exile_stays_named() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let second = scenario.add_card_to_library_top(P0, "Probe Second");
    let top = scenario.add_card_to_library_top(P0, "Probe Top");
    let spell = scenario
        .add_spell_to_hand(P0, "Probe Light Up", false)
        .from_oracle_text_with_keywords(
            &["Spectacle"],
            "Spectacle {R} (You may cast this spell for its spectacle cost rather than its mana cost if an opponent lost life this turn.)\nExile the top two cards of your library. Until the end of your next turn, you may play those cards.",
        )
        .id();
    let mut runner = scenario.build();
    let _ = runner.cast(spell).commit();
    let mut resolved = None;
    for _ in 0..4 {
        let result = runner.act(GameAction::PassPriority).unwrap();
        if move_position(&result, top, Zone::Library, Zone::Exile).is_some() {
            resolved = Some(result);
            break;
        }
    }
    let resolved = resolved.expect("no resolution batch");
    let state = runner.state();
    let entries = &resolved.log_entries;
    for id in [top, second] {
        assert_eq!(state.objects[&id].zone, Zone::Exile);
        assert!(!state.objects[&id].face_down);
        let naming = entries_naming(entries, id);
        assert_eq!(naming.len(), 1, "{entries:?}");
        assert!(is_move_line(
            naming[0],
            id,
            Zone::Library,
            Zone::Exile,
            None
        ));
    }
}

/// CR 800.4a: the leaving player's hidden cards leave the game without being revealed.
#[test]
fn eliminated_players_hidden_cards_stay_unnamed() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let hand = scenario.add_card_to_hand(P2, "Probe Hand");
    let library = scenario.add_card_to_library_top(P2, "Probe Library");
    let face_down = scenario
        .add_creature_to_exile(P2, "Probe Face Down", 2, 2)
        .id();
    let graveyard = scenario
        .add_creature_to_graveyard(P2, "Probe Graveyard", 2, 2)
        .id();
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&face_down)
        .unwrap()
        .face_down = true;

    let result = runner.act(GameAction::Concede { player_id: P2 }).unwrap();

    for id in [hand, library] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Exile);
    }
    let entries = &result.log_entries;
    assert!(entries.iter().any(|entry| is_move_line(
        entry,
        graveyard,
        Zone::Graveyard,
        Zone::Exile,
        None
    )));
    for id in [hand, library, face_down] {
        assert!(entries_naming(entries, id).is_empty(), "{entries:?}");
    }
    assert!(entries.iter().all(|entry| {
        let zones: Vec<_> = entry
            .segments
            .iter()
            .filter_map(|segment| match segment {
                LogSegment::Zone(zone) => Some(zone),
                _ => None,
            })
            .collect();
        !(zones.len() == 2 && zones[0] == zones[1])
    }));
    assert!(has_loss_line(entries, P2, " loses the game: concession"));
}

/// CR 800.4a: only the sweep's moves are hidden; the leaver's own face-up exile earlier in the
/// same batch stays public.
#[test]
fn leavers_same_batch_face_up_exile_is_logged() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P2, 1);
    let kept = scenario.add_card_to_hand(P2, "Probe Kept");
    let deep = scenario.add_card_to_library_top(P2, "Probe Deep");
    let drawn = scenario.add_card_to_library_top(P2, "Probe Drawn");
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Probe Exile Hand", false, EXILE_HAND_THEN_DRAW)
        .id();
    let mut runner = scenario.build();
    let _ = runner.cast(spell).target_player(P2).commit();
    let first = runner.act(GameAction::PassPriority).unwrap();
    let result = pass_until_elimination(&mut runner, first);

    assert!(move_position(&result, kept, Zone::Hand, Zone::Exile).is_some());
    assert!(move_position(&result, drawn, Zone::Hand, Zone::Exile).is_some());
    assert!(move_position(&result, deep, Zone::Library, Zone::Exile).is_some());
    assert_eq!(turn_started_position(&result), None);

    let entries = &result.log_entries;
    let kept_entries = entries_naming(entries, kept);
    assert_eq!(kept_entries.len(), 1, "{entries:?}");
    assert!(is_move_line(
        kept_entries[0],
        kept,
        Zone::Hand,
        Zone::Exile,
        None
    ));
    assert!(entries_naming(entries, drawn).is_empty(), "{entries:?}");
    assert!(entries_naming(entries, deep).is_empty(), "{entries:?}");
    assert!(has_loss_line(
        entries,
        P2,
        " loses the game: life total at 0 or less"
    ));
}

/// CR 800.4a + CR 800.4j: the sweep stays hidden when the same action carries play into the
/// next turn.
#[test]
fn turn_crossing_elimination_keeps_hidden_cards_unnamed() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let hand = scenario.add_card_to_hand(P0, "Probe Hand");
    let library = scenario.add_card_to_library_top(P0, "Probe Library");
    let mut runner = scenario.build();
    arm_auto_pass_and_reach_end_step(&mut runner);

    let result = runner.act(GameAction::Concede { player_id: P0 }).unwrap();

    assert!(move_position(&result, hand, Zone::Hand, Zone::Exile).is_some());
    assert!(move_position(&result, library, Zone::Library, Zone::Exile).is_some());
    let eliminated = eliminated_position(&result, P0).expect("P0 eliminated in this batch");
    assert!(turn_started_position(&result).is_some_and(|turn_start| eliminated < turn_start));

    let entries = &result.log_entries;
    assert!(entries_naming(entries, hand).is_empty(), "{entries:?}");
    assert!(entries_naming(entries, library).is_empty(), "{entries:?}");
    assert!(has_loss_line(entries, P0, " loses the game: concession"));
}

/// Pins a known limit: in a turn segment the batch leaves through a turn start, the leaver's own
/// face-up exile before their elimination is hidden too, because the journal that tells it apart
/// from the sweep is cleared at turn start and one batch may cross it. This assertion is expected
/// to fail once the log is resolved per turn segment.
#[test]
fn turn_crossing_elimination_hides_leavers_face_up_exile() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P2, 1);
    let kept = scenario.add_card_to_hand(P2, "Probe Kept");
    scenario.add_card_to_library_top(P2, "Probe Deep");
    scenario.add_card_to_library_top(P2, "Probe Drawn");
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Probe Exile Hand", true, EXILE_HAND_THEN_DRAW)
        .id();
    let mut runner = scenario.build();
    arm_auto_pass_and_reach_end_step(&mut runner);
    let _ = runner.cast(spell).target_player(P2).commit();
    let armed = runner
        .act(GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
                first_pass: Default::default(),
            },
        })
        .unwrap();
    let result = pass_until_elimination(&mut runner, armed);

    let kept_move = move_position(&result, kept, Zone::Hand, Zone::Exile).expect("kept exiled");
    let eliminated = eliminated_position(&result, P2).unwrap();
    let turn_start = turn_started_position(&result).expect("batch crosses a turn start");
    assert!(kept_move < eliminated && eliminated < turn_start);

    assert!(
        has_loss_line(
            &result.log_entries,
            P2,
            " loses the game: life total at 0 or less"
        ),
        "{:?}",
        result.log_entries
    );
    assert!(
        entries_naming(&result.log_entries, kept).is_empty(),
        "{:?}",
        result.log_entries
    );
}

fn adventure_face() -> BackFaceData {
    BackFaceData {
        is_swap_snapshot: false,
        trigger_printed_origins: Vec::new(),
        name: "Probe Adventure Face".to_string(),
        power: None,
        toughness: None,
        loyalty: None,
        printed_loyalty: None,
        defense: None,
        card_types: {
            let mut card_type = CardType::default();
            card_type.core_types.push(CoreType::Instant);
            card_type.subtypes.push("Adventure".to_string());
            card_type
        },
        mana_cost: ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 1,
        },
        keywords: Vec::new(),
        abilities: vec![AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::DealDamage {
                amount: QuantityExpr::Fixed { value: 2 },
                target: TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
        )],
        trigger_definitions: Default::default(),
        replacement_definitions: Default::default(),
        static_definitions: Default::default(),
        color: vec![ManaColor::Red],
        printed_ref: None,
        modal: None,
        additional_cost: None,
        strive_cost: None,
        casting_restrictions: Vec::new(),
        casting_options: Vec::new(),
        layout_kind: None,
        parse_warnings: vec![],
    }
}

/// CR 400.7 + CR 716.4: lines about the Adventure spell name the face it had on the stack, not
/// the creature it becomes in exile.
#[test]
fn adventure_resolution_names_the_adventure_face() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let card = scenario
        .add_creature_to_hand(P0, "Probe Creature Face", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 2,
        })
        .id();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, Vec::new()); 2],
    );
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&card).unwrap().back_face = Some(adventure_face());
    let before = runner.state().clone();
    let outcome = runner
        .cast(card)
        .adventure_face(false)
        .target_player(P1)
        .resolve();
    outcome.assert_zone(&[card], Zone::Exile);
    let entries = resolve_log_entries(outcome.events(), &before, outcome.state());
    let card_name = |entry: &GameLogEntry| match entry.segments.first() {
        Some(LogSegment::CardName { name, object_id }) if *object_id == card => Some(name.clone()),
        _ => None,
    };
    let text_after_card = |entry: &GameLogEntry, expected: &str| matches!(entry.segments.get(1), Some(LogSegment::Text(text)) if text == expected);

    let damage = entries
        .iter()
        .find(|entry| text_after_card(entry, " deals "))
        .and_then(card_name);
    let effect = entries
        .iter()
        .find(|entry| text_after_card(entry, "'s effect resolves"))
        .and_then(card_name);
    let exile = entries
        .iter()
        .find(|entry| is_move_line(entry, card, Zone::Stack, Zone::Exile, None))
        .and_then(card_name);
    assert_eq!(
        damage.as_deref(),
        Some("Probe Adventure Face"),
        "{entries:?}"
    );
    assert_eq!(
        effect.as_deref(),
        Some("Probe Adventure Face"),
        "{entries:?}"
    );
    assert_eq!(exile.as_deref(), Some("Probe Creature Face"), "{entries:?}");
}

#[test]
fn tagged_activation_logs_one_line() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bear = scenario.add_creature(P0, "Probe Bear", 2, 2).id();
    let sword = scenario
        .add_artifact_from_oracle(P0, "Probe Sword", "Equip {0}")
        .with_subtypes(vec!["Equipment"])
        .id();
    let mut runner = scenario.build();
    let before = runner.state().clone();
    let outcome = runner.activate(sword, 0).target_object(bear).resolve();

    assert_eq!(
        outcome.state().objects[&sword].attached_to,
        Some(AttachTarget::Object(bear))
    );
    assert!(outcome
        .events()
        .iter()
        .any(|event| matches!(event, GameEvent::AbilityActivated { source_id, .. } if *source_id == sword)));
    assert!(outcome.events().iter().any(|event| matches!(
        event,
        GameEvent::KeywordAbilityActivated { source_id, .. } if *source_id == sword
    )));

    let entries = resolve_log_entries(outcome.events(), &before, outcome.state());
    let activation_lines = |label: &str| {
        entries
            .iter()
            .filter(|entry| {
                names(entry, sword)
                    && entry
                        .segments
                        .iter()
                        .any(|segment| matches!(segment, LogSegment::Text(text) if text == label))
            })
            .count()
    };
    assert_eq!(activation_lines(" activates equip: "), 1, "{entries:?}");
    assert_eq!(activation_lines(" activates ability: "), 0, "{entries:?}");
}

const BROODLORD: &str = "Convoke\nFlying\nWhen this creature enters, search your library for a card, exile it face down, then shuffle. For as long as that card remains exiled, you may play it.\nSpells you cast from exile have convoke.";
const WORD_OF_SEIZING: &str = "Split second (As long as this spell is on the stack, players can't cast spells or activate abilities that aren't mana abilities.)\nUntap target permanent and gain control of it until end of turn. It gains haste until end of turn.";
const AVACYN: &str = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)\nI — Search your library for a card, exile it face down, then shuffle.\nII — Turn the exiled card face up. If it's a creature card, you lose life equal to its mana value.\nIII — You may put the exiled card onto the battlefield if it's a creature card. If you don't put it onto the battlefield, put it into its owner's hand.";

fn view_name(state: &GameState, viewer: PlayerId, id: ObjectId) -> String {
    filter_state_for_viewer(state, viewer).objects[&id]
        .name
        .clone()
}

fn left_library_for_exile(events: &[GameEvent], id: ObjectId) -> bool {
    events.iter().any(|event| {
        matches!(event, GameEvent::ZoneChanged { object_id, from: Some(Zone::Library), to: Zone::Exile, .. } if *object_id == id)
    })
}

fn shuffled_library(events: &[GameEvent], player: PlayerId) -> bool {
    events.iter().any(|event| {
        matches!(event, GameEvent::PlayerPerformedAction { player_id, action: PlayerActionKind::ShuffledLibrary, .. } if *player_id == player)
    })
}

fn fill_libraries(scenario: &mut GameScenario, players: &[PlayerId]) {
    for &player in players {
        for i in 0..6 {
            scenario.add_card_to_library_top(player, &format!("Probe Filler {i}"));
        }
    }
}

fn add_free_instant(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    keywords: &[&str],
    text: &str,
) -> ObjectId {
    scenario
        .add_spell_to_hand(player, name, true)
        .from_oracle_text_with_keywords(keywords, text)
        .with_mana_cost(ManaCost::zero())
        .id()
}

/// Passes priority until `player` holds it.
fn pass_priority_to(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..8 {
        if runner.state().priority_player == player
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert_eq!(runner.state().priority_player, player);
}

/// Passes priority until `player` holds it, then casts `spell` targeting `target` and resolves it.
fn cast_on(runner: &mut GameRunner, player: PlayerId, spell: ObjectId, target: ObjectId) {
    pass_priority_to(runner, player);
    runner.cast(spell).target_objects(&[target]).resolve();
}

/// Resolves Hoarding Broodlord's search for `found` with Word of Seizing in P1's hand; returns
/// `found`, the Broodlord, Word of Seizing and the runner.
fn broodlord_search_exiles_found() -> (ObjectId, ObjectId, ObjectId, GameRunner) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    fill_libraries(&mut scenario, &[P0, P1]);
    let found = scenario.add_card_to_library_top(P0, "Probe Found");
    let lord = scenario
        .add_creature_to_hand(P0, "Hoarding Broodlord", 4, 4)
        .from_oracle_text_with_keywords(&["Convoke", "Flying"], BROODLORD)
        .id();
    let seize = add_free_instant(
        &mut scenario,
        P1,
        "Word of Seizing",
        &["Split second"],
        WORD_OF_SEIZING,
    );
    let mut runner = scenario.build();
    let before = runner.state().clone();
    let outcome = runner.cast(lord).search_first_legal().resolve();
    assert!(left_library_for_exile(outcome.events(), found));
    // CR 701.24a: the search shuffles the searched library.
    assert!(shuffled_library(outcome.events(), P0));
    let entries = resolve_log_entries(outcome.events(), &before, outcome.state());
    assert!(entries_naming(&entries, found).is_empty(), "{entries:?}");
    (found, lord, seize, runner)
}

/// CR 406.3: a card searched for and exiled face down is hidden from the other players.
#[test]
fn search_exile_face_down_hides_the_card_from_opponents() {
    let (found, _, _, runner) = broodlord_search_exiles_found();
    let state = runner.state();
    assert!(state.objects[&found].face_down);
    assert_eq!(view_name(state, P0, found), "Probe Found");
    assert!(spell_objects_available_to_cast(state, P0).contains(&found));
    assert_ne!(view_name(state, P1, found), "Probe Found");
}

/// CR 406.3: gaining control of the searching permanent does not grant a look at the card it
/// exiled face down.
#[test]
fn search_exile_look_is_not_gained_by_taking_the_searching_permanent() {
    let (found, lord, seize, mut runner) = broodlord_search_exiles_found();
    cast_on(&mut runner, P1, seize, lord);
    let state = runner.state();
    assert_eq!(state.objects[&lord].controller, P1);
    assert_eq!(view_name(state, P0, found), "Probe Found");
    assert_eq!(view_name(state, P1, found), "Hidden Card");
    assert!(state.exile_links.iter().any(|link| link.exiled_id == found
        && matches!(
            link.kind,
            ExileLinkKind::HideawayLookable {
                grant: LookGrant::Player { player: P0 },
                ..
            }
        )));
}

/// CR 406.3: the searcher, not the owner, keeps the look at a card searched out of another
/// player's library and exiled face down.
#[test]
fn foreign_search_exile_look_is_bound_to_the_searcher() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    fill_libraries(&mut scenario, &[P0, P1]);
    let found = scenario.add_card_to_library_top(P1, "Probe Foreign Found");
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Probe Grasp",
            false,
            "Search target opponent's library for a card and exile it face down. Then that player shuffles. You may play that card for as long as it remains exiled.",
        )
        .id();
    let mut runner = scenario.build();
    let _ = runner.cast(spell).target_player(P1).commit();
    for _ in [P0, P1] {
        runner.act(GameAction::PassPriority).unwrap();
    }
    let chosen = runner
        .act(GameAction::SelectCards { cards: vec![found] })
        .unwrap();
    let state = runner.state();
    let events = &chosen.events;
    assert!(left_library_for_exile(events, found));
    // CR 701.24a: only the searched library is shuffled.
    assert!(shuffled_library(events, P1));
    assert!(!shuffled_library(events, P0));
    // CR 406.3 + CR 608.2c: the searcher, not the owner, is the player the look is bound to.
    assert!(state.exile_links.iter().any(|link| link.exiled_id == found
        && matches!(
            link.kind,
            ExileLinkKind::HideawayLookable {
                grant: LookGrant::Player { player: P0 },
                ..
            }
        )));
    assert_eq!(view_name(state, P0, found), "Probe Foreign Found");
    assert!(spell_objects_available_to_cast(state, P0).contains(&found));
    assert_ne!(view_name(state, P1, found), "Probe Foreign Found");
    let entries = &chosen.log_entries;
    assert!(has_resolution_line(entries, spell), "{entries:?}");
    assert!(entries_naming(entries, found).is_empty(), "{entries:?}");
}

/// Resolves The Creation of Avacyn's chapter I search for `found`, with Word of Seizing in P1's
/// hand and Disenchant in P0's; returns the runner, `found`, the Saga, Word of Seizing and
/// Disenchant.
fn avacyn_chapter_one() -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    fill_libraries(&mut scenario, &[P0, P1]);
    let found = scenario.add_card_to_library_top(P0, "Probe Found");
    let saga = scenario
        .add_spell_to_hand(P0, "The Creation of Avacyn", false)
        .as_enchantment()
        .with_subtypes(vec!["Saga"])
        .from_oracle_text(AVACYN)
        .id();
    let seize = add_free_instant(
        &mut scenario,
        P1,
        "Word of Seizing",
        &["Split second"],
        WORD_OF_SEIZING,
    );
    let disenchant = add_free_instant(
        &mut scenario,
        P0,
        "Disenchant",
        &[],
        "Destroy target artifact or enchantment.",
    );
    let mut runner = scenario.build();
    let before = runner.state().clone();
    let outcome = runner.cast(saga).search_first_legal().resolve();
    let state = outcome.state();
    assert!(left_library_for_exile(outcome.events(), found));
    // CR 701.24a: the search shuffles the searched library.
    assert!(shuffled_library(outcome.events(), P0));
    assert!(state.objects[&found].face_down);
    assert_eq!(view_name(state, P0, found), "Probe Found");
    assert_ne!(view_name(state, P1, found), "Probe Found");
    let entries = resolve_log_entries(outcome.events(), &before, state);
    assert!(entries_naming(&entries, found).is_empty(), "{entries:?}");
    (runner, found, saga, seize, disenchant)
}

/// CR 406.3: the searcher keeps the look after the Saga that exiled the card leaves the
/// battlefield.
#[test]
fn saga_search_exile_look_survives_the_saga_leaving() {
    let (mut runner, found, saga, _, disenchant) = avacyn_chapter_one();
    cast_on(&mut runner, P0, disenchant, saga);
    let state = runner.state();
    assert_eq!(state.objects[&saga].zone, Zone::Graveyard);
    assert_eq!(state.objects[&found].zone, Zone::Exile);
    assert!(state.objects[&found].face_down);
    assert_eq!(view_name(state, P0, found), "Probe Found");
    assert_eq!(view_name(state, P1, found), "Hidden Card");
}

/// CR 406.3 + CR 613.1b: gaining control of the Saga does not let a player look at the card its
/// chapter I exiled face down, even after the Saga leaves the battlefield.
#[test]
fn saga_search_exile_look_is_not_gained_by_taking_the_saga() {
    let (mut runner, found, saga, seize, disenchant) = avacyn_chapter_one();
    cast_on(&mut runner, P1, seize, saga);
    assert_eq!(runner.state().objects[&saga].controller, P1);
    cast_on(&mut runner, P0, disenchant, saga);
    let state = runner.state();
    assert_eq!(state.objects[&saga].zone, Zone::Graveyard);
    assert_eq!(state.objects[&found].zone, Zone::Exile);
    assert!(state.objects[&found].face_down);
    assert_eq!(view_name(state, P1, found), "Hidden Card");
    assert_eq!(view_name(state, P0, found), "Probe Found");
}

/// CR 715.3c + CR 715.2b: the Saga's chapter II, reached through turn flow, turns the card
/// face up and logs it publicly.
#[test]
fn saga_search_exile_face_down_stays_hidden_until_chapter_two() {
    let (mut runner, found, saga, _, _) = avacyn_chapter_one();
    let chapter_one_turn = runner.state().turn_number;
    let mut flipped = None;
    for _ in 0..64 {
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "{:?}",
            runner.state().waiting_for
        );
        let result = runner.act(GameAction::PassPriority).unwrap();
        if !runner.state().objects[&found].face_down {
            flipped = Some(result);
            break;
        }
    }
    let flipped = flipped.expect("chapter II turns the card face up");
    let state = runner.state();
    assert_eq!(state.phase, Phase::PreCombatMain);
    assert!(state.turn_number > chapter_one_turn);
    assert_eq!(state.active_player, P0);
    assert_eq!(
        state.objects[&saga]
            .counters(Reader::Outside)
            .get(&CounterType::Lore),
        Some(&2)
    );
    assert_eq!(view_name(state, P1, found), "Probe Found");
    assert!(
        flipped.log_entries.iter().any(|entry| {
            entry.presentation.visibility == LogVisibility::Public
                && matches!(
                    entry.segments.as_slice(),
                    [LogSegment::CardName { object_id, .. }, LogSegment::Text(text)]
                        if *object_id == found && text == " is turned face up"
                )
        }),
        "{:?}",
        flipped.log_entries
    );
}

/// CR 400.2 + CR 406.3: a search's face-up exile is public.
#[test]
fn face_up_search_exile_stays_public() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let lands = [
        scenario.add_card_to_library_top(P0, "Probe Land A"),
        scenario.add_card_to_library_top(P0, "Probe Land B"),
    ];
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Probe Severance",
            false,
            "Search your library for any number of land cards, exile them, then shuffle.",
        )
        .id();
    let mut runner = scenario.build();
    for id in lands {
        let obj = runner.state_mut().objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Land);
        obj.base_card_types = obj.card_types.clone();
    }
    let before = runner.state().clone();
    let outcome = runner.cast(spell).search_first_legal().resolve();
    outcome.assert_zone(&lands, Zone::Exile);
    let entries = resolve_log_entries(outcome.events(), &before, outcome.state());
    for (id, name) in lands.into_iter().zip(["Probe Land A", "Probe Land B"]) {
        assert!(!outcome.state().objects[&id].face_down);
        assert_eq!(view_name(outcome.state(), P1, id), name);
        assert!(
            entries
                .iter()
                .any(|entry| is_move_line(entry, id, Zone::Library, Zone::Exile, None)),
            "{entries:?}"
        );
    }
}

/// CR 406.3: Beseech the Mirror's search, face-down exile and return to hand in one action never
/// reveal the card.
#[test]
fn beseech_chain_keeps_the_card_unnamed() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_card_to_library_top(P0, "Probe Filler");
    let found = scenario.add_card_to_library_top(P0, "Probe Beseeched");
    let spell = scenario
        .add_spell_to_hand(P0, "Probe Beseech", false)
        .from_oracle_text_with_keywords(
            &["Bargain"],
            "Bargain (You may sacrifice an artifact, enchantment, or token as you cast this spell.)\nSearch your library for a card, exile it face down, then shuffle. If this spell was bargained, you may cast the exiled card without paying its mana cost if that spell's mana value is 4 or less. Put the exiled card into your hand if it wasn't cast this way.",
        )
        .id();
    let mut runner = scenario.build();
    let _ = runner.cast(spell).commit();
    for _ in [P0, P1] {
        runner.act(GameAction::PassPriority).unwrap();
    }
    let chosen = runner
        .act(GameAction::SelectCards { cards: vec![found] })
        .unwrap();

    assert!(move_position(&chosen, found, Zone::Library, Zone::Exile).is_some());
    // CR 701.24a: the search shuffles the searched library.
    assert!(shuffled_library(&chosen.events, P0));
    assert!(move_position(&chosen, found, Zone::Exile, Zone::Hand).is_some());
    assert_eq!(runner.state().objects[&found].zone, Zone::Hand);
    let entries = &chosen.log_entries;
    assert!(entries.iter().any(|entry| matches!(
        entry.segments.as_slice(),
        [LogSegment::CardName { object_id, .. }, LogSegment::Text(text)]
            if *object_id == spell && text == "'s effect resolves"
    )));
    assert!(entries_naming(entries, found).is_empty(), "{entries:?}");
}

const CULVERT_AMBUSHER: &str = "When this creature enters or is turned face up, target creature blocks this turn if able.\nDisguise {4}{G} (You may cast this card face down for {3} as a 2/2 creature with ward {2}. Turn it face up any time for its disguise cost.)";

/// Recursively walks a serialized `serde_json::Value` at arbitrary nesting depth to detect
/// whether it exposes the hidden printed `name` (case-insensitively in any string) or
/// `card_id` (under any `card_id` or `*_card_id` key as a u64 or array of u64).
fn json_value_leaks_face_down_identity(value: &Value, name: &str, card_id: CardId) -> bool {
    let needle = name.to_ascii_lowercase();
    fn walk(value: &Value, needle: &str, card_id: u64) -> bool {
        match value {
            Value::String(text) => text.to_ascii_lowercase().contains(needle),
            Value::Array(items) => items.iter().any(|item| walk(item, needle, card_id)),
            Value::Object(map) => map.iter().any(|(key, entry)| {
                let is_card_id_key = key == "card_id" || key.ends_with("_card_id");
                let leaks_id = is_card_id_key
                    && match entry {
                        Value::Number(num) => num.as_u64() == Some(card_id),
                        Value::Array(items) => {
                            items.iter().any(|item| item.as_u64() == Some(card_id))
                        }
                        _ => false,
                    };
                leaks_id || walk(entry, needle, card_id)
            }),
            _ => false,
        }
    }
    walk(value, &needle, card_id.0)
}

/// Whether `event` exposes the hidden printed `name` or `card_id` of a face-down spell/permanent.
fn event_leaks_face_down_identity(event: &GameEvent, name: &str, card_id: CardId) -> bool {
    json_value_leaks_face_down_identity(
        &serde_json::to_value(event).expect("GameEvent must serialize to JSON"),
        name,
        card_id,
    )
}

/// CR 702.168b + CR 708.5: casting a disguised card face down puts it on the stack and resolves
/// it face down, hiding its printed name and card ID from opponents and spectators in both
/// event batches and full projected game states.
#[test]
fn face_down_play_keeps_the_card_out_of_opponents_events() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ambusher = scenario
        .add_creature_to_hand_from_oracle(P0, "Culvert Ambusher", 4, 5, CULVERT_AMBUSHER)
        .id();
    let mut runner = scenario.build();
    let ambusher_card_id = runner.state().objects[&ambusher].card_id;
    assert_ne!(ambusher_card_id, CardId(0));
    for _ in 0..3 {
        runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
            ManaType::Green,
            ObjectId(0),
            false,
            vec![],
        ));
    }

    // Batch 1: public `GameAction::PlayFaceDown` casts Culvert Ambusher face down onto the stack.
    let cast = runner
        .act(GameAction::PlayFaceDown {
            object_id: ambusher,
            card_id: ambusher_card_id,
        })
        .unwrap();
    let cast_state = runner.state().clone();
    assert_eq!(cast_state.objects[&ambusher].zone, Zone::Stack);
    assert!(cast_state.objects[&ambusher].face_down);
    assert_eq!(cast_state.stack.len(), 1);
    assert!(
        cast.events.iter().any(|event| matches!(
            event,
            GameEvent::SpellCast {
                object_id,
                card_id,
                ..
            } if *object_id == ambusher && *card_id == ambusher_card_id
        )),
        "unfiltered cast batch must record SpellCast with Culvert Ambusher's card_id"
    );
    // Non-vacuity reach guard: the recursive detector must catch the unfiltered cast batch.
    assert!(
        cast.events
            .iter()
            .any(|event| event_leaks_face_down_identity(
                event,
                "Culvert Ambusher",
                ambusher_card_id
            )),
        "non-vacuity: detector must trigger on unfiltered cast.events"
    );
    assert!(
        cast.events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Hand),
                to: Zone::Stack,
                ..
            } if *object_id == ambusher
        )),
        "unfiltered cast batch must record Hand -> Stack move for Culvert Ambusher"
    );
    let p0_cast_events = filter_events_for_viewer(&cast.events, &cast_state, P0);
    assert!(
        p0_cast_events.iter().any(|event| matches!(
            event,
            GameEvent::SpellCast {
                object_id,
                card_id,
                ..
            } if *object_id == ambusher && *card_id == ambusher_card_id
        )),
        "controller must retain SpellCast card_id for their own face-down spell"
    );
    for viewer in [P1, SPECTATOR] {
        let filtered = filter_events_for_viewer(&cast.events, &cast_state, viewer);
        assert!(
            filtered.iter().any(|event| matches!(
                event,
                GameEvent::SpellCast {
                    object_id,
                    card_id,
                    ..
                } if *object_id == ambusher && *card_id == CardId(0)
            )),
            "viewer {viewer:?} must receive SpellCast with card_id masked to CardId(0)"
        );
        assert!(
            !filtered.iter().any(|event| event_leaks_face_down_identity(
                event,
                "Culvert Ambusher",
                ambusher_card_id
            )),
            "cast batch leaked Culvert Ambusher identity to {viewer:?}: {filtered:?}"
        );
        assert!(viewer_named_moves(
            &cast.events,
            &cast_state,
            viewer,
            ambusher,
            "Culvert Ambusher"
        )
        .is_empty());
        let viewer_cast_state = filter_state_for_viewer(&cast_state, viewer);
        assert!(
            !json_value_leaks_face_down_identity(
                &serde_json::to_value(&viewer_cast_state)
                    .expect("projected cast GameState must serialize"),
                "Culvert Ambusher",
                ambusher_card_id
            ),
            "projected cast state leaked Culvert Ambusher identity to {viewer:?}"
        );
    }

    // Batch 2: passing priority resolves the face-down spell onto the battlefield face down.
    let pass_p0 = runner.act(GameAction::PassPriority).unwrap();
    let pass_p0_state = runner.state().clone();
    let resolved = runner.act(GameAction::PassPriority).unwrap();
    let resolved_state = runner.state();
    assert_eq!(resolved_state.objects[&ambusher].zone, Zone::Battlefield);
    assert!(resolved_state.objects[&ambusher].face_down);
    assert!(resolved_state.stack.is_empty());
    let raw_stack_to_bf = resolved
        .events
        .iter()
        .find(|event| {
            matches!(
                event,
                GameEvent::ZoneChanged {
                    object_id,
                    from: Some(Zone::Stack),
                    to: Zone::Battlefield,
                    ..
                } if *object_id == ambusher
            )
        })
        .expect("unfiltered resolution batch must record Stack -> Battlefield move for Culvert Ambusher");
    // Non-vacuity reach guard: the raw Stack -> Battlefield ZoneChanged carries
    // `record.trigger_source_context.card_id == ambusher_card_id` and trips the detector.
    assert!(
        matches!(
            raw_stack_to_bf,
            GameEvent::ZoneChanged { record, .. }
                if record
                    .trigger_source_context
                    .as_ref()
                    .is_some_and(|ctx| ctx.card_id == ambusher_card_id)
        ),
        "non-vacuity: unfiltered Stack -> Battlefield event must carry trigger_source_context.card_id: {raw_stack_to_bf:?}"
    );
    assert!(
        event_leaks_face_down_identity(raw_stack_to_bf, "Culvert Ambusher", ambusher_card_id),
        "non-vacuity: detector must trigger on unfiltered Stack -> Battlefield ZoneChanged"
    );

    // Controller (P0) positive control: retains trigger_source_context.card_id on resolved move.
    let p0_resolved_events = filter_events_for_viewer(&resolved.events, resolved_state, P0);
    assert!(
        p0_resolved_events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Stack),
                to: Zone::Battlefield,
                record,
            } if *object_id == ambusher
                && record
                    .trigger_source_context
                    .as_ref()
                    .is_some_and(|ctx| ctx.card_id == ambusher_card_id)
        )),
        "controller must retain trigger_source_context.card_id on Stack -> Battlefield resolution: {p0_resolved_events:?}"
    );

    for viewer in [P1, SPECTATOR] {
        let filtered_pass = filter_events_for_viewer(&pass_p0.events, &pass_p0_state, viewer);
        assert!(
            !filtered_pass
                .iter()
                .any(|event| event_leaks_face_down_identity(
                    event,
                    "Culvert Ambusher",
                    ambusher_card_id
                )),
            "priority-pass batch leaked Culvert Ambusher identity to {viewer:?}: {filtered_pass:?}"
        );
        let filtered_resolved = filter_events_for_viewer(&resolved.events, resolved_state, viewer);
        assert!(
            filtered_resolved.iter().any(|event| matches!(
                event,
                GameEvent::ZoneChanged {
                    object_id,
                    from: Some(Zone::Stack),
                    to: Zone::Battlefield,
                    record,
                } if *object_id == ambusher && record.trigger_source_context.is_none()
            )),
            "viewer {viewer:?} must retain public Stack -> Battlefield move with redacted trigger_source_context: {filtered_resolved:?}"
        );
        assert!(
            !filtered_resolved
                .iter()
                .any(|event| event_leaks_face_down_identity(
                    event,
                    "Culvert Ambusher",
                    ambusher_card_id
                )),
            "resolution batch leaked Culvert Ambusher identity to {viewer:?}: {filtered_resolved:?}"
        );
        assert!(viewer_named_moves(
            &resolved.events,
            resolved_state,
            viewer,
            ambusher,
            "Culvert Ambusher"
        )
        .is_empty());
        let viewer_state = filter_state_for_viewer(resolved_state, viewer);
        let observed = &viewer_state.objects[&ambusher];
        assert!(observed.face_down);
        assert_ne!(observed.name, "Culvert Ambusher");
        assert_eq!(observed.card_id, CardId(0));
        assert!(
            !json_value_leaks_face_down_identity(
                &serde_json::to_value(&viewer_state)
                    .expect("projected resolved GameState must serialize"),
                "Culvert Ambusher",
                ambusher_card_id
            ),
            "projected resolved state leaked Culvert Ambusher identity to {viewer:?}"
        );
    }
}

/// CR 402.3 + CR 702.168b: unauthorized `GameAction::PlayFaceDown` calls targeting cards in an
/// opponent's hidden hand or library must produce the exact same projected `ActionRejection` as
/// a nonexistent object so an opponent cannot probe hidden object existence, card IDs, or
/// morph/disguise keywords.
#[test]
fn unauthorized_play_face_down_rejection_is_indistinguishable() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let llanowar = scenario.add_real_card(P0, "Llanowar Elves", Zone::Hand, db);
    let ambusher = scenario.add_real_card(P0, "Culvert Ambusher", Zone::Hand, db);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    let library_card = scenario.add_real_card(P0, "Culvert Ambusher", Zone::Library, db);
    let runner = scenario.build();

    let base_p0_state = runner.state().clone();
    let llanowar_cid = base_p0_state.objects[&llanowar].card_id;
    let ambusher_cid = base_p0_state.objects[&ambusher].card_id;
    let forest_cid = base_p0_state.objects[&forest].card_id;
    let library_cid = base_p0_state.objects[&library_card].card_id;
    let wrong_cid = CardId(888_888);
    for cid in [llanowar_cid, ambusher_cid, forest_cid, library_cid] {
        assert_ne!(cid, CardId(0));
        assert_ne!(cid, wrong_cid);
    }

    // Give P1 active priority with {3} available to probe P0's hidden zones.
    let mut p1_probe_base = base_p0_state.clone();
    p1_probe_base.active_player = P1;
    p1_probe_base.priority_player = P1;
    p1_probe_base.waiting_for = WaitingFor::Priority { player: P1 };
    for _ in 0..3 {
        p1_probe_base.players[1].mana_pool.add(ManaUnit::new(
            ManaType::Green,
            ObjectId(0),
            false,
            vec![],
        ));
    }

    let probes = [
        ("llanowar matching", llanowar, llanowar_cid),
        ("llanowar wrong", llanowar, wrong_cid),
        ("ambusher matching", ambusher, ambusher_cid),
        ("ambusher wrong", ambusher, wrong_cid),
        ("forest matching", forest, forest_cid),
        ("library matching", library_card, library_cid),
        ("library wrong", library_card, wrong_cid),
        ("nonexistent", ObjectId(999_999), CardId(999_999)),
    ];

    let mut baseline = None;
    for (label, object_id, card_id) in probes {
        let mut state = p1_probe_base.clone();
        let rejection = apply_with_rejection(
            &mut state,
            P1,
            GameAction::PlayFaceDown { object_id, card_id },
        )
        .expect_err(&format!("probe '{label}' must be rejected"));
        assert_eq!(
            rejection.code,
            ActionRejectionCode::InvalidAction,
            "probe '{label}' must produce InvalidAction: {rejection:?}"
        );
        assert!(
            rejection.related_object_ids.is_empty(),
            "probe '{label}' must not leak related_object_ids: {rejection:?}"
        );
        if let Some(expected) = &baseline {
            assert_eq!(
                &rejection, expected,
                "probe '{label}' must be indistinguishable from baseline rejection"
            );
        } else {
            baseline = Some(rejection);
        }
    }

    // Positive control (a): P0 targeting own Llanowar Elves -> ActionNotAllowed.
    let mut p0_state_a = base_p0_state.clone();
    for _ in 0..3 {
        p0_state_a.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Green,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    let own_non_morph = apply_with_rejection(
        &mut p0_state_a,
        P0,
        GameAction::PlayFaceDown {
            object_id: llanowar,
            card_id: llanowar_cid,
        },
    )
    .expect_err("P0 cannot play Llanowar Elves face down");
    assert_eq!(own_non_morph.code, ActionRejectionCode::ActionNotAllowed);

    // Positive control (b): P0 targeting own Culvert Ambusher -> succeeds onto Stack face down.
    let mut p0_state_b = base_p0_state;
    for _ in 0..3 {
        p0_state_b.players[0].mana_pool.add(ManaUnit::new(
            ManaType::Green,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    apply_with_rejection(
        &mut p0_state_b,
        P0,
        GameAction::PlayFaceDown {
            object_id: ambusher,
            card_id: ambusher_cid,
        },
    )
    .expect("P0 must be able to cast own Culvert Ambusher face down");
    assert_eq!(p0_state_b.objects[&ambusher].zone, Zone::Stack);
    assert!(p0_state_b.objects[&ambusher].face_down);

    // Positive control (c): P1 casting P0's face-up exiled Culvert Ambusher with PlayFromExile
    // granted to P1 -> succeeds onto Stack face down.
    let mut exile_scenario = GameScenario::new();
    exile_scenario.at_phase(Phase::PreCombatMain);
    let exiled_ambusher = exile_scenario.add_real_card(P0, "Culvert Ambusher", Zone::Exile, db);
    let mut exile_state = exile_scenario.build().state().clone();
    exile_state.active_player = P1;
    exile_state.priority_player = P1;
    exile_state.waiting_for = WaitingFor::Priority { player: P1 };
    for _ in 0..3 {
        exile_state.players[1].mana_pool.add(ManaUnit::new(
            ManaType::Green,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    let exiled_cid = exile_state.objects[&exiled_ambusher].card_id;
    exile_state
        .objects
        .get_mut(&exiled_ambusher)
        .unwrap()
        .casting_permissions
        .push(CastingPermission::PlayFromExile {
            provenance: PlayFromExileProvenance::Impulse,
            duration: Duration::UntilEndOfTurn,
            granted_to: P1,
            mode: CardPlayMode::Cast,
            frequency: CastFrequency::Unlimited,
            source_id: None,
            invalidation: None,
            source_name: None,
            exiled_by_ability_controller: None,
            mana_spend_permission: None,
            graveyard_replacement: None,
            card_filter: None,
            single_use_group: None,
            single_use: false,
            cast_cost_modifier: None,
            alt_ability_cost: None,
            without_paying_mana_cost: false,
            land_enter_tapped: EtbTapState::Unspecified,
            play_window: None,
        });
    apply_with_rejection(
        &mut exile_state,
        P1,
        GameAction::PlayFaceDown {
            object_id: exiled_ambusher,
            card_id: exiled_cid,
        },
    )
    .expect("P1 must be able to cast P0's PlayFromExile Culvert Ambusher face down");
    assert_eq!(exile_state.objects[&exiled_ambusher].zone, Zone::Stack);
    assert!(exile_state.objects[&exiled_ambusher].face_down);
}

/// CR 708.5 + CR 605.4a + CR 616.1: when a face-down cast pauses mid-payment on an interactive
/// `WaitingFor::ReplacementChoice` (Overabundance + Furnace of Rath + Torbran while auto-tapping
/// Mountains for `{3}`), `PendingCast.card_id` and `PendingCast.alternative_cost_keyword` remain
/// redacted for opponents and spectators while the caster retains the real card ID.
#[test]
fn paused_face_down_cast_redacts_pending_cast_card_id() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Overabundance", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Furnace of Rath", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Torbran, Thane of Red Fell", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Mountain", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Mountain", Zone::Battlefield, db);
    let willbender = scenario.add_real_card(P1, "Willbender", Zone::Hand, db);
    let mut runner = scenario.build();

    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    let willbender_cid = runner.state().objects[&willbender].card_id;
    assert_ne!(willbender_cid, CardId(0));

    let mut last_result = runner
        .act(GameAction::PlayFaceDown {
            object_id: willbender,
            card_id: willbender_cid,
        })
        .expect("P1 must be able to initiate PlayFaceDown for Willbender");

    let mut replacement_pauses = 0usize;
    while matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { player: P1, .. }
    ) {
        replacement_pauses += 1;
        let state = runner.state();
        let raw_pending = state
            .pending_cast
            .as_ref()
            .expect("paused face-down cast must hold pending_cast");
        assert_eq!(raw_pending.object_id, willbender);
        assert_eq!(
            raw_pending.card_id, willbender_cid,
            "non-vacuity: authoritative pending_cast must carry Willbender's card_id"
        );

        let p1_view = filter_state_for_viewer(state, P1);
        assert_eq!(
            p1_view
                .pending_cast
                .as_ref()
                .expect("caster keeps pending_cast")
                .card_id,
            willbender_cid,
            "caster P1 must retain Willbender's card_id during payment pause"
        );

        for viewer in [P0, SPECTATOR] {
            let filtered_events = filter_events_for_viewer(&last_result.events, state, viewer);
            assert!(
                !filtered_events.iter().any(|event| {
                    event_leaks_face_down_identity(event, "Willbender", willbender_cid)
                }),
                "pause batch leaked Willbender identity to {viewer:?}: {filtered_events:?}"
            );
            let viewer_state = filter_state_for_viewer(state, viewer);
            let projected_pending = viewer_state
                .pending_cast
                .as_ref()
                .expect("observer still sees public pending_cast shell");
            assert_eq!(
                projected_pending.card_id,
                CardId(0),
                "viewer {viewer:?} must see masked pending_cast.card_id during face-down pause"
            );
            assert!(
                projected_pending.alternative_cost_keyword.is_none(),
                "viewer {viewer:?} must not see pending_cast.alternative_cost_keyword during pause"
            );
            assert!(
                !json_value_leaks_face_down_identity(
                    &serde_json::to_value(&viewer_state)
                        .expect("projected paused GameState must serialize"),
                    "Willbender",
                    willbender_cid
                ),
                "projected paused state leaked Willbender identity to {viewer:?}"
            );
        }

        last_result = runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .expect("P1 must be able to order Overabundance damage replacements");
        assert!(
            replacement_pauses <= 8,
            "unexpectedly many replacement pauses while paying {{3}}"
        );
    }

    assert!(
        replacement_pauses >= 2,
        "expected replacement pauses across both Mountain taps, saw {replacement_pauses}"
    );

    // Willbender must now be on the stack face down with {3} paid.
    let stack_state = runner.state();
    assert_eq!(stack_state.objects[&willbender].zone, Zone::Stack);
    assert!(stack_state.objects[&willbender].face_down);
    assert!(stack_state.pending_cast.is_none());
    assert_eq!(
        stack_state.players[1].mana_pool.total(),
        1,
        "two Mountains with Overabundance produce 4 red mana and spending {{3}} leaves 1"
    );
    for viewer in [P0, SPECTATOR] {
        let filtered_events = filter_events_for_viewer(&last_result.events, stack_state, viewer);
        assert!(
            !filtered_events.iter().any(|event| {
                event_leaks_face_down_identity(event, "Willbender", willbender_cid)
            }),
            "cast-completion batch leaked Willbender identity to {viewer:?}: {filtered_events:?}"
        );
        let viewer_state = filter_state_for_viewer(stack_state, viewer);
        assert!(
            !json_value_leaks_face_down_identity(
                &serde_json::to_value(&viewer_state)
                    .expect("projected stack GameState must serialize"),
                "Willbender",
                willbender_cid
            ),
            "projected stack state leaked Willbender identity to {viewer:?}"
        );
    }

    // Resolve Willbender onto the battlefield face down with zero leak to P0 or SPECTATOR.
    let pass_p1 = runner
        .act(GameAction::PassPriority)
        .expect("P1 passes priority");
    let pass_p1_state = runner.state().clone();
    let resolved = runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority to resolve face-down Willbender");
    let resolved_state = runner.state();
    assert_eq!(resolved_state.objects[&willbender].zone, Zone::Battlefield);
    assert!(resolved_state.objects[&willbender].face_down);
    assert_eq!(resolved_state.objects[&willbender].controller, P1);
    for viewer in [P0, SPECTATOR] {
        let filtered_pass = filter_events_for_viewer(&pass_p1.events, &pass_p1_state, viewer);
        assert!(
            !filtered_pass.iter().any(|event| {
                event_leaks_face_down_identity(event, "Willbender", willbender_cid)
            }),
            "priority-pass batch leaked Willbender identity to {viewer:?}: {filtered_pass:?}"
        );
        let filtered_resolved = filter_events_for_viewer(&resolved.events, resolved_state, viewer);
        assert!(
            !filtered_resolved.iter().any(|event| {
                event_leaks_face_down_identity(event, "Willbender", willbender_cid)
            }),
            "resolution batch leaked Willbender identity to {viewer:?}: {filtered_resolved:?}"
        );
        let viewer_state = filter_state_for_viewer(resolved_state, viewer);
        assert!(
            !json_value_leaks_face_down_identity(
                &serde_json::to_value(&viewer_state)
                    .expect("projected resolved GameState must serialize"),
                "Willbender",
                willbender_cid
            ),
            "projected resolved state leaked Willbender identity to {viewer:?}"
        );
    }
}

/// CR 702.168b + CR 707.2 + CR 707.10 + CR 707.10f + CR 708.2 + CR 708.5: copying an opponent's
/// face-down spell creates a face-up copy with the face-down copiable characteristics (2/2
/// colorless nameless creature with ward `{2}` for disguise), zero `card_id`, no `back_face`, and
/// zero disclosure of the original face-down card's identity to the copy's controller or
/// spectators on the stack or after resolving as a token.
#[test]
fn copying_opponents_face_down_spell_exposes_no_original_identity() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ambusher = scenario.add_real_card(P0, "Culvert Ambusher", Zone::Hand, db);
    let see_double = scenario.add_real_card(P1, "See Double", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]))
            .collect(),
    );
    scenario.with_mana_pool(
        P1,
        [
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Blue,
            ManaType::Blue,
        ]
        .into_iter()
        .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
        .collect(),
    );
    let mut runner = scenario.build();

    let ambusher_cid = runner.state().objects[&ambusher].card_id;
    assert_ne!(ambusher_cid, CardId(0));

    let cast_face_down = runner
        .act(GameAction::PlayFaceDown {
            object_id: ambusher,
            card_id: ambusher_cid,
        })
        .expect("P0 must be able to cast Culvert Ambusher face down");
    assert_eq!(runner.state().objects[&ambusher].zone, Zone::Stack);
    assert!(runner.state().objects[&ambusher].face_down);

    let _ = runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority to P1");
    let _ = runner
        .cast(see_double)
        .modes(&[0])
        .target_object(ambusher)
        .commit();
    assert_eq!(
        runner.state().players[1].mana_pool.total(),
        0,
        "CR 601.2h: printed See Double must spend {{2}}{{U}}{{U}}"
    );

    let _ = runner
        .act(GameAction::PassPriority)
        .expect("P1 passes priority over See Double");
    let copied = runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority so See Double resolves");
    let after_copy_state = runner.state();

    let copy_entry = after_copy_state
        .stack
        .iter()
        .find(|entry| entry.id != ambusher && entry.controller == P1)
        .expect("P1's copy of P0's face-down spell must be on the stack")
        .clone();
    let copy_id = copy_entry.id;
    assert!(
        matches!(copy_entry.kind, StackEntryKind::Spell { card_id, .. } if card_id == CardId(0)),
        "copy StackEntryKind::Spell must carry CardId(0): {:?}",
        copy_entry.kind
    );
    assert!(
        copied.events.iter().any(|event| matches!(
            event,
            GameEvent::SpellCopied {
                card_id,
                controller,
                object_id,
                original_id,
            } if *card_id == CardId(0)
                && *controller == P1
                && *object_id == copy_id
                && *original_id == ambusher
        )),
        "SpellCopied event must carry CardId(0) for a face-down original: {:?}",
        copied.events
    );

    let copy_obj = &after_copy_state.objects[&copy_id];
    assert!(
        !copy_obj.face_down,
        "CR 707.10: a copy of a face-down spell is face up"
    );
    assert!(
        copy_obj.back_face.is_none(),
        "copy of a face-down spell must not inherit back_face"
    );
    assert_eq!(copy_obj.card_id, CardId(0));
    assert!(copy_obj.name.is_empty());
    assert!(copy_obj.base_name.is_empty());
    assert_eq!(copy_obj.power(Reader::Outside), Some(2));
    assert_eq!(copy_obj.toughness(Reader::Outside), Some(2));
    assert!(copy_obj.card_types.core_types.contains(&CoreType::Creature));
    assert!(
        copy_obj
            .keywords
            .contains(&Keyword::Ward(WardCost::Mana(ManaCost::generic(2)))),
        "copy of a disguised spell must copy ward {{2}}: {:?}",
        copy_obj.keywords
    );

    // Positive control: P0 still sees their own face-down Culvert Ambusher on the stack.
    let p0_view = filter_state_for_viewer(after_copy_state, P0);
    assert_eq!(p0_view.objects[&ambusher].name, "Culvert Ambusher");
    assert_eq!(p0_view.objects[&ambusher].card_id, ambusher_cid);

    for viewer in [P1, SPECTATOR] {
        let filtered_cast =
            filter_events_for_viewer(&cast_face_down.events, after_copy_state, viewer);
        assert!(
            !filtered_cast.iter().any(|event| {
                event_leaks_face_down_identity(event, "Culvert Ambusher", ambusher_cid)
            }),
            "cast events leaked Culvert Ambusher identity to {viewer:?}: {filtered_cast:?}"
        );
        let filtered_copied = filter_events_for_viewer(&copied.events, after_copy_state, viewer);
        assert!(
            !filtered_copied.iter().any(|event| {
                event_leaks_face_down_identity(event, "Culvert Ambusher", ambusher_cid)
            }),
            "SpellCopied batch leaked Culvert Ambusher identity to {viewer:?}: {filtered_copied:?}"
        );
        let viewer_state = filter_state_for_viewer(after_copy_state, viewer);
        assert!(
            !json_value_leaks_face_down_identity(
                &serde_json::to_value(&viewer_state)
                    .expect("projected post-copy GameState must serialize"),
                "Culvert Ambusher",
                ambusher_cid
            ),
            "projected post-copy state leaked Culvert Ambusher identity to {viewer:?}"
        );
    }

    // Resolve P1's copy onto the battlefield as a face-up 2/2 Creature token with Ward {2}.
    let _ = runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority over P1's spell copy");
    let copy_resolved = runner
        .act(GameAction::PassPriority)
        .expect("P1 passes priority to resolve spell copy");
    let resolved_state = runner.state();
    let resolved_copy = &resolved_state.objects[&copy_id];
    assert_eq!(resolved_copy.zone, Zone::Battlefield);
    assert_eq!(resolved_copy.controller, P1);
    assert!(resolved_copy.is_token);
    assert!(!resolved_copy.face_down);
    assert!(resolved_copy.back_face.is_none());
    assert_eq!(resolved_copy.card_id, CardId(0));
    assert!(resolved_copy.name.is_empty());
    assert_eq!(resolved_copy.power(Reader::Outside), Some(2));
    assert_eq!(resolved_copy.toughness(Reader::Outside), Some(2));
    assert!(resolved_copy
        .card_types
        .core_types
        .contains(&CoreType::Creature));
    assert!(resolved_copy
        .keywords
        .contains(&Keyword::Ward(WardCost::Mana(ManaCost::generic(2)))));

    for viewer in [P1, SPECTATOR] {
        let filtered_resolved =
            filter_events_for_viewer(&copy_resolved.events, resolved_state, viewer);
        assert!(
            !filtered_resolved.iter().any(|event| {
                event_leaks_face_down_identity(event, "Culvert Ambusher", ambusher_cid)
            }),
            "copy resolution batch leaked Culvert Ambusher identity to {viewer:?}: {filtered_resolved:?}"
        );
        let viewer_state = filter_state_for_viewer(resolved_state, viewer);
        assert!(
            !json_value_leaks_face_down_identity(
                &serde_json::to_value(&viewer_state)
                    .expect("projected post-resolution GameState must serialize"),
                "Culvert Ambusher",
                ambusher_cid
            ),
            "projected post-resolution state leaked Culvert Ambusher identity to {viewer:?}"
        );
    }
}

/// CR 406.3a + CR 702.168b + CR 734.1: a card exiled face down by Gonti, Lord of Luxury may be
/// cast face down via `GameAction::PlayFaceDown` by the authorized player, rejects unauthorized
/// probes identically to a nonexistent object, preserves face-down exile status on failed payment,
/// and resolves onto the battlefield face down under the caster's control without leaking its
/// identity to the card's owner or spectators.
#[test]
fn play_face_down_from_gonti_face_down_exile() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ambusher = scenario.add_real_card(P1, "Culvert Ambusher", Zone::Library, db);
    scenario.add_real_card(P1, "Forest", Zone::Library, db);
    scenario.add_real_card(P1, "Forest", Zone::Library, db);
    scenario.add_real_card(P1, "Forest", Zone::Library, db);
    let gonti = scenario.add_real_card(P0, "Gonti, Lord of Luxury", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        [
            ManaType::Black,
            ManaType::Black,
            ManaType::Colorless,
            ManaType::Colorless,
        ]
        .into_iter()
        .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
        .collect(),
    );
    let mut runner = scenario.build();

    let ambusher_cid = runner.state().objects[&ambusher].card_id;
    assert_ne!(ambusher_cid, CardId(0));

    // Cast Gonti and resolve its ETB dig, picking P1's Culvert Ambusher into face-down exile.
    let _ = runner.cast(gonti).commit();
    let mut picked_ambusher = false;
    for _ in 0..24 {
        match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection { target_slots, .. } => {
                let target = target_slots[0].legal_targets[0].clone();
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(target),
                    })
                    .expect("Gonti ETB must target P1");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept Gonti optional clause");
            }
            WaitingFor::DigChoice { cards, .. } => {
                assert!(
                    cards.contains(&ambusher),
                    "Gonti dig must see P1's Culvert Ambusher: {cards:?}"
                );
                picked_ambusher = true;
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![ambusher],
                    })
                    .expect("select Culvert Ambusher for face-down exile");
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() && picked_ambusher {
                    break;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority resolving Gonti");
            }
            other => panic!("unexpected prompt while resolving Gonti ETB: {other:?}"),
        }
    }
    assert!(picked_ambusher, "Gonti ETB must reach DigChoice");
    assert_eq!(runner.state().objects[&ambusher].zone, Zone::Exile);
    assert!(runner.state().objects[&ambusher].face_down);
    assert!(runner.state().objects[&ambusher].face_down_cause.is_none());
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);

    // 1. Unauthorized P1 probing the face-down exiled card must get the exact same rejection as a
    //    nonexistent ObjectId.
    let mut p1_probe_base = runner.state().clone();
    p1_probe_base.active_player = P1;
    p1_probe_base.priority_player = P1;
    p1_probe_base.waiting_for = WaitingFor::Priority { player: P1 };
    for _ in 0..3 {
        p1_probe_base.players[1].mana_pool.add(ManaUnit::new(
            ManaType::Green,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    let nonexistent_rejection = apply_with_rejection(
        &mut p1_probe_base.clone(),
        P1,
        GameAction::PlayFaceDown {
            object_id: ObjectId(999_999),
            card_id: CardId(999_999),
        },
    )
    .expect_err("nonexistent object probe must fail");
    assert_eq!(
        nonexistent_rejection.code,
        ActionRejectionCode::InvalidAction
    );
    assert!(nonexistent_rejection.related_object_ids.is_empty());

    for probe_cid in [ambusher_cid, CardId(888_888)] {
        let rejection = apply_with_rejection(
            &mut p1_probe_base.clone(),
            P1,
            GameAction::PlayFaceDown {
                object_id: ambusher,
                card_id: probe_cid,
            },
        )
        .expect_err("unauthorized P1 must not play Gonti-exiled card face down");
        assert_eq!(
            rejection, nonexistent_rejection,
            "unauthorized PlayFaceDown on face-down exile must match nonexistent rejection"
        );
    }

    // 2. Unfunded P0 attempting PlayFaceDown must fail while keeping Culvert Ambusher face down
    //    with `face_down_cause == None` in Zone::Exile.
    let mut unfunded_state = runner.state().clone();
    assert_eq!(unfunded_state.players[0].mana_pool.total(), 0);
    let unfunded_err = apply_with_rejection(
        &mut unfunded_state,
        P0,
        GameAction::PlayFaceDown {
            object_id: ambusher,
            card_id: ambusher_cid,
        },
    )
    .expect_err("unfunded P0 cannot pay {3} for PlayFaceDown");
    assert_ne!(unfunded_err.code, ActionRejectionCode::InvalidAction);
    let restored = &unfunded_state.objects[&ambusher];
    assert_eq!(restored.zone, Zone::Exile);
    assert!(
        restored.face_down,
        "failed PlayFaceDown from face-down exile must preserve face_down == true"
    );
    assert!(
        restored.face_down_cause.is_none(),
        "failed PlayFaceDown rollback must clear face_down_cause"
    );
    assert!(
        restored.back_face.is_none(),
        "failed PlayFaceDown rollback must restore real face and clear back_face"
    );

    // 3. Funded P0 casts Culvert Ambusher face down from face-down exile onto Stack and resolves
    //    it onto the Battlefield under P0's control, hidden from P1 and SPECTATOR throughout.
    for _ in 0..3 {
        runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
            ManaType::Green,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    let cast_result = runner
        .act(GameAction::PlayFaceDown {
            object_id: ambusher,
            card_id: ambusher_cid,
        })
        .expect("funded P0 must be able to cast Gonti-exiled Culvert Ambusher face down");
    let stack_state = runner.state();
    assert_eq!(stack_state.objects[&ambusher].zone, Zone::Stack);
    assert!(stack_state.objects[&ambusher].face_down);
    assert_eq!(stack_state.objects[&ambusher].controller, P0);
    assert_eq!(
        stack_state.objects[&ambusher].power(Reader::Outside),
        Some(2)
    );
    assert_eq!(
        stack_state.objects[&ambusher].toughness(Reader::Outside),
        Some(2)
    );
    assert!(stack_state.objects[&ambusher]
        .keywords
        .contains(&Keyword::Ward(WardCost::Mana(ManaCost::generic(2)))));
    assert_eq!(
        stack_state.players[0].mana_pool.total(),
        0,
        "{{3}} must be spent to cast face down"
    );
    for viewer in [P1, SPECTATOR] {
        let filtered_cast = filter_events_for_viewer(&cast_result.events, stack_state, viewer);
        assert!(
            !filtered_cast.iter().any(|event| {
                event_leaks_face_down_identity(event, "Culvert Ambusher", ambusher_cid)
            }),
            "cast from face-down exile leaked identity to {viewer:?}: {filtered_cast:?}"
        );
        let viewer_state = filter_state_for_viewer(stack_state, viewer);
        assert!(
            !json_value_leaks_face_down_identity(
                &serde_json::to_value(&viewer_state)
                    .expect("projected stack GameState must serialize"),
                "Culvert Ambusher",
                ambusher_cid
            ),
            "projected stack state leaked Culvert Ambusher identity to {viewer:?}"
        );
    }

    let pass_p0 = runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    let pass_p0_state = runner.state().clone();
    let resolved = runner
        .act(GameAction::PassPriority)
        .expect("P1 passes priority to resolve face-down Culvert Ambusher");
    let resolved_state = runner.state();
    let perm = &resolved_state.objects[&ambusher];
    assert_eq!(perm.zone, Zone::Battlefield);
    assert!(perm.face_down);
    assert_eq!(perm.controller, P0);
    assert_eq!(perm.power(Reader::Outside), Some(2));
    assert_eq!(perm.toughness(Reader::Outside), Some(2));
    assert!(perm
        .keywords
        .contains(&Keyword::Ward(WardCost::Mana(ManaCost::generic(2)))));
    for viewer in [P1, SPECTATOR] {
        let filtered_pass = filter_events_for_viewer(&pass_p0.events, &pass_p0_state, viewer);
        assert!(
            !filtered_pass.iter().any(|event| {
                event_leaks_face_down_identity(event, "Culvert Ambusher", ambusher_cid)
            }),
            "pass batch leaked Culvert Ambusher identity to {viewer:?}: {filtered_pass:?}"
        );
        let filtered_resolved = filter_events_for_viewer(&resolved.events, resolved_state, viewer);
        assert!(
            !filtered_resolved.iter().any(|event| {
                event_leaks_face_down_identity(event, "Culvert Ambusher", ambusher_cid)
            }),
            "resolution batch leaked Culvert Ambusher identity to {viewer:?}: {filtered_resolved:?}"
        );
        let viewer_state = filter_state_for_viewer(resolved_state, viewer);
        assert!(
            !json_value_leaks_face_down_identity(
                &serde_json::to_value(&viewer_state)
                    .expect("projected resolved GameState must serialize"),
                "Culvert Ambusher",
                ambusher_cid
            ),
            "projected resolved state leaked Culvert Ambusher identity to {viewer:?}"
        );
    }
}

/// CR 406.3a + CR 601.2g + CR 616.1 + CR 708.5: when P0 casts P1's Gonti-exiled card face down
/// via `GameAction::PlayFaceDown` and payment pauses at a replacement-order prompt before
/// `finalize_cast` updates `objects[&id].controller`, P0 (the stack spell's controller) retains
/// visibility of their own spell while P1 (the exiled card's owner) and spectators see zero
/// printed identity in `objects`, `stack`, `pending_cast`, `zone_changes_this_turn`, or events.
#[test]
fn paused_gonti_face_down_cast_redacts_cross_owner_pending_cast() {
    let db = shared_card_db().expect("integration card fixture must load");

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P1, "Overabundance", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Furnace of Rath", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Torbran, Thane of Red Fell", Zone::Battlefield, db);
    let gonti = scenario.add_real_card(P0, "Gonti, Lord of Luxury", Zone::Hand, db);
    scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    for _ in 0..3 {
        scenario.add_real_card(P1, "Forest", Zone::Library, db);
    }
    let ambusher = scenario.add_real_card(P1, "Culvert Ambusher", Zone::Library, db);
    scenario.with_mana_pool(
        P0,
        [
            ManaType::Black,
            ManaType::Black,
            ManaType::Colorless,
            ManaType::Colorless,
        ]
        .into_iter()
        .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
        .collect(),
    );
    let mut runner = scenario.build();

    let ambusher_cid = runner.state().objects[&ambusher].card_id;
    assert_ne!(ambusher_cid, CardId(0));

    // Cast Gonti and exile P1's Culvert Ambusher face down.
    let _ = runner.cast(gonti).commit();
    let mut picked_ambusher = false;
    for _ in 0..24 {
        match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection { target_slots, .. } => {
                let target = target_slots[0].legal_targets[0].clone();
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(target),
                    })
                    .expect("Gonti ETB must target P1");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept Gonti optional clause");
            }
            WaitingFor::DigChoice { cards, .. } => {
                assert!(cards.contains(&ambusher));
                picked_ambusher = true;
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![ambusher],
                    })
                    .expect("select Culvert Ambusher for face-down exile");
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() && picked_ambusher {
                    break;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority resolving Gonti");
            }
            other => panic!("unexpected prompt while resolving Gonti ETB: {other:?}"),
        }
    }
    assert!(picked_ambusher);
    assert_eq!(runner.state().objects[&ambusher].zone, Zone::Exile);
    assert!(runner.state().objects[&ambusher].face_down);
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);

    // P0 casts P1's Gonti-exiled Culvert Ambusher face down using the two Mountains;
    // Overabundance + Furnace + Torbran pause auto-payment at ReplacementChoice BEFORE finalize_cast.
    let mut result = runner
        .act(GameAction::PlayFaceDown {
            object_id: ambusher,
            card_id: ambusher_cid,
        })
        .expect("PlayFaceDown from Gonti exile must pause cleanly at ReplacementChoice");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player, .. } if player == P0
        ),
        "expected ReplacementChoice for P0, got {:?}",
        runner.state().waiting_for
    );

    let mut pauses = 0usize;
    while matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { player, .. } if player == P0
    ) {
        pauses += 1;
        let paused_state = runner.state();
        // Reach guard: before finalize_cast, objects[&ambusher].controller is still P1 (owner)
        // while the live stack entry controller is P0 (caster).
        assert_eq!(paused_state.objects[&ambusher].controller, P1);
        assert_eq!(paused_state.stack.len(), 1);
        assert_eq!(paused_state.stack[0].id, ambusher);
        assert_eq!(paused_state.stack[0].controller, P0);
        assert_eq!(
            paused_state
                .pending_cast
                .as_ref()
                .expect("pending_cast must be stored during pause")
                .card_id,
            ambusher_cid
        );

        // Caster P0 retains full visibility of their own paused face-down spell.
        let p0_state = filter_state_for_viewer(paused_state, P0);
        assert_eq!(
            p0_state
                .pending_cast
                .as_ref()
                .expect("caster P0 retains pending_cast")
                .card_id,
            ambusher_cid
        );
        assert_eq!(p0_state.objects[&ambusher].name, "Culvert Ambusher");

        // Opponent P1 (exiled card's owner) and SPECTATOR must receive zero printed identity.
        for viewer in [P1, SPECTATOR] {
            let filtered_events = filter_events_for_viewer(&result.events, paused_state, viewer);
            assert!(
                !filtered_events.iter().any(|event| {
                    event_leaks_face_down_identity(event, "Culvert Ambusher", ambusher_cid)
                }),
                "paused cross-owner cast events leaked identity to {viewer:?}: {filtered_events:?}"
            );
            let viewer_state = filter_state_for_viewer(paused_state, viewer);
            assert_eq!(
                viewer_state
                    .pending_cast
                    .as_ref()
                    .expect("pending_cast remains present")
                    .card_id,
                CardId(0),
                "paused cross-owner pending_cast.card_id must be masked for {viewer:?}"
            );
            assert!(
                !json_value_leaks_face_down_identity(
                    &serde_json::to_value(&viewer_state)
                        .expect("projected paused GameState must serialize"),
                    "Culvert Ambusher",
                    ambusher_cid
                ),
                "paused cross-owner projected state leaked Culvert Ambusher identity to {viewer:?}"
            );
        }

        result = runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .expect("P0 answers replacement-order choice");
        assert!(pauses <= 4, "too many replacement pauses");
    }
    assert!(pauses >= 1);

    // After answering replacement choices, Culvert Ambusher completes casting onto the stack face down.
    let stack_state = runner.state();
    assert_eq!(stack_state.objects[&ambusher].zone, Zone::Stack);
    assert!(stack_state.objects[&ambusher].face_down);
    assert_eq!(stack_state.objects[&ambusher].controller, P0);
    assert!(stack_state.pending_cast.is_none());
    for viewer in [P1, SPECTATOR] {
        let viewer_state = filter_state_for_viewer(stack_state, viewer);
        assert!(
            !json_value_leaks_face_down_identity(
                &serde_json::to_value(&viewer_state)
                    .expect("projected stack GameState must serialize"),
                "Culvert Ambusher",
                ambusher_cid
            ),
            "post-pause stack state leaked Culvert Ambusher identity to {viewer:?}"
        );
    }
}

fn strip_json_field(value: &mut Value, field: &str) -> usize {
    match value {
        Value::Object(map) => {
            let mut removed = usize::from(map.remove(field).is_some());
            for child in map.values_mut() {
                removed += strip_json_field(child, field);
            }
            removed
        }
        Value::Array(items) => items
            .iter_mut()
            .map(|item| strip_json_field(item, field))
            .sum(),
        _ => 0,
    }
}

/// CR 406.3a + CR 702.168b + CR 734.1: Casting a Gonti face-down exiled card with Disguise via
/// `CastSpell { payment_mode: CastPaymentMode::Manual }` enters `WaitingFor::ManaPayment` with
/// `restore_face_down_in_origin_zone == Some(true)`. Round-tripping that paused state through
/// `PersistedGameState` and cancelling preserves face-down exile without leaking identity, legacy
/// saves missing `restore_face_down_in_origin_zone` are refused for exile face-down casts (both
/// `Trusted` and `Raw`), and a face-up exile `PlayFromExile` control restores face up on cancel.
#[test]
fn gonti_manual_mana_payment_cancel_and_restore_preserves_face_down_exile() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ambusher = scenario.add_real_card(P1, "Culvert Ambusher", Zone::Library, db);
    for _ in 0..3 {
        scenario.add_real_card(P1, "Forest", Zone::Library, db);
    }
    let gonti = scenario.add_real_card(P0, "Gonti, Lord of Luxury", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        [
            ManaType::Black,
            ManaType::Black,
            ManaType::Colorless,
            ManaType::Colorless,
        ]
        .into_iter()
        .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
        .collect(),
    );
    let mut runner = scenario.build();

    let ambusher_cid = runner.state().objects[&ambusher].card_id;
    assert_ne!(ambusher_cid, CardId(0));

    // Cast Gonti and resolve its ETB dig, exiling P1's Culvert Ambusher face down.
    let _ = runner.cast(gonti).commit();
    let mut picked_ambusher = false;
    for _ in 0..24 {
        match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection { target_slots, .. } => {
                let target = target_slots[0].legal_targets[0].clone();
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(target),
                    })
                    .expect("Gonti ETB must target P1");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept Gonti optional clause");
            }
            WaitingFor::DigChoice { cards, .. } => {
                assert!(cards.contains(&ambusher));
                picked_ambusher = true;
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![ambusher],
                    })
                    .expect("select Culvert Ambusher for face-down exile");
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() && picked_ambusher {
                    break;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority resolving Gonti");
            }
            other => panic!("unexpected prompt while resolving Gonti ETB: {other:?}"),
        }
    }
    assert!(picked_ambusher, "Gonti ETB must reach DigChoice");
    assert_eq!(runner.state().objects[&ambusher].zone, Zone::Exile);
    assert!(runner.state().objects[&ambusher].face_down);
    assert!(runner.state().objects[&ambusher].face_down_cause.is_none());
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);

    // Fund P0 with {G}{G}{G} so CastSpell { payment_mode: Manual } auto-routes to
    // CastingVariant::FaceDown -> WaitingFor::ManaPayment.
    for _ in 0..3 {
        runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
            ManaType::Green,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    let _ = runner
        .act(GameAction::CastSpell {
            object_id: ambusher,
            card_id: ambusher_cid,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("manual face-down CastSpell from Gonti exile must enter ManaPayment");

    let paused_state = runner.state().clone();
    assert!(
        matches!(
            paused_state.waiting_for,
            WaitingFor::ManaPayment { player, .. } if player == P0
        ),
        "expected WaitingFor::ManaPayment for P0, got {:?}",
        paused_state.waiting_for
    );
    let pending = paused_state
        .pending_cast
        .as_ref()
        .expect("pending_cast must be present during ManaPayment");
    assert_eq!(pending.casting_variant, CastingVariant::FaceDown);
    assert_eq!(pending.origin_zone, Zone::Exile);
    assert_eq!(pending.restore_face_down_in_origin_zone, Some(true));

    // 1. Current save round-trip -> CancelCast preserves face-down exile and P0's look/cast grants
    //    while leaking zero printed identity to P1 or SPECTATOR.
    let current_json = serde_json::to_string(&PersistedGameState::capture(paused_state.clone()))
        .expect("current PersistedGameState must serialize");
    let mut restored = serde_json::from_str::<PersistedGameState>(&current_json)
        .expect("current PersistedGameState must deserialize")
        .prepare_for_restore(PersistedRestoreFinalization::Immediate)
        .expect("current save must prepare for restore")
        .finalize_immediately()
        .expect("current save must finalize");

    let cancel_result = apply_with_rejection(&mut restored, P0, GameAction::CancelCast)
        .expect("P0 must be able to cancel restored face-down exile ManaPayment");
    let restored_obj = &restored.objects[&ambusher];
    assert_eq!(restored_obj.zone, Zone::Exile);
    assert!(
        restored_obj.face_down,
        "CancelCast from face-down exile must preserve face_down == true"
    );
    assert!(
        restored_obj.face_down_cause.is_none(),
        "CancelCast rollback must clear face_down_cause"
    );
    assert!(
        restored_obj.back_face.is_none(),
        "CancelCast rollback must restore real face and clear back_face"
    );
    assert_eq!(
        view_name(&restored, P0, ambusher),
        "Culvert Ambusher",
        "P0 must retain Gonti look grant after CancelCast"
    );
    assert!(
        spell_objects_available_to_cast(&restored, P0).contains(&ambusher),
        "P0 must retain Gonti cast grant after CancelCast"
    );
    for viewer in [P1, SPECTATOR] {
        let filtered_events = filter_events_for_viewer(&cancel_result.events, &restored, viewer);
        assert!(
            !filtered_events.iter().any(|event| {
                event_leaks_face_down_identity(event, "Culvert Ambusher", ambusher_cid)
            }),
            "CancelCast events leaked Culvert Ambusher identity to {viewer:?}: {filtered_events:?}"
        );
        let viewer_state = filter_state_for_viewer(&restored, viewer);
        assert!(
            !json_value_leaks_face_down_identity(
                &serde_json::to_value(&viewer_state)
                    .expect("projected post-cancel GameState must serialize"),
                "Culvert Ambusher",
                ambusher_cid
            ),
            "projected post-cancel state leaked Culvert Ambusher identity to {viewer:?}"
        );
    }

    // 2. Legacy v0.141.0 save (restore_face_down_in_origin_zone stripped) is refused in both
    //    Trusted and Raw forms.
    for (label, mut wire) in [
        (
            "Trusted",
            serde_json::to_value(PersistedGameState::capture(paused_state.clone()))
                .expect("Trusted wire must serialize"),
        ),
        (
            "Raw",
            serde_json::to_value(PersistedGameState::Raw(Box::new(paused_state.clone())))
                .expect("Raw wire must serialize"),
        ),
    ] {
        let stripped = strip_json_field(&mut wire, "restore_face_down_in_origin_zone");
        assert!(
            stripped >= 1,
            "{label} wire reach guard: expected restore_face_down_in_origin_zone in JSON"
        );
        let err = serde_json::from_value::<PersistedGameState>(wire)
            .expect("legacy wire must decode")
            .prepare_for_restore(PersistedRestoreFinalization::Immediate)
            .expect_err("legacy face-down exile pending cast must be refused on restore");
        assert!(
            matches!(
                err,
                PersistedRestoreError::LegacyPendingCastNotRestorable(_)
            ),
            "{label} legacy wire expected LegacyPendingCastNotRestorable, got {err:?}"
        );
    }

    // 3. Control: face-up exile Culvert Ambusher (PlayFromExile) enters ManaPayment with
    //    restore_face_down_in_origin_zone == Some(false), round-trips, and cancels face up.
    let mut ctrl_scenario = GameScenario::new();
    ctrl_scenario.at_phase(Phase::PreCombatMain);
    let ctrl_ambusher = ctrl_scenario.add_real_card(P1, "Culvert Ambusher", Zone::Exile, db);
    ctrl_scenario.with_mana_pool(
        P0,
        [ManaType::Green, ManaType::Green, ManaType::Green]
            .into_iter()
            .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut ctrl_runner = ctrl_scenario.build();
    let ctrl_cid = ctrl_runner.state().objects[&ctrl_ambusher].card_id;
    ctrl_runner
        .state_mut()
        .objects
        .get_mut(&ctrl_ambusher)
        .expect("control Culvert Ambusher exists")
        .casting_permissions
        .push(CastingPermission::PlayFromExile {
            provenance: PlayFromExileProvenance::Impulse,
            duration: Duration::UntilEndOfTurn,
            granted_to: P0,
            mode: CardPlayMode::Cast,
            frequency: CastFrequency::Unlimited,
            source_id: None,
            invalidation: None,
            source_name: None,
            exiled_by_ability_controller: None,
            mana_spend_permission: None,
            graveyard_replacement: None,
            card_filter: None,
            single_use_group: None,
            single_use: false,
            cast_cost_modifier: None,
            alt_ability_cost: None,
            without_paying_mana_cost: false,
            land_enter_tapped: EtbTapState::Unspecified,
            play_window: None,
        });
    assert!(!ctrl_runner.state().objects[&ctrl_ambusher].face_down);

    let _ = ctrl_runner
        .act(GameAction::CastSpell {
            object_id: ctrl_ambusher,
            card_id: ctrl_cid,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("manual face-down CastSpell from face-up exile must enter ManaPayment");
    let ctrl_paused = ctrl_runner.state().clone();
    assert!(
        matches!(
            ctrl_paused.waiting_for,
            WaitingFor::ManaPayment { player, .. } if player == P0
        ),
        "expected WaitingFor::ManaPayment for P0 control, got {:?}",
        ctrl_paused.waiting_for
    );
    let ctrl_pending = ctrl_paused
        .pending_cast
        .as_ref()
        .expect("control pending_cast must be present");
    assert_eq!(ctrl_pending.casting_variant, CastingVariant::FaceDown);
    assert_eq!(ctrl_pending.origin_zone, Zone::Exile);
    assert_eq!(ctrl_pending.restore_face_down_in_origin_zone, Some(false));

    let ctrl_json = serde_json::to_string(&PersistedGameState::capture(ctrl_paused))
        .expect("control PersistedGameState must serialize");
    let mut ctrl_restored = serde_json::from_str::<PersistedGameState>(&ctrl_json)
        .expect("control PersistedGameState must deserialize")
        .prepare_for_restore(PersistedRestoreFinalization::Immediate)
        .expect("control save must prepare for restore")
        .finalize_immediately()
        .expect("control save must finalize");

    let _ = apply_with_rejection(&mut ctrl_restored, P0, GameAction::CancelCast)
        .expect("P0 must be able to cancel restored face-up exile ManaPayment");
    let ctrl_obj = &ctrl_restored.objects[&ctrl_ambusher];
    assert_eq!(ctrl_obj.zone, Zone::Exile);
    assert!(
        !ctrl_obj.face_down,
        "CancelCast from face-up exile must restore face_down == false"
    );
    assert!(ctrl_obj.face_down_cause.is_none());
    assert!(ctrl_obj.back_face.is_none());
    assert_eq!(ctrl_obj.name, "Culvert Ambusher");
}

/// CR 702.168b + CR 707.2 + CR 707.10 + CR 708.2: Copying a face-down spell that has been
/// modified by a non-copiable continuous effect (`Purelace`, making it white) builds the copy
/// strictly from `CopiableValues`, so the original stays white and face down while the copy on
/// the stack is colorless, face up, nameless, 2/2 Creature with `Ward {2}`, and leaks zero
/// printed identity to opponents or spectators.
#[test]
fn copying_purelaced_face_down_spell_stays_colorless_on_stack() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ambusher = scenario.add_real_card(P0, "Culvert Ambusher", Zone::Hand, db);
    let purelace = scenario.add_real_card(P1, "Purelace", Zone::Hand, db);
    let see_double = scenario.add_real_card(P1, "See Double", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        [ManaType::Green, ManaType::Green, ManaType::Green]
            .into_iter()
            .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
            .collect(),
    );
    scenario.with_mana_pool(
        P1,
        [
            ManaType::White,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Blue,
            ManaType::Blue,
        ]
        .into_iter()
        .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
        .collect(),
    );
    let mut runner = scenario.build();

    let ambusher_cid = runner.state().objects[&ambusher].card_id;
    assert_ne!(ambusher_cid, CardId(0));

    // P0 casts Culvert Ambusher face down via PlayFaceDown.
    let cast_face_down = runner
        .act(GameAction::PlayFaceDown {
            object_id: ambusher,
            card_id: ambusher_cid,
        })
        .expect("P0 casts Culvert Ambusher face down");
    assert_eq!(runner.state().objects[&ambusher].zone, Zone::Stack);
    assert!(runner.state().objects[&ambusher].face_down);

    // P0 passes priority to P1; P1 casts Purelace targeting the face-down spell and resolves it.
    let _ = runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority to P1");
    let _ = runner.cast(purelace).target_object(ambusher).commit();
    let _ = runner
        .act(GameAction::PassPriority)
        .expect("P1 passes priority over Purelace");
    let purelace_resolved = runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority to resolve Purelace");

    // Reach guard: Purelace turned the face-down spell white on the stack.
    assert_eq!(runner.state().objects[&ambusher].zone, Zone::Stack);
    assert!(runner.state().objects[&ambusher].face_down);
    assert_eq!(
        runner.state().objects[&ambusher].color,
        vec![ManaColor::White],
        "reach guard: Purelace must make the face-down spell white on the stack"
    );

    // P0 passes priority to P1; P1 casts printed See Double (CR 601.2b mode 0 + CR 601.2h {2}{U}{U})
    // targeting the Purelaced face-down spell.
    let _ = runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority to P1 after Purelace");
    let _ = runner
        .cast(see_double)
        .modes(&[0])
        .target_object(ambusher)
        .commit();
    assert_eq!(
        runner.state().players[1].mana_pool.total(),
        0,
        "CR 601.2h: printed Purelace ({{W}}) + See Double ({{2}}{{U}}{{U}}) must spend all 5 mana"
    );
    let _ = runner
        .act(GameAction::PassPriority)
        .expect("P1 passes priority over See Double");
    let see_double_resolved = runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority to resolve See Double");

    let after_copy = runner.state();
    // Original stays white and face down on the stack.
    let original = &after_copy.objects[&ambusher];
    assert_eq!(original.zone, Zone::Stack);
    assert!(original.face_down);
    assert_eq!(original.color, vec![ManaColor::White]);

    // Copy on the stack is colorless, face up, nameless 2/2 Creature with Ward {2}.
    assert_eq!(after_copy.stack.len(), 2);
    let copy_id = after_copy
        .stack
        .iter()
        .find(|entry| entry.id != ambusher)
        .expect("See Double must create a copy on the stack")
        .id;
    let copy_obj = &after_copy.objects[&copy_id];
    assert_eq!(copy_obj.zone, Zone::Stack);
    assert_eq!(copy_obj.controller, P1);
    assert!(copy_obj.is_token);
    assert!(
        copy_obj.color.is_empty(),
        "CR 707.2: copy of Purelaced face-down spell must be colorless, got {:?}",
        copy_obj.color
    );
    assert!(
        copy_obj.base_color.is_empty(),
        "CR 707.2: copy base_color must be colorless, got {:?}",
        copy_obj.base_color
    );
    assert!(!copy_obj.face_down);
    assert!(copy_obj.back_face.is_none());
    assert_eq!(copy_obj.card_id, CardId(0));
    assert!(copy_obj.name.is_empty());
    assert!(copy_obj.base_name.is_empty());
    assert_eq!(copy_obj.power(Reader::Outside), Some(2));
    assert_eq!(copy_obj.toughness(Reader::Outside), Some(2));
    assert!(copy_obj.card_types.core_types.contains(&CoreType::Creature));
    assert!(
        copy_obj
            .keywords
            .contains(&Keyword::Ward(WardCost::Mana(ManaCost::generic(2)))),
        "copy of disguised spell must retain Ward {{2}}: {:?}",
        copy_obj.keywords
    );

    // Zero printed identity leaks to P1 or SPECTATOR in events or state.
    for viewer in [P1, SPECTATOR] {
        for (label, batch) in [
            ("cast_face_down", &cast_face_down.events),
            ("purelace_resolved", &purelace_resolved.events),
            ("see_double_resolved", &see_double_resolved.events),
        ] {
            let filtered = filter_events_for_viewer(batch, after_copy, viewer);
            assert!(
                !filtered.iter().any(|event| {
                    event_leaks_face_down_identity(event, "Culvert Ambusher", ambusher_cid)
                }),
                "{label} events leaked Culvert Ambusher identity to {viewer:?}: {filtered:?}"
            );
        }
        let viewer_state = filter_state_for_viewer(after_copy, viewer);
        assert!(
            !json_value_leaks_face_down_identity(
                &serde_json::to_value(&viewer_state)
                    .expect("projected post-copy GameState must serialize"),
                "Culvert Ambusher",
                ambusher_cid
            ),
            "projected post-copy state leaked Culvert Ambusher identity to {viewer:?}"
        );
    }
}

const KARN_SCION_OF_URZA: &str = "+1: Reveal the top two cards of your library. An opponent chooses one of them. Put that card into your hand and exile the other with a silver counter on it.\n−1: Put a card you own with a silver counter on it from exile into your hand.\n−2: Create a 0/0 colorless Construct artifact creature token with \"This token gets +1/+1 for each artifact you control.\"";

/// CR 400.2 + CR 406.3: a face-up card leaving exile for its owner's hand stays public.
#[test]
fn face_up_exile_to_hand_stays_public() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let karn = scenario
        .add_planeswalker_from_oracle(P0, "Karn, Scion of Urza", "Karn", 5, KARN_SCION_OF_URZA)
        .id();
    let exiled = scenario.add_spell_to_exile(P0, "Probe Silvered", true).id();
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&exiled)
        .unwrap()
        .counters_mut(Reader::Outside)
        .insert(CounterType::Generic("silver".to_string()), 1);
    let outcome = runner.activate(karn, 1).target_object(exiled).resolve();
    let state = outcome.state();
    assert_eq!(state.objects[&exiled].zone, Zone::Hand);
    let exile_to_hand = vec![(Zone::Exile, Zone::Hand)];
    for viewer in [P0, P1, SPECTATOR] {
        assert_eq!(
            viewer_named_moves(outcome.events(), state, viewer, exiled, "Probe Silvered"),
            exile_to_hand
        );
    }
}

/// Acts until the stack is empty and priority returns, picking from `picks` at every card choice;
/// returns every event.
fn drive_to_empty_stack(runner: &mut GameRunner, picks: &[ObjectId]) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..32 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return events,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            // CR 608.2d: branch 0 searches every listed zone.
            zones @ WaitingFor::ChooseOneOfBranch { .. } if is_zone_choice(zones) => {
                GameAction::ChooseBranch { index: 0 }
            }
            WaitingFor::SearchChoice { cards, count, .. }
            | WaitingFor::ChooseFromZoneChoice { cards, count, .. } => GameAction::SelectCards {
                cards: picks
                    .iter()
                    .filter(|id| cards.contains(id))
                    .chain(cards.iter().filter(|id| !picks.contains(id)))
                    .copied()
                    .take(*count)
                    .collect(),
            },
            other => panic!("unexpected prompt {other:?}"),
        };
        events.extend(runner.act(action).unwrap().events);
    }
    panic!("the stack never emptied");
}

/// Passes priority until the current stack empties or a non-Priority prompt appears,
/// returning the last `ActionResult` produced by passing priority.
fn pass_until_stack_empty_or_prompt(runner: &mut GameRunner) -> ActionResult {
    let mut last = None;
    for _ in 0..16 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                last = Some(
                    runner
                        .act(GameAction::PassPriority)
                        .expect("PassPriority must succeed"),
                );
            }
            _ => break,
        }
    }
    last.expect("expected at least one PassPriority while resolving the stack")
}

/// CR 400.2 + CR 404.2 + CR 708.3: Yedora's face-down return from the public
/// graveyard publishes a Graveyard → Battlefield log row naming the card on the
/// accept action's own `ActionResult.log_entries`, while the returned permanent
/// stays face down.
#[test]
fn face_down_return_from_a_public_zone_stays_public() {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    scenario.add_real_card(P0, "Yedora, Grave Gardener", Zone::Battlefield, db);
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    let mut runner = scenario.build();

    let _ = runner.cast(murder).target_objects(&[bear]).commit();
    // Pass priority to resolve Murder (killing Grizzly Bears) and then begin
    // resolving Yedora's triggered ability up to its mandatory optional prompt.
    let mut saw_dies_line = false;
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ) {
            break;
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "expected Priority while resolving Murder/Yedora, got {:?}",
            runner.state().waiting_for
        );
        let step = runner
            .act(GameAction::PassPriority)
            .expect("PassPriority should advance Murder and Yedora's trigger");
        if step.log_entries.iter().any(|entry| {
            is_move_line(
                entry,
                bear,
                Zone::Battlefield,
                Zone::Graveyard,
                Some("Grizzly Bears"),
            )
        }) {
            saw_dies_line = true;
        }
    }
    assert!(
        saw_dies_line,
        "Murder resolution must publish a dies log row naming Grizzly Bears"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, .. } if player == P0
        ),
        "Yedora's trigger must prompt P0 unconditionally, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Graveyard,
        "Grizzly Bears must be in the graveyard before accepting Yedora's return"
    );

    // Accept Yedora's optional return and inspect the accept action's own
    // published `log_entries` and opponent-filtered events.
    let accepted = runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting Yedora's optional return must succeed");
    let state = runner.state();
    assert!(
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "expected empty stack and Priority after accepting Yedora, got stack={} waiting={:?}",
        state.stack.len(),
        state.waiting_for
    );
    assert_eq!(state.objects[&bear].zone, Zone::Battlefield);
    assert!(
        state.objects[&bear].face_down,
        "returned Grizzly Bears must be face down"
    );
    assert!(
        accepted.log_entries.iter().any(|entry| is_move_line(
            entry,
            bear,
            Zone::Graveyard,
            Zone::Battlefield,
            Some("Grizzly Bears")
        )),
        "accepting Yedora must publish a Graveyard -> Battlefield row naming Grizzly Bears: {:?}",
        accepted.log_entries
    );
    assert_eq!(
        viewer_named_moves(&accepted.events, state, P1, bear, "Grizzly Bears"),
        vec![(Zone::Graveyard, Zone::Battlefield)],
        "opponent event channel must retain the public Graveyard -> Battlefield move"
    );
}

/// Whether any published log row names `id` as `name`.
fn log_names(entries: &[GameLogEntry], id: ObjectId, name: &str) -> bool {
    entries.iter().any(|entry| {
        entry.segments.iter().any(|segment| {
            matches!(
                segment,
                LogSegment::CardName { object_id, name: logged } if *object_id == id && logged == name
            )
        })
    })
}

/// The departure face the `from -> to` move of `id` recorded in `events`.
fn departure_face(events: &[GameEvent], id: ObjectId, from: Zone, to: Zone) -> Option<FaceState> {
    events.iter().find_map(|event| match event {
        GameEvent::ZoneChanged {
            object_id,
            from: Some(moved_from),
            to: moved_to,
            record,
        } if *object_id == id && *moved_from == from && *moved_to == to => {
            record.departed_face_down
        }
        _ => None,
    })
}

/// CR 406.3 + CR 701.24a: a card that went through a shuffled face-down pile onto
/// the battlefield face down left exile face down, and the log of that action has no
/// row naming it as that permanent. A face-up departure into the pile
/// (`public_origin`, CR 400.2) keeps its row, with the name cleared; a hidden one
/// (a library card) has no row at all.
fn assert_pile_move_concealment(
    result: &ActionResult,
    state: &GameState,
    id: ObjectId,
    name: &str,
    public_origin: Option<Zone>,
) {
    let entries = &result.log_entries;
    assert_eq!(
        state.objects[&id].zone,
        Zone::Battlefield,
        "reach guard: {name}"
    );
    assert!(
        state.objects[&id].face_down,
        "reach guard: {name} returned face down"
    );
    assert_eq!(
        departure_face(&result.events, id, Zone::Exile, Zone::Battlefield),
        Some(FaceState::FaceDown),
        "{name} must have been exiled face down in the pile"
    );
    if let Some(origin) = public_origin {
        assert!(
            entries
                .iter()
                .any(|entry| is_move_line(entry, id, origin, Zone::Exile, Some(""))),
            "{name}'s public departure into the pile keeps an unnamed row: {entries:?}"
        );
    }
    assert!(
        !log_names(entries, id, name),
        "no row of this action's log may name {name}: {entries:?}"
    );
    assert!(
        !entries
            .iter()
            .any(|entry| is_move_line(entry, id, Zone::Exile, Zone::Battlefield, None)),
        "the face-down pile's Exile -> Battlefield move stays out of the log: {entries:?}"
    );
    assert!(
        !viewer_named_moves(&result.events, state, P1, id, name)
            .contains(&(Zone::Exile, Zone::Battlefield)),
        "the opponent's events must not name {name} leaving the pile"
    );
}

/// CR 400.2 + CR 406.3 + CR 701.40a: discriminating pair for
/// `face_down_return_from_a_public_zone_stays_public` — Ghastly Conscription exiles
/// the creature cards face down, shuffles that pile, and manifests them, so the
/// log of that action omits both manifest return rows and names neither card.
#[test]
fn ghastly_manifest_from_face_down_exile_stays_hidden_in_log() {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        (0..7)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Graveyard, db);
    let runeclaw = scenario.add_real_card(P1, "Runeclaw Bear", Zone::Graveyard, db);
    let spell = scenario.add_real_card(P0, "Ghastly Conscription", Zone::Hand, db);
    let mut runner = scenario.build();

    let _ = runner.cast(spell).target_player(P1).commit();
    let resolved = pass_until_stack_empty_or_prompt(&mut runner);
    let state = runner.state();
    assert!(
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "expected empty stack and Priority after Ghastly Conscription, got stack={} waiting={:?}",
        state.stack.len(),
        state.waiting_for
    );
    for (id, name) in [(bears, "Grizzly Bears"), (runeclaw, "Runeclaw Bear")] {
        assert_pile_move_concealment(&resolved, state, id, name, Some(Zone::Graveyard));
    }
}

/// CR 406.3 + CR 701.24a + CR 701.58a: Expose the Culprit mode 2 exiles the chosen
/// face-up creatures with disguise in a face-down pile, shuffles that pile, and
/// cloaks them — the selection action's published log cannot tie either printed
/// card to its cloaked permanent.
#[test]
fn expose_the_culprit_cloak_from_face_down_pile_stays_hidden_in_log() {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        (0..2)
            .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
            .collect(),
    );
    let dog_walker = scenario.add_real_card(P0, "Dog Walker", Zone::Battlefield, db);
    let granite_witness = scenario.add_real_card(P0, "Granite Witness", Zone::Battlefield, db);
    let spell = scenario.add_real_card(P0, "Expose the Culprit", Zone::Hand, db);
    let mut runner = scenario.build();

    let _ = runner.cast(spell).modes(&[1]).commit();
    let _ = pass_until_stack_empty_or_prompt(&mut runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseObjectsSelection { player, .. } if player == P0
        ),
        "Expose the Culprit mode 2 must prompt P0, got {:?}",
        runner.state().waiting_for
    );

    let selected = runner
        .act(GameAction::SelectTargets {
            targets: vec![
                TargetRef::Object(dog_walker),
                TargetRef::Object(granite_witness),
            ],
        })
        .expect("selecting Dog Walker and Granite Witness must succeed");
    let state = runner.state();
    assert!(
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "expected empty stack and Priority after Expose the Culprit, got stack={} waiting={:?}",
        state.stack.len(),
        state.waiting_for
    );
    for (id, name) in [
        (dog_walker, "Dog Walker"),
        (granite_witness, "Granite Witness"),
    ] {
        assert_pile_move_concealment(&selected, state, id, name, Some(Zone::Battlefield));
    }
}

/// CR 406.3 + CR 701.24a + CR 701.40a: Jeskai Infiltrator's compound "exile it and
/// the top card of your library in a face-down pile, shuffle that pile, then
/// manifest those cards" exiles both cards face down. The trigger-resolution log
/// omits both manifest return rows and never names the library card.
#[test]
fn jeskai_infiltrator_manifest_from_face_down_pile_stays_hidden_in_log() {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let infiltrator = scenario.add_real_card(P0, "Jeskai Infiltrator", Zone::Battlefield, db);
    let top_card = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    let mut runner = scenario.build();

    runner.advance_to_combat();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ),
        "expected DeclareAttackers, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(infiltrator, engine::game::combat::AttackTarget::Player(P1))],
            bands: vec![],
        })
        .expect("Jeskai Infiltrator attacks P1");
    // Pass through blocks and combat damage until the combat-damage trigger has
    // resolved and both pile members are on the battlefield.
    let mut trigger_resolved = None;
    for _ in 0..16 {
        let step = match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers { .. } => runner
                .act(GameAction::DeclareBlockers {
                    assignments: vec![],
                })
                .expect("P1 declares no blockers"),
            WaitingFor::Priority { .. } => runner
                .act(GameAction::PassPriority)
                .expect("PassPriority advances combat"),
            other => panic!("unexpected waiting state during Jeskai Infiltrator combat: {other:?}"),
        };
        if runner.state().objects[&top_card].zone == Zone::Battlefield {
            trigger_resolved = Some(step);
            break;
        }
    }
    let resolved =
        trigger_resolved.expect("Jeskai Infiltrator's combat-damage trigger must resolve");
    let state = runner.state();
    assert!(
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "expected empty stack and Priority after Jeskai Infiltrator's trigger"
    );
    assert_pile_move_concealment(
        &resolved,
        state,
        infiltrator,
        "Jeskai Infiltrator",
        Some(Zone::Battlefield),
    );
    // CR 401.2: the library card never showed its face, so it has no row at all.
    assert_pile_move_concealment(&resolved, state, top_card, "Grizzly Bears", None);
    assert!(
        !resolved.log_entries.iter().any(|entry| is_move_line(
            entry,
            top_card,
            Zone::Library,
            Zone::Exile,
            None
        )),
        "the face-down Library -> Exile move stays out of the log: {:?}",
        resolved.log_entries
    );
    assert!(
        !viewer_named_moves(&resolved.events, state, P1, top_card, "Grizzly Bears")
            .contains(&(Zone::Library, Zone::Exile)),
        "the opponent's events must not name the library card exiled face down"
    );
}

/// CR 400.2 + CR 406.3 + CR 708.3: the Exile-origin counterpart — Shorecrasher
/// Elemental exiles itself FACE UP and returns face down, so each published Exile →
/// Battlefield row and the opponent's events name it. A second activation after it
/// was turned face up is public too: the departure is the face it had as it left,
/// not anything left over from the earlier face-down return.
#[test]
fn shorecrasher_elemental_face_up_exile_return_stays_named_in_log() {
    const NAME: &str = "Shorecrasher Elemental";
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // {U} per activation, plus megamorph {4}{U} to turn it face up between them.
    scenario.with_mana_pool(
        P0,
        (0..7)
            .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
            .collect(),
    );
    let elemental = scenario.add_real_card(P0, NAME, Zone::Battlefield, db);
    let mut runner = scenario.build();

    for activation in 1..=2 {
        if activation == 2 {
            runner
                .act(GameAction::TurnFaceUp {
                    object_id: elemental,
                    x: Some(0),
                })
                .expect("turn Shorecrasher Elemental face up for its megamorph cost");
            assert!(
                !runner.state().objects[&elemental].face_down,
                "reach guard: Shorecrasher Elemental is face up before the second activation"
            );
        }
        runner
            .act(GameAction::ActivateAbility {
                source_id: elemental,
                ability_index: 0,
                payment_mode: CastPaymentMode::default(),
            })
            .expect("activating Shorecrasher Elemental must succeed");
        let resolved = pass_until_stack_empty_or_prompt(&mut runner);
        let state = runner.state();
        assert!(
            state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. }),
            "activation {activation}: expected empty stack and Priority"
        );
        assert_eq!(state.objects[&elemental].zone, Zone::Battlefield);
        assert!(
            state.objects[&elemental].face_down,
            "activation {activation}: Shorecrasher Elemental returned face down"
        );
        assert_eq!(
            departure_face(&resolved.events, elemental, Zone::Exile, Zone::Battlefield),
            Some(FaceState::FaceUp),
            "activation {activation}: it left a face-up exile"
        );
        let entries = &resolved.log_entries;
        for (from, to) in [
            (Zone::Battlefield, Zone::Exile),
            (Zone::Exile, Zone::Battlefield),
        ] {
            assert!(
                entries
                    .iter()
                    .any(|entry| is_move_line(entry, elemental, from, to, Some(NAME))),
                "activation {activation}: {from:?} -> {to:?} must be named: {entries:?}"
            );
        }
        assert!(
            viewer_named_moves(&resolved.events, state, P1, elemental, NAME)
                .contains(&(Zone::Exile, Zone::Battlefield)),
            "activation {activation}: the opponent's events keep the public face-up return"
        );
    }
}

/// Casts `spell` from P0's hand at P1 and drives it to completion, picking `found` first.
fn cast_at_p1(runner: &mut GameRunner, spell: ObjectId, found: ObjectId) -> Vec<GameEvent> {
    let _ = runner.cast(spell).target_player(P1).commit();
    drive_to_empty_stack(runner, &[found])
}

fn searched_board() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    fill_libraries(&mut scenario, &[P0, P1]);
    scenario
}

/// CR 608.2c + CR 701.24a: "that player shuffles" after a search of a target opponent's library
/// shuffles that opponent's library, whoever ends up controlling the found card.
#[test]
fn searched_player_shuffles_their_library() {
    let mut shuffled = Vec::new();
    // Bribery: the found creature enters under the searcher's control.
    let mut scenario = searched_board();
    let found = scenario.add_card_to_library_top(P1, "Probe Foreign Creature");
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Bribery", false, "Search target opponent's library for a creature card and put that card onto the battlefield under your control. Then that player shuffles.")
        .id();
    let mut runner = scenario.build();
    {
        let obj = runner.state_mut().objects.get_mut(&found).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.base_card_types = obj.card_types.clone();
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));
        obj.set_copiable_base_power(Some(2));
        obj.set_copiable_base_toughness(Some(2));
    }
    let events = cast_at_p1(&mut runner, spell, found);
    assert_eq!(runner.state().objects[&found].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&found].controller, P0);
    shuffled.push((
        "Bribery",
        shuffled_library(&events, P1),
        shuffled_library(&events, P0),
    ));

    // Knowledge Exploitation: the searcher casts the found card.
    let mut scenario = searched_board();
    let found = scenario
        .add_spell_to_library_top(P1, "Probe Foreign Instant", true)
        .id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Knowledge Exploitation", false, "Prowl {3}{U} (You may cast this for its prowl cost if you dealt combat damage to a player this turn with a Rogue.)\nSearch target opponent's library for an instant or sorcery card. You may cast that card without paying its mana cost. Then that player shuffles.")
        .id();
    let mut runner = scenario.build();
    let events = cast_at_p1(&mut runner, spell, found);
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::SpellCast { object_id, controller, .. } if *object_id == found && *controller == P0
    )));
    shuffled.push((
        "Knowledge Exploitation",
        shuffled_library(&events, P1),
        shuffled_library(&events, P0),
    ));

    // Gifts Given: the anaphor is "that player shuffles their library".
    let mut scenario = searched_board();
    let found = scenario.add_card_to_library_top(P1, "Probe Foreign Gift");
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Gifts Given", true, "Search target opponent's library for four cards with different names and reveal them. That player chooses two of those cards. Put the chosen cards into the player's graveyard and the rest into your hand. Then that player shuffles their library.")
        .id();
    let mut runner = scenario.build();
    let events = cast_at_p1(&mut runner, spell, found);
    assert_ne!(runner.state().objects[&found].zone, Zone::Library);
    shuffled.push((
        "Gifts Given",
        shuffled_library(&events, P1),
        shuffled_library(&events, P0),
    ));

    // Earwig Squad: the search is a triggered ability's.
    let mut scenario = searched_board();
    let found = scenario.add_card_to_library_top(P1, "Probe Foreign Found");
    let earwig = scenario
        .add_creature_to_hand_from_oracle(P0, "Earwig Squad", 5, 3, "Prowl {2}{B} (You may cast this for its prowl cost if you dealt combat damage to a player this turn with a Goblin or Rogue.)\nWhen this creature enters, if its prowl cost was paid, search target opponent's library for three cards and exile them. Then that player shuffles.")
        .with_subtypes(vec!["Goblin", "Rogue"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
            generic: 3,
        })
        .id();
    scenario.with_mana_pool(
        P0,
        [ManaType::Colorless, ManaType::Colorless, ManaType::Black]
            .into_iter()
            .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    runner
        .state_mut()
        .creature_types_dealt_combat_damage_this_turn
        .insert((P0, "Rogue".to_string()));
    let _ = runner.cast(earwig).commit();
    let events = drive_to_empty_stack(&mut runner, &[found]);
    assert_eq!(runner.state().objects[&found].zone, Zone::Exile);
    shuffled.push((
        "Earwig Squad",
        shuffled_library(&events, P1),
        shuffled_library(&events, P0),
    ));
    assert_eq!(
        shuffled,
        [
            "Bribery",
            "Knowledge Exploitation",
            "Gifts Given",
            "Earwig Squad"
        ]
        .map(|member| (member, true, false))
    );
}

const AUDITORE_AMBUSH: &str = "Choose one or both —\n• Return target creature to its owner's hand.\n• Target player searches their library and/or graveyard for a card named Ezio, Blade of Vengeance, reveals it, and puts it into their hand. If they search their library this way, they shuffle.";

/// Casts Auditore Ambush from P0 with `modes` at P1's bear and at P1 as the searching player,
/// optionally bolting the bear in response, and drives it to an empty stack; returns the zones of
/// the bear and P1's Ezio, then whether P1's and P0's libraries were shuffled.
fn auditore_ambush_outcome(modes: &[usize], bolt_the_creature: bool) -> (Zone, Zone, bool, bool) {
    let mut scenario = searched_board();
    let found = scenario.add_card_to_library_top(P1, "Ezio, Blade of Vengeance");
    let bear = scenario.add_creature(P1, "Probe Bear", 2, 2).id();
    let bolt = scenario.add_bolt_to_hand(P0);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Auditore Ambush", false, AUDITORE_AMBUSH)
        .id();
    let mut runner = scenario.build();
    let cast = runner.cast(spell).modes(modes);
    let cast = if modes.contains(&0) {
        cast.target_object(bear)
    } else {
        cast
    };
    let mut commit = cast.target_player(P1).commit();
    if bolt_the_creature {
        let _ = commit.cast(bolt).target_object(bear).commit();
    }
    let events = drive_to_empty_stack(&mut runner, &[found]);
    let objects = &runner.state().objects;
    (
        objects[&bear].zone,
        objects[&found].zone,
        shuffled_library(&events, P1),
        shuffled_library(&events, P0),
    )
}

/// CR 700.2c + CR 608.2c: "they" in the search mode is that mode's target player, whichever
/// mode is chosen with it.
#[test]
fn auditore_ambush_both_modes_shuffle_the_searched_players_library() {
    assert_eq!(
        auditore_ambush_outcome(&[0, 1], false),
        (Zone::Hand, Zone::Hand, true, false)
    );
}

#[test]
fn auditore_ambush_search_mode_alone_shuffles_the_searched_players_library() {
    assert_eq!(
        auditore_ambush_outcome(&[1], false),
        (Zone::Battlefield, Zone::Hand, true, false)
    );
}

/// CR 608.2b: the illegal creature target does not stop the search mode's legal target player.
#[test]
fn auditore_ambush_illegal_creature_target_still_shuffles_the_searched_player() {
    assert_eq!(
        auditore_ambush_outcome(&[0, 1], true),
        (Zone::Graveyard, Zone::Hand, true, false)
    );
}

const LEYLINE_OF_ANTICIPATION: &str = "If this card is in your opening hand, you may begin the game with it on the battlefield.\nYou may cast spells as though they had flash.";
const LEYLINE_OF_SANCTITY: &str = "If this card is in your opening hand, you may begin the game with it on the battlefield.\nYou have hexproof. (You can't be the target of spells or abilities your opponents control.)";

/// CR 608.2b: when the searched player becomes an illegal target, "if they search their library
/// this way, they shuffle" needs information about them, so no library is shuffled.
#[test]
fn auditore_ambush_illegal_searched_player_shuffles_no_library() {
    let mut scenario = searched_board();
    let found = scenario.add_card_to_library_top(P1, "Ezio, Blade of Vengeance");
    let bear = scenario.add_creature(P1, "Probe Bear", 2, 2).id();
    scenario.add_enchantment_from_oracle(P1, "Leyline of Anticipation", LEYLINE_OF_ANTICIPATION);
    let sanctity = scenario
        .add_spell_to_hand(P1, "Leyline of Sanctity", false)
        .as_enchantment()
        .from_oracle_text(LEYLINE_OF_SANCTITY)
        .with_mana_cost(ManaCost::zero())
        .id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Auditore Ambush", false, AUDITORE_AMBUSH)
        .id();
    let mut runner = scenario.build();
    let _ = runner
        .cast(spell)
        .modes(&[0, 1])
        .target_object(bear)
        .target_player(P1)
        .commit();
    pass_priority_to(&mut runner, P1);
    let _ = runner.cast(sanctity).commit();
    let events = drive_to_empty_stack(&mut runner, &[found]);
    // CR 702.11c: the response made P1 an illegal target; the creature mode still resolved.
    assert!(engine::game::static_abilities::player_has_hexproof(
        runner.state(),
        P1
    ));
    let objects = &runner.state().objects;
    assert_eq!(objects[&bear].zone, Zone::Hand);
    assert_eq!(objects[&found].zone, Zone::Library);
    assert_eq!(
        (shuffled_library(&events, P1), shuffled_library(&events, P0)),
        (false, false)
    );
}

const DROMOKAS_COMMAND: &str = "Choose two —\n• Prevent all damage target instant or sorcery spell would deal this turn.\n• Target player sacrifices an enchantment of their choice.\n• Put a +1/+1 counter on target creature.\n• Target creature you control fights target creature you don't control.";

/// CR 701.14b: when the fight mode's opposing fighter is an illegal target, neither creature fights.
#[test]
fn illegal_later_mode_fighter_means_no_fight() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let countered = scenario.add_creature(P0, "Probe Countered", 1, 5).id();
    let fighter = scenario.add_creature(P0, "Probe Fighter", 2, 6).id();
    let foe = scenario.add_creature(P1, "Probe Foe", 4, 3).id();
    let bolt = scenario.add_bolt_to_hand(P0);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Dromoka's Command", true, DROMOKAS_COMMAND)
        .id();
    let mut runner = scenario.build();
    let mut commit = runner
        .cast(spell)
        .modes(&[2, 3])
        .target_objects(&[countered, fighter, foe])
        .commit();
    let _ = commit.cast(bolt).target_object(foe).commit();
    drive_to_empty_stack(&mut runner, &[]);
    let objects = &runner.state().objects;
    assert_eq!(objects[&foe].zone, Zone::Graveyard);
    assert_eq!(
        objects[&countered]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&1)
    );
    assert_eq!(
        (
            objects[&countered].damage_marked(Reader::Outside),
            objects[&fighter].damage_marked(Reader::Outside)
        ),
        (0, 0)
    );
}

fn json_objects<'a>(value: &'a serde_json::Value, out: &mut Vec<&'a serde_json::Value>) {
    match value {
        serde_json::Value::Object(map) => {
            out.push(value);
            map.values().for_each(|child| json_objects(child, out));
        }
        serde_json::Value::Array(items) => items.iter().for_each(|child| json_objects(child, out)),
        _ => {}
    }
}

/// The searcher's look is bound for face-down search exiles from the library only, so every
/// exported one must come from there.
#[test]
fn face_down_search_exiles_come_only_from_the_library() {
    let Some(export) = crate::support::shared_card_export_json() else {
        return;
    };
    let mut objects = Vec::new();
    export
        .values()
        .for_each(|face| json_objects(face, &mut objects));
    let mut face_down_exiles = 0;
    for root in objects
        .into_iter()
        .filter(|object| object.get("effect").is_some() && object.get("sub_ability").is_some())
    {
        let mut subtree = Vec::new();
        json_objects(root, &mut subtree);
        if !subtree
            .iter()
            .any(|node| node.get("type").and_then(|kind| kind.as_str()) == Some("SearchLibrary"))
        {
            continue;
        }
        for node in subtree
            .into_iter()
            .filter(|node| node.get("face_down_in_exile") == Some(&serde_json::Value::Bool(true)))
        {
            face_down_exiles += 1;
            assert_eq!(node["effect"]["origin"], "Library", "{node}");
        }
    }
    assert!(face_down_exiles > 0);
}

/// CR 810.8a: P0 is the player whose draw fails (CR 704.5b), but the team loses
/// as one. Its teammate still has cards, so a row must not say that P1 tried to
/// draw from an empty library.
#[test]
fn a_shared_life_loss_is_reported_for_the_team() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P1, P2, PlayerId(3)] {
        scenario.with_library_top(player, &["Card 1", "Card 2", "Card 3"]);
    }
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P2,
            "Sign in Blood",
            false,
            "Target player draws two cards and loses 2 life.",
        )
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut state = scenario.build().state().clone();
    state.active_player = P2;
    state.priority_player = P2;
    state.waiting_for = WaitingFor::Priority { player: P2 };
    let mut runner = GameRunner::from_state(state);

    assert!(!runner.state().players[1].library.is_empty());
    runner.cast(spell).target_player(P0).commit();
    let mut losses = Vec::new();
    for _ in 0..4 {
        if runner.state().players[1].is_eliminated {
            break;
        }
        let result = runner.act(GameAction::PassPriority).expect("pass priority");
        losses.extend(
            result
                .log_entries
                .into_iter()
                .filter(|entry| {
                    entry.segments.iter().any(|segment| {
                        matches!(segment, LogSegment::Text(text) if text.contains("loses the game") || text.contains("is eliminated"))
                    })
                })
                .map(|entry| entry.segments),
        );
    }

    // One loss, one row: not one per teammate.
    assert_eq!(
        losses,
        [vec![
            LogSegment::PlayerName {
                name: "Player 1".into(),
                player_id: P0,
            },
            LogSegment::Text(
                "'s team loses the game: attempted to draw from an empty library".into(),
            ),
        ]]
    );
}

/// Passes once under a standing Auto-pass for both seats, so that one action settles the stack.
fn settle_in_one_action(runner: &mut GameRunner) -> ActionResult {
    for player in [P0, P1] {
        select_priority_passing_mode(runner.state_mut(), player, PriorityPassingMode::AutoPass)
            .expect("Auto-pass");
    }
    runner.act(GameAction::PassPriority).expect("pass priority")
}

fn failure_rows(result: &ActionResult) -> Vec<Vec<LogSegment>> {
    result
        .log_entries
        .iter()
        .filter(|entry| {
            entry.segments.iter().any(|segment| {
                matches!(segment, LogSegment::Text(text) if text.contains("doesn't resolve"))
            })
        })
        .map(|entry| entry.segments.clone())
        .collect()
}

/// CR 608.2b + CR 716.3b: Stomp is the spell that doesn't resolve, even if the card has become
/// Bonecrusher Giant in the graveyard and Planar Void exiles it within the same action.
#[test]
fn a_failed_adventure_keeps_its_name_when_the_card_moves_on_in_the_same_action() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Planar Void", Zone::Battlefield, db);
    let giant = scenario.add_real_card(P0, "Bonecrusher Giant", Zone::Hand, db);
    let calm = scenario.add_real_card(P1, "Blossoming Calm", Zone::Hand, db);
    let mana = |color| ManaUnit::new(color, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(P0, vec![mana(ManaType::Red); 2]);
    scenario.with_mana_pool(P1, vec![mana(ManaType::White)]);
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&giant].card_id;
    let mut result = runner
        .act(GameAction::CastSpell {
            object_id: giant,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast the card");
    if matches!(result.waiting_for, WaitingFor::CastOffer { .. }) {
        result = runner
            .act(GameAction::ChooseAdventureFace { creature: false })
            .expect("choose Stomp");
    }
    assert!(
        matches!(result.waiting_for, WaitingFor::TargetSelection { .. }),
        "{:?}",
        result.waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("target P1");
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.cast(calm).commit();
    assert_eq!(runner.state().stack.len(), 2);

    // The one pass also takes the windows over Planar Void's trigger.
    let last = settle_in_one_action(&mut runner);
    let position = |wanted: &dyn Fn(&GameEvent) -> bool| last.events.iter().position(wanted);
    let failed = position(&|event| {
        matches!(event, GameEvent::StackResolved { object_id, outcome }
            if *object_id == giant && *outcome == StackResolutionOutcome::AllTargetsIllegal)
    });
    let exiled = position(&|event| {
        matches!(event, GameEvent::ZoneChanged { object_id, to: Zone::Exile, .. }
            if *object_id == giant)
    });
    assert!(
        failed.is_some() && failed < exiled,
        "one action holds the failed spell, then the exile: {failed:?} {exiled:?}"
    );
    assert_eq!(runner.state().objects[&giant].name, "Bonecrusher Giant");
    assert_eq!(
        failure_rows(&last),
        [vec![
            LogSegment::CardName {
                name: "Stomp".into(),
                object_id: giant,
            },
            LogSegment::Text(" doesn't resolve: all its targets are illegal".into()),
        ]]
    );
}

const KRENKO: &str = "Krenko, Mob Boss";
/// The name Witness Protection gives the creature it enchants.
const BUSINESSPERSON: &str = "Legitimate Businessperson";

/// A game in P0's precombat main phase with these real cards and basic lands. Returns the
/// battlefield cards and the hand cards in the order given.
fn token_game(
    battlefield: &[(PlayerId, &str)],
    hand: &[(PlayerId, &str)],
    lands: &[(PlayerId, ManaColor, usize)],
) -> (GameRunner, Vec<ObjectId>, Vec<ObjectId>) {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    fill_libraries(&mut scenario, &[P0, P1]);
    for &(player, color, count) in lands {
        for _ in 0..count {
            scenario.add_basic_land(player, color);
        }
    }
    let mut place = |cards: &[(PlayerId, &str)], zone| -> Vec<ObjectId> {
        cards
            .iter()
            .map(|&(player, name)| scenario.add_real_card(player, name, zone, db))
            .collect()
    };
    let battlefield = place(battlefield, Zone::Battlefield);
    let hand = place(hand, Zone::Hand);
    (scenario.build(), battlefield, hand)
}

/// Passes through the opponent's turn to P0's next precombat main phase, where the tokens P0 has
/// now can attack (CR 302.6).
fn pass_to_own_next_main(runner: &mut GameRunner) {
    let start = runner.state().turn_number;
    for _ in 0..600 {
        let state = runner.state();
        if state.turn_number >= start + 2
            && state.active_player == P0
            && state.phase == Phase::PreCombatMain
        {
            return;
        }
        let action = match state.waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt {other:?}"),
        };
        runner.act(action).expect("the turn cycle advances");
    }
    panic!("did not reach P0's next main phase");
}

/// Passes priority until `done`, keeping trigger order, and returns the rows of those passes.
fn pass_until(runner: &mut GameRunner, done: impl Fn(&GameState) -> bool) -> Vec<GameLogEntry> {
    let mut rows = Vec::new();
    for _ in 0..16 {
        drain_order_triggers_with_identity(runner.state_mut());
        if done(runner.state()) {
            return rows;
        }
        rows.extend(runner.act(GameAction::PassPriority).unwrap().log_entries);
    }
    panic!("the wait did not end: {:?}", runner.state().waiting_for);
}

fn created_tokens(events: &[GameEvent]) -> Vec<ObjectId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::TokenCreated { object_id, .. } => Some(*object_id),
            _ => None,
        })
        .collect()
}

/// Krenko's ability with no other Goblin on P0's side: one token.
fn make_goblin(runner: &mut GameRunner, krenko: ObjectId) -> ObjectId {
    let outcome = runner.activate(krenko, 0).resolve();
    let [token] = created_tokens(outcome.events())[..] else {
        panic!("Krenko makes one Goblin");
    };
    token
}

/// Casts `spell`, resolves it and returns the rows of the whole play.
fn cast_rows(runner: &mut GameRunner, spell: ObjectId, targets: &[ObjectId]) -> Vec<GameLogEntry> {
    let before = runner.state().clone();
    let outcome = runner.cast(spell).target_objects(targets).resolve();
    resolve_log_entries(outcome.events(), &before, outcome.state())
}

/// Declares `attackers` against P1 this turn and returns the declaration's rows.
fn attack_rows(runner: &mut GameRunner, attackers: &[ObjectId]) -> Vec<GameLogEntry> {
    runner.advance_to_phase(Phase::DeclareAttackers);
    let attacks: Vec<_> = attackers
        .iter()
        .map(|&attacker| (attacker, AttackTarget::Player(P1)))
        .collect();
    runner.declare_attackers(&attacks).unwrap().log_entries
}

/// Finishes the declared combat without blocks and returns its rows.
fn combat_damage_rows(runner: &mut GameRunner) -> Vec<GameLogEntry> {
    let mut rows = Vec::new();
    for _ in 0..16 {
        let state = runner.state();
        if matches!(state.phase, Phase::EndCombat | Phase::PostCombatMain) {
            return rows;
        }
        // CR 509.1: P1 declares blockers even with no creature to block with.
        let action = if matches!(state.waiting_for, WaitingFor::DeclareBlockers { .. }) {
            GameAction::DeclareBlockers {
                assignments: vec![],
            }
        } else {
            GameAction::PassPriority
        };
        rows.extend(runner.act(action).unwrap().log_entries);
    }
    panic!("combat did not end: {:?}", runner.state().waiting_for);
}

fn first_card(entry: &GameLogEntry) -> Option<(&str, ObjectId)> {
    entry.segments.iter().find_map(|segment| match segment {
        LogSegment::CardName { name, object_id } => Some((name.as_str(), *object_id)),
        _ => None,
    })
}

/// The rows that name `id` before any other card.
fn rows_led_by(entries: &[GameLogEntry], id: ObjectId) -> Vec<&GameLogEntry> {
    entries
        .iter()
        .filter(|entry| first_card(entry).is_some_and(|(_, lead)| lead == id))
        .collect()
}

/// The first row led by `id` whose text contains `phrase`.
fn row_led_by<'a>(entries: &'a [GameLogEntry], id: ObjectId, phrase: &str) -> &'a GameLogEntry {
    rows_led_by(entries, id)
        .into_iter()
        .find(|entry| {
            entry
                .segments
                .iter()
                .any(|segment| matches!(segment, LogSegment::Text(text) if text.contains(phrase)))
        })
        .unwrap_or_else(|| panic!("no row led by {id:?} with {phrase:?}: {entries:?}"))
}

fn token_image(state: &GameState, id: ObjectId) -> Option<TokenImageRef> {
    state.objects[&id].token_image_ref.clone()
}

/// What this turn's record of `id` leaving the battlefield says about it.
fn departed_context(state: &GameState, id: ObjectId) -> &TriggerSourceContext {
    state
        .zone_changes_this_turn
        .iter()
        .find(|record| record.object_id == id && record.from_zone == Some(Zone::Battlefield))
        .and_then(|record| record.trigger_source_context())
        .expect("the departure is on record")
}

fn assert_hides_its_picture(state: &GameState, token: ObjectId) {
    let object = &state.objects[&token];
    assert!(object.face_down);
    assert_eq!(object.display_source, DisplaySource::Token);
    assert!(object.token_image_ref.is_some());
}

/// A Goblin token's rows show the picture the board shows; Krenko's own rows show none.
#[test]
fn token_rows_carry_the_board_picture() {
    let (mut runner, board, _) = token_game(&[(P0, KRENKO)], &[], &[]);
    let krenko = board[0];
    let before = runner.state().clone();
    let made = runner.activate(krenko, 0).resolve();
    let rows = resolve_log_entries(made.events(), &before, made.state());
    let [token] = created_tokens(made.events())[..] else {
        panic!("Krenko makes one Goblin");
    };
    let picture = token_image(runner.state(), token);
    assert!(picture.is_some());
    assert_eq!(
        row_led_by(&rows, token, " token is created").token_image_ref,
        picture
    );
    let krenko_rows = rows_led_by(&rows, krenko);
    assert!(!krenko_rows.is_empty());
    assert!(krenko_rows.iter().all(|row| row.token_image_ref.is_none()));

    pass_to_own_next_main(&mut runner);
    let rows = attack_rows(&mut runner, &[token]);
    assert_eq!(
        row_led_by(&rows, token, " attacks ").token_image_ref,
        picture
    );
    let rows = combat_damage_rows(&mut runner);
    assert_eq!(
        row_led_by(&rows, token, " combat damage to ").token_image_ref,
        picture
    );
}

/// Krenko's 1/1 dies to Elesh Norn's -2/-2 and ceases to exist (CR 704.5d) in the action that
/// makes it, so its rows read the picture from its departure.
#[test]
fn a_token_made_and_dead_in_one_action_keeps_its_picture() {
    let (mut runner, board, _) = token_game(
        &[(P0, KRENKO), (P1, "Elesh Norn, Grand Cenobite")],
        &[],
        &[],
    );
    let before = runner.state().clone();
    let made = runner.activate(board[0], 0).resolve();
    let [token] = created_tokens(made.events())[..] else {
        panic!("Krenko makes one Goblin");
    };
    assert!(!made.state().objects.contains_key(&token));
    let picture = departed_context(made.state(), token)
        .lki
        .token_image_ref
        .clone();
    assert!(picture.is_some());

    let created_and_died = |after: &GameState| {
        let rows = resolve_log_entries(made.events(), &before, after);
        let died = rows
            .iter()
            .find(|row| is_move_line(row, token, Zone::Battlefield, Zone::Graveyard, None))
            .expect("the death row");
        (
            row_led_by(&rows, token, " token is created")
                .token_image_ref
                .clone(),
            died.token_image_ref.clone(),
        )
    };
    assert_eq!(
        created_and_died(made.state()),
        (picture.clone(), picture.clone())
    );

    // A turn that starts later in the batch clears both. The death row then has no name to show a
    // picture beside.
    let mut next_turn = made.state().clone();
    next_turn.zone_changes_this_turn.clear();
    next_turn.lki_cache.clear();
    assert_eq!(created_and_died(&next_turn), (picture, None));
}

/// CR 708.2: Cyber Conversion turns a token face down. The object keeps its picture, but no row
/// about it shows that picture.
#[test]
fn a_face_down_token_gives_nothing_away() {
    let game = || {
        let (mut runner, board, hand) = token_game(
            &[(P0, KRENKO)],
            &[(P0, "Cyber Conversion"), (P1, "Lightning Bolt")],
            &[(P0, ManaColor::Blue, 2), (P1, ManaColor::Red, 1)],
        );
        let token = make_goblin(&mut runner, board[0]);
        let rows = cast_rows(&mut runner, hand[0], &[token]);
        assert_hides_its_picture(runner.state(), token);
        let turned = row_led_by(&rows, token, " is turned face down");
        assert_eq!(turned.token_image_ref, None);
        (runner, token, hand[1])
    };

    let (mut runner, token, _) = game();
    pass_to_own_next_main(&mut runner);
    let rows = attack_rows(&mut runner, &[token]);
    assert_hides_its_picture(runner.state(), token);
    let attack = row_led_by(&rows, token, " attacks ");
    assert_eq!(first_card(attack), Some(("", token)));
    assert_eq!(attack.token_image_ref, None);

    let (mut runner, token, bolt) = game();
    pass_priority_to(&mut runner, P1);
    let rows = cast_rows(&mut runner, bolt, &[token]);
    assert!(departed_context(runner.state(), token)
        .lki
        .token_image_ref
        .is_some());
    let about_token = rows_led_by(&rows, token);
    assert!(about_token.iter().any(|row| is_move_line(
        row,
        token,
        Zone::Battlefield,
        Zone::Graveyard,
        None
    )));
    assert!(about_token.iter().all(|row| row.token_image_ref.is_none()));
}

/// CR 708.2 + CR 612.8: Witness Protection names a face-down token; its rows show that name and
/// still no picture, both while it lives and as it dies.
#[test]
fn a_named_face_down_token_gives_no_picture() {
    let game = || {
        let (mut runner, board, hand) = token_game(
            &[(P0, KRENKO)],
            &[
                (P0, "Cyber Conversion"),
                (P0, "Witness Protection"),
                (P1, "Lightning Bolt"),
            ],
            &[(P0, ManaColor::Blue, 3), (P1, ManaColor::Red, 1)],
        );
        let token = make_goblin(&mut runner, board[0]);
        runner.cast(hand[0]).target_object(token).resolve();
        runner.cast(hand[1]).target_object(token).resolve();
        assert_hides_its_picture(runner.state(), token);
        assert_eq!(runner.state().objects[&token].name, BUSINESSPERSON);
        (runner, token, hand[2])
    };

    let (mut runner, token, _) = game();
    pass_to_own_next_main(&mut runner);
    let rows = attack_rows(&mut runner, &[token]);
    assert_hides_its_picture(runner.state(), token);
    let attack = row_led_by(&rows, token, " attacks ");
    assert_eq!(first_card(attack), Some((BUSINESSPERSON, token)));
    assert_eq!(attack.token_image_ref, None);

    let (mut runner, token, bolt) = game();
    pass_priority_to(&mut runner, P1);
    let rows = cast_rows(&mut runner, bolt, &[token]);
    assert!(departed_context(runner.state(), token)
        .lki
        .token_image_ref
        .is_some());
    let about_token = rows_led_by(&rows, token);
    assert!(about_token.iter().any(|row| is_move_line(
        row,
        token,
        Zone::Battlefield,
        Zone::Graveyard,
        Some(BUSINESSPERSON)
    )));
    assert!(about_token.iter().all(|row| row.token_image_ref.is_none()));
}

/// Exiles P0's Goblin `token` with Path to Exile, stops at the "may search" choice and returns the
/// token's move row. State-based actions wait for that choice (CR 704.3), so the token is still in
/// `objects`, face up, with its picture and its own name.
fn exile_row_while_path_waits(
    runner: &mut GameRunner,
    path: ObjectId,
    token: ObjectId,
) -> GameLogEntry {
    let before = runner.state().clone();
    let outcome = runner
        .cast(path)
        .target_object(token)
        .commit()
        .stop_at_optional()
        .resolve();
    assert!(
        matches!(
            outcome.final_waiting_for(),
            WaitingFor::OptionalEffectChoice { player, .. } if *player == P0
        ),
        "expected the search choice, got {:?}",
        outcome.final_waiting_for()
    );
    let waiting = &outcome.state().objects[&token];
    assert_eq!(waiting.zone, Zone::Exile);
    assert!(!waiting.face_down);
    assert_eq!(waiting.display_source, DisplaySource::Token);
    assert!(waiting.token_image_ref.is_some());
    resolve_log_entries(outcome.events(), &before, outcome.state())
        .into_iter()
        .find(|row| is_move_line(row, token, Zone::Battlefield, Zone::Exile, Some("Goblin")))
        .expect("the exile row names the Goblin")
}

/// CR 708.9: a face-down token is revealed as it is exiled, but it left face down, so its exile
/// row carries no picture.
#[test]
fn a_face_down_token_exiled_before_a_choice_gives_no_picture() {
    let (mut runner, board, hand) = token_game(
        &[(P0, KRENKO)],
        &[(P0, "Cyber Conversion"), (P0, "Path to Exile")],
        &[(P0, ManaColor::Blue, 2), (P0, ManaColor::White, 1)],
    );
    let token = make_goblin(&mut runner, board[0]);
    runner.cast(hand[0]).target_object(token).resolve();
    assert_hides_its_picture(runner.state(), token);

    let row = exile_row_while_path_waits(&mut runner, hand[1], token);
    let departed = departed_context(runner.state(), token);
    assert!(departed.lki.token_image_ref.is_some());
    assert_eq!(row.token_image_ref, None);
}

/// A token that left face up keeps its picture in its exile row while it waits to cease to exist.
#[test]
fn a_face_up_token_exiled_before_a_choice_keeps_its_picture() {
    let (mut runner, board, hand) = token_game(
        &[(P0, KRENKO)],
        &[(P0, "Path to Exile")],
        &[(P0, ManaColor::White, 1)],
    );
    let token = make_goblin(&mut runner, board[0]);
    let picture = token_image(runner.state(), token);
    assert!(picture.is_some());

    let row = exile_row_while_path_waits(&mut runner, hand[0], token);
    assert_eq!(row.token_image_ref, picture);
}

/// Returns P0's Goblin `token` to P0's hand with Recoil, stops at the discard choice and returns
/// the token's move row. `cards_in_hand` are the two cards P0 holds besides Recoil: a token isn't a
/// card (CR 111.6), so it takes two cards to give P0 a choice (CR 701.9b). State-based actions wait
/// for that choice (CR 704.3), so the token is still in `objects`, face up in the hand.
fn hand_row_while_recoil_waits(
    runner: &mut GameRunner,
    recoil: ObjectId,
    token: ObjectId,
    cards_in_hand: [ObjectId; 2],
) -> GameLogEntry {
    let before = runner.state().clone();
    let outcome = runner.cast(recoil).target_object(token).resolve();
    assert!(
        matches!(
            outcome.final_waiting_for(),
            WaitingFor::DiscardChoice { player, cards, .. }
                if *player == P0 && cards_in_hand.iter().all(|card| cards.contains(card))
        ),
        "expected the discard choice, got {:?}",
        outcome.final_waiting_for()
    );
    let waiting = &outcome.state().objects[&token];
    assert_eq!(waiting.zone, Zone::Hand);
    assert!(!waiting.face_down);
    resolve_log_entries(outcome.events(), &before, outcome.state())
        .into_iter()
        .find(|row| is_move_line(row, token, Zone::Battlefield, Zone::Hand, Some("Goblin")))
        .expect("the move row names the Goblin")
}

/// CR 400.2: the hand is hidden, but the token left the battlefield in public, so its move row
/// keeps its picture.
#[test]
fn a_face_up_token_returned_to_hand_before_a_choice_keeps_its_picture() {
    let (mut runner, board, hand) = token_game(
        &[(P0, KRENKO)],
        &[
            (P0, "Recoil"),
            (P0, "Grizzly Bears"),
            (P0, "Lightning Bolt"),
        ],
        &[(P0, ManaColor::Blue, 2), (P0, ManaColor::Black, 1)],
    );
    let token = make_goblin(&mut runner, board[0]);
    let picture = token_image(runner.state(), token);
    assert!(picture.is_some());

    let row = hand_row_while_recoil_waits(&mut runner, hand[0], token, [hand[1], hand[2]]);
    assert_eq!(row.token_image_ref, picture);
}

/// CR 708.9: a face-down token is revealed as it returns to hand, but it left face down, so its
/// move row carries no picture.
#[test]
fn a_face_down_token_returned_to_hand_before_a_choice_gives_no_picture() {
    let (mut runner, board, hand) = token_game(
        &[(P0, KRENKO)],
        &[
            (P0, "Cyber Conversion"),
            (P0, "Recoil"),
            (P0, "Grizzly Bears"),
            (P0, "Lightning Bolt"),
        ],
        &[(P0, ManaColor::Blue, 4), (P0, ManaColor::Black, 1)],
    );
    let token = make_goblin(&mut runner, board[0]);
    runner.cast(hand[0]).target_object(token).resolve();
    assert_hides_its_picture(runner.state(), token);

    let row = hand_row_while_recoil_waits(&mut runner, hand[1], token, [hand[2], hand[3]]);
    let departed = departed_context(runner.state(), token);
    assert!(departed.lki.token_image_ref.is_some());
    assert_eq!(row.token_image_ref, None);
}

/// CR 708.2 + CR 707.2: Mirrorweave on a face-down Goblin makes a Soldier token a nameless copy
/// that is still face up. Its attack row has no name and no picture.
#[test]
fn a_face_up_copy_of_a_face_down_token_gives_no_picture() {
    let (mut runner, board, hand) = token_game(
        &[(P0, KRENKO)],
        &[
            (P0, "Raise the Alarm"),
            (P0, "Cyber Conversion"),
            (P0, "Mirrorweave"),
        ],
        &[(P0, ManaColor::Blue, 4), (P0, ManaColor::White, 2)],
    );
    let goblin = make_goblin(&mut runner, board[0]);
    let raised = runner.cast(hand[0]).resolve();
    let soldier = created_tokens(raised.events())[0];
    let goblin_picture = token_image(runner.state(), goblin);
    assert!(goblin_picture.is_some());
    assert_ne!(token_image(runner.state(), soldier), goblin_picture);

    pass_to_own_next_main(&mut runner);
    runner.cast(hand[1]).target_object(goblin).resolve();
    runner.cast(hand[2]).target_object(goblin).resolve();
    let rows = attack_rows(&mut runner, &[soldier]);

    assert_hides_its_picture(runner.state(), goblin);
    assert_eq!(token_image(runner.state(), goblin), goblin_picture);
    let copy = &runner.state().objects[&soldier];
    assert!(copy.is_token && !copy.face_down);
    assert_eq!(copy.display_source, DisplaySource::Token);
    assert_eq!(copy.name, "");
    // Known defect: a copy of a face-down token takes that token's exact picture. When that is
    // fixed, this assertion becomes `None`; the row stays without a picture, and
    // `a_nameless_face_up_token_gives_no_picture` keeps proving the no-name rule.
    assert_eq!(copy.token_image_ref, goblin_picture);

    let attack = row_led_by(&rows, soldier, " attacks ");
    assert_eq!(first_card(attack), Some(("", soldier)));
    assert_eq!(attack.token_image_ref, None);
}

/// CR 708.8: Break Open turns the token face up, and its row names it, so the picture is public
/// again.
#[test]
fn a_token_turned_face_up_shows_its_picture_again() {
    let (mut runner, board, hand) = token_game(
        &[(P0, KRENKO)],
        &[(P0, "Cyber Conversion"), (P1, "Break Open")],
        &[(P0, ManaColor::Blue, 2), (P1, ManaColor::Red, 2)],
    );
    let token = make_goblin(&mut runner, board[0]);
    let picture = token_image(runner.state(), token);
    assert!(picture.is_some());
    runner.cast(hand[0]).target_object(token).resolve();
    assert_hides_its_picture(runner.state(), token);

    pass_priority_to(&mut runner, P1);
    let rows = cast_rows(&mut runner, hand[1], &[token]);
    let turned = row_led_by(&rows, token, " is turned face up");
    assert_eq!(first_card(turned), Some(("Goblin", token)));
    assert_eq!(turned.token_image_ref, picture);
}

/// CR 708.8: Break Open, Cyber Conversion and Break Open turn a face-down token up, down and up
/// again in one action. All three rows take the name it ends with, but the middle one is about a
/// face-down token and carries no picture.
#[test]
fn a_token_turned_face_down_and_up_in_one_action_hides_its_picture_between() {
    let (mut runner, board, hand) = token_game(
        &[(P0, KRENKO)],
        &[
            (P0, "Cyber Conversion"),
            (P1, "Break Open"),
            (P1, "Cyber Conversion"),
            (P1, "Break Open"),
        ],
        // Spare Islands: Break Open's generic mana may take one.
        &[
            (P0, ManaColor::Blue, 2),
            (P1, ManaColor::Red, 4),
            (P1, ManaColor::Blue, 4),
        ],
    );
    let token = make_goblin(&mut runner, board[0]);
    let picture = token_image(runner.state(), token);
    assert!(picture.is_some());
    runner.cast(hand[0]).target_object(token).resolve();
    assert_hides_its_picture(runner.state(), token);

    pass_priority_to(&mut runner, P1);
    for &spell in &hand[1..] {
        runner.cast(spell).target_object(token).commit();
    }
    assert_eq!(runner.state().stack.len(), 3);
    // A standing Auto-pass, so that the one pass below resolves all three spells.
    for player in [P0, P1] {
        select_priority_passing_mode(runner.state_mut(), player, PriorityPassingMode::AutoPass)
            .expect("Auto-pass");
    }
    let result = runner.act(GameAction::PassPriority).expect("P1 passes");
    assert!(!runner.state().objects[&token].face_down);
    assert_eq!(token_image(runner.state(), token), picture);

    let turnings: Vec<_> = rows_led_by(&result.log_entries, token)
        .into_iter()
        .filter_map(|row| match row.segments.as_slice() {
            [LogSegment::CardName { name, .. }, LogSegment::Text(turned)]
                if turned.starts_with(" is turned face ") =>
            {
                Some((name.as_str(), turned.as_str(), row.token_image_ref.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        turnings,
        [
            ("Goblin", " is turned face up", picture.clone()),
            ("Goblin", " is turned face down", None),
            ("Goblin", " is turned face up", picture),
        ]
    );
}

/// CR 614.6 + CR 704.5d: under Hallowed Moonlight Krenko's Goblin is created in exile and ceases to
/// exist without ever having been on the battlefield. Its creation row still shows its picture.
#[test]
fn a_token_created_in_exile_keeps_its_picture() {
    let (mut runner, board, hand) = token_game(
        &[(P0, KRENKO)],
        &[(P0, "Hallowed Moonlight")],
        &[(P0, ManaColor::White, 2)],
    );
    runner.cast(hand[0]).resolve();
    let before = runner.state().clone();
    let made = runner.activate(board[0], 0).resolve();
    let [token] = created_tokens(made.events())[..] else {
        panic!("Krenko makes one Goblin");
    };
    assert!(!made.state().objects.contains_key(&token));
    let moves: Vec<_> = made
        .events()
        .iter()
        .filter_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                from,
                to,
                record,
            } if *object_id == token => Some((*from, *to, record)),
            _ => None,
        })
        .collect();
    let [(None, Zone::Exile, birth)] = moves[..] else {
        panic!("the Goblin's only move is its creation in exile: {moves:?}");
    };
    let picture = birth
        .trigger_source_context()
        .and_then(|context| context.lki.token_image_ref.clone());
    assert!(picture.is_some());

    let rows = resolve_log_entries(made.events(), &before, made.state());
    let created = row_led_by(&rows, token, " token is created");
    assert_eq!(first_card(created), Some(("Goblin", token)));
    assert_eq!(created.token_image_ref, picture);
}

/// Krenko's Goblin and Goblin Spymaster's Goblin share a name but not a picture: each damage row
/// shows the picture of the token that deals the damage.
#[test]
fn tokens_with_the_same_name_keep_their_own_pictures() {
    let (mut runner, board, _) = token_game(&[(P0, KRENKO), (P1, "Goblin Spymaster")], &[], &[]);
    let krenko = board[0];
    let plain = make_goblin(&mut runner, krenko);
    // Goblin Spymaster gives P0 a Goblin in P0's end step.
    pass_to_own_next_main(&mut runner);
    let state = runner.state();
    let others: Vec<_> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let object = &state.objects[id];
            object.is_token && object.controller == P0 && *id != plain
        })
        .collect();
    let [forced] = others[..] else {
        panic!("Goblin Spymaster makes one token: {others:?}");
    };
    let pictures = [plain, forced].map(|token| token_image(state, token));
    assert!(pictures.iter().all(Option::is_some));
    assert_ne!(pictures[0], pictures[1]);

    // CR 508.1d: the second Goblin makes each of P0's creatures attack if able.
    attack_rows(&mut runner, &[krenko, plain, forced]);
    let rows = combat_damage_rows(&mut runner);
    for (token, picture) in [plain, forced].into_iter().zip(pictures) {
        let damage = row_led_by(&rows, token, " combat damage to ");
        assert_eq!(first_card(damage), Some(("Goblin", token)));
        assert_eq!(damage.token_image_ref, picture);
    }
}

/// CR 707.2: a token that Mirrorweave makes a copy of Grizzly Bears looks like the card, so its
/// rows carry no token picture.
#[test]
fn a_token_that_copies_a_card_gives_no_picture() {
    let (mut runner, board, hand) = token_game(
        &[(P0, KRENKO), (P0, "Grizzly Bears")],
        &[(P0, "Mirrorweave")],
        &[(P0, ManaColor::Blue, 4)],
    );
    let token = make_goblin(&mut runner, board[0]);
    pass_to_own_next_main(&mut runner);
    assert!(token_image(runner.state(), token).is_some());
    runner.cast(hand[0]).target_object(board[1]).resolve();

    let attack = attack_rows(&mut runner, &[token]);
    let damage = combat_damage_rows(&mut runner);
    for row in [
        row_led_by(&attack, token, " attacks "),
        row_led_by(&damage, token, " combat damage to "),
    ] {
        assert_eq!(first_card(row), Some(("Grizzly Bears", token)));
        assert_eq!(row.token_image_ref, None);
    }
}

/// CR 707.2: a card that copies a token is not a token, so a row that names it first carries no
/// picture, even when a real token comes second.
#[test]
fn a_card_that_copies_a_token_gives_no_picture() {
    let (mut runner, board, hand) = token_game(
        &[(P0, KRENKO), (P0, "Grizzly Bears")],
        &[(P0, "Mirrorweave")],
        &[(P0, ManaColor::Blue, 4)],
    );
    let bears = board[1];
    let token = make_goblin(&mut runner, board[0]);
    pass_to_own_next_main(&mut runner);
    runner.cast(hand[0]).target_object(token).resolve();

    let attack = attack_rows(&mut runner, &[bears, token]);
    assert!(token_image(runner.state(), bears).is_some());
    let attack = row_led_by(&attack, bears, " attack ");
    assert!(names(attack, token));
    assert_eq!(attack.token_image_ref, None);

    let damage = combat_damage_rows(&mut runner);
    let bears_damage = row_led_by(&damage, bears, " combat damage to ");
    assert_eq!(bears_damage.token_image_ref, None);
    let token_damage = row_led_by(&damage, token, " combat damage to ");
    assert!(token_damage.token_image_ref.is_some());
}

/// CR 704.5d: the Clue is gone once its cost is paid; the row about its ability resolving later
/// still shows it.
#[test]
fn a_later_row_about_a_dead_token_keeps_its_picture() {
    let (mut runner, _, hand) = token_game(
        &[],
        &[(P0, "Thraben Inspector")],
        &[(P0, ManaColor::White, 3)],
    );
    let entered = runner.cast(hand[0]).resolve();
    let [clue] = created_tokens(entered.events())[..] else {
        panic!("Thraben Inspector makes one Clue");
    };
    let picture = token_image(runner.state(), clue);
    assert!(picture.is_some());

    runner
        .act(GameAction::ActivateAbility {
            source_id: clue,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert!(!runner.state().objects.contains_key(&clue));
    assert_eq!(runner.state().stack.len(), 1);

    let rows = pass_until(&mut runner, |state| state.stack.is_empty());
    assert_eq!(
        row_led_by(&rows, clue, "'s effect resolves").token_image_ref,
        picture
    );
}

/// Agate Instigator's offspring token is drawn as the card, so a row about it after its death
/// carries no token picture either.
#[test]
fn a_dead_token_drawn_as_a_card_gives_no_picture() {
    let (mut runner, _, hand) = token_game(
        &[],
        &[
            (P0, "Agate Instigator"),
            (P0, "Grizzly Bears"),
            (P0, "Lightning Bolt"),
        ],
        &[(P0, ManaColor::Red, 6), (P0, ManaColor::Green, 4)],
    );
    let [agate, bears, bolt] = hand[..] else {
        panic!("three cards in hand");
    };
    let entered = runner.cast(agate).accept_optional().resolve();
    let [token] = created_tokens(entered.events())[..] else {
        panic!("offspring makes one token");
    };

    // Both Instigators trigger on the Bears; the token dies with the two triggers on the stack.
    runner.cast(bears).commit();
    pass_until(&mut runner, |state| {
        state.objects[&bears].zone == Zone::Battlefield
    });
    let live = &runner.state().objects[&token];
    assert!(live.token_image_ref.is_some());
    assert_eq!(live.display_source, DisplaySource::Card);
    runner.cast(bolt).target_object(token).commit();
    pass_until(&mut runner, |state| {
        state.stack.iter().all(|entry| entry.id != bolt)
    });
    assert!(!runner.state().objects.contains_key(&token));
    assert_eq!(runner.state().stack.len(), 2);
    let departed = departed_context(runner.state(), token);
    assert!(departed.printed_ref.is_some());
    assert!(departed.lki.token_image_ref.is_some());

    let rows = pass_until(&mut runner, |state| state.stack.is_empty());
    let damage = row_led_by(&rows, token, " damage to ");
    assert_eq!(first_card(damage), Some(("Agate Instigator", token)));
    assert_eq!(damage.token_image_ref, None);
}

/// CR 608.2b + CR 616.1: Stomp's move to the graveyard waits for P0 to order Rest in Peace and
/// Dauthi Voidwalker. The card is Bonecrusher Giant again by then, but the spell that didn't
/// resolve is Stomp, and it is reported once, after the answer.
#[test]
fn a_failed_adventure_paused_by_competing_replacements_is_named_once_after_the_answer() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P1, "Rest in Peace", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Dauthi Voidwalker", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let giant = scenario.add_real_card(P0, "Bonecrusher Giant", Zone::Hand, db);
    let unsummon = scenario.add_real_card(P1, "Unsummon", Zone::Hand, db);
    let mana = |color| ManaUnit::new(color, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(P0, vec![mana(ManaType::Red); 2]);
    scenario.with_mana_pool(P1, vec![mana(ManaType::Blue)]);
    let mut runner = scenario.build();

    runner
        .cast(giant)
        .adventure_face(false)
        .target_object(bears)
        .commit();
    assert_eq!(runner.state().objects[&giant].name, "Stomp");
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.cast(unsummon).target_object(bears).commit();
    // Two passes resolve Unsummon, and two more take Stomp off the stack.
    for _ in 0..4 {
        let passed = runner.act(GameAction::PassPriority).expect("pass priority");
        assert_eq!(failure_rows(&passed), Vec::<Vec<LogSegment>>::new());
    }
    let state = runner.state();
    assert_eq!(state.objects[&bears].zone, Zone::Hand);
    assert!(
        matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice {
                player: P0,
                candidate_count: 2,
                ..
            }
        ),
        "{:?}",
        state.waiting_for
    );
    assert_eq!(state.objects[&giant].zone, Zone::Stack);
    assert_eq!(state.objects[&giant].name, "Bonecrusher Giant");

    let answered = runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("choose a replacement");
    assert_eq!(runner.state().objects[&giant].zone, Zone::Exile);
    assert_eq!(
        failure_rows(&answered),
        [vec![
            LogSegment::CardName {
                name: "Stomp".into(),
                object_id: giant,
            },
            LogSegment::Text(" doesn't resolve: all its targets are illegal".into()),
        ]]
    );
}

/// CR 603.7d + CR 608.2b: "when you do" is an ability of Hypothesizzle, which is in the
/// graveyard by the time the ability loses its target.
#[test]
fn a_failed_reflexive_ability_names_the_spell_that_created_it() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let unsummon = scenario.add_real_card(P1, "Unsummon", Zone::Hand, db);
    let hypothesizzle = scenario.add_real_card(P0, "Hypothesizzle", Zone::Hand, db);
    scenario.add_real_card(P0, "Sol Ring", Zone::Hand, db);
    for _ in 0..2 {
        scenario.add_real_card(P0, "Forest", Zone::Library, db);
    }
    let mana = |color| ManaUnit::new(color, ObjectId(0), false, vec![]);
    let mut pool = vec![mana(ManaType::Red); 4];
    pool.push(mana(ManaType::Blue));
    scenario.with_mana_pool(P0, pool);
    scenario.with_mana_pool(P1, vec![mana(ManaType::Blue)]);
    let mut runner = scenario.build();

    runner.cast(hypothesizzle).commit();
    for _ in 0..2 {
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("discard Sol Ring, the only nonland card");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { player: P0, .. }
    ));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bears)),
        })
        .expect("Grizzly Bears is a legal target");
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.cast(unsummon).target_object(bears).commit();

    let mut rows = Vec::new();
    while !runner.state().stack.is_empty() {
        let passed = runner.act(GameAction::PassPriority).expect("pass priority");
        rows.extend(failure_rows(&passed));
    }
    assert_eq!(runner.state().objects[&bears].zone, Zone::Hand);
    assert_eq!(
        rows,
        [vec![
            LogSegment::CardName {
                name: "Hypothesizzle".into(),
                object_id: hypothesizzle,
            },
            LogSegment::Text("'s ability doesn't resolve: all its targets are illegal".into()),
        ]]
    );
}

/// Activates P0's first ability of `source` at `target` and leaves it on the stack.
fn activate_onto_stack(runner: &mut GameRunner, source: ObjectId, target: ObjectId) -> ObjectId {
    let depth = runner.state().stack.len();
    let announced = runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the ability");
    assert!(
        matches!(announced.waiting_for, WaitingFor::TargetSelection { .. }),
        "{:?}",
        announced.waiting_for
    );
    let activated = runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .expect("choose the target");
    assert_eq!(activated.waiting_for, WaitingFor::Priority { player: P0 });
    let stack = &runner.state().stack;
    assert_eq!(stack.len(), depth + 1);
    stack.back().expect("the ability is on the stack").id
}

/// Responds with P1's Unsummon on `bears`, then settles the stack in one action. In that action
/// the ability `failed` loses its only target, and `source` dies later, named `name_at_death`.
fn unsummon_then_settle(
    runner: &mut GameRunner,
    unsummon: ObjectId,
    bears: ObjectId,
    failed: ObjectId,
    source: ObjectId,
    name_at_death: &str,
) -> ActionResult {
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.cast(unsummon).target_object(bears).commit();
    let last = settle_in_one_action(runner);
    let failure = event_position(&last, |event| {
        matches!(event, GameEvent::StackResolved { object_id, outcome }
            if *object_id == failed && *outcome == StackResolutionOutcome::AllTargetsIllegal)
    });
    let death = move_position(&last, source, Zone::Battlefield, Zone::Graveyard);
    assert!(
        failure.is_some() && failure < death,
        "one action holds the failed ability, then the death: {failure:?} {death:?}"
    );
    assert_eq!(
        named_moves(&last.events, source, name_at_death),
        [(Zone::Battlefield, Zone::Graveyard)]
    );
    // CR 400.7: the card in the graveyard has its printed name again.
    assert_eq!(runner.state().objects[&source].name, "Mirage Mirror");
    last
}

/// CR 608.2b: Mirage Mirror's upper activation fails, the lower one makes it a Forest, and
/// Generous Gift destroys it, all in one action. The row must not say that a Forest's ability
/// failed, and nothing at the ends of the action shows which name the Mirror had in between.
#[test]
fn a_failed_ability_is_unnamed_when_its_source_changes_its_name_in_the_same_action() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mirror = scenario.add_real_card(P0, "Mirage Mirror", Zone::Battlefield, db);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let gift = scenario.add_real_card(P0, "Generous Gift", Zone::Hand, db);
    let unsummon = scenario.add_real_card(P1, "Unsummon", Zone::Hand, db);
    let mana = |color| ManaUnit::new(color, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(P0, vec![mana(ManaType::White); 7]);
    scenario.with_mana_pool(P1, vec![mana(ManaType::Blue)]);
    let mut runner = scenario.build();

    runner.cast(gift).target_object(mirror).commit();
    activate_onto_stack(&mut runner, mirror, forest);
    let failed = activate_onto_stack(&mut runner, mirror, bears);
    let last = unsummon_then_settle(&mut runner, unsummon, bears, failed, mirror, "Forest");

    assert_eq!(
        failure_rows(&last),
        [vec![
            LogSegment::Text("A spell or ability".into()),
            LogSegment::Text(" doesn't resolve: all its targets are illegal".into()),
        ]]
    );
}

/// CR 608.2b: Mirage Mirror is a Prodigal Sorcerer before the action, when its ability fails and
/// when Murder destroys it, so the row names it, although the card is a Mirage Mirror again in
/// the graveyard.
#[test]
fn a_failed_ability_names_a_source_that_dies_under_the_same_name_in_the_same_action() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mirror = scenario.add_real_card(P0, "Mirage Mirror", Zone::Battlefield, db);
    let sorcerer = scenario.add_real_card(P0, "Prodigal Sorcerer", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    let unsummon = scenario.add_real_card(P1, "Unsummon", Zone::Hand, db);
    let mana = |color| ManaUnit::new(color, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(P0, vec![mana(ManaType::Black); 5]);
    scenario.with_mana_pool(P1, vec![mana(ManaType::Blue)]);
    let mut runner = scenario.build();
    runner.activate(mirror, 0).target_object(sorcerer).resolve();
    assert_eq!(runner.state().objects[&mirror].name, "Prodigal Sorcerer");

    runner.cast(murder).target_object(mirror).commit();
    let failed = activate_onto_stack(&mut runner, mirror, bears);
    let last = unsummon_then_settle(
        &mut runner,
        unsummon,
        bears,
        failed,
        mirror,
        "Prodigal Sorcerer",
    );

    assert_eq!(
        failure_rows(&last),
        [vec![
            LogSegment::CardName {
                name: "Prodigal Sorcerer".into(),
                object_id: mirror,
            },
            LogSegment::Text("'s ability doesn't resolve: all its targets are illegal".into()),
        ]]
    );
}
