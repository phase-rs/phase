//! Counter-indexed unless costs and the Chroma "for each" count, driven through
//! the real trigger pipeline from printed cards.
//!
//! - Cyclone / Phantasmal Sphere: "put a <kind> counter on this <type>, then
//!   sacrifice this <type> unless you pay {cost} for each <kind> counter on it".
//!   CR 608.2c orders the instructions as written and CR 118.12a binds the unless
//!   to the sacrifice, so the prompt follows the counter; CR 608.2h reads the
//!   counter count when the unless resolves, so the new counter is included.
//! - Springjack Shepherd: "create a 0/1 white Goat creature token for each white
//!   mana symbol in the mana costs of permanents you control" counts the white
//!   symbols devotion counts (CR 700.5): each symbol once, hybrid once, only the
//!   controller's permanents, the Shepherd itself included.

use crate::support::{restore, save, shared_card_db};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, ChoiceType};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{PersistedRestoreError, ReplacementChoiceKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const PHANTASMAL_SPHERE: &str = "Flying\nAt the beginning of your upkeep, put a +1/+1 counter \
     on this creature, then sacrifice this creature unless you pay {1} for each +1/+1 counter \
     on it.\nWhen this creature leaves the battlefield, target opponent creates an X/X blue \
     Orb creature token with flying, where X is the number of +1/+1 counters on this \
     creature.";

const SPRINGJACK_SHEPHERD: &str = "Chroma — When this creature enters, create a 0/1 white Goat \
     creature token for each white mana symbol in the mana costs of permanents you control.";

fn wind() -> CounterType {
    CounterType::Generic("wind".to_string())
}

fn counters(runner: &GameRunner, id: ObjectId, counter: &CounterType) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(counter)
        .copied()
        .unwrap_or(0)
}

/// The payer and cost of the pending unless-payment prompt.
fn unless_prompt(runner: &GameRunner) -> (PlayerId, AbilityCost) {
    match &runner.state().waiting_for {
        WaitingFor::UnlessPayment { player, cost, .. } => (*player, cost.clone()),
        other => panic!("expected an unless-payment prompt, got {other:?}"),
    }
}

fn green(count: usize) -> AbilityCost {
    AbilityCost::Mana {
        cost: ManaCost::Cost {
            shards: vec![ManaCostShard::Green; count],
            generic: 0,
        },
    }
}

fn add_mana(runner: &mut GameRunner, player: PlayerId, color: ManaType, count: u32) {
    for _ in 0..count {
        let _ = runner
            .state_mut()
            .add_mana_to_pool(player, ManaUnit::new(color, ObjectId(0), false, vec![]));
    }
}

/// A spell P0 casts on the trigger's source in response, and the mana that pays for it.
#[derive(Clone, Copy)]
struct Removal {
    card: &'static str,
    mana: ManaType,
    amount: u32,
}

const DISENCHANT: Removal = Removal {
    card: "Disenchant",
    mana: ManaType::White,
    amount: 2,
};

const LIGHTNING_BOLT: Removal = Removal {
    card: "Lightning Bolt",
    mana: ManaType::Red,
    amount: 1,
};

fn build_with_response(
    mut scenario: GameScenario,
    removal: Option<Removal>,
) -> (GameRunner, Option<(ObjectId, Removal)>) {
    let response = removal.map(|removal| {
        let db = shared_card_db().unwrap();
        (
            scenario.add_real_card(P0, removal.card, Zone::Hand, db),
            removal,
        )
    });
    (scenario.build(), response)
}

/// Resolve the upkeep trigger up to its payment choice, if any.
fn resolve_upkeep(
    runner: &mut GameRunner,
    source: ObjectId,
    response: Option<(ObjectId, Removal)>,
) {
    runner.advance_to_upkeep();
    // CR 503.1a: The upkeep trigger is stacked before the active player gets priority.
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, source);
    if let Some((spell, removal)) = response {
        // CR 117.3d: On P1's turn, pass priority to P0 for the response.
        if runner.state().active_player == P1 {
            runner.act(GameAction::PassPriority).unwrap();
        }
        add_mana(runner, P0, removal.mana, removal.amount);
        let outcome = runner.cast(spell).target_object(source).resolve();
        outcome.assert_zone(&[source, spell], Zone::Graveyard);
        // CR 400.7: The upkeep instruction cannot put a counter on the new object.
        assert!(!outcome.events().iter().any(
            |event| matches!(event, GameEvent::CounterAdded { object_id, .. } if *object_id == source)
        ));
    } else {
        runner.advance_until_stack_empty();
    }
}

