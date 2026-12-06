//! Regression coverage for issue #11680: Feed the Cycle's additional cost is a
//! Choice between the forage action and a mana payment. The OneOf branch must
//! be judged and paid per branch, and the cast must still reach its
//! creature-or-planeswalker target declaration.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{AbilityCost, AdditionalCost, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// Verbatim Oracle text (Scryfall).
const FEED_THE_CYCLE: &str = "As an additional cost to cast this spell, forage or pay {B}.\nDestroy target creature or planeswalker.";

fn mana(kinds: &[(ManaType, usize)]) -> Vec<ManaUnit> {
    kinds
        .iter()
        .flat_map(|(kind, n)| {
            std::iter::repeat_with(move || ManaUnit::new(*kind, ObjectId(0), false, vec![]))
                .take(*n)
        })
        .collect()
}

struct Board {
    runner: GameRunner,
    spell: ObjectId,
    victims: Vec<ObjectId>,
    fodder: Vec<ObjectId>,
    food: Option<ObjectId>,
}

/// Builds Feed the Cycle on P0's turn with two possible targets, the requested
/// graveyard fodder, an optional Food, and the requested black mana.
fn board(graveyard_cards: usize, with_food: bool, black_mana: usize) -> Board {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let victims = vec![
        scenario.add_creature(P1, "Grizzly Bears", 2, 2).id(),
        scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id(),
    ];
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Feed the Cycle", false, FEED_THE_CYCLE)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Black],
        })
        .id();
    let fodder = (0..graveyard_cards)
        .map(|i| {
            scenario
                .add_creature_to_graveyard(P0, &format!("Fodder {i}"), 1, 1)
                .id()
        })
        .collect();
    let food = with_food.then(|| {
        scenario
            .add_creature(P0, "Food", 0, 0)
            .as_artifact()
            .with_subtypes(vec!["Food"])
            .id()
    });
    scenario.with_mana_pool(P0, mana(&[(ManaType::Black, black_mana)]));
    Board {
        runner: scenario.build(),
        spell,
        victims,
        fodder,
        food,
    }
}

fn cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announcing Feed the Cycle must reach its additional-cost prompt");
}

fn choose_target(runner: &mut GameRunner, target: ObjectId) {
    let WaitingFor::TargetSelection {
        selection,
        target_slots,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the creature-or-planeswalker target declaration, got {:?}",
            runner.state().waiting_for
        );
    };
    let slot = &target_slots[selection.current_slot];
    assert!(
        slot.legal_targets.contains(&TargetRef::Object(target)),
        "the chosen creature must be a legal target, got {:?}",
        slot.legal_targets
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .expect("choosing Feed the Cycle's target must be accepted");
}

fn assert_cast_committed(runner: &GameRunner, spell: ObjectId) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "the cast must end with P0 holding priority, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
}

