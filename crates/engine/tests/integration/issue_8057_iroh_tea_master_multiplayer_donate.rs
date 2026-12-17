//! Issue #8057 — Iroh, Tea Master's "target opponent gains control of target
//! permanent you control" does nothing in 3+ player games (and the Ally token
//! enters with no counters), while 1v1 works.
//!
//! Root cause: `GiveControl.recipient` never claims an announcement slot, so in
//! multiplayer the resolver falls back to a uniqueness scan that errors as
//! ambiguous; the chain driver swallows the error (no handoff) while the
//! accept latch still fires the reflexive (0-counter Ally). The fix announces
//! targeted recipients (`Player` / typeless-propertyless `Typed{Opponent}`)
//! as required slots, revalidates them at resolution (CR 608.2b), refuses to
//! fall back once announced-but-pruned, and joins the performed verdict so
//! "when/if you do" riders only fire on a real handoff.
//!
//! Every card below is driven from its verbatim MTGJSON Oracle text. Rows are
//! labeled VM R1–R20 per the implementation plan's verification matrix.

use engine::game::ability_utils::{
    build_resolved_from_def, build_target_slots, chain_retarget_slots,
};
use engine::game::combat::AttackTarget;
use engine::game::effects::attach;
use engine::game::game_object::AttachTarget as AttachTo;
use engine::game::layers::evaluate_layers;
use engine::game::printed_cards::{
    rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::ability::{
    AbilityCost, AbilityKind, AdditionalCost, ChosenTargetSlots, Effect, EffectKind,
    ResolvedAbility, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::game_state::{
    CastPaymentMode, CopyChoiceMode, PersistedGameState, PersistedRestoreError,
    PersistedRestoreFinalization, TargetSelectionSlot, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

use crate::support::shared_card_db;
use engine::game::object_reads::Reader;

const P2: PlayerId = PlayerId(2);

const IROH_TEA_MASTER: &str = "When Iroh enters, create a Food token.\nAt the beginning of combat on your turn, you may have target opponent gain control of target permanent you control. When you do, create a 1/1 white Ally creature token. Put a +1/+1 counter on that token for each permanent you own that your opponents control.";
const JON_IRENICUS: &str = "At the beginning of your end step, target opponent gains control of up to one target creature you control. Put two +1/+1 counters on it and tap it. It's goaded for the rest of the game and it gains \"This creature can't be sacrificed.\" (It attacks each combat if able and attacks a player other than you if able.)\nWhenever a creature you own but don't control attacks, you draw a card.";
const VISLOR_TURLOUGH: &str = "Deal with the Black Guardian \u{2014} When Vislor Turlough enters, you may have an opponent gain control of it. If you do, it's goaded for as long as they control it.\nAt the beginning of your end step, draw a card, then you lose life equal to the number of cards in your hand.\nDoctor's companion (You can have two commanders if the other is the Doctor.)";
const YES_MAN: &str = "{T}: Target opponent gains control of Yes Man. When they do, you draw two cards and put a quest counter on Yes Man. Activate only during your turn.\nWild Card \u{2014} When Yes Man leaves the battlefield, its owner creates a tapped 1/1 white Soldier creature token for each quest counter on it.";
const STILTZKIN: &str = "Lifelink\n{2}, {T}: Target opponent gains control of another target permanent you control. If they do, you draw a card.";
const HUMBLE_DEFECTOR: &str = "{T}: Draw two cards. Target opponent gains control of this creature. Activate only during your turn.";
const WITCH_HUNT: &str = "Players can't gain life.\nAt the beginning of your upkeep, this enchantment deals 4 damage to you.\nAt the beginning of your end step, target opponent chosen at random gains control of this enchantment.";
const BLIM: &str = "Flying\nWhenever Blim deals combat damage to a player, that player gains control of target permanent you control. Then each player loses life and discards cards equal to the number of permanents they control but don't own.";
const BLOSSOMING_CALM: &str = "You gain hexproof until your next turn. You gain 2 life.\nRebound (If you cast this spell from your hand, exile it as it resolves. At the beginning of your next upkeep, you may cast this card from exile without paying its mana cost.)";
const UNSUMMON: &str = "Return target creature to its owner's hand.";
const DONATE: &str = "Target player gains control of target permanent you control.";
const HARMLESS_OFFERING: &str = "Target opponent gains control of target permanent you control.";
const WITCH_ENGINE: &str = "Swampwalk (This creature can't be blocked as long as defending player controls a Swamp.)\n{T}: Add {B}{B}{B}{B}. Target opponent gains control of this creature. (Activate only as an instant.)";
const COVETED_FALCON: &str = "Flying\nWhenever this creature attacks, gain control of target permanent you own but don't control.\nDisguise {1}{U}\nWhen this creature is turned face up, target opponent gains control of any number of target permanents you control. Draw a card for each one they gained control of this way.";
const DEFLECTING_SWAT: &str = "If you control a commander, you may cast this spell without paying its mana cost.\nYou may choose new targets for target spell or ability.";

fn tokens_named(runner: &GameRunner, name: &str) -> Vec<ObjectId> {
    runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let obj = &runner.state().objects[id];
            obj.is_token && obj.name == name
        })
        .collect()
}

fn p1p1_count(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn quest_count(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Generic("quest".to_string()))
        .copied()
        .unwrap_or(0)
}

/// The current target prompt's full slot list plus the live legal set for the
/// slot being answered. Panics when the engine is not asking for a target —
/// at base this is how the new-slot rows go red (prompt expected, `Priority`
/// found).
fn current_target_prompt(
    runner: &GameRunner,
    label: &str,
) -> (Vec<TargetSelectionSlot>, Vec<TargetRef>) {
    match &runner.state().waiting_for {
        WaitingFor::TriggerTargetSelection {
            target_slots,
            selection,
            ..
        }
        | WaitingFor::TargetSelection {
            target_slots,
            selection,
            ..
        } => (
            target_slots.clone(),
            selection.current_legal_targets.clone(),
        ),
        other => panic!("{label}: expected a target prompt, found {other:?}"),
    }
}

fn choose_target(runner: &mut GameRunner, target: Option<TargetRef>) {
    runner
        .act(GameAction::ChooseTarget { target })
        .expect("the target answer is accepted");
}

/// Advance to the end step through an empty combat (no attackers, no
/// blockers), draining trigger ordering. Stops at the first prompt that is
/// neither priority nor a combat declaration (the end-step trigger's target
/// selection).
fn advance_to_end_step_past_combat(runner: &mut GameRunner) {
    for _ in 0..16 {
        runner.advance_to_phase(Phase::End);
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("declare no attackers");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("declare no blockers");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            _ => return,
        }
    }
    panic!("never reached the end step");
}

/// Pass priority until `player` holds it (the stack must be non-empty so the
/// passes cannot resolve anything away first).
fn pass_until_priority(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: p } if p == player
        ) {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes around the table");
    }
    panic!(
        "priority never reached {player:?}: {:?}",
        runner.state().waiting_for
    );
}

/// Drive priority passes and `OptionalEffectChoice` answers until the stack is
/// empty. Returns whether the optional action was offered. Target prompts are
/// a hard error here — every test answers its targets explicitly first.
fn settle_with_optional(runner: &mut GameRunner, accept: bool) -> bool {
    let mut offered = false;
    for _ in 0..200 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                offered = true;
                runner
                    .act(GameAction::DecideOptionalEffect { accept })
                    .expect("the optional answer is accepted");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return offered,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes");
            }
            other => panic!("unexpected prompt while settling: {other:?}"),
        }
    }
    panic!("the game did not settle");
}

/// Event-collecting variant of [`settle_with_optional`] for the Vislor rows
/// (VM R5/R17): drives priority passes and `OptionalEffectChoice` answers until
/// the stack is empty, accumulating every submitted action's events. Returns
/// the offered flag plus the collected event stream.
fn settle_with_optional_collecting(
    runner: &mut GameRunner,
    accept: bool,
) -> (bool, Vec<GameEvent>) {
    let mut offered = false;
    let mut events = Vec::new();
    for _ in 0..200 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                offered = true;
                let result = runner
                    .act(GameAction::DecideOptionalEffect { accept })
                    .expect("the optional answer is accepted");
                events.extend(result.events);
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                return (offered, events)
            }
            WaitingFor::Priority { .. } => {
                let result = runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes");
                events.extend(result.events);
            }
            other => panic!("unexpected prompt while settling: {other:?}"),
        }
    }
    panic!("the game did not settle");
}

/// The `EffectKind` of every `EffectResolved` event in `events`, in order.
fn resolved_kinds(events: &[GameEvent]) -> Vec<EffectKind> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::EffectResolved { kind, .. } => Some(*kind),
            _ => None,
        })
        .collect()
}

fn assert_priority_and_empty_stack(runner: &GameRunner, label: &str) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{label}: expected Priority, found {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().stack.is_empty(),
        "{label}: expected an empty stack, found {:?}",
        runner.state().stack
    );
}