fn assert_finished(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// CR 608.2c + CR 608.2h: the new wind counter counts for both cost and damage.
/// CR 113.7a + CR 101.3: after removal, use the last known count and skip impossible actions.
/// CR 118.12a + CR 120.3a + CR 120.3e: only payment causes damage.
#[test]
fn cyclone_payment_gates_damage_per_wind_counter() {
    for (seeded, removed, count) in [(0, false, 1), (1, false, 2), (2, true, 2)] {
        for pay in [true, false] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::Untap);
            let cyclone =
                scenario.add_real_card(P0, "Cyclone", Zone::Battlefield, shared_card_db().unwrap());
            scenario.with_counter(cyclone, wind(), seeded);
            let creatures = [
                scenario.add_vanilla(P0, 3, 3),
                scenario.add_vanilla(P1, 3, 3),
            ];
            let (mut runner, response) =
                build_with_response(scenario, removed.then_some(DISENCHANT));
            resolve_upkeep(&mut runner, cyclone, response);
            assert_eq!(
                counters(&runner, cyclone, &wind()),
                if removed { 0 } else { count }
            );
            assert_eq!(unless_prompt(&runner), (P0, green(count as usize)));
            add_mana(&mut runner, P0, ManaType::Green, count);
            runner.act(GameAction::PayUnlessCost { pay }).unwrap();
            runner.advance_until_stack_empty();
            assert_finished(&runner);
            assert_eq!(
                runner.state().objects[&cyclone].zone,
                if pay && !removed {
                    Zone::Battlefield
                } else {
                    Zone::Graveyard
                }
            );
            let damage = if pay { count } else { 0 };
            assert_eq!(
                runner.state().players[0].mana_pool.total() as u32,
                count - damage
            );
            for id in creatures {
                assert_eq!(
                    runner.state().objects[&id].damage_marked(Reader::Outside),
                    damage
                );
            }
            for player in [P0, P1] {
                assert_eq!(runner.life(player), 20 - damage as i32);
            }
        }
    }
}

fn exile_replacements(scenario: &mut GameScenario) -> [ObjectId; 2] {
    let db = shared_card_db().unwrap();
    ["Rest in Peace", "Leyline of the Void"]
        .map(|name| scenario.add_real_card(P1, name, Zone::Battlefield, db))
}

/// CR 616.1: P0 chooses which effect replaces the graveyard move.
fn choose_rest_in_peace(runner: &mut GameRunner, [rest, leyline]: [ObjectId; 2]) {
    let WaitingFor::ReplacementChoice {
        player,
        kind,
        candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected replacement order, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*kind, ReplacementChoiceKind::Order);
    assert_eq!(candidates.len(), 2);
    assert!(candidates.iter().any(|c| c.source_id == leyline));
    let index = candidates.iter().position(|c| c.source_id == rest).unwrap();
    runner.act(GameAction::ChooseReplacement { index }).unwrap();
}

fn saved_decline(runner: &GameRunner) -> (serde_json::Value, serde_json::Value) {
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice {
            player: P0,
            kind: ReplacementChoiceKind::Order,
            ..
        }
    ));
    let current = save(runner);
    let mut legacy = current.clone();
    let frame = legacy["state"]["resolution_frames"]["frames"]
        .as_array_mut()
        .unwrap()
        .last_mut()
        .unwrap();
    assert_eq!(frame["type"], "AbilityContinuation");
    // v0.151.0 omitted the answer. Remove only that field from the current writer.
    let answer = frame["data"]["pending"]
        .as_object_mut()
        .unwrap()
        .remove("unless_payment_choice")
        .expect("the current writer saves the payment answer");
    assert_eq!(answer["type"], "Decline");
    (current, legacy)
}

