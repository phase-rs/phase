use engine::game::object_reads::Reader;
use std::{path::Path, sync::OnceLock};

use crate::support::shared_card_db;
use engine::database::card_db::CardDatabase;
use engine::game::coverage::card_face_gaps;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::{CounterMatch, CounterType};
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastPaymentMode, CastingVariant, CounterCostChoice, PayCostKind, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const DAWNHAND: &str = "Dawnhand Dissident";

fn parser_db() -> &'static CardDatabase {
    static DB: OnceLock<CardDatabase> = OnceLock::new();
    DB.get_or_init(|| {
        CardDatabase::from_mtgjson(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/mtgjson/test_fixture.json"),
        )
        .expect("raw Oracle fixture")
    })
}

fn db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture")
}

fn board() -> (GameScenario, ObjectId, ObjectId, ObjectId) {
    board_with_shield_counters(1)
}

fn board_with_shield_counters(
    shield_counters: u32,
) -> (GameScenario, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island", "Island"]);
    scenario.with_library_top(P1, &["Island", "Island"]);
    let dawnhand = scenario.add_real_card(P0, DAWNHAND, Zone::Battlefield, parser_db());
    let blight_bearer = scenario.add_real_card(P0, "Phyrexian Walker", Zone::Battlefield, db());
    let shield_bearer = scenario.add_real_card(P0, "Ornithopter", Zone::Battlefield, db());
    scenario.with_counter(shield_bearer, CounterType::Shield, shield_counters);
    (scenario, dawnhand, blight_bearer, shield_bearer)
}

fn exile(runner: &mut GameRunner, dawnhand: ObjectId, card: ObjectId, bearer: ObjectId) {
    let controller = runner.state().objects[&dawnhand].controller;
    runner
        .act(GameAction::ActivateAbility {
            source_id: dawnhand,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the printed graveyard exile ability");
    // A lone legal target is chosen automatically.
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(card)),
            })
            .expect("choose a graveyard card");
    }
    let WaitingFor::BlightChoice {
        player,
        counters,
        creatures,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected Blight 2, got {:?}", runner.state().waiting_for);
    };
    assert_eq!((*player, *counters), (controller, 2));
    assert!(creatures.contains(&bearer));
    runner
        .act(GameAction::SelectCards {
            cards: vec![bearer],
        })
        .expect("pay Blight 2");
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().objects[&card].zone, Zone::Exile);
    assert!(runner.state().objects[&dawnhand].tapped);
}

fn finish_combat_and_reach_end_step(runner: &mut GameRunner) {
    runner.advance_to_combat();
    // CR 805.10b: every living teammate stages a share, so one empty submit
    // only stages the current holder's — keep staging empty shares until the
    // merged (empty) declaration commits and the step moves on.
    for _ in 0..16 {
        if !matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ) {
            break;
        }
        runner.declare_attackers(&[]).expect("declare no attacks");
    }
    runner.advance_to_end_step();
    assert_eq!(
        runner.state().phase,
        Phase::End,
        "{:?}",
        runner.state().waiting_for
    );
}

/// Pass turns until P0's precombat main phase on a later turn. The engine
/// raises no declare-attackers prompt when a player has no creature that can
/// attack, so this steps by main phase and end step instead of by combat.
fn advance_to_next_own_main(runner: &mut GameRunner) {
    let start = runner.state().turn_number;
    for _ in 0..16 {
        let state = runner.state();
        if state.turn_number > start
            && state.active_player == P0
            && state.phase == Phase::PreCombatMain
        {
            return;
        }
        if matches!(state.waiting_for, WaitingFor::DeclareAttackers { .. }) {
            runner.declare_attackers(&[]).expect("declare no attacks");
        } else if state.phase == Phase::PreCombatMain {
            runner.advance_to_phase(Phase::End);
        } else {
            runner.advance_to_phase(Phase::PreCombatMain);
        }
    }
    panic!(
        "never reached P0's next main phase: {:?}",
        runner.state().waiting_for
    );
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

fn offered(runner: &GameRunner, id: ObjectId) -> bool {
    engine::ai_support::legal_actions(runner.state())
        .iter()
        .any(|action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == id))
}