/// VM R1: 3-player Iroh. Both slots are announced (recipient first); choosing
/// P2 and the bear hands the bear to P2 and creates a P0 Ally with exactly
/// one +1/+1 counter. Red at base (one prompt; the recipient answer is
/// rejected and the Ally enters with no counters).
#[test]
fn iroh_three_player_handoff_gives_bear_and_countered_ally() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Iroh, Tea Master", 2, 2, IROH_TEA_MASTER);
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    runner.advance_to_phase(Phase::BeginCombat);

    // Slot 0 is the recipient: both opponents offered, never self.
    let (_, legals) = current_target_prompt(&runner, "Iroh recipient slot");
    assert!(
        legals.contains(&TargetRef::Player(P1)),
        "P1 offered: {legals:?}"
    );
    assert!(
        legals.contains(&TargetRef::Player(P2)),
        "P2 offered: {legals:?}"
    );
    assert!(
        !legals.contains(&TargetRef::Player(P0)),
        "self never offered: {legals:?}"
    );
    choose_target(&mut runner, Some(TargetRef::Player(P2)));

    // Slot 1 is the object: the bear is offered.
    let (_, legals) = current_target_prompt(&runner, "Iroh object slot");
    assert!(
        legals.contains(&TargetRef::Object(bear)),
        "bear offered: {legals:?}"
    );
    choose_target(&mut runner, Some(TargetRef::Object(bear)));

    let offered = settle_with_optional(&mut runner, true);
    assert!(offered, "the 'you may' choice is offered on resolution");

    assert_eq!(runner.state().objects[&bear].controller, P2);
    assert_eq!(runner.state().objects[&bear].owner, P0);
    let allies = tokens_named(&runner, "Ally");
    assert_eq!(allies.len(), 1, "exactly one Ally token");
    assert_eq!(runner.state().objects[&allies[0]].controller, P0);
    assert_eq!(p1p1_count(&runner, allies[0]), 1);
    assert_priority_and_empty_stack(&runner, "R1");
}

/// VM R2: 3-player Iroh with the chosen recipient turned illegal in response
/// (Blossoming Calm gives P2 hexproof). CR 608.2b leaves the bear as a legal
/// target so the trigger resolves, and CR 608.2d forbids offering the now-
/// impossible `you may` choice — auto-declining with no fallback, no handoff,
/// and no Ally token.
#[test]
fn iroh_illegal_recipient_does_nothing() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let iroh = scenario
        .add_creature_from_oracle(P0, "Iroh, Tea Master", 2, 2, IROH_TEA_MASTER)
        .id();
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let calm = scenario
        .add_spell_to_hand_from_oracle(P2, "Blossoming Calm", true, BLOSSOMING_CALM)
        .from_oracle_text_with_keywords(&["Rebound"], BLOSSOMING_CALM)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    let p2_life_before = runner.life(P2);
    runner.advance_to_phase(Phase::BeginCombat);

    let (_, legals) = current_target_prompt(&runner, "Iroh recipient slot");
    assert!(
        legals.contains(&TargetRef::Player(P2)),
        "P2 offered: {legals:?}"
    );
    choose_target(&mut runner, Some(TargetRef::Player(P2)));
    current_target_prompt(&runner, "Iroh object slot");
    choose_target(&mut runner, Some(TargetRef::Object(bear)));

    // P2 responds with Blossoming Calm before the trigger resolves.
    pass_until_priority(&mut runner, P2);
    runner.cast(calm).commit();
    runner.resolve_top();
    assert_eq!(
        runner.life(P2),
        p2_life_before + 2,
        "Blossoming Calm resolved (P2 gained 2 life and hexproof)"
    );

    let top = runner
        .state()
        .stack
        .last()
        .expect("Iroh's trigger must remain on the stack");
    assert_eq!(top.source_id, iroh);
    let trigger_stack_id = top.id;
    let (offered, events) = settle_with_optional_collecting(&mut runner, true);
    assert!(
        !offered,
        "CR 608.2d: the 'you may' choice must NOT be offered once the chosen recipient is illegal"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::StackResolved {
                object_id,
                outcome: StackResolutionOutcome::Resolved,
            } if *object_id == trigger_stack_id
        )),
        "reach guard: Iroh's trigger must resolve off the stack rather than stall: {events:?}"
    );
    assert!(
        resolved_kinds(&events).is_empty(),
        "auto-declined infeasible GiveControl must run neither GiveControl nor WhenYouDo: {events:?}"
    );

    // P1 was available the whole time yet receives nothing: no fallback.
    assert_eq!(runner.state().objects[&bear].controller, P0);
    assert!(
        tokens_named(&runner, "Ally").is_empty(),
        "no Ally without a real handoff"
    );
    assert_priority_and_empty_stack(&runner, "R2");
}

/// VM R3: Humble Defector in 3-player announces exactly the recipient slot
/// (its object is `SelfRef`), draws two, and hands itself to P2. Red at base
/// (zero slots: prompt expected, `Priority` found).
#[test]
fn humble_defector_three_player_draws_two_and_hands_itself_over() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Library 1", "Library 2", "Library 3"]);
    let humble = scenario
        .add_creature_from_oracle(P0, "Humble Defector", 2, 1, HUMBLE_DEFECTOR)
        .id();
    let mut runner = scenario.build();
    let hand_before = runner.state().players[0].hand.len();

    runner
        .act(GameAction::ActivateAbility {
            source_id: humble,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Humble Defector activates");
    let (_, legals) = current_target_prompt(&runner, "Humble recipient slot");
    assert!(
        legals.contains(&TargetRef::Player(P1)),
        "P1 offered: {legals:?}"
    );
    assert!(
        legals.contains(&TargetRef::Player(P2)),
        "P2 offered: {legals:?}"
    );
    assert!(
        !legals.contains(&TargetRef::Player(P0)),
        "self never offered: {legals:?}"
    );
    choose_target(&mut runner, Some(TargetRef::Player(P2)));
    runner.advance_until_stack_empty();

    assert_eq!(runner.state().objects[&humble].controller, P2);
    assert_eq!(
        runner.state().players[0].hand.len(),
        hand_before + 2,
        "the draw-two sibling survives the handoff"
    );
    assert_priority_and_empty_stack(&runner, "R3");
}

/// VM R4: Donate (`Player` recipient) derives two `Filtered` retarget bindings
/// — recipient first, then object — and resolves with the bear handed to P2
/// while P0 still owns it. Red at base (one binding, no handoff). This is the
/// `Player`-arm end-to-end pin: at base `Player` is always ambiguous, so
/// Donate never hands off, even 1v1.
#[test]
fn donate_retarget_slots_derive_both_recipient_and_object() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let donate = scenario
        .add_spell_to_hand_from_oracle(P0, "Donate", false, DONATE)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();

    let commit = runner
        .cast(donate)
        .target_player(P2)
        .target_objects(&[bear])
        .commit();
    let ability = commit
        .state()
        .stack
        .last()
        .expect("Donate is on the stack")
        .ability()
        .expect("the stack entry carries an ability")
        .clone();
    let bindings = chain_retarget_slots(&ability);
    assert_eq!(bindings.len(), 2, "recipient + object bindings");
    assert_eq!(
        bindings[0].current,
        TargetRef::Player(P2),
        "recipient first"
    );
    assert_eq!(bindings[1].current, TargetRef::Object(bear));
    // Both positions are per-slot (`PerSlot`) bindings with their own CR 115.3
    // instance — a `Legacy` fallback or a length mismatch trips the alignment
    // gate instead (in test builds, the `debug_assert`).
    assert!(bindings[0].run.is_none());
    assert!(bindings[1].run.is_none());
    commit.resolve();

    assert_eq!(runner.state().objects[&bear].controller, P2);
    assert_eq!(runner.state().objects[&bear].owner, P0);
    assert_priority_and_empty_stack(&runner, "R4");
}

/// VM R5: Vislor Turlough's untargeted "an opponent" recipient claims NO slot
/// (the naive gate trap: its pre-normalization shape is identical to a
/// declared `Typed{Opponent}`), and the 1v1 end-to-end handoff still works.
/// The Goad node RUNS (`EffectResolved{Goad}` present — the paired positive
/// for R17's absence assert, proving the instrument observes Goad runs) but
/// goads nothing: `goaded_by` stays empty (pre-existing `goad_targets` no-op).
/// Green at base and after the fix; red only if the untargeted normalization
/// is reverted while the gate stands.
#[test]
fn vislor_untargeted_recipient_claims_no_slot() {
    // Structural half: the parsed ETB trigger resolves to zero slots.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let vislor = scenario
        .add_creature_from_oracle(P0, "Vislor Turlough", 2, 5, VISLOR_TURLOUGH)
        .id();
    let runner = scenario.build();
    let entry = runner.state().objects[&vislor]
        .trigger_definitions
        .iter_unchecked()
        .find(|entry| entry.definition.mode == TriggerMode::ChangesZone)
        .expect("Vislor's ETB trigger is parsed");
    let execute = entry
        .definition
        .execute
        .as_deref()
        .expect("the ETB trigger has a body");
    let mut node = Some(execute);
    while let Some(def) = node {
        assert!(
            !matches!(*def.effect, Effect::Unimplemented { .. }),
            "the ETB chain parses cleanly: {:?}",
            def.effect
        );
        node = def.sub_ability.as_deref();
    }
    let resolved = build_resolved_from_def(execute, vislor, P0);
    let slots = build_target_slots(runner.state(), &resolved).expect("slot build succeeds");
    assert!(
        slots.is_empty(),
        "untargeted 'an opponent' claims no slot: {slots:?}"
    );

    // End-to-end half: 1v1, cast from hand so the ETB fires. No target prompt
    // appears; accepting hands Vislor to P1. The Goad node runs (its event is
    // present) but goads nothing (pre-existing no-op, documented not fixed).
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let vislor = scenario
        .add_creature_to_hand_from_oracle(P0, "Vislor Turlough", 2, 5, VISLOR_TURLOUGH)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    runner.cast(vislor).commit();
    let (offered, events) = settle_with_optional_collecting(&mut runner, true);
    assert!(offered, "the 'you may' choice is offered");
    assert_eq!(runner.state().objects[&vislor].controller, P1);
    assert_eq!(runner.state().objects[&vislor].owner, P0);
    let kinds = resolved_kinds(&events);
    assert_eq!(
        kinds,
        vec![EffectKind::GiveControl, EffectKind::Goad],
        "the 1v1 stream runs GiveControl then Goad (R17's paired positive): {kinds:?}"
    );
    assert!(
        runner.state().objects[&vislor].goaded_by.is_empty(),
        "pre-existing goad_targets no-op: the Goad node runs but goads nothing"
    );
    assert_priority_and_empty_stack(&runner, "R5");
}

