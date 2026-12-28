//! Issue #6860: Dargo, the Shipwrecker prints two cost reductions in one
//! sentence, one for each permanent sacrificed this way and one for each other
//! artifact or creature its controller sacrificed this turn.

use engine::ai_support::legal_actions_full;
use engine::game::casting::{can_cast_object_now, display_spell_cost};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const DARGO: &str = "Dargo, the Shipwrecker";
const PAID: [&str; 3] = ["OptionalCostChoice", "ChooseXValue", "PayCost"];
const DECLINED: [&str; 1] = ["OptionalCostChoice"];

/// P0's main phase in a three-player game with `cards` added in order.
fn board(cards: &[(PlayerId, &str, Zone)]) -> Option<(GameRunner, Vec<ObjectId>)> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let ids = cards
        .iter()
        .map(|&(player, name, zone)| scenario.add_real_card(player, name, zone, db))
        .collect();
    Some((scenario.build(), ids))
}

fn add_mana(runner: &mut GameRunner, color: ManaType, count: usize) {
    for _ in 0..count {
        let _ = runner
            .state_mut()
            .add_mana_to_pool(P0, ManaUnit::new(color, ObjectId(0), false, vec![]));
    }
}

fn pool(runner: &GameRunner) -> usize {
    runner.state().players[0].mana_pool.total()
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn shown_cost(runner: &GameRunner, spell: ObjectId) -> u32 {
    display_spell_cost(runner.state(), P0, spell)
        .expect("the spell has a cost")
        .mana_value()
}

#[track_caller]
fn assert_priority(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "expected P0's priority, got {:?}",
        runner.state().waiting_for
    );
}

/// How a cast answers its prompts. `sacrifice: None` declines the cost.
#[derive(Clone, Copy, Default)]
struct Plan<'a> {
    sacrifice: Option<&'a [ObjectId]>,
    target: Option<ObjectId>,
    payment_mode: CastPaymentMode,
}

/// The prompts a cast raised, and the Choose-X dialog's total for each X.
#[derive(Default)]
struct Trail {
    prompts: Vec<&'static str>,
    previews: Vec<(u32, u32)>,
}

/// Casts `spell` until it is waiting for something other than an announcement.
#[track_caller]
fn cast(runner: &mut GameRunner, spell: ObjectId, plan: Plan) -> Trail {
    let mut trail = Trail::default();
    let mut action = GameAction::CastSpell {
        object_id: spell,
        card_id: runner.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode: plan.payment_mode,
    };
    loop {
        runner.act(action).expect("the cast goes on");
        action = match &runner.state().waiting_for {
            WaitingFor::DefilerPayment { .. } => {
                trail.prompts.push("DefilerPayment");
                GameAction::DecideOptionalCost { index: 0 }
            }
            WaitingFor::OptionalCostChoice { .. } => {
                trail.prompts.push("OptionalCostChoice");
                GameAction::DecideOptionalCost {
                    index: usize::from(plan.sacrifice.is_none()),
                }
            }
            WaitingFor::ChooseXValue {
                x_cost_previews, ..
            } => {
                trail.prompts.push("ChooseXValue");
                trail.previews = x_cost_previews
                    .iter()
                    .map(|(x, cost)| (*x, cost.mana_value()))
                    .collect();
                let chosen = plan.sacrifice.expect("the cost was accepted");
                GameAction::ChooseX {
                    value: chosen.len() as u32,
                }
            }
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                count,
                ..
            } => {
                trail.prompts.push("PayCost");
                let chosen = plan.sacrifice.expect("the cost was accepted");
                assert_eq!(*count, chosen.len());
                GameAction::SelectCards {
                    cards: chosen.to_vec(),
                }
            }
            WaitingFor::TargetSelection { .. } => {
                trail.prompts.push("TargetSelection");
                GameAction::SelectTargets {
                    targets: vec![TargetRef::Object(plan.target.expect("a target"))],
                }
            }
            WaitingFor::Priority { .. }
            | WaitingFor::ManaPayment { .. }
            | WaitingFor::TriggerTargetSelection { .. } => return trail,
            other => panic!("unexpected prompt: {other:?}"),
        };
    }
}

