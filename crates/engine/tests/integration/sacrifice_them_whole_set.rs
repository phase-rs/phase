use engine::game::object_reads::Reader;
use std::ops::ControlFlow;
use std::sync::Arc;

use engine::game::combat::AttackTarget;
use engine::game::layers::evaluate_layers;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::static_abilities::object_has_static_other;
use engine::game::zones::move_to_zone;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    AbilityDefinition, Effect, QuantityExpr, QuantityRef, ResolvedAbility, SacrificeSelection,
    StaticDefinition, TargetFilter, TargetRef,
};
use engine::types::ability_visit::visit_ability_def;
use engine::types::actions::{DebugAction, GameAction};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::{ObjectId, TrackedSetId};
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;

const FORCE: &str = "Create two 3/1 red Elemental creature tokens with trample and haste. Sacrifice those tokens at the beginning of your next upkeep.";
const THATCHER: &str = "Create three 1/1 red Human creature tokens with haste. Sacrifice those tokens at the beginning of the next end step.";
const CHANDRA: &str = "0: Create two 1/1 red Elemental creature tokens. They gain haste. Sacrifice them at the beginning of the next end step.";
const ORTHION: &str = "{1}{R}, {T}: Create a token that's a copy of another target creature you control. It gains haste. Sacrifice it at the beginning of the next end step. Activate only as a sorcery.\n{6}{R}{R}{R}, {T}: Create five tokens that are copies of another target creature you control. They gain haste. Sacrifice them at the beginning of the next end step. Activate only as a sorcery.";
const DEPTHSHAKER: &str = "When this creature enters, any number of target noncreature artifacts you control become 3/3 artifact creatures. Sacrifice them at the beginning of the next end step.\nEach artifact creature you control has melee, trample, and haste. (Whenever a creature with melee attacks, it gets +1/+1 until end of turn for each opponent you attacked this combat.)";
const MALIK: &str = "When Malik, Grim Manipulator enters, you and target opponent each secretly choose a creature that player controls. Then those choices are revealed, and that player sacrifices those creatures.\nWhenever an opponent sacrifices a creature, you create a Treasure token.";
const AVENGER: &str = "Deathtouch\nMobilize X, where X is the number of creature cards in your graveyard. (Whenever this creature attacks, create X tapped and attacking 1/1 red Warrior creature tokens. Sacrifice them at the beginning of the next end step.)";
const ZURGO: &str = "Mobilize 2 (Whenever this creature attacks, create two tapped and attacking 1/1 red Warrior creature tokens. Sacrifice them at the beginning of the next end step.)\nDuring your end step, Warrior tokens you control have \"This token can't be sacrificed.\"";

fn sacrifice_leaves(def: &AbilityDefinition) -> Vec<(TargetFilter, SacrificeSelection)> {
    let mut leaves = Vec::new();
    let _ = visit_ability_def(def, &mut |effect| {
        if let Effect::Sacrifice { target, count, .. } = effect {
            leaves.push((target.clone(), count.clone()));
        }
        ControlFlow::Continue(())
    });
    leaves
}

fn parsed_sacrifices(
    name: &str,
    oracle: &str,
    card_type: &str,
) -> Vec<(TargetFilter, SacrificeSelection)> {
    let parsed = parse_oracle_text(oracle, name, &[], &[card_type.into()], &[]);
    parsed
        .abilities
        .iter()
        .chain(
            parsed
                .triggers
                .iter()
                .filter_map(|trigger| trigger.execute.as_deref()),
        )
        .flat_map(sacrifice_leaves)
        .collect()
}

