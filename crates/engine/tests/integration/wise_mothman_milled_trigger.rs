//! Regression: GitHub issue #406 — The Wise Mothman ("Whenever one or more
//! nonland cards are milled, …") and the broader milled-trigger class.
//!
//! Bug: the Oracle parser never emitted `TriggerMode::Milled` for any
//! "…cards are milled" / "…mills a card" condition. Every milled-trigger card
//! (The Wise Mothman, Glowing One, Infesting Radroach, Mirelurk Queen,
//! Screeching Scorchbeast, Zellix Sanity Flayer) parsed its mill trigger to
//! `TriggerMode::Unknown`, so the trigger never fired even though the runtime
//! matcher (`game/trigger_matchers.rs::match_milled`) was already correct.
//!
//! Fix: `parser/oracle_trigger.rs::try_parse_event` now recognizes both the
//! passive ("are milled") and active ("mills <object>") mill predicates and
//! emits `TriggerMode::Milled` (CR 701.17a). The "one or more …" batched
//! semantics are stamped by the existing caller plumbing (`def.batched`).
//!
//! These tests drive a *real* mill through `apply` — a Tome Scour spell
//! ("Target player mills five cards") resolves and produces genuine
//! `ZoneChanged { from: Library, to: Graveyard }` events — and assert the
//! milled trigger fires as a consequence. No synthetic `GameEvent` is injected.

use engine::database::card_db::CardDatabase;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{ActionResult, CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::PlayerId;

use crate::support::shared_card_db as load_db;

/// Give P0 the mana to cast Tome Scour ({U}).
fn add_blue_mana(runner: &mut engine::game::scenario::GameRunner) {
    let dummy = ObjectId(0);
    let pool = &mut runner
        .state_mut()
        .players
        .iter_mut()
        .find(|p| p.id == P0)
        .unwrap()
        .mana_pool;
    pool.add(ManaUnit::new(ManaType::Blue, dummy, false, vec![]));
}

/// Cast P0's Tome Scour ("Target player mills five cards") aimed at
/// `mill_target`'s library and return the `ActionResult` after the target is
/// chosen — the spell is on the stack, not yet resolved. The mill events are
/// produced when the caller resolves the stack.
fn cast_tome_scour(
    runner: &mut engine::game::scenario::GameRunner,
    tome_scour: ObjectId,
    mill_target: PlayerId,
) -> ActionResult {
    let card_id = runner.state().objects[&tome_scour].card_id;
    let mut result = runner
        .act(GameAction::CastSpell {
            object_id: tome_scour,
            card_id,
            targets: vec![],

            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Tome Scour cast should be accepted");

    // Tome Scour targets a player — choose `mill_target` explicitly so the
    // mill lands on the intended library.
    if matches!(result.waiting_for, WaitingFor::TargetSelection { .. }) {
        result = runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(mill_target)),
            })
            .expect("Tome Scour should accept the chosen player target");
    }
    result
}

/// Issue #406 — the issue card. The Wise Mothman's passive batched milled
/// trigger ("Whenever one or more nonland cards are milled, put a +1/+1
/// counter on each of up to X target creatures…") must FIRE when nonland cards
/// are milled. Because the trigger has up-to-X creature targets, a fired
/// trigger surfaces an interactive `TriggerTargetSelection`; pre-fix the
/// `Unknown` mode meant the trigger never fired and no prompt ever appeared.
#[test]
fn wise_mothman_passive_milled_trigger_fires() {
    let Some(db) = load_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    // The Wise Mothman on P0's battlefield — the milled-trigger payoff card.
    scenario.add_real_card(P0, "The Wise Mothman", Zone::Battlefield, db);

    // Tome Scour in P0's hand — the real mill source ({U}: mill five cards).
    let tome_scour = scenario.add_real_card(P0, "Tome Scour", Zone::Hand, db);

    // P0's library top: five nonland cards (Lightning Bolt is an instant), so
    // the Mill 5 mills exactly five nonland cards. Padding keeps the library
    // non-empty so the mill is not truncated.
    for _ in 0..9 {
        scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    }

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    add_blue_mana(&mut runner);

    // Mill P0's own library — the passive "are milled" trigger fires
    // regardless of whose cards are milled.
    let result = cast_tome_scour(&mut runner, tome_scour, P0);

    // Drive the stack until the milled trigger surfaces its target selection.
    // A `TriggerTargetSelection` here is direct proof the milled trigger fired:
    // pre-fix (mode == Unknown) the trigger never entered `process_triggers`.
    let mut result = result;
    let mut guard = 0;
    while !matches!(
        result.waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ) {
        guard += 1;
        assert!(
            guard < 64,
            "The Wise Mothman's milled trigger never fired — expected a \
             TriggerTargetSelection prompt after milling five nonland cards; \
             last waiting_for = {:?}",
            result.waiting_for
        );
        result = match runner.act(GameAction::PassPriority) {
            Ok(r) => r,
            Err(_) => panic!(
                "stack stalled before the milled trigger fired; \
                 last waiting_for = {:?}",
                result.waiting_for
            ),
        };
    }

    // The five nonland cards really moved Library -> Graveyard.
    assert_eq!(
        runner.state().players[0].graveyard.len(),
        6, // 5 milled + Tome Scour itself
        "five cards should have been milled into P0's graveyard (plus Tome Scour)"
    );

    // Resolve the milled trigger by choosing zero of the up-to-X targets.
    runner
        .act(GameAction::SelectTargets { targets: vec![] })
        .expect("choosing zero up-to-X targets should be legal");
    runner.advance_until_stack_empty();
}

