//! Thorin's printed Attach operation creates a single, independently targeted
//! reflexive ability and pins its damage source to the chosen host.

use engine::game::effects::attach::attach_to_with_events;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::quantity::resolve_quantity_with_targets;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{
    AbilityDefinition, AbilityKind, AttachSelection, ChoiceType, Effect, QuantityExpr,
    ReplacementDefinition, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::proposed_event::ProposedEvent;
use engine::types::replacements::ReplacementEvent;

const THORIN: &str = "Thorin, Mountain-king";
const BONESPLITTER: &str = "Bonesplitter";
const SHORT_SWORD: &str = "Short Sword";
const SANCTUARY_BLADE: &str = "Sanctuary Blade";
const CLOUDSHIFT: &str = "Cloudshift";
const SUNSTRIKER: &str =
    "Lifelink (Damage dealt by this creature also causes you to gain that much life.)";
const MOMENT_OF_HEROISM: &str = "Target creature gets +2/+2 and gains lifelink until end of turn. (Damage dealt by the creature also causes its controller to gain that much life.)";

fn fixture_oracle(name: &str) -> &'static str {
    crate::support::shared_card_db()
        .expect("integration card fixture")
        .get_face_by_name(name)
        .unwrap_or_else(|| panic!("missing fixture card {name}"))
        .oracle_text
        .as_deref()
        .unwrap_or_else(|| panic!("missing Oracle text for {name}"))
}

struct Board {
    scenario: GameScenario,
    thorin: ObjectId,
    host: ObjectId,
    recipient: ObjectId,
}

fn board(lifelink: bool) -> Board {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        [
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::White,
            ManaType::White,
        ]
        .into_iter()
        .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect(),
    );
    let thorin = scenario
        .add_creature_to_hand(P0, THORIN, 3, 4)
        .as_legendary()
        .with_subtypes(vec!["Dwarf", "Noble"])
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{R}"))
        .from_oracle_text_with_keywords(&["Trample"], fixture_oracle(THORIN))
        .id();
    let host = if lifelink {
        scenario
            .add_creature(P0, "Ajani's Sunstriker", 2, 2)
            .from_oracle_text_with_keywords(&["Lifelink"], SUNSTRIKER)
            .id()
    } else {
        scenario.add_creature(P0, "Grizzly Bears", 2, 2).id()
    };
    let recipient = scenario
        .add_creature(P1, "Indomitable Ancients", 2, 10)
        .id();
    Board {
        scenario,
        thorin,
        host,
        recipient,
    }
}

fn equipment(scenario: &mut GameScenario, name: &str) -> ObjectId {
    scenario
        .add_artifact_from_oracle(P0, name, fixture_oracle(name))
        .with_subtypes(vec!["Equipment"])
        .id()
}

fn seed_attachment(runner: &mut GameRunner, equipment: ObjectId, host: ObjectId) {
    // Set up an existing attachment without resolving an Equipment ability.
    assert!(attach_to_with_events(
        runner.state_mut(),
        equipment,
        host,
        &mut Vec::new(),
    ));
    assert_eq!(
        runner.state().objects[&equipment].attached_to,
        Some(AttachTarget::Object(host)),
    );
}

fn announce_attach(
    runner: &mut GameRunner,
    thorin: ObjectId,
    host: ObjectId,
    selected: &[ObjectId],
) {
    runner.cast(thorin).commit();
    runner.resolve_top();
    for &equipment in selected {
        let WaitingFor::TriggerTargetSelection {
            target_slots,
            selection,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected Thorin's Equipment target prompt, got {:?}",
                runner.state().waiting_for
            );
        };
        assert!(target_slots[selection.current_slot].optional);
        let target = TargetRef::Object(equipment);
        assert!(selection.current_legal_targets.contains(&target));
        runner
            .act(GameAction::ChooseTarget {
                target: Some(target),
            })
            .expect("announce an Equipment target");
    }
    // Finish the optional Equipment group before choosing the required host.
    // One decline skips the rest of the slots in that target group.
    if let WaitingFor::TriggerTargetSelection {
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    {
        if target_slots[selection.current_slot].optional {
            runner
                .act(GameAction::ChooseTarget { target: None })
                .expect("finish the Equipment target group");
        }
    }
    let WaitingFor::TriggerTargetSelection {
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Thorin's host target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(!target_slots[selection.current_slot].optional);
    let target = TargetRef::Object(host);
    assert!(selection.current_legal_targets.contains(&target));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(target),
        })
        .expect("announce the separate host");
    assert_eq!(runner.state().stack.len(), 1);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    runner.resolve_top();
}