/// VM R10 (0-object): Jon Irenicus in 3-player. The recipient prompt is NOT
/// skippable (`None` is rejected for the required recipient), while the
/// up-to-one object run accepts zero objects and resolves with no handoff.
/// Note: Jon's "Put two +1/+1 counters on it and tap it" riders currently have
/// a pre-existing parser anaphor binding to `SelfRef` outside #8057, so those
/// misbound rider outcomes are intentionally left unasserted here.
#[test]
fn jon_up_to_one_recipient_required_objects_optional() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Jon Irenicus, Shattered One", 3, 3, JON_IRENICUS);
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    advance_to_end_step_past_combat(&mut runner);

    let (_, legals) = current_target_prompt(&runner, "Jon recipient slot");
    assert!(
        legals.contains(&TargetRef::Player(P1)),
        "P1 offered: {legals:?}"
    );
    assert!(
        legals.contains(&TargetRef::Player(P2)),
        "P2 offered: {legals:?}"
    );
    assert!(
        !legals.contains(&TargetRef::Player(P0)),
        "self never offered: {legals:?}"
    );
    assert!(
        runner
            .act(GameAction::ChooseTarget { target: None })
            .is_err(),
        "the required recipient prompt rejects None"
    );
    choose_target(&mut runner, Some(TargetRef::Player(P2)));

    // The up-to-one object run: declining (zero objects) is legal.
    current_target_prompt(&runner, "Jon object run");
    choose_target(&mut runner, None);
    runner.advance_until_stack_empty();

    // No handoff; the bear stays with P0 and is un-goaded.
    assert_eq!(runner.state().objects[&bear].controller, P0);
    assert!(
        runner.state().objects[&bear].goaded_by.is_empty(),
        "the bear is untouched: un-goaded"
    );
    assert_priority_and_empty_stack(&runner, "R10-zero");
}

/// VM R10 (1-object sibling): the same trigger with a chosen creature hands it
/// to P2 (P0 still owns it) and goads it via propagation. Pre-existing `SelfRef`
/// rider binding for counters/tap on Jon is intentionally unasserted here.
#[test]
fn jon_up_to_one_success_hands_over_with_counters() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Jon Irenicus, Shattered One", 3, 3, JON_IRENICUS);
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    advance_to_end_step_past_combat(&mut runner);

    current_target_prompt(&runner, "Jon recipient slot");
    choose_target(&mut runner, Some(TargetRef::Player(P2)));
    current_target_prompt(&runner, "Jon object run");
    choose_target(&mut runner, Some(TargetRef::Object(bear)));
    runner.advance_until_stack_empty();

    assert_eq!(runner.state().objects[&bear].controller, P2);
    assert_eq!(runner.state().objects[&bear].owner, P0);
    assert!(
        runner.state().objects[&bear].goaded_by.contains(&P0),
        "the handed bear is goaded via propagation"
    );
    assert_priority_and_empty_stack(&runner, "R10-one");
}

/// VM R11: Blim's gate-`None` (`TriggeringPlayer`) recipient keeps the object
/// occurrence intact through validation — combat damage to P1, choose the
/// bear, the handoff happens. (The "Then…" rider is pre-existing
/// `Unimplemented` and is not asserted.) Green at base and after the fix.
#[test]
fn blim_object_occurrence_survives_validation() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let blim = scenario
        .add_creature_from_oracle(P0, "Blim, Comedic Genius", 4, 3, BLIM)
        .id();
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(blim, AttackTarget::Player(P1))])
        .expect("Blim attacks P1");
    // The attackers priority round (CR 508.2), then blockers if the engine
    // asks (P1 has no creatures, so it may auto-submit), then damage.
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blockers");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes");
            }
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => break,
            other => panic!("unexpected prompt during Blim's combat: {other:?}"),
        }
    }
    assert_eq!(runner.life(P1), 16, "Blim dealt 4 combat damage to P1");
    // The combat-damage trigger is on the stack asking for its object target.
    let (_, legals) = current_target_prompt(&runner, "Blim object slot");
    assert!(
        legals.contains(&TargetRef::Object(bear)),
        "bear offered: {legals:?}"
    );
    choose_target(&mut runner, Some(TargetRef::Object(bear)));
    runner.advance_until_stack_empty();

    assert_eq!(runner.state().objects[&bear].controller, P1);
    assert_priority_and_empty_stack(&runner, "R11");
}

/// VM R12: Jon's mixed lead+run node derives `LeadPlusRun` retarget bindings —
/// the recipient lead keeps its own CR 115.3 instance while the object run
/// shares one run id. Red at base (one binding). A `Legacy` fallback would
/// emit no run id at all, so the shared run id on the object leg is the
/// `Filtered`-specific assert.
#[test]
fn jon_retarget_slots_derive_lead_plus_run() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Jon Irenicus, Shattered One", 3, 3, JON_IRENICUS);
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    advance_to_end_step_past_combat(&mut runner);

    current_target_prompt(&runner, "Jon recipient slot");
    choose_target(&mut runner, Some(TargetRef::Player(P2)));
    current_target_prompt(&runner, "Jon object run");
    choose_target(&mut runner, Some(TargetRef::Object(bear)));

    let ability = runner
        .state()
        .stack
        .last()
        .expect("Jon's trigger is on the stack")
        .ability()
        .expect("the stack entry carries an ability")
        .clone();
    let bindings = chain_retarget_slots(&ability);
    assert_eq!(bindings.len(), 2, "lead + one run position");
    assert_eq!(
        bindings[0].current,
        TargetRef::Player(P2),
        "recipient lead first"
    );
    assert_eq!(bindings[1].current, TargetRef::Object(bear));
    assert!(
        bindings[0].run.is_none(),
        "the lead keeps its own CR 115.3 instance"
    );
    assert!(
        bindings[1].run.is_some(),
        "the object leg shares one run id (only Filtered run bindings carry one)"
    );

    // Reach-guard: the inspected trigger still resolves and hands off.
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&bear].controller, P2);
    assert_priority_and_empty_stack(&runner, "R12");
}

/// VM R13: Witch Hunt in 3-player. The declared recipient with
/// `TargetSelectionMode::Random` raises NO prompt — the game picks a random
/// opponent, who receives the enchantment. Red at base (controller stays P0:
/// the swallowed ambiguity). The seed only permutes which opponent receives.
///
/// Two games: the upkeep burn (card-live reach-guard) runs on an Untap-start
/// board, and the end-step handoff on a PreCombatMain-start board — an
/// Untap-start game that settles its upkeep trigger never dispatches later
/// end-step triggers (measured on Jon Irenicus too, so it is a harness-path
/// quirk independent of this fix), which would leave the handoff untestable
/// in a single game.
#[test]
fn witch_hunt_random_recipient_needs_no_prompt() {
    // Reach-guard game: the card is live on board — its upkeep trigger burns P0.
    {
        let mut scenario = GameScenario::new_n_player(3, 7);
        scenario.at_phase(Phase::Untap);
        scenario.add_enchantment_from_oracle(P0, "Witch Hunt", WITCH_HUNT);
        let mut runner = scenario.build();
        runner.advance_to_upkeep();
        runner.advance_until_stack_empty();
        assert_eq!(runner.life(P0), 16, "upkeep trigger dealt 4 to P0");
    }

    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let hunt = scenario
        .add_enchantment_from_oracle(P0, "Witch Hunt", WITCH_HUNT)
        .id();
    let mut runner = scenario.build();
    runner.advance_to_phase(Phase::End);
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                panic!(
                    "the random recipient must auto-select without a prompt: {:?}",
                    runner.state().waiting_for
                )
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes");
            }
            other => panic!("unexpected prompt while settling: {other:?}"),
        }
    }
    let controller = runner.state().objects[&hunt].controller;
    assert!(
        controller == P1 || controller == P2,
        "a random opponent receives the Hunt, never P0: {controller:?}"
    );
    assert_priority_and_empty_stack(&runner, "R13");
}

/// VM R14: Stiltzkin in 1v1 (mandatory side — no `you may`): choosing P1 and
/// the bear hands the bear over and draws a card. Green at base and after the
/// fix (mandatory-side verdict equivalence).
#[test]
fn stiltzkin_success_draws_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Library 1", "Library 2"]);
    let stiltzkin = scenario
        .add_creature_from_oracle(P0, "Stiltzkin, Moogle Merchant", 1, 2, STILTZKIN)
        .id();
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    // The printed `{2}` (per the coveted precedent: pool-seeded generic mana).
    for _ in 0..2 {
        runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
            ManaType::Blue,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    let hand_before = runner.state().players[0].hand.len();
    let index = runner.state().objects[&stiltzkin]
        .abilities
        .iter()
        .position(|ability| matches!(ability.kind, AbilityKind::Activated))
        .expect("the {2},{T} activated ability is parsed");

    runner
        .activate(stiltzkin, index)
        .target_player(P1)
        .target_objects(&[bear])
        .resolve();

    assert_eq!(runner.state().objects[&bear].controller, P1);
    assert_eq!(
        runner.state().players[0].hand.len(),
        hand_before + 1,
        "'If they do, you draw a card' fires on the real handoff"
    );
    assert_priority_and_empty_stack(&runner, "R14");
}