fn pay_counters(runner: &mut GameRunner, blight_bearer: ObjectId, shield_bearer: ObjectId) {
    let WaitingFor::PayCost {
        player,
        kind:
            PayCostKind::RemoveCounter {
                counter_type: CounterMatch::Any,
                count: 3,
                ..
            },
        choices,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected removal of three counters, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert!(choices.contains(&blight_bearer));
    assert!(choices.contains(&shield_bearer));
    runner
        .act(GameAction::ChooseRemoveCounterCostDistribution {
            distribution: vec![
                CounterCostChoice {
                    object_id: blight_bearer,
                    counter_type: CounterType::Minus1Minus1,
                    count: 2,
                },
                CounterCostChoice {
                    object_id: shield_bearer,
                    counter_type: CounterType::Shield,
                    count: 1,
                },
            ],
        })
        .expect("remove three mixed counters from two creatures");
    assert!(runner.state().objects[&blight_bearer]
        .counters(Reader::Outside)
        .is_empty());
    assert!(runner.state().objects[&shield_bearer]
        .counters(Reader::Outside)
        .is_empty());
}

#[test]
fn printed_dawnhand_parses_both_activations_and_static() {
    let face = parser_db()
        .get_face_by_name(DAWNHAND)
        .expect("printed Dawnhand");
    assert!(
        card_face_gaps(face).is_empty(),
        "{:?}",
        card_face_gaps(face)
    );
    let (scenario, dawnhand, _, _) = board();
    let runner = scenario.build();
    let object = &runner.state().objects[&dawnhand];
    assert_eq!(
        object
            .abilities
            .iter()
            .filter(|ability| ability.kind == AbilityKind::Activated)
            .count(),
        2
    );
    assert_eq!(object.static_definitions.len(), 1);
}

#[test]
fn casts_on_a_later_turn_and_pays_mana_and_mixed_counters() {
    let (mut scenario, dawnhand, blight_bearer, shield_bearer) = board();
    let card = scenario.add_real_card(P0, "Myr Retriever", Zone::Graveyard, db());
    let lands = [
        scenario.add_basic_land(P0, ManaColor::Blue),
        scenario.add_basic_land(P0, ManaColor::Blue),
    ];
    let mut runner = scenario.build();
    let initial_turn = runner.state().turn_number;
    exile(&mut runner, dawnhand, card, blight_bearer);
    advance_to_next_own_main(&mut runner);
    assert!(runner.state().turn_number > initial_turn);
    assert_eq!(runner.state().active_player, P0);
    assert!(offered(&runner, card));
    runner
        .act(cast_action(&runner, card, CastPaymentMode::Auto))
        .expect("start playing the linked card");
    pay_counters(&mut runner, blight_bearer, shield_bearer);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&card].zone, Zone::Battlefield);
    assert!(lands.iter().all(|id| runner.state().objects[id].tapped));
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn scourge_exiled_by_dawnhand(
    shield_counters: u32,
) -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let (mut scenario, dawnhand, blight_bearer, shield_bearer) =
        board_with_shield_counters(shield_counters);
    let scourge = scenario.add_real_card(P0, "Eternal Scourge", Zone::Graveyard, db());
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); 3],
    );
    let mut runner = scenario.build();
    exile(&mut runner, dawnhand, scourge, blight_bearer);
    assert_eq!(runner.state().objects[&scourge].zone, Zone::Exile);
    (runner, dawnhand, scourge, blight_bearer, shield_bearer)
}

fn assert_scourge_cast_for_three_mana(runner: &mut GameRunner, scourge: ObjectId) {
    assert_eq!(runner.state().objects[&scourge].zone, Zone::Stack);
    assert!(runner.state().players[P0.0 as usize].mana_pool.is_empty());
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&scourge].zone, Zone::Battlefield);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn scourge_can_cast_itself_when_dawnhands_cost_is_unpayable() {
    let (mut runner, _, scourge, blight_bearer, shield_bearer) = scourge_exiled_by_dawnhand(0);
    assert!(runner.state().objects[&shield_bearer]
        .counters(Reader::Outside)
        .is_empty());
    let blight_counters = runner.state().objects[&blight_bearer]
        .counters(Reader::Outside)
        .clone();
    assert_eq!(blight_counters.get(&CounterType::Minus1Minus1), Some(&2));

    assert!(offered(&runner, scourge));
    runner
        .act(cast_action(&runner, scourge, CastPaymentMode::Auto))
        .expect("cast Eternal Scourge with its own permission");
    assert_scourge_cast_for_three_mana(&mut runner, scourge);
    assert_eq!(
        runner.state().objects[&blight_bearer]
            .counters(Reader::Outside)
            .clone(),
        blight_counters
    );
}

