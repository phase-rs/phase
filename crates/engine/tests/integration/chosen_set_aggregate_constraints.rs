use engine::ai_support::{
    legal_actions, legal_actions_full, validated_candidate_actions_for_semantic_owner,
    DISTINCT_NAME_CANDIDATE_CAP,
};
use engine::database::card_db::CardDatabase;
use engine::game::ability_utils::WalkOp;
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::perf_counters::{completion_walk_work_snapshot, signed_pool_visits_snapshot};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{AbilityDefinition, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

fn fixture() -> &'static CardDatabase {
    crate::support::shared_card_db().expect("integration card fixture")
}

fn mana_units(mana: &[(ManaType, usize)]) -> Vec<ManaUnit> {
    mana.iter()
        .flat_map(|&(color, count)| {
            (0..count).map(move |_| ManaUnit::new(color, ObjectId(0), false, vec![]))
        })
        .collect()
}

fn scenario(mana: &[(ManaType, usize)]) -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_mana_pool(P0, mana_units(mana));
    scenario
}

fn hand(scenario: &mut GameScenario, name: &str) -> ObjectId {
    scenario.add_real_card(P0, name, Zone::Hand, fixture())
}

fn grave(scenario: &mut GameScenario, name: &str) -> ObjectId {
    scenario.add_real_card(P0, name, Zone::Graveyard, fixture())
}

fn begin_cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
}

