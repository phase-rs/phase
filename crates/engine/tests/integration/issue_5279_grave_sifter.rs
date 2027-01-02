//! Issue #5279: Grave Sifter (Discord report title "Grace Sifter") — each player
//! chooses a creature type and returns any number of matching cards from their
//! graveyard to their hand.

use crate::support::shared_card_db;
use engine::ai_support::legal_actions;
use engine::game::engine::apply;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::turn_control::authorized_submitter;
use engine::game::visibility::{filter_events_for_viewer, filter_state_for_viewer};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    ChoiceType, ChosenCreatureTypeBy, ControllerRef, Effect, FilterProp, PlayerFilter,
    TargetChoiceTiming, TargetFilter,
};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastPaymentMode, NamedChoicePurpose, PersistedGameState, PersistedRestoreFinalization,
    WaitingFor, ZoneOpponentChooserPurpose,
};
use engine::types::identifiers::ObjectId;
use engine::types::log::{GameLogEntry, LogSegment, LogVisibility};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::json;

const GRAVE_SIFTER_ORACLE: &str =
    "When this creature enters, each player chooses a creature type and returns any number of cards of that type from their graveyard to their hand.";

fn parsed_grave_sifter() -> engine::parser::oracle::ParsedAbilities {
    parse_oracle_text(
        GRAVE_SIFTER_ORACLE,
        "Grave Sifter",
        &[],
        &["Creature".to_string()],
        &["Elemental".to_string(), "Beast".to_string()],
    )
}

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

fn add_grave_sifter(scenario: &mut GameScenario, caster: PlayerId) -> ObjectId {
    scenario.at_phase(Phase::PreCombatMain);

    let grave_sifter = scenario.add_real_card(
        caster,
        "Grave Sifter",
        Zone::Hand,
        shared_card_db().unwrap(),
    );

    scenario.with_mana_pool(
        caster,
        (0..6)
            .map(|_| ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]))
            .collect(),
    );
    grave_sifter
}

fn build(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types =
        ["Bear", "Giant", "Elf", "Elemental", "Beast", "Shapeshifter"]
            .into_iter()
            .map(str::to_owned)
            .collect();
    runner
}

fn enter_sifter(runner: &mut GameRunner, sifter: ObjectId) {
    runner.cast(sifter).commit();
    for _ in 0..4 {
        if runner.state().objects[&sifter].zone != Zone::Stack {
            break;
        }
        runner.pass_holding_team().unwrap();
    }
    assert_eq!(runner.state().objects[&sifter].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().stack.back().map(|entry| entry.source_id),
        Some(sifter)
    );
}

fn cast_sifter(runner: &mut GameRunner, sifter: ObjectId) {
    enter_sifter(runner, sifter);
    runner.resolve_top();
}

fn choose_type(runner: &mut GameRunner, seat: PlayerId, answer: &str) -> Vec<GameLogEntry> {
    let prompt = &runner.state().waiting_for;
    assert!(
        matches!(prompt, WaitingFor::NamedChoice {player, options, choice_type: ChoiceType::CreatureType { .. }, ..}
        if *player == seat && options.iter().any(|option| option == answer)),
        "expected type choice {answer} for {seat:?}, got {prompt:?}"
    );
    runner
        .act(GameAction::ChooseOption {
            choice: answer.into(),
        })
        .unwrap()
        .log_entries
}

fn assert_announced(entries: &[GameLogEntry], seat: PlayerId, answer: &str) {
    assert!(entries.iter().any(|entry| {
        entry.presentation.visibility == LogVisibility::Public
            && matches!(
                entry.segments.as_slice(),
                [LogSegment::PlayerName { player_id, .. }, LogSegment::Text(label), LogSegment::Text(value)]
                    if *player_id == seat && label == " chooses the creature type " && value == answer
            )
    }), "expected public announcement of {seat:?} choosing {answer}, got {entries:?}");
}

fn assert_pool(runner: &GameRunner, seat: PlayerId, pool: &[ObjectId]) {
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        count,
        up_to,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected a public graveyard pick, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, seat);
    assert_eq!(cards.len(), pool.len());
    assert!(pool.iter().all(|card| cards.contains(card)));
    assert_eq!((*count, *up_to), (pool.len(), true));
}

fn select(runner: &mut GameRunner, cards: &[ObjectId]) -> Vec<GameEvent> {
    runner
        .act(GameAction::SelectCards {
            cards: cards.to_vec(),
        })
        .unwrap()
        .events
}