/// VM R15: Yes Man in 1v1 with the chosen recipient turned illegal in response
/// (Blossoming Calm). The sole target is pruned, so the chain FIZZLES per CR
/// 608.2b (it never runs — the guard and verdict are unreachable): no handoff,
/// quest 0 (today's parser yields a 2-node chain with no quest tail). Ruling
/// #20's exact card ("nothing will happen"). Red at base (0 slots, so the
/// declared-pin assert fails, and the fallback hands off despite hexproof).
#[test]
fn yes_man_illegal_recipient_gains_nothing() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let yes_man = scenario
        .add_creature_from_oracle(P0, "Yes Man, Personal Securitron", 2, 2, YES_MAN)
        .id();
    let calm = scenario
        .add_spell_to_hand_from_oracle(P1, "Blossoming Calm", true, BLOSSOMING_CALM)
        .from_oracle_text_with_keywords(&["Rebound"], BLOSSOMING_CALM)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    let p1_life_before = runner.life(P1);

    runner
        .act(GameAction::ActivateAbility {
            source_id: yes_man,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Yes Man activates");
    // The single legal assignment ([P1]) auto-selects with no prompt; the
    // declared target is pinned on the stack entry instead.
    let declared = runner
        .state()
        .stack
        .last()
        .expect("Yes Man's ability is on the stack")
        .ability()
        .expect("the stack entry carries an ability")
        .targets
        .clone();
    assert_eq!(declared, vec![TargetRef::Player(P1)]);

    pass_until_priority(&mut runner, P1);
    runner.cast(calm).commit();
    runner.resolve_top();
    assert_eq!(
        runner.life(P1),
        p1_life_before + 2,
        "Blossoming Calm resolved (P1 gained 2 life and hexproof)"
    );
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&yes_man].controller,
        P0,
        "fizzle: no handoff"
    );
    assert_eq!(
        quest_count(&runner, yes_man),
        0,
        "structural: today's 2-node chain carries no quest tail (non-discriminating)"
    );
    assert_priority_and_empty_stack(&runner, "R15: fizzle leaves clean state");
}

/// VM R16: Iroh's object-pruned transpose of R2 — the recipient stays legal
/// while the bear is bounced in response (Unsummon), so the trigger resolves
/// off the stack (`StackResolved` emitted) and CR 608.2d auto-declines the
/// now-impossible `you may` choice without offering `OptionalEffectChoice`.
#[test]
fn iroh_illegal_object_does_nothing() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let iroh = scenario
        .add_creature_from_oracle(P0, "Iroh, Tea Master", 2, 2, IROH_TEA_MASTER)
        .id();
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P2, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    runner.advance_to_phase(Phase::BeginCombat);

    current_target_prompt(&runner, "Iroh recipient slot");
    choose_target(&mut runner, Some(TargetRef::Player(P2)));
    current_target_prompt(&runner, "Iroh object slot");
    choose_target(&mut runner, Some(TargetRef::Object(bear)));

    pass_until_priority(&mut runner, P2);
    runner.cast(unsummon).target_objects(&[bear]).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&bear].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&bear].owner, P0);

    let top = runner
        .state()
        .stack
        .last()
        .expect("Iroh's trigger must remain on the stack");
    assert_eq!(top.source_id, iroh);
    let trigger_stack_id = top.id;
    let (offered, events) = settle_with_optional_collecting(&mut runner, true);
    assert!(
        !offered,
        "CR 608.2d: the 'you may' choice must NOT be offered once the target permanent left the battlefield"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::StackResolved {
                object_id,
                outcome: StackResolutionOutcome::Resolved,
            } if *object_id == trigger_stack_id
        )),
        "reach guard: Iroh's trigger must resolve off the stack: {events:?}"
    );
    assert!(
        resolved_kinds(&events).is_empty(),
        "auto-declined infeasible GiveControl must run neither GiveControl nor WhenYouDo: {events:?}"
    );
    assert!(
        tokens_named(&runner, "Ally").is_empty(),
        "no Ally without a handed object"
    );
    assert_priority_and_empty_stack(&runner, "R16");
}

/// VM R17: Vislor in 3-player. Accepting with an ambiguous untargeted
/// recipient performs no handoff (unchanged) AND suppresses the "If you do"
/// Goad node entirely (changed-correct): zero `EffectResolved{Goad}` events
/// post-fix, exactly one at base (the latch-true run). The `goaded_by`-empty
/// assert is non-discriminating (S3 no-op both ways). Red at base.
#[test]
fn vislor_three_player_no_handoff_no_goad() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let vislor = scenario
        .add_creature_to_hand_from_oracle(P0, "Vislor Turlough", 2, 5, VISLOR_TURLOUGH)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    runner.cast(vislor).commit();
    let (offered, events) = settle_with_optional_collecting(&mut runner, true);
    assert!(offered, "the 'you may' choice is offered");

    assert_eq!(runner.state().objects[&vislor].controller, P0, "no handoff");
    let kinds = resolved_kinds(&events);
    let goad_count = kinds
        .iter()
        .filter(|kind| **kind == EffectKind::Goad)
        .count();
    assert_eq!(
        goad_count, 0,
        "zero Goad events post-fix (exactly one at base): {kinds:?}"
    );
    assert!(
        kinds.is_empty(),
        "no EffectResolved events at all in the 3p window (R5's 1v1 [GiveControl, Goad] proves the instrument fires): {kinds:?}"
    );
    assert!(
        runner.state().objects[&vislor].goaded_by.is_empty(),
        "non-discriminating: un-goaded both ways (S3 no-op)"
    );
    assert_priority_and_empty_stack(&runner, "R17");
}

/// VM R18: Assault Suit in 1v1 — the verdict join's blast radius on an
/// optional `ScopedPlayer` parent. On P1's upkeep, accepting hands the
/// equipped Goblin to P1 and untaps it. Green at base and after the fix.
#[test]
fn assault_suit_upkeep_handoff_untaps() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let goblin = scenario.add_real_card(P0, "Mons's Goblin Raiders", Zone::Battlefield, db);
    let suit = scenario.add_real_card(P0, "Assault Suit", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let _ = attach::attach_to(runner.state_mut(), suit, goblin);
    assert_eq!(
        runner.state().objects[&suit].attached_to,
        Some(AttachTo::Object(goblin)),
        "Assault Suit must be equipped to the Goblin"
    );
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());
    runner.state_mut().objects.get_mut(&goblin).unwrap().tapped = true;

    // The next upkeep after P0's precombat main is P1's.
    runner.advance_to_upkeep();
    let offered = settle_with_optional(&mut runner, true);
    assert!(offered, "the 'you may' choice is offered on P1's upkeep");

    assert_eq!(runner.state().objects[&goblin].controller, P1);
    assert!(
        !runner.state().objects[&goblin].tapped,
        "'If you do, untap it' fires on the real handoff"
    );
    assert_priority_and_empty_stack(&runner, "R18");
}

/// VM R19: Donate in 1v1 with the announced recipient turned illegal in
/// response (Blossoming Calm). The chain still runs (the bear survives, so
/// no fizzle) but no handoff reaches the hexproofed P1: `TargetFilter::Player`
/// matches every player (P0+P1), so the fallback errors ambiguous — the
/// identical outcome to the guard. Red at base (1 slot: the recipient intent
/// never binds); GREEN on a guard-only revert (ambiguity refuses instead).
/// THE guard pin is R20 (Harmless Offering's 1v1-unique `Typed{Opponent}`).
#[test]
fn donate_illegal_recipient_guard_refuses_fallback() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let donate = scenario
        .add_spell_to_hand_from_oracle(P0, "Donate", false, DONATE)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let calm = scenario
        .add_spell_to_hand_from_oracle(P1, "Blossoming Calm", true, BLOSSOMING_CALM)
        .from_oracle_text_with_keywords(&["Rebound"], BLOSSOMING_CALM)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    let p1_life_before = runner.life(P1);

    runner
        .cast(donate)
        .target_player(P1)
        .target_objects(&[bear])
        .commit();
    // Both intents bind: recipient first, then the object.
    let declared = runner
        .state()
        .stack
        .last()
        .expect("Donate is on the stack")
        .ability()
        .expect("the stack entry carries an ability")
        .targets
        .clone();
    assert_eq!(
        declared,
        vec![TargetRef::Player(P1), TargetRef::Object(bear)],
        "recipient + object both announced"
    );

    pass_until_priority(&mut runner, P1);
    runner.cast(calm).commit();
    runner.resolve_top();
    assert_eq!(
        runner.life(P1),
        p1_life_before + 2,
        "Blossoming Calm resolved (P1 gained 2 life and hexproof)"
    );
    runner.advance_until_stack_empty();

    // The chain ran (bear survives, so no fizzle) but no handoff: the Player
    // fallback is ambiguous in 1v1 (P0+P1 both match), so it errors exactly
    // like the guard — R19 pins the ambiguous shape, R20 pins the guard.
    assert_eq!(runner.state().objects[&bear].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&bear].controller,
        P0,
        "guard refusal: no handoff to the illegal recipient"
    );
    assert_priority_and_empty_stack(&runner, "R19");
}