/// SHAPE. CR 608.2c: a plural token-batch reference names the batch.
#[test]
fn sacrifice_parser_distinguishes_plural_token_batches() {
    use SacrificeSelection::{Count, EntireReferent};
    let one = Count(QuantityExpr::Fixed { value: 1 });
    for (name, oracle, kind) in [
        ("Force of Rage", FORCE, "Instant"),
        ("Thatcher Revolt", THATCHER, "Sorcery"),
    ] {
        assert_eq!(
            parsed_sacrifices(name, oracle, kind),
            [(
                TargetFilter::TrackedSet {
                    id: TrackedSetId(0)
                },
                EntireReferent
            )],
            "{name}"
        );
    }
    assert_eq!(
        parsed_sacrifices("Chandra, Acolyte of Flame", CHANDRA, "Planeswalker"),
        [(TargetFilter::LastCreated, EntireReferent)]
    );
    assert_eq!(
        parsed_sacrifices("Orthion, Hero of Lavabrink", ORTHION, "Creature"),
        [
            (TargetFilter::LastCreated, one.clone()),
            (TargetFilter::LastCreated, EntireReferent),
        ]
    );
    let titan = parsed_sacrifices("Depthshaker Titan", DEPTHSHAKER, "Creature");
    assert!(matches!(
        titan.as_slice(),
        [(TargetFilter::ParentTarget, _)]
    ));
    let malik = parse_oracle_text(
        MALIK,
        "Malik, Grim Manipulator",
        &[],
        &["Creature".into()],
        &[],
    );
    let etb = malik.triggers[0].execute.as_deref().unwrap();
    assert!(!sacrifice_leaves(etb).is_empty());
    let _ = visit_ability_def(etb, &mut |effect| {
        assert!(!matches!(effect, Effect::CreateDelayedTrigger { .. }));
        ControlFlow::Continue(())
    });
}

fn assert_priority(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn on_battlefield(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().battlefield.contains(&id)
}

fn cast_cleanup_spell(
    oracle: &str,
    name: &str,
    instant: bool,
) -> (GameRunner, Vec<ObjectId>, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, instant, oracle)
        .id();
    let unrelated_spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Raise the Alarm",
            true,
            "Create two 1/1 white Soldier creature tokens.",
        )
        .id();
    for _ in 0..3 {
        scenario.add_card_to_library_top(P0, "Plains");
        scenario.add_card_to_library_top(P1, "Plains");
    }
    let mut runner = scenario.build();
    runner.cast(spell).resolve();
    assert_priority(&runner);
    let created = runner.state().last_created_token_ids.clone();
    assert_installed_cohort(&runner, &created);
    (runner, created, unrelated_spell)
}

fn assert_installed_cohort(runner: &GameRunner, expected: &[ObjectId]) -> TrackedSetId {
    let [delayed] = runner.state().delayed_triggers.as_slice() else {
        panic!("expected exactly one installed cleanup");
    };
    let Effect::Sacrifice {
        target: TargetFilter::TrackedSetFiltered { id, filter, .. },
        count: SacrificeSelection::EntireReferent,
        ..
    } = &delayed.ability.effect
    else {
        panic!(
            "missing bound whole-cohort sacrifice: {:?}",
            delayed.ability.effect
        );
    };
    assert_ne!(id.0, 0);
    let published = &runner.state().tracked_object_sets[id];
    assert_eq!(published.len(), expected.len());
    assert!(expected.iter().all(|member| published.contains(member)));
    let filters = match filter.as_ref() {
        TargetFilter::None => &[][..],
        TargetFilter::Or { filters } => filters.as_slice(),
        single => std::slice::from_ref(single),
    };
    assert_eq!(filters.len(), expected.len());
    let pins = &delayed.ability.target_incarnations;
    assert_eq!(pins.len(), expected.len());
    for member in expected {
        assert!(filters.contains(&TargetFilter::SpecificObject { id: *member }));
        assert!(pins.iter().any(|pin| pin.object_id == *member
            && pin.incarnation == runner.state().objects[member].incarnation));
    }
    *id
}

const TEARS: &str = "Cast this spell only during the declare attackers step.\nAttacking creatures you control get +X/+0 until end of turn, where X is the number of attacking creatures. Sacrifice those creatures at the beginning of the next end step.";

struct TearsCombat {
    runner: GameRunner,
    attackers: [ObjectId; 2],
    bystander: ObjectId,
    decoy_spell: ObjectId,
    set: TrackedSetId,
}