fn choose_damage_target(runner: &mut GameRunner, recipient: Option<ObjectId>) {
    let WaitingFor::TriggerTargetSelection { selection, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the separate reflexive target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    if let Some(recipient) = recipient {
        assert!(selection
            .current_legal_targets
            .contains(&TargetRef::Object(recipient)));
    }
    runner
        .act(GameAction::ChooseTarget {
            target: recipient.map(TargetRef::Object),
        })
        .expect("complete reflexive target announcement");
    assert_eq!(
        runner.state().stack.len(),
        1,
        "exactly one reflexive trigger"
    );
}

fn assert_finished(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn one_or_two_attachments_create_one_reflexive_with_the_hosts_power_and_lifelink() {
    for equipment_count in [1, 2] {
        for decline in [false, true] {
            let Board {
                mut scenario,
                thorin,
                host,
                recipient,
            } = board(true);
            let first = equipment(&mut scenario, BONESPLITTER);
            let second = equipment(&mut scenario, SHORT_SWORD);
            let selected = &[first, second][..equipment_count];
            let mut runner = scenario.build();
            let life = runner.life(P0);
            announce_attach(&mut runner, thorin, host, selected);
            for id in selected {
                assert_eq!(
                    runner.state().objects[id].attached_to,
                    Some(AttachTarget::Object(host))
                );
            }
            choose_damage_target(&mut runner, (!decline).then_some(recipient));
            runner.advance_until_stack_empty();
            assert_finished(&runner);
            let damage = if decline {
                0
            } else {
                3 + equipment_count as u32
            };
            assert_eq!(
                runner.state().objects[&recipient].damage_marked(Reader::Outside),
                damage
            );
            assert_eq!(runner.life(P0), life + damage as i32);
        }
    }
}

#[test]
fn choosing_no_equipment_or_only_a_same_host_attachment_creates_no_reflexive() {
    for select_same_host in [false, true] {
        let Board {
            mut scenario,
            thorin,
            host,
            recipient,
        } = board(false);
        let blade = equipment(&mut scenario, BONESPLITTER);
        let mut runner = scenario.build();
        if select_same_host {
            seed_attachment(&mut runner, blade, host);
        }
        let selected = if select_same_host { &[blade][..] } else { &[] };
        announce_attach(&mut runner, thorin, host, selected);
        assert_finished(&runner);
        assert_eq!(
            runner.state().objects[&recipient].damage_marked(Reader::Outside),
            0
        );
        assert_eq!(
            runner.state().objects[&blade].attached_to,
            select_same_host.then_some(AttachTarget::Object(host))
        );
    }
}

#[test]
fn sanctuary_blade_already_on_thorins_host_keeps_its_chosen_color() {
    let Board {
        mut scenario,
        thorin,
        host,
        ..
    } = board(false);
    scenario.with_mana_pool(
        P0,
        std::iter::repeat_n(ManaType::Colorless, 6)
            .chain([ManaType::Red])
            .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect(),
    );
    let sanctuary = equipment(&mut scenario, SANCTUARY_BLADE);
    let mut runner = scenario.build();

    runner.activate(sanctuary, 0).target_object(host).resolve();
    let WaitingFor::NamedChoice {
        player: P0,
        choice_type: ChoiceType::Color { .. },
        options,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Sanctuary Blade's equip to prompt for a color, got {:?}",
            runner.state().waiting_for
        );
    };
    let blue = options
        .iter()
        .find(|option| option.eq_ignore_ascii_case("blue"))
        .expect("blue is a legal choice")
        .clone();
    runner
        .act(GameAction::ChooseOption { choice: blue })
        .expect("choose protection from blue");
    assert_finished(&runner);
    assert_eq!(
        runner.state().objects[&sanctuary].attached_to,
        Some(AttachTarget::Object(host))
    );
    assert_eq!(
        runner.state().objects[&sanctuary].current_chosen_color(),
        Some(ManaColor::Blue)
    );

    announce_attach(&mut runner, thorin, host, &[sanctuary]);

    // CR 701.3b: A same-host attempt leaves the color choice and stack untouched.
    assert_finished(&runner);
    assert_eq!(
        runner.state().objects[&sanctuary].current_chosen_color(),
        Some(ManaColor::Blue)
    );
    // Sanctuary Blade's "protection from the last chosen color" is a documented
    // parser gap (docs/parser-misparse-backlog.md), so the chosen color, not the
    // granted keyword, is the observable this test pins.
}

#[test]
fn sanctuary_blade_pause_preserves_delivery_with_or_without_a_remaining_no_op() {
    for pause_on_final_member in [false, true] {
        let Board {
            mut scenario,
            thorin,
            host,
            recipient,
        } = board(false);
        let sanctuary = equipment(&mut scenario, SANCTUARY_BLADE);
        let same_host = equipment(&mut scenario, BONESPLITTER);
        let mut runner = scenario.build();
        seed_attachment(&mut runner, same_host, host);
        let selected = if pause_on_final_member {
            [same_host, sanctuary]
        } else {
            [sanctuary, same_host]
        };
        announce_attach(&mut runner, thorin, host, &selected);
        let WaitingFor::NamedChoice {
            choice_type: ChoiceType::Color { .. },
            options,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected Sanctuary Blade's color choice, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(
            runner.state().objects[&sanctuary].attached_to,
            Some(AttachTarget::Object(host))
        );
        let choice = options[0].clone();
        runner
            .act(GameAction::ChooseOption { choice })
            .expect("choose protection color");
        choose_damage_target(&mut runner, Some(recipient));
        runner.advance_until_stack_empty();
        assert_finished(&runner);
        assert_eq!(
            runner.state().objects[&recipient].damage_marked(Reader::Outside),
            6
        );
    }
}

#[test]
fn replacement_ordering_collects_only_its_own_replay_or_later_member() {
    for (success_on_replay, foreign_replay) in [(false, false), (true, false), (true, true)] {
        let Board {
            mut scenario,
            thorin,
            host,
            recipient,
        } = board(false);
        // Printed Attached replacements apply only to their own Equipment, and
        // the database has no Equipment with two applicable Attached replacements.
        let first = scenario
            .add_artifact_from_oracle(P0, BONESPLITTER, fixture_oracle(BONESPLITTER))
            .with_subtypes(vec!["Equipment"])
            .with_replacement_definition(
                ReplacementDefinition::new(ReplacementEvent::Attached)
                    .valid_card(TargetFilter::SelfRef)
                    .description("First attached replacement".into())
                    .execute(AbilityDefinition::new(
                        AbilityKind::Spell,
                        Effect::GainLife {
                            amount: QuantityExpr::Fixed { value: 1 },
                            player: TargetFilter::Controller,
                        },
                    )),
            )
            .with_replacement_definition(
                ReplacementDefinition::new(ReplacementEvent::Attached)
                    .valid_card(TargetFilter::SelfRef)
                    .description("Second attached replacement".into()),
            )
            .id();
        let later = equipment(&mut scenario, SHORT_SWORD);
        let mut runner = scenario.build();
        if success_on_replay {
            seed_attachment(&mut runner, later, host);
        }
        announce_attach(&mut runner, thorin, host, &[first, later]);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        let fresh = if success_on_replay { first } else { later };
        assert_eq!(runner.state().objects[&fresh].attached_to, None);
        if !success_on_replay {
            // Simulate the host becoming current after the valid proposal parked.
            seed_attachment(&mut runner, first, host);
        }
        let incarnation = runner.state().objects[&fresh].incarnation;
        if foreign_replay {
            // Inject a delivery from a different producer at the replay boundary.
            // Thorin's tail stays parked with its original operation ID, and the
            // replay still names the exact Equipment and host Thorin selected.
            let pending = runner.state_mut().pending_replacement.as_mut().unwrap();
            let ProposedEvent::Attach { operation, .. } = &mut pending.proposed else {
                panic!("expected a parked Attach delivery");
            };
            let owner = operation.expect("Thorin's Attach has an operation ID");
            let owner_id: u64 =
                serde_json::from_value(serde_json::to_value(owner).unwrap()).unwrap();
            *operation = Some(serde_json::from_value(serde_json::json!(owner_id + 1)).unwrap());
        }
        runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .expect("order Attached replacement");
        assert_eq!(
            runner.state().objects[&fresh].attached_to,
            Some(AttachTarget::Object(host))
        );
        assert_eq!(runner.state().objects[&fresh].incarnation, incarnation);
        if foreign_replay {
            assert_finished(&runner);
            assert_eq!(
                runner.state().objects[&recipient].damage_marked(Reader::Outside),
                0
            );
            continue;
        }
        choose_damage_target(&mut runner, Some(recipient));
        runner.advance_until_stack_empty();
        assert_finished(&runner);
        assert_eq!(
            runner.state().objects[&recipient].damage_marked(Reader::Outside),
            5
        );
    }
}

#[test]
fn damage_reads_current_power_or_the_original_hosts_exit_power_and_keywords() {
    for blink in [false, true] {
        let Board {
            mut scenario,
            thorin,
            host,
            recipient,
        } = board(false);
        let splitter = equipment(&mut scenario, BONESPLITTER);
        let pump = scenario
            .add_spell_to_hand_from_oracle(P0, "Moment of Heroism", true, MOMENT_OF_HEROISM)
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}"))
            .id();
        let cloudshift = scenario
            .add_spell_to_hand_from_oracle(P0, CLOUDSHIFT, true, fixture_oracle(CLOUDSHIFT))
            .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
            .id();
        let mut runner = scenario.build();
        let life = runner.life(P0);
        announce_attach(&mut runner, thorin, host, &[splitter]);
        choose_damage_target(&mut runner, Some(recipient));
        let departure = runner.state().objects[&host].incarnation;
        runner.cast(pump).target_object(host).commit();
        runner.resolve_top();
        assert_eq!(runner.state().stack.len(), 1, "only the response resolved");
        if blink {
            runner.cast(cloudshift).target_object(host).commit();
            runner.resolve_top();
            assert_eq!(runner.state().stack.len(), 1, "only the blink resolved");
            assert_ne!(runner.state().objects[&host].incarnation, departure);
            assert_eq!(runner.state().objects[&splitter].attached_to, None);

            let state = runner.state();
            let reflexive = state.stack.back().unwrap().ability().unwrap();
            let Effect::DealDamage { amount, .. } = &reflexive.effect else {
                panic!("expected Thorin's reflexive damage ability");
            };
            assert_eq!(resolve_quantity_with_targets(state, amount, reflexive), 6);

            // Model the LKI tables of a legacy save. CR 400.7 + CR 608.2h:
            // the broad cache cannot prove which incarnation supplied its power.
            let mut legacy = state.clone();
            let history = legacy.lki_by_incarnation.remove(&host).unwrap();
            let snapshot = history[&departure].clone();
            assert_eq!(snapshot.power.read(Reader::Outside), Some(6));
            legacy.lki_cache.insert(host, snapshot);
            assert_eq!(resolve_quantity_with_targets(&legacy, amount, reflexive), 0);
        }
        runner.advance_until_stack_empty();
        assert_finished(&runner);
        assert_eq!(
            runner.state().objects[&recipient].damage_marked(Reader::Outside),
            6
        );
        assert_eq!(runner.life(P0), life + 6);
    }
}

