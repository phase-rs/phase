//! Creation-bound exile populations across Lae'zel's Acrobatics' die-result table.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, ResolvedAbility, TargetFilter, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameRng, WaitingFor};
use engine::types::identifiers::{ObjectId, TrackedSetId};
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// Verbatim Oracle text, including the printed em-dash result rows.
const LAEZELS_ACROBATICS: &str = "Exile all nontoken creatures you control, then roll a d20.\n1\u{2014}9 | Return those cards to the battlefield under their owner's control at the beginning of the next end step.\n10\u{2014}20 | Return those cards to the battlefield under their owner's control, then exile them again. Return those cards to the battlefield under their owner's control at the beginning of the next end step.";

const FIRST: &str = "Tracked Alpha";
const SECOND: &str = "Tracked Beta";

struct Cast {
    runner: GameRunner,
    events: Vec<GameEvent>,
    members: Vec<ObjectId>,
    bystander: ObjectId,
    foreign: ObjectId,
}

const BARBARIAN_CLASS_ORACLE: &str = "(Gain the next level as a sorcery to add its ability.)\nIf you would roll one or more dice, instead roll that many dice plus one and ignore the lowest roll.\n{1}{R}: Level 2\nWhenever you roll one or more dice, target creature you control gets +2/+0 and gains menace until end of turn.\n{2}{R}: Level 3\nCreatures you control have haste.";

fn cast(seed: u64, creatures: bool, replacements: usize) -> Cast {
    cast_text(LAEZELS_ACROBATICS, seed, creatures, replacements)
}

fn cast_text(text: &str, seed: u64, creatures: bool, replacements: usize) -> Cast {
    cast_in(GameScenario::new(), text, seed, creatures, replacements)
}

fn cast_in(
    mut scenario: GameScenario,
    text: &str,
    seed: u64,
    creatures: bool,
    replacements: usize,
) -> Cast {
    scenario.at_phase(Phase::PreCombatMain);
    let mut members = Vec::new();
    if creatures {
        members.push(scenario.add_creature(P0, FIRST, 2, 2).id());
        members.push(scenario.add_creature(P0, SECOND, 3, 3).id());
    }
    let bystander = scenario.add_creature(P1, "Opposing bystander", 1, 1).id();
    let foreign = scenario
        .add_creature_to_library_top(P0, "Unrelated card", 1, 1)
        .id();
    for _ in 0..replacements {
        scenario
            .add_creature(P0, "Barbarian Class", 0, 0)
            .as_enchantment()
            .with_subtypes(vec!["Class"])
            .from_oracle_text(BARBARIAN_CLASS_ORACLE);
    }
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Lae'zel's Acrobatics", false, text)
        .id();
    let mut runner = scenario.build();
    if creatures {
        runner
            .state_mut()
            .objects
            .get_mut(&members[1])
            .unwrap()
            .owner = P1;
    } else {
        publish_foreign(&mut runner, foreign);
    }
    let mut committed = runner.cast(spell).commit();
    let state = committed.state_mut();
    state.rng_seed = seed;
    state.rng_word_pos = 0;
    state.rng = GameRng::seed_from_u64(seed);
    let mut events = Vec::new();
    for _ in 0..4 {
        if runner.state().stack.is_empty()
            || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        events.extend(runner.pass_holding_team().unwrap());
    }
    Cast {
        runner,
        events,
        members,
        bystander,
        foreign,
    }
}

fn publish_foreign(runner: &mut GameRunner, foreign: ObjectId) -> TrackedSetId {
    let reveal = ResolvedAbility::new(
        Effect::RevealTop {
            count: 1,
            player: TargetFilter::Any,
        },
        vec![TargetRef::Player(P0)],
        foreign,
        P0,
    );
    engine::game::effects::reveal_top::resolve(runner.state_mut(), &reveal, &mut vec![]).unwrap();
    let set = runner.state().chain_tracked_set_id.unwrap();
    assert_eq!(runner.state().tracked_object_sets[&set], vec![foreign]);
    engine::game::zones::move_to_zone(runner.state_mut(), foreign, Zone::Exile, &mut vec![]);
    set
}