/// CR 118.12 + CR 118.12a: Only paying for the wind counters causes damage.
#[test]
fn cyclone_declined_payment_survives_sacrifice_replacement_order() {
    for pay in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::Untap);
        let replacements = exile_replacements(&mut scenario);
        let cyclone =
            scenario.add_real_card(P0, "Cyclone", Zone::Battlefield, shared_card_db().unwrap());
        scenario.with_counter(cyclone, wind(), 1);
        let creatures = [
            scenario.add_vanilla(P0, 3, 3),
            scenario.add_vanilla(P1, 3, 3),
        ];
        let mut runner = scenario.build();
        resolve_upkeep(&mut runner, cyclone, None);
        assert_eq!(counters(&runner, cyclone, &wind()), 2);
        assert_eq!(unless_prompt(&runner), (P0, green(2)));
        add_mana(&mut runner, P0, ManaType::Green, 2);
        runner.act(GameAction::PayUnlessCost { pay }).unwrap();
        if !pay {
            // Synthetic legacy shape: Cyclone gained its damage tail after release.
            let (_, legacy) = saved_decline(&runner);
            let mut restored = GameRunner::from_state(restore(&legacy).unwrap());
            choose_rest_in_peace(&mut restored, replacements);
            assert_finished(&restored);
            assert_eq!(restored.state().objects[&cyclone].zone, Zone::Exile);
            for player in [P0, P1] {
                assert_eq!(restored.life(player), 20);
            }
            choose_rest_in_peace(&mut runner, replacements);
        }
        assert_finished(&runner);
        assert_eq!(
            runner.state().objects[&cyclone].zone,
            if pay { Zone::Battlefield } else { Zone::Exile }
        );
        // CR 120.3a + CR 120.3e: Check both life loss and marked damage.
        let damage = if pay { 2 } else { 0 };
        for player in [P0, P1] {
            assert_eq!(runner.life(player), 20 - damage as i32);
        }
        for id in creatures {
            assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
            assert_eq!(
                runner.state().objects[&id].damage_marked(Reader::Outside),
                damage
            );
        }
    }
}

/// CR 118.11 + CR 118.12a: A redirected discard pays the cost. A sacrifice does not.
#[test]
fn great_desert_hellion_intensifies_only_for_the_discard_after_replacement_order() {
    for pay in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::Untap);
        let replacements = exile_replacements(&mut scenario);
        let db = shared_card_db().unwrap();
        let hellion = scenario.add_real_card(P0, "Great Desert Hellion", Zone::Battlefield, db);
        let card = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
        let mut runner = scenario.build();
        resolve_upkeep(&mut runner, hellion, None);
        assert_eq!(runner.state().objects[&hellion].intensity, 1);
        assert!(matches!(
            unless_prompt(&runner),
            (P0, AbilityCost::Discard { .. })
        ));
        runner.act(GameAction::PayUnlessCost { pay }).unwrap();
        if pay {
            assert!(matches!(&runner.state().waiting_for,
                WaitingFor::WardDiscardChoice { player: P0, cards, remaining: 1, .. } if cards == &[card]
            ));
            runner
                .act(GameAction::SelectCards { cards: vec![card] })
                .unwrap();
        } else {
            let (current, legacy) = saved_decline(&runner);
            let mut ambiguous = legacy.clone();
            ambiguous["state"]["pending_player_scope_sacrifice_choice"]["completion"]
                ["announced"] = serde_json::json!([card]);
            assert!(matches!(
                restore(&ambiguous),
                Err(PersistedRestoreError::InvalidPerPlayerChoice(reason))
                    if reason.starts_with("RESTORE_INCOMPATIBLE_SACRIFICE_PAYMENT")
            ));
            for saved in [current, legacy] {
                let mut restored = GameRunner::from_state(restore(&saved).unwrap());
                choose_rest_in_peace(&mut restored, replacements);
                assert_declined_hellion(&mut restored, hellion, card);
                assert_finished(&restored);
            }
        }
        choose_rest_in_peace(&mut runner, replacements);
        let source = &runner.state().objects[&hellion];
        if pay {
            assert_eq!(runner.state().objects[&card].zone, Zone::Exile);
            assert_eq!(source.zone, Zone::Battlefield);
            assert_eq!(source.intensity, 2);
        } else {
            assert_declined_hellion(&mut runner, hellion, card);
        }
        assert_finished(&runner);
    }
}

fn assert_declined_hellion(runner: &mut GameRunner, hellion: ObjectId, card: ObjectId) {
    let source = &runner.state().objects[&hellion];
    assert_eq!(runner.state().objects[&card].zone, Zone::Hand);
    assert_eq!(source.zone, Zone::Exile);
    assert_eq!(source.intensity, 1);
    // CR 603.6c: Decline the separate leaves-the-battlefield trigger.
    runner.advance_until_stack_empty();
    assert!(matches!(runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == hellion
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .unwrap();
}

/// CR 702.24a + CR 603.4: cumulative upkeep checks for the permanent again at resolution.
#[test]
fn elephant_grass_only_asks_for_payment_if_still_on_the_battlefield() {
    for removed in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::Untap);
        let grass = scenario.add_real_card(
            P0,
            "Elephant Grass",
            Zone::Battlefield,
            shared_card_db().unwrap(),
        );
        scenario.with_counter(grass, CounterType::Age, 2);
        let (mut runner, response) = build_with_response(scenario, removed.then_some(DISENCHANT));
        resolve_upkeep(&mut runner, grass, response);
        if removed {
            assert_eq!(counters(&runner, grass, &CounterType::Age), 0);
        } else {
            assert_eq!(counters(&runner, grass, &CounterType::Age), 3);
            assert_eq!(
                unless_prompt(&runner),
                (
                    P0,
                    AbilityCost::Mana {
                        cost: ManaCost::generic(3)
                    }
                )
            );
            runner
                .act(GameAction::PayUnlessCost { pay: false })
                .unwrap();
            runner.advance_until_stack_empty();
        }
        assert_finished(&runner);
        assert_eq!(runner.state().objects[&grass].zone, Zone::Graveyard);
    }
}

