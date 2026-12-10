//! Issue #10000: an enters-with counter placement that follows an intervening
//! keyword rider must not be silently dropped.
//!
//! Line under test (synthetic; no printed card carries a second counter
//! placement after the keyword rider. The nearest printed cards are Faerie
//! Squadron, "If this creature was kicked, it enters with two +1/+1 counters
//! on it and with flying.", and Voidpouncer, "... it enters with two +1/+1
//! counters and a trample counter on it and with haste."):
//!
//! "If this creature was kicked, it enters with two +1/+1 counters on it and
//! with flying and with a lifelink counter on it."
//!
//! CR 614.1c: the whole "enters with ..." sentence is one replacement effect,
//! so a kicked creature (CR 702.33d) enters with two +1/+1 counters, flying,
//! AND a lifelink counter (CR 122.1b: a keyword counter grants its keyword).
//! The parser may instead fail closed with an honest `enters_with_clause` gap;
//! what it must not do is report the line supported while dropping the
//! lifelink counter.

use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::parser::oracle_replacement::{enters_with_fails_closed, EntersWithGap};
use engine::types::ability::{AbilityCost, AdditionalCost, AdditionalCostRepeatability, Effect};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{Keyword, KeywordKind};
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const NAME: &str = "Synthetic Kicker Squadron";
const LINE: &str = "If this creature was kicked, it enters with two +1/+1 counters on it and with flying and with a lifelink counter on it.";

/// Casts the creature with its kicker paid and returns it on the battlefield.
fn cast_kicked(runner: &mut GameRunner, creature: ObjectId) {
    let card = runner.state().objects[&creature].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: creature,
            card_id: card,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 casts the creature");
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::OptionalCostChoice { .. }
        ),
        "the engine must offer the kicker choice, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalCost { index: 0 })
        .expect("P0 pays the kicker");
    while runner.state().objects.get(&creature).map(|o| o.zone) != Some(Zone::Battlefield) {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("unexpected waiting state while resolving: {other:?}"),
        }
    }
}

#[test]
#[ignore = "issue #10000: a counter placement after an intervening keyword rider is silently dropped (counters {Plus1Plus1: 2}, no lifelink counter, no gap)"]
fn counter_placement_after_keyword_rider_is_kept_or_fails_closed() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let creature = scenario
        .add_creature_to_hand_from_oracle(P0, NAME, 1, 1, LINE)
        .with_mana_cost(ManaCost::generic(1))
        // CR 702.33a: Kicker {1}, a non-repeatable optional additional cost.
        .with_additional_cost(AdditionalCost::Kicker {
            costs: vec![AbilityCost::Mana {
                cost: ManaCost::generic(1),
            }],
            repeatability: AdditionalCostRepeatability::Once,
        })
        .id();
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::Green);
    }
    let mut runner = scenario.build();

    let gap_abilities = runner.state().objects[&creature]
        .abilities
        .iter()
        .filter(|a| {
            matches!(&*a.effect, Effect::Unimplemented { name, .. } if name == "enters_with_clause")
        })
        .count();
    if enters_with_fails_closed(LINE, NAME) == Some(EntersWithGap::Clause) {
        // Honest fail-closed outcome: the line is reported as a gap.
        assert_eq!(
            gap_abilities, 1,
            "a fail-closed line must surface as one enters_with_clause gap"
        );
        return;
    }
    assert_eq!(
        gap_abilities, 0,
        "the line was not failed closed, so it must parse as supported"
    );

    cast_kicked(&mut runner, creature);
    let obj = &runner.state().objects[&creature];
    // Reach guards: the kicked replacement applied, including the rider.
    assert_eq!(
        obj.counters.get(&CounterType::Plus1Plus1).copied(),
        Some(2),
        "reach guard: the kicked replacement placed two +1/+1 counters"
    );
    assert!(
        obj.has_keyword(&Keyword::Flying),
        "reach guard: the \"and with flying\" rider applied"
    );
    // CR 614.1c + CR 122.1b: the second placement is part of the same
    // replacement, so the lifelink counter is placed too.
    assert_eq!(
        obj.counters
            .get(&CounterType::Keyword(KeywordKind::Lifelink))
            .copied(),
        Some(1),
        "CR 614.1c: the lifelink counter after the keyword rider must be placed, counters: {:?}",
        obj.counters
    );
    assert!(
        obj.has_keyword(&Keyword::Lifelink),
        "CR 122.1b: the lifelink counter grants lifelink"
    );
}
