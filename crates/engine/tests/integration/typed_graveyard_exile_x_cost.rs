//! CR 107.3a + CR 601.2b + CR 601.2h + CR 701.13a: an additional cost that
//! exiles X <type> cards from the caster's graveyard announces one X while the
//! spell is cast, offers only cards of the printed type and zone, exiles
//! exactly that many, and the spell's own X text reads the same announced X.
//!
//! Oracle text is verbatim from MTGJSON `AtomicCards.json` (5.3.0+20261115).

use engine::game::engine::EngineError;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::{ExileCostSourceZone, Zone};

const HAUNTING_MISERY: &str = "As an additional cost to cast this spell, exile X creature cards from your graveyard.\nHaunting Misery deals X damage to target player or planeswalker.";
const CHILL_HAUNTING: &str = "As an additional cost to cast this spell, exile X creature cards from your graveyard.\nTarget creature gets -X/-X until end of turn.";
const DEVASTATING_SUMMONS: &str = "As an additional cost to cast this spell, sacrifice X lands.\nCreate two X/X red Elemental creature tokens.";

fn pool(kinds: &[ManaType]) -> Vec<ManaUnit> {
    kinds
        .iter()
        .map(|&kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect()
}

fn mana_cost(shards: &[ManaCostShard], generic: u32) -> ManaCost {
    ManaCost::Cost {
        shards: shards.to_vec(),
        generic,
    }
}

/// Reach guard: drive the cast (answering any target prompt) until its X
/// announcement is up. CR 107.3a makes that announcement precede every X cost
/// payment, so nothing about X is asserted until it is reached.
fn reach_x_announcement(runner: &mut GameRunner) {
    for _ in 0..4 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ChooseXValue { .. } => return,
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(P1)),
                    })
                    .expect("choosing Haunting Misery's damage target must be accepted");
            }
            other => panic!("expected the X announcement, got {other:?}"),
        }
    }
    panic!(
        "the cast never reached its X announcement: {:?}",
        runner.state().waiting_for
    );
}

/// Haunting Misery costs {1}{B}{B} (MTGJSON `manaCost`).
fn haunting_misery_board() -> (GameScenario, ObjectId, Vec<ObjectId>, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let misery = scenario
        .add_spell_to_hand_from_oracle(P0, "Haunting Misery", false, HAUNTING_MISERY)
        .with_mana_cost(mana_cost(&[ManaCostShard::Black, ManaCostShard::Black], 1))
        .id();
    let paid = vec![
        scenario
            .add_creature_to_graveyard(P0, "Paid Bear One", 2, 2)
            .id(),
        scenario
            .add_creature_to_graveyard(P0, "Paid Bear Two", 2, 2)
            .id(),
    ];
    let kept_creature = scenario
        .add_creature_to_graveyard(P0, "Kept Bear", 2, 2)
        .id();
    let kept_spell = scenario.add_spell_to_graveyard(P0, "Kept Spell", true).id();
    scenario.with_mana_pool(
        P0,
        pool(&[ManaType::Black, ManaType::Black, ManaType::Black]),
    );
    (scenario, misery, paid, kept_creature, kept_spell)
}

/// CR 107.3a + CR 601.2h: X = 2 exiles exactly two creature cards; the other
/// creature card and the non-creature card are not eligible and stay put, and
/// the spell's own X is the same 2.
#[test]
fn haunting_misery_exiles_x_creature_cards_and_deals_x_damage() {
    let (scenario, misery, paid, kept_creature, kept_spell) = haunting_misery_board();
    let mut runner = scenario.build();

    let outcome = runner
        .cast(misery)
        .x(2)
        .pay_cost_with(&paid)
        .target_player(P1)
        .resolve();

    outcome.assert_zone(&paid, Zone::Exile);
    outcome.assert_zone(&[kept_creature, kept_spell], Zone::Graveyard);
    outcome.assert_zone_count(P0, Zone::Exile, 2);
    outcome.assert_life_delta(P1, -2);
    outcome.assert_zone(&[misery], Zone::Graveyard);
}

/// CR 601.2h + CR 701.13a: the payment prompt offers only creature cards from
/// the caster's graveyard. The reach guard proves the cast reached the X
/// announcement before the prompt was inspected.
#[test]
fn haunting_misery_offers_only_creature_cards_from_the_graveyard() {
    let (scenario, misery, paid, kept_creature, kept_spell) = haunting_misery_board();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&misery].card_id;

    runner
        .act(GameAction::CastSpell {
            object_id: misery,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announcing Haunting Misery must reach its X announcement");
    reach_x_announcement(&mut runner);

    runner
        .act(GameAction::ChooseX { value: 2 })
        .expect("announce X = 2");

    // CR 601.2c + CR 601.2h: the target declaration and the cost payment may
    // surface in either order; answer the target prompt until the exile payment
    // arrives, then inspect its offer.
    let (choices, count) = loop {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(P1)),
                    })
                    .expect("choosing Haunting Misery's damage target must be accepted");
            }
            WaitingFor::PayCost {
                kind:
                    PayCostKind::ExileFromZone {
                        zone: ExileCostSourceZone::Graveyard,
                    },
                choices,
                count,
                ..
            } => break (choices, count),
            other => panic!("unexpected prompt before the graveyard exile payment: {other:?}"),
        }
    };
    assert_eq!(count, 2);
    assert!(
        choices.contains(&paid[0])
            && choices.contains(&paid[1])
            && choices.contains(&kept_creature),
        "every creature card is an eligible payment, got {choices:?}"
    );
    assert!(
        !choices.contains(&kept_spell),
        "a non-creature card is not a creature card cost payment: {choices:?}"
    );
    assert_eq!(
        choices.len(),
        3,
        "only the three creature cards are offered: {choices:?}"
    );
}