/// Phantasmal Sphere on P0's battlefield with `seeded` +1/+1 counters.
fn sphere_scenario(seeded: u32) -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    let sphere = scenario
        .add_creature(P0, "Phantasmal Sphere", 0, 1)
        .from_oracle_text_with_keywords(&["Flying"], PHANTASMAL_SPHERE)
        .with_plus_counters(seeded)
        .id();
    (scenario, sphere)
}

/// That Sphere, driven to the upkeep unless prompt.
fn sphere_at_unless_prompt(seeded: u32) -> (GameRunner, ObjectId) {
    let (scenario, sphere) = sphere_scenario(seeded);
    let mut runner = scenario.build();
    resolve_upkeep(&mut runner, sphere, None);
    (runner, sphere)
}

/// CR 608.2c + CR 118.12a + CR 608.2h: Phantasmal Sphere asks for {1} per +1/+1
/// counter after the counter is put; declining sacrifices it.
#[test]
fn phantasmal_sphere_pays_one_per_counter_after_the_counter() {
    let (runner, sphere) = sphere_at_unless_prompt(0);
    let (payer, cost) = unless_prompt(&runner);
    assert_eq!(payer, P0);
    assert_eq!(counters(&runner, sphere, &CounterType::Plus1Plus1), 1);
    assert_eq!(
        cost,
        AbilityCost::Mana {
            cost: ManaCost::generic(1)
        }
    );

    let (mut runner, sphere) = sphere_at_unless_prompt(1);
    let (payer, cost) = unless_prompt(&runner);
    assert_eq!(payer, P0);
    assert_eq!(
        counters(&runner, sphere, &CounterType::Plus1Plus1),
        2,
        "the new counter is put before the payment is asked for"
    );
    assert_eq!(
        cost,
        AbilityCost::Mana {
            cost: ManaCost::generic(2)
        },
        "two counters → {{2}}"
    );

    runner
        .act(GameAction::PayUnlessCost { pay: false })
        .expect("declining must be accepted");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&sphere].zone, Zone::Graveyard);
}

/// CR 113.7a + CR 608.2h: a Sphere destroyed in response is still paid for by its
/// last known counters. CR 701.21a: it can't be sacrificed, so only paying spends anything.
#[test]
fn phantasmal_sphere_destroyed_in_response_asks_for_its_last_known_counters() {
    for pay in [true, false] {
        let (scenario, sphere) = sphere_scenario(2);
        let (mut runner, response) = build_with_response(scenario, Some(LIGHTNING_BOLT));
        resolve_upkeep(&mut runner, sphere, response);
        // The Sphere's leaves-the-battlefield trigger resolves above the upkeep trigger.
        if matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ) {
            runner
                .choose_first_legal_target()
                .expect("the only opponent");
            runner.advance_until_stack_empty();
        }
        assert_eq!(
            unless_prompt(&runner),
            (
                P0,
                AbilityCost::Mana {
                    cost: ManaCost::generic(2)
                }
            )
        );
        add_mana(&mut runner, P0, ManaType::Blue, 2);
        runner.act(GameAction::PayUnlessCost { pay }).unwrap();
        runner.advance_until_stack_empty();
        assert_finished(&runner);
        assert_eq!(
            runner.state().players[0].mana_pool.total(),
            if pay { 0 } else { 2 }
        );
        assert_eq!(runner.state().objects[&sphere].zone, Zone::Graveyard);
    }
}