/// VM R20: Harmless Offering in 1v1 with the announced recipient turned
/// illegal in response (Blossoming Calm). THE guard pin: the chain still runs
/// (the bear survives, so no fizzle) but the guard refuses the UNIQUE 1v1
/// fallback — no handoff to the hexproofed P1. `Typed{Opponent}` matches only
/// P1 in 1v1, so without the guard the fallback would hand the bear to P1
/// despite hexproof (the fallback never consults hexproof per
/// `filter.rs:15706-15721`); deleting the guard is the ONLY revert that
/// reddens this row. Red at base (1 slot: the recipient intent never binds)
/// and on a guard-only revert (unique fallback hands the bear to P1).
#[test]
fn harmless_offering_illegal_recipient_guard_refuses_unique_fallback() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let offering = scenario
        .add_spell_to_hand_from_oracle(P0, "Harmless Offering", false, HARMLESS_OFFERING)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let calm = scenario
        .add_spell_to_hand_from_oracle(P1, "Blossoming Calm", true, BLOSSOMING_CALM)
        .from_oracle_text_with_keywords(&["Rebound"], BLOSSOMING_CALM)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    let p1_life_before = runner.life(P1);

    runner
        .cast(offering)
        .target_player(P1)
        .target_objects(&[bear])
        .commit();
    // Both intents bind: recipient first, then the object.
    let declared = runner
        .state()
        .stack
        .last()
        .expect("Harmless Offering is on the stack")
        .ability()
        .expect("the stack entry carries an ability")
        .targets
        .clone();
    assert_eq!(
        declared,
        vec![TargetRef::Player(P1), TargetRef::Object(bear)],
        "recipient + object both announced"
    );

    pass_until_priority(&mut runner, P1);
    runner.cast(calm).commit();
    runner.resolve_top();
    assert_eq!(
        runner.life(P1),
        p1_life_before + 2,
        "Blossoming Calm resolved (P1 gained 2 life and hexproof)"
    );
    runner.advance_until_stack_empty();

    // The chain ran (bear survives, so no fizzle) but the guard refused the
    // unique fallback: no handoff to the hexproofed recipient.
    assert_eq!(runner.state().objects[&bear].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&bear].controller,
        P0,
        "guard refusal: no handoff to the illegal recipient"
    );
    assert_priority_and_empty_stack(&runner, "R20");
}

/// F1 (departed `SelfRef` sibling): Slicer, Hired Muscle's optional upkeep
/// trigger targets `SelfRef` with `ScopedPlayer` and an `else_ability` ("If
/// you don't, convert it."). If Slicer is bounced before resolution, `SelfRef`
/// has no live battlefield object, so CR 608.2d auto-declines without offering
/// `WaitingFor::OptionalEffectChoice`. Paired positive: if Slicer stays on
/// the battlefield, the choice IS offered and transfers control to P1.
#[test]
fn slicer_departed_auto_declines_without_offering_optional_choice() {
    let db = shared_card_db().expect("integration card fixture must load");
    for bounce_first in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let slicer = scenario.add_real_card(P0, "Slicer, Hired Muscle", Zone::Battlefield, db);
        let unsummon = scenario
            .add_spell_to_hand_from_oracle(P1, "Unsummon", true, UNSUMMON)
            .with_mana_cost(ManaCost::generic(0))
            .id();
        let mut runner = scenario.build();
        runner.state_mut().objects.get_mut(&slicer).unwrap().tapped = true;

        // Next upkeep after P0's precombat main is P1's upkeep, putting Slicer's trigger on stack.
        runner.advance_to_upkeep();
        assert!(
            !runner.state().stack.is_empty(),
            "reach guard: Slicer's upkeep trigger must be on the stack"
        );

        if bounce_first {
            pass_until_priority(&mut runner, P1);
            runner.cast(unsummon).target_objects(&[slicer]).commit();
            runner.resolve_top();
            assert_eq!(runner.state().objects[&slicer].zone, Zone::Hand);
        }

        let trigger_stack_id = runner
            .state()
            .stack
            .last()
            .expect("Slicer's upkeep trigger must remain on the stack")
            .id;
        let (offered, events) = settle_with_optional_collecting(&mut runner, true);
        if bounce_first {
            assert!(
                !offered,
                "CR 608.2d: departed SelfRef must auto-decline without offering OptionalEffectChoice"
            );
            assert!(
                events.iter().any(|event| matches!(
                    event,
                    GameEvent::StackResolved {
                        object_id,
                        outcome: StackResolutionOutcome::Resolved,
                    } if *object_id == trigger_stack_id
                )),
                "reach guard: Slicer's upkeep trigger must resolve cleanly off the stack: {events:?}"
            );
            assert_eq!(runner.state().objects[&slicer].zone, Zone::Hand);
            assert_eq!(runner.state().objects[&slicer].owner, P0);
        } else {
            assert!(
                offered,
                "reach guard: live Slicer offers OptionalEffectChoice on P1's upkeep"
            );
            assert_eq!(runner.state().objects[&slicer].controller, P1);
            assert!(!runner.state().objects[&slicer].tapped);
        }
        assert_priority_and_empty_stack(&runner, "F1-Slicer");
    }
}