fn assert_settled(runner: &GameRunner) {
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().resolution_stack.is_empty());
}

#[test]
fn grave_sifter_etb_parses_choose_creature_type_per_player() {
    let parsed = parsed_grave_sifter();
    let trigger = parsed.triggers.first().expect("ETB trigger");
    let execute = trigger.execute.as_ref().expect("execute");
    assert!(
        matches!(
            execute.effect.as_ref(),
            Effect::Choose {
                choice_type,
                persist: true,
                ..
            } if matches!(choice_type, ChoiceType::CreatureType { .. })
        ),
        "top effect must be persisting CreatureType Choose, got {:?}",
        execute.effect
    );
    assert_eq!(
        execute.player_scope,
        Some(PlayerFilter::All),
        "each player chooses must set player_scope: All"
    );
    let sub = execute.sub_ability.as_ref().expect("return sub");
    assert_eq!(sub.player_scope, Some(PlayerFilter::All));
    assert_eq!(sub.target_choice_timing, TargetChoiceTiming::Resolution);
    assert!(sub.multi_target.is_none());
    if let Effect::ChangeZone {
        target,
        origin,
        destination: Zone::Hand,
        up_to,
        ..
    } = sub.effect.as_ref()
    {
        assert_eq!(
            *origin,
            Some(Zone::Graveyard),
            "graveyard return must set origin"
        );
        assert!(*up_to, "any number of cards must set up_to on ChangeZone");
        if let TargetFilter::Typed(tf) = target {
            assert!(
                tf.properties.iter().any(|p| matches!(
                    p,
                    FilterProp::IsChosenCreatureType {
                        chosen_by: ChosenCreatureTypeBy::Source
                    }
                )),
                "creature-type choice must filter with IsChosenCreatureType, got {:?}",
                tf.properties
            );
            assert!(tf.properties.contains(&FilterProp::Owned {
                controller: ControllerRef::ScopedPlayer,
            }));
        } else {
            panic!("expected Typed target on graveyard return, got {target:?}");
        }
    } else {
        panic!(
            "sub must return graveyard cards to hand, got {:?}",
            sub.effect
        );
    }
}

#[test]
fn grave_sifter_etb_prompts_creature_type_choice() {
    let mut scenario = GameScenario::new();
    let sifter = add_grave_sifter(&mut scenario, P0);
    let mut runner = build(scenario);
    cast_sifter(&mut runner, sifter);

    match &runner.state().waiting_for {
        WaitingFor::NamedChoice {
            player,
            choice_type,
            options,
            ..
        } => {
            assert_eq!(
                *player, P0,
                "APNAP: active player chooses creature type first"
            );
            assert!(
                matches!(choice_type, ChoiceType::CreatureType { .. }),
                "prompt must be creature type choice, got {choice_type:?}"
            );
            assert!(
                options.iter().any(|o| o.eq_ignore_ascii_case("Bear")),
                "Bear must be a legal creature type option: {options:?}"
            );
        }
        other => {
            panic!("Grave Sifter ETB must surface NamedChoice for creature type, got {other:?}")
        }
    }
}

