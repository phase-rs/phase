use engine::ai_support::legal_actions;
use engine::database::card_db::CardDatabase;
use engine::game::ability_utils::declared_targets_in_chain;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::parser::parse_oracle_text;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastPaymentMode, GameState, ManaChoice, ShardChoice, StackEntryKind, TargetSelectionSlot,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::{Phase, TurnDirection};
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::{left_the_game, shared_card_db};

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);
const NILS: &str = "Nils, Discipline Enforcer";
const HELVAULT: &str = "Battle at the Helvault";
const VAULT_13: &str = "Vault 13: Dweller's Journey";
const FENRIC: &str = "The Curse of Fenric";
const JUNKER: &str = "Demonic Junker";
const ABSENCE: &str = "Unexplained Absence";
const DESECRATE: &str = "Desecrate Reality";
const VRONOS: &str = "Vronos, Masked Inquisitor";
const JUDGMENT: &str = "Windgrace's Judgment";
const BONUS_ROUND: &str = "Bonus Round";
const PRECURSOR_GOLEM: &str = "Precursor Golem";

fn printed(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    let db = shared_card_db().expect("printed card fixture");
    if ![
        NILS,
        HELVAULT,
        VAULT_13,
        FENRIC,
        JUNKER,
        ABSENCE,
        DESECRATE,
        VRONOS,
        JUDGMENT,
        BONUS_ROUND,
        PRECURSOR_GOLEM,
    ]
    .contains(&name)
    {
        return scenario.add_real_card(player, name, zone, db);
    }
    // Keep costs, types, keywords, and physical characteristics from the
    // printed face. Parse its Oracle text with the engine under test so the
    // same fixture can also exercise the baseline implementation.
    let mut face = db.get_face_by_name(name).expect(name).clone();
    let types = face
        .card_type
        .core_types
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    let keywords = face
        .keywords
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    let parsed = parse_oracle_text(
        face.oracle_text.as_deref().expect("printed Oracle text"),
        name,
        &keywords,
        &types,
        &face.card_type.subtypes,
    );
    face.abilities = parsed.abilities;
    face.triggers = parsed.triggers;
    face.static_abilities = parsed.statics;
    face.replacements = parsed.replacements;
    let db = CardDatabase::from_json_str(
        &serde_json::to_string(
            &[(name.to_ascii_lowercase(), face)]
                .into_iter()
                .collect::<std::collections::BTreeMap<_, _>>(),
        )
        .expect("serialize printed face"),
    )
    .expect("load printed face");
    scenario.add_real_card(player, name, zone, &db)
}

fn table(players: u8, phase: Phase) -> GameScenario {
    funded(GameScenario::new_n_player(players, 42), phase)
}

/// Two-Headed Giant with teams {P0, P1} and {P2, P3}.
fn team_table(phase: Phase) -> GameScenario {
    funded(
        GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42),
        phase,
    )
}

fn funded(mut scenario: GameScenario, phase: Phase) -> GameScenario {
    scenario.at_phase(phase);
    fund(&mut scenario, P0);
    scenario
}

fn fund(scenario: &mut GameScenario, player: PlayerId) {
    scenario.with_mana_pool(
        player,
        [
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
            ManaType::Green,
        ]
        .into_iter()
        .flat_map(|kind| std::iter::repeat_n(kind, 8))
        .map(|kind| ManaUnit::new(kind, ObjectId(9900), false, vec![]))
        .collect(),
    );
}

fn judgment(scenario: &mut GameScenario) -> ObjectId {
    printed(scenario, P0, JUDGMENT, Zone::Hand)
}

fn bear(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    printed(scenario, player, "Grizzly Bears", Zone::Battlefield)
}

fn cast(runner: &mut GameRunner, spell: ObjectId) {
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id: runner.state().objects[&spell].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast printed spell");
}

fn pass(runner: &mut GameRunner) -> Vec<GameEvent> {
    runner
        .act(GameAction::PassPriority)
        .expect("pass priority")
        .events
}

fn complete(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..32 {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        if runner.state().stack.is_empty() {
            return events;
        }
        events.extend(pass(runner));
    }
    panic!("stack did not clear");
}

fn slots(runner: &GameRunner) -> &[TargetSelectionSlot] {
    match &runner.state().waiting_for {
        WaitingFor::TriggerTargetSelection {
            player,
            target_slots,
            ..
        }
        | WaitingFor::TargetSelection {
            player,
            target_slots,
            ..
        } => {
            assert_eq!(*player, P0, "the ability controller chooses every slot");
            target_slots
        }
        other => panic!("expected per-player target selection, got {other:?}"),
    }
}

fn assert_slots(runner: &GameRunner, expected: &[(PlayerId, &[ObjectId])]) {
    assert_object_slots(runner, expected, true);
}

fn assert_mandatory_slots(runner: &GameRunner, expected: &[(PlayerId, &[ObjectId])]) {
    assert_object_slots(runner, expected, false);
}

fn assert_object_slots(runner: &GameRunner, expected: &[(PlayerId, &[ObjectId])], optional: bool) {
    let offered = slots(runner);
    assert_eq!(
        offered.len(),
        expected.len() * 2,
        "one object slot per eligible seat"
    );
    for (pair, (seat, objects)) in offered.as_chunks::<2>().0.iter().zip(expected) {
        assert!(!pair[0].optional);
        assert_eq!(pair[0].legal_targets, [TargetRef::Player(*seat)]);
        assert_eq!(pair[1].optional, optional);
        assert_eq!(pair[1].legal_targets.len(), objects.len());
        assert!(objects
            .iter()
            .all(|id| pair[1].legal_targets.contains(&TargetRef::Object(*id))));
    }
}

fn choose(runner: &mut GameRunner, target: Option<TargetRef>) {
    runner
        .act(GameAction::ChooseTarget { target })
        .expect("choose target");
}

fn choose_seats(runner: &mut GameRunner, picks: &[(PlayerId, Option<ObjectId>)]) {
    for (seat, target) in picks {
        let (offered, selection) = match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection {
                target_slots,
                selection,
                ..
            }
            | WaitingFor::TargetSelection {
                target_slots,
                selection,
                ..
            } => (target_slots, selection),
            other => panic!("expected an object choice for {seat:?}, got {other:?}"),
        };
        assert!(
            selection.current_slot % 2 == 1,
            "player headers are automatic"
        );
        assert_eq!(
            offered[selection.current_slot - 1].legal_targets,
            [TargetRef::Player(*seat)]
        );
        choose(runner, target.map(TargetRef::Object));
    }
}

fn announce_trigger(runner: &mut GameRunner) {
    for _ in 0..16 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ) {
            return;
        }
        assert!(
            !runner.state().stack.is_empty(),
            "expected an ETB or chapter trigger"
        );
        pass(runner);
    }
    panic!("trigger did not announce targets");
}

fn targets(runner: &GameRunner, source: ObjectId) -> (ObjectId, Vec<TargetRef>) {
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.source_id == source)
        .expect("ability on stack");
    (
        entry.id,
        declared_targets_in_chain(entry.ability().expect("resolved ability payload")),
    )
}

fn nils_scenario(empty_middle: bool) -> (GameScenario, ObjectId, [Option<ObjectId>; 3]) {
    let mut scenario = table(3, Phase::PostCombatMain);
    // Response mana must survive the transition to the end step.
    for color in [
        ManaColor::Blue,
        ManaColor::Blue,
        ManaColor::Red,
        ManaColor::Red,
    ] {
        scenario.add_basic_land(P0, color);
    }
    let nils = printed(&mut scenario, P0, NILS, Zone::Battlefield);
    let creatures = [
        Some(bear(&mut scenario, P0)),
        (!empty_middle).then(|| bear(&mut scenario, P1)),
        Some(bear(&mut scenario, P2)),
    ];
    (scenario, nils, creatures)
}

fn enter_nils_end_step(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    runner
}

#[test]
fn nils_fixture_announces_one_creature_slot_per_player() {
    let mut scenario = table(3, Phase::PostCombatMain);
    let db = shared_card_db().expect("printed card fixture");
    let nils = scenario.add_real_card(P0, NILS, Zone::Battlefield, db);
    let creatures = [P0, P1, P2].map(|player| bear(&mut scenario, player));
    let runner = enter_nils_end_step(scenario);
    assert_slots(
        &runner,
        &[
            (P0, &[nils, creatures[0]]),
            (P1, &[creatures[1]]),
            (P2, &[creatures[2]]),
        ],
    );
}

fn setup_nils(
    empty_middle: bool,
    response: Option<&str>,
) -> (
    GameRunner,
    ObjectId,
    [Option<ObjectId>; 3],
    Option<ObjectId>,
) {
    let (mut scenario, nils, creatures) = nils_scenario(empty_middle);
    let response = response.map(|name| printed(&mut scenario, P0, name, Zone::Hand));
    (enter_nils_end_step(scenario), nils, creatures, response)
}

fn counters(runner: &GameRunner, object: ObjectId) -> u32 {
    runner.state().objects[&object]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or_default()
}

fn all_nils_slots(runner: &GameRunner, nils: ObjectId, ids: [ObjectId; 3]) {
    assert_slots(
        runner,
        &[(P0, &[nils, ids[0]]), (P1, &[ids[1]]), (P2, &[ids[2]])],
    );
}

/// CR 603.3d: the trigger controller chooses every seat's target; seats are
/// presented active seat first.
#[test]
fn nils_announces_apnap_slots_including_his_controller() {
    let (mut runner, nils, ids, _) = setup_nils(false, None);
    let ids = ids.map(Option::unwrap);
    all_nils_slots(&runner, nils, ids);
    choose_seats(
        &mut runner,
        &[(P0, Some(ids[0])), (P1, Some(ids[1])), (P2, Some(ids[2]))],
    );
    assert_eq!(targets(&runner, nils).1, ids.map(TargetRef::Object));
    complete(&mut runner);
    assert_eq!(ids.map(|id| counters(&runner, id)), [1, 1, 1]);
}

#[test]
fn nils_can_decline_his_own_slot_and_skips_a_player_without_creatures() {
    let (mut runner, nils, [own, _, other], _) = setup_nils(true, None);
    let (own, other) = (own.unwrap(), other.unwrap());
    assert_slots(&runner, &[(P0, &[own, nils]), (P2, &[other])]);
    choose_seats(&mut runner, &[(P0, None), (P2, Some(other))]);
    assert_eq!(targets(&runner, nils).1, [TargetRef::Object(other)]);
    complete(&mut runner);
    assert_eq!([counters(&runner, own), counters(&runner, other)], [0, 1]);
}

/// CR 115.1d: only object targets belong to the announced triggered ability.
#[test]
fn nils_rejects_a_cross_seat_choice() {
    let (mut scenario, nils, ids) = nils_scenario(false);
    let ids = ids.map(Option::unwrap);
    let extras =
        [P1, P2].map(|seat| printed(&mut scenario, seat, "Walking Corpse", Zone::Battlefield));
    let mut runner = enter_nils_end_step(scenario);
    assert_slots(
        &runner,
        &[
            (P0, &[nils, ids[0]]),
            (P1, &[ids[1], extras[0]]),
            (P2, &[ids[2], extras[1]]),
        ],
    );
    assert!(runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(ids[1]))
        })
        .is_err());
    choose(&mut runner, Some(TargetRef::Object(nils)));
    choose_seats(&mut runner, &[(P1, Some(ids[1])), (P2, Some(ids[2]))]);
    assert_eq!(
        targets(&runner, nils).1,
        [nils, ids[1], ids[2]].map(TargetRef::Object)
    );
    complete(&mut runner);
    assert_eq!(counters(&runner, ids[0]), 0);
    assert_eq!(counters(&runner, nils), 1);
}