/// Active-voice milled trigger: Glowing One ("Whenever a player mills a nonland
/// card, you gain 1 life."). This per-card (non-batched) trigger fires once per
/// milled nonland card, with an observable life-gain effect — so we can assert
/// the exact firing count end-to-end.
#[test]
fn glowing_one_active_milled_trigger_gains_life_per_card() {
    let Some(db) = load_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 20);

    // Glowing One on P0's battlefield — the active-voice milled-trigger card.
    scenario.add_real_card(P0, "Glowing One", Zone::Battlefield, db);

    // Tome Scour in P0's hand; it mills the *opponent's* library so the
    // active-voice "a player mills" subject is satisfied.
    let tome_scour = scenario.add_real_card(P0, "Tome Scour", Zone::Hand, db);

    // P1's library top: five nonland cards — each milled nonland card fires
    // Glowing One's trigger once (CR 603.2c — per-event, not batched).
    for _ in 0..9 {
        scenario.add_real_card(P1, "Lightning Bolt", Zone::Library, db);
    }

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    add_blue_mana(&mut runner);

    let life_before = runner.life(P0);

    // Mill P1's library — the active-voice "a player mills" subject fires for
    // any milling player.
    cast_tome_scour(&mut runner, tome_scour, P1);
    runner.advance_until_stack_empty();

    // Five nonland cards milled => Glowing One's trigger fired five times =>
    // P0 gained five life. Pre-fix (mode == Unknown) the trigger never fired
    // and life would be unchanged.
    assert_eq!(
        runner.life(P0),
        life_before + 5,
        "Glowing One's active-voice milled trigger must fire once per milled \
         nonland card (5 cards => +5 life)"
    );

    // The five cards genuinely left P1's library for their graveyard.
    assert_eq!(
        runner.state().players[1].graveyard.len(),
        5,
        "five cards should have been milled into P1's graveyard"
    );
}

/// V1/V2/V3's shared board: one event stream, both trigger polarities.
///
/// P0's battlefield carries **Glowing One** (action-worded, per-card, life
/// delta) and **Undead Alchemist** (endpoint-worded — "whenever a creature card
/// is put into an opponent's graveyard from their library", per-card, token
/// delta). P0 casts Tome Scour at P1, so both subjects are satisfied by the same
/// milled cards. `divert` adds Rest in Peace, whose replacement sends every
/// graveyard-bound card to exile instead.
fn milled_both_polarity_board(
    db: &'static CardDatabase,
    divert: bool,
) -> (engine::game::scenario::GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 20);

    scenario.add_real_card(P0, "Glowing One", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Undead Alchemist", Zone::Battlefield, db);
    if divert {
        scenario.add_real_card(P0, "Rest in Peace", Zone::Battlefield, db);
    }

    let tome_scour = scenario.add_real_card(P0, "Tome Scour", Zone::Hand, db);

    // Nonland CREATURE cards, so one mill satisfies both trigger subjects.
    for _ in 0..9 {
        scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
    }

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    add_blue_mana(&mut runner);
    (runner, tome_scour)
}

/// Zombie tokens P0 controls — Undead Alchemist's observable, and the
/// graveyard-arrival witness for the milled cards (its trigger exiles each card
/// it sees, so counting P1's graveyard afterwards would count zero either way).
fn p0_zombie_tokens(runner: &engine::game::scenario::GameRunner) -> usize {
    runner
        .state()
        .objects
        .values()
        .filter(|obj| {
            obj.is_token
                && obj.zone == Zone::Battlefield
                && obj.controller == P0
                && obj.name.contains("Zombie")
        })
        .count()
}

/// V1 + V3 — CR 701.17a + CR 701.17c + CR 614.6. Under a graveyard-diverting
/// replacement the milled cards land in exile, and the two trigger families must
/// DIVERGE on that same event stream: the action-worded one still fires (the
/// keyword action happened, and CR 701.17c contemplates finding the card in the
/// zone it reached), the endpoint-worded one correctly does not (nothing was put
/// into a graveyard from a library).
///
/// Pre-fix the action-worded trigger went silent too, because `match_milled`
/// required `ZoneChanged { Library -> Graveyard }` and the replacement rewrote
/// the destination in place.
#[test]
fn milled_trigger_fires_under_a_graveyard_diverting_replacement() {
    let Some(db) = load_db() else {
        return;
    };

    let (mut runner, tome_scour) = milled_both_polarity_board(db, true);
    let life_before = runner.life(P0);
    cast_tome_scour(&mut runner, tome_scour, P1);
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.life(P0),
        life_before + 5,
        "Glowing One's action-worded mill trigger must fire once per milled card \
         even though Rest in Peace sent them to exile (CR 701.17a + CR 701.17c)"
    );
    assert_eq!(
        p0_zombie_tokens(&runner),
        0,
        "Undead Alchemist's endpoint-worded trigger must NOT fire: no card was \
         put into a graveyard from a library"
    );
    assert!(
        runner.state().players[1].graveyard.is_empty(),
        "the diverted cards are in exile, not P1's graveyard"
    );
}