fn offered_targets(runner: &GameRunner) -> &[TargetRef] {
    let WaitingFor::TargetSelection {
        player: P0,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the caster's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    &selection.current_legal_targets
}

fn choose(target: ObjectId) -> GameAction {
    GameAction::ChooseTarget {
        target: Some(TargetRef::Object(target)),
    }
}

fn assert_zone(runner: &GameRunner, id: ObjectId, zone: Zone) {
    assert_eq!(runner.state().objects[&id].zone, zone);
}

fn assert_complete(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn reunion_signed_total_accepts_both_orders_and_rejects_over_budget_completion() {
    for large_first in [true, false] {
        let mut setup = scenario(&[(ManaType::White, 7)]);
        let reunion = hand(&mut setup, "Reunion of the House");
        let large = grave(&mut setup, "Ghalta, Primal Hunger");
        let first_negative = grave(&mut setup, "Char-Rumbler");
        let second_negative = grave(&mut setup, "Char-Rumbler");
        let mut runner = setup.build();
        begin_cast(&mut runner, reunion);

        // CR 107.1b + CR 601.2c: 12 - 1 - 1 is legal in either order.
        let order = if large_first {
            [large, first_negative, second_negative]
        } else {
            [first_negative, second_negative, large]
        };
        for (index, target) in order.into_iter().enumerate() {
            assert!(offered_targets(&runner).contains(&TargetRef::Object(target)));
            runner.act(choose(target)).unwrap();
            if index == 0 && large_first {
                assert!(runner
                    .act(GameAction::ChooseTarget { target: None })
                    .is_err());
            }
        }
        assert_eq!(runner.state().stack.len(), 1);
        runner.resolve_top();
        for target in order {
            assert_zone(&runner, target, Zone::Battlefield);
        }
        assert_zone(&runner, reunion, Zone::Exile);
        assert_complete(&runner);
    }
}

#[test]
fn reunion_offers_yargle_within_bounded_completion_work() {
    for large_first in [true, false] {
        let mut setup = GameScenario::new_with_format(FormatConfig::legacy(), 2, 42);
        setup
            .at_phase(Phase::PreCombatMain)
            .with_mana_pool(P0, mana_units(&[(ManaType::White, 7)]));
        let reunion = hand(&mut setup, "Reunion of the House");
        let yargle = grave(&mut setup, "Yargle and Multani");
        let negatives = ["Char-Rumbler", "Spinal Parasite"]
            .into_iter()
            .flat_map(|name| (0..4).map(move |_| name))
            .map(|name| grave(&mut setup, name))
            .collect::<Vec<_>>();
        for name in [
            "Ornithopter",
            "Phyrexian Walker",
            "Kobolds of Kher Keep",
            "Crimson Kobolds",
            "Crookshank Kobolds",
        ] {
            for _ in 0..4 {
                grave(&mut setup, name);
            }
        }
        let mut runner = setup.build();
        let recursive_entry = WalkOp::RecursiveEntry as usize;
        let before = completion_walk_work_snapshot().per_op[recursive_entry];
        begin_cast(&mut runner, reunion);
        let work = completion_walk_work_snapshot().per_op[recursive_entry] - before;
        assert!(offered_targets(&runner).contains(&TargetRef::Object(yargle)));
        assert!(work < 50, "target prompt took {work} recursive entries");

        // CR 107.1b + CR 601.2c: all eight negatives are needed to reach 10.
        let mut order = negatives;
        order.insert(if large_first { 0 } else { order.len() }, yargle);
        for (index, &target) in order.iter().enumerate() {
            assert!(offered_targets(&runner).contains(&TargetRef::Object(target)));
            runner.act(choose(target)).unwrap();
            if large_first && index == 7 {
                offered_targets(&runner);
                assert!(runner
                    .act(GameAction::ChooseTarget { target: None })
                    .is_err());
            }
        }
        offered_targets(&runner);
        runner
            .act(GameAction::ChooseTarget { target: None })
            .unwrap();
        assert_eq!(runner.state().stack.len(), 1);
        assert_eq!(
            runner.state().stack[0].ability().unwrap().targets,
            order.into_iter().map(TargetRef::Object).collect::<Vec<_>>()
        );
        runner.resolve_top();
        assert_zone(&runner, yargle, Zone::Battlefield);
        assert_zone(&runner, reunion, Zone::Exile);
        assert_complete(&runner);
    }
}

#[test]
fn reunion_finishes_signed_targeting_with_bounded_pool_work() {
    let mut setup = GameScenario::new_with_format(FormatConfig::legacy(), 2, 42);
    setup
        .at_phase(Phase::PreCombatMain)
        .with_mana_pool(P0, mana_units(&[(ManaType::White, 7)]));
    let reunion = hand(&mut setup, "Reunion of the House");
    let apostles: Vec<_> = (0..400)
        .map(|_| grave(&mut setup, "Shadowborn Apostle"))
        .collect();
    let targets = [
        grave(&mut setup, "Ghalta, Primal Hunger"),
        grave(&mut setup, "Char-Rumbler"),
        grave(&mut setup, "Char-Rumbler"),
    ];
    let mut runner = setup.build();
    let pool_before = signed_pool_visits_snapshot();
    let walk_before = completion_walk_work_snapshot();
    begin_cast(&mut runner, reunion);

    // CR 107.1b + CR 601.2c: 12 - 1 - 1 reaches exactly 10.
    let recursive_entry = WalkOp::RecursiveEntry as usize;
    let choice_frames = targets.map(|target| {
        assert!(offered_targets(&runner).contains(&TargetRef::Object(target)));
        let before = completion_walk_work_snapshot().per_op[recursive_entry];
        runner.act(choose(target)).unwrap();
        completion_walk_work_snapshot().per_op[recursive_entry] - before
    });
    let pool_after = signed_pool_visits_snapshot();
    let build_visits = pool_after.build - pool_before.build;
    let merge_visits = pool_after.merge - pool_before.merge;
    let walk_after = completion_walk_work_snapshot();
    let walk_work =
        WalkOp::ALL.map(|op| walk_after.per_op[op as usize] - walk_before.per_op[op as usize]);
    assert!(build_visits > 0 && merge_visits > 0);
    assert!(
        build_visits + merge_visits < 1_400_000,
        "signed targeting visited {build_visits} pool entries during construction and {merge_visits} during lookup"
    );
    assert!(walk_work[recursive_entry] > 0);
    assert!(walk_work.into_iter().sum::<u32>() < 4_000);
    assert!(choice_frames[2] < 10);

    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(
        runner.state().stack[0].ability().unwrap().targets,
        targets.map(TargetRef::Object)
    );
    runner.resolve_top();
    for target in targets {
        assert_zone(&runner, target, Zone::Battlefield);
    }
    for apostle in apostles {
        assert_zone(&runner, apostle, Zone::Graveyard);
    }
    assert_zone(&runner, reunion, Zone::Exile);
    assert_complete(&runner);
}

#[test]
fn reunion_prunes_over_cap_prefix_without_opposing_graveyard_negatives() {
    let mut setup = GameScenario::new_with_format(FormatConfig::legacy(), 2, 42);
    setup
        .at_phase(Phase::PreCombatMain)
        .with_mana_pool(P0, mana_units(&[(ManaType::White, 7)]));
    let reunion = hand(&mut setup, "Reunion of the House");
    let large = grave(&mut setup, "Ghalta, Primal Hunger");
    let mut zeros = Vec::new();
    for name in ["Ornithopter", "Phyrexian Walker", "Kobolds of Kher Keep"] {
        for _ in 0..4 {
            zeros.push(grave(&mut setup, name));
        }
    }
    for _ in 0..2 {
        setup.add_real_card(P1, "Char-Rumbler", Zone::Graveyard, fixture());
    }
    let mut runner = setup.build();
    let recursive_entry = WalkOp::RecursiveEntry as usize;
    let before = completion_walk_work_snapshot().per_op[recursive_entry];
    begin_cast(&mut runner, reunion);
    let work = completion_walk_work_snapshot().per_op[recursive_entry] - before;

    let candidates = offered_targets(&runner);
    assert_eq!(candidates.len(), zeros.len());
    assert!(zeros
        .iter()
        .all(|&id| candidates.contains(&TargetRef::Object(id))));
    assert!(!candidates.contains(&TargetRef::Object(large)));
    assert!(work < 100, "target prompt took {work} recursive entries");
}

#[test]
fn oversimplify_adds_no_counters_for_tarmogoyf_after_black_suns_zenith() {
    let mut setup = scenario(&[
        (ManaType::Black, 2),
        (ManaType::Green, 1),
        (ManaType::Blue, 1),
        (ManaType::Colorless, 4),
    ]);
    let zenith = hand(&mut setup, "Black Sun's Zenith");
    let oversimplify = hand(&mut setup, "Oversimplify");
    let forest = grave(&mut setup, "Forest");
    let goyf = setup.add_real_card(P0, "Tarmogoyf", Zone::Battlefield, fixture());
    let mut runner = setup.build();

    runner.cast(zenith).x(1).resolve();
    assert_zone(&runner, zenith, Zone::Library);
    assert_zone(&runner, forest, Zone::Graveyard);
    let creature = &runner.state().objects[&goyf];
    assert_eq!(
        creature
            .counters(Reader::Outside)
            .get(&CounterType::Minus1Minus1),
        Some(&1)
    );
    assert_eq!(
        (
            creature.power(Reader::Outside),
            creature.toughness(Reader::Outside)
        ),
        (Some(0), Some(1))
    );

    let outcome = runner.cast(oversimplify).resolve();
    assert!(outcome.events().iter().any(|event| matches!(
        event,
        GameEvent::ZoneChanged { object_id, from: Some(Zone::Battlefield), to: Zone::Exile, record }
            if *object_id == goyf && (record.power.read(Reader::Outside), record.toughness.read(Reader::Outside)) == (Some(0), Some(1))
    )));
    let fractals: Vec<_> = outcome
        .events()
        .iter()
        .filter_map(|event| match event {
            GameEvent::TokenCreated {
                object_id,
                name,
                source_id,
            } if name == "Fractal Token" && *source_id == oversimplify => Some(*object_id),
            _ => None,
        })
        .collect();
    assert_eq!(fractals.len(), 2);
    for fractal in fractals {
        assert!(!outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::CounterAdded { object_id, counter_type: CounterType::Plus1Plus1, .. }
                if *object_id == fractal
        )));
        assert!(outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { object_id, from: Some(Zone::Battlefield), to: Zone::Graveyard, .. }
                if *object_id == fractal
        )));
    }
    assert_zone(&runner, goyf, Zone::Exile);
    let creature = &runner.state().objects[&goyf];
    assert_eq!(
        creature.power(Reader::Outside),
        creature.copiable_base_power(Reader::Outside)
    );
    assert_complete(&runner);
}

