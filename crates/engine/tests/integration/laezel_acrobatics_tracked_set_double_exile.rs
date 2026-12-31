//! Creation-bound exile populations across Lae'zel's Acrobatics' die-result table.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, ResolvedAbility, TargetFilter, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameRng, PersistedGameState, WaitingFor};
use engine::types::identifiers::{ObjectId, TrackedSetId};
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::resolution::RESOLUTION_STATE_WIRE_VERSION;
use engine::types::zones::Zone;
use flate2::read::GzDecoder;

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
    // table; Berserker's Frenzy rolls two and ignores the lower one. The high
    // row pauses for a choice and publishes its own set, so the low row must
    // still read the original exile.
    let mut lines = LAEZELS_ACROBATICS.lines();
    let first = lines.next().unwrap().replace("roll a d20", "roll two d20");
    let low = lines.next().unwrap();
    let high = "10\u{2014}20 | Exile a card from your hand. Return those cards to the battlefield under their owner's control at the beginning of the next end step.";
    let text = format!("{first}\n{low}\n{high}");
    let mut scenario = GameScenario::new();
    let hand = [
        scenario.add_creature_to_hand(P0, "Hand One", 1, 1).id(),
        scenario.add_creature_to_hand(P0, "Hand Two", 1, 1).id(),
    ];
    let mut cast = cast_in(scenario, &text, seed, true, 0);
    let WaitingFor::EffectZoneChoice {
        ref cards,
        count: 1,
        zone: Zone::Hand,
        ..
    } = cast.runner.state().waiting_for
    else {
        panic!("first survivor must pause in the high row")
    };
    assert_eq!(cards, &hand);
    assert!(cast.runner.state().delayed_triggers.is_empty());
    let [untouched, selected] = hand;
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
    resolve_return(&mut cast.runner, local);
    let state = cast.runner.state();
    for member in &cast.members {
        assert_eq!(state.objects[member].zone, Zone::Battlefield);
    }
    assert_eq!(state.objects[&cast.members[1]].controller, P1);
    assert_eq!(state.objects[&selected].zone, Zone::Battlefield);
    assert_eq!(state.objects[&untouched].zone, Zone::Hand);
    assert!(state.stack.is_empty());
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
fn laezel_acrobatics_has_no_reported_gap() {
    use engine::database::CardDatabase;
    use engine::game::coverage::{analyze_coverage, card_face_gaps};
    use engine::types::confirmed_misparse::ConfirmedMisparses;

    const KEY: &str = "lae'zel's acrobatics";
    assert!(ConfirmedMisparses::committed().get(KEY).is_none());
    let fixture = CardDatabase::from_integration_fixture_cached().unwrap();
    let face = fixture.get_face_by_name(KEY).unwrap().clone();
    assert_eq!(face.metadata.confirmed_misparse, None);
    let parsed = engine::parser::oracle::parse_oracle_text(
        LAEZELS_ACROBATICS,
        "Lae'zel's Acrobatics",
        &[],
        &["Instant".to_owned()],
        &[],
    );
    assert_eq!(face.abilities, parsed.abilities);
    assert!(card_face_gaps(&face).is_empty());
    let raw = serde_json::to_string(&std::collections::BTreeMap::from([(KEY, face)])).unwrap();
    let db = CardDatabase::from_json_str(&raw).unwrap();
    let report = analyze_coverage(&db);
    assert_eq!(report.cards.len(), 1);
    assert!(report.cards[0].supported);
}

#[test]
fn high_result_returns_and_reexiles_both_cards() {
    let mut cast = cast(15, true, 0);
    check_initial_exile(&cast, 16);
    let state = cast.runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.stack.is_empty());
    for member in &cast.members {
        let movements: Vec<_> = cast
            .events
            .iter()
            .filter_map(|e| match e {
                GameEvent::ZoneChanged {
                    object_id,
                    from: Some(from),
                    to,
                    ..
                } if object_id == member => Some((*from, *to)),
                _ => None,
            })
            .collect();
        assert_eq!(
            movements,
            [
                (Zone::Battlefield, Zone::Exile),
                (Zone::Exile, Zone::Battlefield),
                (Zone::Battlefield, Zone::Exile)
            ]
        );
    }
    let set = installed(&cast.runner);
    assert_eq!(cast.runner.state().tracked_object_sets[&set], cast.members);
    fire(&mut cast.runner);
    let state = cast.runner.state();
    for member in &cast.members {
        let object = &state.objects[member];
        assert_eq!(object.zone, Zone::Battlefield);
        assert_eq!(object.controller, object.owner);
    }
    assert_eq!(state.objects[&cast.members[1]].owner, P1);
}