/// CR 616.1 + CR 603.2c + CR 701.17a: TWO graveyard-diverting replacements apply to every
/// milled card, so each delivery parks on a CR 616.1 ordering prompt instead of settling
/// synchronously. The cards still leave the library, so their milled triggers must still
/// fire. A card that departs on the RESUMED tail and never produces a `Milled` event is a
/// mill whose trigger silently vanished — the delivery succeeded and the trigger did not.
///
/// This is the paused-delivery counterpart of
/// [`milled_trigger_fires_under_a_graveyard_diverting_replacement`], which has exactly one
/// applicable replacement and therefore never pauses.
#[test]
fn milled_trigger_fires_across_a_replacement_ordering_pause() {
    let Some(db) = load_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 20);
    scenario.add_real_card(P0, "Glowing One", Zone::Battlefield, db);
    // Rest in Peace ("a card would be put into a graveyard from anywhere") and Leyline of
    // the Void ("into an OPPONENT'S graveyard from anywhere") BOTH apply to P1's milled
    // cards. Two applicable replacements on one event is what forces the CR 616.1 ordering
    // choice that a single divert never raises.
    scenario.add_real_card(P0, "Rest in Peace", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Leyline of the Void", Zone::Battlefield, db);
    let tome_scour = scenario.add_real_card(P0, "Tome Scour", Zone::Hand, db);
    for _ in 0..9 {
        scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
    }

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    add_blue_mana(&mut runner);

    let life_before = runner.life(P0);
    let library_before = runner.state().players[1].library.len();
    cast_tome_scour(&mut runner, tome_scour, P1);

    let mut ordering_prompts = 0usize;
    let mut decision_orders = 0usize;
    for _ in 0..128 {
        // CR 101.4c: the staged mill batch consults every milled card before
        // any prompt, so P1 holds one decision per card and, while two or more
        // remain, first chooses which to make (here in announcement order).
        if let WaitingFor::ReplacementDecisionOrder { player, objects } =
            runner.state().waiting_for.clone()
        {
            assert_eq!(player, P1, "the milled cards' owner orders its decisions");
            decision_orders += 1;
            runner
                .act(GameAction::SelectCards {
                    cards: vec![objects[0]],
                })
                .expect("the decision order must accept a held decision");
            continue;
        }
        if matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ) {
            ordering_prompts += 1;
            runner
                .act(GameAction::ChooseReplacement { index: 0 })
                .expect("the CR 616.1 ordering prompt must accept a choice");
            continue;
        }
        if matches!(runner.state().waiting_for, WaitingFor::OrderTriggers { .. }) {
            engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
            continue;
        }
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        if runner.act(GameAction::PassPriority).is_err() {
            break;
        }
    }

    // REACH GUARD: with no pause this row degenerates into the synchronous case the sibling
    // rows already cover, and the life assertion below would pass for the wrong reason.
    assert!(
        ordering_prompts > 0,
        "reach guard: two applicable graveyard diverts must raise at least one CR 616.1 \
         ordering prompt, else the paused-delivery path is never exercised"
    );
    assert_eq!(
        ordering_prompts, 5,
        "every milled card's CR 616.1 ordering prompt is asked"
    );
    assert_eq!(
        decision_orders, 4,
        "P1 orders its held decisions while two or more remain (5, 4, 3, 2)"
    );
    assert_eq!(
        runner.state().players[1].library.len(),
        library_before - 5,
        "five cards really left P1's library"
    );
    assert_eq!(
        runner.life(P0),
        life_before + 5,
        "Glowing One's milled trigger must fire once per milled card even though every \
         delivery parked on a CR 616.1 ordering choice and finished on the resumed tail"
    );
}

/// V2 — the same board with the replacement removed. The action-worded delta is
/// identical (so a matcher that stopped firing everywhere cannot pass V1), and
/// the endpoint-worded delta is nonzero (the reach-guard proving Undead
/// Alchemist is alive on this board and merely correctly silent under the
/// divert). The two arms differ by exactly one permanent.
#[test]
fn milled_trigger_control_arm_without_the_replacement_is_unchanged() {
    let Some(db) = load_db() else {
        return;
    };

    let (mut runner, tome_scour) = milled_both_polarity_board(db, false);
    let library_before = runner.state().players[1].library.len();
    let life_before = runner.life(P0);
    cast_tome_scour(&mut runner, tome_scour, P1);
    runner.advance_until_stack_empty();

    assert_eq!(runner.life(P0), life_before + 5);
    assert_eq!(
        runner.state().players[1].library.len(),
        library_before - 5,
        "five cards really left P1's library"
    );
    assert_eq!(
        p0_zombie_tokens(&runner),
        5,
        "with no divert the milled creature cards reach P1's graveyard from their \
         library, so the endpoint-worded trigger fires once per card"
    );
}

/// Drain priority/state-based passes until either an `OptionalEffectChoice`
/// prompt appears (a fired optional trigger) or the stack settles. Returns
/// `true` if an `OptionalEffectChoice` was surfaced.
fn run_until_optional_choice_or_settled(runner: &mut engine::game::scenario::GameRunner) -> bool {
    for _ in 0..64 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ) {
            return true;
        }
        // CR 603.3b (#531): drain the per-controller ordering prompt with identity.
        if matches!(runner.state().waiting_for, WaitingFor::OrderTriggers { .. }) {
            engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
            continue;
        }
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return false;
        }
        if runner.act(GameAction::PassPriority).is_err() {
            return false;
        }
    }
    false
}