/// CR 107.3a + CR 601.2h: X is capped by the creature cards that can actually
/// pay the cost, so announcing 3 with only two in the graveyard is refused by
/// the X-range check (not by a later insufficient-payment error).
#[test]
fn haunting_misery_refuses_x_above_the_creature_cards_in_the_graveyard() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let misery = scenario
        .add_spell_to_hand_from_oracle(P0, "Haunting Misery", false, HAUNTING_MISERY)
        .with_mana_cost(mana_cost(&[ManaCostShard::Black, ManaCostShard::Black], 1))
        .id();
    scenario
        .add_creature_to_graveyard(P0, "Only Bear One", 2, 2)
        .id();
    scenario
        .add_creature_to_graveyard(P0, "Only Bear Two", 2, 2)
        .id();
    scenario.add_spell_to_graveyard(P0, "Kept Spell", true).id();
    scenario.with_mana_pool(
        P0,
        pool(&[ManaType::Black, ManaType::Black, ManaType::Black]),
    );
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&misery].card_id;

    runner
        .act(GameAction::CastSpell {
            object_id: misery,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announcing Haunting Misery must reach its X announcement");
    reach_x_announcement(&mut runner);
    let WaitingFor::ChooseXValue { max, .. } = &runner.state().waiting_for else {
        panic!(
            "the cast must announce X before any payment, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*max, 2, "X is capped by the two creature cards");

    let err = runner
        .act(GameAction::ChooseX { value: 3 })
        .expect_err("X = 3 exceeds the two creature cards in the graveyard");
    assert!(
        matches!(&err, EngineError::InvalidAction(message)
            if message.contains("maximum legal value")),
        "the refusal must be the X-range check, got {err:?}"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ChooseXValue { .. }),
        "a refused X leaves the announcement open, got {:?}",
        runner.state().waiting_for
    );
}

/// Chill Haunting costs {1}{B} (MTGJSON `manaCost`).
#[test]
fn chill_haunting_gives_minus_x_and_exiles_x_creature_cards() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let chill = scenario
        .add_spell_to_hand_from_oracle(P0, "Chill Haunting", true, CHILL_HAUNTING)
        .with_mana_cost(mana_cost(&[ManaCostShard::Black], 1))
        .id();
    let paid = vec![
        scenario
            .add_creature_to_graveyard(P0, "Paid Bear One", 2, 2)
            .id(),
        scenario
            .add_creature_to_graveyard(P0, "Paid Bear Two", 2, 2)
            .id(),
    ];
    let kept_spell = scenario.add_spell_to_graveyard(P0, "Kept Spell", true).id();
    let target = scenario.add_creature(P1, "Ogre Victim", 5, 5).id();
    scenario.with_mana_pool(P0, pool(&[ManaType::Black, ManaType::Black]));
    let mut runner = scenario.build();

    let outcome = runner
        .cast(chill)
        .x(2)
        .target_object(target)
        .pay_cost_with(&paid)
        .resolve();

    outcome.assert_power_toughness(target, 3, 3);
    outcome.assert_zone(&paid, Zone::Exile);
    outcome.assert_zone(&[kept_spell], Zone::Graveyard);
    outcome.assert_zone_count(P0, Zone::Exile, 2);
    outcome.assert_zone(&[chill], Zone::Graveyard);
}

/// Devastating Summons costs {R} (MTGJSON `manaCost`). Its "sacrifice X lands"
/// cost already parses as a variable sacrifice; the witness pins the released
/// row to the real cast: two lands are sacrificed and the spell creates two
/// X/X red Elemental creature tokens.
#[test]
fn devastating_summons_sacrifices_x_lands_and_creates_two_x_x_elementals() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let summons = scenario
        .add_spell_to_hand_from_oracle(P0, "Devastating Summons", false, DEVASTATING_SUMMONS)
        .with_mana_cost(mana_cost(&[ManaCostShard::Red], 0))
        .id();
    let lands = [
        scenario.add_basic_land(P0, ManaColor::Red),
        scenario.add_basic_land(P0, ManaColor::Red),
        scenario.add_basic_land(P0, ManaColor::Red),
    ];
    scenario.with_mana_pool(P0, pool(&[ManaType::Red]));
    let mut runner = scenario.build();

    let outcome = runner
        .cast(summons)
        .x(2)
        .sacrifice_with(&[lands[0], lands[1]])
        .resolve();

    outcome.assert_zone(&[lands[0], lands[1]], Zone::Graveyard);
    outcome.assert_zone(&[lands[2]], Zone::Battlefield);
    outcome.assert_zone(&[summons], Zone::Graveyard);

    let elementals: Vec<ObjectId> = outcome
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let object = &outcome.state().objects[id];
            object.is_token && object.name == "Elemental"
        })
        .collect();
    assert_eq!(elementals.len(), 2, "two Elemental tokens: {elementals:?}");
    for token in elementals {
        let object = &outcome.state().objects[&token];
        outcome.assert_power_toughness(token, 2, 2);
        assert_eq!(object.color, vec![ManaColor::Red]);
        assert!(
            object.card_types.subtypes.iter().any(|s| s == "Elemental"),
            "the token must be an Elemental: {:?}",
            object.card_types.subtypes
        );
    }
}