/// F3: Witch Engine's `{T}: Add {B}{B}{B}{B}. Target opponent gains control of
/// this creature.` declares a target opponent in `GiveControl`, so CR 605.1a
/// excludes it from mana abilities. Activating it enters `TargetSelection`,
/// commits to the stack with 0 black mana added, adds `{B}{B}{B}{B}` + transfers
/// control on resolution, fizzles cleanly on `Blossoming Calm` (`CR 608.2b`),
/// and has zero coverage gaps with its `confirmed-misparses.toml` entry retired.
#[test]
fn witch_engine_activates_on_stack_and_transfers_on_resolution() {
    // Part A: Legal 3-player activation through TargetSelection -> stack -> resolution.
    {
        let mut scenario = GameScenario::new_n_player(3, 7);
        scenario.at_phase(Phase::PreCombatMain);
        let witch = scenario
            .add_creature_from_oracle(P0, "Witch Engine", 4, 4, WITCH_ENGINE)
            .id();
        let mut runner = scenario.build();
        assert!(
            !runner.state().objects[&witch].summoning_sick,
            "Witch Engine must have summoning sickness cleared before activating {{T}}"
        );
        let index = runner.state().objects[&witch]
            .abilities
            .iter()
            .position(|ability| matches!(ability.kind, AbilityKind::Activated))
            .expect("Witch Engine's activated ability is parsed");

        runner
            .act(GameAction::ActivateAbility {
                source_id: witch,
                ability_index: index,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("Witch Engine activates via non-mana path");
        assert_eq!(
            runner.state().players[0]
                .mana_pool
                .count_color(ManaType::Black),
            0,
            "CR 605.1a: targeted Witch Engine must NOT add {{B}}{{B}}{{B}}{{B}} inline"
        );
        let (_, legals) = current_target_prompt(&runner, "Witch Engine recipient slot");
        assert!(legals.contains(&TargetRef::Player(P1)));
        assert!(legals.contains(&TargetRef::Player(P2)));
        assert!(!legals.contains(&TargetRef::Player(P0)));
        choose_target(&mut runner, Some(TargetRef::Player(P2)));

        assert_eq!(
            runner.state().stack.len(),
            1,
            "Witch Engine's ability must sit on the stack before resolution"
        );
        assert_eq!(
            runner.state().players[0]
                .mana_pool
                .count_color(ManaType::Black),
            0,
            "mana is only added when the stack ability resolves"
        );

        runner.advance_until_stack_empty();
        assert_eq!(
            runner.state().players[0]
                .mana_pool
                .count_color(ManaType::Black),
            4,
            "resolving Witch Engine adds {{B}}{{B}}{{B}}{{B}}"
        );
        assert_eq!(
            runner.state().objects[&witch].controller,
            P2,
            "CR 613.1b: target opponent P2 gains control of Witch Engine"
        );
        assert_eq!(runner.state().objects[&witch].owner, P0);
        assert_priority_and_empty_stack(&runner, "F3-WitchEngine-legal");
    }

    // Part B: Hostile Blossoming Calm fizzle (`CR 608.2b`) adds 0 mana and keeps control.
    {
        let mut scenario = GameScenario::new_n_player(3, 7);
        scenario.at_phase(Phase::PreCombatMain);
        let witch = scenario
            .add_creature_from_oracle(P0, "Witch Engine", 4, 4, WITCH_ENGINE)
            .id();
        let calm = scenario
            .add_spell_to_hand_from_oracle(P2, "Blossoming Calm", true, BLOSSOMING_CALM)
            .from_oracle_text_with_keywords(&["Rebound"], BLOSSOMING_CALM)
            .with_mana_cost(ManaCost::generic(0))
            .id();
        let mut runner = scenario.build();
        let index = runner.state().objects[&witch]
            .abilities
            .iter()
            .position(|ability| matches!(ability.kind, AbilityKind::Activated))
            .expect("Witch Engine's activated ability is parsed");

        runner
            .act(GameAction::ActivateAbility {
                source_id: witch,
                ability_index: index,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("Witch Engine activates");
        current_target_prompt(&runner, "Witch Engine recipient slot");
        choose_target(&mut runner, Some(TargetRef::Player(P2)));

        pass_until_priority(&mut runner, P2);
        runner.cast(calm).commit();
        runner.resolve_top();
        runner.advance_until_stack_empty();

        assert_eq!(
            runner.state().players[0]
                .mana_pool
                .count_color(ManaType::Black),
            0,
            "CR 608.2b: fizzled Witch Engine ability must add 0 mana"
        );
        assert_eq!(
            runner.state().objects[&witch].controller,
            P0,
            "CR 608.2b: fizzled Witch Engine ability stays under P0's control"
        );
        assert_priority_and_empty_stack(&runner, "F3-WitchEngine-fizzle");
    }

    // Part C: Retired confirmed misparse + full coverage support via shared card db.
    assert!(
        engine::types::confirmed_misparse::ConfirmedMisparses::committed()
            .get("witch engine")
            .is_none(),
        "Witch Engine must be retired from confirmed-misparses.toml"
    );
    let db = shared_card_db().expect("integration card fixture must load");
    let face = db
        .get_face_by_name("Witch Engine")
        .expect("Witch Engine in shared_card_db");
    let cov = engine::game::coverage::card_face_coverage_with_subtypes(face, db.valid_subtypes());
    assert!(
        cov.is_supported(),
        "Witch Engine must have zero coverage gaps after is_mana_ability fix: {:?}",
        cov.gap_handlers()
    );
}

/// F4: Fixture-backed (`shared_card_db()`) Khârn the Betrayer in a 2-player game
/// prevents Lightning Bolt's 3 damage (5/1 survives with 0 damage marked per
/// CR 615.1a), transfers immediately to P1 (`CR 613.1b`), and triggers Sigil of
/// Corruption so P0 draws 2 cards.
#[test]
fn kharn_the_betrayer_fixture_backed_two_player_bolt_handoff() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Forest", "Mountain", "Island"]);
    let kharn = scenario.add_real_card(P0, "Khârn the Betrayer", Zone::Battlefield, db);
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.state_mut().players[1].mana_pool.add(ManaUnit::new(
        ManaType::Red,
        ObjectId(0),
        false,
        vec![],
    ));
    let hand_before = runner.state().players[0].hand.len();

    pass_until_priority(&mut runner, P1);
    runner.cast(bolt).target_object(kharn).commit();
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&kharn].zone,
        Zone::Battlefield,
        "CR 615.1a: prevented Bolt damage leaves 5/1 Khârn alive on the battlefield"
    );
    assert_eq!(
        runner.state().objects[&kharn].damage_marked(Reader::Outside),
        0,
        "CR 615.1a: The Betrayer prevents all damage to Khârn"
    );
    assert_eq!(
        runner.state().objects[&kharn].controller,
        P1,
        "CR 613.1b: Khârn transfers immediately to P1 (fails with MissingParam on stale k.jsonl)"
    );
    assert_eq!(runner.state().objects[&kharn].owner, P0);
    assert_eq!(
        runner.state().players[0].hand.len(),
        hand_before + 2,
        "Sigil of Corruption draws 2 cards for P0 when losing control of Khârn"
    );
    assert_priority_and_empty_stack(&runner, "F4-Kharn");
}

/// F6: Interactive `WaitingFor::RetargetChoice` + `GameAction::RetargetSpell` on
/// Coveted Falcon's mixed player (`Lead`) + object (`Run`) `LeadPlusRun` slots:
/// Deflecting Swat rejects duplicate object picks (`CR 115.3`), accepts changing
/// the recipient `P1` -> `P2` (`CR 115.7d`), and hands both permanents to `P2`
/// (`CR 613.1b`) while P0 draws 2 cards.
#[test]
fn coveted_falcon_retarget_swat_changes_recipient_and_rejects_duplicate_objects() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Library 1", "Library 2", "Library 3", "Library 4"]);
    let falcon = scenario
        .add_creature_to_hand_from_oracle(P0, "Coveted Falcon", 1, 4, COVETED_FALCON)
        .id();
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let relic = scenario
        .add_artifact_from_oracle(P0, "Relic of Testing", "")
        .id();
    let swat = scenario
        .add_spell_to_hand_from_oracle(P2, "Deflecting Swat", true, DEFLECTING_SWAT)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    for _ in 0..8 {
        runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
            ManaType::Blue,
            ObjectId(0),
            false,
            vec![],
        ));
    }

    let falcon_card_id = runner.state().objects[&falcon].card_id;
    runner
        .act(GameAction::PlayFaceDown {
            object_id: falcon,
            card_id: falcon_card_id,
        })
        .expect("cast Coveted Falcon face down");
    runner.advance_until_stack_empty();

    runner
        .act(GameAction::TurnFaceUp {
            object_id: falcon,
            x: Some(0),
        })
        .expect("turn Coveted Falcon face up");

    // Slot 0: recipient opponent -> P1; Object Run: [bear, relic], then None.
    current_target_prompt(&runner, "Coveted Falcon recipient slot");
    choose_target(&mut runner, Some(TargetRef::Player(P1)));
    current_target_prompt(&runner, "Coveted Falcon object run 1");
    choose_target(&mut runner, Some(TargetRef::Object(bear)));
    current_target_prompt(&runner, "Coveted Falcon object run 2");
    choose_target(&mut runner, Some(TargetRef::Object(relic)));
    current_target_prompt(&runner, "Coveted Falcon object run end");
    choose_target(&mut runner, None);

    let falcon_trigger = runner
        .state()
        .stack
        .last()
        .expect("Coveted Falcon trigger is on the stack")
        .id;
    let hand_before = runner.state().players[0].hand.len();

    pass_until_priority(&mut runner, P2);
    runner.cast(swat).target_object(falcon_trigger).commit();

    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept Deflecting Swat");
            }
            WaitingFor::RetargetChoice { .. } => break,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("resolve Deflecting Swat");
            }
            other => panic!("unexpected Swat waiting state: {other:?}"),
        }
    }

    let WaitingFor::RetargetChoice {
        player,
        slots,
        slot_pools,
        current_targets,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected WaitingFor::RetargetChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P2);
    assert_eq!(
        *current_targets,
        vec![
            TargetRef::Player(P1),
            TargetRef::Object(bear),
            TargetRef::Object(relic),
        ]
    );
    assert_eq!(slots.len(), 3, "Lead recipient + 2 Run object positions");
    assert_eq!(slot_pools.len(), 3);
    assert!(
        slot_pools[0].contains(&TargetRef::Player(P1))
            && slot_pools[0].contains(&TargetRef::Player(P2)),
        "Lead pool must offer opponents: {:?}",
        slot_pools[0]
    );
    assert!(
        slot_pools[1].contains(&TargetRef::Object(bear))
            && slot_pools[1].contains(&TargetRef::Object(relic)),
        "Run pool 1 must offer P0 permanents: {:?}",
        slot_pools[1]
    );
    assert!(
        slot_pools[2].contains(&TargetRef::Object(bear))
            && slot_pools[2].contains(&TargetRef::Object(relic)),
        "Run pool 2 must offer P0 permanents: {:?}",
        slot_pools[2]
    );

    // Hostile CR 115.3 duplicate object check inside the same LeadPlusRun tail.
    let mut dup_probe = GameRunner::from_state(runner.state().clone());
    assert!(
        dup_probe
            .act(GameAction::RetargetSpell {
                new_targets: vec![
                    Some(TargetRef::Player(P2)),
                    Some(TargetRef::Object(bear)),
                    Some(TargetRef::Object(bear)),
                ],
            })
            .is_err(),
        "CR 115.3: duplicate object choice within LeadPlusRun tail must be rejected"
    );

    // Valid CR 115.7d retarget: change recipient P1 -> P2 and keep both distinct permanents.
    runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![
                Some(TargetRef::Player(P2)),
                Some(TargetRef::Object(relic)),
                Some(TargetRef::Object(bear)),
            ],
        })
        .expect("valid retarget changing recipient to P2 must succeed");

    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&bear].controller,
        P2,
        "CR 115.7d + CR 613.1b: retargeted recipient P2 gains control of bear"
    );
    assert_eq!(
        runner.state().objects[&relic].controller,
        P2,
        "CR 115.7d + CR 613.1b: retargeted recipient P2 gains control of relic"
    );
    assert_eq!(
        runner.state().players[0].hand.len(),
        hand_before + 2,
        "Coveted Falcon draws 2 cards for P0 for the two permanents gained by P2"
    );
    assert_priority_and_empty_stack(&runner, "F6-CovetedFalcon");
}

// ---------------------------------------------------------------------------
// F1: Persisted-state restore boundary for <= v0.145.0 GiveControl layout
// ---------------------------------------------------------------------------

const TWINCAST: &str =
    "Copy target instant or sorcery spell. You may choose new targets for the copy.";
const MIZZIXS_MASTERY: &str = "Exile target card that's an instant or sorcery from your graveyard. For each card exiled this way, copy it, and you may cast the copy without paying its mana cost. Exile Mizzix's Mastery.\nOverload {5}{R}{R}{R} (You may cast this spell for its overload cost. If you do, change \"target\" in its text to \"each.\")";

fn strip_legacy_give_control_recipient(ability: &mut ResolvedAbility) {
    assert!(
        matches!(ability.targets.first(), Some(TargetRef::Player(_))),
        "expected slot-0 player target to strip, got {:?}",
        ability.targets
    );
    ability.targets.remove(0);
    if !ability.target_pins.is_empty() {
        ability.target_pins.remove(0);
    }
    ability.declared_player_target_slots.clear();
    if let ChosenTargetSlots::Recorded(slots) = &mut ability.chosen_target_slots {
        *slots = slots.iter().filter_map(|&s| s.checked_sub(1)).collect();
    }
}