#[test]
fn nils_loses_a_target_that_changes_controller() {
    let (mut runner, nils, ids, ray) = setup_nils(false, Some("Ray of Command"));
    let ids = ids.map(Option::unwrap);
    all_nils_slots(&runner, nils, ids);
    choose_seats(
        &mut runner,
        &[(P0, Some(ids[0])), (P1, Some(ids[1])), (P2, Some(ids[2]))],
    );
    runner.cast(ray.unwrap()).target_object(ids[2]).commit();
    complete(&mut runner);
    assert_eq!(runner.state().objects[&ids[2]].controller, P0);
    assert_eq!(ids.map(|id| counters(&runner, id)), [1, 1, 0]);
}

#[test]
fn nils_keeps_other_targets_after_a_player_concedes() {
    let (mut runner, nils, ids, _) = setup_nils(false, None);
    let ids = ids.map(Option::unwrap);
    all_nils_slots(&runner, nils, ids);
    choose_seats(
        &mut runner,
        &[(P0, Some(ids[0])), (P1, Some(ids[1])), (P2, Some(ids[2]))],
    );
    let departure = runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes");
    assert!(departure
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::PlayerEliminated { player_id: P1, .. })));
    // CR 800.4a: the departed owner's cards leave the game.
    assert!(left_the_game(runner.state(), ids[1]));
    complete(&mut runner);
    assert_eq!(
        [counters(&runner, ids[0]), counters(&runner, ids[2])],
        [1, 1]
    );
}

/// CR 800.4a + CR 603.3d: remove the departed seat's choice and continue
/// the surviving controller's trigger announcement.
#[test]
fn nils_keeps_announcing_after_the_middle_player_concedes() {
    let (mut runner, nils, ids, _) = setup_nils(false, None);
    let ids = ids.map(Option::unwrap);
    all_nils_slots(&runner, nils, ids);
    choose_seats(&mut runner, &[(P0, Some(ids[0])), (P1, Some(ids[1]))]);

    let departure = runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes during target announcement");
    assert!(departure
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::PlayerEliminated { player_id: P1, .. })));
    assert!(left_the_game(runner.state(), ids[1]));
    assert_slots(&runner, &[(P0, &[nils, ids[0]]), (P2, &[ids[2]])]);
    choose_seats(&mut runner, &[(P2, Some(ids[2]))]);

    assert_eq!(
        targets(&runner, nils).1,
        [ids[0], ids[2]].map(TargetRef::Object)
    );
    complete(&mut runner);
    assert_eq!(
        [counters(&runner, ids[0]), counters(&runner, ids[2])],
        [1, 1]
    );
}

#[test]
fn stolen_vronos_activation_reverses_when_its_owner_concedes() {
    let mut scenario = table(3, Phase::PreCombatMain);
    let vronos = printed(&mut scenario, P1, VRONOS, Zone::Battlefield);
    let bears = bear(&mut scenario, P1);
    printed(&mut scenario, P2, "Island", Zone::Battlefield);
    let confiscate = printed(&mut scenario, P0, "Confiscate", Zone::Hand);
    let land = printed(&mut scenario, P0, "Island", Zone::Hand);
    let mut runner = scenario.build();

    runner.cast(confiscate).target_object(vronos).commit();
    complete(&mut runner);
    assert_eq!(runner.state().objects[&vronos].controller, P0);

    let announcement = runner
        .act(GameAction::ActivateAbility {
            source_id: vronos,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce Vronos's minus-two ability");
    let WaitingFor::TargetSelection {
        player: P0,
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected P0 to be choosing an optional target");
    };
    let slot = &target_slots[selection.current_slot];
    assert!(slot.optional);
    assert_eq!(slot.legal_targets, [TargetRef::Object(bears)]);

    let departure = runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes during target announcement");
    // CR 800.4a: the departure and the removal of P1's objects are committed.
    assert!(runner.state().players[1].is_eliminated);
    for object in [vronos, bears] {
        assert!(left_the_game(runner.state(), object));
    }
    // CR 606.4 + CR 734.1: the incomplete activation pays no loyalty and
    // leaves no ability on the stack.
    assert!(!announcement.events.iter().chain(&departure.events).any(|event| {
        matches!(
            event,
            GameEvent::CounterAdded { object_id, counter_type: CounterType::Loyalty, .. }
                | GameEvent::CounterRemoved { object_id, counter_type: CounterType::Loyalty, .. }
                if *object_id == vronos
        )
    }));
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id: runner.state().objects[&land].card_id,
        })
        .expect("P0 can play a land after the reversal");
    assert_eq!(runner.state().objects[&land].zone, Zone::Battlefield);
}

#[test]
fn stolen_vronos_activation_reverses_with_an_unanswered_surviving_target() {
    let mut scenario = table(3, Phase::PreCombatMain);
    let vronos = printed(&mut scenario, P1, VRONOS, Zone::Battlefield);
    let orchard = printed(&mut scenario, P0, "Forbidden Orchard", Zone::Battlefield);
    let confiscate = printed(&mut scenario, P0, "Confiscate", Zone::Hand);
    let land = printed(&mut scenario, P0, "Island", Zone::Hand);
    for _ in 0..6 {
        printed(&mut scenario, P0, "Island", Zone::Battlefield);
    }
    for seat in [P0, P1, P2] {
        printed(&mut scenario, seat, "Island", Zone::Library);
    }
    let mut runner = scenario.build();

    let make_spirit = |runner: &mut GameRunner, opponent| {
        runner
            .act(GameAction::ActivateAbility {
                source_id: orchard,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("activate Forbidden Orchard");
        runner
            .act(GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Blue),
                count: 1,
            })
            .expect("choose blue mana");
        choose(runner, Some(TargetRef::Player(opponent)));
        complete(runner);
        runner
            .state()
            .objects
            .values()
            .find(|object| {
                object.zone == Zone::Battlefield && object.is_token && object.controller == opponent
            })
            .expect("Forbidden Orchard gave the opponent a Spirit")
            .id
    };

    let departing_spirit = make_spirit(&mut runner, P1);
    let first_turn = runner.state().turn_number;
    for _ in 0..150 {
        let state = runner.state();
        if state.turn_number != first_turn
            && state.active_player == P0
            && state.phase == Phase::PreCombatMain
        {
            break;
        }
        let action = match state.waiting_for {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            _ => GameAction::PassPriority,
        };
        runner.act(action).expect("advance to P0's next main phase");
    }
    assert_ne!(runner.state().turn_number, first_turn);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    let surviving_spirit = make_spirit(&mut runner, P2);

    runner.cast(confiscate).target_object(vronos).commit();
    complete(&mut runner);
    assert_eq!(runner.state().objects[&vronos].controller, P0);

    let announcement = runner
        .act(GameAction::ActivateAbility {
            source_id: vronos,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce Vronos's minus-two ability");
    assert_slots(
        &runner,
        &[(P1, &[departing_spirit]), (P2, &[surviving_spirit])],
    );
    let WaitingFor::TargetSelection { selection, .. } = &runner.state().waiting_for else {
        panic!("expected Vronos's target prompt");
    };
    assert_eq!(selection.current_slot, 1, "P0 is choosing for P1");

    let departure = runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes during target announcement");
    // CR 800.4a: the departure removes P1's objects and leaves P2's Spirit.
    assert!(runner.state().players[1].is_eliminated);
    assert!(left_the_game(runner.state(), vronos));
    // CR 704.5d + CR 117.5: the exiled Spirit ceases to exist when state-based
    // actions are checked before P0 regains priority.
    assert!(
        !runner.state().objects.contains_key(&departing_spirit),
        "the exiled Spirit token must cease to exist before priority"
    );
    assert_eq!(
        runner.state().objects[&surviving_spirit].zone,
        Zone::Battlefield
    );
    // CR 606.4 + CR 734.1: reverse the activation without paying loyalty.
    assert!(!announcement.events.iter().chain(&departure.events).any(|event| {
        matches!(
            event,
            GameEvent::CounterAdded { object_id, counter_type: CounterType::Loyalty, .. }
                | GameEvent::CounterRemoved { object_id, counter_type: CounterType::Loyalty, .. }
                if *object_id == vronos
        )
    }));
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "P0 must regain priority even with P2's unanswered target"
    );
    runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id: runner.state().objects[&land].card_id,
        })
        .expect("P0 can play a land after the reversal");
    assert_eq!(runner.state().objects[&land].zone, Zone::Battlefield);
}

/// CR 800.4a + CR 603.3d: a departure can leave the trigger ready to place.
#[test]
fn nils_finishes_announcement_when_the_last_unanswered_seat_concedes() {
    let (mut runner, nils, ids, _) = setup_nils(false, None);
    let ids = ids.map(Option::unwrap);
    all_nils_slots(&runner, nils, ids);
    choose_seats(&mut runner, &[(P0, None), (P1, Some(ids[1]))]);

    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("the last unanswered seat concedes");

    assert_eq!(targets(&runner, nils).1, [TargetRef::Object(ids[1])]);
    complete(&mut runner);
    assert_eq!(
        [counters(&runner, ids[0]), counters(&runner, ids[1])],
        [0, 1]
    );
}

/// CR 800.4a + CR 603.3d: a departure can complete a surviving player's
/// trigger announcement, then hand priority to the next player in turn order.
#[test]
fn junker_finishes_announcement_in_reversed_order_after_priority_recipient_concedes() {
    let mut scenario = table(3, Phase::PreCombatMain);
    let db = shared_card_db().expect("printed card fixture");
    let aeon = scenario.add_real_card(P0, "Aeon Engine", Zone::Battlefield, db);
    let key = scenario.add_real_card(P0, "Voltaic Key", Zone::Battlefield, db);
    let show_and_tell = scenario.add_real_card(P0, "Show and Tell", Zone::Hand, db);
    let junker = printed(&mut scenario, P1, JUNKER, Zone::Hand);
    for player in [P0, P1, P2] {
        scenario.add_real_card(player, "Plains", Zone::Hand, db);
    }
    let creature = bear(&mut scenario, P0);
    let mut runner = scenario.build();

    runner.activate(key, 0).target_object(aeon).resolve();
    runner.activate(aeon, 0).resolve();
    assert_eq!(runner.state().turn_direction, TurnDirection::Reversed);

    cast(&mut runner, show_and_tell);
    for _ in 0..3 {
        pass(&mut runner);
    }
    for player in [P0, P2, P1] {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: chooser, .. } if chooser == player
        ));
        runner
            .act(GameAction::DecideOptionalEffect {
                accept: player == P1,
            })
            .expect("answer Show and Tell's offer");
    }
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::EffectZoneChoice { player: P1, cards, .. } if cards.contains(&junker)
    ));
    runner
        .act(GameAction::SelectCards {
            cards: vec![junker],
        })
        .expect("put Demonic Junker onto the battlefield");
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected Demonic Junker's target announcement");
    };
    assert_eq!(*player, P1);
    assert_eq!(target_slots.len(), 2);
    assert_eq!(target_slots[0].legal_targets, [TargetRef::Player(P0)]);
    assert_eq!(target_slots[1].legal_targets, [TargetRef::Object(creature)]);

    runner
        .act(GameAction::Concede { player_id: P0 })
        .expect("P0 concedes during target announcement");

    let (trigger, announced) = targets(&runner, junker);
    assert!(announced.is_empty());
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P2 }
    );
    assert!(complete(&mut runner).iter().any(
        |event| matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == trigger)
    ));
}

fn helvault_chapter_resolved(runner: &mut GameRunner, saga: ObjectId, chapter: ObjectId) -> bool {
    assert!(runner.state().stack.iter().any(|entry| entry.id == chapter));
    let events = complete(runner);
    assert!(events.iter().any(
        |event| matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == chapter)
    ));
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::SagaChapterAbilityResolved { saga: context, chapter: 1, .. }
                if context.identity.reference.object_id == saga
        )
    })
}