#[test]
fn reunion_rechecks_live_graveyard_cda_before_return_or_self_exile() {
    let mut setup = scenario(&[(ManaType::White, 7)]);
    setup.with_mana_pool(P1, mana_units(&[(ManaType::Black, 1)]));
    let reunion = hand(&mut setup, "Reunion of the House");
    let first_ritual = setup.add_real_card(P1, "Dark Ritual", Zone::Hand, fixture());
    let response = setup.add_real_card(P1, "Dark Ritual", Zone::Hand, fixture());
    let lord = grave(&mut setup, "Lord of Extinction");
    let giant = grave(&mut setup, "Hill Giant");
    for _ in 0..4 {
        grave(&mut setup, "Forest");
    }
    let mut runner = setup.build();
    // CR 208.2a + CR 604.3: update Lord's graveyard CDA through a real
    // zone transition before announcing Reunion.
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(first_ritual).commit();
    runner.resolve_top();
    assert_zone(&runner, first_ritual, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&lord].power(Reader::Outside),
        Some(7)
    );
    runner.cast(reunion).target_objects(&[lord, giant]).commit();
    assert_eq!(runner.state().stack.len(), 1);
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(response).commit();
    assert_eq!(runner.state().stack.len(), 2);
    runner.resolve_top();
    assert_zone(&runner, response, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&lord].power(Reader::Outside),
        Some(8)
    );
    assert_eq!(runner.state().stack.len(), 1);

    // CR 608.2b: the new total is 11. Both targets are illegal together.
    runner.resolve_top();
    for id in [lord, giant, reunion] {
        assert_zone(&runner, id, Zone::Graveyard);
    }
    assert_complete(&runner);
}

fn assert_concealed_pt(runner: &GameRunner, card: ObjectId) {
    let view = filter_state_for_viewer(runner.state(), P1);
    let snapshot = serde_json::to_value(&view).unwrap();
    let id = card.0.to_string();
    let object = snapshot["objects"].get(&id).expect("projected card");
    for field in [
        "power",
        "toughness",
        "layer_base_power",
        "layer_base_toughness",
    ] {
        assert!(object[field].is_null(), "projected {field} for card {id}");
    }
    assert!(
        snapshot["attribution"].get(&id).is_none(),
        "projected attribution for card {id}"
    );
}

#[test]
fn hidden_grist_redacts_layer_base_pt_and_attribution() {
    let mut setup = scenario(&[(ManaType::Black, 1)]);
    let grist = hand(&mut setup, "Grist, the Hunger Tide");
    let ritual = hand(&mut setup, "Dark Ritual");
    let mut runner = setup.build();

    runner.cast(ritual).resolve();
    assert_zone(&runner, ritual, Zone::Graveyard);
    assert_complete(&runner);
    assert_zone(&runner, grist, Zone::Hand);

    let state = runner.state();
    let object = &state.objects[&grist];
    assert_eq!(
        (
            object.layer_base_power(Reader::Outside),
            object.layer_base_toughness(Reader::Outside)
        ),
        (Some(1), Some(1))
    );
    assert!(state.attribution.contains_key(&grist));
    assert_concealed_pt(&runner, grist);
}

#[test]
fn hidden_zones_do_not_materialize_or_publish_pt_cdas() {
    let mut setup = scenario(&[(ManaType::Black, 1)]);
    let in_hand = hand(&mut setup, "Tarmogoyf");
    let in_library = setup.add_real_card(P0, "Tarmogoyf", Zone::Library, fixture());
    let in_graveyard = grave(&mut setup, "Tarmogoyf");
    grave(&mut setup, "Forest");
    let ritual = hand(&mut setup, "Dark Ritual");
    let mut runner = setup.build();
    runner.cast(ritual).resolve();
    assert_zone(&runner, ritual, Zone::Graveyard);
    assert_complete(&runner);

    // The same layer refresh sees land, creature and instant in the graveyard.
    let public = &runner.state().objects[&in_graveyard];
    assert_eq!(
        (
            public.power(Reader::Outside),
            public.toughness(Reader::Outside)
        ),
        (Some(3), Some(4))
    );
    for (card, zone) in [(in_hand, Zone::Hand), (in_library, Zone::Library)] {
        assert_zone(&runner, card, zone);
        let object = &runner.state().objects[&card];
        assert_eq!(
            (
                object.power(Reader::Outside),
                object.toughness(Reader::Outside)
            ),
            (
                object.copiable_base_power(Reader::Outside),
                object.copiable_base_toughness(Reader::Outside)
            )
        );
        assert!(!runner.state().attribution.contains_key(&card));
        assert_concealed_pt(&runner, card);
    }
}

#[test]
fn courier_exile_does_not_materialize_face_down_pt_cda() {
    let mut setup = scenario(&[]);
    setup.add_basic_land(P0, ManaColor::Black);
    let courier = setup.add_real_card(P0, "Bomat Courier", Zone::Battlefield, fixture());
    let goyf = setup.add_real_card(P0, "Tarmogoyf", Zone::Library, fixture());
    let ritual = hand(&mut setup, "Dark Ritual");
    grave(&mut setup, "Forest");
    let mut runner = setup.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(courier, AttackTarget::Player(P1))])
        .unwrap();
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    assert_zone(&runner, goyf, Zone::Exile);
    assert!(runner.state().objects[&goyf].face_down);
    runner.cast(ritual).resolve();
    assert_zone(&runner, ritual, Zone::Graveyard);
    assert_complete(&runner);

    let object = &runner.state().objects[&goyf];
    assert_eq!(
        (
            object.power(Reader::Outside),
            object.toughness(Reader::Outside)
        ),
        (
            object.copiable_base_power(Reader::Outside),
            object.copiable_base_toughness(Reader::Outside)
        )
    );
    assert!(!runner.state().attribution.contains_key(&goyf));
    assert_concealed_pt(&runner, goyf);
}