#[test]
fn scourge_can_choose_which_payable_exile_permission_to_use() {
    for use_dawnhand in [false, true] {
        let (mut runner, dawnhand, scourge, blight_bearer, shield_bearer) =
            scourge_exiled_by_dawnhand(1);
        let blight_counters = runner.state().objects[&blight_bearer]
            .counters(Reader::Outside)
            .clone();
        let shield_counters = runner.state().objects[&shield_bearer]
            .counters(Reader::Outside)
            .clone();
        assert_eq!(blight_counters.get(&CounterType::Minus1Minus1), Some(&2));
        assert_eq!(shield_counters.get(&CounterType::Shield), Some(&1));

        assert!(offered(&runner, scourge));
        runner
            .act(cast_action(&runner, scourge, CastPaymentMode::Auto))
            .expect("announce Eternal Scourge");
        let WaitingFor::CastingVariantChoice {
            player,
            object_id,
            options,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("expected both routes, got {:?}", runner.state().waiting_for);
        };
        assert_eq!((*player, *object_id), (P0, scourge));
        assert_eq!(options.len(), 2);
        let own = options
            .iter()
            .position(|option| option.variant == CastingVariant::Normal)
            .expect("Scourge's own normal cast");
        let granted = options.iter().position(|option| {
            matches!(option.variant, CastingVariant::ExilePermission { source, .. } if source == dawnhand)
        }).expect("Dawnhand's linked cast");
        // The menu shows the counter cost on Dawnhand's route only.
        assert!(options[own].additional_cost.is_none());
        assert!(matches!(
            options[granted].additional_cost,
            Some(engine::types::ability::AbilityCost::RemoveCounter { count: 3, .. })
        ));
        runner
            .act(GameAction::ChooseCastingVariant {
                index: if use_dawnhand { granted } else { own },
            })
            .expect("elect the exile permission");
        if use_dawnhand {
            pay_counters(&mut runner, blight_bearer, shield_bearer);
        }
        assert_scourge_cast_for_three_mana(&mut runner, scourge);
        if !use_dawnhand {
            assert_eq!(
                runner.state().objects[&blight_bearer]
                    .counters(Reader::Outside)
                    .clone(),
                blight_counters
            );
            assert_eq!(
                runner.state().objects[&shield_bearer]
                    .counters(Reader::Outside)
                    .clone(),
                shield_counters
            );
        }
    }
}

#[test]
fn azulas_mana_concession_can_make_its_route_the_only_payable_one() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let azula = scenario.add_real_card(P0, "Azula, Cunning Usurper", Zone::Hand, db());
    let griffin = scenario.add_real_card(P0, "Misthollow Griffin", Zone::Battlefield, db());
    scenario.add_real_card(P1, "Myr Retriever", Zone::Graveyard, db());
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    scenario.with_mana_pool(
        P0,
        [
            ManaType::Blue,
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
    let borrowed = runner.state_mut().objects.get_mut(&griffin).unwrap();
    borrowed.base_controller = Some(P1);
    borrowed.controller = P1;
    runner
        .act(cast_action(&runner, azula, CastPaymentMode::Auto))
        .expect("cast Azula using the five floating mana");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&griffin].owner, P0);
    assert_eq!(runner.state().objects[&griffin].zone, Zone::Exile);
    assert!(runner.state().players[P0.0 as usize].mana_pool.is_empty());

    for _ in 0..4 {
        let (_, _, grouped) = engine::ai_support::legal_actions_full(runner.state());
        let tap = grouped
            .into_values()
            .flatten()
            .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
            .expect("an untapped Mountain");
        runner.act(tap).expect("float red mana");
    }
    let pool = &runner.state().players[P0.0 as usize].mana_pool;
    assert_eq!(pool.total(), 4);
    assert_eq!(pool.count_color(ManaType::Red), 4);
    let offer = engine::ai_support::legal_actions(runner.state())
        .into_iter()
        .find(|action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == griffin))
        .expect("Azula lets the red mana pay for the Griffin");
    runner
        .act(offer)
        .expect("cast using the only payable route");
    assert_eq!(runner.state().objects[&griffin].zone, Zone::Stack);
    assert!(runner.state().stack.iter().any(|entry| {
        entry.source_id == griffin && matches!(
            entry.kind,
            StackEntryKind::Spell { casting_variant: CastingVariant::ExilePermission { source, .. }, .. }
                if source == azula
        )
    }));
    assert!(runner.state().players[P0.0 as usize].mana_pool.is_empty());
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&griffin].zone, Zone::Battlefield);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn scourges_own_permission_casts_without_a_variant_prompt() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let scourge = scenario.add_real_card(P0, "Eternal Scourge", Zone::Exile, db());
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); 3],
    );
    let mut runner = scenario.build();

    assert!(offered(&runner, scourge));
    runner
        .act(cast_action(&runner, scourge, CastPaymentMode::Auto))
        .expect("cast with only Scourge's permission");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_scourge_cast_for_three_mana(&mut runner, scourge);
}