/// Casts `spell` to the stack and returns the mana it cost.
#[track_caller]
fn cast_for(runner: &mut GameRunner, spell: ObjectId, plan: Plan) -> (usize, Trail) {
    let before = pool(runner);
    let trail = cast(runner, spell, plan);
    assert_priority(runner);
    assert_eq!(zone(runner, spell), Zone::Stack);
    for &id in plan.sacrifice.unwrap_or_default() {
        assert_ne!(
            zone(runner, id),
            Zone::Battlefield,
            "the sacrifices are paid"
        );
    }
    (before - pool(runner), trail)
}

fn sacrificing(chosen: &[ObjectId]) -> Plan<'_> {
    Plan {
        sacrifice: Some(chosen),
        ..Plan::default()
    }
}

/// Sacrifices `permanent` to `outlet`'s ability and resolves it. Goblin
/// Bombardment's damage goes to P1.
#[track_caller]
fn sacrifice_to(runner: &mut GameRunner, outlet: ObjectId, permanent: ObjectId) {
    let mut action = GameAction::ActivateAbility {
        source_id: outlet,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    };
    loop {
        runner.act(action).expect("the activation goes on");
        action = match &runner.state().waiting_for {
            WaitingFor::TargetSelection { .. } => GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P1)],
            },
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                ..
            } => GameAction::SelectCards {
                cards: vec![permanent],
            },
            // CR 903.9a: a commander may go to the command zone.
            WaitingFor::CommanderZoneChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected prompt: {other:?}"),
        };
    }
    runner.advance_until_stack_empty();
    assert_priority(runner);
    assert!(!runner.state().battlefield.contains(&permanent));
}

/// Casts Renounce and sacrifices `permanents` as it resolves.
#[track_caller]
fn renounce(runner: &mut GameRunner, renounce: ObjectId, permanents: &[ObjectId]) {
    add_mana(runner, ManaType::White, 2);
    cast(runner, renounce, Plan::default());
    runner.advance_until_stack_empty();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::EffectZoneChoice { player, .. } if player == P0
        ),
        "Renounce asks what to sacrifice, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards {
            cards: permanents.to_vec(),
        })
        .expect("sacrifice to Renounce");
    runner.advance_until_stack_empty();
    assert_priority(runner);
    for &id in permanents {
        assert!(!runner.state().battlefield.contains(&id));
    }
}

/// M1 + M2. CR 601.2f: an earlier sacrifice counts though the additional cost
/// is declined. With none, Dargo costs {6}{R}.
#[test]
fn a_sacrifice_earlier_this_turn_reduces_dargo_without_the_additional_cost() {
    for (prior, cost) in [(true, 5), (false, 7)] {
        let Some((mut runner, ids)) = board(&[
            (P0, "Goblin Bombardment", Zone::Battlefield),
            (P0, "Memnite", Zone::Battlefield),
            (P0, DARGO, Zone::Hand),
        ]) else {
            return;
        };
        if prior {
            sacrifice_to(&mut runner, ids[0], ids[1]);
        }
        add_mana(&mut runner, ManaType::Red, 10);

        let (spent, trail) = cast_for(&mut runner, ids[2], Plan::default());

        assert_eq!(spent, cost);
        assert_eq!(trail.prompts, DECLINED);
    }
}

/// M3. Both reductions apply, each to its own sacrifices, and the Choose-X
/// dialog shows the total each number of sacrifices would leave.
#[test]
fn dargo_adds_both_reductions_and_previews_them() {
    for (chosen, cost) in [(1, 3), (2, 1)] {
        let Some((mut runner, ids)) = board(&[
            (P0, "Goblin Bombardment", Zone::Battlefield),
            (P0, "Memnite", Zone::Battlefield),
            (P0, "Memnite", Zone::Battlefield),
            (P0, "Memnite", Zone::Battlefield),
            (P0, DARGO, Zone::Hand),
        ]) else {
            return;
        };
        sacrifice_to(&mut runner, ids[0], ids[1]);
        add_mana(&mut runner, ManaType::Red, 10);

        let (spent, trail) = cast_for(&mut runner, ids[4], sacrificing(&ids[2..2 + chosen]));

        assert_eq!(spent, cost);
        assert_eq!(trail.prompts, PAID);
        assert_eq!(trail.previews, [(0, 5), (1, 3), (2, 1)]);
    }
}

