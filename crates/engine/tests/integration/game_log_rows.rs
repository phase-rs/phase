//! Public action results and their engine-authored log row kinds.

use engine::ai_support::legal_actions;
use engine::game::combat::AttackTarget;
use engine::game::engine::select_priority_passing_mode;
use engine::game::log::resolve_log_entries;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_events_for_viewer;
use engine::types::ability::{ChosenAttribute, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, StackResolutionOutcome, Targeter};
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    ActionResult, CastPaymentMode, GameState, PaymentRecoveryCheckpoint, PriorityPassingMode,
    WaitingFor,
};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::log::{GameLogEntry, LogCategory, LogPresentation, LogSegment};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::LogRowKind;
use serde_json::{json, Value};

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const SPECTATOR: PlayerId = PlayerId(u8::MAX);

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn printed(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("integration card fixture"),
    )
}

fn fund(runner: &mut GameRunner, mana: &[ManaType]) {
    for &kind in mana {
        let _ = runner
            .state_mut()
            .add_mana_to_pool(P0, ManaUnit::new(kind, ObjectId(0), false, vec![]));
    }
}

fn step(runner: &mut GameRunner, results: &mut Vec<ActionResult>, action: GameAction) {
    results.push(runner.act(action).expect("public action accepted"));
}

fn cast(runner: &mut GameRunner, results: &mut Vec<ActionResult>, object_id: ObjectId) {
    let action = cast_action(runner, object_id, CastPaymentMode::Auto);
    step(runner, results, action);
}

fn cast_action(
    runner: &GameRunner,
    object_id: ObjectId,
    payment_mode: CastPaymentMode,
) -> GameAction {
    GameAction::CastSpell {
        object_id,
        card_id: runner.state().objects[&object_id].card_id,
        targets: vec![],
        payment_mode,
    }
}

fn activate(runner: &mut GameRunner, results: &mut Vec<ActionResult>, source_id: ObjectId) {
    let ability_index = runner.state().objects[&source_id]
        .abilities
        .iter()
        .position(|ability| ability.cost.is_some())
        .expect("printed activated ability");
    step(
        runner,
        results,
        GameAction::ActivateAbility {
            source_id,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        },
    );
}

fn choose_target(
    runner: &mut GameRunner,
    results: &mut Vec<ActionResult>,
    chooser: PlayerId,
    target: TargetRef,
) {
    let (WaitingFor::TargetSelection {
        player,
        target_slots,
        selection,
        ..
    }
    | WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        selection,
        ..
    }) = &runner.state().waiting_for
    else {
        panic!(
            "expected target selection, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, chooser);
    assert!(target_slots[selection.current_slot]
        .legal_targets
        .contains(&target));
    step(
        runner,
        results,
        GameAction::ChooseTarget {
            target: Some(target),
        },
    );
}

fn accept(runner: &mut GameRunner, results: &mut Vec<ActionResult>, source: ObjectId) {
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == source
    ));
    step(
        runner,
        results,
        GameAction::DecideOptionalEffect { accept: true },
    );
}

fn pass_while_stacked(runner: &mut GameRunner, results: &mut Vec<ActionResult>, keep: usize) {
    for _ in 0..24 {
        if runner.state().stack.len() <= keep
            || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        step(runner, results, GameAction::PassPriority);
    }
    panic!("stack did not settle or ask for a choice");
}

fn assert_priority(runner: &GameRunner, stack_len: usize) {
    assert_eq!(runner.state().stack.len(), stack_len);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Chip {
    Player(PlayerId),
    Card(ObjectId),
}

fn chips(segments: &[LogSegment]) -> Vec<Chip> {
    segments
        .iter()
        .filter_map(|segment| match segment {
            LogSegment::CardName { object_id, .. } => Some(Chip::Card(*object_id)),
            LogSegment::PlayerName { player_id, .. } => Some(Chip::Player(*player_id)),
            _ => None,
        })
        .collect()
}

fn assert_row(
    row: &GameLogEntry,
    kind: Option<LogRowKind>,
    expected_chips: &[Chip],
    suffix: &[LogSegment],
) {
    assert_eq!(row.presentation.kind, kind);
    let wire = serde_json::to_value(row).unwrap();
    let tag = kind.map(|kind| match kind {
        LogRowKind::Cast => json!({"type": "Cast"}),
        LogRowKind::LandPlay => json!({"type": "LandPlay"}),
        LogRowKind::Attack => json!({"type": "Attack"}),
    });
    assert_eq!(wire["presentation"].get("kind"), tag.as_ref());
    let decoded: GameLogEntry = serde_json::from_value(wire).unwrap();
    assert_eq!(&decoded, row);
    let prefix = if kind == Some(LogRowKind::Cast) {
        assert_eq!(&decoded.segments[3..], suffix);
        &decoded.segments[..3]
    } else {
        &decoded.segments[..]
    };
    assert_eq!(chips(prefix), expected_chips);
}

fn named_action_row<'a>(result: &'a ActionResult, phrase: &str) -> &'a GameLogEntry {
    let mut rows = result.log_entries.iter().filter(|row| {
        row.category == LogCategory::Stack
            && matches!(row.segments.get(1), Some(LogSegment::Text(text)) if text == phrase)
    });
    let row = rows
        .next()
        .unwrap_or_else(|| panic!("missing {phrase:?} row"));
    assert!(rows.next().is_none(), "multiple {phrase:?} rows");
    row
}