#[test]
fn grave_sifter_each_player_creature_type_return_from_graveyard() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    let sifter = add_grave_sifter(&mut scenario, P0);
    let db = shared_card_db().unwrap();
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);
    // CR 205.3m + CR 702.73a: Crib Swap is a Kindred instant with changeling.
    let crib_swap = scenario.add_real_card(P0, "Crib Swap", Zone::Graveyard, db);
    let giant = scenario.add_real_card(P1, "Hill Giant", Zone::Graveyard, db);
    let other_bear = scenario.add_real_card(P1, "Grizzly Bears", Zone::Graveyard, db);
    let elf = scenario.add_real_card(P2, "Llanowar Elves", Zone::Graveyard, db);
    let mut runner = build(scenario);

    cast_sifter(&mut runner, sifter);
    choose_type(&mut runner, P0, "Bear");
    choose_type(&mut runner, P1, "Giant");
    choose_type(&mut runner, P2, "Elf");

    // CR 101.4 + CR 101.4b: Finish both choice rounds before returning any card.
    assert_pool(&runner, P0, &[bears, crib_swap]);
    assert!(select(&mut runner, &[bears, crib_swap])
        .iter()
        .all(|event| !matches!(event, GameEvent::ZoneChanged { .. })));
    assert_pool(&runner, P1, &[giant]);
    for (viewer, can_choose) in [(P0, false), (P1, true)] {
        let view = filter_state_for_viewer(runner.state(), viewer);
        let WaitingFor::ChooseFromZoneChoice {
            prior_choices,
            cards,
            ..
        } = &view.waiting_for
        else {
            panic!("expected projected card choice");
        };
        assert_eq!(cards.contains(&giant), can_choose);
        let rows = json!(prior_choices);
        assert_eq!(rows[0]["player"], json!(P0));
        assert_eq!(rows[0]["chosen"]["id"], json!(bears));
        assert_eq!(rows[0]["additional_cards"][0]["id"], json!(crib_swap));
        assert!(view.resolution_stack.is_empty());
    }
    assert!(select(&mut runner, &[giant])
        .iter()
        .all(|event| !matches!(event, GameEvent::ZoneChanged { .. })));
    assert_pool(&runner, P2, &[elf]);
    let picked = [bears, crib_swap, giant];
    for id in picked {
        assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
    }

    let next_group = runner.state().next_logical_zone_change_group_id;
    let events = select(&mut runner, &[]);
    assert_eq!(
        runner.state().next_logical_zone_change_group_id,
        next_group + 1
    );
    let mut moved = Vec::new();
    for event in events {
        if let GameEvent::ZoneChanged {
            object_id,
            from: Some(Zone::Graveyard),
            to: Zone::Hand,
            ..
        } = event
        {
            moved.push(object_id);
        }
    }
    assert_eq!(moved.len(), picked.len());
    for id in picked {
        assert!(moved.contains(&id));
        assert_eq!(runner.state().objects[&id].zone, Zone::Hand);
    }
    for (seat, expected) in [
        (P0, &[bears, crib_swap][..]),
        (P1, &[giant][..]),
        (P2, &[][..]),
    ] {
        let hand = &runner.state().players[usize::from(seat.0)].hand;
        assert_eq!(hand.len(), expected.len());
        assert!(expected.iter().all(|id| hand.contains(id)));
    }
    for id in [other_bear, elf] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
    }
    assert_settled(&runner);
}

#[test]
fn grave_sifter_offers_empty_and_all_seven_cards_within_candidate_cap() {
    let mut scenario = GameScenario::new();
    let sifter = add_grave_sifter(&mut scenario, P0);
    let db = shared_card_db().unwrap();
    let elves: Vec<_> = (0..7)
        .map(|_| scenario.add_real_card(P0, "Llanowar Elves", Zone::Graveyard, db))
        .collect();
    let mut runner = build(scenario);
    cast_sifter(&mut runner, sifter);
    choose_type(&mut runner, P0, "Elf");
    choose_type(&mut runner, P1, "Giant");
    assert_pool(&runner, P0, &elves);

    let actions = legal_actions(runner.state());
    assert!(actions.len() <= 64);
    for (index, action) in actions.iter().enumerate() {
        assert!(
            !actions[..index].contains(action),
            "duplicate action: {action:?}"
        );
    }
    assert!(actions
        .iter()
        .any(|action| matches!(action, GameAction::SelectCards { cards } if cards.is_empty())));
    let all = actions
        .iter()
        .find_map(|action| match action {
            GameAction::SelectCards { cards }
                if cards.len() == elves.len() && elves.iter().all(|id| cards.contains(id)) =>
            {
                Some(cards.clone())
            }
            _ => None,
        })
        .expect("the complete selection must be offered");
    select(&mut runner, &all);
    for id in elves {
        assert_eq!(runner.state().objects[&id].zone, Zone::Hand);
    }
    assert_settled(&runner);
}

#[test]
fn grave_sifter_allows_two_when_only_the_last_seat_has_a_pool() {
    let mut scenario = GameScenario::new();
    let sifter = add_grave_sifter(&mut scenario, P0);
    let db = shared_card_db().unwrap();
    let giants = ["Hill Giant", "Lowland Giant"]
        .map(|name| scenario.add_real_card(P1, name, Zone::Graveyard, db));
    let mut runner = build(scenario);
    cast_sifter(&mut runner, sifter);
    choose_type(&mut runner, P0, "Bear");
    choose_type(&mut runner, P1, "Giant");
    assert_pool(&runner, P1, &giants);
    let actions = legal_actions(runner.state());
    select(&mut runner, &giants);
    assert!(actions.iter().any(|action| matches!(
        action, GameAction::SelectCards { cards } if cards.len() == giants.len() && giants.iter().all(|id| cards.contains(id))
    )));
    for id in giants {
        assert_eq!(runner.state().objects[&id].zone, Zone::Hand);
    }
    assert_settled(&runner);
}