/// CR 601.2c + CR 603.3d: declining every optional slot leaves no announced
/// targets, so chapter I resolves.
#[test]
fn helvault_all_declined_resolves() {
    let (mut runner, saga, _, creatures) = saga_table(HELVAULT, "Evacuation");
    assert_slots(&runner, &[(P0, &[creatures[0]]), (P1, &[creatures[1]])]);
    choose_seats(&mut runner, &[(P0, None), (P1, None)]);
    let (chapter, announced) = targets(&runner, saga);
    assert!(announced.is_empty());
    assert!(helvault_chapter_resolved(&mut runner, saga, chapter));
}

/// CR 608.2b: chapter I is removed without resolving if all announced targets
/// become illegal.
#[test]
fn helvault_all_illegal_does_not_resolve() {
    let (mut runner, saga, evacuation, creatures) = saga_table(HELVAULT, "Evacuation");
    assert_slots(&runner, &[(P0, &[creatures[0]]), (P1, &[creatures[1]])]);
    let chapter = announce_two_targets(&mut runner, saga, creatures);
    cast(&mut runner, evacuation);
    for _ in 0..16 {
        if zones(&runner, creatures) == [Zone::Hand; 2] {
            break;
        }
        pass(&mut runner);
    }
    assert_eq!(zones(&runner, creatures), [Zone::Hand; 2]);
    assert!(!helvault_chapter_resolved(&mut runner, saga, chapter));
}

/// "For each player, put a +1/+1 counter on up to one target creature that player controls."
/// CR 115.7d + CR 115.7e: existing targets may stay unchanged, even one Ray of Command moved to
/// another player, and the final set holds at most one target for each player. The third target may
/// then become P2's other creature, but not one of P0's while the target chosen for P0 is kept.
#[test]
fn nils_deflecting_swat_keeps_one_target_for_each_player() {
    let (mut scenario, nils, ids) = nils_scenario(false);
    let ids = ids.map(Option::unwrap);
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    let replacement = printed(&mut scenario, P2, "Walking Corpse", Zone::Battlefield);
    let ray = printed(&mut scenario, P0, "Ray of Command", Zone::Hand);
    let swat = printed(&mut scenario, P0, "Deflecting Swat", Zone::Hand);
    let mut runner = enter_nils_end_step(scenario);
    assert_slots(
        &runner,
        &[
            (P0, &[nils, ids[0]]),
            (P1, &[ids[1]]),
            (P2, &[ids[2], replacement]),
        ],
    );
    choose_seats(
        &mut runner,
        &[(P0, Some(ids[0])), (P1, Some(ids[1])), (P2, Some(ids[2]))],
    );
    let trigger = targets(&runner, nils).0;
    runner.cast(ray).target_object(ids[2]).commit();
    for _ in 0..16 {
        if runner.state().objects[&ids[2]].controller == P0 {
            break;
        }
        pass(&mut runner);
    }
    assert_eq!(runner.state().objects[&ids[2]].controller, P0);
    assert_eq!(targets(&runner, nils).0, trigger);
    runner.cast(swat).target_object(trigger).commit();
    for _ in 0..16 {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                pass(&mut runner);
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept Swat");
            }
            WaitingFor::RetargetChoice { .. } => break,
            ref other => panic!("unexpected Swat state {other:?}"),
        }
    }
    let WaitingFor::RetargetChoice {
        current_targets,
        slot_pools,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("Swat must ask for new targets");
    };
    assert_eq!(current_targets, &ids.map(TargetRef::Object));
    for pool in slot_pools {
        for offered in [nils, ids[0], ids[1], ids[2], replacement] {
            assert!(pool.contains(&TargetRef::Object(offered)), "{offered:?}");
        }
    }
    assert!(
        runner
            .act(GameAction::RetargetSpell {
                new_targets: vec![Some(TargetRef::Object(ids[2])), None, None],
            })
            .is_err(),
        "Swat must reject choosing a creature already kept in another seat's slot",
    );
    assert!(runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![None, None, Some(TargetRef::Object(nils))],
        })
        .is_err());
    assert!(
        runner
            .act(GameAction::RetargetSpell {
                new_targets: vec![
                    Some(TargetRef::Object(nils)),
                    None,
                    Some(TargetRef::Object(ids[0]))
                ],
            })
            .is_err(),
        "two of P0's creatures",
    );
    runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![None, None, Some(TargetRef::Object(replacement))],
        })
        .expect("one creature for each player");
    complete(&mut runner);
    assert_eq!(counters(&runner, replacement), 1);
    assert_eq!(counters(&runner, nils), 0);
    assert_eq!(ids.map(|id| counters(&runner, id)), [1, 1, 0]);
}

fn saga_table(name: &str, response_name: &str) -> (GameRunner, ObjectId, ObjectId, [ObjectId; 2]) {
    let mut scenario = table(2, Phase::PreCombatMain);
    let saga = printed(&mut scenario, P0, name, Zone::Hand);
    let response = printed(&mut scenario, P0, response_name, Zone::Hand);
    let creatures = [bear(&mut scenario, P0), bear(&mut scenario, P1)];
    if name == VAULT_13 {
        for player in [P0, P1] {
            printed(
                &mut scenario,
                player,
                "Seal of Cleansing",
                Zone::Battlefield,
            );
        }
    }
    let mut runner = scenario.build();
    cast(&mut runner, saga);
    announce_trigger(&mut runner);
    (runner, saga, response, creatures)
}

fn announce_two_targets(
    runner: &mut GameRunner,
    saga: ObjectId,
    creatures: [ObjectId; 2],
) -> ObjectId {
    choose_seats(
        runner,
        &[(P0, Some(creatures[0])), (P1, Some(creatures[1]))],
    );
    let (id, targets) = targets(runner, saga);
    assert_eq!(targets, creatures.map(TargetRef::Object));
    id
}

fn zones<const N: usize>(runner: &GameRunner, ids: [ObjectId; N]) -> [Zone; N] {
    ids.map(|id| runner.state().objects[&id].zone)
}

fn assert_no_exile(runner: &GameRunner, ids: [ObjectId; 2], events: &[GameEvent]) {
    assert_eq!(zones(runner, ids), [Zone::Battlefield; 2]);
    assert!(events.iter().all(|event| !matches!(
        event,
        GameEvent::ZoneChanged { object_id, to: Zone::Exile, .. } if ids.contains(object_id)
    )));
}

/// CR 610.3c + CR 400.7: cards return as new objects controlled by their owners.
#[test]
fn helvault_returns_both_targets_under_their_owners_control() {
    let mut scenario = table(2, Phase::PreCombatMain);
    let saga = printed(&mut scenario, P0, HELVAULT, Zone::Hand);
    let remove = printed(&mut scenario, P0, "Disenchant", Zone::Hand);
    let steal = printed(&mut scenario, P0, "Act of Treason", Zone::Hand);
    let creatures = [bear(&mut scenario, P1), bear(&mut scenario, P1)];
    let mut runner = scenario.build();
    runner.cast(steal).target_object(creatures[0]).commit();
    complete(&mut runner);
    assert_eq!(runner.state().objects[&creatures[0]].controller, P0);
    cast(&mut runner, saga);
    announce_trigger(&mut runner);
    assert_slots(&runner, &[(P0, &[creatures[0]]), (P1, &[creatures[1]])]);
    announce_two_targets(&mut runner, saga, creatures);
    complete(&mut runner);
    assert_eq!(zones(&runner, creatures), [Zone::Exile; 2]);
    let exile_incarnations = creatures.map(|id| runner.state().objects[&id].incarnation);
    runner.cast(remove).target_object(saga).commit();
    complete(&mut runner);
    assert_eq!(zones(&runner, creatures), [Zone::Battlefield; 2]);
    for (id, old_incarnation) in creatures.into_iter().zip(exile_incarnations) {
        assert_eq!(runner.state().objects[&id].controller, P1);
        assert_ne!(runner.state().objects[&id].incarnation, old_incarnation);
    }
}

/// CR 610.3b: a leave event that already occurred prevents the initial exile.
#[test]
fn helvault_exiles_nothing_if_removed_before_chapter_resolution() {
    let (mut runner, saga, remove, creatures) = saga_table(HELVAULT, "Disenchant");
    assert_slots(&runner, &[(P0, &[creatures[0]]), (P1, &[creatures[1]])]);
    let chapter = announce_two_targets(&mut runner, saga, creatures);
    runner.cast(remove).target_object(saga).commit();
    for _ in 0..16 {
        if runner.state().objects[&saga].zone == Zone::Graveyard {
            break;
        }
        pass(&mut runner);
    }
    assert_eq!(runner.state().objects[&saga].zone, Zone::Graveyard);
    assert!(runner.state().stack.iter().any(|entry| entry.id == chapter));
    let events = complete(&mut runner);
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::SagaChapterAbilityResolved { saga: context, chapter: 1, .. }
            if context.identity.reference.object_id == saga
    )));
    assert_no_exile(&runner, creatures, &events);
}

#[test]
fn helvault_returning_as_a_new_saga_does_not_rearm_the_old_chapter() {
    let (mut runner, saga, flicker, creatures) = saga_table(HELVAULT, "Flicker of Fate");
    assert_slots(&runner, &[(P0, &[creatures[0]]), (P1, &[creatures[1]])]);
    let chapter = announce_two_targets(&mut runner, saga, creatures);
    let incarnation = runner.state().objects[&saga].incarnation;
    runner.cast(flicker).target_object(saga).commit();
    announce_trigger(&mut runner);
    assert_eq!(runner.state().objects[&saga].zone, Zone::Battlefield);
    assert_ne!(runner.state().objects[&saga].incarnation, incarnation);
    assert!(runner.state().stack.iter().any(|entry| entry.id == chapter));
    choose_seats(&mut runner, &[(P0, None), (P1, None)]);
    let events = complete(&mut runner);
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::SagaChapterAbilityResolved { saga: context, chapter: 1, .. }
            if context.identity.reference.object_id == saga
                && context.identity.reference.incarnation == incarnation
    )));
    assert_no_exile(&runner, creatures, &events);
}

/// CR 704.5d: a token that left the battlefield ceases to exist.
#[test]
fn helvault_cannot_return_an_exiled_token() {
    let mut scenario = table(2, Phase::PreCombatMain);
    let saga = printed(&mut scenario, P0, HELVAULT, Zone::Hand);
    let remove = printed(&mut scenario, P0, "Disenchant", Zone::Hand);
    let raise = printed(&mut scenario, P0, "Raise the Alarm", Zone::Hand);
    let opponent = bear(&mut scenario, P1);
    let mut runner = scenario.build();
    cast(&mut runner, raise);
    complete(&mut runner);
    let tokens: Vec<_> = runner
        .state()
        .objects
        .values()
        .filter(|obj| obj.zone == Zone::Battlefield && obj.controller == P0 && obj.is_token)
        .map(|obj| obj.id)
        .collect();
    assert_eq!(tokens.len(), 2);

    cast(&mut runner, saga);
    announce_trigger(&mut runner);
    assert_slots(&runner, &[(P0, &tokens), (P1, &[opponent])]);
    announce_two_targets(&mut runner, saga, [tokens[0], opponent]);
    complete(&mut runner);
    assert!(!runner.state().objects.contains_key(&tokens[0]));
    assert_eq!(runner.state().objects[&opponent].zone, Zone::Exile);
    runner.cast(remove).target_object(saga).commit();
    complete(&mut runner);
    assert!(!runner.state().objects.contains_key(&tokens[0]));
    assert_eq!(runner.state().objects[&tokens[1]].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&opponent].zone, Zone::Battlefield);
}