#[test]
fn an_unrelated_attach_of_the_same_selected_incarnation_cannot_create_the_reflexive() {
    let Board {
        mut scenario,
        thorin,
        host,
        recipient,
    } = board(false);
    let other_host = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    // No printed Attached replacement moves the same Equipment in its
    // post-effect, and no printed pair competes for its Attach event.
    let move_elsewhere = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::Attach {
            attachment: TargetFilter::SelfRef,
            target: TargetFilter::SpecificObject { id: other_host },
            selection: AttachSelection::Targeted,
        },
    );
    let description = "Test: attach this Equipment to the other host";
    let mut nested = ReplacementDefinition::new(ReplacementEvent::Attached)
        .valid_card(TargetFilter::SelfRef)
        .description(description.to_owned())
        .execute(move_elsewhere);
    nested.consume_on_apply = true;
    let equipment = scenario
        .add_artifact_from_oracle(P0, BONESPLITTER, fixture_oracle(BONESPLITTER))
        .with_subtypes(vec!["Equipment"])
        .with_replacement_definition(nested)
        .with_replacement_definition(
            ReplacementDefinition::new(ReplacementEvent::Attached)
                .valid_card(TargetFilter::SelfRef)
                .description("Other Attached replacement".into()),
        )
        .id();
    let mut runner = scenario.build();
    let incarnation = runner.state().objects[&equipment].incarnation;
    announce_attach(&mut runner, thorin, host, &[equipment]);
    let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
        panic!(
            "expected replacement ordering, got {:?}",
            runner.state().waiting_for
        );
    };
    let index = candidates
        .iter()
        .position(|candidate| candidate.description == description)
        .expect("the competing replacement can move the Equipment");
    // Make replay a no-op after the valid proposal has parked. The nested move
    // may deliver the same Equipment, but it belongs to its own operation.
    seed_attachment(&mut runner, equipment, host);
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("order the Attached replacement");
    assert_eq!(runner.state().objects[&equipment].incarnation, incarnation);
    assert_eq!(
        runner.state().objects[&equipment].attached_to,
        Some(AttachTarget::Object(other_host))
    );
    assert_finished(&runner);
    assert_eq!(
        runner.state().objects[&recipient].damage_marked(Reader::Outside),
        0
    );
}