/// M4. Ruling: the reduction can't take Dargo below {R}, and more permanents
/// than it can use may still be sacrificed.
#[test]
fn dargo_never_costs_less_than_its_red_mana() {
    for (chosen, cost) in [(1, 5), (4, 1)] {
        let Some((mut runner, ids)) = board(&[
            (P0, "Memnite", Zone::Battlefield),
            (P0, "Memnite", Zone::Battlefield),
            (P0, "Memnite", Zone::Battlefield),
            (P0, "Memnite", Zone::Battlefield),
            (P0, DARGO, Zone::Hand),
        ]) else {
            return;
        };
        add_mana(&mut runner, ManaType::Red, 10);

        let (spent, _) = cast_for(&mut runner, ids[4], sacrificing(&ids[..chosen]));

        assert_eq!(spent, cost);
        for &id in &ids[..chosen] {
            assert_eq!(zone(&runner, id), Zone::Graveyard);
        }
    }
}

/// M5. Ruling: {2} per permanent, whether it was an artifact, a creature or
/// both. The creature here is a token.
#[test]
fn each_sacrificed_permanent_is_worth_two_whatever_its_types() {
    let Some((mut runner, ids)) = board(&[
        (P0, "Goblin Bombardment", Zone::Battlefield),
        (P0, "Krark-Clan Ironworks", Zone::Battlefield),
        (P0, "Memnite", Zone::Battlefield),
        (P0, "Darksteel Relic", Zone::Battlefield),
        (P0, "Krenko's Command", Zone::Hand),
        (P0, DARGO, Zone::Hand),
    ]) else {
        return;
    };
    let dargo = ids[5];
    add_mana(&mut runner, ManaType::Red, 2);
    cast_for(&mut runner, ids[4], Plan::default());
    runner.advance_until_stack_empty();
    assert_priority(&runner);
    let goblin = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].is_token)
        .expect("Krenko's Command made a Goblin");

    assert_eq!(shown_cost(&runner, dargo), 7);
    for (outlet, permanent, cost) in [
        (ids[0], ids[2], 5),
        (ids[1], ids[3], 3),
        (ids[0], goblin, 1),
    ] {
        sacrifice_to(&mut runner, outlet, permanent);
        assert_eq!(shown_cost(&runner, dargo), cost);
    }

    add_mana(&mut runner, ManaType::Red, 10);
    let (spent, _) = cast_for(&mut runner, dargo, Plan::default());
    assert_eq!(spent, 1);
}

/// M6. Only artifacts and creatures the caster sacrificed count.
#[test]
fn other_permanents_and_other_players_sacrifices_do_not_reduce_dargo() {
    let Some((mut runner, ids)) = board(&[
        (P0, "Claws of Gix", Zone::Battlefield),
        (P0, "Mountain", Zone::Battlefield),
        (P0, "Glorious Anthem", Zone::Battlefield),
        (P1, "Memnite", Zone::Battlefield),
        (P2, "Memnite", Zone::Battlefield),
        (P0, "Innocent Blood", Zone::Hand),
        (P0, DARGO, Zone::Hand),
    ]) else {
        return;
    };
    add_mana(&mut runner, ManaType::Black, 3);
    sacrifice_to(&mut runner, ids[0], ids[1]);
    sacrifice_to(&mut runner, ids[0], ids[2]);
    cast_for(&mut runner, ids[5], Plan::default());
    runner.advance_until_stack_empty();
    assert_priority(&runner);
    assert_eq!(
        runner.state().sacrificed_permanents_this_turn.len(),
        4,
        "reach: all four sacrifices were recorded"
    );

    add_mana(&mut runner, ManaType::Red, 10);
    let (spent, _) = cast_for(&mut runner, ids[6], Plan::default());
    assert_eq!(spent, 7);
}