#[test]
fn grave_sifter_first_picker_sees_the_last_type_answer() {
    let mut scenario = GameScenario::new();
    let sifter = add_grave_sifter(&mut scenario, P1);
    let bear = scenario.add_real_card(
        P1,
        "Grizzly Bears",
        Zone::Graveyard,
        shared_card_db().unwrap(),
    );
    let mut runner = build(scenario);
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    cast_sifter(&mut runner, sifter);
    choose_type(&mut runner, P1, "Bear");
    choose_type(&mut runner, P0, "Giant");

    // CR 101.4b + CR 608.2e: the first picker knows the last type answer.
    let view = filter_state_for_viewer(runner.state(), P1);
    assert!(
        matches!(&view.waiting_for, WaitingFor::ChooseFromZoneChoice {
        player: P1, cards, ..
    } if cards == &[bear])
    );
    assert_eq!(
        json!(view.waiting_for)["data"]["prior_quality_choices"],
        json!([(P1, "Bear"), (P0, "Giant")])
    );
    assert!(view.resolution_stack.is_empty());
    select(&mut runner, &[bear]);
    assert_eq!(runner.state().objects[&bear].zone, Zone::Hand);
    assert_settled(&runner);
}

fn restore(runner: &GameRunner) -> GameRunner {
    let saved = serde_json::to_vec(&PersistedGameState::capture(runner.state().clone())).unwrap();
    let restored = serde_json::from_slice::<PersistedGameState>(&saved)
        .unwrap()
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .unwrap()
        .finalize_after_rehydration(|_| Ok(()))
        .unwrap();
    assert_eq!(restored.waiting_for, runner.state().waiting_for);
    GameRunner::from_state(restored)
}

