//! Runtime regression for GitHub issue #4369 — Ashling, the Limitless's delayed
//! "sacrifice it unless you pay {W}{U}{B}{R}{G}".
//!
//! Front-face Oracle: "Whenever you sacrifice a nontoken Elemental, create a
//! token that's a copy of it. ... At the beginning of your next end step,
//! sacrifice it unless you pay {W}{U}{B}{R}{G}."
//!
//! The reported bug was a runtime TIMING bug, not just AST placement: the
//! {W}{U}{B}{R}{G} alternative cost was demanded when the token COPY was created
//! (on the parent "Whenever you sacrifice" trigger) instead of at the next end
//! step on the delayed sacrifice. Root cause: the trigger-level
//! `extract_unless_pay_modifier` scanned the whole multi-sentence effect, found
//! the "unless" in the delayed end-step sentence, and hoisted the cost onto the
//! parent trigger (CR 118.12a payment surfaced at the wrong time). The cost
//! belongs to the `CreateDelayedTrigger`'s inner sacrifice (CR 603.7a).
//!
//! This drives the REAL parse → sacrifice-event → trigger → token → delayed-
//! trigger → end-step → unless-payment pipeline. Ashling is synthesized from
//! Oracle text (live parse, so the trigger reflects current parser source, not a
//! stored/stale card-data AST). A nontoken Elemental is sacrificed through the
//! production `sacrifice::resolve` seam; the parent trigger resolves and creates
//! the token. The discriminating checkpoints are:
//!   (1) NO `UnlessPayment` prompt surfaces when the token is created, and
//!   (2) the `{W}{U}{B}{R}{G}` `UnlessPayment` prompt surfaces only when the
//!       delayed trigger resolves at the next end step,
//! and both the paid (token survives) and declined (token sacrificed) paths
//! behave correctly.
//!
//! CR 603.7a: a delayed triggered ability triggers (and its cost is paid) only
//! when its condition is met, here "at the beginning of your next end step".
//! CR 118.12 / CR 118.12a: "unless you pay" is an alternative the controller may
//! decline; declining lets the otherwise-effect (the sacrifice) happen.