/// Opponent-scoped active-voice milled trigger: Infesting Radroach ("Whenever
/// an opponent mills a nonland card, if this creature is in your graveyard, you
/// may return it to your hand."). Its parsed `valid_card` carries
/// `controller: Opponent`, and the trigger source lives in the *graveyard*.
///
/// This pins the subtlest part of the #406 fix — the `controller: Opponent`
/// match path for a graveyard-resident trigger source. A milled card was never
/// on the battlefield, so its `controller` equals its `owner`; the trigger
/// fires only when the milling player is an opponent of the trigger's
/// controller.
///
/// POSITIVE: P0's Infesting Radroach (in P0's graveyard) sees P1 — an opponent
/// — mill a nonland card, so the trigger fires (surfacing its optional
/// return-to-hand choice).
#[test]
fn infesting_radroach_opponent_milled_trigger_fires_on_opponent_mill() {
    let Some(db) = load_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    // Infesting Radroach in P0's graveyard — the opponent-scoped milled trigger
    // is active from the graveyard (`trigger_zones: [Graveyard]`).
    scenario.add_real_card(P0, "Infesting Radroach", Zone::Graveyard, db);

    // Tome Scour in P0's hand; aimed at P1's library so the milling player is
    // an opponent of Infesting Radroach's controller (P0).
    let tome_scour = scenario.add_real_card(P0, "Tome Scour", Zone::Hand, db);

    // P1's library top: nonland cards to mill.
    for _ in 0..9 {
        scenario.add_real_card(P1, "Lightning Bolt", Zone::Library, db);
    }

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    add_blue_mana(&mut runner);

    cast_tome_scour(&mut runner, tome_scour, P1);

    // The opponent-scoped trigger must fire — surfacing the optional
    // return-to-hand choice. Pre-fix (mode == Unknown) no prompt ever appears.
    assert!(
        run_until_optional_choice_or_settled(&mut runner),
        "Infesting Radroach's opponent-scoped milled trigger must fire when an \
         opponent mills a nonland card; expected an OptionalEffectChoice prompt, \
         got {:?}",
        runner.state().waiting_for
    );

    // Decline the optional return — Infesting Radroach stays in P0's graveyard.
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("declining the optional return-to-hand should be legal");
    runner.advance_until_stack_empty();
}

/// Infesting Radroach's board for the ACCEPTING rows. `divert` puts **Leyline
/// of the Void** under P0: its replacement is scoped `an opponent's graveyard`,
/// so it covers exactly P1's milled cards and leaves P0's graveyard — the zone
/// Radroach's `SourceInZone { Graveyard }` intervening-if reads — untouched.
/// Rest in Peace would divert both graveyards and carries an ETB besides.
fn infesting_radroach_board(
    db: &'static CardDatabase,
    divert: bool,
) -> (engine::game::scenario::GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    scenario.add_real_card(P0, "Infesting Radroach", Zone::Graveyard, db);
    if divert {
        scenario.add_real_card(P0, "Leyline of the Void", Zone::Battlefield, db);
    }
    let tome_scour = scenario.add_real_card(P0, "Tome Scour", Zone::Hand, db);
    for _ in 0..9 {
        scenario.add_real_card(P1, "Lightning Bolt", Zone::Library, db);
    }

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    add_blue_mana(&mut runner);
    (runner, tome_scour)
}

fn total_hand_size(runner: &engine::game::scenario::GameRunner) -> usize {
    runner
        .state()
        .players
        .iter()
        .map(|player| player.hand.len())
        .sum()
}

/// V6c — CR 701.17c: ACCEPTING an action-worded mill trigger's optional return
/// actually moves a card. This is the shipped-card path through
/// `targeting::extract_source_from_event`'s `Milled` arm, which no compiler
/// check demands: `ability_with_event_context_targets` seeds a
/// `TriggeringSource` slot only via that accessor, and `resolved_targets` has no
/// fallback tier for the filter — so a missing arm empties the target vector and
/// the accepted optional silently moves nothing.
///
/// The sibling is the module's declining row above, which takes the same prompt
/// and asserts nothing moves.
///
/// Issue #8003 — CR 603.4 + CR 608.2k: the card moved is Radroach ITSELF. "It"
/// in "if this creature is in your graveyard, you may return it to your hand"
/// names the intervening-if's subject (the source), not the milled card the
/// event is about. Binding `TriggeringSource` instead bounced the opponent's
/// milled Lightning Bolt to their hand and left Radroach in the graveyard.
#[test]
fn infesting_radroach_accepted_optional_return_moves_itself() {
    let Some(db) = load_db() else {
        return;
    };

    let (mut runner, tome_scour) = infesting_radroach_board(db, false);
    let radroach = runner.state().players[0]
        .graveyard
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].name == "Infesting Radroach")
        .expect("Radroach starts in P0's graveyard");
    cast_tome_scour(&mut runner, tome_scour, P1);

    assert!(
        run_until_optional_choice_or_settled(&mut runner),
        "the opponent-scoped milled trigger must surface its optional choice; got {:?}",
        runner.state().waiting_for
    );
    let p1_graveyard_before = runner.state().players[1].graveyard.len();
    assert!(
        p1_graveyard_before > 0,
        "the mill really put P1's nonland cards into their graveyard"
    );

    let hands_before = total_hand_size(&runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting the optional return-to-hand should be legal");
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));

    assert_eq!(
        total_hand_size(&runner),
        hands_before + 1,
        "accepting the return must move exactly one card into a hand"
    );
    let p0 = &runner.state().players[0];
    assert!(
        p0.hand
            .iter()
            .any(|id| runner.state().objects[id].name == "Infesting Radroach"),
        "Radroach must be returned to its owner's hand; P0 hand = {:?}",
        p0.hand
    );
    assert!(
        !p0.graveyard.contains(&radroach),
        "Radroach must have left P0's graveyard"
    );
    assert!(
        runner.state().players[1].hand.is_empty(),
        "no milled card may be returned to the opponent's hand"
    );
    assert_eq!(
        runner.state().players[1].graveyard.len(),
        p1_graveyard_before,
        "the milled cards stay in P1's graveyard"
    );
}