fn cast_tears(mut scenario: GameScenario, active: engine::types::player::PlayerId) -> TearsCombat {
    scenario.at_phase(Phase::PreCombatMain);
    let attackers =
        std::array::from_fn(|_| scenario.add_creature(active, "Goblin Piker", 2, 1).id());
    let bystander = scenario.add_creature(P0, "Goblin Piker", 2, 1).id();
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    let tears = scenario
        .add_spell_to_hand_from_oracle(P0, "Tears of Rage", true, TEARS)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{R}{R}"))
        .id();
    let decoy_spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Raise the Alarm",
            true,
            "Create two 1/1 white Soldier creature tokens.",
        )
        .id();
    let mut runner = scenario.build();
    let defender = if active == P0 { P1 } else { P0 };
    {
        let state = runner.state_mut();
        state.active_player = active;
        state.priority_player = active;
        state.waiting_for = WaitingFor::Priority { player: active };
        let older = TrackedSetId(state.next_tracked_set_id);
        state.next_tracked_set_id += 1;
        state.tracked_object_sets.insert(older, vec![bystander]);
    }
    runner.advance_to_combat();
    runner
        .declare_attackers(&attackers.map(|id| (id, AttackTarget::Player(defender))))
        .unwrap();
    assert_eq!(runner.state().phase, Phase::DeclareAttackers);
    if active != P0 {
        runner.pass_holding_team().unwrap();
    }
    runner.cast(tears).resolve();
    assert_priority(&runner);
    assert_eq!(runner.state().objects[&tears].zone, Zone::Graveyard);
    for id in attackers {
        assert_eq!(
            runner.state().objects[&id].power(Reader::Outside),
            Some(if active == P0 { 4 } else { 2 })
        );
    }
    assert_eq!(
        runner.state().objects[&bystander].power(Reader::Outside),
        Some(2)
    );
    let set = assert_installed_cohort(&runner, if active == P0 { &attackers } else { &[] });
    TearsCombat {
        runner,
        attackers,
        bystander,
        decoy_spell,
        set,
    }
}

fn resolve_tears_end(runner: &mut GameRunner) {
    for _ in 0..40 {
        if runner.state().phase == Phase::End {
            break;
        }
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().unwrap();
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).unwrap();
            }
            ref other => panic!("unexpected combat decision {other:?}"),
        }
    }
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(runner.state().stack.len(), 1);
    runner.advance_until_stack_empty();
    assert_priority(runner);
}

#[test]
fn tears_of_rage_sacrifices_both_original_attackers() {
    let TearsCombat {
        mut runner,
        attackers,
        bystander,
        decoy_spell,
        ..
    } = cast_tears(GameScenario::new(), P0);
    let decoys = publish_unrelated_tokens(&mut runner, decoy_spell);
    resolve_tears_end(&mut runner);
    assert_eq!(runner.life(P1), 12);
    assert!(attackers
        .iter()
        .all(|id| runner.state().objects[id].zone == Zone::Graveyard));
    assert!(on_battlefield(&runner, bystander));
    assert!(decoys.iter().all(|id| on_battlefield(&runner, *id)));
}

#[test]
fn tears_of_rage_keeps_an_empty_cohort_empty() {
    let TearsCombat {
        mut runner,
        attackers,
        bystander,
        set,
        ..
    } = cast_tears(GameScenario::new(), P1);
    runner
        .state_mut()
        .tracked_object_sets
        .get_mut(&set)
        .unwrap()
        .push(bystander);
    assert_eq!(runner.state().tracked_object_sets[&set], [bystander]);
    resolve_tears_end(&mut runner);
    assert_eq!(runner.life(P0), 16);
    assert!(on_battlefield(&runner, bystander));
    assert!(attackers.iter().all(|id| on_battlefield(&runner, *id)));
}