#[test]
fn grave_sifter_orders_each_shared_turn_team_in_each_round() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    let sifter = add_grave_sifter(&mut scenario, P0);
    let db = shared_card_db().unwrap();
    let seats = [P0, P1, P2, P3];
    let types = ["Giant", "Elf", "Giant", "Giant"];
    let names = ["Hill Giant", "Lowland Giant"];
    let pools = seats.map(|seat| {
        let names = if seat == P1 {
            ["Llanowar Elves", "Llanowar Elves"]
        } else {
            names
        };
        names.map(|name| scenario.add_real_card(seat, name, Zone::Graveyard, db))
    });
    let mut runner = build(scenario);
    cast_sifter(&mut runner, sifter);
    let mut announcements = Vec::new();
    // CR 805.6: the team elects a separate order for each choice round.
    for (representative, second) in [(P0, P1), (P2, P3)] {
        let view = filter_state_for_viewer(runner.state(), representative);
        assert!(
            matches!(&view.waiting_for, WaitingFor::NamedChoice {
            purpose: Some(NamedChoicePurpose::PerPlayerChoiceOrder), player, options, ..
        } if *player == representative && options.contains(&second.0.to_string())),
            "expected a type-order election, got {:?}",
            view.waiting_for
        );
        if representative == P2 {
            assert_announced(&announcements, P1, "Elf");
            assert_announced(&announcements, P0, "Giant");
        }
        runner
            .act(GameAction::ChooseOption {
                choice: second.0.to_string(),
            })
            .unwrap();
        for seat in [second, representative] {
            announcements.extend(choose_type(&mut runner, seat, types[usize::from(seat.0)]));
        }
    }
    for (representative, second, first_pick) in [(P0, P1, P0), (P2, P3, P3)] {
        let view = filter_state_for_viewer(runner.state(), representative);
        let WaitingFor::ChooseFromZoneOpponentChooser {
            player,
            candidates,
            purpose: ZoneOpponentChooserPurpose::PerPlayerChoiceOrder,
            ..
        } = &view.waiting_for
        else {
            panic!("expected a pick-order election, got {:?}", view.waiting_for);
        };
        assert_eq!(*player, representative);
        assert_eq!(candidates, &[representative, second]);
        let prompt = json!(view.waiting_for);
        assert_eq!(
            prompt["data"]["prior_quality_choices"],
            json!([(P1, "Elf"), (P0, "Giant"), (P3, "Giant"), (P2, "Giant")])
        );
        assert!(!prompt.to_string().contains("graveyard_return_types"));
        assert!(prompt["data"]["ability"]["target_incarnations"].is_null());
        if representative == P2 {
            assert_eq!(
                prompt["data"]["prior_choices"][0]["additional_cards"][0]["id"],
                json!(pools[0][1])
            );
            assert_eq!(
                prompt["data"]["prior_choices"][1],
                json!({"player": P1, "chosen": null})
            );
        }
        assert!(view.resolution_stack.is_empty());
        runner
            .act(GameAction::ChooseZoneOpponentChooser {
                opponent: first_pick,
            })
            .unwrap();
        assert_pool(&runner, first_pick, &pools[usize::from(first_pick.0)]);
        select(&mut runner, &pools[usize::from(first_pick.0)]);
        let next = if first_pick == representative {
            second
        } else {
            representative
        };
        assert_pool(&runner, next, &pools[usize::from(next.0)]);
        if next == P1 {
            select(&mut runner, &[]);
        }
    }

    // CR 101.4b: later pickers see each exact answer, including a decline.
    let view = filter_state_for_viewer(runner.state(), P2);
    assert_eq!(
        json!(view.waiting_for)["data"]["prior_choices"],
        json!([
            {"player": P0, "chosen": {"id": pools[0][0], "public_name": names[0]},
             "additional_cards": [{"id": pools[0][1], "public_name": names[1]}]},
            {"player": P1, "chosen": null},
            {"player": P3, "chosen": {"id": pools[3][0], "public_name": names[0]},
             "additional_cards": [{"id": pools[3][1], "public_name": names[1]}]},
        ])
    );
    // CR 101.4 + CR 608.2e: all cards stay put until the final answer.
    for (seat, pool) in seats.into_iter().zip(pools) {
        assert!(runner.state().players[usize::from(seat.0)].hand.is_empty());
        for id in pool {
            assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
        }
    }
    let next_group = runner.state().next_logical_zone_change_group_id;
    let events = select(&mut runner, &pools[2][..1]);
    assert_eq!(
        runner.state().next_logical_zone_change_group_id,
        next_group + 1
    );
    let moved: Vec<_> = events
        .into_iter()
        .filter_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Graveyard),
                to: Zone::Hand,
                ..
            } => Some(object_id),
            _ => None,
        })
        .collect();
    assert_eq!(moved.len(), 5);
    // CR 400.3: each return goes to the card's owner's hand.
    for (seat, pool, count) in [
        (P0, pools[0], 2),
        (P1, pools[1], 0),
        (P2, pools[2], 1),
        (P3, pools[3], 2),
    ] {
        let hand = &runner.state().players[usize::from(seat.0)].hand;
        assert_eq!(hand.len(), count);
        for id in &pool[..count] {
            assert!(moved.contains(id));
            assert!(hand.contains(id));
            assert_eq!(runner.state().objects[id].zone, Zone::Hand);
        }
        for id in &pool[count..] {
            assert_eq!(runner.state().objects[id].zone, Zone::Graveyard);
        }
    }
    assert_settled(&runner);
}