/// M7. A sacrifice on P0's last turn is not a sacrifice this turn.
#[test]
fn a_sacrifice_on_an_earlier_turn_does_not_reduce_dargo() {
    let mut cards = vec![
        (P0, "Goblin Bombardment", Zone::Battlefield),
        (P0, "Memnite", Zone::Battlefield),
        (P0, DARGO, Zone::Hand),
    ];
    for player in [P0, P1, P2] {
        cards.extend([(player, "Mountain", Zone::Library); 3]);
    }
    let Some((mut runner, ids)) = board(&cards) else {
        return;
    };
    let dargo = ids[2];
    sacrifice_to(&mut runner, ids[0], ids[1]);
    assert_eq!(shown_cost(&runner, dargo), 5, "reach: it counts this turn");

    let turn = runner.state().turn_number;
    for _ in 0..200 {
        let state = runner.state();
        if state.turn_number > turn
            && state.active_player == P0
            && state.phase == Phase::PreCombatMain
        {
            break;
        }
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { .. }),
            "got {:?}",
            state.waiting_for
        );
        runner.act(GameAction::PassPriority).expect("pass");
    }
    assert!(runner.state().turn_number > turn);
    assert_eq!(runner.state().active_player, P0);
    assert_priority(&runner);

    add_mana(&mut runner, ManaType::Red, 10);
    let (spent, _) = cast_for(&mut runner, dargo, Plan::default());
    assert_eq!(spent, 7);
}

/// M8. CR 903.8: Dargo sacrificed and recast in one turn counts its own earlier
/// sacrifice: {6}{R}, plus {2} commander tax, less {2}.
#[test]
fn a_recast_commander_dargo_counts_its_own_earlier_sacrifice() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let bombardment = scenario.add_real_card(P0, "Goblin Bombardment", Zone::Battlefield, db);
    let dargo = scenario.add_real_card(P0, DARGO, Zone::Hand, db);
    scenario.with_commander(dargo);
    let mut runner = scenario.build();
    add_mana(&mut runner, ManaType::Red, 20);

    let (first, _) = cast_for(&mut runner, dargo, Plan::default());
    assert_eq!(first, 7);
    runner.advance_until_stack_empty();
    assert_eq!(zone(&runner, dargo), Zone::Battlefield);
    sacrifice_to(&mut runner, bombardment, dargo);
    assert_eq!(zone(&runner, dargo), Zone::Command);

    let (second, _) = cast_for(&mut runner, dargo, Plan::default());
    assert_eq!(second, 7);
}

/// M9. CR 601.2f: "sacrificed this way" is this cast's own sacrifices, never the
/// set an earlier effect sacrificed. Dargo's other half counts that set only
/// when it holds artifacts or creatures; Torgaar has no such half.
#[test]
fn an_earlier_effects_sacrifices_are_not_sacrificed_this_way() {
    for (fodder, count, spell, mana, cost) in [
        ("Mountain", 2, DARGO, ManaType::Red, 5),
        ("Memnite", 1, DARGO, ManaType::Red, 3),
        (
            "Memnite",
            1,
            "Torgaar, Famine Incarnate",
            ManaType::Black,
            6,
        ),
    ] {
        let mut cards = vec![
            (P0, "Renounce", Zone::Hand),
            (P0, spell, Zone::Hand),
            (P0, "Memnite", Zone::Battlefield),
        ];
        cards.extend(vec![(P0, fodder, Zone::Battlefield); count]);
        let Some((mut runner, ids)) = board(&cards) else {
            return;
        };
        renounce(&mut runner, ids[0], &ids[3..]);
        add_mana(&mut runner, mana, 10);

        let (spent, trail) = cast_for(&mut runner, ids[1], sacrificing(&ids[2..3]));

        assert_eq!(spent, cost, "{spell} after {count} {fodder}");
        assert_eq!(trail.prompts, PAID);
    }
}