/// Lae'zel's Acrobatics rolls 16 while P1's Containment Priest is on the battlefield.
struct PriestCast {
    runner: GameRunner,
    events: Vec<GameEvent>,
    creatures: Vec<ObjectId>,
    priest: ObjectId,
    bolt: ObjectId,
    /// Candidate names of each `ReplacementChoice` P0 answered with Containment Priest.
    priest_choices: Vec<Vec<String>>,
}

fn priest_replaced_high_roll(creatures: &[&str], others: &[&str]) -> PriestCast {
    priest_replaced_high_roll_saving_at_choices(creatures, others, false)
}

/// With `reload`, each `ReplacementChoice` is answered from a current-version save of the live game.
fn priest_replaced_high_roll_saving_at_choices(
    creatures: &[&str],
    others: &[&str],
    reload: bool,
) -> PriestCast {
    let db = crate::support::shared_card_db().expect("integration card fixture loads");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ids: Vec<ObjectId> = creatures
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Battlefield, db))
        .collect();
    for name in others {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let priest = scenario.add_real_card(P1, "Containment Priest", Zone::Battlefield, db);
    let spell = scenario.add_real_card(P0, "Lae'zel's Acrobatics", Zone::Hand, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let mutavaults: Vec<ObjectId> = creatures
        .iter()
        .zip(&ids)
        .filter(|(name, _)| **name == "Mutavault")
        .map(|(_, id)| *id)
        .collect();
    for _ in 0..4 + mutavaults.len() {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    scenario.add_basic_land(P0, ManaColor::Red);
    let mut runner = scenario.build();
    for mutavault in mutavaults {
        runner.activate(mutavault, 1).resolve();
    }
    let mut committed = runner.cast(spell).commit();
    let state = committed.state_mut();
    state.rng_seed = 15;
    state.rng = GameRng::seed_from_u64(15);
    let mut events = Vec::new();
    let mut priest_choices = Vec::new();
    for _ in 0..12 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice {
                player, candidates, ..
            } => {
                assert_eq!(player, P0);
                if reload {
                    let mut state = runner.state().clone();
                    state.capture_rng_word_pos();
                    let wire = serde_json::to_value(PersistedGameState::capture(state)).unwrap();
                    runner = GameRunner::from_state(restore(wire));
                }
                let index = candidates
                    .iter()
                    .position(|candidate| candidate.source_id == priest)
                    .expect("Containment Priest is a candidate");
                priest_choices.push(candidates.into_iter().map(|c| c.source_name).collect());
                events.extend(
                    runner
                        .act(GameAction::ChooseReplacement { index })
                        .unwrap()
                        .events,
                );
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                events.extend(runner.pass_holding_team().unwrap());
            }
            _ => break,
        }
    }
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(events.iter().any(|e| matches!(
        e,
        GameEvent::DieRolled {
            sides: 20,
            result: Some(16),
            ..
        }
    )));
    PriestCast {
        runner,
        events,
        creatures: ids,
        priest,
        bolt,
        priest_choices,
    }
}

fn moves(events: &[GameEvent], id: ObjectId) -> Vec<(Zone, Zone)> {
    events
        .iter()
        .filter_map(|e| match e {
            GameEvent::ZoneChanged {
                object_id,
                from: Some(from),
                to,
                ..
            } if *object_id == id => Some((*from, *to)),
            _ => None,
        })
        .collect()
}

/// Bolts Containment Priest, then resolves the end-step return; `stays` must
/// remain the same exiled objects throughout.
fn kill_priest_and_fire(cast: &mut PriestCast, stays: &[ObjectId]) {
    cast.runner
        .cast(cast.bolt)
        .target_object(cast.priest)
        .resolve();
    assert_eq!(
        cast.runner.state().objects[&cast.priest].zone,
        Zone::Graveyard
    );
    let after_bolt: Vec<_> = stays
        .iter()
        .map(|id| {
            let object = &cast.runner.state().objects[id];
            assert_eq!(object.zone, Zone::Exile);
            object.incarnation
        })
        .collect();
    fire(&mut cast.runner);
    for (id, incarnation) in stays.iter().zip(after_bolt) {
        let object = &cast.runner.state().objects[id];
        assert_eq!(object.zone, Zone::Exile);
        assert_eq!(object.incarnation, incarnation);
    }
}