fn installed(runner: &GameRunner) -> TrackedSetId {
    let [delayed] = runner.state().delayed_triggers.as_slice() else {
        panic!("expected one installed delayed return")
    };
    let Effect::ChangeZoneAll {
        target: TargetFilter::TrackedSet { id },
        destination: Zone::Battlefield,
        ..
    } = &delayed.ability.effect
    else {
        panic!(
            "expected a bound whole-set return, got {:?}",
            delayed.ability.effect
        )
    };
    assert_ne!(id.0, 0);
    *id
}

fn fire(runner: &mut GameRunner) {
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(runner.state().stack.len(), 1);
    runner.advance_until_stack_empty();
    assert!(runner.state().delayed_triggers.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn check_initial_exile(cast: &Cast, face: u8) {
    let roll = cast.events.iter().position(|e| matches!(e, GameEvent::DieRolled { sides: 20, result: Some(value), ..} if *value == face)).unwrap();
    for member in &cast.members {
        assert!(cast.events[..roll].iter().any(|e| matches!(e, GameEvent::ZoneChanged { object_id, from: Some(Zone::Battlefield), to: Zone::Exile, .. } if object_id == member)));
        assert_eq!(cast.runner.state().objects[member].zone, Zone::Exile);
    }
    assert_eq!(
        cast.runner.state().objects[&cast.bystander].zone,
        Zone::Battlefield
    );
}

#[test]
fn low_result_returns_both_exiled_incarnations_under_their_owners_control() {
    let mut cast = cast(6, true, 0);
    check_initial_exile(&cast, 1);
    let chosen = installed(&cast.runner);
    assert_eq!(
        cast.runner.state().tracked_object_sets[&chosen],
        cast.members
    );
    let incarnations: Vec<_> = cast
        .members
        .iter()
        .map(|id| cast.runner.state().objects[id].incarnation)
        .collect();
    assert_ne!(publish_foreign(&mut cast.runner, cast.foreign), chosen);
    fire(&mut cast.runner);
    for (id, incarnation) in cast.members.iter().zip(incarnations) {
        let object = &cast.runner.state().objects[id];
        assert_eq!(object.zone, Zone::Battlefield);
        assert_eq!(object.controller, object.owner);
        assert!(object.incarnation > incarnation);
    }
    assert_eq!(cast.runner.state().objects[&cast.foreign].zone, Zone::Exile);
}

#[test]
fn low_result_keeps_an_empty_publication() {
    let mut cast = cast(6, false, 0);
    check_initial_exile(&cast, 1);
    let id = installed(&cast.runner);
    assert!(cast.runner.state().tracked_object_sets[&id].is_empty());
    assert!(cast
        .runner
        .state()
        .tracked_object_sets
        .iter()
        .any(|(other, members)| *other != id && members == &[cast.foreign]));
    fire(&mut cast.runner);
    assert_eq!(cast.runner.state().objects[&cast.foreign].zone, Zone::Exile);
}

#[test]
fn low_result_leaves_a_reexiled_new_object_alone() {
    let mut scenario = GameScenario::new();
    let db = crate::support::shared_card_db().expect("integration card fixture loads");
    let pull = scenario.add_real_card(P0, "Pull from Eternity", Zone::Hand, db);
    let cremate = scenario.add_real_card(P0, "Cremate", Zone::Hand, db);
    scenario.add_basic_land(P0, ManaColor::White);
    scenario.add_basic_land(P0, ManaColor::Black);
    let mut cast = cast_in(scenario, LAEZELS_ACROBATICS, 6, true, 0);
    check_initial_exile(&cast, 1);
    let id = cast.members[0];
    let before = cast.runner.state().objects[&id].incarnation;
    cast.runner
        .cast(pull)
        .target_object(id)
        .resolve()
        .assert_zone(&[id], Zone::Graveyard);
    cast.runner
        .cast(cremate)
        .target_object(id)
        .resolve()
        .assert_zone(&[id], Zone::Exile);
    assert!(cast.runner.state().objects[&id].incarnation > before);
    fire(&mut cast.runner);
    assert_eq!(cast.runner.state().objects[&id].zone, Zone::Exile);
    assert_eq!(
        cast.runner.state().objects[&cast.members[1]].zone,
        Zone::Battlefield
    );
}

#[test]
fn proposal_and_keep_choices_preserve_the_same_pre_roll_population() {
    use engine::types::game_state::RandomDraw;
    use rand::Rng;
    for (replacements, legacy) in [(1, false), (2, false), (1, true)] {
        let seed = (0..10000)
            .find(|seed| {
                let mut rng = GameRng::seed_from_u64(*seed);
                let faces: Vec<u8> = (0..=replacements)
                    .map(|_| rng.draw(RandomDraw::Outcome).random_range(1..=20))
                    .collect();
                faces[0] <= 9 && faces.iter().all(|v| *v == faces[0])
            })
            .unwrap();
        let mut cast = cast(seed, true, replacements);
        let pre = cast
            .runner
            .state()
            .tracked_object_sets
            .iter()
            .find(|(_, v)| *v == &cast.members)
            .map(|(id, _)| *id)
            .unwrap();
        assert!(cast.runner.state().delayed_triggers.is_empty());
        assert_ne!(publish_foreign(&mut cast.runner, cast.foreign), pre);
        if replacements == 2 {
            assert!(matches!(
                cast.runner.state().waiting_for,
                WaitingFor::ReplacementChoice {
                    candidate_count: 2,
                    ..
                }
            ));
            cast.runner
                .act(GameAction::ChooseReplacement { index: 0 })
                .unwrap();
        }
        let WaitingFor::DieKeepChoice {
            results,
            ignorable_indices,
            ignore_count,
            ..
        } = cast.runner.state().waiting_for.clone()
        else {
            panic!(
                "expected tied low dice, got {:?}",
                cast.runner.state().waiting_for
            )
        };
        assert_eq!(results.len(), replacements + 1);
        assert!(results.iter().all(|v| *v == results[0] && *v <= 9));
        assert_eq!(ignorable_indices, (0..results.len()).collect::<Vec<_>>());
        assert!(cast.runner.state().delayed_triggers.is_empty());
        if legacy {
            // The former serialized table persisted the printed sentinel and
            // no creation demand. Restore that representation on the parked owner.
            let mut pending = cast
                .runner
                .state_mut()
                .take_active_die_roll_frame()
                .unwrap()
                .unwrap();
            let Effect::CreateDelayedTrigger {
                effect,
                uses_tracked_set,
                ..
            } = pending.results_table[0].effect.effect.as_mut()
            else {
                panic!("low row must install its return")
            };
            let Effect::ChangeZone { target, .. } = effect.effect.as_mut() else {
                panic!("low return must name the tracked cards")
            };
            assert_eq!(target, &TargetFilter::TrackedSet { id: pre });
            *target = TargetFilter::TrackedSet {
                id: TrackedSetId(0),
            };
            *uses_tracked_set = false;
            cast.runner.state_mut().push_die_roll_frame(pending);
        }
        cast.runner
            .act(GameAction::SelectDieRolls {
                ignore_indices: ignorable_indices.into_iter().take(ignore_count).collect(),
            })
            .unwrap();
        if !legacy {
            assert_eq!(installed(&cast.runner), pre);
        }
        fire(&mut cast.runner);
        for id in cast.members {
            assert_eq!(
                cast.runner.state().objects[&id].zone,
                if legacy {
                    Zone::Exile
                } else {
                    Zone::Battlefield
                }
            );
        }
        assert_eq!(cast.runner.state().objects[&cast.foreign].zone, Zone::Exile);
    }
}

#[test]
fn a_row_local_publication_survives_a_choice_and_does_not_replace_the_next_dies_input() {
    use engine::types::game_state::RandomDraw;
    use rand::Rng;
    let seed = (0..100)
        .find(|seed| {
            let mut rng = GameRng::seed_from_u64(*seed);
            let first: u8 = rng.draw(RandomDraw::Outcome).random_range(1..=20);
            let second: u8 = rng.draw(RandomDraw::Outcome).random_range(1..=20);
            first >= 10 && second <= 9
        })
        .unwrap();
    // Synthetic: no printed card rolls two surviving d20s on Lae'zel's exile
    // table. Berserker's Frenzy rolls two but ignores the lower one. Keeping
    // both here tests whether the low row can still read the original exile
    // after the high row's choice publishes a smaller set.
    let text = LAEZELS_ACROBATICS.replace("roll a d20", "roll two d20");
    let mut cast = cast_text(&text, seed, true, 0);
    let WaitingFor::EffectZoneChoice {
        ref cards,
        count: 1,
        ..
    } = cast.runner.state().waiting_for
    else {
        panic!("first survivor must pause in the high row")
    };
    assert_eq!(cards, &cast.members);
    assert!(cast.runner.state().delayed_triggers.is_empty());
    let untouched = cast.members[0];
    let selected = cast.members[1];
    let first_exile = cast.runner.state().objects[&selected].incarnation;
    let result = cast
        .runner
        .act(GameAction::SelectCards {
            cards: vec![selected],
        })
        .unwrap();
    assert!(result.events.iter().any(|e| matches!(
        e,
        GameEvent::DieRolled {
            result: Some(1..=9),
            ..
        }
    )));
    let state = cast.runner.state();
    let [local, inherited] = state.delayed_triggers.as_slice() else {
        panic!("each survivor must install one return")
    };
    let local = local.ability.effect.zone_move_tracked_set_id().unwrap();
    let inherited = inherited.ability.effect.zone_move_tracked_set_id().unwrap();
    assert_ne!(local, inherited);
    assert_eq!(state.tracked_object_sets[&local], [selected]);
    assert_eq!(state.tracked_object_sets[&inherited], cast.members);
    let second_exile = state.objects[&selected].incarnation;
    assert!(second_exile > first_exile);
    for (set, member, arrival) in [
        (local, selected, second_exile),
        (inherited, selected, first_exile),
        (inherited, untouched, state.objects[&untouched].incarnation),
    ] {
        assert_eq!(
            state.tracked_set_member_causes[&set][&member],
            engine::types::ability::ThisWayCause::Exiled
        );
        let origin = state.tracked_set_member_origins[&set][&member];
        assert_eq!(origin.departed_from, Zone::Battlefield);
        assert_eq!(origin.departure_incarnation + 1, arrival);
    }

    cast.runner.advance_to_end_step();
    let state = cast.runner.state();
    assert_eq!(state.phase, Phase::End);
    assert!(matches!(
        state.waiting_for,
        WaitingFor::OrderTriggers { player: P0, .. }
    ));
    let pending = &state.pending_trigger_order.as_ref().unwrap().groups[0].triggers;
    let position = |set| {
        pending
            .iter()
            .position(|t| t.pending.ability.effect.zone_move_tracked_set_id() == Some(set))
            .unwrap()
    };
    let order = vec![position(local), position(inherited)];
    cast.runner
        .act(GameAction::OrderTriggers { order })
        .unwrap();
    let resolve_return = |runner: &mut GameRunner, set| {
        let top = runner.state().stack.last().unwrap().ability().unwrap();
        assert_eq!(top.effect.zone_move_tracked_set_id(), Some(set));
        runner.resolve_top();
    };
    resolve_return(&mut cast.runner, inherited);
    let state = cast.runner.state();
    assert_eq!(state.objects[&untouched].zone, Zone::Battlefield);
    let chosen = &state.objects[&selected];
    assert_eq!(
        (chosen.zone, chosen.incarnation),
        (Zone::Exile, second_exile)
    );

    resolve_return(&mut cast.runner, local);
    let chosen = &cast.runner.state().objects[&selected];
    assert_eq!((chosen.zone, chosen.controller), (Zone::Battlefield, P1));
    assert!(cast.runner.state().stack.is_empty());
}

#[test]
fn only_rows_reading_the_entering_population_request_its_publication() {
    // Synthetic: no printed card has this combination of result rows.
    // Lae'zel's Acrobatics supplies the initial exile and the inherited return.
    // Replacing one row with a fresh exile and varying the other row isolates
    // which instruction supplies each return, in either printed order.
    let first = LAEZELS_ACROBATICS.lines().next().unwrap();
    let local = "10—20 | Exile the top card of your library. Return those cards to the battlefield under their owner's control at the beginning of the next end step.";
    let no_read = "1—9 | You gain 1 life.";
    let inherited = LAEZELS_ACROBATICS.lines().nth(1).unwrap();
    for sibling in [no_read, inherited] {
        for rows in [[sibling, local], [local, sibling]] {
            let text = format!("{first}\n{}\n{}", rows[0], rows[1]);
            let cast = cast_text(&text, 15, true, 0);
            check_initial_exile(&cast, 16);
            let local = installed(&cast.runner);
            assert_eq!(
                cast.runner.state().tracked_object_sets[&local],
                [cast.foreign]
            );
            assert_eq!(
                cast.runner
                    .state()
                    .tracked_object_sets
                    .values()
                    .any(|members| *members == cast.members),
                sibling == inherited
            );
        }
    }
}

#[test]
fn a_delayed_body_in_a_die_row_publishes_only_when_it_fires() {
    use engine::types::ability::CastingPermission;

    // Synthetic: no printed die table installs Waltz of Rage's death watcher.
    // Splice it into Lae'zel's Acrobatics to check that the death, rather
    // than the roll, publishes the card that can be played.
    let first = LAEZELS_ACROBATICS.lines().next().unwrap();
    let text = format!("{first}\n1—20 | Until end of turn, whenever a creature you control dies, exile the top card of your library. You may play it until the end of your next turn.");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let outer = scenario.add_creature(P0, FIRST, 2, 2).id();
    let token = scenario.add_creature(P0, "Soldier", 1, 1).id();
    let top = scenario.add_land_to_library_top(P0, "Top land").id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Lae'zel's Acrobatics", false, &text)
        .id();
    let removal = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, "Destroy target creature.")
        .id();
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&token).unwrap().is_token = true;
    runner.cast(spell).commit();
    runner.advance_until_stack_empty();
    let state = runner.state();
    assert_eq!(state.objects[&outer].zone, Zone::Exile);
    assert_eq!(state.objects[&top].zone, Zone::Library);
    assert!(state.tracked_object_sets.is_empty());
    let [watcher] = state.delayed_triggers.as_slice() else {
        panic!("the selected row must install its death watcher")
    };
    assert!(matches!(watcher.ability.effect, Effect::ExileTop { .. }));
    assert!(matches!(
        watcher
            .ability
            .sub_ability
            .as_deref()
            .map(|sub| &sub.effect),
        Some(Effect::GrantCastingPermission {
            target: TargetFilter::TrackedSet {
                id: TrackedSetId(0)
            },
            ..
        })
    ));

    // CR 603.7a: the death after registration triggers the delayed ability.
    runner.cast(removal).target_object(token).commit();
    runner.advance_until_stack_empty();
    let state = runner.state();
    assert_eq!(state.objects[&top].zone, Zone::Exile);
    assert!(state
        .tracked_object_sets
        .values()
        .any(|members| members == &[top]));
    assert!(matches!(
        state.objects[&top].casting_permissions.as_slice(),
        [CastingPermission::PlayFromExile { granted_to: P0, .. }]
    ));
    assert!(state.objects[&outer].casting_permissions.is_empty());
}