#[test]
fn grave_sifter_copy_and_original_restore_their_own_choices_after_source_leaves() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    let db = shared_card_db().unwrap();
    let sifter = add_grave_sifter(&mut scenario, P1);
    scenario.add_real_card(P1, "Vedalken Orrery", Zone::Battlefield, db);
    let resonator = scenario.add_real_card(P1, "Strionic Resonator", Zone::Battlefield, db);
    let removal = scenario.add_real_card(P0, "Swords to Plowshares", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::White, ObjectId(0), false, vec![])],
    );
    scenario.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]); 8],
    );
    let bears = ["Grizzly Bears", "Runeclaw Bear"]
        .map(|name| scenario.add_real_card(P0, name, Zone::Graveyard, db));
    let remaining =
        [P0, P1, P2].map(|seat| scenario.add_real_card(seat, "Hill Giant", Zone::Graveyard, db));
    let mut runner = build(scenario);

    runner.act(GameAction::PassPriority).unwrap();
    enter_sifter(&mut runner, sifter);
    let original = runner.state().stack.back().expect("Grave Sifter ETB").id;
    assert_eq!(runner.state().active_player, P0);
    runner.cast(removal).target_object(sifter).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&sifter].zone, Zone::Exile);
    assert_eq!(runner.state().stack.back().unwrap().id, original);
    runner.act(GameAction::PassPriority).unwrap();
    runner
        .act(GameAction::ActivateAbility {
            source_id: resonator,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert_eq!(runner.state().stack.len(), 2);
    runner.advance_until_stack_empty();

    // CR 707.10: the copied ETB has its own resolution choices.
    choose_type(&mut runner, P0, "Bear");
    choose_type(&mut runner, P1, "Giant");
    let mut runner = restore(&runner);
    choose_type(&mut runner, P2, "Elf");
    assert_pool(&runner, P0, &bears);
    select(&mut runner, &bears);
    let mut runner = restore(&runner);
    assert_pool(&runner, P1, &[remaining[1]]);
    let prompt = json!(runner.state().waiting_for);
    assert_eq!(
        prompt["data"]["prior_choices"][0]["additional_cards"][0]["id"],
        json!(bears[1])
    );
    select(&mut runner, &[]);
    assert_eq!(runner.state().stack.back().unwrap().id, original);
    runner.resolve_top();

    for seat in [P0, P1, P2] {
        choose_type(&mut runner, seat, "Giant");
    }
    for (seat, id) in [P0, P1, P2].into_iter().zip(remaining) {
        assert_pool(&runner, seat, &[id]);
        select(&mut runner, &[id]);
    }
    for id in bears.into_iter().chain(remaining) {
        assert_eq!(runner.state().objects[&id].zone, Zone::Hand);
    }
    assert_settled(&runner);
}

#[test]
fn grave_sifter_substitutes_for_a_type_and_prunes_departed_picks() {
    let mut scenario = GameScenario::new_n_player(4, 42);
    let sifter = add_grave_sifter(&mut scenario, P0);
    let db = shared_card_db().unwrap();
    let bears = [P0, P1, P2, P3]
        .map(|seat| scenario.add_real_card(seat, "Grizzly Bears", Zone::Graveyard, db));
    let mut runner = build(scenario);
    cast_sifter(&mut runner, sifter);
    choose_type(&mut runner, P0, "Bear");
    apply(
        runner.state_mut(),
        P1,
        GameAction::Concede { player_id: P1 },
    )
    .unwrap();
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::NamedChoice {
            player: P0,
            persist_player: Some(P1),
            substituted_quality: Some(_),
            ..
        }
    ));
    runner
        .act(GameAction::ChooseOption {
            choice: P2.0.to_string(),
        })
        .unwrap();
    choose_type(&mut runner, P2, "Giant");
    choose_type(&mut runner, P2, "Bear");
    choose_type(&mut runner, P3, "Bear");

    assert_pool(&runner, P0, &[bears[0]]);
    select(&mut runner, &[bears[0]]);
    assert_pool(&runner, P2, &[bears[2]]);
    apply(
        runner.state_mut(),
        P0,
        GameAction::Concede { player_id: P0 },
    )
    .unwrap();
    assert_pool(&runner, P2, &[bears[2]]);
    assert_eq!(runner.state().objects[&bears[0]].zone, Zone::Exile);
    assert!(runner
        .act(GameAction::SelectCards {
            cards: vec![bears[0]]
        })
        .is_err());
    let WaitingFor::ChooseFromZoneChoice { prior_choices, .. } = &runner.state().waiting_for else {
        panic!("the surviving seat still owes its own pick");
    };
    assert_eq!(json!(prior_choices)[0]["chosen"]["id"], json!(bears[0]));
    select(&mut runner, &[bears[2]]);
    assert_pool(&runner, P3, &[bears[3]]);
    select(&mut runner, &[]);
    assert_eq!(runner.state().objects[&bears[0]].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&bears[2]].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&bears[3]].zone, Zone::Graveyard);
    assert_settled(&runner);
}