const REPLACED_RETURN: [(Zone, Zone); 2] =
    [(Zone::Battlefield, Zone::Exile), (Zone::Exile, Zone::Exile)];

#[test]
fn containment_priest_keeps_both_replaced_returns_out_of_the_reexile_and_the_end_step_return() {
    let mut cast = priest_replaced_high_roll(&["Grizzly Bears", "Grizzly Bears"], &[]);
    assert!(cast.priest_choices.is_empty());
    for bear in &cast.creatures {
        assert_eq!(moves(&cast.events, *bear), REPLACED_RETURN);
    }
    let bears = cast.creatures.clone();
    kill_priest_and_fire(&mut cast, &bears);
}

#[test]
fn containment_priest_keeps_a_lone_replaced_return_out_of_the_reexile_and_the_end_step_return() {
    let mut cast = priest_replaced_high_roll(&["Grizzly Bears"], &[]);
    assert!(cast.priest_choices.is_empty());
    let bear = cast.creatures[0];
    assert_eq!(moves(&cast.events, bear), REPLACED_RETURN);
    kill_priest_and_fire(&mut cast, &[bear]);
}

#[test]
fn a_card_whose_return_was_not_replaced_is_still_reexiled_and_returned_beside_one_that_was() {
    let mut cast = priest_replaced_high_roll(&["Grizzly Bears", "Mutavault"], &[]);
    let [bear, mutavault] = cast.creatures[..] else {
        unreachable!()
    };
    assert_eq!(moves(&cast.events, bear), REPLACED_RETURN);
    // Containment Priest: "If a nontoken creature would enter"; the exiled Mutavault is a new object (CR 400.7), so it enters as a land.
    assert_eq!(
        moves(&cast.events, mutavault),
        [
            (Zone::Battlefield, Zone::Exile),
            (Zone::Exile, Zone::Battlefield),
            (Zone::Battlefield, Zone::Exile)
        ]
    );
    kill_priest_and_fire(&mut cast, &[bear]);
    assert_eq!(
        cast.runner.state().objects[&mutavault].zone,
        Zone::Battlefield
    );
}

fn assert_priest_ordered_against_triskelion(cast: &PriestCast) {
    assert!(!cast.priest_choices.is_empty());
    for names in &cast.priest_choices {
        assert!(names.iter().any(|name| name == "Triskelion"), "{names:?}");
        assert!(
            names.iter().any(|name| name == "Containment Priest"),
            "{names:?}"
        );
    }
}

#[test]
fn a_replaced_return_chosen_over_an_entry_replacement_stays_exiled_beside_a_replaced_bear() {
    let mut cast = priest_replaced_high_roll(
        &["Grizzly Bears", "Triskelion"],
        &["Hardened Scales", "Branching Evolution"],
    );
    assert_priest_ordered_against_triskelion(&cast);
    for creature in &cast.creatures {
        assert_eq!(moves(&cast.events, *creature), REPLACED_RETURN);
    }
    let creatures = cast.creatures.clone();
    kill_priest_and_fire(&mut cast, &creatures);
}

#[test]
fn a_lone_replaced_return_chosen_over_an_entry_replacement_stays_exiled() {
    for reload in [false, true] {
        let mut cast = priest_replaced_high_roll_saving_at_choices(
            &["Triskelion"],
            &["Hardened Scales", "Branching Evolution"],
            reload,
        );
        assert_priest_ordered_against_triskelion(&cast);
        let triskelion = cast.creatures[0];
        assert_eq!(moves(&cast.events, triskelion), REPLACED_RETURN);
        kill_priest_and_fire(&mut cast, &[triskelion]);
    }
}

fn restore_error(wire: serde_json::Value) -> String {
    match serde_json::from_value::<PersistedGameState>(wire) {
        Err(err) => err.to_string(),
        Ok(persisted) => persisted
            .into_game_state()
            .map(|_| ())
            .expect_err("the save is refused")
            .to_string(),
    }
}