/// V6d — CR 701.17a + CR 614.6: under a graveyard-diverting replacement the same
/// trigger STILL fires and still prompts. Pre-fix it never fired at all, because
/// the milled cards' `ZoneChanged` carried `to: Exile`.
///
/// This row asserts the prompt only. Accepting is a no-op on this board:
/// `bounce::resolve` admits a source from the battlefield or a graveyard (or the
/// stack when the destination is hand), so an exile-resident milled card is
/// skipped. That dead end is filed as a deferral, not asserted away here.
#[test]
fn infesting_radroach_milled_trigger_fires_under_a_graveyard_divert() {
    let Some(db) = load_db() else {
        return;
    };

    let (mut runner, tome_scour) = infesting_radroach_board(db, true);
    cast_tome_scour(&mut runner, tome_scour, P1);

    assert!(
        run_until_optional_choice_or_settled(&mut runner),
        "the milled trigger must fire even though Leyline of the Void sent the \
         milled cards to exile; got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().players[1].graveyard.is_empty(),
        "the divert really applied — P1's milled cards went to exile"
    );

    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("declining the optional return-to-hand should be legal");
    runner.advance_until_stack_empty();
}

/// Opponent-scoped active-voice milled trigger — NEGATIVE case. Infesting
/// Radroach's `controller: Opponent` filter must NOT match when the
/// trigger's controller (P0) mills their OWN library: a card P0 milled has
/// `controller == owner == P0`, which is not an opponent of P0, so the trigger
/// must not fire. This locks the opponent-scoping against false positives.
#[test]
fn infesting_radroach_opponent_milled_trigger_silent_on_own_mill() {
    let Some(db) = load_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    scenario.add_real_card(P0, "Infesting Radroach", Zone::Graveyard, db);
    let tome_scour = scenario.add_real_card(P0, "Tome Scour", Zone::Hand, db);

    // P0's OWN library — milling it must NOT fire the opponent-scoped trigger.
    for _ in 0..9 {
        scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    }

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    add_blue_mana(&mut runner);

    // Mill P0's own library through a real Tome Scour cast.
    cast_tome_scour(&mut runner, tome_scour, P0);

    // No `OptionalEffectChoice` may appear — the opponent-scoped trigger must
    // stay silent when P0 mills their own cards.
    assert!(
        !run_until_optional_choice_or_settled(&mut runner),
        "Infesting Radroach's opponent-scoped milled trigger must NOT fire when \
         the trigger's controller mills their OWN library; got an unexpected \
         OptionalEffectChoice prompt"
    );

    // The five cards really were milled (so the negative result is not just an
    // empty mill) and Infesting Radroach is untouched in P0's graveyard.
    assert_eq!(
        runner.state().players[0].graveyard.len(),
        7, // Infesting Radroach + 5 milled + Tome Scour
        "five cards should have been milled into P0's own graveyard"
    );
}

// ---------------------------------------------------------------------------
// Trigger-target-selection re-stamp + take-ordering regression (the hang fix)
// ---------------------------------------------------------------------------
//
// These tests drive The Wise Mothman's batched milled trigger ("put a +1/+1
// counter on each of up to X target creatures, where X is the number of nonland
// cards milled this way") all the way through to an *interactive* target
// selection that chooses one or more creatures — the path the earlier
// `wise_mothman_passive_milled_trigger_fires` test never exercised because it
// resolved with zero targets.
//
// Two coupled defects lived in
// `game/engine_stack.rs::handle_trigger_target_selection_{select_targets,
// choose_target}`:
//
//   * BUG 1 (CR 601.2c + CR 603.2c): `multi_target.max = EventContextAmount`
//     reads `state.current_trigger_match_count`, which is stamped only while a
//     trigger surfaces its prompt and is `None` again by the *later* `apply()`
//     that completes the target walk. So the assignment re-resolved the bound to
//     0, consumed 0 of the selected slots, and returned
//     `InvalidAction("Unused selected targets")` (the all-at-once `SelectTargets`
//     path) / `InvalidAction("Unused selected target slots")` (the step-by-step
//     `ChooseTarget` path) even though the player had chosen legal creatures.
//
//   * BUG 2 (CR 603.3d): the handlers took `state.pending_trigger` *before* the
//     fallible assignment. `apply()` does not roll back on `Err`, and
//     `sync_waiting_for` never runs after an `Err`, so the Bug-1 error left
//     `pending_trigger = None` while `waiting_for` was still
//     `TriggerTargetSelection` — bricking every subsequent action.
//
// The fix re-stamps `current_trigger_match_count` (save/restore) around the
// assignment and takes the pending trigger only after the assignment succeeds.