fn action_events(results: &[ActionResult], kind: LogRowKind) -> Vec<(usize, PlayerId, ObjectId)> {
    results
        .iter()
        .enumerate()
        .flat_map(|(index, result)| {
            result
                .events
                .iter()
                .filter_map(move |event| match (kind, event) {
                    (
                        LogRowKind::Cast,
                        GameEvent::SpellCast {
                            controller,
                            object_id,
                            ..
                        },
                    ) => Some((index, *controller, *object_id)),
                    (
                        LogRowKind::LandPlay,
                        GameEvent::LandPlayed {
                            player_id,
                            object_id,
                            ..
                        },
                    ) => Some((index, *player_id, *object_id)),
                    _ => None,
                })
        })
        .collect()
}

fn marked_rows(results: &[ActionResult], kind: LogRowKind) -> Vec<(usize, &GameLogEntry)> {
    results
        .iter()
        .enumerate()
        .flat_map(|(index, result)| {
            result
                .log_entries
                .iter()
                .filter(move |row| row.presentation.kind == Some(kind))
                .map(move |row| (index, row))
        })
        .collect()
}

fn assert_actions(
    results: &[ActionResult],
    kind: LogRowKind,
    objects: &[(ObjectId, &[LogSegment])],
) {
    let events = action_events(results, kind);
    let rows = marked_rows(results, kind);
    assert_eq!(events.len(), objects.len(), "published {kind:?} events");
    assert_eq!(rows.len(), objects.len(), "published {kind:?} rows");
    for (((event_index, player, object), (row_index, row)), (expected, suffix)) in
        events.into_iter().zip(rows).zip(objects)
    {
        assert_eq!((player, object), (P0, *expected));
        assert_eq!(row_index, event_index);
        assert!(matches!(
            row.segments.first(),
            Some(LogSegment::PlayerName { player_id: P0, .. })
        ));
        assert!(matches!(
            row.segments.get(2),
            Some(LogSegment::CardName { object_id, .. }) if *object_id == object
        ));
        assert_row(
            row,
            Some(kind),
            &[Chip::Player(P0), Chip::Card(object)],
            suffix,
        );
    }
}

fn on_p1() -> [LogSegment; 2] {
    [
        LogSegment::Text(" on ".into()),
        LogSegment::PlayerName {
            name: "Player 2".into(),
            player_id: P1,
        },
    ]
}

fn card(object_id: ObjectId, name: &str) -> LogSegment {
    LogSegment::CardName {
        object_id,
        name: name.into(),
    }
}

fn on_card(id: ObjectId, name: Option<&str>) -> Vec<LogSegment> {
    name.map_or_else(Vec::new, |name| {
        vec![LogSegment::Text(" on ".into()), card(id, name)]
    })
}

fn declarations(result: &ActionResult, spell: ObjectId) -> impl Iterator<Item = &TargetRef> {
    result.events.iter().filter_map(move |event| match event {
        GameEvent::BecomesTarget {
            source_id,
            source_controller: P0,
            targeter: Some(Targeter::Spell(_)),
            target,
        } if *source_id == spell => Some(target),
        _ => None,
    })
}

fn cast_at(
    runner: &mut GameRunner,
    spell: ObjectId,
    choices: &[(PlayerId, TargetRef)],
    suffix: &[LogSegment],
) -> ActionResult {
    let mut results = Vec::new();
    cast(runner, &mut results, spell);
    // A sole legal target can be selected by the engine.
    if choices.len() > 1
        || matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        )
    {
        for (chooser, target) in choices {
            choose_target(runner, &mut results, *chooser, target.clone());
        }
    }
    let answer = results.pop().unwrap();
    assert!(declarations(&answer, spell).eq(choices.iter().map(|(_, target)| target)));
    assert_actions(
        std::slice::from_ref(&answer),
        LogRowKind::Cast,
        &[(spell, suffix)],
    );
    assert_priority(runner, 1);
    assert_eq!(runner.state().stack[0].id, spell);
    answer
}