fn prepare_restore_via_wire(
    state: engine::types::game_state::GameState,
) -> Result<engine::types::game_state::PreparedPersistedGameState, PersistedRestoreError> {
    let bytes = serde_json::to_vec(&PersistedGameState::capture(state)).expect("serialize save");
    let decoded: PersistedGameState = serde_json::from_slice(&bytes).expect("decode save");
    decoded.prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
}

fn restore_via_wire_with_db(state: engine::types::game_state::GameState) -> GameRunner {
    let db = shared_card_db().expect("integration card DB");
    let restored = prepare_restore_via_wire(state)
        .expect("prepare_for_restore must admit state")
        .finalize_after_rehydration(|s| {
            rehydrate_game_from_card_db_with_finalization(
                s,
                db,
                CardDbRehydrationFinalization::Defer,
            );
            Ok(())
        })
        .expect("finalize_after_rehydration must succeed");
    GameRunner::from_state(restored)
}

#[test]
fn f1_legacy_two_player_harmless_offering_restores_and_transfers_forest() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let offering = scenario
        .add_spell_to_hand_from_oracle(P0, "Harmless Offering", false, HARMLESS_OFFERING)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    runner
        .cast(offering)
        .target_player(P1)
        .target_objects(&[forest])
        .commit();

    let mut legacy_state = runner.state().clone();
    let entry = legacy_state
        .stack
        .iter_mut()
        .find(|e| e.source_id == offering)
        .expect("Harmless Offering on stack");
    strip_legacy_give_control_recipient(entry.ability_mut().expect("spell ability"));

    let mut restored = restore_via_wire_with_db(legacy_state);
    restored.advance_until_stack_empty();
    assert_eq!(
        restored.state().objects[&forest].controller,
        P1,
        "CR 608.2b + CR 613.1b: restored legacy 2P Harmless Offering transfers Forest to P1"
    );
    assert_priority_and_empty_stack(&restored, "F1-2P-HarmlessOffering");
}

#[test]
fn f1_legacy_two_player_iroh_optional_effect_restores_and_transfers_permanent() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Iroh, Tea Master", 2, 2, IROH_TEA_MASTER);
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    runner.advance_to_phase(Phase::BeginCombat);

    current_target_prompt(&runner, "Iroh recipient");
    choose_target(&mut runner, Some(TargetRef::Player(P1)));
    current_target_prompt(&runner, "Iroh permanent");
    choose_target(&mut runner, Some(TargetRef::Object(bear)));

    // Resolve until OptionalEffectChoice pauses mid-resolution.
    for _ in 0..16 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("advance to OptionalEffectChoice");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ),
        "reach guard: must pause at OptionalEffectChoice, got {:?}",
        runner.state().waiting_for
    );

    let mut legacy_state = runner.state().clone();
    let resolving_ability = legacy_state
        .resolving_stack_entry
        .as_mut()
        .expect("resolving_stack_entry present")
        .ability_mut()
        .expect("trigger ability");
    strip_legacy_give_control_recipient(resolving_ability);
    let frame = legacy_state
        .resolution_stack
        .active_optional_effect_mut()
        .expect("active OptionalEffectFrame");
    strip_legacy_give_control_recipient(&mut frame.ability);

    let mut restored = restore_via_wire_with_db(legacy_state);
    restored
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept restored Iroh optional choice");
    restored.advance_until_stack_empty();

    assert_eq!(
        restored.state().objects[&bear].controller,
        P1,
        "CR 613.1b: restored legacy 2P Iroh transfers Bear to P1"
    );
    let allies = tokens_named(&restored, "Ally");
    assert_eq!(allies.len(), 1, "Iroh creates Ally token on handoff");
    assert_eq!(p1p1_count(&restored, allies[0]), 1);
    assert_priority_and_empty_stack(&restored, "F1-2P-Iroh-MidResolution");
}

#[test]
fn f1_legacy_ambiguous_untargetable_and_parked_give_control_are_refused() {
    // 1. Legacy 3-player Harmless Offering on stack -> refused (2 opponents).
    {
        let mut scenario = GameScenario::new_n_player(3, 7);
        scenario.at_phase(Phase::PreCombatMain);
        let forest = scenario.add_basic_land(P0, ManaColor::Green);
        let offering = scenario
            .add_spell_to_hand_from_oracle(P0, "Harmless Offering", false, HARMLESS_OFFERING)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut runner = scenario.build();
        runner
            .cast(offering)
            .target_player(P1)
            .target_objects(&[forest])
            .commit();

        let mut legacy = runner.state().clone();
        strip_legacy_give_control_recipient(
            legacy
                .stack
                .iter_mut()
                .find(|e| e.source_id == offering)
                .unwrap()
                .ability_mut()
                .unwrap(),
        );
        assert_eq!(
            prepare_restore_via_wire(legacy).unwrap_err(),
            PersistedRestoreError::LegacyGiveControlRecipientNotRestorable,
            "3P legacy Harmless Offering must be refused"
        );
    }

    // 2. Legacy 2-player Donate on stack -> refused (Target player matches both P0 and P1).
    {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let forest = scenario.add_basic_land(P0, ManaColor::Green);
        let donate = scenario
            .add_spell_to_hand_from_oracle(P0, "Donate", false, DONATE)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut runner = scenario.build();
        runner
            .cast(donate)
            .target_player(P1)
            .target_objects(&[forest])
            .commit();

        let mut legacy = runner.state().clone();
        strip_legacy_give_control_recipient(
            legacy
                .stack
                .iter_mut()
                .find(|e| e.source_id == donate)
                .unwrap()
                .ability_mut()
                .unwrap(),
        );
        assert_eq!(
            prepare_restore_via_wire(legacy).unwrap_err(),
            PersistedRestoreError::LegacyGiveControlRecipientNotRestorable,
            "2P legacy Donate must be refused"
        );
    }

    // 3. Legacy 2-player Harmless Offering when P1 has hexproof -> refused.
    {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let forest = scenario.add_basic_land(P0, ManaColor::Green);
        let offering = scenario
            .add_spell_to_hand_from_oracle(P0, "Harmless Offering", false, HARMLESS_OFFERING)
            .with_mana_cost(ManaCost::zero())
            .id();
        let calm = scenario
            .add_spell_to_hand_from_oracle(P1, "Blossoming Calm", true, BLOSSOMING_CALM)
            .from_oracle_text_with_keywords(&["Rebound"], BLOSSOMING_CALM)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut runner = scenario.build();
        runner
            .cast(offering)
            .target_player(P1)
            .target_objects(&[forest])
            .commit();

        pass_until_priority(&mut runner, P1);
        runner.cast(calm).commit();
        runner.resolve_top();

        let mut legacy = runner.state().clone();
        strip_legacy_give_control_recipient(
            legacy
                .stack
                .iter_mut()
                .find(|e| e.source_id == offering)
                .unwrap()
                .ability_mut()
                .unwrap(),
        );
        assert_eq!(
            prepare_restore_via_wire(legacy).unwrap_err(),
            PersistedRestoreError::LegacyGiveControlRecipientNotRestorable,
            "2P legacy Harmless Offering with hexproof P1 must be refused"
        );
    }

    // 4. Legacy 2-player TargetSelection missing recipient slot -> refused.
    {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let _forest = scenario.add_basic_land(P0, ManaColor::Green);
        let _bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let offering = scenario
            .add_spell_to_hand_from_oracle(P0, "Harmless Offering", false, HARMLESS_OFFERING)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut runner = scenario.build();
        let offering_cid = runner.state().objects[&offering].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: offering,
                card_id: offering_cid,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("cast Offering");

        let mut legacy = runner.state().clone();
        if let WaitingFor::TargetSelection {
            target_slots,
            selection,
            ..
        } = &mut legacy.waiting_for
        {
            assert_eq!(target_slots.len(), 2);
            target_slots.remove(0);
            selection.current_legal_targets = target_slots[0].legal_targets.clone();
        } else {
            panic!("expected TargetSelection");
        }
        assert_eq!(
            prepare_restore_via_wire(legacy).unwrap_err(),
            PersistedRestoreError::LegacyGiveControlRecipientNotRestorable,
            "legacy TargetSelection missing recipient slot must be refused"
        );
    }

    // 5. Legacy 2-player CopyRetarget missing recipient slot -> refused.
    {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let forest = scenario.add_basic_land(P0, ManaColor::Green);
        let _bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let offering = scenario
            .add_spell_to_hand_from_oracle(P0, "Harmless Offering", false, HARMLESS_OFFERING)
            .with_mana_cost(ManaCost::zero())
            .id();
        let twincast = scenario
            .add_spell_to_hand_from_oracle(P0, "Twincast", true, TWINCAST)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut runner = scenario.build();
        runner
            .cast(offering)
            .target_player(P1)
            .target_objects(&[forest])
            .commit();

        let offering_stack_id = runner.state().stack.last().unwrap().id;
        runner
            .cast(twincast)
            .target_object(offering_stack_id)
            .commit();
        for _ in 0..8 {
            match runner.state().waiting_for.clone() {
                WaitingFor::CopyRetarget { .. } => break,
                WaitingFor::OptionalEffectChoice { .. } => {
                    runner
                        .act(GameAction::DecideOptionalEffect { accept: true })
                        .expect("accept Twincast retarget");
                    break;
                }
                WaitingFor::Priority { .. } => {
                    runner
                        .act(GameAction::PassPriority)
                        .expect("resolve Twincast");
                }
                other => panic!("unexpected waiting_for: {other:?}"),
            }
        }
        let WaitingFor::CopyRetarget { copy_id, .. } = runner.state().waiting_for else {
            panic!(
                "expected CopyRetarget, got {:?}",
                runner.state().waiting_for
            );
        };

        let mut legacy = runner.state().clone();
        if let WaitingFor::CopyRetarget { target_slots, .. } = &mut legacy.waiting_for {
            assert_eq!(target_slots.len(), 2);
            target_slots.remove(0);
        }
        strip_legacy_give_control_recipient(
            legacy
                .stack
                .iter_mut()
                .find(|e| e.id == copy_id)
                .unwrap()
                .ability_mut()
                .unwrap(),
        );
        assert_eq!(
            prepare_restore_via_wire(legacy).unwrap_err(),
            PersistedRestoreError::LegacyGiveControlRecipientNotRestorable,
            "legacy CopyRetarget missing recipient slot must be refused"
        );
    }
}