use engine::game::effects::sacrifice::resolve as resolve_sacrifice;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::process_triggers;
use engine::types::ability::{Effect, QuantityExpr, ResolvedAbility, TargetFilter, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const ASHLING: &str = "Whenever you sacrifice a nontoken Elemental, create a token that's a copy of it. The token gains haste until end of turn. At the beginning of your next end step, sacrifice it unless you pay {W}{U}{B}{R}{G}.";

/// Build Ashling + a nontoken Elemental on P0's battlefield, sacrifice the
/// Elemental through the production seam, resolve the parent trigger, and
/// advance to the next end step where the delayed `UnlessPayment` prompt
/// surfaces. Returns the runner (parked at the prompt) and the created token id.
///
/// Asserts the discriminator along the way: NO payment is demanded when the
/// token is created (checkpoint 1).
fn run_to_end_step_unless_prompt() -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    // Ashling, built from Oracle text through the real parse + synthesis
    // pipeline so the (fixed) parent + delayed triggers are installed.
    let ashling = scenario
        .add_creature_from_oracle(P0, "Ashling, the Limitless", 3, 3, ASHLING)
        .with_subtypes(vec!["Elemental"])
        .id();

    // The sacrifice victim: a nontoken Elemental under P0's control.
    let elemental = scenario
        .add_creature(P0, "Fire Elemental", 5, 4)
        .with_subtypes(vec!["Elemental"])
        .id();

    let mut runner = scenario.build();

    // Sacrifice the Elemental through the production `sacrifice::resolve` seam.
    // `SpecificObject` targets exactly the victim (Ashling is itself an
    // Elemental, so a type filter would be ambiguous).
    let sac = ResolvedAbility::new(
        Effect::Sacrifice {
            target: TargetFilter::SpecificObject { id: elemental },
            count: QuantityExpr::Fixed { value: 1 }.into(),
            min_count: 0,
        },
        vec![TargetRef::Object(elemental)],
        ashling,
        P0,
    );
    let mut events = Vec::new();
    resolve_sacrifice(runner.state_mut(), &sac, &mut events).expect("sacrifice resolves");
    process_triggers(runner.state_mut(), &events);

    // The parent "Whenever you sacrifice a nontoken Elemental" trigger is queued.
    assert_eq!(
        runner.state().stack.len(),
        1,
        "sacrificing a nontoken Elemental must fire Ashling's parent trigger"
    );

    // Resolve the parent trigger: it creates the token copy and installs the
    // delayed end-step sacrifice trigger.
    runner.advance_until_stack_empty();

    // CHECKPOINT 1 (the discriminator): the {W}{U}{B}{R}{G} cost must NOT be
    // demanded now, at token creation. Before the fix the cost was hoisted onto
    // this parent trigger and `WaitingFor::UnlessPayment` surfaced here.
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::UnlessPayment { .. }),
        "CR 603.7a: no payment may be demanded when the token is created — the \
         unless-cost belongs to the delayed end-step sacrifice; got {:?}",
        runner.state().waiting_for
    );

    // The parent trigger produced a token copy and installed the delayed trigger.
    let token = runner
        .state()
        .objects
        .values()
        .find(|o| o.controller == P0 && o.zone == Zone::Battlefield && o.is_token)
        .map(|o| o.id)
        .expect("the parent trigger must create a token copy of the sacrificed Elemental");
    assert!(
        !runner.state().delayed_triggers.is_empty(),
        "the delayed end-step 'sacrifice it unless you pay' trigger must be installed"
    );

    // Advance toward the next end step. Cross combat by declaring no attackers
    // (the harness surfaces `WaitingFor::DeclareAttackers` as a turn-based action
    // that plain priority passes cannot answer), then advance to the end step and
    // resolve the now-firing delayed trigger off the stack — it surfaces the
    // unless-payment prompt (CHECKPOINT 2).
    runner.advance_to_combat();
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![],
            bands: vec![],
        })
        .expect("declare no attackers to cross combat");
    runner.advance_to_end_step();
    runner.advance_until_stack_empty();

    // CHECKPOINT 2: the prompt is Ashling's controller paying at the end step.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::UnlessPayment { player: P0, .. }
        ),
        "the {{W}}{{U}}{{B}}{{R}}{{G}} unless-cost must be offered to P0 when the \
         delayed trigger resolves; got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().phase,
        Phase::End,
        "the cost is offered at the next end step (CR 603.7a)"
    );

    (runner, token)
}

/// Declining the {W}{U}{B}{R}{G} payment sacrifices the token (CR 118.12a).
#[test]
fn ashling_delayed_unless_pay_declined_sacrifices_token() {
    let (mut runner, token) = run_to_end_step_unless_prompt();

    runner
        .act(GameAction::PayUnlessCost { pay: false })
        .expect("declining the unless-cost must be accepted");
    runner.advance_until_stack_empty();

    // The token is sacrificed — no longer on the battlefield (a token in the
    // graveyard ceases to exist as a state-based action, CR 704.5d).
    assert!(
        runner
            .state()
            .objects
            .get(&token)
            .is_none_or(|o| o.zone != Zone::Battlefield),
        "declining the {{W}}{{U}}{{B}}{{R}}{{G}} cost must sacrifice the token"
    );
}

/// Paying the {W}{U}{B}{R}{G} keeps the token on the battlefield (CR 118.12).
#[test]
fn ashling_delayed_unless_pay_paid_keeps_token() {
    let (mut runner, token) = run_to_end_step_unless_prompt();

    // Fund P0's pool with one of each color to pay {W}{U}{B}{R}{G}.
    for color in [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
    ] {
        let _ = runner
            .state_mut()
            .add_mana_to_pool(P0, ManaUnit::new(color, ObjectId(0), false, vec![]));
    }

    runner
        .act(GameAction::PayUnlessCost { pay: true })
        .expect("paying the unless-cost must be accepted");
    runner.advance_until_stack_empty();

    // The token survives — the alternative cost was paid, so the sacrifice does
    // not happen.
    assert_eq!(
        runner.state().objects.get(&token).map(|o| o.zone),
        Some(Zone::Battlefield),
        "paying the {{W}}{{U}}{{B}}{{R}}{{G}} cost must keep the token on the battlefield"
    );
}