#[test]
fn cast_kind_excludes_spell_copy_and_activation() {
    use TargetRef::{Object, Player};
    let mut scenario = main_phase();
    let bolt = printed(&mut scenario, P0, "Lightning Bolt", Zone::Hand);
    let twincast = printed(&mut scenario, P0, "Twincast", Zone::Hand);
    let mut runner = scenario.build();
    fund(
        &mut runner,
        &[ManaType::Red, ManaType::Blue, ManaType::Blue],
    );
    let mut results = Vec::new();
    cast(&mut runner, &mut results, bolt);
    choose_target(&mut runner, &mut results, P0, TargetRef::Player(P1));
    assert_priority(&runner, 1);
    cast(&mut runner, &mut results, twincast);
    // Twincast has a single legal target in this stack; it may already be selected.
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        choose_target(&mut runner, &mut results, P0, TargetRef::Object(bolt));
    }
    assert_priority(&runner, 2);
    pass_while_stacked(&mut runner, &mut results, 0);
    let WaitingFor::CopyRetarget {
        player,
        copy_id,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("Twincast must offer retargeting the copy");
    };
    assert_eq!(*player, P0);
    assert_eq!(target_slots.len(), 1);
    assert_eq!(target_slots[0].current, Some(TargetRef::Player(P1)));
    assert!(target_slots[0].can_keep);
    let copy = *copy_id;
    step(&mut runner, &mut results, GameAction::KeepAllCopyTargets);
    assert!(runner
        .state()
        .stack
        .iter()
        .map(|entry| entry.id)
        .eq([bolt, copy]));
    let copied_spell = &runner.state().objects[&copy];
    assert!(copied_spell.is_token);
    assert_eq!(
        copied_spell.copied_from_zone.map(|origin| origin.zone),
        Some(Zone::Stack)
    );
    pass_while_stacked(&mut runner, &mut results, 1);
    assert_priority(&runner, 1);
    assert_eq!(runner.life(P1), 17);
    pass_while_stacked(&mut runner, &mut results, 0);
    assert_priority(&runner, 0);
    assert_eq!(runner.life(P1), 14);
    assert_actions(
        &results,
        LogRowKind::Cast,
        &[
            (bolt, &on_p1()),
            (twincast, &on_card(bolt, Some("Lightning Bolt"))),
        ],
    );
    let copy_result = results
        .iter()
        .find(|result| {
            result.events.iter().any(|event| {
                matches!(
                    event,
                    GameEvent::SpellCopied { controller: P0, object_id, original_id, .. }
                        if *object_id == copy && *original_id == bolt
                )
            })
        })
        .expect("Twincast published the spell copy");
    assert_row(
        named_action_row(copy_result, " copies "),
        None,
        &[Chip::Player(P0), Chip::Card(copy)],
        &[],
    );

    let mut scenario = main_phase();
    let sorcerer = printed(&mut scenario, P0, "Prodigal Sorcerer", Zone::Battlefield);
    let mut runner = scenario.build();
    let mut results = Vec::new();
    activate(&mut runner, &mut results, sorcerer);
    choose_target(&mut runner, &mut results, P0, TargetRef::Player(P1));
    pass_while_stacked(&mut runner, &mut results, 0);
    assert_priority(&runner, 0);
    assert_eq!(runner.life(P1), 19);
    assert_actions(&results, LogRowKind::Cast, &[]);
    let activation = results
        .iter()
        .find(|result| {
            result.events.iter().any(|event| {
                matches!(
                    event,
                    GameEvent::AbilityActivated { player_id: P0, source_id, .. }
                        if *source_id == sorcerer
                )
            })
        })
        .expect("Sorcerer published the activation");
    assert_row(
        named_action_row(activation, " activates ability: "),
        None,
        &[Chip::Player(P0), Chip::Card(sorcerer)],
        &[],
    );

    // The declaration and the completed cast must share an action, and the spell must survive it.
    for mode in [CastPaymentMode::Manual, CastPaymentMode::Auto] {
        let mut s = main_phase();
        let bolt = printed(&mut s, P0, "Lightning Bolt", Zone::Hand);
        printed(&mut s, P1, "Forest", Zone::Library);
        let mut r = s.build();
        fund(&mut r, &[ManaType::Red]);
        let mut results = vec![r.act(cast_action(&r, bolt, mode)).unwrap()];
        if mode == CastPaymentMode::Auto {
            for player in [P0, P1] {
                select_priority_passing_mode(r.state_mut(), player, PriorityPassingMode::AutoPass)
                    .unwrap();
            }
        }
        choose_target(&mut r, &mut results, P0, Player(P1));
        let answer = results.last().unwrap();
        assert!(declarations(answer, bolt).eq([&Player(P1)]));
        if mode == CastPaymentMode::Manual {
            assert!(matches!(
                answer.waiting_for,
                WaitingFor::ManaPayment { player: P0, .. }
            ));
            assert_actions(&results, LogRowKind::Cast, &[]);
            step(&mut r, &mut results, GameAction::PassPriority);
            assert!(declarations(results.last().unwrap(), bolt).next().is_none());
            assert_priority(&r, 1);
        } else {
            assert!(answer.events.iter().any(|e| matches!(e,
                GameEvent::StackResolved { object_id, outcome: StackResolutionOutcome::Resolved }
                    if *object_id == bolt)));
        }
        assert_actions(
            &results[results.len() - 1..],
            LogRowKind::Cast,
            &[(bolt, &[])],
        );
        r.advance_until_stack_empty();
        assert!(r.state().stack.is_empty());
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(r.life(P1), 17);
    }

    // The last chooser is not the caster. Two occurrences can name the same creature.
    let mut s = main_phase();
    let offering = printed(&mut s, P0, "Volcanic Offering", Zone::Hand);
    let land1 = printed(&mut s, P1, "Command Tower", Zone::Battlefield);
    let land2 = printed(&mut s, P1, "Reliquary Tower", Zone::Battlefield);
    let bears = printed(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    let elves = printed(&mut s, P1, "Llanowar Elves", Zone::Battlefield);
    let mut r = s.build();
    fund(&mut r, &[ManaType::Red; 5]);
    cast_at(
        &mut r,
        offering,
        &[
            (P0, Object(land2)),
            (P1, Object(land1)),
            (P0, Object(bears)),
            (P1, Object(bears)),
        ],
        &[
            LogSegment::Text(" on ".into()),
            card(land2, "Reliquary Tower"),
            LogSegment::Text(", ".into()),
            card(land1, "Command Tower"),
            LogSegment::Text(", ".into()),
            card(bears, "Grizzly Bears"),
            LogSegment::Text(" and ".into()),
            card(bears, "Grizzly Bears"),
        ],
    );
    r.advance_until_stack_empty();
    assert_priority(&r, 0);
    for id in [land1, land2, bears] {
        assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
    }
    assert_eq!(r.state().objects[&elves].zone, Zone::Battlefield);

    let mut s = main_phase();
    let bears = printed(&mut s, P1, "Grizzly Bears", Zone::Graveyard);
    let purge = printed(&mut s, P0, "Coffin Purge", Zone::Hand);
    let pull = printed(&mut s, P0, "Pull from Eternity", Zone::Hand);
    let mut r = s.build();
    fund(&mut r, &[ManaType::Black, ManaType::White]);
    for (spell, name, destination) in [
        (purge, Some("Grizzly Bears"), Zone::Exile),
        (pull, None, Zone::Graveyard),
    ] {
        assert!(!r.state().objects[&bears].face_down);
        cast_at(&mut r, spell, &[(P0, Object(bears))], &on_card(bears, name));
        r.advance_until_stack_empty();
        assert_priority(&r, 0);
        assert_eq!(r.state().objects[&bears].zone, destination);
    }

    // An otherwise nameable first target cannot make a partial list safe.
    let mut s = main_phase();
    let bears = printed(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    let cyber = printed(&mut s, P0, "Cyber Conversion", Zone::Hand);
    let witness = printed(&mut s, P0, "Witness Protection", Zone::Hand);
    let trail = printed(&mut s, P0, "Arc Trail", Zone::Hand);
    let mut r = s.build();
    fund(&mut r, &[ManaType::Blue; 3]);
    r.cast(cyber).target_object(bears).resolve();
    r.cast(witness).target_object(bears).resolve();
    assert!(r.state().objects[&bears].face_down);
    assert_eq!(r.state().objects[&bears].name, "Legitimate Businessperson");
    fund(&mut r, &[ManaType::Red; 2]);
    cast_at(&mut r, trail, &[(P0, Player(P1)), (P0, Object(bears))], &[]);
    r.advance_until_stack_empty();
    assert_priority(&r, 0);
    assert_eq!(r.life(P1), 18);
    assert_eq!(r.state().objects[&bears].zone, Zone::Graveyard);

    for name in [Some("Blood Pet"), None] {
        let mut s = main_phase();
        let pet = printed(&mut s, P0, "Blood Pet", Zone::Battlefield);
        let disfigure = printed(&mut s, P0, "Disfigure", Zone::Hand);
        let mut r = s.build();
        if name.is_some() {
            fund(&mut r, &[ManaType::Black]);
        }
        let answer = cast_at(&mut r, disfigure, &[(P0, Object(pet))], &on_card(pet, name));
        let outcome = if name.is_some() {
            StackResolutionOutcome::Resolved
        } else {
            assert!(answer.events.iter().any(|e| matches!(e,
                GameEvent::PermanentSacrificed { object_id, .. } if *object_id == pet)));
            assert!(answer.events.iter().any(|e| matches!(e,
                GameEvent::ZoneChanged { object_id, from: Some(Zone::Battlefield), to: Zone::Graveyard, .. }
                    if *object_id == pet)));
            StackResolutionOutcome::AllTargetsIllegal
        };
        let mut resolution = Vec::new();
        pass_while_stacked(&mut r, &mut resolution, 0);
        assert_priority(&r, 0);
        assert!(resolution
            .iter()
            .flat_map(|a| &a.events)
            .any(|e| matches!(e,
            GameEvent::StackResolved { object_id, outcome: actual }
                if *object_id == disfigure && *actual == outcome)));
        assert_eq!(r.state().objects[&pet].zone, Zone::Graveyard);
    }
}

#[test]
fn cast_kind_marks_the_cast_of_an_imprinted_card_copy() {
    let mut scenario = main_phase();
    let mountains: [_; 4] =
        std::array::from_fn(|_| printed(&mut scenario, P0, "Mountain", Zone::Battlefield));
    let scepter = printed(&mut scenario, P0, "Isochron Scepter", Zone::Hand);
    let shock = printed(&mut scenario, P0, "Shock", Zone::Hand);
    let mut runner = scenario.build();
    let mut setup = Vec::new();
    cast(&mut runner, &mut setup, scepter);
    pass_while_stacked(&mut runner, &mut setup, 0);
    accept(&mut runner, &mut setup, scepter);
    assert_priority(&runner, 0);
    assert_eq!(runner.state().objects[&shock].zone, Zone::Exile);
    assert!(!runner.state().objects[&scepter].tapped);
    assert_eq!(
        mountains
            .iter()
            .filter(|&&id| runner.state().objects[&id].tapped)
            .count(),
        2
    );

    let mut results = Vec::new();
    activate(&mut runner, &mut results, scepter);
    assert!(runner.state().objects[&scepter].tapped);
    assert!(mountains.iter().all(|id| runner.state().objects[id].tapped));
    assert_row(
        named_action_row(&results[0], " activates ability: "),
        None,
        &[Chip::Player(P0), Chip::Card(scepter)],
        &[],
    );
    pass_while_stacked(&mut runner, &mut results, 0);
    accept(&mut runner, &mut results, scepter);
    let exiled_copy = runner
        .state()
        .exile
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].is_copy)
        .expect("the accepted copy exists before the cast decision");
    assert_actions(&results, LogRowKind::Cast, &[]);
    accept(&mut runner, &mut results, scepter);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { player: P0, .. }
    ));
    choose_target(&mut runner, &mut results, P0, TargetRef::Player(P1));
    assert_priority(&runner, 1);
    let copy = runner.state().stack[0].id;
    assert_ne!(copy, shock);
    assert_eq!(copy, exiled_copy);
    assert_eq!(runner.state().objects[&copy].name, "Shock");
    assert!(runner.state().objects[&copy].is_copy);
    assert!(declarations(results.last().unwrap(), copy).eq([&TargetRef::Player(P1)]));
    pass_while_stacked(&mut runner, &mut results, 0);
    assert_priority(&runner, 0);
    assert_actions(&results, LogRowKind::Cast, &[(copy, &on_p1())]);
    assert_eq!(runner.life(P1), 18);
    assert_eq!(runner.state().objects[&shock].zone, Zone::Exile);
}