#[test]
fn tears_of_rage_rechecks_incarnation_and_controller_of_original_members() {
    for blink in [true, false] {
        let mut scenario = GameScenario::new();
        let db = crate::support::shared_card_db().expect("integration card fixture loads");
        let cloudshift = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db);
        // Tears can spend two white mana toward its generic cost.
        for _ in 0..3 {
            scenario.add_basic_land(P0, ManaColor::White);
        }
        let TearsCombat {
            mut runner,
            attackers: [changed, untouched],
            bystander,
            set,
            ..
        } = cast_tears(scenario, P0);
        let epoch = runner.state().objects[&changed].incarnation;
        if blink {
            runner.cast(cloudshift).target_object(changed).resolve();
            assert_priority(&runner);
            assert_eq!(runner.state().objects[&cloudshift].zone, Zone::Graveyard);
            assert!(on_battlefield(&runner, changed));
            assert_ne!(runner.state().objects[&changed].incarnation, epoch);
        } else {
            runner.state_mut().debug_mode = true;
            runner
                .act(GameAction::Debug(DebugAction::SetController {
                    object_id: changed,
                    controller: P1,
                }))
                .unwrap();
            assert_eq!(runner.state().objects[&changed].controller, P1);
            assert_eq!(runner.state().objects[&changed].incarnation, epoch);
        }
        runner
            .state_mut()
            .tracked_object_sets
            .get_mut(&set)
            .unwrap()
            .push(bystander);
        assert!(runner.state().tracked_object_sets[&set].contains(&bystander));
        resolve_tears_end(&mut runner);
        assert_eq!(runner.state().objects[&untouched].zone, Zone::Graveyard);
        assert!(on_battlefield(&runner, changed));
        assert!(on_battlefield(&runner, bystander));
    }
}

fn publish_unrelated_tokens(runner: &mut GameRunner, spell: ObjectId) -> Vec<ObjectId> {
    runner.cast(spell).resolve();
    assert_priority(runner);
    let unrelated = runner.state().last_created_token_ids.clone();
    assert_eq!(unrelated.len(), 2);
    // Raise the Alarm has no reader of its publication. Seed that independent
    // tracked set explicitly so the sentinel's firing-time fallback has a decoy.
    let state = runner.state_mut();
    let unrelated_set = TrackedSetId(state.next_tracked_set_id);
    state.next_tracked_set_id += 1;
    state
        .tracked_object_sets
        .insert(unrelated_set, unrelated.clone());
    unrelated
}

/// CR 603.7c + CR 701.21a: the delayed effect reads only the batch it named.
#[test]
fn force_of_rage_sacrifices_both_original_tokens_on_its_controllers_upkeep() {
    let (mut runner, created, unrelated_spell) = cast_cleanup_spell(FORCE, "Force of Rage", true);
    assert_eq!(created.len(), 2);
    let unrelated = publish_unrelated_tokens(&mut runner, unrelated_spell);
    runner.advance_to_combat();
    runner.declare_attackers(&[]).unwrap();
    runner.advance_to_end_step();
    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert!(created.iter().all(|id| on_battlefield(&runner, *id)));
    runner.advance_to_end_step();
    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    runner.advance_until_stack_empty();
    assert_priority(&runner);
    assert!(created.iter().all(|id| !on_battlefield(&runner, *id)));
    assert!(unrelated.iter().all(|id| on_battlefield(&runner, *id)));
}

/// CR 603.7c + CR 701.21a: only original, still-controlled permanents can be sacrificed.
#[test]
fn thatcher_revolt_sacrifices_only_its_remaining_controlled_token() {
    let (mut runner, created, unrelated_spell) =
        cast_cleanup_spell(THATCHER, "Thatcher Revolt", false);
    let [departed, stolen, eligible] = created[..] else {
        panic!("expected three Humans, got {created:?}");
    };
    let unrelated = publish_unrelated_tokens(&mut runner, unrelated_spell);
    move_to_zone(runner.state_mut(), departed, Zone::Exile, &mut Vec::new());
    runner.state_mut().debug_mode = true;
    runner
        .act(GameAction::Debug(DebugAction::SetController {
            object_id: stolen,
            controller: P1,
        }))
        .unwrap();
    assert_eq!(runner.state().objects[&stolen].controller, P1);
    assert!(on_battlefield(&runner, eligible));
    runner.advance_to_combat();
    runner.declare_attackers(&[]).unwrap();
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    runner.advance_until_stack_empty();
    assert_priority(&runner);
    assert!(!on_battlefield(&runner, eligible));
    assert!(on_battlefield(&runner, stolen));
    assert!(unrelated.iter().all(|id| on_battlefield(&runner, *id)));
}