fn wrong_supplier_board() -> (GameRunner, ObjectId, ObjectId) {
    let (mut scenario, dawnhand, blight_bearer, _) = board();
    let cauldron = scenario.add_real_card(P0, "Agatha's Soul Cauldron", Zone::Battlefield, db());
    let ooze = scenario.add_real_card(P0, "Scavenging Ooze", Zone::Graveyard, db());
    let paired = scenario.add_real_card(P0, "Ornithopter", Zone::Graveyard, db());
    let granted = scenario.add_real_card(P0, "Phyrexian Walker", Zone::Graveyard, db());
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![])],
    );
    let mut runner = scenario.build();
    runner
        .activate(cauldron, 0)
        .target_objects(&[ooze, dawnhand])
        .resolve();
    assert_eq!(runner.state().objects[&ooze].zone, Zone::Exile);
    let granted_index = runner.state().objects[&dawnhand]
        .granted_abilities_from
        .expect("Cauldron granted the Ooze activation");
    runner
        .activate(dawnhand, granted_index)
        .target_object(granted)
        .resolve();
    assert_eq!(runner.state().objects[&granted].zone, Zone::Exile);
    exile(&mut runner, dawnhand, paired, blight_bearer);
    (runner, paired, granted)
}

#[test]
fn granted_exile_is_excluded_from_cast_offers() {
    let (runner, paired, granted) = wrong_supplier_board();
    let candidates = engine::game::casting::spell_objects_available_to_cast(runner.state(), P0);
    assert!(
        candidates.contains(&paired),
        "the printed exile is enumerated"
    );
    assert!(
        !candidates.contains(&granted),
        "the granted exile is never enumerated"
    );
    assert!(offered(&runner, paired));
    assert!(!offered(&runner, granted));
}

#[test]
fn granted_exile_is_rejected_by_direct_cast_admission() {
    let (mut runner, paired, granted) = wrong_supplier_board();
    assert!(runner
        .act(cast_action(&runner, granted, CastPaymentMode::Auto))
        .is_err());
    assert_eq!(runner.state().objects[&granted].zone, Zone::Exile);
    assert!(runner.state().pending_cast.is_none());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    runner
        .act(cast_action(&runner, paired, CastPaymentMode::Auto))
        .expect("submit the same cast action for the printed supplier's exile");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::PayCost {
            kind: PayCostKind::RemoveCounter { .. },
            ..
        }
    ));
}

#[test]
fn turn_gate_and_normal_spell_timing_both_apply() {
    for (name, castable_in_own_end_step) in [("Faerie Mastermind", true), ("Myr Retriever", false)]
    {
        let (mut scenario, dawnhand, bearer, _) = board();
        let card = scenario.add_real_card(P0, name, Zone::Graveyard, db());
        scenario.add_basic_land(P0, ManaColor::Blue);
        scenario.add_basic_land(P0, ManaColor::Blue);
        let mut runner = scenario.build();
        exile(&mut runner, dawnhand, card, bearer);
        assert!(
            offered(&runner, card),
            "{name} is payable in the main phase"
        );
        finish_combat_and_reach_end_step(&mut runner);
        assert_eq!(offered(&runner, card), castable_in_own_end_step);
        runner.advance_to_phase(Phase::PreCombatMain);
        assert_eq!(runner.state().active_player, P1);
        runner
            .act(GameAction::PassPriority)
            .expect("pass opponent priority");
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { player, .. } if player == P0)
        );
        assert!(!offered(&runner, card));
    }
}