/// M10. CR 601.2f: an accepted Defiler payment and a chosen sacrifice both
/// reduce the total: {6}{R}, less {R}, less {2}.
#[test]
fn a_defiler_payment_keeps_the_sacrifice_discount() {
    let Some((mut runner, ids)) = board(&[
        (P0, "Defiler of Instinct", Zone::Battlefield),
        (P0, "Memnite", Zone::Battlefield),
        (P0, DARGO, Zone::Hand),
    ]) else {
        return;
    };
    add_mana(&mut runner, ManaType::Red, 10);

    let trail = cast(&mut runner, ids[2], sacrificing(&ids[1..2]));

    assert_eq!(
        trail.prompts,
        [
            "DefilerPayment",
            "OptionalCostChoice",
            "ChooseXValue",
            "PayCost"
        ]
    );
    assert_eq!(10 - pool(&runner), 4);
    assert_eq!(runner.state().players[0].life, 18);
    // Defiler's own cast trigger asks for its target before anyone has priority.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player, .. } if player == P0
        ),
        "got {:?}",
        runner.state().waiting_for
    );
}

/// M11. Cancelling a cast, before or after its sacrifices are chosen, leaves
/// nothing behind for the next one to count.
#[test]
fn a_cancelled_dargo_costs_the_same_when_recast() {
    let Some((mut runner, ids)) = board(&[
        (P0, "Goblin Bombardment", Zone::Battlefield),
        (P0, "Memnite", Zone::Battlefield),
        (P0, "Memnite", Zone::Battlefield),
        (P0, DARGO, Zone::Hand),
    ]) else {
        return;
    };
    let dargo = ids[3];
    let chosen = &ids[2..3];
    sacrifice_to(&mut runner, ids[0], ids[1]);
    add_mana(&mut runner, ManaType::Red, 10);
    let recorded = runner.state().sacrificed_permanents_this_turn.len();
    assert_eq!(recorded, 1);

    // Cancelled while choosing what to sacrifice.
    let card_id = runner.state().objects[&dargo].card_id;
    for action in [
        GameAction::CastSpell {
            object_id: dargo,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        },
        GameAction::DecideOptionalCost { index: 0 },
        GameAction::ChooseX { value: 1 },
    ] {
        runner.act(action).expect("announce Dargo");
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::PayCost {
            kind: PayCostKind::Sacrifice,
            ..
        }
    ));
    assert_cancels(&mut runner, dargo, chosen, recorded);

    // Cancelled while paying, with the Memnite chosen.
    cast(
        &mut runner,
        dargo,
        Plan {
            payment_mode: CastPaymentMode::Manual,
            ..sacrificing(chosen)
        },
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player, .. } if player == P0
    ));
    assert_eq!(locked_cost(&runner), 3);
    assert_cancels(&mut runner, dargo, chosen, recorded);

    let (spent, _) = cast_for(&mut runner, dargo, sacrificing(chosen));
    assert_eq!(spent, 3);
}

fn locked_cost(runner: &GameRunner) -> u32 {
    runner
        .state()
        .pending_cast
        .as_ref()
        .expect("a cast is being paid for")
        .cost
        .mana_value()
}

#[track_caller]
fn assert_cancels(runner: &mut GameRunner, spell: ObjectId, chosen: &[ObjectId], recorded: usize) {
    runner.act(GameAction::CancelCast).expect("cancel the cast");
    assert_priority(runner);
    assert_eq!(zone(runner, spell), Zone::Hand);
    assert_eq!(pool(runner), 10);
    assert_eq!(
        runner.state().sacrificed_permanents_this_turn.len(),
        recorded
    );
    for &id in chosen {
        assert_eq!(zone(runner, id), Zone::Battlefield);
    }
}

/// M12a. The offer and the shown cost count an earlier sacrifice.
#[test]
fn dargo_is_offered_at_its_reduced_cost() {
    for (mana, offered) in [(5, true), (4, false)] {
        let Some((mut runner, ids)) = board(&[
            (P0, "Goblin Bombardment", Zone::Battlefield),
            (P0, "Memnite", Zone::Battlefield),
            (P0, DARGO, Zone::Hand),
        ]) else {
            return;
        };
        let dargo = ids[2];
        sacrifice_to(&mut runner, ids[0], ids[1]);
        add_mana(&mut runner, ManaType::Red, mana);

        assert_eq!(shown_cost(&runner, dargo), 5);
        assert_eq!(can_cast_object_now(runner.state(), P0, dargo), offered);
        if offered {
            let (spent, _) = cast_for(&mut runner, dargo, Plan::default());
            assert_eq!(spent, 5);
        }
    }
}