/// Drive the stack until The Wise Mothman's milled trigger surfaces its
/// interactive `TriggerTargetSelection` prompt, passing priority as needed.
fn advance_to_trigger_target_selection(runner: &mut engine::game::scenario::GameRunner) {
    let mut guard = 0;
    while !matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ) {
        guard += 1;
        assert!(
            guard < 64,
            "milled trigger never surfaced a TriggerTargetSelection prompt; \
             last waiting_for = {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::PassPriority)
            .expect("priority pass should be accepted while reaching the trigger");
    }
}

/// Read the creature `TargetRef`s offered by the *current* slot of a live
/// `TriggerTargetSelection` prompt (the slot the next `ChooseTarget` fills).
fn current_slot_legal_creatures(runner: &engine::game::scenario::GameRunner) -> Vec<TargetRef> {
    match &runner.state().waiting_for {
        WaitingFor::TriggerTargetSelection {
            target_slots,
            selection,
            ..
        } => {
            let slot = selection
                .current_slot
                .min(target_slots.len().saturating_sub(1));
            target_slots[slot].legal_targets.clone()
        }
        other => panic!("expected TriggerTargetSelection prompt, got {other:?}"),
    }
}

/// `+1/+1` counters on a battlefield object.
fn p1p1_counters(runner: &engine::game::scenario::GameRunner, id: ObjectId) -> u32 {
    runner
        .state()
        .objects
        .get(&id)
        .expect("object still present")
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

/// Build a Wise Mothman scenario: the Mothman + `creature_count` vanilla
/// creatures on P0's battlefield, a Tome Scour in P0's hand, and a library of
/// nonland cards to mill. Returns the runner plus the creature ids so the test
/// can target them.
fn wise_mothman_scenario(
    db: &'static CardDatabase,
    creature_count: usize,
) -> (engine::game::scenario::GameRunner, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    scenario.add_real_card(P0, "The Wise Mothman", Zone::Battlefield, db);
    let creatures: Vec<ObjectId> = (0..creature_count)
        .map(|_| scenario.add_vanilla(P0, 2, 2))
        .collect();
    let tome_scour = scenario.add_real_card(P0, "Tome Scour", Zone::Hand, db);

    // Library top: nonland cards so Mill 5 mills five nonland cards.
    for _ in 0..9 {
        scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    }

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    add_blue_mana(&mut runner);
    (runner, tome_scour, creatures)
}

/// BUG 1 — all-at-once `SelectTargets` path. Milling five nonland cards with two
/// legal creatures present must let the controller put a `+1/+1` counter on each
/// of TWO chosen creatures. Pre-fix, the EventContextAmount bound collapsed to 0
/// at assign time and `SelectTargets` returned
/// `InvalidAction("Unused selected targets")`.
#[test]
fn wise_mothman_select_targets_places_counters_on_chosen_creatures() {
    let Some(db) = load_db() else {
        return;
    };

    let (mut runner, tome_scour, creatures) = wise_mothman_scenario(db, 2);
    let result = cast_tome_scour(&mut runner, tome_scour, P0);
    let _ = result;
    advance_to_trigger_target_selection(&mut runner);

    // Five nonland cards genuinely milled into the graveyard.
    assert_eq!(
        runner.state().players[0].graveyard.len(),
        6, // 5 milled + Tome Scour
        "five cards should have been milled into P0's graveyard"
    );

    // Choose both creatures in one shot. Pre-fix this errors with
    // "Unused selected targets"; post-fix it succeeds.
    runner
        .act(GameAction::SelectTargets {
            targets: vec![
                TargetRef::Object(creatures[0]),
                TargetRef::Object(creatures[1]),
            ],
        })
        .expect("selecting two creature targets must succeed (Bug 1 fix)");

    runner.advance_until_stack_empty();

    // Each chosen creature received exactly one +1/+1 counter. The number of
    // counters placed equals min(milled_count = 5, legal_count = 2) = 2.
    assert_eq!(
        p1p1_counters(&runner, creatures[0]),
        1,
        "first chosen creature must receive exactly one +1/+1 counter"
    );
    assert_eq!(
        p1p1_counters(&runner, creatures[1]),
        1,
        "second chosen creature must receive exactly one +1/+1 counter"
    );
}

/// BUG 1 — step-by-step `ChooseTarget` path. Same trigger, but the controller
/// walks the up-to-X slots one creature at a time. Exercises
/// `handle_trigger_target_selection_choose_target`'s `Complete` arm, which has
/// the identical re-stamp + take-ordering fix.
#[test]
fn wise_mothman_choose_target_walk_places_counters_on_chosen_creatures() {
    let Some(db) = load_db() else {
        return;
    };

    let (mut runner, tome_scour, creatures) = wise_mothman_scenario(db, 2);
    cast_tome_scour(&mut runner, tome_scour, P0);
    advance_to_trigger_target_selection(&mut runner);

    // Walk the slots: pick creatures[0] then creatures[1], one ChooseTarget per
    // step, until the prompt clears (the `Complete` arm fires on the last step).
    let mut to_pick = vec![
        TargetRef::Object(creatures[0]),
        TargetRef::Object(creatures[1]),
    ];
    let mut guard = 0;
    while matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ) {
        guard += 1;
        assert!(guard < 16, "ChooseTarget walk did not terminate");
        let legal = current_slot_legal_creatures(&runner);
        // Pick the next intended creature if it is legal at this slot; otherwise
        // stop adding targets (an empty ChooseTarget completes the up-to-X walk).
        let next = to_pick.first().filter(|t| legal.contains(t)).cloned();
        match next {
            Some(target) => {
                to_pick.remove(0);
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(target),
                    })
                    .expect("choosing a legal creature target must succeed (Bug 1 fix)");
            }
            None => {
                // No further intended target is legal here — complete the walk.
                runner
                    .act(GameAction::ChooseTarget { target: None })
                    .expect("completing the up-to-X walk must succeed (Bug 1 fix)");
            }
        }
    }

    runner.advance_until_stack_empty();

    assert_eq!(
        p1p1_counters(&runner, creatures[0]),
        1,
        "first chosen creature must receive exactly one +1/+1 counter (ChooseTarget path)"
    );
    assert_eq!(
        p1p1_counters(&runner, creatures[1]),
        1,
        "second chosen creature must receive exactly one +1/+1 counter (ChooseTarget path)"
    );
}