#[test]
fn face_up_exile_does_not_materialize_pt_cda() {
    let mut setup = scenario(&[(ManaType::White, 4)]);
    grave(&mut setup, "Forest");
    let goyf = setup.add_real_card(P0, "Tarmogoyf", Zone::Battlefield, fixture());
    let swords = hand(&mut setup, "Swords to Plowshares");
    let patch_up = hand(&mut setup, "Patch Up");
    let mut runner = setup.build();

    runner.cast(swords).target_object(goyf).resolve();
    assert_zone(&runner, goyf, Zone::Exile);
    assert!(!runner.state().objects[&goyf].face_down);
    let object = &runner.state().objects[&goyf];
    assert_eq!(
        (
            object.power(Reader::Outside),
            object.toughness(Reader::Outside)
        ),
        (
            object.copiable_base_power(Reader::Outside),
            object.copiable_base_toughness(Reader::Outside)
        )
    );
    assert!(!runner.state().attribution.contains_key(&goyf));
    // Patch Up can return zero cards and adds sorcery to the graveyard.
    runner.cast(patch_up).resolve();
    assert_zone(&runner, patch_up, Zone::Graveyard);
    let object = &runner.state().objects[&goyf];
    assert_eq!(
        (
            object.power(Reader::Outside),
            object.toughness(Reader::Outside)
        ),
        (
            object.copiable_base_power(Reader::Outside),
            object.copiable_base_toughness(Reader::Outside)
        )
    );
    assert!(!runner.state().attribution.contains_key(&goyf));
    assert_complete(&runner);
}

#[test]
fn legacy_total_mana_value_rejects_over_cap_targets() {
    let mut setup = scenario(&[(ManaType::White, 3)]);
    let face = fixture().get_face_by_name("Patch Up").unwrap();
    let mut wire = serde_json::to_value(&face.abilities[0]).unwrap();
    wire["target_constraints"] = serde_json::json!([{
        "type": "TotalManaValue", "comparator": "LE", "value": {"type": "Fixed", "value": 3}
    }]);
    let ability: AbilityDefinition = serde_json::from_value(wire).unwrap();
    let patch_up = setup
        .add_spell_to_hand(P0, "Patch Up", false)
        .with_mana_cost(face.mana_cost.clone())
        .with_ability_definition(ability)
        .id();
    let first_bear = grave(&mut setup, "Grizzly Bears");
    let ornithopter = grave(&mut setup, "Ornithopter of Paradise");
    let elves = grave(&mut setup, "Llanowar Elves");
    let mut runner = setup.build();

    begin_cast(&mut runner, patch_up);
    assert!(offered_targets(&runner).contains(&TargetRef::Object(ornithopter)));
    runner.act(choose(first_bear)).unwrap();
    // The pair has power 2 and mana value 4. Only the latter exceeds the cap.
    assert!(runner.act(choose(ornithopter)).is_err());
    assert!(offered_targets(&runner).contains(&TargetRef::Object(elves)));
    runner.act(choose(elves)).unwrap();
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget { target: None })
            .unwrap();
    }
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    assert_zone(&runner, first_bear, Zone::Battlefield);
    assert_zone(&runner, elves, Zone::Battlefield);
    assert_zone(&runner, ornithopter, Zone::Graveyard);
    assert_complete(&runner);
}

#[test]
fn agadeem_uses_announced_x_for_distinct_creature_mana_values() {
    let mut setup = scenario(&[(ManaType::Black, 6)]);
    let agadeem = hand(&mut setup, "Agadeem's Awakening");
    let zero = grave(&mut setup, "Memnite");
    // CR 107.3g: the X in Hangarback Walker’s own mana cost is zero here.
    let duplicate_zero = grave(&mut setup, "Hangarback Walker");
    let one = grave(&mut setup, "Llanowar Elves");
    let two = grave(&mut setup, "Grizzly Bears");
    let three = grave(&mut setup, "Centaur Courser");
    let high = grave(&mut setup, "Hill Giant");
    let noncreature = grave(&mut setup, "Lightning Greaves");
    let opposing = setup.add_real_card(P1, "Soul Warden", Zone::Graveyard, fixture());
    let mut runner = setup.build();

    begin_cast(&mut runner, agadeem);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseXValue { player: P0, .. }
    ));
    runner.act(GameAction::ChooseX { value: 3 }).unwrap();
    // CR 601.2c + CR 202.3: X bounds each object, and only your creature cards qualify.
    assert!(offered_targets(&runner).contains(&TargetRef::Object(duplicate_zero)));
    for id in [high, noncreature, opposing] {
        assert!(!offered_targets(&runner).contains(&TargetRef::Object(id)));
        assert!(runner.act(choose(id)).is_err());
    }
    runner.act(choose(zero)).unwrap();
    assert!(!offered_targets(&runner).contains(&TargetRef::Object(duplicate_zero)));
    assert!(runner.act(choose(duplicate_zero)).is_err());
    for id in [one, two, three] {
        assert!(offered_targets(&runner).contains(&TargetRef::Object(id)));
        runner.act(choose(id)).unwrap();
    }
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget { target: None })
            .unwrap();
    }
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    for id in [zero, one, two, three] {
        assert_zone(&runner, id, Zone::Battlefield);
    }
    for id in [duplicate_zero, high, noncreature, opposing] {
        assert_zone(&runner, id, Zone::Graveyard);
    }
    assert_complete(&runner);
}