fn vault_13_announce(
    runner: &mut GameRunner,
    saga: ObjectId,
    creatures: [ObjectId; 2],
) -> [ObjectId; 2] {
    let seals = [P0, P1].map(|player| {
        runner
            .state()
            .objects
            .values()
            .find(|obj| obj.controller == player && obj.name == "Seal of Cleansing")
            .expect("enchantment for target choice")
            .id
    });
    assert_slots(
        runner,
        &[
            (P0, &[creatures[0], seals[0]]),
            (P1, &[creatures[1], seals[1]]),
        ],
    );
    let choices = [seals[0], creatures[1]];
    announce_two_targets(runner, saga, choices);
    choices
}

#[test]
fn vault_13_exiles_either_type_per_player_and_excludes_itself() {
    let (mut runner, saga, remove, creatures) = saga_table(VAULT_13, "Disenchant");
    let choices = vault_13_announce(&mut runner, saga, creatures);
    complete(&mut runner);
    assert_eq!(zones(&runner, choices), [Zone::Exile; 2]);
    runner.cast(remove).target_object(saga).commit();
    complete(&mut runner);
    assert_eq!(zones(&runner, choices), [Zone::Battlefield; 2]);
}

#[test]
fn vault_13_exiles_nothing_if_removed_in_response() {
    let (mut runner, saga, remove, creatures) = saga_table(VAULT_13, "Disenchant");
    let choices = vault_13_announce(&mut runner, saga, creatures);
    let chapter = targets(&runner, saga).0;
    let incarnation = runner.state().objects[&saga].incarnation;
    runner.cast(remove).target_object(saga).commit();
    for _ in 0..16 {
        if runner.state().objects[&saga].zone == Zone::Graveyard {
            break;
        }
        pass(&mut runner);
    }
    assert_eq!(runner.state().objects[&saga].zone, Zone::Graveyard);
    assert!(runner.state().stack.iter().any(|entry| entry.id == chapter));
    let events = complete(&mut runner);
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::SagaChapterAbilityResolved { saga: context, chapter: 1, .. }
            if context.identity.reference.object_id == saga
                && context.identity.reference.incarnation == incarnation
    )));
    assert_no_exile(&runner, choices, &events);
}

fn assert_targets_then_move(name: &str, trigger: bool, destination: Zone) {
    let mut scenario = table(2, Phase::PreCombatMain);
    let spell = printed(&mut scenario, P0, name, Zone::Hand);
    let creatures = [bear(&mut scenario, P0), bear(&mut scenario, P1)];
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    if trigger {
        announce_trigger(&mut runner);
    }
    assert_slots(&runner, &[(P0, &[creatures[0]]), (P1, &[creatures[1]])]);
    announce_two_targets(&mut runner, spell, creatures);
    complete(&mut runner);
    assert_eq!(zones(&runner, creatures), [destination; 2]);
}

#[test]
fn junker_announces_each_players_creature_to_destroy() {
    assert_targets_then_move(JUNKER, true, Zone::Graveyard);
}

#[test]
fn absence_announces_each_players_permanent_to_exile() {
    assert_targets_then_move(ABSENCE, false, Zone::Exile);
}

/// CR 800.4a + CR 601.2c: a departure can complete a spell's target choices.
#[test]
fn absence_finishes_casting_when_the_last_unanswered_seat_concedes() {
    for pick_middle in [false, true] {
        let mut scenario = table(3, Phase::PreCombatMain);
        let spell = printed(&mut scenario, P0, ABSENCE, Zone::Hand);
        let pyromancer = printed(&mut scenario, P0, "Young Pyromancer", Zone::Battlefield);
        let creatures = [P0, P1, P2].map(|player| bear(&mut scenario, player));
        let mut runner = scenario.build();
        cast(&mut runner, spell);
        assert_slots(
            &runner,
            &[
                (P0, &[creatures[0], pyromancer]),
                (P1, &[creatures[1]]),
                (P2, &[creatures[2]]),
            ],
        );
        let pick = pick_middle.then_some(creatures[1]);
        choose_seats(&mut runner, &[(P0, None), (P1, pick)]);

        runner
            .act(GameAction::Concede { player_id: P2 })
            .expect("the last unanswered seat concedes");

        assert_eq!(
            targets(&runner, spell).1,
            pick.map(TargetRef::Object).as_slice()
        );
        // CR 603.2: completing the cast inside the departure still triggers Pyromancer once.
        assert_eq!(
            runner
                .state()
                .stack
                .iter()
                .filter(|entry| entry.source_id == pyromancer)
                .count(),
            1,
        );
        complete(&mut runner);
        let middle_zone = if pick_middle {
            Zone::Exile
        } else {
            Zone::Battlefield
        };
        let [first, middle, last] = creatures;
        assert_eq!(
            zones(&runner, [first, middle]),
            [Zone::Battlefield, middle_zone]
        );
        assert!(left_the_game(runner.state(), last));
    }
}

#[test]
fn fenric_chapter_one_announces_each_players_creature_to_destroy() {
    assert_targets_then_move(FENRIC, true, Zone::Graveyard);
}

#[test]
fn desecrate_reality_still_announces_only_opponent_slots() {
    let mut scenario = table(3, Phase::PreCombatMain);
    let spell = printed(&mut scenario, P0, DESECRATE, Zone::Hand);
    let creatures = [
        bear(&mut scenario, P0),
        bear(&mut scenario, P1),
        bear(&mut scenario, P2),
    ];
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    assert_slots(&runner, &[(P1, &[creatures[1]]), (P2, &[creatures[2]])]);
    choose_seats(
        &mut runner,
        &[(P1, Some(creatures[1])), (P2, Some(creatures[2]))],
    );
    complete(&mut runner);
    assert_eq!(
        creatures.map(|id| runner.state().objects[&id].zone),
        [Zone::Battlefield, Zone::Exile, Zone::Exile]
    );
}

fn desecrate_table(colorless: usize) -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    // CR 107.4b: fund {7} exactly, with multiple units per source.
    scenario.with_mana_pool(
        P0,
        std::iter::repeat_n(ManaType::Colorless, colorless)
            .chain(ManaColor::ALL.into_iter().cycle().map(ManaType::from))
            .zip(0..7)
            .map(|(kind, i)| ManaUnit::new(kind, ObjectId(9900 + i / 2), false, vec![]))
            .collect(),
    );
    let spell = printed(&mut scenario, P0, DESECRATE, Zone::Hand);
    (scenario, spell)
}

fn assert_desecrate_payment(runner: &GameRunner, spell: ObjectId, colored: [u32; 5]) {
    let paid = &runner.state().objects[&spell];
    assert_eq!(paid.zone, Zone::Stack);
    assert_eq!(paid.mana_spent_to_cast_amount, 7);
    assert_eq!(
        ManaColor::ALL.map(|c| paid.colors_spent_to_cast.get(c)),
        colored
    );
}

/// CR 601.2h + CR 608.2c: actual payment gates only the second instruction.
#[test]
fn desecrate_reality_counts_colorless_before_choosing_an_odd_permanent() {
    for (colorless, colored, returns) in [
        (2, [1; 5], false),
        (3, [1, 1, 1, 1, 0], true),
        (0, [2, 2, 1, 1, 1], false),
        (7, [0; 5], true),
    ] {
        let (mut scenario, spell) = desecrate_table(colorless);
        let own = bear(&mut scenario, P0);
        let even = bear(&mut scenario, P1);
        let odd = printed(&mut scenario, P1, "Llanowar Elves", Zone::Battlefield);
        // CR 202.3a + CR 202.3e: no cost and X off the stack both give zero here.
        let land = printed(&mut scenario, P2, "Forest", Zone::Battlefield);
        let eligible = ["Elvish Mystic", "Sol Ring"]
            .map(|name| printed(&mut scenario, P0, name, Zone::Graveyard));
        let excluded = [
            printed(&mut scenario, P0, "Grizzly Bears", Zone::Graveyard),
            printed(&mut scenario, P0, "Stonecoil Serpent", Zone::Graveyard),
            printed(&mut scenario, P0, "Lightning Bolt", Zone::Graveyard),
            printed(&mut scenario, P1, "Elvish Mystic", Zone::Graveyard),
        ];
        let mut runner = scenario.build();
        cast(&mut runner, spell);
        assert_slots(&runner, &[(P1, &[even]), (P2, &[land])]);
        choose_seats(&mut runner, &[(P1, Some(even)), (P2, Some(land))]);
        assert_eq!(
            targets(&runner, spell).1,
            [even, land].map(TargetRef::Object)
        );
        assert_desecrate_payment(&runner, spell, colored);
        runner.resolve_top();
        assert_eq!(zones(&runner, [even, land]), [Zone::Exile; 2]);
        assert_eq!(zones(&runner, [own, odd]), [Zone::Battlefield; 2]);
        assert_eq!(zones(&runner, eligible), [Zone::Graveyard; 2]);
        if returns {
            // CR 109.5 + CR 608.2d: the controller must choose one legal card now.
            let prompt = runner.state().waiting_for.clone();
            let WaitingFor::EffectZoneChoice {
                player: P0,
                source_id,
                cards,
                zone: Zone::Graveyard,
                destination: Some(Zone::Battlefield),
                count: 1,
                up_to: false,
                ..
            } = &prompt
            else {
                panic!("expected a mandatory graveyard choice: {prompt:?}");
            };
            assert_eq!(*source_id, spell);
            assert_eq!(cards.len(), 2);
            assert!(eligible.iter().all(|id| cards.contains(id)));
            for invalid in [vec![], vec![excluded[0]]] {
                assert!(runner
                    .act(GameAction::SelectCards { cards: invalid })
                    .is_err());
                assert_eq!(runner.state().waiting_for, prompt);
            }
            runner
                .act(GameAction::SelectCards {
                    cards: vec![cards[1]],
                })
                .unwrap();
            assert_eq!(
                zones(&runner, [cards[0], cards[1]]),
                [Zone::Graveyard, Zone::Battlefield]
            );
        } else {
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
        }
        complete(&mut runner);
        assert_eq!(zones(&runner, excluded), [Zone::Graveyard; 4]);
        assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    }
}

/// CR 115.6: declining every optional slot leaves the Adamant instruction
/// free to resolve, but doesn't waive its payment condition.
#[test]
fn desecrate_reality_all_declined_resolves_adamant() {
    for (colorless, colored, destination) in
        [(7, [0; 5], Zone::Battlefield), (2, [1; 5], Zone::Graveyard)]
    {
        let (mut scenario, spell) = desecrate_table(colorless);
        let returned = printed(&mut scenario, P0, "Elvish Mystic", Zone::Graveyard);
        let creatures = [bear(&mut scenario, P1), bear(&mut scenario, P2)];
        let mut runner = scenario.build();
        cast(&mut runner, spell);
        assert_slots(&runner, &[(P1, &[creatures[0]]), (P2, &[creatures[1]])]);
        choose_seats(&mut runner, &[(P1, None), (P2, None)]);
        assert!(targets(&runner, spell).1.is_empty());
        assert_desecrate_payment(&runner, spell, colored);
        complete(&mut runner);
        assert_eq!(zones(&runner, creatures), [Zone::Battlefield; 2]);
        assert_eq!(
            zones(&runner, [spell, returned]),
            [Zone::Graveyard, destination]
        );
    }
}

