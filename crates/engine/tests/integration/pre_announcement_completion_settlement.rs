//! One announcement-completion settlement — the pre-announcement-prompt route.
//!
//! CR 117.3c + CR 117.5 + CR 704.3 + CR 603.3b: a spell cast through one of the
//! engine's "choose before announcing" prompts is still an announcement. Once
//! it completes, state-based actions run, its triggers are placed with their
//! choices, and the player who cast it receives priority — not the active seat.
//!
//! Row E1 drives the `AlternativeCastChoice` prompt (Mulldrifter's evoke, the
//! engine's two-slot printed-vs-alternative decision) with a Kaervek the
//! Merciless observer controlled by the active player. Kaervek's targeted
//! trigger is the observable that the completion's placement happened; the
//! durable trigger-construction recipient is where the owed seat is carried.
//!
//! Oracle text below is verbatim from `data/mtgjson/AtomicCards.json`.
//! Head state (cf09ef8cda): RED on the recipient — the completion-side drain
//! opens Kaervek's target prompt with no recipient installed for the caster.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::game_state::{
    AlternativeCastKeyword, CastPaymentMode, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const KAERVEK_ORACLE: &str = "Whenever an opponent casts a spell, Kaervek deals damage equal to that spell's mana value to any target.";

/// CR 117.3c + CR 603.3b: the durable construction recipient the engine
/// persists across a trigger-construction prompt. The field is crate-private,
/// so it is read through the authoritative state's serialized form.
fn construction_recipient(runner: &GameRunner) -> Option<PlayerId> {
    serde_json::to_value(runner.state())
        .expect("the authoritative state serializes")
        .get("pending_trigger_construction_priority_recipient")
        .and_then(serde_json::Value::as_u64)
        .map(|seat| PlayerId(seat as u8))
}

fn assert_priority(runner: &GameRunner, player: PlayerId) {
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::Priority { player: holder } if *holder == player
        ),
        "expected Priority for {player:?}, got {:?}",
        runner.state().waiting_for
    );
}

fn triggered_count(runner: &GameRunner, source: ObjectId) -> usize {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| {
            entry.source_id == source
                && matches!(&entry.kind, StackEntryKind::TriggeredAbility { .. })
        })
        .count()
}

/// E1 (non-active pre-announcement spell completion): P1 casts Mulldrifter
/// through the evoke `AlternativeCastChoice` while P0's Kaervek watches.
///
/// CR 601.2i + CR 702.74a (evoke's alternative cost is announced as part of
/// casting) + CR 117.3c: P1 had priority when casting, so P1 receives priority
/// afterward. Kaervek's "any target" prompt is the placement seam; the caster's
/// seat must already be installed as the construction recipient there.
#[test]
fn e1_evoke_variant_completion_owes_the_non_active_caster_priority() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kaervek = scenario.add_real_card(P0, "Kaervek the Merciless", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Vedalken Orrery", Zone::Battlefield, db);
    let mulldrifter = scenario.add_real_card(P1, "Mulldrifter", Zone::Hand, db);
    // CR 601.2b: the variant menu is offered only when more than one cast
    // option is affordable. Five blue sources fund either the printed {4}{U}
    // (MV 5) or the evoke {2}{U}; with only the evoke cost available the engine
    // auto-elects Evoke and no `CastingVariantChoice` appears.
    for _ in 0..5 {
        scenario.add_basic_land(P1, ManaColor::Blue);
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    assert!(
        !runner.state().objects[&kaervek]
            .trigger_definitions
            .is_empty(),
        "REACH: Kaervek's cast trigger parsed from its Oracle text"
    );

    // CR 702.8a: Vedalken Orrery's flash permission lets P1 cast during P0's turn.
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority in their own precombat main");
    assert_priority(&runner, P1);

    let card_id = runner.state().objects[&mulldrifter].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: mulldrifter,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 announces Mulldrifter through the flash permission");
    // CR 118.9 + CR 702.74a: Mulldrifter's evoke is offered as the engine's
    // two-slot printed-vs-alternative decision, not as a `CastingVariantChoice`
    // menu.
    let WaitingFor::AlternativeCastChoice { keyword, .. } = runner.state().waiting_for.clone()
    else {
        panic!(
            "REACH: Mulldrifter offers its evoke alternative, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        keyword,
        AlternativeCastKeyword::Evoke,
        "REACH: the offered alternative cost is evoke"
    );
    runner
        .act(GameAction::ChooseAlternativeCast {
            choice: AlternativeCastDecision::Alternative,
        })
        .expect("P1 announces the evoke alternative cost");

    // Reach guard: the completed announcement triggered Kaervek and its
    // targeted prompt is the live wait.
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player, .. }
                | WaitingFor::TargetSelection { player, .. }
                if *player == P0
        ),
        "REACH: Kaervek's target prompt is open, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        construction_recipient(&runner),
        Some(P1),
        "CR 117.3c + CR 603.3b: the caster's seat is retained across the placement prompt"
    );
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == mulldrifter),
        "the evoke cast is on the stack: {:?}",
        runner.state().stack
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("P0 answers Kaervek's damage target");
    assert_eq!(
        triggered_count(&runner, kaervek),
        1,
        "CR 603.2c: the completion's cast event reaches Kaervek exactly once"
    );
    assert_priority(&runner, P1);
    assert_eq!(
        construction_recipient(&runner),
        None,
        "the construction finisher consumes the recipient"
    );
}