#[test]
fn thatcher_revolt_skips_a_phased_out_token() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let revolt = scenario
        .add_spell_to_hand_from_oracle(P0, "Thatcher Revolt", false, THATCHER)
        .id();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![])],
    );
    let slip = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Slip Out the Back",
            true,
            "Put a +1/+1 counter on target creature. It phases out. (Treat it and anything attached to it as though they don't exist until its controller's next turn.)",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{U}"))
        .id();
    let mut runner = scenario.build();
    runner.cast(revolt).resolve();
    assert_priority(&runner);
    let [phased_out, first, second] = runner.state().last_created_token_ids[..] else {
        panic!("expected three Humans");
    };
    runner.cast(slip).target_objects(&[phased_out]).resolve();
    assert_priority(&runner);
    assert!(runner.state().objects[&phased_out].is_phased_out_permanent());
    assert!(runner.state().objects[&first].is_phased_in_permanent());
    assert!(runner.state().objects[&second].is_phased_in_permanent());

    runner.advance_to_combat();
    runner.declare_attackers(&[]).unwrap();
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    runner.advance_until_stack_empty();
    assert_priority(&runner);
    assert!(runner.state().objects[&phased_out].is_phased_out_permanent());
    assert!(!on_battlefield(&runner, first));
    assert!(!on_battlefield(&runner, second));
}

fn mobilize(runner: &mut GameRunner, attacker: ObjectId) -> Vec<ObjectId> {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .unwrap();
    runner.advance_until_stack_empty();
    assert_priority(runner);
    let installed = &runner.state().delayed_triggers[0].ability.effect;
    assert!(
        matches!(
            installed,
            Effect::Sacrifice {
                target: TargetFilter::LastCreated,
                count: SacrificeSelection::EntireReferent,
                ..
            }
        ),
        "{installed:?}"
    );
    runner.state().last_created_token_ids.clone()
}

#[test]
fn mobilize_sacrifices_original_warriors_after_another_spell_creates_tokens() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario
        .add_creature(P0, "Avenger of the Fallen", 2, 4)
        .from_oracle_text_with_keywords(&["deathtouch", "mobilize"], AVENGER)
        .id();
    for name in ["Runeclaw Bear", "Grizzly Bears"] {
        scenario.add_creature_to_graveyard(P0, name, 2, 2);
    }
    let alarm = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Raise the Alarm",
            true,
            "Create two 1/1 white Soldier creature tokens.",
        )
        .id();
    let mut runner = scenario.build();
    let warriors = mobilize(&mut runner, attacker);
    assert_eq!(warriors.len(), 2);
    runner.cast(alarm).resolve();
    assert_priority(&runner);
    let soldiers = runner.state().last_created_token_ids.clone();
    assert_eq!(soldiers.len(), 2);
    assert!(soldiers.iter().all(|id| !warriors.contains(id)));
    assert!(warriors
        .iter()
        .chain(&soldiers)
        .all(|id| on_battlefield(&runner, *id)));

    runner.combat_damage();
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(runner.state().last_created_token_ids, soldiers);
    runner.advance_until_stack_empty();
    assert_priority(&runner);
    assert!(
        warriors.iter().all(|id| !on_battlefield(&runner, *id))
            && soldiers.iter().all(|id| on_battlefield(&runner, *id)),
        "cleanup must remove the installed Warriors {warriors:?} and keep the live LastCreated Soldiers {soldiers:?}; battlefield: {:?}",
        runner.state().battlefield
    );
}