#[test]
fn eerie_chooses_on_resolution_and_returns_the_set_together() {
    for choose_empty in [true, false] {
        let mut setup = scenario(&[
            (ManaType::White, 2),
            (ManaType::Black, 3),
            (ManaType::Green, 2),
        ]);
        let eerie = hand(&mut setup, "Eerie Ultimatum");
        let forests = (0..24)
            .map(|_| grave(&mut setup, "Forest"))
            .collect::<Vec<_>>();
        let bear = grave(&mut setup, "Grizzly Bears");
        let warden = grave(&mut setup, "Soul Warden");
        let bolt = grave(&mut setup, "Lightning Bolt");
        let mut runner = setup.build();

        // CR 115.10a + CR 608.2d: the cast commits without a target prompt.
        begin_cast(&mut runner, eerie);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        let entry = runner.state().stack.back().expect("Eerie is on the stack");
        assert_eq!(entry.source_id, eerie);
        assert!(entry.ability().unwrap().targets.is_empty());
        runner.resolve_top();
        let WaitingFor::ChooseFromZoneChoice {
            player: P0,
            cards,
            up_to: true,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected a resolution selection, got {:?}",
                runner.state().waiting_for
            );
        };
        assert!(cards.contains(&warden));
        assert!(cards.contains(&bear));
        assert!(forests.iter().all(|forest| cards.contains(forest)));
        assert!(!cards.contains(&bolt));

        // A Forest copy beyond the bounded combination pool still gets a singleton.
        assert!(cards[..12].iter().all(|card| forests.contains(card)));
        let singleton_beyond_cap = cards[12];

        // CR 201.2b: a same-name pair is illegal even though each card is offered.
        assert!(runner
            .act(GameAction::SelectCards {
                cards: forests[..2].to_vec()
            })
            .is_err());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ));
        let offered = legal_actions(runner.state());
        assert!(offered.iter().any(|action| matches!(
            action, GameAction::SelectCards { cards }
                if cards.len() == 3 && cards.contains(&warden) && cards.contains(&bear)
                    && cards.iter().any(|id| forests.contains(id))
        )));
        assert!(offered.iter().any(|action| matches!(
            action, GameAction::SelectCards { cards } if cards.as_slice() == [singleton_beyond_cap]
        )));
        runner
            .act(GameAction::SelectCards {
                cards: if choose_empty {
                    vec![]
                } else {
                    vec![bear, warden, forests[0]]
                },
            })
            .unwrap();
        if choose_empty {
            assert_zone(&runner, bear, Zone::Graveyard);
            assert_zone(&runner, forests[0], Zone::Graveyard);
            assert_zone(&runner, warden, Zone::Graveyard);
            assert_eq!(runner.life(P0), 20);
        } else {
            assert_zone(&runner, bear, Zone::Battlefield);
            assert_zone(&runner, forests[0], Zone::Battlefield);
            assert_zone(&runner, warden, Zone::Battlefield);
            // CR 603.6a: the co-entering Warden sees Bears enter even when Bears
            // was selected first.
            runner.advance_until_stack_empty();
            assert_eq!(runner.life(P0), 21);
        }
        assert_zone(&runner, forests[1], Zone::Graveyard);
        assert_zone(&runner, bolt, Zone::Graveyard);
        assert_zone(&runner, eerie, Zone::Graveyard);
        assert_complete(&runner);
    }
}

#[test]
fn eerie_ai_preserves_the_last_bounded_pair() {
    let mut setup = scenario(&[
        (ManaType::White, 2),
        (ManaType::Black, 3),
        (ManaType::Green, 2),
    ]);
    setup.with_life(P1, 1);
    let eerie = hand(&mut setup, "Eerie Ultimatum");
    let pool = [
        "Plains",
        "Island",
        "Swamp",
        "Mountain",
        "Forest",
        "Impact Tremors",
        "Wastes",
        "Ancient Tomb",
        "City of Brass",
        "Mana Confluence",
        "Shivan Reef",
        "Grizzly Bears",
        "Abyssal Persecutor",
    ]
    .map(|name| grave(&mut setup, name));
    let mut runner = setup.build();
    begin_cast(&mut runner, eerie);
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    let WaitingFor::ChooseFromZoneChoice {
        player: P0, cards, ..
    } = &runner.state().waiting_for
    else {
        panic!("expected Eerie's resolution choice");
    };
    assert_eq!(cards.as_slice(), &pool);
    let candidates = validated_candidate_actions_for_semantic_owner(runner.state(), P0);
    assert!(candidates.len() <= DISTINCT_NAME_CANDIDATE_CAP);
    // CR 603.6a + CR 101.2: Tremors sees Bears enter, and leaving Persecutor
    // in the graveyard allows the opponent to lose.
    let pair = candidates
        .into_iter()
        .find(|candidate| {
            matches!(
                &candidate.action, GameAction::SelectCards { cards }
                    if cards.len() == 2 && cards.contains(&pool[5]) && cards.contains(&pool[11])
            )
        })
        .expect("the last generated pair survives the cap");
    runner.act(pair.action).unwrap();
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    ));
}

#[test]
fn eerie_ai_offers_a_winning_full_pool_choice_when_the_sample_has_pairs() {
    let mut setup = scenario(&[
        (ManaType::White, 2),
        (ManaType::Black, 3),
        (ManaType::Green, 2),
    ]);
    setup.with_life(P1, 1);
    let eerie = hand(&mut setup, "Eerie Ultimatum");
    let mut lands = vec![grave(&mut setup, "Island")];
    lands.extend((0..11).map(|_| grave(&mut setup, "Forest")));
    let lagac = grave(&mut setup, "Spitfire Lagac");
    let mut runner = setup.build();
    begin_cast(&mut runner, eerie);
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    let WaitingFor::ChooseFromZoneChoice {
        player: P0, cards, ..
    } = &runner.state().waiting_for
    else {
        panic!("expected Eerie's resolution choice");
    };
    assert!(cards
        .iter()
        .copied()
        .eq(lands.iter().copied().chain([lagac])));

    let candidates = validated_candidate_actions_for_semantic_owner(runner.state(), P0);
    assert!(candidates.len() <= DISTINCT_NAME_CANDIDATE_CAP);
    // CR 201.2b: Island and Forest have different names, so the bounded sample
    // contains Island, the first Forest, and Lagac as representatives.
    assert!(candidates.iter().any(|candidate| matches!(
        &candidate.action, GameAction::SelectCards { cards }
            if cards.len() == 2 && cards.contains(&lands[0]) && cards.contains(&lands[1])
    )));
    let winning = candidates
        .into_iter()
        .find(|candidate| {
            matches!(
                &candidate.action, GameAction::SelectCards { cards }
                    if cards.contains(&lagac) && cards.iter().any(|id| lands.contains(id))
            )
        })
        .expect("the representative sample includes Lagac and a land");
    runner.act(winning.action).unwrap();
    // CR 603.6a: the co-entering Lagac sees the lands enter.
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    ));
}

#[test]
fn eerie_ai_samples_lagac_with_a_land_after_a_duplicate_name() {
    let mut setup = scenario(&[
        (ManaType::White, 2),
        (ManaType::Black, 3),
        (ManaType::Green, 2),
    ]);
    setup.with_life(P1, 1);
    let eerie = hand(&mut setup, "Eerie Ultimatum");
    let lands = [
        "Forest",
        "Forest",
        "Island",
        "Swamp",
        "Plains",
        "Mountain",
        "Wastes",
        "Snow-Covered Forest",
        "Snow-Covered Island",
        "Snow-Covered Swamp",
        "Snow-Covered Plains",
        "Snow-Covered Mountain",
    ]
    .map(|name| grave(&mut setup, name));
    let lagac = grave(&mut setup, "Spitfire Lagac");
    let mut runner = setup.build();
    begin_cast(&mut runner, eerie);
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    let WaitingFor::ChooseFromZoneChoice {
        player: P0, cards, ..
    } = &runner.state().waiting_for
    else {
        panic!("expected Eerie's resolution choice");
    };
    assert!(cards.iter().copied().eq(lands.into_iter().chain([lagac])));

    let candidates = validated_candidate_actions_for_semantic_owner(runner.state(), P0);
    assert!(candidates.len() <= DISTINCT_NAME_CANDIDATE_CAP);
    // CR 201.2b: The two Forests share a name, while Lagac and a land can
    // be chosen together.
    let winning = candidates
        .into_iter()
        .find(|candidate| {
            matches!(
                &candidate.action, GameAction::SelectCards { cards }
                    if cards.contains(&lagac) && cards.iter().any(|id| lands.contains(id))
            )
        })
        .expect("the bounded candidates include Lagac with a land");
    runner.act(winning.action).unwrap();
    // CR 603.6a: Lagac sees the co-entering land.
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    ));
}