#[test]
fn land_play_is_not_putting_a_land_into_play() {
    let mut scenario = main_phase();
    let played = printed(&mut scenario, P0, "Forest", Zone::Hand);
    let put = printed(&mut scenario, P0, "Forest", Zone::Hand);
    printed(&mut scenario, P0, "Island", Zone::Hand);
    let drawn = printed(&mut scenario, P0, "Grizzly Bears", Zone::Library);
    let spiral = printed(&mut scenario, P0, "Growth Spiral", Zone::Hand);
    let mut runner = scenario.build();
    let mut results = Vec::new();
    let card_id = runner.state().objects[&played].card_id;
    step(
        &mut runner,
        &mut results,
        GameAction::PlayLand {
            object_id: played,
            card_id,
        },
    );
    fund(&mut runner, &[ManaType::Green, ManaType::Blue]);
    cast(&mut runner, &mut results, spiral);
    pass_while_stacked(&mut runner, &mut results, 0);
    assert_eq!(runner.state().objects[&drawn].zone, Zone::Hand);
    assert!(results
        .iter()
        .flat_map(|result| &result.events)
        .any(|event| matches!(
            event,
            GameEvent::CardDrawn { player_id: P0, object_id, .. } if *object_id == drawn
        )));
    if matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { .. }
    ) {
        accept(&mut runner, &mut results, spiral);
    }
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        zone,
        destination,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("Growth Spiral must ask which land to put onto the battlefield");
    };
    assert_eq!(
        (*player, *zone, *destination),
        (P0, Zone::Hand, Some(Zone::Battlefield))
    );
    assert!(cards.contains(&put));
    step(
        &mut runner,
        &mut results,
        GameAction::SelectCards { cards: vec![put] },
    );
    pass_while_stacked(&mut runner, &mut results, 0);
    assert_priority(&runner, 0);
    for id in [played, put] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
    }
    assert!(results
        .iter()
        .flat_map(|result| &result.events)
        .any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Hand),
                to: Zone::Battlefield,
                ..
            } if *object_id == put
        )));
    assert_actions(&results, LogRowKind::Cast, &[(spiral, &[])]);
    assert_actions(&results, LogRowKind::LandPlay, &[(played, &[])]);
}