#[test]
fn f1_current_save_non_regression_guards_restore_cleanly() {
    // 1. Current 3P Iroh paused at WaitingFor::TriggerTargetSelection (empty stack targets).
    {
        let mut scenario = GameScenario::new_n_player(3, 7);
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_creature_from_oracle(P0, "Iroh, Tea Master", 2, 2, IROH_TEA_MASTER);
        let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let mut runner = scenario.build();
        runner.advance_to_phase(Phase::BeginCombat);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ));
        let entry_id = runner
            .state()
            .pending_trigger_entry
            .expect("pending_trigger_entry");
        assert!(runner
            .state()
            .stack
            .iter()
            .find(|e| e.id == entry_id)
            .unwrap()
            .ability()
            .unwrap()
            .targets
            .is_empty());

        let mut restored = restore_via_wire_with_db(runner.state().clone());
        choose_target(&mut restored, Some(TargetRef::Player(P2)));
        choose_target(&mut restored, Some(TargetRef::Object(bear)));
        assert!(settle_with_optional(&mut restored, true));
        assert_eq!(restored.state().objects[&bear].controller, P2);
    }

    // 2. Current 3P copy at WaitingFor::CopyRetarget { mode: Some(Announce), .. }.
    {
        let mut scenario = GameScenario::new_n_player(3, 7);
        scenario.at_phase(Phase::PreCombatMain);
        let forest = scenario.add_basic_land(P0, ManaColor::Green);
        let offering_gy = scenario
            .add_spell_to_graveyard(P0, "Harmless Offering", false)
            .from_oracle_text(HARMLESS_OFFERING)
            .id();
        let mastery = scenario
            .add_spell_to_hand(P0, "Mizzix's Mastery", false)
            .from_oracle_text_with_keywords(&["Overload"], MIZZIXS_MASTERY)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut runner = scenario.build();
        runner.cast(mastery).target_object(offering_gy).commit();
        for _ in 0..16 {
            if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                break;
            }
            runner.act(GameAction::PassPriority).expect("pass");
        }
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ));
        runner
            .act(GameAction::SelectCards {
                cards: vec![offering_gy],
            })
            .expect("cast copy of Harmless Offering");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::CopyRetarget {
                mode: Some(CopyChoiceMode::Announce),
                ..
            }
        ));

        let mut restored = restore_via_wire_with_db(runner.state().clone());
        restored
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P2)),
            })
            .expect("choose P2 recipient");
        restored
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(forest)),
            })
            .expect("choose Forest");
        restored.advance_until_stack_empty();
        assert_eq!(restored.state().objects[&forest].controller, P2);
    }

    // 3. Pre-target PendingCast with deferred_target_selection: true in 3P.
    {
        let mut scenario = GameScenario::new_n_player(3, 7);
        scenario.at_phase(Phase::PreCombatMain);
        let _forest = scenario.add_basic_land(P0, ManaColor::Green);
        let offering = scenario
            .add_spell_to_hand_from_oracle(P0, "Harmless Offering", false, HARMLESS_OFFERING)
            .with_mana_cost(ManaCost::zero())
            .with_additional_cost(AdditionalCost::Kicker {
                costs: vec![AbilityCost::Mana {
                    cost: ManaCost::generic(1),
                }],
                repeatability: Default::default(),
            })
            .id();
        let mut runner = scenario.build();
        let offering_cid = runner.state().objects[&offering].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: offering,
                card_id: offering_cid,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("cast Offering");
        // Simulate pre-target optional-cost pause with deferred_target_selection: true.
        let mut state = runner.state().clone();
        let WaitingFor::TargetSelection { pending_cast, .. } = state.waiting_for.clone() else {
            panic!("expected TargetSelection");
        };
        let mut pre_target_pending = pending_cast;
        pre_target_pending.deferred_target_selection = true;
        assert!(pre_target_pending.ability.targets.is_empty());
        state.waiting_for = WaitingFor::OptionalCostChoice {
            player: P0,
            cost: AdditionalCost::Kicker {
                costs: vec![AbilityCost::Mana {
                    cost: ManaCost::generic(1),
                }],
                repeatability: Default::default(),
            },
            times_kicked: 0,
            origin: Default::default(),
            gift_kind: None,
            pending_cast: pre_target_pending,
        };

        let restored = restore_via_wire_with_db(state);
        assert!(
            matches!(
                restored.state().waiting_for,
                WaitingFor::OptionalCostChoice { .. }
            ),
            "pre-target deferred_target_selection PendingCast must restore untouched"
        );
    }

    // 4. WaitingFor::CopyRetarget { mode: Some(Retarget), .. } with current
    //    [Player, Object] and empty legal_alternatives (e.g., opponents gained hexproof).
    {
        let mut scenario = GameScenario::new_n_player(3, 7);
        scenario.at_phase(Phase::PreCombatMain);
        let forest = scenario.add_basic_land(P0, ManaColor::Green);
        let offering = scenario
            .add_spell_to_hand_from_oracle(P0, "Harmless Offering", false, HARMLESS_OFFERING)
            .with_mana_cost(ManaCost::zero())
            .id();
        let twincast = scenario
            .add_spell_to_hand_from_oracle(P0, "Twincast", true, TWINCAST)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut runner = scenario.build();
        runner
            .cast(offering)
            .target_player(P1)
            .target_objects(&[forest])
            .commit();

        let offering_stack_id = runner.state().stack.last().unwrap().id;
        runner
            .cast(twincast)
            .target_object(offering_stack_id)
            .commit();
        for _ in 0..8 {
            match runner.state().waiting_for.clone() {
                WaitingFor::CopyRetarget { .. } => break,
                WaitingFor::OptionalEffectChoice { .. } => {
                    runner
                        .act(GameAction::DecideOptionalEffect { accept: true })
                        .expect("accept Twincast retarget");
                    break;
                }
                WaitingFor::Priority { .. } => {
                    runner
                        .act(GameAction::PassPriority)
                        .expect("resolve Twincast");
                }
                other => panic!("unexpected waiting_for: {other:?}"),
            }
        }
        let mut state = runner.state().clone();
        if let WaitingFor::CopyRetarget { target_slots, .. } = &mut state.waiting_for {
            assert!(matches!(
                target_slots[0].current,
                Some(TargetRef::Player(P1))
            ));
            target_slots[0].legal_alternatives.clear();
        } else {
            panic!("expected CopyRetarget");
        }
        let restored = restore_via_wire_with_db(state);
        assert!(matches!(
            restored.state().waiting_for,
            WaitingFor::CopyRetarget {
                mode: Some(CopyChoiceMode::Retarget),
                ..
            }
        ));
    }

    // 5. Current mid-resolution OptionalEffectFrame whose P2 recipient was already
    //    pruned at resolution (resolving_stack_entry still has [Player(P2), Object(bear)]).
    {
        let mut scenario = GameScenario::new_n_player(3, 7);
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_creature_from_oracle(P0, "Iroh, Tea Master", 2, 2, IROH_TEA_MASTER);
        let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let mut runner = scenario.build();
        runner.advance_to_phase(Phase::BeginCombat);
        choose_target(&mut runner, Some(TargetRef::Player(P2)));
        choose_target(&mut runner, Some(TargetRef::Object(bear)));

        for _ in 0..16 {
            if matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { .. }
            ) {
                break;
            }
            runner
                .act(GameAction::PassPriority)
                .expect("advance to OptionalEffectChoice");
        }
        let mut state = runner.state().clone();
        assert!(matches!(
            state
                .resolving_stack_entry
                .as_ref()
                .unwrap()
                .ability()
                .unwrap()
                .targets
                .first(),
            Some(TargetRef::Player(p)) if *p == P2
        ));
        // Simulate CR 608.2b resolution-start pruning of P2 on the OptionalEffectFrame.
        let frame = state
            .resolution_stack
            .active_optional_effect_mut()
            .expect("OptionalEffectFrame");
        strip_legacy_give_control_recipient(&mut frame.ability);

        let restored = restore_via_wire_with_db(state);
        let restored_frame = restored
            .state()
            .resolution_stack
            .iter()
            .find_map(|f| match f {
                engine::types::resolution::ResolutionFrame::OptionalEffect(o) => Some(o),
                _ => None,
            })
            .expect("restored OptionalEffectFrame");
        assert_eq!(
            restored_frame.ability.targets,
            vec![TargetRef::Object(bear)],
            "pruned OptionalEffectFrame must remain untouched without re-inserting P1"
        );
    }
}