/// Synthetic untargeted cast observers with different effects: two of them,
/// controlled by the same player, raise the CR 603.3b ordering prompt when one
/// cast triggers both (identical triggers are not worth ordering).
const GAIN_OBSERVER_ORACLE: &str = "Whenever an opponent casts a spell, you gain 1 life.";
const DRAIN_OBSERVER_ORACLE: &str =
    "Whenever an opponent casts a spell, each opponent loses 1 life.";

/// E2 (non-active announcer, pre-announcement prompt answer opens the ordering
/// prompt): P1 casts Mulldrifter through the evoke `AlternativeCastChoice`
/// while P0 controls two synthetic untargeted cast observers.
///
/// CR 603.3b: the one cast triggers both, so P0 orders them. CR 117.3c: P1 had
/// priority when casting, so P1 is the announcer and is owed priority once the
/// order is answered, not the active seat. The announcer here is known only from
/// the stack entry the answer appended (`announcement_started_now_controller`),
/// because a pre-announcement prompt has no carrier.
#[test]
fn e2_pre_announcement_answer_that_opens_an_order_prompt_keeps_the_announcer() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let first = scenario
        .add_enchantment_from_oracle(P0, "Synthetic Cast Observer A", GAIN_OBSERVER_ORACLE)
        .id();
    let second = scenario
        .add_enchantment_from_oracle(P0, "Synthetic Cast Observer B", DRAIN_OBSERVER_ORACLE)
        .id();
    scenario.add_real_card(P1, "Vedalken Orrery", Zone::Battlefield, db);
    let mulldrifter = scenario.add_real_card(P1, "Mulldrifter", Zone::Hand, db);
    for _ in 0..5 {
        scenario.add_basic_land(P1, ManaColor::Blue);
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    for (label, id) in [("A", first), ("B", second)] {
        assert!(
            !runner.state().objects[&id].trigger_definitions.is_empty(),
            "REACH: observer {label}'s cast trigger parsed from its Oracle text"
        );
    }

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority in their own precombat main");
    assert_priority(&runner, P1);
    let card_id = runner.state().objects[&mulldrifter].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: mulldrifter,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 announces Mulldrifter through the flash permission");
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::AlternativeCastChoice { player, .. } if *player == P1
        ),
        "REACH: the pre-announcement prompt is the live wait, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseAlternativeCast {
            choice: AlternativeCastDecision::Alternative,
        })
        .expect("P1 announces the evoke alternative cost");

    let WaitingFor::OrderTriggers { triggers, player } = runner.state().waiting_for.clone() else {
        panic!(
            "REACH: the answer opens the observers' ordering prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "the observers belong to the active player");
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == mulldrifter),
        "REACH: the evoke cast is on the stack: {:?}",
        runner.state().stack
    );
    assert_eq!(
        construction_recipient(&runner),
        Some(P1),
        "CR 117.3c: the announcer's seat is carried across the ordering prompt"
    );

    let order: Vec<usize> = (0..triggers.len()).collect();
    runner
        .act(GameAction::OrderTriggers { order })
        .expect("P0 orders the observers");
    assert_priority(&runner, P1);
    assert_eq!(
        triggered_count(&runner, first) + triggered_count(&runner, second),
        2,
        "CR 603.3b: both ordered observers are on the stack: {:?}",
        runner.state().stack
    );
    assert_eq!(
        construction_recipient(&runner),
        None,
        "the construction finisher consumes the recipient"
    );
}