#[test]
fn land_play_is_published_once_after_the_entry_choice() {
    let mut scenario = main_phase();
    let djinn = printed(&mut scenario, P0, "Djinn of Wishes", Zone::Battlefield);
    printed(&mut scenario, P1, "Horn of Greed", Zone::Battlefield);
    printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let land = printed(&mut scenario, P0, "Shatterskull Smashing", Zone::Library);
    let drawn = printed(&mut scenario, P0, "Forest", Zone::Library);
    let mut runner = scenario.build();
    let wish = CounterType::Generic("wish".into());
    assert_eq!(
        runner.state().objects[&djinn]
            .counters(Reader::Outside)
            .get(&wish),
        Some(&3)
    );
    assert_eq!(runner.state().library_of(P0)[0], land);
    assert_eq!(runner.state().players[0].lands_played_this_turn, 0);
    let life_before = runner.life(P0);
    let hand_before = runner.state().players[0].hand.len();
    fund(&mut runner, &[ManaType::Blue; 4]);

    let mut results = Vec::new();
    activate(&mut runner, &mut results, djinn);
    assert_eq!(
        runner.state().objects[&djinn]
            .counters(Reader::Outside)
            .get(&wish),
        Some(&2)
    );
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
    pass_while_stacked(&mut runner, &mut results, 0);
    accept(&mut runner, &mut results, djinn);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ModalFaceChoice { player: P0, object_id, .. } if object_id == land
    ));
    let options = legal_actions(runner.state());
    for back_face in [false, true] {
        assert!(options.iter().any(|action| matches!(
            action, GameAction::ChooseModalFace { back_face: offered } if *offered == back_face
        )));
    }
    step(
        &mut runner,
        &mut results,
        GameAction::ChooseModalFace { back_face: true },
    );
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &runner.state().waiting_for
    else {
        panic!("Hammer Pass must ask how to enter");
    };
    assert_eq!(*player, P0);
    assert_eq!(candidates.len(), 2);
    let pay = candidates
        .iter()
        .position(|choice| choice.description == "Pay 3 life")
        .expect("pay 3 life option");
    assert_eq!(runner.state().players[0].lands_played_this_turn, 1);
    assert_actions(&results, LogRowKind::LandPlay, &[]);
    let resume = results.len();
    step(
        &mut runner,
        &mut results,
        GameAction::ChooseReplacement { index: pay },
    );
    pass_while_stacked(&mut runner, &mut results, 0);
    assert_priority(&runner, 0);
    assert_actions(&results, LogRowKind::LandPlay, &[(land, &[])]);
    let (published, _) = marked_rows(&results, LogRowKind::LandPlay)[0];
    assert!(published >= resume);
    let permanent = &runner.state().objects[&land];
    assert_eq!(permanent.name, "Shatterskull, the Hammer Pass");
    assert_eq!(permanent.zone, Zone::Battlefield);
    assert!(!permanent.tapped);
    assert_eq!(runner.life(P0), life_before - 3);
    assert_eq!(runner.state().players[0].hand.len(), hand_before + 1);
    assert_eq!(runner.state().objects[&drawn].zone, Zone::Hand);
    assert_eq!(runner.state().players[0].lands_played_this_turn, 1);
    assert_legacy_envelopes(&results[published], runner.state(), land);
}

