//! `legal_actions` reads the same flat list as `legal_actions_full`, from the
//! same prepared state, and builds neither display product (the spell-cost map
//! and the per-object grouping). `legal_actions_with_costs` builds the cost map
//! but not the grouping.

use crate::support::shared_card_db;
use engine::ai_support::{
    legal_actions, legal_actions_full, legal_actions_with_costs, LegalActionsFull,
};
use engine::database::CardDatabase;
use engine::game::perf_counters;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{
    AutoMayChoice, CastPaymentMode, GameState, MayTriggerAutoChoiceScope, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// Verbatim Oracle text (Scryfall), used in assertion messages.
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const CELESTIAL_PRISM: &str = "{2}, {T}: Add one mana of any color.";
const SOULS_ATTENDANT: &str = "Whenever another creature enters, you may gain 1 life.";

struct BoltBoard {
    runner: GameRunner,
    bolt: ObjectId,
    prism: ObjectId,
    bears: ObjectId,
    mountains: Vec<ObjectId>,
}

/// P0: Lightning Bolt in hand, Celestial Prism and three Mountains on the
/// battlefield. P1: Grizzly Bears on the battlefield. P0 has priority in its
/// precombat main phase.
fn bolt_board(db: &CardDatabase) -> BoltBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let prism = scenario.add_real_card(P0, "Celestial Prism", Zone::Battlefield, db);
    let mountains = (0..3)
        .map(|_| scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db))
        .collect();
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    BoltBoard {
        runner,
        bolt,
        prism,
        bears,
        mountains,
    }
}

/// Asserts that `legal_actions` and `legal_actions_with_costs` return exactly
/// the flat list (in order) and cost map of `legal_actions_full`, and returns
/// the full product for further reach guards.
fn assert_flat_parity(state: &GameState, label: &str) -> LegalActionsFull {
    let full = legal_actions_full(state);
    assert_eq!(
        legal_actions(state),
        full.0,
        "{label}: `legal_actions` must equal `legal_actions_full(state).0`, in order"
    );
    assert_eq!(
        legal_actions_with_costs(state),
        (full.0.clone(), full.1.clone()),
        "{label}: `legal_actions_with_costs` must equal the flat list and cost map of \
         `legal_actions_full`"
    );
    full
}

fn chooses_target(actions: &[GameAction], target: &TargetRef) -> bool {
    actions.iter().any(|action| {
        matches!(action, GameAction::ChooseTarget { target: Some(chosen) } if chosen == target)
    })
}