/// BUG 2 — recoverability / no-brick invariant. This drives the *same* real
/// trigger and submits a legal one-creature selection. The discriminating
/// assertion is the post-action invariant: the game must NEVER be left in the
/// bricked shape `pending_trigger == None && waiting_for == TriggerTargetSelection`.
///
/// Pre-fix, the Bug-1 EventContextAmount=0 error fired *after* the pending
/// trigger was already taken, stranding exactly that bricked shape — so this
/// invariant failed. Post-fix, the selection resolves cleanly and the invariant
/// holds. (If a future regression reintroduced only Bug 2 without Bug 1, the
/// same invariant would still catch an assign-Err that strands the prompt.)
#[test]
fn wise_mothman_target_selection_never_bricks_pending_trigger() {
    let Some(db) = load_db() else {
        return;
    };

    let (mut runner, tome_scour, creatures) = wise_mothman_scenario(db, 1);
    cast_tome_scour(&mut runner, tome_scour, P0);
    advance_to_trigger_target_selection(&mut runner);

    // Submit one legal creature target. Pre-fix: Err + bricked state. Post-fix:
    // Ok and the prompt is consumed.
    let act_result = runner.act(GameAction::SelectTargets {
        targets: vec![TargetRef::Object(creatures[0])],
    });

    // Whatever the outcome, the game must never be stranded with a
    // TriggerTargetSelection prompt and no pending trigger to satisfy it.
    let bricked = runner.state().pending_trigger.is_none()
        && matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        );
    assert!(
        !bricked,
        "trigger target selection must never strand a TriggerTargetSelection \
         prompt with no pending trigger (CR 603.3d recoverability); \
         act_result = {act_result:?}"
    );

    // Post-fix the selection succeeds and the counter lands.
    act_result.expect("selecting one legal creature target must succeed (Bug 1 + Bug 2 fix)");
    runner.advance_until_stack_empty();
    assert_eq!(
        p1p1_counters(&runner, creatures[0]),
        1,
        "the single chosen creature must receive exactly one +1/+1 counter"
    );
}

// ---------------------------------------------------------------------------
// Lo and Li, Royal Advisors — "Whenever an opponent discards a card or mills
// one or more cards, put a +1/+1 counter on each Advisor you control."
// ---------------------------------------------------------------------------
//
// The trigger sentence declares TWO abilities (CR 603.1 + CR 603.2), and the
// parser now emits two definitions (see
// `oracle_trigger_tests::discard_or_mill_splits_into_two_triggers`). These are
// the runtime witnesses for both halves against the real card:
//
//   * opponent discards -> one counter on each Advisor (the half that already
//     worked; it stays alive after the split),
//   * opponent mills four cards in ONE instruction -> exactly one counter on
//     each Advisor (CR 701.17a + CR 603.2c: the batched "one or more" half
//     fires once per mill instruction, not once per card),
//   * the controller mills their own library -> no counter (the mill half is
//     opponent-scoped).
//
// Both halves share one effect: `PutCounterAll` on each Advisor P0 controls.

/// Index of the `{2}{U/B}: Target player mills four cards` activated ability.
fn lo_and_li_mill_ability_index(runner: &GameRunner, source: ObjectId) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| matches!(ability.effect.as_ref(), Effect::Mill { .. }))
        .expect("Lo and Li's mill ability must be present")
}

/// Activate `source`'s ability `ability_index` at `target`, answering the
/// announcement prompts (target, floated-mana finalization) and stopping once
/// the ability sits on the stack under normal priority.
///
/// CR 601.2c: `expect_target_prompt` distinguishes the two abilities driven
/// through here. Lo and Li's "target player mills four cards" has BOTH players
/// legal, so the engine must surface a `TargetSelection` and the test asserts
/// it did. Cunning Advisor's "target opponent discards a card" has exactly one
/// legal target in a two-player game, so the engine auto-selects it and no
/// prompt appears; the `ChooseTarget` arm then simply never runs.
fn activate_ability_at_player(
    runner: &mut GameRunner,
    source: ObjectId,
    ability_index: usize,
    target: PlayerId,
    expect_target_prompt: bool,
) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the ability");

    let mut saw_target_prompt = false;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                saw_target_prompt = true;
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(target)),
                    })
                    .expect("choose the ability's player target");
            }
            // CR 601.2g: the engine parks floated mana for final confirmation
            // even under `CastPaymentMode::Auto`.
            WaitingFor::ManaPayment { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("finalize the floated mana payment");
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected prompt while activating: {other:?}"),
        }
    }
    if expect_target_prompt {
        assert!(
            saw_target_prompt,
            "the ability must ask for its player target"
        );
    }
}