/// CR 601.2b + CR 601.2h: after the target is declared, the printed "forage or
/// pay {B}" Choice offers the forage branch; choosing it offers the two forage
/// modes, and exiling three cards pays the cost and commits the spell.
#[test]
fn target_then_forage_branch_exiles_three_cards() {
    let Board {
        mut runner,
        spell,
        victims,
        fodder,
        food,
    } = board(3, true, 2);
    cast(&mut runner, spell);
    choose_target(&mut runner, victims[0]);

    let WaitingFor::OptionalCostChoice { cost, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the forage-or-pay Choice, got {:?}",
            runner.state().waiting_for
        );
    };
    let AdditionalCost::Choice(branches) = cost else {
        panic!("expected a Choice, got {cost:?}");
    };
    assert_eq!(branches.len(), 2, "forage and pay {{B}}: {branches:?}");
    assert!(
        matches!(branches[0], AbilityCost::OneOf { .. }),
        "branch 0 is forage, got {:?}",
        branches[0]
    );
    assert!(
        matches!(branches[1], AbilityCost::Mana { .. }),
        "branch 1 is pay {{B}}, got {:?}",
        branches[1]
    );

    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("the forage branch must be selectable");

    let WaitingFor::OptionalCostChoice { cost, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the forage mode Choice, got {:?}",
            runner.state().waiting_for
        );
    };
    let AdditionalCost::Choice(modes) = cost else {
        panic!("expected a Choice of forage modes, got {cost:?}");
    };
    assert_eq!(modes.len(), 2, "exile three or sacrifice a Food: {modes:?}");
    assert!(
        matches!(modes[0], AbilityCost::Exile { .. }),
        "mode 0 is exile three, got {:?}",
        modes[0]
    );
    assert!(
        matches!(modes[1], AbilityCost::Sacrifice(_)),
        "mode 1 is sacrifice a Food, got {:?}",
        modes[1]
    );

    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("the exile mode must be selectable");

    let WaitingFor::PayCost { choices, count, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the exile-three payment, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(count, 3, "forage exiles exactly three cards");
    assert!(
        fodder.iter().all(|id| choices.contains(id)),
        "the graveyard fodder must be selectable, got {choices:?}"
    );
    runner
        .act(GameAction::SelectCards {
            cards: fodder.clone(),
        })
        .expect("exiling three cards must pay the forage cost");

    assert_cast_committed(&runner, spell);
    assert_eq!(
        runner.state().objects[&spell].additional_cost_payment_count,
        1,
        "one printed additional cost is recorded once"
    );
    assert!(
        fodder
            .iter()
            .all(|id| runner.state().objects[id].zone == Zone::Exile),
        "the three fodder cards must be exiled"
    );
    assert_eq!(
        runner.state().objects[&food.expect("food exists")].zone,
        Zone::Battlefield,
        "the Food is untouched when the exile mode is paid"
    );
    assert_eq!(
        runner.state().players[0].mana_pool.slotted_units().count(),
        1,
        "only the printed {{B}} is paid; forage pays no mana"
    );
}

/// CR 601.2b + CR 601.2h: with no cards to exile and no Food, the forage
/// branch is unpayable, so after the target is declared the printed pay-{B}
/// branch is applied without a prompt.
#[test]
fn pay_branch_is_applied_when_only_it_is_offerable() {
    let Board {
        mut runner,
        spell,
        victims,
        ..
    } = board(0, false, 2);
    cast(&mut runner, spell);
    choose_target(&mut runner, victims[1]);

    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalCostChoice { .. }
        ),
        "the sole payable branch must not prompt, got {:?}",
        runner.state().waiting_for
    );
    assert_cast_committed(&runner, spell);
    assert_eq!(
        runner.state().players[0].mana_pool.slotted_units().count(),
        0,
        "the printed {{B}} plus the additional {{B}} are paid"
    );
}

/// CR 601.2b: a sole payable forage mode is applied without a second prompt.
#[test]
fn sole_forage_mode_is_applied_without_a_second_prompt() {
    let Board {
        mut runner,
        spell,
        victims,
        fodder,
        ..
    } = board(3, false, 1);
    cast(&mut runner, spell);
    choose_target(&mut runner, victims[0]);

    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalCostChoice { .. }
        ),
        "the sole payable branch/mode must not prompt, got {:?}",
        runner.state().waiting_for
    );
    let WaitingFor::PayCost { count, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected the exile-three payment, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(count, 3);
    runner
        .act(GameAction::SelectCards {
            cards: fodder.clone(),
        })
        .expect("exiling three cards must pay the forage cost");

    assert_cast_committed(&runner, spell);
    assert!(
        fodder
            .iter()
            .all(|id| runner.state().objects[id].zone == Zone::Exile),
        "the three fodder cards must be exiled"
    );
    assert_eq!(
        runner.state().players[0].mana_pool.slotted_units().count(),
        0,
        "only the printed {{B}} is paid"
    );
}