#[test]
fn legal_actions_builds_no_display_products_at_priority() {
    let db = shared_card_db().expect("the committed integration card fixture loads");
    let BoltBoard {
        runner,
        bolt,
        prism,
        ..
    } = bolt_board(db);
    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });

    // Positive reach guard: on this board the full entry point builds both
    // display products.
    perf_counters::reset();
    let full = legal_actions_full(state);
    let full_work = perf_counters::snapshot();
    assert_eq!(
        full_work.legal_actions_spell_cost_sweeps, 1,
        "reach: `legal_actions_full` sweeps spell costs once at priority"
    );
    assert!(
        full_work.grouped_mana_readiness_state_clones >= 1,
        "reach: `legal_actions_full` groups Celestial Prism ({CELESTIAL_PRISM}) through the \
         mana-readiness simulation"
    );
    assert!(
        full.1.contains_key(&bolt),
        "reach: the cost map holds Lightning Bolt ({LIGHTNING_BOLT}) from hand"
    );
    // CR 605.3a: the mana ability is offered on the board map.
    assert!(
        full.2
            .get(&prism)
            .is_some_and(|bucket| bucket.iter().any(|action| matches!(
                action,
                GameAction::ActivateAbility { source_id, .. } if *source_id == prism
            ))),
        "reach: the board map offers Celestial Prism's mana ability ({CELESTIAL_PRISM})"
    );

    // R1 + R2: the flat entry point builds neither display product.
    perf_counters::reset();
    let flat = legal_actions(state);
    let flat_work = perf_counters::snapshot();
    assert_eq!(
        flat_work.legal_actions_spell_cost_sweeps, 0,
        "revert-failing: on base `legal_actions` = `legal_actions_full`, sweeps = 1"
    );
    assert_eq!(
        flat_work.grouped_mana_readiness_state_clones, 0,
        "revert-failing: on base `legal_actions` = `legal_actions_full`, grouped mana-readiness \
         clones >= 1"
    );
    assert_eq!(flat, full.0, "the flat list is unchanged");
    // CR 117.1a: an instant may be cast whenever its controller has priority.
    assert!(
        flat.iter().any(|action| matches!(
            action,
            GameAction::CastSpell { object_id, .. } if *object_id == bolt
        )),
        "reach: Lightning Bolt ({LIGHTNING_BOLT}) is castable at priority"
    );

    // R4: both paths take the same preparation.
    assert_eq!(
        flat_work.priority_cast_probe_builds, full_work.priority_cast_probe_builds,
        "`legal_actions` and `legal_actions_full` share one preparation"
    );
    assert_eq!(
        flat_work.priority_cast_probe_state_clones, full_work.priority_cast_probe_state_clones,
        "`legal_actions` and `legal_actions_full` share one preparation"
    );

    // R3: the cost entry point builds the cost map but not the grouping.
    perf_counters::reset();
    let (with_costs, costs) = legal_actions_with_costs(state);
    let costs_work = perf_counters::snapshot();
    assert_eq!(
        costs_work.legal_actions_spell_cost_sweeps, 1,
        "`legal_actions_with_costs` sweeps spell costs once at priority"
    );
    assert_eq!(
        costs_work.grouped_mana_readiness_state_clones, 0,
        "revert-failing: on base `legal_actions_with_costs` = `legal_actions_full`, grouped \
         mana-readiness clones >= 1"
    );
    assert_eq!(with_costs, full.0, "the flat list is unchanged");
    assert_eq!(costs, full.1, "the cost map is unchanged");
    assert!(!costs.is_empty(), "reach: the cost map is not empty");
}