/// Activate Lo and Li's mill ability at `target` and settle the stack.
fn activate_lo_and_li_mill(runner: &mut GameRunner, source: ObjectId, target: PlayerId) {
    let ability_index = lo_and_li_mill_ability_index(runner, source);
    activate_ability_at_player(runner, source, ability_index, target, true);
    runner.advance_until_stack_empty();
}

/// Lo and Li plus a second Advisor on P0's battlefield, both libraries stocked
/// so either player can be milled for four, and {2}{U/B} floating for one
/// activation. Returns the two Advisor ids.
fn lo_and_li_board(db: &'static CardDatabase) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let lo_and_li = scenario.add_real_card(P0, "Lo and Li, Royal Advisors", Zone::Battlefield, db);
    // Second Advisor: Cunning Advisor ({T}: Target opponent discards a card) —
    // also the discard-half witness's source.
    let advisor = scenario.add_real_card(P0, "Cunning Advisor", Zone::Battlefield, db);

    for _ in 0..8 {
        scenario.add_real_card(P1, "Lightning Bolt", Zone::Library, db);
        scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    }

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    // {2}{U/B}: the hybrid pip is payable with blue.
    add_blue_mana(&mut runner);
    add_blue_mana(&mut runner);
    add_blue_mana(&mut runner);
    (runner, lo_and_li, advisor)
}

/// CR 701.17a + CR 603.2c: the opponent mills FOUR cards in one instruction, so
/// the batched mill half fires ONCE and puts exactly one +1/+1 counter on each
/// Advisor. A per-card matcher would put four on each and fail this assertion.
#[test]
fn lo_and_li_opponent_mill_fires_once_and_counters_each_advisor() {
    let Some(db) = load_db() else {
        return;
    };

    let (mut runner, lo_and_li, advisor) = lo_and_li_board(db);
    activate_lo_and_li_mill(&mut runner, lo_and_li, P1);

    assert_eq!(
        runner.state().players[1].graveyard.len(),
        4,
        "the ability must really mill P1 four cards"
    );
    assert_eq!(
        p1p1_counters(&runner, lo_and_li),
        1,
        "the mill half is batched: one counter on Lo and Li, not one per milled card"
    );
    assert_eq!(
        p1p1_counters(&runner, advisor),
        1,
        "the mill half is batched: one counter on the other Advisor"
    );
}

/// Hostile control for the opponent scope: when P0 mills their OWN library, the
/// opponent-scoped mill half must not fire, and its negative is reachable (the
/// four cards really were milled).
#[test]
fn lo_and_li_own_mill_puts_no_counter() {
    let Some(db) = load_db() else {
        return;
    };

    let (mut runner, lo_and_li, advisor) = lo_and_li_board(db);
    activate_lo_and_li_mill(&mut runner, lo_and_li, P0);

    assert_eq!(
        runner.state().players[0].graveyard.len(),
        4,
        "the ability must really mill P0 four cards (a vacuous negative would prove nothing)"
    );
    assert_eq!(
        p1p1_counters(&runner, lo_and_li),
        0,
        "an opponent-scoped mill trigger must not fire when its controller mills"
    );
    assert_eq!(p1p1_counters(&runner, advisor), 0);
}

/// Paired positive for the OTHER half of the same sentence: an opponent really
/// discards a card, and the (non-batched) discard half fires once. This is the
/// reach guard proving the split did not break the first half, and the exact
/// control that a regressed split (mill half swallowed by the discard arm) would
/// fail only on the mill rows above.
#[test]
fn lo_and_li_opponent_discard_counters_each_advisor() {
    let Some(db) = load_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let lo_and_li = scenario.add_real_card(P0, "Lo and Li, Royal Advisors", Zone::Battlefield, db);
    let advisor = scenario.add_real_card(P0, "Cunning Advisor", Zone::Battlefield, db);
    // Exactly one card in P1's hand: the discard resolves without a choice
    // prompt, so the test does not have to answer "which card".
    scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let discard_index = runner.state().objects[&advisor]
        .abilities
        .iter()
        .position(|ability| matches!(ability.effect.as_ref(), Effect::Discard { .. }))
        .expect("Cunning Advisor's {T} discard ability");
    // Cunning Advisor's "target opponent" has one legal target in a two-player
    // game, so the engine auto-selects it without a `TargetSelection` prompt.
    activate_ability_at_player(&mut runner, advisor, discard_index, P1, false);
    runner.advance_until_stack_empty();

    let p1 = &runner.state().players[1];
    assert!(
        p1.hand.is_empty(),
        "P1 must really have discarded their only card; hand = {:?}",
        p1.hand
    );
    assert_eq!(
        p1.graveyard.len(),
        1,
        "the discarded card must be in P1's graveyard"
    );
    assert_eq!(
        p1p1_counters(&runner, lo_and_li),
        1,
        "the discard half must put one counter on Lo and Li"
    );
    assert_eq!(
        p1p1_counters(&runner, advisor),
        1,
        "the discard half must put one counter on the other Advisor"
    );
}