/// CR 609.3: either instruction can have no eligible object.
#[test]
fn desecrate_reality_does_as_much_as_possible() {
    for can_exile in [false, true] {
        let (mut scenario, spell) = desecrate_table(7);
        let (object, destination) = if can_exile {
            (bear(&mut scenario, P1), Zone::Exile)
        } else {
            (
                printed(&mut scenario, P0, "Elvish Mystic", Zone::Graveyard),
                Zone::Battlefield,
            )
        };
        let mut runner = scenario.build();
        cast(&mut runner, spell);
        if can_exile {
            assert_slots(&runner, &[(P1, &[object])]);
            choose_seats(&mut runner, &[(P1, Some(object))]);
            assert_eq!(targets(&runner, spell).1, [TargetRef::Object(object)]);
        } else {
            assert!(targets(&runner, spell).1.is_empty());
        }
        assert_desecrate_payment(&runner, spell, [0; 5]);
        complete(&mut runner);
        assert_eq!(
            zones(&runner, [spell, object]),
            [Zone::Graveyard, destination]
        );
    }
}

/// CR 608.2b: losing the last declared target also stops the untargeted return.
#[test]
fn desecrate_reality_rechecks_the_announced_opponent_after_turn_against() {
    for (count, expected) in [
        (1, [Zone::Battlefield, Zone::Graveyard]),
        (2, [Zone::Exile, Zone::Battlefield]),
    ] {
        let (mut scenario, spell) = desecrate_table(7);
        let returned = printed(&mut scenario, P0, "Elvish Mystic", Zone::Graveyard);
        let taken = bear(&mut scenario, P1);
        let other = bear(&mut scenario, P2);
        let response = printed(&mut scenario, P0, "Turn Against", Zone::Hand);
        for _ in 0..5 {
            scenario.add_basic_land(P0, ManaColor::Red);
        }
        let mut runner = scenario.build();
        cast(&mut runner, spell);
        assert_slots(&runner, &[(P1, &[taken]), (P2, &[other])]);
        choose_seats(
            &mut runner,
            &[(P1, Some(taken)), (P2, (count == 2).then_some(other))],
        );
        assert_desecrate_payment(&runner, spell, [0; 5]);
        runner.cast(response).target_object(taken).commit();
        runner.resolve_top();
        assert_eq!(zones(&runner, [response, returned]), [Zone::Graveyard; 2]);
        assert_eq!(runner.state().objects[&taken].owner, P1);
        assert_eq!(runner.state().objects[&taken].controller, P0);
        let declared = [taken, other].map(TargetRef::Object);
        assert_eq!(targets(&runner, spell).1, declared[..count]);
        complete(&mut runner);
        assert_eq!(
            zones(&runner, [spell, taken]),
            [Zone::Graveyard, Zone::Battlefield]
        );
        assert_eq!(zones(&runner, [other, returned]), expected);
    }
}

/// CR 707.10: the copy keeps zero declared targets but wasn't cast.
#[test]
fn desecrate_reality_twincast_does_not_inherit_payment() {
    let (mut scenario, spell) = desecrate_table(7);
    let returned = printed(&mut scenario, P0, "Elvish Mystic", Zone::Graveyard);
    let creature = bear(&mut scenario, P1);
    let twincast = printed(&mut scenario, P0, "Twincast", Zone::Hand);
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    assert_slots(&runner, &[(P1, &[creature])]);
    choose_seats(&mut runner, &[(P1, None)]);
    assert!(targets(&runner, spell).1.is_empty());
    runner.cast(twincast).target_object(spell).commit();
    // Resolving Twincast replaces the top entry without shrinking the stack.
    for _ in 0..3 {
        pass(&mut runner);
    }
    assert_eq!(runner.state().objects[&twincast].zone, Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 2);
    let copy = runner.state().stack[1].source_id;
    assert_ne!(copy, spell);
    assert_eq!(runner.state().objects[&copy].name, DESECRATE);
    assert_eq!(runner.state().objects[&copy].mana_spent_to_cast_amount, 0);
    assert!(targets(&runner, copy).1.is_empty());
    assert_desecrate_payment(&runner, spell, [0; 5]);
    runner.resolve_top();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, spell);
    assert_eq!(runner.state().objects[&returned].zone, Zone::Graveyard);
    complete(&mut runner);
    assert_eq!(
        zones(&runner, [spell, creature, returned]),
        [Zone::Graveyard, Zone::Battlefield, Zone::Battlefield]
    );
}

/// CR 601.2c: each opponent's slot offers only that player's nonland
/// permanents, and a seat without one has no slot.
#[test]
fn judgment_destroys_one_nonland_permanent_per_opponent() {
    let mut scenario = table(4, Phase::PreCombatMain);
    let spell = judgment(&mut scenario);
    let own = bear(&mut scenario, P0);
    let creature = bear(&mut scenario, P1);
    let ring = printed(&mut scenario, P2, "Sol Ring", Zone::Battlefield);
    let forests =
        [P1, P2, P3].map(|player| printed(&mut scenario, player, "Forest", Zone::Battlefield));
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    assert_slots(&runner, &[(P1, &[creature]), (P2, &[ring])]);
    let offered: Vec<_> = legal_actions(runner.state())
        .into_iter()
        .filter_map(|action| match action {
            GameAction::ChooseTarget { target } => Some(target),
            _ => None,
        })
        .collect();
    assert_eq!(offered.len(), 2, "{offered:?}");
    assert!(offered.contains(&Some(TargetRef::Object(creature))));
    assert!(offered.contains(&None));

    choose_seats(&mut runner, &[(P1, Some(creature)), (P2, Some(ring))]);
    assert_eq!(
        targets(&runner, spell).1,
        [creature, ring].map(TargetRef::Object)
    );
    complete(&mut runner);
    assert_eq!(
        zones(&runner, [creature, ring, spell]),
        [Zone::Graveyard; 3]
    );
    assert_eq!(zones(&runner, [own]), [Zone::Battlefield]);
    assert_eq!(zones(&runner, forests), [Zone::Battlefield; 3]);
}

fn announce_judgment_against_two_bears() -> (GameRunner, ObjectId, [ObjectId; 3]) {
    let mut scenario = table(3, Phase::PreCombatMain);
    let spell = judgment(&mut scenario);
    let creatures = [P0, P1, P2].map(|player| bear(&mut scenario, player));
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    assert_slots(&runner, &[(P1, &[creatures[1]]), (P2, &[creatures[2]])]);
    (runner, spell, creatures)
}

/// CR 107.1c: the caster may pick any subset of the opponents.
#[test]
fn judgment_can_skip_an_opponent() {
    let (mut runner, spell, creatures) = announce_judgment_against_two_bears();
    choose_seats(&mut runner, &[(P1, None), (P2, Some(creatures[2]))]);
    assert_eq!(targets(&runner, spell).1, [TargetRef::Object(creatures[2])]);
    complete(&mut runner);
    assert_eq!(
        zones(&runner, creatures),
        [Zone::Battlefield, Zone::Battlefield, Zone::Graveyard]
    );
}

/// CR 107.1c + CR 115.6: "any number" includes zero, and the untargeted spell
/// still resolves.
#[test]
fn judgment_can_skip_every_opponent() {
    let (mut runner, spell, creatures) = announce_judgment_against_two_bears();
    choose_seats(&mut runner, &[(P1, None), (P2, None)]);
    let (entry, announced) = targets(&runner, spell);
    assert_eq!(announced, []);
    let events = complete(&mut runner);
    assert_eq!(
        outcome(&events, entry),
        Some(StackResolutionOutcome::Resolved)
    );
    assert_eq!(zones(&runner, [spell]), [Zone::Graveyard]);
    assert_eq!(zones(&runner, creatures), [Zone::Battlefield; 3]);
}

/// CR 115.6: a spell that allows zero targets can be cast with none available.
#[test]
fn judgment_can_be_cast_without_an_eligible_permanent() {
    let mut scenario = table(3, Phase::PreCombatMain);
    let spell = judgment(&mut scenario);
    let own = bear(&mut scenario, P0);
    let forests =
        [P1, P2].map(|player| printed(&mut scenario, player, "Forest", Zone::Battlefield));
    let mut runner = scenario.build();
    assert!(legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell)
    ));
    cast(&mut runner, spell);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(targets(&runner, spell).1, []);
    complete(&mut runner);
    assert_eq!(zones(&runner, [spell]), [Zone::Graveyard]);
    assert_eq!(zones(&runner, [own]), [Zone::Battlefield]);
    assert_eq!(zones(&runner, forests), [Zone::Battlefield; 2]);
}

/// CR 608.2b: a permanent its chosen opponent no longer controls is an illegal
/// target, and the other target is still destroyed.
#[test]
fn judgment_loses_a_target_that_changes_controller() {
    let mut scenario = table(3, Phase::PreCombatMain);
    let spell = judgment(&mut scenario);
    let ray = printed(&mut scenario, P0, "Ray of Command", Zone::Hand);
    let creatures = [P1, P2].map(|player| bear(&mut scenario, player));
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    assert_slots(&runner, &[(P1, &[creatures[0]]), (P2, &[creatures[1]])]);
    choose_seats(
        &mut runner,
        &[(P1, Some(creatures[0])), (P2, Some(creatures[1]))],
    );
    runner.cast(ray).target_object(creatures[0]).commit();
    complete(&mut runner);
    assert_eq!(runner.state().objects[&creatures[0]].controller, P0);
    assert_eq!(
        zones(&runner, creatures),
        [Zone::Battlefield, Zone::Graveyard]
    );
}

/// CR 102.3: a teammate is not an opponent, so their permanent is not offered.
#[test]
fn judgment_offers_no_slot_for_a_teammate() {
    let mut scenario = team_table(Phase::PreCombatMain);
    let spell = judgment(&mut scenario);
    let creatures = [P0, P1, P2, P3].map(|player| bear(&mut scenario, player));
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    assert_slots(&runner, &[(P2, &[creatures[2]]), (P3, &[creatures[3]])]);
    choose_seats(
        &mut runner,
        &[(P2, Some(creatures[2])), (P3, Some(creatures[3]))],
    );
    complete(&mut runner);
    assert_eq!(
        zones(&runner, creatures),
        [
            Zone::Battlefield,
            Zone::Battlefield,
            Zone::Graveyard,
            Zone::Graveyard
        ]
    );
}

/// CR 102.3 + CR 601.2c: "for each opponent" requires no target from a
/// teammate, so one without permanents does not stop the cast.
#[test]
fn blatant_thievery_requires_no_target_from_a_teammate() {
    let mut scenario = team_table(Phase::PreCombatMain);
    let spell = printed(&mut scenario, P0, "Blatant Thievery", Zone::Hand);
    let [stolen, kept] = [P2, P2].map(|player| bear(&mut scenario, player));
    let other = bear(&mut scenario, P3);
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    assert_mandatory_slots(&runner, &[(P2, &[stolen, kept]), (P3, &[other])]);
    choose_seats(&mut runner, &[(P2, Some(stolen)), (P3, Some(other))]);
    complete(&mut runner);
    assert_eq!(
        [stolen, other, kept].map(|id| runner.state().objects[&id].controller),
        [P0, P0, P2]
    );
    assert_eq!(zones(&runner, [spell]), [Zone::Graveyard]);
}

/// How the stack object `id` left the stack.
fn outcome(events: &[GameEvent], id: ObjectId) -> Option<StackResolutionOutcome> {
    events.iter().find_map(|event| match event {
        GameEvent::StackResolved { object_id, outcome } if *object_id == id => Some(*outcome),
        _ => None,
    })
}

/// The controllers of the spell copies `events` reports, in creation order.
fn copy_controllers(events: &[GameEvent]) -> Vec<PlayerId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::SpellCopied { controller, .. } => Some(*controller),
            _ => None,
        })
        .collect()
}