fn remove_row_kinds(envelope: &mut Value) {
    let rows = envelope["log_entries"].as_array_mut().unwrap();
    let removed = rows
        .iter_mut()
        .filter_map(|row| row["presentation"].as_object_mut().unwrap().remove("kind"))
        .count();
    assert_eq!(removed, 1);
}

fn assert_legacy_envelopes(result: &ActionResult, state: &GameState, land: ObjectId) {
    assert!(!result.events.is_empty());
    assert!(result.log_entries.len() > 1, "exercise order across rows");
    let mut expected_rows = result.log_entries.clone();
    for row in &mut expected_rows {
        row.presentation.kind = None;
    }
    let marked = result
        .log_entries
        .iter()
        .find(|row| row.presentation.kind.is_some())
        .unwrap();
    let mut no_presentation = serde_json::to_value(marked).unwrap();
    no_presentation
        .as_object_mut()
        .unwrap()
        .remove("presentation");
    let decoded: GameLogEntry = serde_json::from_value(no_presentation).unwrap();
    assert_eq!(decoded.presentation, LogPresentation::default());
    assert_eq!(decoded.segments, marked.segments);

    let mut legacy = serde_json::to_value(result).unwrap();
    remove_row_kinds(&mut legacy);
    let decoded: ActionResult = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(decoded.log_entries, expected_rows);
    assert_eq!(decoded.events, result.events);
    assert_eq!(decoded.waiting_for, result.waiting_for);
    assert_eq!(serde_json::to_value(decoded).unwrap(), legacy);

    let checkpoint = PaymentRecoveryCheckpoint {
        state: Box::new(state.clone()),
        events: result.events.clone(),
        log_entries: result.log_entries.clone(),
        consumed: 2,
    };
    let mut legacy = serde_json::to_value(&checkpoint).unwrap();
    remove_row_kinds(&mut legacy);
    let decoded: PaymentRecoveryCheckpoint = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(decoded.log_entries, expected_rows);
    assert_eq!(decoded.events, checkpoint.events);
    assert_eq!(decoded.consumed, 2);
    assert_eq!(decoded.state.waiting_for, state.waiting_for);
    assert_eq!(decoded.state.objects[&land].zone, state.objects[&land].zone);
    assert_eq!(decoded.state.players.len(), state.players.len());
    for (actual, expected) in decoded.state.players.iter().zip(&state.players) {
        assert_eq!(actual.id, expected.id);
        assert_eq!(actual.life, expected.life);
        assert_eq!(
            actual.lands_played_this_turn,
            expected.lands_played_this_turn
        );
    }
    // Persisted state can normalize on decode; compare only the log envelope as JSON.
    let reencoded = serde_json::to_value(decoded).unwrap();
    for field in ["log_entries", "events", "consumed"] {
        assert_eq!(reencoded[field], legacy[field], "{field}");
    }
}

fn attack_rows(rows: &[GameLogEntry]) -> impl Iterator<Item = &GameLogEntry> {
    rows.iter().filter(|row| {
        row.category == LogCategory::Combat
            && row.segments.iter().any(|segment| {
                matches!(
                    segment,
                    LogSegment::Text(text) if matches!(text.as_str(), " attacks " | " attack ")
                )
            })
    })
}

fn declaration(result: &ActionResult) -> &GameEvent {
    let mut events = result
        .events
        .iter()
        .filter(|event| matches!(event, GameEvent::AttackersDeclared { .. }));
    let event = events.next().expect("published declaration event");
    assert!(events.next().is_none(), "duplicate declaration events");
    event
}