fn restore(wire: serde_json::Value) -> engine::types::game_state::GameState {
    serde_json::from_value::<PersistedGameState>(wire)
        .unwrap()
        .into_game_state()
        .unwrap()
}

#[test]
fn a_v29_save_paused_at_the_one_card_tracked_set_pick_is_refused() {
    use std::io::Read;
    // Frozen predecessor save; see its `.provenance` sibling before touching it.
    let mut json = String::new();
    GzDecoder::new(&include_bytes!("../fixtures/laezel_tracked_set_pick_v29.json.gz")[..])
        .read_to_string(&mut json)
        .unwrap();
    let wire: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(wire["state"]["resolution_state_version"], 29);
    let prompt = &wire["state"]["waiting_for"];
    assert_eq!(prompt["type"], "EffectZoneChoice");
    assert_eq!(prompt["data"]["count"], 1);
    assert_eq!(prompt["data"]["cards"], serde_json::json!([1, 2]));

    let err = restore_error(wire.clone());
    assert!(
        err.contains("RESTORE_INCOMPATIBLE_TRACKED_SET_PICK"),
        "expected the tracked-set pick refusal, got: {err}"
    );

    let mut last_legacy = wire.clone();
    last_legacy["state"]["resolution_state_version"] = 30.into();
    let err = restore_error(last_legacy);
    assert!(
        err.contains("RESTORE_INCOMPATIBLE_TRACKED_SET_PICK"),
        "expected the v30 pick to be refused too, got: {err}"
    );

    let mut current = wire;
    current["state"]["resolution_state_version"] = RESOLUTION_STATE_WIRE_VERSION.into();
    let WaitingFor::EffectZoneChoice { cards, count, .. } = restore(current).waiting_for else {
        panic!("the re-stamped save keeps its prompt")
    };
    assert_eq!((cards, count), (vec![ObjectId(1), ObjectId(2)], 1));
}