#[test]
fn mobilize_x_sacrifices_created_warriors_after_graveyard_is_emptied() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario
        .add_creature(P0, "Avenger of the Fallen", 2, 4)
        .from_oracle_text_with_keywords(&["deathtouch", "mobilize"], AVENGER)
        .id();
    let graveyard = [
        scenario
            .add_creature_to_graveyard(P0, "Runeclaw Bear", 2, 2)
            .id(),
        scenario
            .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
            .id(),
    ];
    let unrelated = scenario.add_creature(P0, "Forest Bear", 2, 2).id();
    let mut runner = scenario.build();
    let created = mobilize(&mut runner, attacker);
    assert_eq!(created.len(), 2);
    for id in graveyard {
        move_to_zone(runner.state_mut(), id, Zone::Exile, &mut Vec::new());
    }
    assert!(runner.state().players[0].graveyard.is_empty());
    runner.advance_until_stack_empty();
    runner.combat_damage();
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    runner.advance_until_stack_empty();
    assert_priority(&runner);
    assert!(created.iter().all(|id| !on_battlefield(&runner, *id)));
    assert!(on_battlefield(&runner, attacker));
    assert!(on_battlefield(&runner, unrelated));
}

/// CR 701.21a + CR 609.3: the whole batch is subject to a sacrifice prohibition.
#[test]
fn mobilize_respects_zurgos_warrior_prohibition() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let zurgo = scenario
        .add_creature_from_oracle(P0, "Zurgo, Thunder's Decree", 2, 4, ZURGO)
        .id();
    let mut runner = scenario.build();
    let created = mobilize(&mut runner, zurgo);
    assert_eq!(created.len(), 2);
    runner.combat_damage();
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    // The printed grant currently misparses as a prohibition on Zurgo.
    // Stage the granted prohibition on one Warrior to isolate cleanup and
    // prove that it still sacrifices the unprotected member.
    let [protected, unprotected] = created[..] else {
        panic!("expected two Warriors, got {created:?}");
    };
    let warrior = runner.state_mut().objects.get_mut(&protected).unwrap();
    Arc::make_mut(&mut warrior.base_static_definitions).push(
        StaticDefinition::new(StaticMode::Other("CantBeSacrificed".into()))
            .affected(TargetFilter::SelfRef),
    );
    evaluate_layers(runner.state_mut());
    assert!(object_has_static_other(
        runner.state(),
        protected,
        "CantBeSacrificed"
    ));
    assert!(!object_has_static_other(
        runner.state(),
        unprotected,
        "CantBeSacrificed"
    ));
    runner.advance_until_stack_empty();
    assert_priority(&runner);
    assert!(runner.state().delayed_triggers.is_empty());
    assert!(on_battlefield(&runner, protected));
    assert!(!on_battlefield(&runner, unprotected));
}