/// CR 113.7a + CR 608.2h: The trigger survives removal and counts the last known counters.
/// CR 118.12a + CR 120.3a: Only the chosen player loses life, and only on declining.
#[test]
fn energy_vortex_chosen_player_pays_per_counter_or_takes_damage() {
    for removed in [false, true] {
        for pay in [true, false] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PostCombatMain);
            let vortex =
                scenario.add_real_card(P0, "Energy Vortex", Zone::Hand, shared_card_db().unwrap());
            let (mut runner, response) =
                build_with_response(scenario, removed.then_some(DISENCHANT));
            add_mana(&mut runner, P0, ManaType::Blue, 5);

            // CR 614.1c + CR 607.2d: The as-enters choice binds the upkeep ability.
            let outcome = runner.cast(vortex).resolve();
            let WaitingFor::NamedChoice {
                player: P0,
                choice_type: ChoiceType::Opponent { .. },
                options,
                ..
            } = outcome.final_waiting_for()
            else {
                panic!(
                    "expected P0 to choose an opponent, got {:?}",
                    outcome.final_waiting_for()
                );
            };
            assert_eq!(options, &[P1.0.to_string()]);
            runner
                .act(GameAction::ChooseOption {
                    choice: P1.0.to_string(),
                })
                .unwrap();
            runner.advance_until_stack_empty();
            assert_finished(&runner);
            assert_eq!(runner.state().objects[&vortex].zone, Zone::Battlefield);
            assert_eq!(runner.state().objects[&vortex].chosen_player(), Some(P1));
            runner
                .state_mut()
                .objects
                .get_mut(&vortex)
                .unwrap()
                .counters_mut(Reader::Outside)
                .insert(CounterType::Generic("vortex".into()), 2);

            resolve_upkeep(&mut runner, vortex, response);
            assert_eq!(runner.state().active_player, P1);
            assert_eq!(
                unless_prompt(&runner),
                (
                    P1,
                    AbilityCost::Mana {
                        cost: ManaCost::generic(2)
                    }
                ),
                "removed={removed}"
            );
            add_mana(&mut runner, P1, ManaType::Blue, 2);
            runner.act(GameAction::PayUnlessCost { pay }).unwrap();
            runner.advance_until_stack_empty();
            assert_finished(&runner);
            assert_eq!(
                runner.state().players[1].mana_pool.total(),
                if pay { 0 } else { 2 }
            );
            assert_eq!(runner.life(P1), if pay { 20 } else { 17 });
            assert_eq!(runner.life(P0), 20);
        }
    }
}

fn printed_cost(generic: u32, shards: Vec<ManaCostShard>) -> ManaCost {
    ManaCost::Cost { shards, generic }
}

/// CR 700.5: Springjack Shepherd creates one Goat per white mana symbol among
/// its controller's permanents — {W}{W} (2) + {1}{W} (1) + {W/U} (1, hybrid once)
/// + the Shepherd's own {3}{W} (1) = 5. The opponent's {W}{W} does not count.
#[test]
fn springjack_shepherd_creates_a_goat_per_white_symbol() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]))
            .collect(),
    );
    scenario
        .add_creature(P0, "Double White", 1, 1)
        .with_mana_cost(printed_cost(
            0,
            vec![ManaCostShard::White, ManaCostShard::White],
        ));
    scenario
        .add_creature(P0, "Single White", 1, 1)
        .with_mana_cost(printed_cost(1, vec![ManaCostShard::White]));
    scenario
        .add_creature(P0, "Hybrid White Blue", 1, 1)
        .with_mana_cost(printed_cost(0, vec![ManaCostShard::WhiteBlue]));
    scenario
        .add_creature(P1, "Opponent Double White", 1, 1)
        .with_mana_cost(printed_cost(
            0,
            vec![ManaCostShard::White, ManaCostShard::White],
        ));
    let shepherd = scenario
        .add_creature_to_hand_from_oracle(P0, "Springjack Shepherd", 1, 2, SPRINGJACK_SHEPHERD)
        .with_mana_cost(printed_cost(3, vec![ManaCostShard::White]))
        .id();

    let mut runner = scenario.build();
    runner.cast(shepherd).resolve();
    runner.advance_until_stack_empty();

    let goats: Vec<_> = runner
        .state()
        .battlefield
        .iter()
        .map(|id| &runner.state().objects[id])
        .filter(|obj| obj.is_token && obj.name == "Goat Token")
        .collect();
    // Reach guard: the trigger resolved into real Goat tokens.
    assert!(!goats.is_empty(), "the ETB trigger must create Goats");
    for goat in &goats {
        assert_eq!(goat.controller, P0);
        assert_eq!(
            (goat.power(Reader::Outside), goat.toughness(Reader::Outside)),
            (Some(0), Some(1))
        );
        assert_eq!(goat.color, vec![ManaColor::White]);
    }
    assert_eq!(
        goats.len(),
        5,
        "one Goat per white mana symbol among P0's permanents (CR 700.5)"
    );
}