/// `player` is asked for {W}{U}{B}{R}{G} in their own end step.
fn assert_asked_at_own_end_step(runner: &GameRunner, player: PlayerId) {
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::UnlessPayment { player: asked, .. } if asked == player),
        "{player:?} must be asked, got {:?}",
        state.waiting_for
    );
    assert_eq!((state.phase, state.active_player), (Phase::End, player));
}

/// CR 603.7e + CR 707.10: P0 copies P1's trigger with Return the Favor ("+ {1} —
/// Copy target instant spell, sorcery spell, activated ability, or triggered
/// ability. ..."). The copy is P0's ability, so P0 creates a token and P0 is asked
/// at P0's next end step; P1's original asks P1 at P1's next end step.
#[test]
fn a_copied_ashling_trigger_asks_the_player_who_copied_it() {
    let Some(db) = shared_card_db() else {
        return;
    };
    for pay in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PostCombatMain);
        let ashling = scenario.add_real_card(P1, "Ashling, the Limitless", Zone::Battlefield, db);
        let elemental = scenario.add_real_card(P1, "Fire Elemental", Zone::Battlefield, db);
        let favor = scenario.add_real_card(P0, "Return the Favor", Zone::Hand, db);
        for _ in 0..3 {
            scenario.add_basic_land(P0, ManaColor::Red);
        }
        for player in [P0, P1] {
            for _ in 0..3 {
                scenario.add_real_card(player, "Forest", Zone::Library, db);
            }
        }
        let mut runner = scenario.build();

        let sacrifice = ResolvedAbility::new(
            Effect::Sacrifice {
                target: TargetFilter::SpecificObject { id: elemental },
                count: QuantityExpr::Fixed { value: 1 }.into(),
                min_count: 0,
            },
            vec![TargetRef::Object(elemental)],
            ashling,
            P1,
        );
        let mut events = Vec::new();
        resolve_sacrifice(runner.state_mut(), &sacrifice, &mut events)
            .expect("P1 sacrifices the Elemental");
        process_triggers(runner.state_mut(), &events);
        assert_eq!(runner.state().stack.len(), 1);
        let trigger = runner.state().stack[0].id;

        runner
            .cast(favor)
            .modes(&[0])
            .target_object(trigger)
            .commit();
        runner.pass_both_players();
        let controllers: Vec<_> = runner
            .state()
            .stack
            .iter()
            .map(|entry| (entry.source_id, entry.controller))
            .collect();
        assert_eq!(controllers, [(ashling, P1), (ashling, P0)]);
        runner.advance_until_stack_empty();

        let [copied_token, original_token] = [P0, P1].map(|player| {
            let tokens: Vec<_> = runner
                .state()
                .objects
                .values()
                .filter(|o| o.is_token && o.zone == Zone::Battlefield && o.controller == player)
                .map(|o| o.id)
                .collect();
            assert_eq!(tokens.len(), 1, "{player:?} created one token");
            tokens[0]
        });
        let on_battlefield = |runner: &GameRunner, token: ObjectId| {
            runner
                .state()
                .objects
                .get(&token)
                .is_some_and(|o| o.zone == Zone::Battlefield)
        };

        runner.advance_to_end_step();
        runner.advance_until_stack_empty();
        assert_asked_at_own_end_step(&runner, P0);
        if pay {
            for color in [
                ManaType::White,
                ManaType::Blue,
                ManaType::Black,
                ManaType::Red,
                ManaType::Green,
            ] {
                let _ = runner
                    .state_mut()
                    .add_mana_to_pool(P0, ManaUnit::new(color, ObjectId(0), false, vec![]));
            }
        }
        runner
            .act(GameAction::PayUnlessCost { pay })
            .expect("P0 answers");
        runner.advance_until_stack_empty();
        assert_eq!(on_battlefield(&runner, copied_token), pay);
        assert!(on_battlefield(&runner, original_token));

        runner.advance_to_upkeep();
        assert_eq!(runner.state().active_player, P1);
        runner.advance_to_combat();
        runner
            .act(GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            })
            .expect("P1 declares no attackers");
        runner.advance_to_end_step();
        runner.advance_until_stack_empty();
        assert_asked_at_own_end_step(&runner, P1);
        runner
            .act(GameAction::PayUnlessCost { pay: false })
            .expect("P1 declines");
        runner.advance_until_stack_empty();
        assert!(!on_battlefield(&runner, original_token));
        assert_eq!(on_battlefield(&runner, copied_token), pay);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }
}