#[test]
fn sacrifice_count_legacy_serde() {
    for (json, expected) in [
        (r#"{"type":"Sacrifice","count":2}"#, 2),
        (r#"{"type":"Sacrifice"}"#, 1),
        (
            r#"{"type":"Sacrifice","count":{"type":"Fixed","value":3}}"#,
            3,
        ),
    ] {
        let effect: Effect = serde_json::from_str(json).unwrap();
        assert_eq!(
            effect.count_expr(),
            Some(&QuantityExpr::Fixed { value: expected })
        );
        assert_eq!(
            serde_json::to_value(effect).unwrap()["count"],
            serde_json::json!({"type":"Fixed", "value": expected})
        );
    }
    let entire = Effect::Sacrifice {
        target: TargetFilter::LastCreated,
        count: SacrificeSelection::EntireReferent,
        min_count: 0,
    };
    assert_eq!(
        serde_json::from_value::<Effect>(serde_json::to_value(&entire).unwrap()).unwrap(),
        entire
    );
}

fn counted_by(filter: TargetFilter) -> SacrificeSelection {
    QuantityExpr::Ref {
        qty: QuantityRef::ObjectCount { filter },
    }
    .into()
}

fn assert_choose_one(runner: &mut GameRunner, a: ObjectId, b: ObjectId) {
    let WaitingFor::EffectZoneChoice {
        player,
        count,
        cards,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected a counted sacrifice choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*count, 1);
    assert_eq!(cards.len(), 2);
    assert!(cards.contains(&a) && cards.contains(&b));
    runner
        .act(GameAction::SelectCards { cards: vec![b] })
        .unwrap();
    assert_priority(runner);
    assert!(on_battlefield(runner, a));
    assert!(!on_battlefield(runner, b));
}

// These synthetic definitions isolate mismatched bindings that the parser
// need not emit. Descendants' Fury is the printed counted-set control.
#[test]
fn sacrifice_tracked_set_count_can_read_a_different_set() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let (victims, quantity) = (TrackedSetId(1), TrackedSetId(2));
    let a = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let b = scenario.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    let c = scenario.add_creature(P0, "Balduvian Bears", 2, 2).id();
    let target = TargetFilter::TrackedSet { id: victims };
    let spell = scenario
        .add_spell_to_hand(P0, "Counted sacrifice binder probe", true)
        .with_ability(Effect::Sacrifice {
            target: target.clone(),
            count: counted_by(TargetFilter::TrackedSet { id: quantity }),
            min_count: 0,
        })
        .id();
    let entire = scenario
        .add_spell_to_hand(P0, "Whole sacrifice binder probe", true)
        .with_ability(Effect::Sacrifice {
            target,
            count: SacrificeSelection::EntireReferent,
            min_count: 0,
        })
        .id();
    let mut runner = scenario.build();
    runner
        .state_mut()
        .tracked_object_sets
        .insert(victims, vec![a, b]);
    runner
        .state_mut()
        .tracked_object_sets
        .insert(quantity, vec![c]);
    runner.state_mut().next_tracked_set_id = 3;

    let mut whole_runner = GameRunner::from_state(runner.state().clone());
    whole_runner.cast(entire).resolve();
    assert_priority(&whole_runner);
    assert!(!on_battlefield(&whole_runner, a));
    assert!(!on_battlefield(&whole_runner, b));
    assert!(on_battlefield(&whole_runner, c));

    runner.cast(spell).resolve();
    assert_choose_one(&mut runner, a, b);
    assert!(on_battlefield(&runner, c));
}

#[test]
fn sacrifice_last_created_count_can_read_a_different_population() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let producer = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Raise the Alarm",
            true,
            "Create two 1/1 white Soldier creature tokens.",
        )
        .id();
    let quantity_object = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    runner.cast(producer).resolve();
    assert_priority(&runner);
    let [a, b] = runner.state().last_created_token_ids[..] else {
        panic!("expected two Soldiers");
    };

    // The legacy count path uses the LastCreated population as its choice
    // pool when there are no explicit objects on the resolving ability.
    let counted = ResolvedAbility::new(
        Effect::Sacrifice {
            target: TargetFilter::LastCreated,
            count: counted_by(TargetFilter::SpecificObject {
                id: quantity_object,
            }),
            min_count: 0,
        },
        vec![],
        quantity_object,
        P0,
    );
    let mut whole_runner = GameRunner::from_state(runner.state().clone());
    // A delayed LastCreated cleanup carries the installed cohort in targets.
    let entire = ResolvedAbility::new(
        Effect::Sacrifice {
            target: TargetFilter::LastCreated,
            count: SacrificeSelection::EntireReferent,
            min_count: 0,
        },
        vec![TargetRef::Object(a), TargetRef::Object(b)],
        quantity_object,
        P0,
    );
    engine::game::effects::sacrifice::resolve(whole_runner.state_mut(), &entire, &mut Vec::new())
        .expect("resolve whole sacrifice");
    assert_priority(&whole_runner);
    assert!(!on_battlefield(&whole_runner, a));
    assert!(!on_battlefield(&whole_runner, b));
    assert!(on_battlefield(&whole_runner, quantity_object));

    engine::game::effects::sacrifice::resolve(runner.state_mut(), &counted, &mut Vec::new())
        .expect("resolve counted sacrifice");
    assert_choose_one(&mut runner, a, b);
    assert!(on_battlefield(&runner, quantity_object));
}