/// Pass priority, keeping trigger orders and accepting optional effects, until
/// `stop` holds.
fn pass_until(runner: &mut GameRunner, stop: impl Fn(&GameState) -> bool) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..64 {
        if stop(runner.state()) {
            return events;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            other => panic!("unexpected prompt {other:?}"),
        };
        events.extend(runner.act(action).expect("advance the stack").events);
    }
    panic!("the expected state was never reached");
}

fn pass_to(runner: &mut GameRunner, player: PlayerId) {
    pass_until(
        runner,
        |state| matches!(state.waiting_for, WaitingFor::Priority { player: holder } if holder == player),
    );
}

fn pass_to_copy_prompt(runner: &mut GameRunner) -> Vec<GameEvent> {
    pass_until(runner, |state| {
        matches!(state.waiting_for, WaitingFor::CopyRetarget { .. })
    })
}

fn pass_until_off_stack(runner: &mut GameRunner, id: ObjectId) -> Vec<GameEvent> {
    assert!(runner.state().stack.iter().any(|entry| entry.id == id));
    pass_until(runner, |state| {
        state.stack.iter().all(|entry| entry.id != id)
    })
}

/// Assert the copy prompt for position `slot` and return the copy's id.
fn assert_copy_prompt(
    runner: &GameRunner,
    chooser: PlayerId,
    slot: usize,
    current: TargetRef,
    alternatives: &[ObjectId],
) -> ObjectId {
    let WaitingFor::CopyRetarget {
        player,
        copy_id,
        target_slots,
        current_slot,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected a copy's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!((*player, *current_slot), (chooser, slot));
    let offered = &target_slots[slot];
    assert_eq!(offered.current, Some(current));
    assert!(offered.can_keep);
    assert_same_objects(&offered.legal_alternatives, alternatives);
    *copy_id
}

fn assert_same_objects(offered: &[TargetRef], expected: &[ObjectId]) {
    assert_eq!(offered.len(), expected.len(), "{offered:?} vs {expected:?}");
    assert!(
        expected
            .iter()
            .all(|id| offered.contains(&TargetRef::Object(*id))),
        "{offered:?} vs {expected:?}"
    );
}

/// Let P0's spell reach `copier`, who copies it with `twincast`, and stop at the
/// copy's first target prompt.
fn twincast_by(runner: &mut GameRunner, copier: PlayerId, twincast: ObjectId, spell: ObjectId) {
    pass_to(runner, copier);
    runner.cast(twincast).target_object(spell).commit();
    pass_to_copy_prompt(runner);
}

/// Two players, one bear each: P0's Judgment targets P1's bear and P1 has cast
/// Twincast on it. Returns the spell and the bears.
fn twincast_judgment_duel() -> (GameRunner, ObjectId, [ObjectId; 2]) {
    let mut scenario = table(2, Phase::PreCombatMain);
    fund(&mut scenario, P1);
    let spell = judgment(&mut scenario);
    let twincast = printed(&mut scenario, P1, "Twincast", Zone::Hand);
    let bears = [P0, P1].map(|player| bear(&mut scenario, player));
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    choose_seats(&mut runner, &[(P1, Some(bears[1]))]);
    twincast_by(&mut runner, P1, twincast, spell);
    (runner, spell, bears)
}

/// CR 707.10c + CR 102.2: the copy's controller chooses among the permanents of
/// that player's own opponents.
#[test]
fn judgment_copy_can_target_the_original_casters_permanent() {
    let (mut runner, spell, [a, b]) = twincast_judgment_duel();
    let copy = assert_copy_prompt(&runner, P1, 0, TargetRef::Object(b), &[a]);
    assert!(
        legal_actions(runner.state()).contains(&GameAction::ChooseTarget {
            target: Some(TargetRef::Object(a))
        })
    );
    choose(&mut runner, Some(TargetRef::Object(a)));
    let events = pass_until_off_stack(&mut runner, copy);
    assert_eq!(
        outcome(&events, copy),
        Some(StackResolutionOutcome::Resolved)
    );
    assert_eq!(zones(&runner, [a, b]), [Zone::Graveyard, Zone::Battlefield]);
    let events = complete(&mut runner);
    assert_eq!(
        outcome(&events, spell),
        Some(StackResolutionOutcome::Resolved)
    );
    assert_eq!(zones(&runner, [b]), [Zone::Graveyard]);
}

/// CR 608.2b + CR 102.2: a copy that keeps its controller's own permanent has
/// no legal target, because that player is not their own opponent.
#[test]
fn judgment_copy_that_keeps_its_controllers_permanent_does_nothing() {
    let (mut runner, spell, [a, b]) = twincast_judgment_duel();
    let WaitingFor::CopyRetarget { copy_id, .. } = runner.state().waiting_for else {
        panic!("expected the copy's target prompt");
    };
    choose(&mut runner, None);
    let events = pass_until_off_stack(&mut runner, copy_id);
    assert_eq!(
        outcome(&events, copy_id),
        Some(StackResolutionOutcome::AllTargetsIllegal)
    );
    assert_eq!(zones(&runner, [a, b]), [Zone::Battlefield; 2]);
    let events = complete(&mut runner);
    assert_eq!(
        outcome(&events, spell),
        Some(StackResolutionOutcome::Resolved)
    );
    assert_eq!(zones(&runner, [a, b]), [Zone::Battlefield, Zone::Graveyard]);
}

/// CR 115.7e: a copy's target may move to another opponent, and the final
/// targets stay one per opponent.
#[test]
fn judgment_copy_moves_a_target_to_another_opponent_one_per_opponent() {
    let mut scenario = table(3, Phase::PreCombatMain);
    fund(&mut scenario, P1);
    let spell = judgment(&mut scenario);
    let twincast = printed(&mut scenario, P1, "Twincast", Zone::Hand);
    let [a1, a2, b, c1, c2] = [P0, P0, P1, P2, P2].map(|player| bear(&mut scenario, player));
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    choose_seats(&mut runner, &[(P1, Some(b)), (P2, Some(c1))]);
    twincast_by(&mut runner, P1, twincast, spell);
    let copy = assert_copy_prompt(&runner, P1, 0, TargetRef::Object(b), &[a1, a2, c1, c2]);
    choose(&mut runner, Some(TargetRef::Object(a1)));
    assert_copy_prompt(&runner, P1, 1, TargetRef::Object(c1), &[c2]);
    choose(&mut runner, None);
    pass_until_off_stack(&mut runner, copy);
    assert_eq!(
        zones(&runner, [a1, a2, b, c1, c2]),
        [
            Zone::Graveyard,
            Zone::Battlefield,
            Zone::Battlefield,
            Zone::Graveyard,
            Zone::Battlefield,
        ]
    );
    complete(&mut runner);
    assert_eq!(
        zones(&runner, [a2, b, c2]),
        [Zone::Battlefield, Zone::Graveyard, Zone::Battlefield]
    );
}

/// Teams {P0, P1} and {P2, P3}, one bear each: P0's Judgment targets P2's and
/// P3's bears and P2 has cast Twincast on it.
fn twincast_judgment_two_headed() -> (GameRunner, ObjectId, [ObjectId; 4]) {
    let mut scenario = team_table(Phase::PreCombatMain);
    fund(&mut scenario, P2);
    let spell = judgment(&mut scenario);
    let twincast = printed(&mut scenario, P2, "Twincast", Zone::Hand);
    let bears = [P0, P1, P2, P3].map(|player| bear(&mut scenario, player));
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    choose_seats(&mut runner, &[(P2, Some(bears[2])), (P3, Some(bears[3]))]);
    twincast_by(&mut runner, P2, twincast, spell);
    (runner, spell, bears)
}

/// CR 608.2b + CR 102.3: neither the copy's controller nor a teammate is an
/// opponent, so a copy that keeps both targets has no legal target.
#[test]
fn judgment_copy_that_keeps_its_teams_permanents_does_nothing() {
    let (mut runner, spell, bears) = twincast_judgment_two_headed();
    let WaitingFor::CopyRetarget { copy_id, .. } = runner.state().waiting_for else {
        panic!("expected the copy's target prompt");
    };
    runner
        .act(GameAction::KeepAllCopyTargets)
        .expect("keep both targets");
    let events = pass_until_off_stack(&mut runner, copy_id);
    assert_eq!(
        outcome(&events, copy_id),
        Some(StackResolutionOutcome::AllTargetsIllegal)
    );
    assert_eq!(zones(&runner, bears), [Zone::Battlefield; 4]);
    let events = complete(&mut runner);
    assert_eq!(
        outcome(&events, spell),
        Some(StackResolutionOutcome::Resolved)
    );
    assert_eq!(
        zones(&runner, bears),
        [
            Zone::Battlefield,
            Zone::Battlefield,
            Zone::Graveyard,
            Zone::Graveyard
        ]
    );
}

/// CR 102.3 + CR 707.10c: the copy's new targets are the other team's
/// permanents, one per opponent.
#[test]
fn judgment_copy_can_target_the_other_teams_permanents() {
    let (mut runner, _, bears) = twincast_judgment_two_headed();
    let copy = assert_copy_prompt(
        &runner,
        P2,
        0,
        TargetRef::Object(bears[2]),
        &[bears[0], bears[1]],
    );
    choose(&mut runner, Some(TargetRef::Object(bears[0])));
    assert_copy_prompt(&runner, P2, 1, TargetRef::Object(bears[3]), &[bears[1]]);
    choose(&mut runner, Some(TargetRef::Object(bears[1])));
    pass_until_off_stack(&mut runner, copy);
    assert_eq!(
        zones(&runner, bears),
        [
            Zone::Graveyard,
            Zone::Graveyard,
            Zone::Battlefield,
            Zone::Battlefield
        ]
    );
}

/// CR 109.5 + CR 608.2b: after Aethersnatch, "opponents" are the new
/// controller's. A kept target that player controls is illegal, and a changed
/// one may be the caster's permanent.
#[test]
fn aethersnatched_judgment_reads_its_new_controllers_opponents() {
    for change in [false, true] {
        let mut scenario = table(3, Phase::PreCombatMain);
        fund(&mut scenario, P1);
        let spell = judgment(&mut scenario);
        let snatch = printed(&mut scenario, P1, "Aethersnatch", Zone::Hand);
        let [a, b, c] = [P0, P1, P2].map(|player| bear(&mut scenario, player));
        let mut runner = scenario.build();
        cast(&mut runner, spell);
        choose_seats(&mut runner, &[(P1, Some(b)), (P2, Some(c))]);
        pass_to(&mut runner, P1);
        runner.cast(snatch).target_object(spell).commit();
        pass_until(&mut runner, |state| {
            matches!(state.waiting_for, WaitingFor::RetargetChoice { .. })
        });
        assert_eq!(runner.state().objects[&spell].controller, P1);
        let WaitingFor::RetargetChoice {
            player,
            current_targets,
            slot_pools,
            ..
        } = &runner.state().waiting_for
        else {
            unreachable!("the loop stops at the prompt");
        };
        assert_eq!(*player, P1);
        assert_eq!(current_targets, &[b, c].map(TargetRef::Object));
        assert_same_objects(&slot_pools[0], &[a, c]);
        runner
            .act(GameAction::RetargetSpell {
                new_targets: vec![change.then_some(TargetRef::Object(a)), None],
            })
            .expect("answer Aethersnatch's new targets");
        let events = complete(&mut runner);
        assert_eq!(
            outcome(&events, spell),
            Some(StackResolutionOutcome::Resolved)
        );
        let a_zone = if change {
            Zone::Graveyard
        } else {
            Zone::Battlefield
        };
        assert_eq!(
            zones(&runner, [a, b, c]),
            [a_zone, Zone::Battlefield, Zone::Graveyard]
        );
    }
}

/// CR 115.7a: the single target may change to a permanent of an opponent who
/// was not chosen at casting.
#[test]
fn bolt_bend_moves_judgment_to_another_opponent() {
    let mut scenario = table(3, Phase::PreCombatMain);
    let spell = judgment(&mut scenario);
    let bend = printed(&mut scenario, P0, "Bolt Bend", Zone::Hand);
    let [a, b, b2, c] = [P0, P1, P1, P2].map(|player| bear(&mut scenario, player));
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    choose_seats(&mut runner, &[(P1, Some(b)), (P2, None)]);
    runner.cast(bend).target_object(spell).commit();
    pass_until(&mut runner, |state| {
        matches!(state.waiting_for, WaitingFor::RetargetChoice { .. })
    });
    let WaitingFor::RetargetChoice {
        player, slot_pools, ..
    } = &runner.state().waiting_for
    else {
        unreachable!("the loop stops at the prompt");
    };
    assert_eq!(*player, P0);
    assert_eq!(slot_pools.len(), 1);
    assert_same_objects(&slot_pools[0], &[b2, c]);
    choose(&mut runner, Some(TargetRef::Object(c)));
    complete(&mut runner);
    assert_eq!(
        zones(&runner, [a, b, b2, c]),
        [
            Zone::Battlefield,
            Zone::Battlefield,
            Zone::Battlefield,
            Zone::Graveyard
        ]
    );
}

/// Three players, a bear each for P1 and P2: P0's Judgment targets P1's bear
/// and, if `both`, P2's. `holder` then activates Spellskite on it and the stack
/// empties. Returns the zones of [P1's bear, P2's bear, Spellskite].
fn judgment_after_spellskite(holder: PlayerId, both: bool) -> [Zone; 3] {
    let mut scenario = table(3, Phase::PreCombatMain);
    fund(&mut scenario, P2);
    let spell = judgment(&mut scenario);
    let [b, c] = [P1, P2].map(|player| bear(&mut scenario, player));
    let spellskite = printed(&mut scenario, holder, "Spellskite", Zone::Battlefield);
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    choose_seats(&mut runner, &[(P1, Some(b)), (P2, both.then_some(c))]);
    pass_to(&mut runner, holder);
    runner
        .act(GameAction::ActivateAbility {
            source_id: spellskite,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Spellskite");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::PhyrexianPayment { .. }
    ));
    runner
        .act(GameAction::SubmitPhyrexianChoices {
            choices: vec![ShardChoice::PayMana],
        })
        .expect("pay {U}");
    let ability = runner
        .state()
        .stack
        .back()
        .expect("Spellskite's ability")
        .id;
    let mut events = pass_until_off_stack(&mut runner, ability);
    events.extend(complete(&mut runner));
    for id in [ability, spell] {
        assert_eq!(outcome(&events, id), Some(StackResolutionOutcome::Resolved));
    }
    zones(&runner, [b, c, spellskite])
}

/// CR 115.7b: Spellskite's controller is an opponent, so the target changes.
#[test]
fn spellskite_takes_judgments_target_for_an_opponent() {
    assert_eq!(
        judgment_after_spellskite(P2, false),
        [Zone::Battlefield, Zone::Battlefield, Zone::Graveyard]
    );
}

/// CR 115.7a + CR 102.2: the caster's own Spellskite is not a legal target.
#[test]
fn spellskite_of_judgments_controller_changes_nothing() {
    assert_eq!(
        judgment_after_spellskite(P0, false),
        [Zone::Graveyard, Zone::Battlefield, Zone::Battlefield]
    );
}

/// CR 115.7b: changing P1's position would leave two targets under P2, so the
/// change is made at P2's own position.
#[test]
fn spellskite_replaces_its_own_controllers_judgment_target() {
    assert_eq!(
        judgment_after_spellskite(P2, true),
        [Zone::Graveyard, Zone::Battlefield, Zone::Graveyard]
    );
}

/// Make P1 the active player, holding priority.
fn give_turn_to_p1(runner: &mut GameRunner) {
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
}

/// CR 707.10 + CR 707.10d: P0 cast the spell, so P0 controls each copy made by
/// P1's Precursor Golem. Each copy is judged under the opponent who controls
/// its own Golem, and P0's Golem gets no copy.
#[test]
fn precursor_golem_copies_judgment_for_each_golem_of_an_opponent() {
    let mut scenario = table(3, Phase::PreCombatMain);
    fund(&mut scenario, P1);
    let spell = judgment(&mut scenario);
    let precursor = printed(&mut scenario, P1, PRECURSOR_GOLEM, Zone::Hand);
    let [own, other] =
        [P0, P2].map(|player| printed(&mut scenario, player, "Stone Golem", Zone::Battlefield));
    let mut runner = scenario.build();
    give_turn_to_p1(&mut runner);
    cast(&mut runner, precursor);
    pass_until(&mut runner, |state| state.stack.is_empty());
    let tokens: Vec<_> = runner
        .state()
        .objects
        .values()
        .filter(|object| object.zone == Zone::Battlefield && object.is_token)
        .map(|object| (object.id, object.controller))
        .collect();
    assert_eq!(
        tokens.iter().map(|(_, player)| *player).collect::<Vec<_>>(),
        [P1; 2]
    );
    pass_to(&mut runner, P0);
    cast(&mut runner, spell);
    choose_seats(&mut runner, &[(P1, Some(precursor)), (P2, None)]);
    let events = pass_until(&mut runner, |state| state.stack.is_empty());
    assert_eq!(copy_controllers(&events), [P0; 3]);
    assert_eq!(
        zones(&runner, [precursor, other, own]),
        [Zone::Graveyard, Zone::Graveyard, Zone::Battlefield]
    );
    for (token, _) in tokens {
        assert!(!runner.state().battlefield.contains(&token));
    }
}

/// CR 707.10c: "for each opponent, gain control of target permanent that player
/// controls" reads its opponents the same way.
#[test]
fn blatant_thievery_copy_takes_the_original_casters_permanent() {
    let mut scenario = table(2, Phase::PreCombatMain);
    fund(&mut scenario, P1);
    let spell = printed(&mut scenario, P0, "Blatant Thievery", Zone::Hand);
    let twincast = printed(&mut scenario, P1, "Twincast", Zone::Hand);
    // P1's second bear keeps P0's announcement a choice.
    let [a, b, _] = [P0, P1, P1].map(|player| bear(&mut scenario, player));
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    choose_seats(&mut runner, &[(P1, Some(b))]);
    twincast_by(&mut runner, P1, twincast, spell);
    let copy = assert_copy_prompt(&runner, P1, 0, TargetRef::Object(b), &[a]);
    choose(&mut runner, Some(TargetRef::Object(a)));
    pass_until_off_stack(&mut runner, copy);
    let controllers = |runner: &GameRunner| [a, b].map(|id| runner.state().objects[&id].controller);
    assert_eq!(controllers(&runner), [P1, P1]);
    complete(&mut runner);
    assert_eq!(controllers(&runner), [P1, P0]);
}

/// CR 608.2b: with every chosen target gone, the spell doesn't resolve.
#[test]
fn judgment_does_not_resolve_when_every_target_left() {
    let mut scenario = table(3, Phase::PreCombatMain);
    let spell = judgment(&mut scenario);
    let unsummons = [P0, P0].map(|player| printed(&mut scenario, player, "Unsummon", Zone::Hand));
    let bears = [P1, P2].map(|player| bear(&mut scenario, player));
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    choose_seats(&mut runner, &[(P1, Some(bears[0])), (P2, Some(bears[1]))]);
    for (unsummon, bear) in unsummons.into_iter().zip(bears) {
        runner.cast(unsummon).target_object(bear).commit();
    }
    let events = complete(&mut runner);
    for unsummon in unsummons {
        assert_eq!(
            outcome(&events, unsummon),
            Some(StackResolutionOutcome::Resolved)
        );
    }
    assert_eq!(
        outcome(&events, spell),
        Some(StackResolutionOutcome::AllTargetsIllegal)
    );
    assert_eq!(zones(&runner, [spell]), [Zone::Graveyard]);
    assert_eq!(zones(&runner, bears), [Zone::Hand; 2]);
}

/// P1's Bonus Round has resolved on P1's turn and P0, holding `spell`, has
/// priority.
fn after_bonus_round(mut scenario: GameScenario, spell_name: &str) -> (GameRunner, ObjectId) {
    fund(&mut scenario, P1);
    let spell = printed(&mut scenario, P0, spell_name, Zone::Hand);
    let bonus_round = printed(&mut scenario, P1, BONUS_ROUND, Zone::Hand);
    let mut runner = scenario.build();
    give_turn_to_p1(&mut runner);
    cast(&mut runner, bonus_round);
    let events = complete(&mut runner);
    assert_eq!(
        outcome(&events, bonus_round),
        Some(StackResolutionOutcome::Resolved)
    );
    pass_to(&mut runner, P0);
    (runner, spell)
}

/// CR 707.10: "that player copies it" is the player who cast the spell, so the
/// caster's opponents are the copy's opponents.
#[test]
fn bonus_round_gives_the_copy_of_judgment_to_its_caster() {
    let mut scenario = table(2, Phase::PreCombatMain);
    let [a, b, b2] = [P0, P1, P1].map(|player| bear(&mut scenario, player));
    let (mut runner, spell) = after_bonus_round(scenario, JUDGMENT);
    cast(&mut runner, spell);
    choose_seats(&mut runner, &[(P1, Some(b))]);
    pass_to_copy_prompt(&mut runner);
    assert_copy_prompt(&runner, P0, 0, TargetRef::Object(b), &[b2]);
    choose(&mut runner, Some(TargetRef::Object(b2)));
    complete(&mut runner);
    assert_eq!(
        zones(&runner, [a, b, b2]),
        [Zone::Battlefield, Zone::Graveyard, Zone::Graveyard]
    );
}

fn lives(runner: &GameRunner) -> [i32; 2] {
    [P0, P1].map(|player| runner.life(player))
}

/// P0 casts Lightning Helix at P1 after P1's Bonus Round, and each prompt for a
/// copy asserts P0 as the chooser and P1's face as the current target. `picks`
/// answers the prompts in order. Returns every event until the stack is empty.
fn helix_after_bonus_round(
    runner: &mut GameRunner,
    helix: ObjectId,
    picks: &[Option<ObjectId>],
) -> Vec<GameEvent> {
    let mut events = runner
        .cast(helix)
        .target_player(P1)
        .commit()
        .events()
        .to_vec();
    for pick in picks {
        events.extend(pass_to_copy_prompt(runner));
        assert_copy_prompt_from_p1(runner);
        events.extend(
            runner
                .act(GameAction::ChooseTarget {
                    target: pick.map(TargetRef::Object),
                })
                .expect("answer the copy's prompt")
                .events,
        );
    }
    events.extend(complete(runner));
    events
}

fn assert_copy_prompt_from_p1(runner: &GameRunner) {
    let WaitingFor::CopyRetarget {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected a copy's target prompt");
    };
    assert_eq!(*player, P0);
    assert_eq!(target_slots[0].current, Some(TargetRef::Player(P1)));
}

/// CR 707.10: the caster controls the copy, so "you gain 3 life" is the caster.
#[test]
fn bonus_round_gives_the_copy_of_lightning_helix_to_its_caster() {
    let (mut runner, helix) = after_bonus_round(table(2, Phase::PreCombatMain), "Lightning Helix");
    let [p0, p1] = lives(&runner);
    let events = helix_after_bonus_round(&mut runner, helix, &[None]);
    assert_eq!(copy_controllers(&events), [P0]);
    assert_eq!(lives(&runner), [p0 + 6, p1 - 6]);
}

/// CR 614.1a + CR 707.10: "if you would copy a spell" reads the player who
/// copies it, so only the caster's Twinning Staff adds a copy, and that copy is
/// the caster's too.
#[test]
fn bonus_round_copy_count_reads_the_casters_twinning_staff() {
    for (staff_holder, copies) in [(P1, 1), (P0, 2)] {
        let mut scenario = table(2, Phase::PreCombatMain);
        printed(
            &mut scenario,
            staff_holder,
            "Twinning Staff",
            Zone::Battlefield,
        );
        let (mut runner, helix) = after_bonus_round(scenario, "Lightning Helix");
        let [p0, p1] = lives(&runner);
        let events = helix_after_bonus_round(&mut runner, helix, &vec![None; copies]);
        assert_eq!(copy_controllers(&events), vec![P0; copies]);
        let total = 3 * (copies as i32 + 1);
        assert_eq!(lives(&runner), [p0 + total, p1 - total]);
    }
}

/// CR 702.144a + CR 614.1a: demonstrate has the chosen opponent copy the spell
/// too, and "if you would copy a spell" then reads that opponent. So each
/// player's Twinning Staff adds to that player's own copy only.
#[test]
fn demonstrate_copy_count_reads_each_copiers_twinning_staff() {
    for (staff_holder, expected) in [(P0, [P0, P0, P1]), (P1, [P0, P1, P1])] {
        let mut scenario = table(2, Phase::PreCombatMain);
        printed(
            &mut scenario,
            staff_holder,
            "Twinning Staff",
            Zone::Battlefield,
        );
        let technique = printed(&mut scenario, P0, "Creative Technique", Zone::Hand);
        let mut runner = scenario.build();
        cast(&mut runner, technique);
        let events = pass_until(&mut runner, |state| state.stack.is_empty());
        assert_eq!(
            copy_controllers(&events),
            expected,
            "Twinning Staff under {staff_holder:?}"
        );
    }
}

/// CR 707.10: each later copy of Precursor Golem's instruction still belongs to
/// the player whose spell triggered it, also after a copy's target prompt.
#[test]
fn precursor_golem_later_copies_stay_with_the_casting_player() {
    let mut scenario = table(2, Phase::PreCombatMain);
    fund(&mut scenario, P1);
    for _ in 0..2 {
        printed(&mut scenario, P1, "Twinning Staff", Zone::Battlefield);
    }
    let precursor = printed(&mut scenario, P0, PRECURSOR_GOLEM, Zone::Battlefield);
    for _ in 0..2 {
        printed(&mut scenario, P0, "Stone Golem", Zone::Battlefield);
    }
    let unsummon = printed(&mut scenario, P1, "Unsummon", Zone::Hand);
    let mut runner = scenario.build();
    pass_to(&mut runner, P1);
    let mut events = runner
        .cast(unsummon)
        .target_object(precursor)
        .commit()
        .events()
        .to_vec();
    let mut prompts = 0;
    loop {
        events.extend(pass_until(&mut runner, |state| {
            state.stack.is_empty() || matches!(state.waiting_for, WaitingFor::CopyRetarget { .. })
        }));
        if !matches!(runner.state().waiting_for, WaitingFor::CopyRetarget { .. }) {
            break;
        }
        prompts += 1;
        events.extend(answer_copy_prompt(&mut runner, None));
    }
    assert!(prompts > 0, "reach: a copy asked for a target");
    assert_eq!(copy_controllers(&events), [P1; 4]);
}

/// CR 707.10: the additional copy is a copy of the original spell, not of the
/// first copy, whose target changed.
#[test]
fn twinning_staffs_added_copy_starts_from_the_original_targets() {
    let mut scenario = table(2, Phase::PreCombatMain);
    printed(&mut scenario, P0, "Twinning Staff", Zone::Battlefield);
    let b = bear(&mut scenario, P1);
    let (mut runner, helix) = after_bonus_round(scenario, "Lightning Helix");
    let [p0, p1] = lives(&runner);
    let events = helix_after_bonus_round(&mut runner, helix, &[Some(b), None]);
    assert_eq!(copy_controllers(&events), [P0; 2]);
    assert_eq!(zones(&runner, [b]), [Zone::Graveyard]);
    assert_eq!(lives(&runner), [p0 + 9, p1 - 6]);
}

/// CR 800.4a + CR 800.4d: when the copying player leaves between two copies,
/// the repetition finishes without another copy, before any player gets priority.
#[test]
fn a_departed_caster_makes_no_further_bonus_round_copy() {
    let mut scenario = table(3, Phase::PreCombatMain);
    printed(&mut scenario, P0, "Twinning Staff", Zone::Battlefield);
    let (mut runner, helix) = after_bonus_round(scenario, "Lightning Helix");
    let mut events = runner
        .cast(helix)
        .target_player(P1)
        .commit()
        .events()
        .to_vec();
    events.extend(pass_to_copy_prompt(&mut runner));
    assert_copy_prompt_from_p1(&runner);
    assert_eq!(copy_controllers(&events), [P0]);
    events.extend(
        runner
            .act(GameAction::Concede { player_id: P0 })
            .expect("P0 concedes")
            .events,
    );

    // CR 117.2e: the trigger has finished resolving when the active player gets
    // priority.
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    assert!(runner.state().resolution_stack.is_empty());
    assert!(runner.state().resolving_stack_entry.is_none());
    assert!(runner.state().stack.is_empty(), "the spell left with P0");
    assert_eq!(copy_controllers(&events), [P0]);
    assert_eq!([P1, P2].map(|player| runner.life(player)), [20; 2]);
}

/// P1 answers P0's `spell` with Glen Elendra Archmage while the ability that
/// will copy the spell waits above it. The countered spell is in the graveyard,
/// that ability alone is left on the stack, no copy exists yet, and persist has
/// returned the Archmage.
fn counter_with_archmage(runner: &mut GameRunner, archmage: ObjectId, spell: ObjectId) {
    pass_to(runner, P1);
    runner
        .act(GameAction::ActivateAbility {
            source_id: archmage,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Glen Elendra Archmage");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        choose(runner, Some(TargetRef::Object(spell)));
    }
    let events = pass_until_off_stack(runner, spell);
    assert!(copy_controllers(&events).is_empty());
    assert_eq!(
        zones(runner, [spell, archmage]),
        [Zone::Graveyard, Zone::Battlefield]
    );
    let stack: Vec<_> = runner.state().stack.iter().collect();
    assert!(
        matches!(
            stack.as_slice(),
            [entry] if matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        ),
        "only the copying ability is left, got {stack:?}"
    );
}

/// Answer the open copy prompt; `None` keeps the current target. The answer can
/// also create the next copy, so its events are returned.
fn answer_copy_prompt(runner: &mut GameRunner, target: Option<TargetRef>) -> Vec<GameEvent> {
    runner
        .act(GameAction::ChooseTarget { target })
        .expect("answer the copy's prompt")
        .events
}

/// CR 608.2h + CR 707.10: a countered spell is copied as it last existed, so
/// Twinning Staff's added copy is made too, and it starts from the original
/// target although the first copy's target changed.
#[test]
fn countered_helix_still_gets_both_bonus_round_copies() {
    let mut scenario = table(2, Phase::PreCombatMain);
    printed(&mut scenario, P0, "Twinning Staff", Zone::Battlefield);
    let b = bear(&mut scenario, P1);
    let archmage = printed(
        &mut scenario,
        P1,
        "Glen Elendra Archmage",
        Zone::Battlefield,
    );
    let (mut runner, helix) = after_bonus_round(scenario, "Lightning Helix");
    let [p0, p1] = lives(&runner);
    runner.cast(helix).target_player(P1).commit();
    counter_with_archmage(&mut runner, archmage, helix);

    let mut events = pass_to_copy_prompt(&mut runner);
    assert_copy_prompt_from_p1(&runner);
    events.extend(answer_copy_prompt(&mut runner, Some(TargetRef::Object(b))));
    assert_copy_prompt_from_p1(&runner);
    events.extend(answer_copy_prompt(&mut runner, None));
    events.extend(complete(&mut runner));

    assert_eq!(copy_controllers(&events), [P0; 2]);
    assert_eq!(
        zones(&runner, [helix, b, archmage]),
        [Zone::Graveyard, Zone::Graveyard, Zone::Battlefield]
    );
    assert_eq!(lives(&runner), [p0 + 6, p1 - 3]);
}

/// CR 608.2h + CR 707.10: the same for a per-opponent target.
#[test]
fn countered_judgment_still_gets_both_bonus_round_copies() {
    let mut scenario = table(2, Phase::PreCombatMain);
    printed(&mut scenario, P0, "Twinning Staff", Zone::Battlefield);
    let [a, b, b2] = [P0, P1, P1].map(|player| bear(&mut scenario, player));
    let archmage = printed(
        &mut scenario,
        P1,
        "Glen Elendra Archmage",
        Zone::Battlefield,
    );
    let (mut runner, spell) = after_bonus_round(scenario, JUDGMENT);
    cast(&mut runner, spell);
    choose_seats(&mut runner, &[(P1, Some(b))]);
    counter_with_archmage(&mut runner, archmage, spell);

    let mut events = pass_to_copy_prompt(&mut runner);
    assert_copy_prompt(&runner, P0, 0, TargetRef::Object(b), &[b2, archmage]);
    events.extend(answer_copy_prompt(&mut runner, Some(TargetRef::Object(b2))));
    assert_copy_prompt(&runner, P0, 0, TargetRef::Object(b), &[b2, archmage]);
    events.extend(answer_copy_prompt(&mut runner, None));
    events.extend(complete(&mut runner));

    assert_eq!(copy_controllers(&events), [P0; 2]);
    assert_eq!(
        zones(&runner, [spell, b, b2, a, archmage]),
        [
            Zone::Graveyard,
            Zone::Graveyard,
            Zone::Graveyard,
            Zone::Battlefield,
            Zone::Battlefield
        ]
    );
}

/// CR 702.40a + CR 608.2h: storm copies the spell for each spell cast before it,
/// even when the spell was countered before the storm ability resolved.
#[test]
fn countered_grapeshot_still_gets_every_storm_copy() {
    let mut scenario = table(2, Phase::PreCombatMain);
    fund(&mut scenario, P1);
    let earlier = [(); 2].map(|()| printed(&mut scenario, P0, "Grizzly Bears", Zone::Hand));
    let grapeshot = printed(&mut scenario, P0, "Grapeshot", Zone::Hand);
    let b = bear(&mut scenario, P1);
    let archmage = printed(
        &mut scenario,
        P1,
        "Glen Elendra Archmage",
        Zone::Battlefield,
    );
    let mut runner = scenario.build();
    let [p0, p1] = lives(&runner);
    for spell in earlier {
        cast(&mut runner, spell);
        complete(&mut runner);
    }
    assert_eq!(zones(&runner, earlier), [Zone::Battlefield; 2]);
    runner.cast(grapeshot).target_player(P1).commit();
    counter_with_archmage(&mut runner, archmage, grapeshot);

    let mut events = pass_to_copy_prompt(&mut runner);
    assert_copy_prompt_from_p1(&runner);
    events.extend(answer_copy_prompt(&mut runner, Some(TargetRef::Object(b))));
    assert_copy_prompt_from_p1(&runner);
    events.extend(answer_copy_prompt(&mut runner, None));
    events.extend(complete(&mut runner));

    assert_eq!(copy_controllers(&events), [P0; 2]);
    assert_eq!(
        zones(&runner, [grapeshot, b]),
        [Zone::Graveyard, Zone::Battlefield]
    );
    assert_eq!(runner.state().objects[&b].damage_marked(Reader::Outside), 1);
    assert_eq!(lives(&runner), [p0, p1 - 1]);
}