/// M12b. CR 601.2b + CR 601.2f: Dargo is offered when sacrificing would make it
/// payable: three Memnites leave {R}, two leave {2}{R}.
#[test]
fn dargo_is_offered_when_its_own_sacrifices_make_it_payable() {
    for (memnites, offered) in [(3, true), (2, false)] {
        let mut cards = vec![(P0, "Mountain", Zone::Battlefield), (P0, DARGO, Zone::Hand)];
        cards.extend(vec![(P0, "Memnite", Zone::Battlefield); memnites]);
        let Some((mut runner, ids)) = board(&cards) else {
            return;
        };

        assert_eq!(can_cast_object_now(runner.state(), P0, ids[1]), offered);
        if offered {
            let (_, trail) = cast_for(&mut runner, ids[1], sacrificing(&ids[2..]));
            assert_eq!(trail.prompts, PAID);
            assert!(runner.state().objects[&ids[0]].tapped);
        }
    }
}

/// M12c. CR 601.2g-h: a permanent chosen for Dargo can't also be sacrificed for
/// mana. With one Memnite, Krark-Clan Ironworks would have to eat a chosen
/// permanent. With two, both are chosen and the Ironworks eats itself.
#[test]
fn a_permanent_chosen_for_dargo_does_not_also_make_mana() {
    for (memnites, offered) in [(1, false), (2, true)] {
        let mut cards = vec![
            (P0, "Mountain", Zone::Battlefield),
            (P0, "Krark-Clan Ironworks", Zone::Battlefield),
            (P0, DARGO, Zone::Hand),
        ];
        cards.extend(vec![(P0, "Memnite", Zone::Battlefield); memnites]);
        let Some((mut runner, ids)) = board(&cards) else {
            return;
        };
        let (mountain, ironworks, dargo) = (ids[0], ids[1], ids[2]);

        assert_eq!(can_cast_object_now(runner.state(), P0, dargo), offered);
        if !offered {
            continue;
        }

        let trail = cast(
            &mut runner,
            dargo,
            Plan {
                payment_mode: CastPaymentMode::Manual,
                ..sacrificing(&ids[3..])
            },
        );
        assert_eq!(trail.prompts, PAID);
        assert_eq!(locked_cost(&runner), 3);
        let (_, _, grouped) = legal_actions_full(runner.state());
        let tap = grouped
            .get(&mountain)
            .into_iter()
            .flatten()
            .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
            .expect("the Mountain can be tapped")
            .clone();
        runner.act(tap).expect("tap the Mountain");
        runner
            .act(GameAction::ActivateAbility {
                source_id: ironworks,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("activate the Ironworks");
        let WaitingFor::PayCost { choices, .. } = &runner.state().waiting_for else {
            panic!("got {:?}", runner.state().waiting_for);
        };
        assert_eq!(choices, &[ironworks]);
        runner
            .act(GameAction::SelectCards {
                cards: vec![ironworks],
            })
            .expect("sacrifice the Ironworks to itself");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ManaPayment { player, .. } if player == P0
        ));
        runner.act(GameAction::PassPriority).expect("pay for Dargo");
        assert_priority(&runner);
        assert_eq!(zone(&runner, dargo), Zone::Stack);
        assert_eq!(pool(&runner), 0);
    }
}

/// M12d. CR 601.2b: with no mana, three sacrifices pay {6} and Defiler of
/// Instinct's 2 life pays {R}, so Dargo is offered with both prompts.
#[test]
fn dargo_is_offered_for_sacrifices_and_a_defilers_life() {
    let Some((mut runner, ids)) = board(&[
        (P0, "Defiler of Instinct", Zone::Battlefield),
        (P0, DARGO, Zone::Hand),
        (P0, "Memnite", Zone::Battlefield),
        (P0, "Memnite", Zone::Battlefield),
        (P0, "Memnite", Zone::Battlefield),
    ]) else {
        return;
    };
    assert!(can_cast_object_now(runner.state(), P0, ids[1]));

    let trail = cast(&mut runner, ids[1], sacrificing(&ids[2..]));

    assert_eq!(
        trail.prompts,
        [
            "DefilerPayment",
            "OptionalCostChoice",
            "ChooseXValue",
            "PayCost"
        ]
    );
    assert_eq!(runner.state().players[0].life, 18);
    assert_eq!(zone(&runner, ids[1]), Zone::Stack);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { player, .. } if player == P0
    ));
}