#[test]
fn eerie_ai_offers_a_winning_singleton_in_the_last_slot() {
    let mut setup = scenario(&[
        (ManaType::White, 2),
        (ManaType::Black, 3),
        (ManaType::Green, 2),
    ]);
    let eerie = hand(&mut setup, "Eerie Ultimatum");
    let lands = [
        "Forest",
        "Forest",
        "Island",
        "Swamp",
        "Plains",
        "Mountain",
        "Wastes",
        "Snow-Covered Forest",
        "Snow-Covered Island",
        "Snow-Covered Swamp",
        "Snow-Covered Plains",
        "Snow-Covered Mountain",
    ]
    .map(|name| grave(&mut setup, name));
    let oracle = grave(&mut setup, "Thassa's Oracle");
    let persecutor = grave(&mut setup, "Abyssal Persecutor");
    let mut runner = setup.build();
    begin_cast(&mut runner, eerie);
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    let WaitingFor::ChooseFromZoneChoice {
        player: P0, cards, ..
    } = &runner.state().waiting_for
    else {
        panic!("expected Eerie's resolution choice");
    };
    assert!(cards
        .iter()
        .copied()
        .eq(lands.into_iter().chain([oracle, persecutor])));
    assert!(runner.state().players[0].library.is_empty());

    let candidates = validated_candidate_actions_for_semantic_owner(runner.state(), P0);
    assert!(candidates.len() <= DISTINCT_NAME_CANDIDATE_CAP);
    // CR 201.2b: The two Forests share a name, so the sample uses one
    // Forest representative and includes Oracle among its singletons.
    // CR 101.2: Returning Persecutor would prevent Oracle's win.
    let winning = candidates
        .into_iter()
        .find(|candidate| {
            matches!(&candidate.action, GameAction::SelectCards { cards } if cards.as_slice() == [oracle])
        })
        .expect("the bounded sample offers Thassa's Oracle alone");
    runner.act(winning.action).unwrap();
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, oracle);
    // CR 104.1: The win ends the duel immediately, preserving the resolving
    // trigger on the terminal stack.
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    ));
}

#[test]
fn eerie_ai_samples_oracle_after_persecutor_and_duplicate_forests() {
    let mut setup = scenario(&[
        (ManaType::White, 2),
        (ManaType::Black, 3),
        (ManaType::Green, 2),
    ]);
    let eerie = hand(&mut setup, "Eerie Ultimatum");
    let pool = [
        "Forest",
        "Forest",
        "Forest",
        "Forest",
        "Island",
        "Swamp",
        "Plains",
        "Mountain",
        "Wastes",
        "Snow-Covered Forest",
        "Snow-Covered Island",
        "Snow-Covered Swamp",
        "Snow-Covered Plains",
        "Snow-Covered Mountain",
        "Abyssal Persecutor",
        "Thassa's Oracle",
    ]
    .map(|name| grave(&mut setup, name));
    let oracle = pool[15];
    let mut runner = setup.build();
    begin_cast(&mut runner, eerie);
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    let WaitingFor::ChooseFromZoneChoice {
        player: P0, cards, ..
    } = &runner.state().waiting_for
    else {
        panic!("expected Eerie's resolution choice");
    };
    assert_eq!(cards.as_slice(), &pool);
    assert!(runner.state().players[0].library.is_empty());

    let candidates = validated_candidate_actions_for_semantic_owner(runner.state(), P0);
    assert!(candidates.len() <= DISTINCT_NAME_CANDIDATE_CAP);
    // CR 201.2b: The four Forests share one name.
    // CR 101.2: Returning Persecutor would prevent Oracle's win.
    let winning = candidates
        .into_iter()
        .find(|candidate| {
            matches!(&candidate.action, GameAction::SelectCards { cards } if cards.as_slice() == [oracle])
        })
        .expect("the bounded sample offers Thassa's Oracle alone");
    runner.act(winning.action).unwrap();
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, oracle);
    // CR 104.1: The game ends as soon as Oracle's trigger awards the win.
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    ));
}

#[test]
fn eerie_ai_samples_lagac_after_twelve_distinct_land_names() {
    let mut setup = scenario(&[
        (ManaType::White, 2),
        (ManaType::Black, 3),
        (ManaType::Green, 2),
    ]);
    setup.with_life(P1, 1);
    let eerie = hand(&mut setup, "Eerie Ultimatum");
    let lands = [
        "Forest",
        "Island",
        "Swamp",
        "Plains",
        "Mountain",
        "Wastes",
        "Snow-Covered Forest",
        "Snow-Covered Island",
        "Snow-Covered Swamp",
        "Snow-Covered Plains",
        "Snow-Covered Mountain",
        "Mana Confluence",
    ]
    .map(|name| grave(&mut setup, name));
    let lagac = grave(&mut setup, "Spitfire Lagac");
    let mut runner = setup.build();
    begin_cast(&mut runner, eerie);
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    let WaitingFor::ChooseFromZoneChoice {
        player: P0, cards, ..
    } = &runner.state().waiting_for
    else {
        panic!("expected Eerie's resolution choice");
    };
    assert!(cards.iter().copied().eq(lands.into_iter().chain([lagac])));

    let candidates = validated_candidate_actions_for_semantic_owner(runner.state(), P0);
    assert!(candidates.len() <= DISTINCT_NAME_CANDIDATE_CAP);
    let winning = candidates
        .into_iter()
        .find(|candidate| {
            matches!(
                &candidate.action, GameAction::SelectCards { cards }
                    if cards.len() == 2 && cards.contains(&lagac)
                        && cards.iter().any(|id| lands.contains(id))
            )
        })
        .expect("the bounded sample offers Lagac with a land");
    runner.act(winning.action).unwrap();
    // CR 603.6a: Lagac sees the co-entering land and deals the lethal point.
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    ));
}