fn submit_attacks(runner: &mut GameRunner, attacks: &[(ObjectId, AttackTarget)]) -> ActionResult {
    runner.advance_to_combat();
    let WaitingFor::DeclareAttackers {
        player,
        valid_attacker_ids,
        valid_attack_targets_by_attacker,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected declaration prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    let valid = valid_attack_targets_by_attacker
        .as_ref()
        .expect("per-attacker options");
    for (attacker, target) in attacks {
        assert!(valid_attacker_ids.contains(attacker));
        assert!(valid[attacker].contains(target));
    }
    let result = runner
        .act(GameAction::DeclareAttackers {
            attacks: attacks.to_vec(),
            bands: vec![],
        })
        .unwrap();
    let GameEvent::AttackersDeclared {
        attacker_ids,
        attacks: pairs,
        ..
    } = declaration(&result)
    else {
        unreachable!();
    };
    assert_eq!(pairs.as_slice(), attacks);
    assert!(attacker_ids
        .iter()
        .copied()
        .eq(attacks.iter().map(|&(id, _)| id)));
    if attacks.is_empty() {
        assert_ne!(runner.state().phase, Phase::DeclareAttackers);
        assert!(attack_rows(&result.log_entries).next().is_none());
        assert!(result
            .log_entries
            .iter()
            .all(|row| row.presentation.kind != Some(LogRowKind::Attack)));
    } else {
        assert_eq!(runner.state().phase, Phase::DeclareAttackers);
        assert_priority(runner, 0);
    }
    result
}

fn check_projected_attack(event: &GameEvent, state: &GameState, expected: &[Chip]) {
    let rows = resolve_log_entries(std::slice::from_ref(event), state, state);
    let [row] = rows.as_slice() else {
        panic!("expected one attack projection");
    };
    assert_row(row, Some(LogRowKind::Attack), expected, &[]);
    assert!(matches!(row.segments.get(3), Some(LogSegment::Text(text)) if text == " attack "));

    let mut legacy = serde_json::to_value(event).unwrap();
    assert!(legacy["data"]
        .as_object_mut()
        .unwrap()
        .remove("attacks")
        .is_some());
    let fallback = resolve_log_entries(&[serde_json::from_value(legacy).unwrap()], state, state);
    let [fallback] = fallback.as_slice() else {
        panic!("expected one legacy attack projection");
    };
    assert_eq!(fallback.segments, row.segments);
    assert_row(fallback, None, expected, &[]);

    let shortened_chips = [expected[0], Chip::Player(P1)];
    for shorten_pairs in [true, false] {
        let mut event = event.clone();
        let GameEvent::AttackersDeclared {
            attacker_ids,
            attacks,
            ..
        } = &mut event
        else {
            unreachable!();
        };
        let expected = if shorten_pairs {
            attacks.truncate(1);
            shortened_chips.as_slice()
        } else {
            attacker_ids.reverse();
            expected
        };
        let rows = resolve_log_entries(&[event], state, state);
        let [inconsistent] = rows.as_slice() else {
            panic!("inconsistent pairs must still produce a readable row");
        };
        assert_row(inconsistent, None, expected, &[]);
    }
}

#[test]
fn attack_kind_requires_one_reported_recipient() {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Destination {
        Seat(PlayerId),
        Jace,
        Siege,
    }

    for (left, right) in [
        (Destination::Seat(P1), Destination::Seat(P1)),
        (Destination::Jace, Destination::Jace),
        (Destination::Seat(P1), Destination::Jace),
        (Destination::Seat(P1), Destination::Seat(P2)),
        (Destination::Siege, Destination::Siege),
        (Destination::Siege, Destination::Seat(P1)),
    ] {
        let mut scenario = if right == Destination::Seat(P2) {
            GameScenario::new_with_format(FormatConfig::free_for_all(), 3, 42)
        } else {
            GameScenario::new()
        };
        scenario.at_phase(Phase::PreCombatMain);
        let jace = printed(&mut scenario, P1, "Jace Beleren", Zone::Battlefield);
        let bears = printed(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
        let elves = printed(&mut scenario, P0, "Llanowar Elves", Zone::Battlefield);
        let siege = (left == Destination::Siege)
            .then(|| printed(&mut scenario, P0, "Invasion of Zendikar", Zone::Battlefield));
        let mut runner = scenario.build();
        if (left, right) == (Destination::Seat(P1), Destination::Jace) {
            assert_eq!(jace.0, u64::from(P1.0));
        }
        if let Some(siege) = siege {
            // Scenario placement skips the as-enters choice.
            let battle = runner.state_mut().objects.get_mut(&siege).unwrap();
            battle.chosen_attributes.push(ChosenAttribute::Player(P1));
            assert_eq!(battle.protector(), Some(P1));
        }
        let target = |destination| match destination {
            Destination::Seat(id) => AttackTarget::Player(id),
            Destination::Jace => AttackTarget::Planeswalker(jace),
            Destination::Siege => AttackTarget::Battle(siege.unwrap()),
        };
        let chip = |target| match target {
            AttackTarget::Player(id) => Chip::Player(id),
            AttackTarget::Planeswalker(id) | AttackTarget::Battle(id) => Chip::Card(id),
        };
        let attacks = [(bears, target(left)), (elves, target(right))];
        let result = submit_attacks(&mut runner, &attacks);
        let event = declaration(&result);
        if left == Destination::Siege {
            assert!(matches!(
                event,
                GameEvent::AttackersDeclared {
                    defending_player: P1,
                    ..
                }
            ));
        }
        let mut rows = attack_rows(&result.log_entries);
        let row = rows.next().expect("grouped attack row");
        assert!(rows.next().is_none(), "exactly one grouped attack row");
        assert_eq!(
            result
                .log_entries
                .iter()
                .filter(|row| row.presentation.kind == Some(LogRowKind::Attack))
                .count(),
            usize::from(left == right),
            "Attack marks across the declaration batch"
        );
        if left == right {
            let expected = [Chip::Card(bears), Chip::Card(elves), chip(target(right))];
            assert_row(row, Some(LogRowKind::Attack), &expected, &[]);
            let wire = serde_json::to_value(row).unwrap();
            let recipient = wire["segments"].as_array().unwrap().last().unwrap();
            match expected[2] {
                Chip::Player(id) => assert_eq!(recipient["value"]["player_id"], json!(id)),
                Chip::Card(id) => assert_eq!(recipient["value"]["object_id"], json!(id)),
            }
            if left == Destination::Seat(P1) {
                check_projected_attack(event, runner.state(), &expected);
            }
        } else {
            assert_row(
                row,
                None,
                &[
                    Chip::Card(bears),
                    chip(target(left)),
                    Chip::Card(elves),
                    chip(target(right)),
                ],
                &[],
            );
            let phrases = row.segments.iter().filter_map(|segment| match segment {
                LogSegment::Text(text) => Some(text.as_str()),
                _ => None,
            });
            assert!(phrases.eq([" attacks ", "; ", " attacks "]));
        }
    }

    let mut scenario = main_phase();
    printed(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let mut runner = scenario.build();
    submit_attacks(&mut runner, &[]);
}

#[test]
fn foreign_disguised_cast_exposes_only_public_action() {
    let mut scenario = main_phase();
    let ambusher = printed(&mut scenario, P1, "Culvert Ambusher", Zone::Library);
    for _ in 0..3 {
        printed(&mut scenario, P1, "Forest", Zone::Library);
    }
    let gonti = printed(&mut scenario, P0, "Gonti, Lord of Luxury", Zone::Hand);
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&ambusher].card_id;
    assert_ne!(card_id, CardId(0));
    fund(
        &mut runner,
        &[
            ManaType::Black,
            ManaType::Black,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    let mut setup = Vec::new();
    cast(&mut runner, &mut setup, gonti);
    for _ in 0..12 {
        match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection { .. } => {
                choose_target(&mut runner, &mut setup, P0, TargetRef::Player(P1));
            }
            WaitingFor::OptionalEffectChoice { .. } => accept(&mut runner, &mut setup, gonti),
            WaitingFor::DigChoice {
                player,
                library_owner,
                cards,
                keep_count,
                ..
            } => {
                assert_eq!((*player, *library_owner, *keep_count), (P0, P1, 1));
                assert_eq!(cards.len(), 4);
                assert!(cards.contains(&ambusher));
                step(
                    &mut runner,
                    &mut setup,
                    GameAction::SelectCards {
                        cards: vec![ambusher],
                    },
                );
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => step(&mut runner, &mut setup, GameAction::PassPriority),
            other => panic!("unexpected Gonti choice: {other:?}"),
        }
    }
    assert_priority(&runner, 0);
    let exiled = &runner.state().objects[&ambusher];
    assert_eq!((exiled.owner, exiled.zone), (P1, Zone::Exile));
    assert!(exiled.face_down);
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
    fund(&mut runner, &[ManaType::Green; 3]);
    let mut results = Vec::new();
    step(
        &mut runner,
        &mut results,
        GameAction::PlayFaceDown {
            object_id: ambusher,
            card_id,
        },
    );
    assert_priority(&runner, 1);
    let stack = runner.state();
    assert_eq!(stack.stack[0].id, ambusher);
    let spell = &stack.objects[&ambusher];
    assert_eq!(
        (spell.controller, spell.owner, spell.zone),
        (P0, P1, Zone::Stack)
    );
    assert!(spell.face_down);
    assert_eq!(stack.players[0].mana_pool.total(), 0);
    let cast = &results[0];
    let is_cast_with = |event: &GameEvent, expected_id| {
        matches!(
            event,
            GameEvent::SpellCast { controller: P0, card_id, object_id, .. }
                if *card_id == expected_id && *object_id == ambusher
        )
    };
    assert!(cast.events.iter().any(|event| is_cast_with(event, card_id)));
    let row = named_action_row(cast, " casts ");
    assert!(matches!(&row.segments[2], LogSegment::CardName { name, .. } if name.is_empty()));
    assert!(row.token_image_ref.is_none());
    assert!(!serde_json::to_string(row)
        .unwrap()
        .contains("Culvert Ambusher"));
    for (viewer, expected_id) in [(P0, card_id), (P1, CardId(0)), (SPECTATOR, CardId(0))] {
        let events = filter_events_for_viewer(&cast.events, stack, viewer);
        assert!(events.iter().any(|event| is_cast_with(event, expected_id)));
        if viewer != P0 {
            assert!(!events.iter().any(|event| is_cast_with(event, card_id)));
            assert!(!serde_json::to_string(&events)
                .unwrap()
                .contains("Culvert Ambusher"));
        }
    }
    pass_while_stacked(&mut runner, &mut results, 0);
    assert_priority(&runner, 0);
    assert_actions(&results, LogRowKind::Cast, &[(ambusher, &[])]);
    let permanent = &runner.state().objects[&ambusher];
    assert_eq!(
        (permanent.controller, permanent.zone),
        (P0, Zone::Battlefield)
    );
    assert!(permanent.face_down);
    assert_eq!(permanent.power(Reader::Outside), Some(2));
    assert_eq!(permanent.toughness(Reader::Outside), Some(2));
}