#[test]
fn grave_sifter_choice_returns_to_the_seat_when_its_decision_controller_leaves() {
    for during_card_pick in [false, true] {
        let db = shared_card_db().unwrap();
        let mut scenario = GameScenario::new_n_player(3, 42);
        let sifter = add_grave_sifter(&mut scenario, P0);
        let mindslaver = scenario.add_real_card(P1, "Mindslaver", Zone::Battlefield, db);
        scenario.with_mana_pool(
            P1,
            vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); 4],
        );
        for seat in [P0, P1, P2] {
            scenario.with_library_top(seat, &["Forest", "Forest"]);
        }
        let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);
        let mut runner = build(scenario);
        runner.act(GameAction::PassPriority).unwrap();
        runner
            .activate(mindslaver, 0)
            .target_player(P0)
            .pay_with(&[mindslaver])
            .resolve();
        for _ in 0..120 {
            let state = runner.state();
            if state.turn_decision_controller == Some(P1) && state.phase == Phase::PreCombatMain {
                break;
            }
            match state.waiting_for {
                WaitingFor::Priority { .. } => {
                    runner.act(GameAction::PassPriority).unwrap();
                }
                WaitingFor::DeclareAttackers { .. } => {
                    runner.declare_attackers(&[]).unwrap();
                }
                WaitingFor::DeclareBlockers { .. } => {
                    runner
                        .act(GameAction::DeclareBlockers {
                            assignments: vec![],
                        })
                        .unwrap();
                }
                ref prompt => {
                    panic!("unexpected prompt on the way to the controlled turn: {prompt:?}")
                }
            }
        }
        assert_eq!(runner.state().active_player, P0);
        assert_eq!(runner.state().phase, Phase::PreCombatMain);
        assert_eq!(runner.state().turn_decision_controller, Some(P1));
        for _ in 0..6 {
            runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
                ManaType::Green,
                ObjectId(0),
                false,
                vec![],
            ));
        }
        cast_sifter(&mut runner, sifter);
        if during_card_pick {
            for seat in [P0, P1, P2] {
                choose_type(&mut runner, seat, "Bear");
            }
            assert_pool(&runner, P0, &[bear]);
        }
        assert_eq!(authorized_submitter(runner.state()), Some(P1));
        apply(
            runner.state_mut(),
            P1,
            GameAction::Concede { player_id: P1 },
        )
        .unwrap();
        assert_eq!(authorized_submitter(runner.state()), Some(P0));
        if !during_card_pick {
            choose_type(&mut runner, P0, "Bear");
            runner
                .act(GameAction::ChooseOption {
                    choice: P2.0.to_string(),
                })
                .unwrap();
            choose_type(&mut runner, P2, "Giant");
            choose_type(&mut runner, P2, "Elf");
            assert_pool(&runner, P0, &[bear]);
        }
        select(&mut runner, &[bear]);
        assert_eq!(runner.state().objects[&bear].zone, Zone::Hand);
        assert_settled(&runner);
    }
}

#[test]
fn simultaneous_discard_keeps_an_earlier_seats_pick_private() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let db = shared_card_db().unwrap();
    let liliana = scenario.add_real_card(P0, "Liliana of the Veil", Zone::Battlefield, db);
    let hands = [P0, P1].map(|seat| {
        ["Island", "Forest"].map(|name| scenario.add_real_card(seat, name, Zone::Hand, db))
    });
    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: liliana,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    runner.resolve_top();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DiscardChoice { player: P0, .. }
    ));

    // CR 101.4a–b + CR 400.2: P1 sees the same view for either hidden pick.
    let views = [0, 1].map(|pick| {
        let mut branch = GameRunner::from_state(runner.state().clone());
        let result = branch
            .act(GameAction::SelectCards {
                cards: vec![hands[0][pick]],
            })
            .unwrap();
        let view = filter_state_for_viewer(branch.state(), P1);
        assert!(
            matches!(&view.waiting_for, WaitingFor::DiscardChoice { player: P1, cards, .. }
            if cards.len() == hands[1].len() && hands[1].iter().all(|id| cards.contains(id)))
        );
        let visible_events = filter_events_for_viewer(&result.events, branch.state(), P1);
        for id in hands[0] {
            assert_eq!(branch.state().objects[&id].zone, Zone::Hand);
        }

        select(&mut branch, &[hands[1][0]]);
        for [discarded, kept] in [[hands[0][pick], hands[0][1 - pick]], hands[1]] {
            assert_eq!(branch.state().objects[&discarded].zone, Zone::Graveyard);
            assert_eq!(branch.state().objects[&kept].zone, Zone::Hand);
        }
        assert_settled(&branch);
        let public_log: Vec<_> = result
            .log_entries
            .into_iter()
            .filter(|entry| entry.presentation.visibility == LogVisibility::Public)
            .collect();
        (
            view.waiting_for.clone(),
            json!(view),
            visible_events,
            public_log,
        )
    });
    assert_eq!(views[0], views[1]);
}