#[test]
fn eerie_ai_offers_the_lethal_valakut_pair() {
    let mut setup = scenario(&[
        (ManaType::White, 2),
        (ManaType::Black, 3),
        (ManaType::Green, 2),
    ]);
    setup.with_life(P1, 5);
    let eerie = hand(&mut setup, "Eerie Ultimatum");
    setup.add_real_card(
        P0,
        "Valakut, the Molten Pinnacle",
        Zone::Battlefield,
        fixture(),
    );
    for _ in 0..4 {
        setup.add_real_card(P0, "Mountain", Zone::Battlefield, fixture());
    }
    let pool = [
        "Plains",
        "Island",
        "Swamp",
        "Forest",
        "Wastes",
        "Mountain",
        "Snow-Covered Mountain",
        "Snow-Covered Plains",
        "Snow-Covered Island",
        "Snow-Covered Swamp",
        "Snow-Covered Forest",
        "Mogg Fanatic",
    ]
    .map(|name| grave(&mut setup, name));
    let mut runner = setup.build();
    begin_cast(&mut runner, eerie);
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    let WaitingFor::ChooseFromZoneChoice {
        player: P0, cards, ..
    } = &runner.state().waiting_for
    else {
        panic!("expected Eerie's resolution choice");
    };
    assert_eq!(cards.as_slice(), &pool);

    let candidates = validated_candidate_actions_for_semantic_owner(runner.state(), P0);
    assert!(candidates.len() <= DISTINCT_NAME_CANDIDATE_CAP);
    let pair = candidates
        .iter()
        .find(|candidate| {
            matches!(&candidate.action, GameAction::SelectCards { cards }
                if cards.len() == 2 && cards.contains(&pool[5]) && cards.contains(&pool[6]))
        })
        .expect("the validated shortlist offers both Mountains together");
    runner.act(pair.action.clone()).unwrap();

    // CR 603.4 + CR 603.6a: Each co-entering Mountain sees five other Mountains.
    let mut targets_chosen = 0;
    for _ in 0..10 {
        let action = match &runner.state().waiting_for {
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::TriggerTargetSelection { player: P0, .. } => {
                targets_chosen += 1;
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(P1)),
                }
            }
            WaitingFor::OptionalEffectChoice { player: P0, .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.advance_until_stack_empty();
                continue;
            }
            _ => break,
        };
        runner.act(action).unwrap();
    }
    assert_eq!(targets_chosen, 2);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    ));
}

#[test]
fn eerie_ai_offers_the_countered_skullbriar_with_impact_tremors() {
    let mut setup = scenario(&[]);
    setup.with_life(P1, 4);
    let eerie = hand(&mut setup, "Eerie Ultimatum");
    let bolt = hand(&mut setup, "Lightning Bolt");
    let plain = grave(&mut setup, "Skullbriar, the Walking Grave");
    let tremors = grave(&mut setup, "Impact Tremors");
    let countered = setup.add_real_card(
        P0,
        "Skullbriar, the Walking Grave",
        Zone::Battlefield,
        fixture(),
    );
    let mountain = setup.add_basic_land(P0, ManaColor::Red);
    let lands: Vec<_> = [
        "Plains", "Plains", "Swamp", "Swamp", "Swamp", "Forest", "Forest",
    ]
    .into_iter()
    .map(|name| setup.add_real_card(P0, name, Zone::Battlefield, fixture()))
    .collect();
    for player in [P0, P1] {
        setup.add_real_card(player, "Forest", Zone::Library, fixture());
    }
    let mut runner = setup.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(countered, AttackTarget::Player(P1))])
        .unwrap();
    runner.combat_damage();
    // CR 510.2 + CR 603.2: Skullbriar's combat damage triggers its counter.
    assert_eq!(runner.state().players[1].life, 3);
    assert_eq!(
        runner.state().objects[&countered]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&1)
    );

    // CR 704.5g: Bolt deals lethal damage. Skullbriar's text overrides the
    // normal loss of counters when changing zones (CR 101.1 + CR 122.2).
    tap_land_for_mana(&mut runner, mountain);
    runner.cast(bolt).target_object(countered).resolve();
    assert_zone(&runner, countered, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&countered]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&1)
    );
    assert!(runner.state().objects[&plain]
        .counters(Reader::Outside)
        .is_empty());

    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    runner.advance_to_end_step();
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P0);
    for land in lands {
        tap_land_for_mana(&mut runner, land);
    }
    begin_cast(&mut runner, eerie);
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    let WaitingFor::ChooseFromZoneChoice {
        player: P0, cards, ..
    } = &runner.state().waiting_for
    else {
        panic!("expected Eerie's resolution choice");
    };
    assert_eq!(cards.as_slice(), &[plain, tremors, countered]);

    let candidates = validated_candidate_actions_for_semantic_owner(runner.state(), P0);
    assert!(candidates.len() <= DISTINCT_NAME_CANDIDATE_CAP);
    // CR 201.2b: Either Skullbriar can return with Tremors.
    let winning = candidates
        .into_iter()
        .find(|candidate| {
            matches!(&candidate.action, GameAction::SelectCards { cards }
                if cards.len() == 2 && cards.contains(&countered) && cards.contains(&tremors))
        })
        .expect("the candidate list includes the countered Skullbriar with Impact Tremors");
    runner.act(winning.action).unwrap();
    runner.advance_until_stack_empty();
    assert_complete(&runner);
    // CR 603.6a: Tremors sees Skullbriar enter alongside it.
    assert_eq!(runner.state().players[1].life, 2);
    assert_zone(&runner, plain, Zone::Graveyard);

    // CR 702.10b + CR 613.4c: Haste lets the returning Skullbriar attack
    // immediately, and the retained counter makes the attack lethal.
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(countered, AttackTarget::Player(P1))])
        .unwrap();
    runner.combat_damage();
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    // CR 704.5a: The opponent loses at zero life.
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    ));
}