#[test]
fn legal_actions_match_the_full_flat_list_at_every_prompt() {
    let db = shared_card_db().expect("the committed integration card fixture loads");

    // Priority with a castable spell.
    let BoltBoard {
        mut runner,
        bolt,
        prism,
        bears,
        mountains,
    } = bolt_board(db);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    let full = assert_flat_parity(runner.state(), "priority");
    // CR 117.1a: an instant may be cast whenever its controller has priority.
    assert!(
        full.0.iter().any(|action| matches!(
            action,
            GameAction::CastSpell { object_id, .. } if *object_id == bolt
        )),
        "priority: Lightning Bolt ({LIGHTNING_BOLT}) is castable"
    );
    assert!(
        full.0.contains(&GameAction::PassPriority),
        "priority: passing is offered"
    );

    // Target selection.
    let card_id = runner.state().objects[&bolt].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: bolt,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("P0 may cast Lightning Bolt");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { player: P0, .. }
        ),
        "Lightning Bolt asks for its target: {:?}",
        runner.state().waiting_for
    );
    let full = assert_flat_parity(runner.state(), "target selection");
    // CR 601.2c + CR 115.4: "any target" is a creature, player, planeswalker or
    // battle, so the Bears and P1 are offered and the noncreature permanents
    // are not.
    assert!(
        chooses_target(&full.0, &TargetRef::Object(bears)),
        "target selection: Grizzly Bears is a legal target for {LIGHTNING_BOLT}"
    );
    assert!(
        chooses_target(&full.0, &TargetRef::Player(P1)),
        "target selection: P1 is a legal target for {LIGHTNING_BOLT}"
    );
    assert!(
        !chooses_target(&full.0, &TargetRef::Object(prism)),
        "target selection: Celestial Prism is not a legal target for {LIGHTNING_BOLT}"
    );
    assert!(
        !mountains
            .iter()
            .any(|&mountain| chooses_target(&full.0, &TargetRef::Object(mountain))),
        "target selection: no Mountain is a legal target for {LIGHTNING_BOLT}"
    );

    // Mana payment.
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bears)),
        })
        .expect("Grizzly Bears is a legal target");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ManaPayment { player: P0, .. }
        ),
        "Lightning Bolt's manual payment opens: {:?}",
        runner.state().waiting_for
    );
    let full = assert_flat_parity(runner.state(), "mana payment");
    // CR 601.2g + CR 605.3a: mana abilities may be activated during the payment
    // window; land mana is offered on the board map, never in the flat list.
    assert!(
        mountains
            .iter()
            .any(|&mountain| full.2.get(&mountain).is_some_and(|bucket| {
                bucket.iter().any(|action| matches!(
                action,
                GameAction::TapLandForMana { selection, .. } if selection.source.object_id == mountain
            ))
            })),
        "mana payment: the board map offers a Mountain's mana ability"
    );
    assert!(
        !full
            .0
            .iter()
            .any(|action| matches!(action, GameAction::TapLandForMana { .. })),
        "mana payment: land mana stays out of the flat list"
    );
    // Parity cannot see the per-object grouping come back, so count it. Positive
    // reach guard: at this prompt the full entry point runs Celestial Prism's
    // mana ability through the mana-readiness simulation, so the zero counts for
    // the two lighter entry points are not vacuous.
    perf_counters::reset();
    let _ = legal_actions_full(runner.state());
    let full_work = perf_counters::snapshot();
    assert!(
        full_work.grouped_mana_readiness_state_clones >= 1,
        "reach: at mana payment `legal_actions_full` groups Celestial Prism ({CELESTIAL_PRISM}) \
         through the mana-readiness simulation"
    );
    perf_counters::reset();
    let _ = legal_actions(runner.state());
    let flat_work = perf_counters::snapshot();
    assert_eq!(
        flat_work.grouped_mana_readiness_state_clones, 0,
        "mana payment: `legal_actions` builds no per-object grouping; if it delegated to \
         `legal_actions_full` here, grouped mana-readiness clones would be >= 1"
    );
    perf_counters::reset();
    let _ = legal_actions_with_costs(runner.state());
    let costs_work = perf_counters::snapshot();
    assert_eq!(
        costs_work.grouped_mana_readiness_state_clones, 0,
        "mana payment: `legal_actions_with_costs` builds no per-object grouping; if it delegated \
         to `legal_actions_full` here, grouped mana-readiness clones would be >= 1"
    );

    // Keyed optional-effect choice (second board).
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attendant = scenario.add_real_card(P0, "Soul's Attendant", Zone::Battlefield, db);
    let creature = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    for _ in 0..2 {
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    let card_id = runner.state().objects[&creature].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: creature,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 may cast Grizzly Bears with two Forests");
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority can be passed");
    }
    // CR 603.5: the "may" is chosen when the ability resolves.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice {
                player: P0,
                source_id,
                may_trigger_key: Some(_),
                ..
            } if source_id == attendant
        ),
        "Soul's Attendant ({SOULS_ATTENDANT}) asks its keyed 'may' on resolution: {:?}",
        runner.state().waiting_for
    );
    let full = assert_flat_parity(runner.state(), "keyed optional effect");
    for choice in [AutoMayChoice::Accept, AutoMayChoice::Decline] {
        let remember = GameAction::DecideOptionalEffectAndRemember {
            choice,
            scope: MayTriggerAutoChoiceScope::ExactInstance,
        };
        assert!(
            full.0.contains(&remember),
            "keyed optional effect: the flat list offers {remember:?}"
        );
    }
}