#[test]
fn high_return_cardinality_is_the_only_reported_gap() {
    use engine::database::CardDatabase;
    use engine::game::coverage::{analyze_coverage, card_face_gaps};
    use engine::types::confirmed_misparse::{ConfirmedMisparses, MisparseClass};

    const KEY: &str = "lae'zel's acrobatics";
    let ledger = ConfirmedMisparses::committed();
    let row = ledger.get(KEY).unwrap();
    assert_eq!(row.class, MisparseClass::WrongCount);
    assert_eq!(row.clauses,["10—20 | Return those cards to the battlefield under their owner's control, then exile them again."]);
    let fixture = CardDatabase::from_integration_fixture_cached().unwrap();
    let mut face = fixture.get_face_by_name(KEY).unwrap().clone();
    assert_eq!(face.metadata.confirmed_misparse, Some(row.class));
    let parsed = engine::parser::oracle::parse_oracle_text(
        LAEZELS_ACROBATICS,
        "Lae'zel's Acrobatics",
        &[],
        &["Instant".to_owned()],
        &[],
    );
    assert_eq!(face.abilities, parsed.abilities);
    face.metadata.confirmed_misparse = None;
    assert!(card_face_gaps(&face).is_empty());
    assert_eq!(ledger.stamp_all([(KEY, &mut face)]).marked, 1);
    assert_eq!(card_face_gaps(&face), ["Misparse:wrong_count"]);
    let raw = serde_json::to_string(&std::collections::BTreeMap::from([(KEY, face)])).unwrap();
    let db = CardDatabase::from_json_str(&raw).unwrap();
    let report = analyze_coverage(&db);
    assert_eq!(report.cards.len(), 1);
    assert!(!report.cards[0].supported);
}