fn tap_land_for_mana(runner: &mut GameRunner, land: ObjectId) {
    let (_, _, mut by_object) = legal_actions_full(runner.state());
    let tap = by_object
        .remove(&land)
        .into_iter()
        .flatten()
        .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
        .expect("basic land can produce mana");
    runner.act(tap).unwrap();
}

#[test]
fn eerie_offers_an_owned_creature_that_died_under_opponent_control() {
    let mut setup = GameScenario::new();
    setup.at_phase(Phase::PostCombatMain);
    let eerie = hand(&mut setup, "Eerie Ultimatum");
    let bear = setup.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, fixture());
    let control_magic = setup.add_real_card(P1, "Control Magic", Zone::Hand, fixture());
    let bolt = setup.add_real_card(P1, "Lightning Bolt", Zone::Hand, fixture());
    for (name, count) in [("Plains", 2), ("Swamp", 3), ("Forest", 2)] {
        for _ in 0..count {
            setup.add_real_card(P0, name, Zone::Battlefield, fixture());
        }
    }
    let islands: Vec<_> = (0..4)
        .map(|_| setup.add_real_card(P1, "Island", Zone::Battlefield, fixture()))
        .collect();
    setup.add_real_card(P1, "Mountain", Zone::Battlefield, fixture());
    for player in [P0, P1] {
        setup.add_real_card(player, "Forest", Zone::Library, fixture());
    }
    let mut runner = setup.build();

    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    for island in islands {
        let (_, _, mut by_object) = legal_actions_full(runner.state());
        let tap = by_object
            .remove(&island)
            .into_iter()
            .flatten()
            .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
            .expect("Island can pay for Control Magic");
        runner.act(tap).unwrap();
    }
    runner.cast(control_magic).target_object(bear).resolve();
    assert_zone(&runner, control_magic, Zone::Battlefield);
    assert_eq!(runner.state().objects[&bear].controller, P1);

    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P0);
    runner.cast(eerie).commit();
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(bolt).target_object(bear).commit();
    assert_eq!(runner.state().stack.len(), 2);
    runner.resolve_top();
    assert_zone(&runner, bolt, Zone::Graveyard);
    assert_zone(&runner, bear, Zone::Graveyard);
    assert_eq!(runner.state().objects[&bear].owner, P0);

    runner.resolve_top();
    let WaitingFor::ChooseFromZoneChoice {
        player: P0, cards, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Eerie's resolution choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(cards.as_slice(), &[bear]);
    runner
        .act(GameAction::SelectCards { cards: vec![bear] })
        .unwrap();
    assert_zone(&runner, bear, Zone::Battlefield);
    assert_eq!(runner.state().objects[&bear].controller, P0);
    assert_complete(&runner);
}

fn open_redirect(runner: &mut GameRunner, redirect: ObjectId, originals: [ObjectId; 2]) {
    let entry_id = runner.state().stack.back().expect("committed original").id;
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(redirect).target_object(entry_id).commit();
    runner.pass_both_players();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P1, .. }
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    let WaitingFor::RetargetChoice {
        player: P1,
        current_targets,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected Redirect's target-change prompt");
    };
    assert_eq!(current_targets, &originals.map(TargetRef::Object));
}

fn change_second_target(replacement: ObjectId) -> GameAction {
    GameAction::RetargetSpell {
        new_targets: vec![None, Some(TargetRef::Object(replacement))],
    }
}

#[test]
fn reunion_redirect_rechecks_the_total_of_the_final_set() {
    let mut setup = scenario(&[(ManaType::White, 7)]);
    setup.with_mana_pool(P1, mana_units(&[(ManaType::Blue, 2)]));
    let reunion = hand(&mut setup, "Reunion of the House");
    let redirect = setup.add_real_card(P1, "Redirect", Zone::Hand, fixture());
    let retained = grave(&mut setup, "Colossal Dreadmaw");
    let original = grave(&mut setup, "Hill Giant");
    let over_budget = grave(&mut setup, "Colossal Dreadmaw");
    let replacement = grave(&mut setup, "Centaur Courser");
    let mut runner = setup.build();
    runner
        .cast(reunion)
        .target_objects(&[retained, original])
        .commit();
    open_redirect(&mut runner, redirect, [retained, original]);

    // CR 115.7d + CR 115.7e: the individually selectable 6-power card
    // cannot join the retained 6-power card.
    assert!(runner.act(change_second_target(over_budget)).is_err());
    runner.act(change_second_target(replacement)).unwrap();
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    assert_zone(&runner, retained, Zone::Battlefield);
    assert_zone(&runner, replacement, Zone::Battlefield);
    assert_zone(&runner, over_budget, Zone::Graveyard);
    assert_zone(&runner, original, Zone::Graveyard);
    assert_zone(&runner, reunion, Zone::Exile);
    assert_complete(&runner);
}

#[test]
fn agadeem_redirect_keeps_x_and_distinctness() {
    let mut setup = scenario(&[(ManaType::Black, 6)]);
    setup.with_mana_pool(P1, mana_units(&[(ManaType::Blue, 2)]));
    let agadeem = hand(&mut setup, "Agadeem's Awakening");
    let redirect = setup.add_real_card(P1, "Redirect", Zone::Hand, fixture());
    let retained = grave(&mut setup, "Llanowar Elves");
    let original = grave(&mut setup, "Grizzly Bears");
    let duplicate = grave(&mut setup, "Elvish Mystic");
    let over_x = grave(&mut setup, "Hill Giant");
    let replacement = grave(&mut setup, "Centaur Courser");
    let mut runner = setup.build();
    runner
        .cast(agadeem)
        .x(3)
        .target_objects(&[retained, original])
        .commit();
    open_redirect(&mut runner, redirect, [retained, original]);

    // CR 115.7d + CR 115.7e: changing a target retains both original restrictions.
    assert!(runner.act(change_second_target(duplicate)).is_err());
    assert!(runner.act(change_second_target(over_x)).is_err());
    runner.act(change_second_target(replacement)).unwrap();
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    assert_zone(&runner, retained, Zone::Battlefield);
    assert_zone(&runner, replacement, Zone::Battlefield);
    for id in [original, duplicate, over_x, agadeem] {
        assert_zone(&runner, id, Zone::Graveyard);
    }
    assert_complete(&runner);
}