#[test]
fn dawnhand_casts_for_the_second_seat_on_its_shared_team_turn() {
    let p2 = PlayerId(2);
    let p3 = PlayerId(3);
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 10834);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, p2, p3] {
        scenario.with_library_top(player, &["Island", "Island"]);
    }
    let dawnhand = scenario.add_real_card(P1, DAWNHAND, Zone::Battlefield, parser_db());
    let second_dawnhand = scenario.add_real_card(P1, DAWNHAND, Zone::Battlefield, parser_db());
    let retriever = scenario.add_real_card(P1, "Myr Retriever", Zone::Graveyard, db());
    let mastermind = scenario.add_real_card(P1, "Faerie Mastermind", Zone::Graveyard, db());
    let bearer = scenario.add_real_card(P1, "Phyrexian Walker", Zone::Battlefield, db());
    let second_bearer = scenario.add_real_card(P1, "Phyrexian Walker", Zone::Battlefield, db());
    scenario.with_counter(bearer, CounterType::Shield, 3);
    let islands: [ObjectId; 4] =
        std::array::from_fn(|_| scenario.add_basic_land(P1, ManaColor::Blue));
    let mut runner = scenario.build();

    // CR 805.5a-b: move the priority window to P1 while P1's team holds priority.
    let give_p1_priority = |runner: &mut GameRunner| {
        if runner.state().waiting_for == (WaitingFor::Priority { player: P0 }) {
            runner.act(GameAction::PassPriority).expect("P0 passes");
        }
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        );
    };
    give_p1_priority(&mut runner);
    exile(&mut runner, dawnhand, retriever, bearer);
    give_p1_priority(&mut runner);
    exile(&mut runner, second_dawnhand, mastermind, second_bearer);
    give_p1_priority(&mut runner);

    // CR 805.4 + CR 117.1a: P1 can cast the noninstant on the team's main phase.
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert!(runner.state().stack.is_empty());
    assert!(
        offered(&runner, retriever),
        "P1 can cast the linked Retriever"
    );
    runner
        .act(cast_action(&runner, retriever, CastPaymentMode::Auto))
        .expect("announce Myr Retriever");
    let WaitingFor::PayCost {
        player,
        kind: PayCostKind::RemoveCounter { count: 3, .. },
        choices,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected Dawnhand's counter cost");
    };
    assert_eq!(*player, P1);
    assert!(choices.contains(&bearer));
    runner
        .act(GameAction::ChooseRemoveCounterCostDistribution {
            distribution: vec![CounterCostChoice {
                object_id: bearer,
                counter_type: CounterType::Shield,
                count: 3,
            }],
        })
        .expect("pay three shield counters");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&retriever].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&retriever].controller, P1);

    finish_combat_and_reach_end_step(&mut runner);
    give_p1_priority(&mut runner);
    // CR 702.8a + CR 805.4: the flash spell is payable in the team's end step.
    assert!(offered(&runner, mastermind));

    // Step to the opposing team's precombat main phase.
    for _ in 0..32 {
        let state = runner.state();
        if state.phase == Phase::PreCombatMain && state.active_player == p2 {
            break;
        }
        match state.waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass priority");
            }
            // CR 805.6a: the drawing team orders its draws.
            WaitingFor::ChooseDrawStepOrder { candidates, .. } => {
                runner
                    .act(GameAction::ChooseDrawStepPlayer {
                        player: candidates[0],
                    })
                    .expect("order the team's draws");
            }
            other => panic!("unexpected prompt before the opposing turn: {other:?}"),
        }
    }
    assert_eq!(runner.state().active_player, p2);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    runner.pass_holding_team().expect("opposing team passes");
    give_p1_priority(&mut runner);
    assert_eq!(runner.state().objects[&mastermind].zone, Zone::Exile);
    assert_eq!(
        islands
            .iter()
            .filter(|&&id| !runner.state().objects[&id].tapped)
            .count(),
        2
    );
    for walker in [bearer, second_bearer] {
        assert_eq!(
            runner.state().objects[&walker]
                .counters(Reader::Outside)
                .get(&CounterType::Minus1Minus1),
            Some(&2)
        );
    }
    // CR 805.4: the permission is inactive on the other team's turn.
    assert!(!offered(&runner, mastermind));
}