#[test]
fn a_v29_save_away_from_the_tracked_set_pick_still_loads() {
    let cast = priest_replaced_high_roll(&["Grizzly Bears", "Grizzly Bears"], &[]);
    let mut state = cast.runner.state().clone();
    let [delayed] = &state.delayed_triggers[..] else {
        panic!("expected one end-step return")
    };
    let set = delayed
        .ability
        .effect
        .zone_move_tracked_set_id()
        .expect("the end-step return names its set");
    assert_eq!(state.tracked_object_sets.get(&set), Some(&Vec::new()));
    state.capture_rng_word_pos();
    let mut wire = serde_json::to_value(PersistedGameState::capture(state)).unwrap();
    wire["state"]["resolution_state_version"] = 29.into();
    assert!(matches!(
        restore(wire).waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn parked_returns(wire: &serde_json::Value) -> Vec<&serde_json::Value> {
    wire["state"]["resolution_frames"]["frames"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|frame| frame["type"] == "AbilityContinuation")
        .map(|frame| &frame["data"]["pending"]["chain"]["context"]["pending_forwarded_zone_result"])
        .filter(|marker| !marker.is_null())
        .collect()
}

fn frozen_return_choice() -> serde_json::Value {
    use std::io::Read;
    // Frozen predecessor save; see its `.provenance` sibling before touching it.
    let mut json = String::new();
    GzDecoder::new(&include_bytes!("../fixtures/laezel_tracked_set_return_choice_v29.json.gz")[..])
        .read_to_string(&mut json)
        .unwrap();
    serde_json::from_str(&json).unwrap()
}

#[test]
fn a_v29_save_paused_at_a_tracked_set_returns_replacement_choice_is_refused() {
    let wire = frozen_return_choice();
    let state = &wire["state"];
    assert_eq!(state["resolution_state_version"], 29);
    assert_eq!(state["waiting_for"]["type"], "ReplacementChoice");
    let names: Vec<&str> = state["waiting_for"]["data"]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|candidate| candidate["source_name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Triskelion", "Containment Priest"]);
    assert_eq!(state["chain_tracked_set_id"], 1);
    assert_eq!(state["tracked_object_sets"]["1"], serde_json::json!([1]));
    let [marker] = parked_returns(&wire)[..] else {
        panic!("expected one parked return")
    };
    assert_eq!(marker["selected"][0]["object_id"], 1);
    assert!(marker.get("source_set").is_none());

    for version in [29, 30] {
        let mut legacy = wire.clone();
        legacy["state"]["resolution_state_version"] = version.into();
        let err = restore_error(legacy);
        assert!(
            err.contains("RESTORE_INCOMPATIBLE_TRACKED_SET_RETURN"),
            "expected the tracked-set return refusal at v{version}, got: {err}"
        );
    }

    let mut current = wire;
    current["state"]["resolution_state_version"] = RESOLUTION_STATE_WIRE_VERSION.into();
    assert!(matches!(
        restore(current).waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
}

#[test]
fn a_v29_save_after_a_replaced_tracked_set_return_settled_is_refused() {
    let mut wire = frozen_return_choice();
    wire["state"]["resolution_state_version"] = RESOLUTION_STATE_WIRE_VERSION.into();
    // A marker without `source_set` keeps the replaced member in the set, as the old writer did.
    let mut runner = GameRunner::from_state(restore(wire));
    let (triskelion, priest, bolt) = (ObjectId(1), ObjectId(2), ObjectId(4));
    for (id, name) in [
        (triskelion, "Triskelion"),
        (priest, "Containment Priest"),
        (bolt, "Lightning Bolt"),
    ] {
        assert_eq!(runner.state().objects[&id].name, name);
    }
    for _ in 0..12 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice { candidates, .. } => {
                let index = candidates
                    .iter()
                    .position(|candidate| candidate.source_id == priest)
                    .expect("Containment Priest is a candidate");
                runner.act(GameAction::ChooseReplacement { index }).unwrap();
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.pass_holding_team().unwrap();
            }
            _ => break,
        }
    }
    runner.cast(bolt).target_object(priest).resolve();
    let state = runner.state();
    assert_eq!(state.objects[&priest].zone, Zone::Graveyard);
    assert_eq!(state.objects[&triskelion].zone, Zone::Exile);
    let [delayed] = &state.delayed_triggers[..] else {
        panic!("expected one end-step return")
    };
    let set = delayed
        .ability
        .effect
        .zone_move_tracked_set_id()
        .expect("the end-step return names its set");
    assert!(state.tracked_object_sets[&set].contains(&triskelion));

    assert_refused_as_legacy_return(state.clone());

    runner.advance_to_end_step();
    let state = runner.state();
    assert_eq!(state.phase, Phase::End);
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(state.delayed_triggers.iter().all(|delayed| delayed
        .ability
        .effect
        .zone_move_tracked_set_id()
        .is_none()));
    assert_eq!(state.stack.len(), 1);
    assert_eq!(
        state.stack[0]
            .ability()
            .and_then(|ability| ability.effect.zone_move_tracked_set_id()),
        Some(set)
    );
    assert!(state.tracked_object_sets[&set].contains(&triskelion));
    assert_refused_as_legacy_return(state.clone());
}

fn assert_refused_as_legacy_return(mut state: engine::types::game_state::GameState) {
    state.capture_rng_word_pos();
    let wire = serde_json::to_value(PersistedGameState::capture(state)).unwrap();
    for version in [29, 30] {
        let mut legacy = wire.clone();
        legacy["state"]["resolution_state_version"] = version.into();
        let err = restore_error(legacy);
        assert!(
            err.contains("RESTORE_INCOMPATIBLE_TRACKED_SET_RETURN"),
            "expected the tracked-set return refusal at v{version}, got: {err}"
        );
    }
}

#[test]
fn a_v29_save_paused_at_a_return_that_tracks_no_set_still_loads() {
    let db = crate::support::shared_card_db().expect("integration card fixture loads");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let triskelion = scenario.add_real_card(P0, "Triskelion", Zone::Graveyard, db);
    scenario.add_real_card(P1, "Containment Priest", Zone::Battlefield, db);
    let footsteps = scenario.add_real_card(P0, "Footsteps of the Goryo", Zone::Hand, db);
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    let mut runner = scenario.build();
    runner.cast(footsteps).target_object(triskelion).commit();
    for _ in 0..4 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.pass_holding_team().unwrap();
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    assert_eq!(runner.state().chain_tracked_set_id, None);
    let mut state = runner.state().clone();
    state.capture_rng_word_pos();
    let mut wire = serde_json::to_value(PersistedGameState::capture(state)).unwrap();
    assert_eq!(parked_returns(&wire).len(), 1);
    wire["state"]["resolution_state_version"] = 29.into();
    assert!(matches!(
        restore(wire).waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
}