/// M13. Assassin's Ink's two reductions apply independently; one permanent that
/// is both an artifact and an enchantment meets both.
#[test]
fn assassins_ink_counts_each_reduction_it_meets() {
    for (permanents, cost) in [
        (&[][..], 4),
        (&["Darksteel Relic"][..], 3),
        (&["Glorious Anthem"][..], 3),
        (&["Darksteel Relic", "Glorious Anthem"][..], 2),
        (&["Bident of Thassa"][..], 2),
    ] {
        let mut cards = vec![
            (P0, "Assassin's Ink", Zone::Hand),
            (P1, "Memnite", Zone::Battlefield),
            (P2, "Memnite", Zone::Battlefield),
        ];
        cards.extend(permanents.iter().map(|&name| (P0, name, Zone::Battlefield)));
        let Some((mut runner, ids)) = board(&cards) else {
            return;
        };
        add_mana(&mut runner, ManaType::Black, 10);
        assert_eq!(shown_cost(&runner, ids[0]), cost as u32, "{permanents:?}");

        let (spent, trail) = cast_for(
            &mut runner,
            ids[0],
            Plan {
                target: Some(ids[2]),
                ..Plan::default()
            },
        );

        assert_eq!(spent, cost, "{permanents:?}");
        assert_eq!(trail.prompts, ["TargetSelection"]);
        runner.advance_until_stack_empty();
        assert_priority(&runner);
        assert_eq!(zone(&runner, ids[2]), Zone::Graveyard);
        assert_eq!(zone(&runner, ids[1]), Zone::Battlefield);
    }
}

/// M14. CR 601.2f-g: the total is locked in before mana abilities, so an
/// artifact sacrificed for mana while paying doesn't reduce it.
#[test]
fn a_sacrifice_while_paying_does_not_reduce_dargo() {
    let Some((mut runner, ids)) = board(&[
        (P0, "Krark-Clan Ironworks", Zone::Battlefield),
        (P0, "Darksteel Relic", Zone::Battlefield),
        (P0, DARGO, Zone::Hand),
    ]) else {
        return;
    };
    add_mana(&mut runner, ManaType::Red, 7);
    cast(
        &mut runner,
        ids[2],
        Plan {
            payment_mode: CastPaymentMode::Manual,
            ..Plan::default()
        },
    );
    assert_eq!(locked_cost(&runner), 7);

    for action in [
        GameAction::ActivateAbility {
            source_id: ids[0],
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
        GameAction::SelectCards {
            cards: vec![ids[1]],
        },
    ] {
        runner.act(action).expect("sacrifice the Relic for mana");
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player, .. } if player == P0
    ));
    assert_eq!(pool(&runner), 9);
    assert_eq!(locked_cost(&runner), 7);

    runner.act(GameAction::PassPriority).expect("pay for Dargo");
    assert_priority(&runner);
    assert_eq!(pool(&runner), 2);
}

/// M15. Trinisphere's minimum applies after both reductions, in the payment and
/// in the Choose-X dialog.
#[test]
fn trinisphere_applies_after_both_reductions() {
    let Some((mut runner, ids)) = board(&[
        (P0, "Goblin Bombardment", Zone::Battlefield),
        (P0, "Memnite", Zone::Battlefield),
        (P1, "Trinisphere", Zone::Battlefield),
        (P0, "Memnite", Zone::Battlefield),
        (P0, "Memnite", Zone::Battlefield),
        (P0, DARGO, Zone::Hand),
    ]) else {
        return;
    };
    sacrifice_to(&mut runner, ids[0], ids[1]);
    add_mana(&mut runner, ManaType::Red, 10);

    let (spent, trail) = cast_for(&mut runner, ids[5], sacrificing(&ids[3..5]));

    assert_eq!(spent, 3);
    assert_eq!(trail.previews, [(0, 5), (1, 3), (2, 3)]);
}