#[test]
fn permission_filters_by_owner_and_creature_type() {
    for (owner, name, can_cast) in [
        (P0, "Island", false),
        (P0, "Disenchant", false),
        (P1, "Myr Retriever", false),
        (P0, "Myr Retriever", true),
    ] {
        let (mut scenario, dawnhand, bearer, _) = board();
        let card = scenario.add_real_card(owner, name, Zone::Graveyard, db());
        let hand_land = scenario.add_real_card(P0, "Island", Zone::Hand, db());
        scenario.add_basic_land(P0, ManaColor::White);
        scenario.add_basic_land(P0, ManaColor::White);
        scenario.add_real_card(P0, "Ashnod's Altar", Zone::Battlefield, db());
        let mut runner = scenario.build();
        exile(&mut runner, dawnhand, card, bearer);
        assert_eq!(runner.state().active_player, P0);
        assert_eq!(
            offered(&runner, card),
            can_cast,
            "{name} owned by {owner:?}"
        );
        let actions = engine::ai_support::legal_actions(runner.state());
        let has_land_play = |id| {
            actions.iter().any(|action| {
            matches!(action, GameAction::PlayLand { object_id, .. } if *object_id == id)
        })
        };
        assert!(has_land_play(hand_land), "a land play is available");
        assert!(!has_land_play(card));
    }
}

#[test]
fn counters_on_noncreatures_and_opposing_creatures_cannot_fund_the_cast() {
    let (mut scenario, dawnhand, bearer, shield_bearer) = board();
    let card = scenario.add_real_card(P0, "Phyrexian Walker", Zone::Graveyard, db());
    let opponent = scenario.add_real_card(P1, "Phyrexian Walker", Zone::Battlefield, db());
    let island = scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
    scenario.with_counter(opponent, CounterType::Shield, 3);
    scenario.with_counter(island, CounterType::Shield, 3);
    let mut runner = scenario.build();
    exile(&mut runner, dawnhand, card, bearer);
    assert!(
        offered(&runner, card),
        "one shield and two blight counters fund the cast"
    );
    runner
        .state_mut()
        .objects
        .get_mut(&shield_bearer)
        .unwrap()
        .counters_mut(Reader::Outside)
        .clear();
    assert!(!offered(&runner, card), "only two eligible counters remain");
}

#[test]
fn a_blinked_dawnhand_cannot_offer_its_previous_pile() {
    let (mut scenario, dawnhand, bearer, _) = board();
    let card = scenario.add_real_card(P0, "Ornithopter", Zone::Graveyard, db());
    let blink = scenario.add_real_card(P0, "Momentary Blink", Zone::Hand, parser_db());
    scenario.add_basic_land(P0, ManaColor::White);
    scenario.add_basic_land(P0, ManaColor::White);
    let mut runner = scenario.build();
    exile(&mut runner, dawnhand, card, bearer);
    assert!(offered(&runner, card));
    let original = runner.state().objects[&dawnhand].incarnation;
    runner
        .cast(blink)
        .target_object(dawnhand)
        .commit()
        .resolve();
    let returned = &runner.state().objects[&dawnhand];
    assert_eq!(returned.zone, Zone::Battlefield);
    assert_ne!(returned.incarnation, original);
    assert_eq!(runner.state().objects[&card].zone, Zone::Exile);
    assert!(!offered(&runner, card));
}

#[test]
fn rona_offers_cards_from_both_printed_exile_abilities() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let rona = scenario.add_real_card(P0, "Rona, Disciple of Gix", Zone::Hand, parser_db());
    let historic = scenario.add_real_card(P0, "Ornithopter", Zone::Graveyard, db());
    scenario.with_library_top(P1, &["Island", "Island"]);
    scenario.add_real_card(P0, "Myr Retriever", Zone::Library, db());
    scenario.add_real_card(P0, "Ornithopter", Zone::Library, db());
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ],
    );
    for _ in 0..6 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let mut runner = scenario.build();
    runner
        .cast(rona)
        .target_object(historic)
        .accept_optional()
        .resolve();
    assert_eq!(runner.state().objects[&historic].zone, Zone::Exile);
    assert!(offered(&runner, historic));

    advance_to_next_own_main(&mut runner);
    let top_card = runner
        .state()
        .library_of(P0)
        .front()
        .copied()
        .expect("Rona's library has another card to exile");
    runner.activate(rona, 0).resolve();
    assert_eq!(runner.state().objects[&top_card].zone, Zone::Exile);
    assert!(offered(&runner, historic));
    assert!(offered(&runner, top_card));
}