#[test]
fn high_result_reexiles_and_later_returns_only_the_card_its_immediate_choice_allowed() {
    let mut cast = cast(15, true, 0);
    check_initial_exile(&cast, 16);
    let state = cast.runner.state();
    let WaitingFor::EffectZoneChoice {
        cards,
        count: 1,
        zone: Zone::Exile,
        destination: Some(Zone::Battlefield),
        ..
    } = &state.waiting_for
    else {
        panic!("#8862: immediate return currently offers only one of the two cards")
    };
    assert_eq!(cards, &cast.members);
    assert!(state.delayed_triggers.is_empty());
    let outer = *state
        .tracked_object_sets
        .iter()
        .find(|(_, members)| *members == &cast.members)
        .unwrap()
        .0;
    let chosen = cast.members[1];
    let untouched = cast.members[0];
    let initial = state.objects[&chosen].incarnation;
    let untouched_initial = state.objects[&untouched].incarnation;
    let resumed = cast
        .runner
        .act(GameAction::SelectCards {
            cards: vec![chosen],
        })
        .unwrap();
    let movements: Vec<_> = resumed
        .events
        .iter()
        .filter_map(|e| match e {
            GameEvent::ZoneChanged {
                object_id,
                from: Some(from),
                to,
                ..
            } if cast.members.contains(object_id) => Some((*object_id, *from, *to)),
            _ => None,
        })
        .collect();
    assert_eq!(
        movements,
        [
            (chosen, Zone::Exile, Zone::Battlefield),
            (chosen, Zone::Battlefield, Zone::Exile)
        ]
    );
    assert!(cast.runner.state().objects[&chosen].incarnation > initial);
    let second = installed(&cast.runner);
    assert_ne!(outer, second);
    assert_eq!(cast.runner.state().tracked_object_sets[&second], [chosen]);
    fire(&mut cast.runner);
    let state = cast.runner.state();
    assert_eq!(
        (
            state.objects[&chosen].zone,
            state.objects[&chosen].controller
        ),
        (Zone::Battlefield, P1)
    );
    assert_eq!(
        (
            state.objects[&untouched].zone,
            state.objects[&untouched].incarnation
        ),
        (Zone::Exile, untouched_initial)
    );
}