#[test]
fn replacement_linked_valgavoth_can_cast_and_pay_life() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P0, 20);
    scenario.with_library_top(P0, &["Island"]);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![])],
    );
    scenario.add_real_card(P0, "Valgavoth, Terror Eater", Zone::Battlefield, db());
    let scour = scenario.add_real_card(P0, "Thought Scour", Zone::Hand, db());
    let milled = scenario.add_real_card(P1, "Myr Retriever", Zone::Library, db());
    let mut runner = scenario.build();
    runner.cast(scour).target_player(P1).commit().resolve();
    assert_eq!(runner.state().objects[&milled].zone, Zone::Exile);
    assert!(offered(&runner, milled));
    runner
        .act(cast_action(&runner, milled, CastPaymentMode::Auto))
        .expect("cast through the replacement link");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&milled].zone, Zone::Battlefield);
    assert_eq!(runner.state().players[P0.0 as usize].life, 18);
}

#[test]
fn the_cast_survives_sacrificing_dawnhand_in_its_mana_window() {
    let (mut scenario, dawnhand, blight_bearer, shield_bearer) = board();
    let card = scenario.add_real_card(P0, "Myr Retriever", Zone::Graveyard, db());
    let altar = scenario.add_real_card(P0, "Ashnod's Altar", Zone::Battlefield, db());
    let mut runner = scenario.build();
    exile(&mut runner, dawnhand, card, blight_bearer);
    runner
        .act(cast_action(&runner, card, CastPaymentMode::Manual))
        .expect("announce the cast");
    pay_counters(&mut runner, blight_bearer, shield_bearer);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    runner
        .act(GameAction::ActivateAbility {
            source_id: altar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Ashnod's Altar in the mana window");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::PayCost {
            kind: PayCostKind::Sacrifice,
            ..
        }
    ));
    runner
        .act(GameAction::SelectCards {
            cards: vec![dawnhand],
        })
        .expect("sacrifice the permission source");
    assert_eq!(runner.state().objects[&dawnhand].zone, Zone::Graveyard);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    runner
        .act(GameAction::PassPriority)
        .expect("finish the committed cast");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&card].zone, Zone::Battlefield);
}

#[test]
fn a_clone_of_dawnhand_excludes_its_granted_exile() {
    let (mut scenario, dawnhand, blight_bearer, _) = board();
    let clone = scenario.add_real_card(P0, "Clone", Zone::Hand, db());
    let cauldron = scenario.add_real_card(P0, "Agatha's Soul Cauldron", Zone::Battlefield, db());
    let ooze = scenario.add_real_card(P0, "Scavenging Ooze", Zone::Graveyard, db());
    let paired = scenario.add_real_card(P0, "Ornithopter", Zone::Graveyard, db());
    let granted = scenario.add_real_card(P0, "Phyrexian Walker", Zone::Graveyard, db());
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
        ],
    );
    let mut runner = scenario.build();
    runner.cast(clone).resolve();
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice { .. } => {
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .expect("enter as a copy");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the copy");
            }
            WaitingFor::CopyTargetChoice { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(dawnhand)),
                    })
                    .expect("copy Dawnhand");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("unexpected Clone entry prompt: {other:?}"),
        }
    }
    assert_eq!(runner.state().objects[&clone].name, DAWNHAND);
    runner
        .activate(cauldron, 0)
        .target_objects(&[ooze, clone])
        .resolve();
    let granted_index = runner.state().objects[&clone]
        .granted_abilities_from
        .expect("Cauldron granted the Ooze activation to the copy");
    runner
        .activate(clone, granted_index)
        .target_object(granted)
        .resolve();
    assert_eq!(runner.state().objects[&granted].zone, Zone::Exile);
    // The copy's own {T} ability needs it to have been under control since the turn began.
    advance_to_next_own_main(&mut runner);
    exile(&mut runner, clone, paired, blight_bearer);
    assert!(
        offered(&runner, paired),
        "the copied printed exile is offered"
    );
    assert!(!offered(&runner, granted), "the granted exile is not");
    assert!(runner
        .act(cast_action(&runner, granted, CastPaymentMode::Auto))
        .is_err());
    assert_eq!(runner.state().objects[&granted].zone, Zone::Exile);
}

#[test]
fn a_copy_of_valgavoth_keeps_its_replacement_pile() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P0, 20);
    scenario.with_library_top(P0, &["Island"]);
    let rona = scenario.add_real_card(P0, "Rona, Disciple of Gix", Zone::Battlefield, parser_db());
    let valgavoth = scenario.add_real_card(P1, "Valgavoth, Terror Eater", Zone::Battlefield, db());
    let alteration = scenario.add_real_card(P0, "Metamorphic Alteration", Zone::Hand, db());
    let scour = scenario.add_real_card(P0, "Thought Scour", Zone::Hand, db());
    let milled = scenario.add_real_card(P1, "Myr Retriever", Zone::Library, db());
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ],
    );
    let mut runner = scenario.build();
    runner
        .cast(alteration)
        .target_object(rona)
        .copy_target(valgavoth)
        .resolve();
    assert_eq!(
        runner.state().objects[&rona].name,
        "Valgavoth, Terror Eater"
    );
    runner.cast(scour).target_player(P1).commit().resolve();
    assert_eq!(runner.state().objects[&milled].zone, Zone::Exile);
    assert!(offered(&runner, milled));
    runner
        .act(cast_action(&runner, milled, CastPaymentMode::Auto))
        .expect("cast through the copied replacement link");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&milled].zone, Zone::Battlefield);
    assert_eq!(runner.state().players[P0.0 as usize].life, 18);
}

#[test]
fn cost_projection_excludes_stun_protected_by_fear_of_sleep_paralysis() {
    use engine::game::derived_views::derive_filtered_views;
    use engine::game::visibility::filter_state_for_viewer;
    use engine::types::game_state::CounterRemovalBudget;
    use engine::types::mana::{ManaCost, ManaCostShard};

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island", "Island"]);
    scenario.with_library_top(P1, &["Island", "Island"]);
    let dawnhand = scenario.add_real_card(P0, DAWNHAND, Zone::Battlefield, parser_db());
    let serpent = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "Stonecoil Serpent",
            0,
            0,
            "Reach, trample, protection from multicolored\nThis creature enters with X +1/+1 counters on it.",
        )
        .as_artifact_creature()
        .with_mana_cost(ManaCost::Cost { shards: vec![ManaCostShard::X], generic: 0 })
        .id();
    let fear = scenario.add_real_card(P1, "Fear of Sleep Paralysis", Zone::Hand, db());
    let retriever = scenario.add_real_card(P0, "Myr Retriever", Zone::Graveyard, db());
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 5],
    );
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    for _ in 0..6 {
        scenario.add_basic_land(P1, ManaColor::Blue);
    }

    let mut runner = scenario.build();
    runner.cast(serpent).x(5).resolve();
    assert_eq!(
        runner.state().objects[&serpent].counters(Reader::Outside)[&CounterType::Plus1Plus1],
        5
    );
    exile(&mut runner, dawnhand, retriever, serpent);
    assert_eq!(
        runner.state().objects[&serpent].counters(Reader::Outside)[&CounterType::Plus1Plus1],
        3
    );

    runner.advance_to_phase(Phase::End);
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    runner
        .act(cast_action(&runner, fear, CastPaymentMode::Auto))
        .expect("cast Fear");
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { player: P1, .. }
    ));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(serpent)),
        })
        .expect("target Stonecoil with Fear's eerie trigger");
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&serpent].counters(Reader::Outside)[&CounterType::Stun],
        1
    );

    advance_to_next_own_main(&mut runner);
    runner
        .act(cast_action(&runner, retriever, CastPaymentMode::Auto))
        .expect("cast Retriever via Dawnhand");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::PayCost {
            kind: PayCostKind::RemoveCounter { count: 3, .. },
            player: P0,
            ..
        }
    ));
    let state = runner.state();
    assert_eq!(
        state.objects[&serpent].counters(Reader::Outside)[&CounterType::Stun],
        1
    );
    let filtered = filter_state_for_viewer(state, P0);
    let views = derive_filtered_views(state, &filtered, Some(P0));
    assert_eq!(
        views.counter_removal_cost_budgets,
        vec![CounterRemovalBudget {
            object_id: serpent,
            counters: vec![(CounterType::Plus1Plus1, 3)],
        }]
    );
    runner
        .act(GameAction::ChooseRemoveCounterCostDistribution {
            distribution: vec![CounterCostChoice {
                object_id: serpent,
                counter_type: CounterType::Plus1Plus1,
                count: 3,
            }],
        })
        .expect("pay with three +1/+1 counters");
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&retriever].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&serpent].zone, Zone::Graveyard);
}
