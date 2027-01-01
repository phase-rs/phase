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

use std::collections::HashSet;
use std::io::Read;
use std::sync::{Arc, OnceLock};

use engine::database::CardDatabase;
use engine::game::ability_utils::{
    build_resolved_from_def, build_target_slots, chain_retarget_slots,
};
use engine::game::combat::AttackTarget;
use engine::game::effects::attach;
use engine::game::engine::EngineError;
use engine::game::filter::{matches_target_filter, FilterContext};
use engine::game::game_object::AttachTarget as AttachTo;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::printed_cards::{
    install_card_db, rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::static_abilities::object_has_static_other;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::game::zones::move_to_library_position;
use engine::types::ability::{
    give_control_recipient_slot_filter, AbilityKind, AdditionalCostOrigin, ContinuousModification,
    Effect, EffectKind, FilterProp, ResolvedAbility, TargetFilter, TargetRef, TypedFilter,
};
use engine::types::actions::{AlternativeCastDecision, CastChoice, GameAction};
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastPaymentMode, CopyChoiceMode, GameState, PayCostKind, PersistedGameState,
    PersistedRestoreError, PersistedRestoreFinalization, TargetSelectionSlot,
    TransientContinuousEffect, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::StaticMode;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

use crate::support::{battlefield_departures, shared_card_db};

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
const VISCERA_SEER: &str = "Sacrifice a creature: Scry 1. (Look at the top card of your library. You may put that card on the bottom.)";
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
        match &runner.state().waiting_for {
            WaitingFor::Priority { player: holder } if *holder == player => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes around the table");
            }
            other => panic!("unexpected prompt before {player:?} has priority: {other:?}"),
        }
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

/// CR 701.15b: the live goad designation, read through the engine's filter.
fn is_goaded(runner: &GameRunner, id: ObjectId) -> bool {
    matches_target_filter(
        runner.state(),
        id,
        &TargetFilter::Typed(TypedFilter::creature().properties(vec![FilterProp::Goaded])),
        &FilterContext::neutral(),
    )
}

/// Three players at P0's precombat main. P0 controls Jon Irenicus and Grizzly
/// Bears (no rules text). Returns the scenario, Jon and the bear.
fn jon_scenario() -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let jon = scenario
        .add_creature_from_oracle(P0, "Jon Irenicus, Shattered One", 3, 3, JON_IRENICUS)
        .id();
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    (scenario, jon, bear)
}

/// Reach P0's end step and target P2 and `creature` with Jon's trigger.
fn target_p2_and(runner: &mut GameRunner, creature: ObjectId) {
    advance_to_end_step_past_combat(runner);
    current_target_prompt(runner, "Jon recipient slot");
    choose_target(runner, Some(TargetRef::Player(P2)));
    current_target_prompt(runner, "Jon object run");
    choose_target(runner, Some(TargetRef::Object(creature)));
}

/// Resolve Jon's trigger, which must be on top of the stack, and everything
/// below it. Reach guard: the trigger resolves instead of being removed for
/// having only illegal targets.
#[track_caller]
fn resolve_jon_trigger(runner: &mut GameRunner, jon: ObjectId) {
    let top = runner
        .state()
        .stack
        .last()
        .expect("Jon's trigger is on the stack");
    assert_eq!(top.source_id, jon, "Jon's trigger is on top of the stack");
    let trigger = top.id;
    let (offered, events) = settle_with_optional_collecting(runner, true);
    assert!(!offered, "Jon's first ability asks for no optional choice");
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::StackResolved {
                object_id,
                outcome: StackResolutionOutcome::Resolved,
            } if *object_id == trigger
        )),
        "Jon's trigger resolves: {events:?}"
    );
}

/// `creature` got what the later sentences of Jon's first ability give "it":
/// two +1/+1 counters, tapped, goaded.
#[track_caller]
fn assert_jon_riders_on(runner: &GameRunner, creature: ObjectId) {
    assert_eq!(p1p1_count(runner, creature), 2, "two +1/+1 counters on it");
    assert!(runner.state().objects[&creature].tapped, "it is tapped");
    assert!(is_goaded(runner, creature), "it is goaded");
}

/// Jon stays untouched when a different creature or no creature is chosen.
#[track_caller]
fn assert_jon_untouched(runner: &GameRunner, jon: ObjectId) {
    let object = &runner.state().objects[&jon];
    let counters = object.counters(Reader::Outside);
    assert!(counters.is_empty(), "Jon has counters: {counters:?}");
    assert!(!object.tapped, "Jon is tapped");
    assert_eq!(object.controller, P0, "Jon changed controller");
    assert!(!is_goaded(runner, jon), "Jon is goaded");
}

/// The continuous effects stored with Jon as their source.
fn stored_by_jon(runner: &GameRunner, jon: ObjectId) -> Vec<&TransientContinuousEffect> {
    runner
        .state()
        .transient_continuous_effects
        .iter()
        .filter(|effect| effect.source_id == jon)
        .collect()
}

/// Pass priority to `expected`'s next precombat main, declaring no attackers
/// and no blockers on the way.
fn next_turn(runner: &mut GameRunner, expected: PlayerId) {
    for _ in 0..400 {
        let state = runner.state();
        if state.active_player == expected
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        match &state.waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("declare no attackers");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("declare no blockers");
            }
            other => panic!("unexpected prompt before {expected:?}'s turn: {other:?}"),
        }
    }
    panic!("{expected:?}'s turn never arrived");
}

/// Pass priority to the active player's declare-attackers prompt and return the
/// creatures it offers.
fn attack_prompt(runner: &mut GameRunner) -> Vec<ObjectId> {
    for _ in 0..50 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers {
                valid_attacker_ids, ..
            } => return valid_attacker_ids.clone(),
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt before the attack: {other:?}"),
        }
    }
    panic!("no declare-attackers prompt");
}

/// Try an attack declaration on a clone.
fn declare(runner: &GameRunner, attacks: &[(ObjectId, AttackTarget)]) -> Result<(), String> {
    GameRunner::from_state(runner.state().clone())
        .declare_attackers(attacks)
        .map(|_| ())
        .map_err(|error| format!("{error:?}"))
}

/// CR 701.15b: at the declare-attackers prompt, `creature`, which P0 goaded,
/// may neither stay home nor attack P0 while it can attack P1.
#[track_caller]
fn assert_goad_refuses_other_attacks(runner: &GameRunner, creature: ObjectId, label: &str) {
    for attacks in [vec![], vec![(creature, AttackTarget::Player(P0))]] {
        let refusal =
            declare(runner, &attacks).expect_err("a declaration that ignores the goad is refused");
        assert!(
            refusal.contains("attack requirement(s) but"),
            "{label}: {attacks:?}: {refusal}"
        );
    }
}

/// The creatures the sacrifice prompt of the cost being paid offers.
#[track_caller]
fn offered_sacrifices(runner: &GameRunner) -> HashSet<ObjectId> {
    match &runner.state().waiting_for {
        WaitingFor::PayCost {
            kind: PayCostKind::Sacrifice,
            choices,
            ..
        } => choices.iter().copied().collect(),
        other => panic!("expected a sacrifice prompt, found {other:?}"),
    }
}

/// The creatures Viscera Seer's cost offers to sacrifice, read on a clone.
fn seer_sacrifice_choices(runner: &GameRunner, seer: ObjectId) -> HashSet<ObjectId> {
    let mut probe = GameRunner::from_state(runner.state().clone());
    probe
        .act(GameAction::ActivateAbility {
            source_id: seer,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Viscera Seer activates");
    offered_sacrifices(&probe)
}

/// The creatures Village Rites' additional cost offers to sacrifice, read on a
/// clone.
fn rites_sacrifice_choices(runner: &GameRunner, rites: ObjectId) -> HashSet<ObjectId> {
    let mut probe = GameRunner::from_state(runner.state().clone());
    let card_id = runner.state().objects[&rites].card_id;
    probe
        .act(GameAction::CastSpell {
            object_id: rites,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Village Rites is announced");
    offered_sacrifices(&probe)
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
    let allies = tokens_named(&runner, "Ally Token");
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
        tokens_named(&runner, "Ally Token").is_empty(),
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
/// With no creature chosen, the riders name nothing (CR 115.6), so neither the
/// bear nor Jon is marked.
#[test]
fn jon_up_to_one_recipient_required_objects_optional() {
    let (scenario, jon, bear) = jon_scenario();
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
    resolve_jon_trigger(&mut runner, jon);

    // No handoff, and no rider: Jon and the bear are as they were.
    let stored = stored_by_jon(&runner, jon);
    assert!(stored.is_empty(), "nothing to act on: {stored:?}");
    assert_jon_untouched(&runner, jon);
    assert_eq!(runner.state().objects[&bear].controller, P0);
    assert_eq!(p1p1_count(&runner, bear), 0);
    assert!(!runner.state().objects[&bear].tapped);
    assert!(!is_goaded(&runner, bear));
    assert_priority_and_empty_stack(&runner, "R10-zero");
}

/// VM R10 (1-object sibling): the same trigger with a chosen creature hands it
/// to P2 (P0 still owns it), and every rider lands on the bear, not on Jon
/// (CR 608.2c).
#[test]
fn jon_up_to_one_success_hands_over_with_counters() {
    let (scenario, jon, bear) = jon_scenario();
    let mut runner = scenario.build();
    target_p2_and(&mut runner, bear);
    resolve_jon_trigger(&mut runner, jon);

    assert_eq!(runner.state().objects[&bear].controller, P2);
    assert_eq!(runner.state().objects[&bear].owner, P0);
    assert_jon_riders_on(&runner, bear);
    let stored = stored_by_jon(&runner, jon);
    let recipients = |is_rider: fn(&ContinuousModification) -> bool| -> Vec<&TargetFilter> {
        stored
            .iter()
            .filter(|effect| effect.modifications.iter().any(is_rider))
            .map(|effect| &effect.affected)
            .collect()
    };
    let the_bear = TargetFilter::SpecificObject { id: bear };
    assert_eq!(
        recipients(|modification| matches!(
            modification,
            ContinuousModification::AddStaticMode {
                mode: StaticMode::Goaded
            }
        )),
        [&the_bear],
        "the goad"
    );
    assert_eq!(
        recipients(|modification| matches!(
            modification,
            ContinuousModification::GrantStaticAbility { definition }
                if matches!(&definition.mode, StaticMode::Other(name) if name == "CantBeSacrificed")
        )),
        [&the_bear],
        "the quoted ability"
    );
    assert_jon_untouched(&runner, jon);
    assert_priority_and_empty_stack(&runner, "R10-one");
}

/// CR 611.2a: Jon's goad lasts "for the rest of the game", and the quoted
/// ability it grants states no end. Both still hold on P2's second turn: past
/// P0's next turn, where a goad with no stated duration ends (CR 701.15a), and
/// with Jon back in P0's hand.
#[test]
fn jon_goad_and_sacrifice_ban_outlast_jon() {
    let (mut scenario, jon, bear) = jon_scenario();
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Forest"; 10]);
    }
    let seer = scenario
        .add_creature_from_oracle(P2, "Viscera Seer", 1, 1, VISCERA_SEER)
        .id();
    let spare = scenario.add_creature(P2, "Grizzly Bears", 2, 2).id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    target_p2_and(&mut runner, bear);
    resolve_jon_trigger(&mut runner, jon);
    assert_eq!(runner.state().objects[&bear].controller, P2);
    runner.cast(unsummon).target_object(jon).resolve();

    for round in 1..=2 {
        next_turn(&mut runner, P2);
        assert_eq!(runner.state().objects[&jon].zone, Zone::Hand);
        assert_eq!(
            seer_sacrifice_choices(&runner, seer),
            HashSet::from([seer, spare]),
            "round {round}: P2 may sacrifice its other creatures, not the bear {bear:?}"
        );

        // CR 701.15b: the bear must attack, and not P0 while it can attack P1.
        let attackers = attack_prompt(&mut runner);
        assert!(
            attackers.contains(&bear),
            "round {round}: the bear may attack: {attackers:?}"
        );
        assert_goad_refuses_other_attacks(&runner, bear, &format!("round {round}"));
        runner
            .declare_attackers(&[(bear, AttackTarget::Player(P1))])
            .expect("the goaded bear attacks P1");

        next_turn(&mut runner, P0);
        assert!(
            is_goaded(&runner, bear),
            "round {round}: still goaded on P0's turn"
        );
    }
}

/// Pass priority until the active player is asked to declare blockers.
fn pass_priority_until_blockers(runner: &mut GameRunner) {
    for _ in 0..20 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::DeclareBlockers { .. } => return,
            other => panic!("expected priority or blockers, found {other:?}"),
        }
    }
    panic!("declare-blockers never arrived");
}

/// CR 603.2 + CR 121.1: Jon's second ability fires when a creature P0 owns
/// but doesn't control attacks, and P0 draws a card. A creature P0 owns and
/// controls, and a creature P0 doesn't own, attack with no draw.
#[test]
fn jons_draw_fires_only_for_owned_uncontrolled_attackers() {
    let (mut scenario, jon, bear) = jon_scenario();
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Forest"; 10]);
    }
    let p1_bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let p0_spare = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    target_p2_and(&mut runner, bear);
    resolve_jon_trigger(&mut runner, jon);
    assert_eq!(runner.state().objects[&bear].controller, P2);

    // The donated bear attacks P1: Jon's trigger fires and P0 draws a card.
    next_turn(&mut runner, P2);
    let hand_before = runner.state().players[0].hand.len();
    let attackers = attack_prompt(&mut runner);
    assert!(
        attackers.contains(&bear),
        "the donated bear may attack: {attackers:?}"
    );
    runner
        .declare_attackers(&[(bear, AttackTarget::Player(P1))])
        .expect("the donated bear attacks P1");
    let top = runner
        .state()
        .stack
        .last()
        .expect("a trigger is on the stack");
    assert_eq!(top.source_id, jon, "Jon's draw trigger is on the stack");
    pass_priority_until_blockers(&mut runner);
    assert_eq!(
        runner.state().players[0].hand.len(),
        hand_before + 1,
        "P0 draws for the donated bear's attack"
    );
    runner.declare_blockers(&[]).expect("no blockers");

    // P0 attacks with its own spare: owned and controlled, so no draw.
    // (Jon stays home untapped so P0 can still block later.)
    next_turn(&mut runner, P0);
    let hand_before = runner.state().players[0].hand.len();
    let attackers = attack_prompt(&mut runner);
    assert!(
        attackers.contains(&p0_spare),
        "P0's spare may attack: {attackers:?}"
    );
    runner
        .declare_attackers(&[(p0_spare, AttackTarget::Player(P1))])
        .expect("P0's spare attacks P1");
    assert!(
        runner.state().stack.is_empty(),
        "no trigger for P0's own attack: {:?}",
        runner.state().stack
    );
    pass_priority_until_blockers(&mut runner);
    assert_eq!(
        runner.state().players[0].hand.len(),
        hand_before,
        "no draw when P0 attacks with a creature it owns and controls"
    );
    runner.declare_blockers(&[]).expect("no blockers");

    // P0's end step: Jon triggers again; reach it past damage and
    // postcombat priority, then give it no creature.
    for _ in 0..60 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => break,
            other => panic!("expected priority or Jon's targets, found {other:?}"),
        }
    }
    current_target_prompt(&runner, "Jon recipient slot again");
    choose_target(&mut runner, Some(TargetRef::Player(P1)));
    current_target_prompt(&runner, "Jon object run again");
    choose_target(&mut runner, None);
    resolve_jon_trigger(&mut runner, jon);

    // P1 attacks with its own bear: not owned by P0, so no draw.
    next_turn(&mut runner, P1);
    let hand_before = runner.state().players[0].hand.len();
    let attackers = attack_prompt(&mut runner);
    assert!(
        attackers.contains(&p1_bear),
        "P1's bear may attack: {attackers:?}"
    );
    runner
        .declare_attackers(&[(p1_bear, AttackTarget::Player(P0))])
        .expect("P1's bear attacks P0");
    assert!(
        runner.state().stack.is_empty(),
        "no trigger for another player's own attack: {:?}",
        runner.state().stack
    );
    pass_priority_until_blockers(&mut runner);
    assert_eq!(
        runner.state().players[0].hand.len(),
        hand_before,
        "no draw when the attacker isn't owned by P0"
    );
    runner.declare_blockers(&[]).expect("no blockers");
    next_turn(&mut runner, P2);
    assert_priority_and_empty_stack(&runner, "draw trigger");
}

/// Pass the holding team until DeclareAttackers and return the creatures it
/// offers. The shared-team variant of [`attack_prompt`]: a lone holder pass
/// never advances a shared-team window, so the whole holding team passes.
fn team_attack_prompt(runner: &mut GameRunner) -> Vec<ObjectId> {
    for _ in 0..50 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers {
                valid_attacker_ids, ..
            } => return valid_attacker_ids.clone(),
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("the holding team passes");
            }
            other => panic!("unexpected prompt before the attack: {other:?}"),
        }
    }
    panic!("no declare-attackers prompt");
}

/// Advance through the opposing team's turn and back to our team's next
/// PreCombatMain in 2HG, declaring nothing. Jon's end-step trigger is answered
/// with a recipient but no creature, so nothing changes hands on the way.
fn team_next_main(runner: &mut GameRunner, jon: ObjectId, turn_before: u32) {
    let mut answered_jon = false;
    for _ in 0..600 {
        let state = runner.state();
        if state.turn_number > turn_before
            && state.phase == Phase::PreCombatMain
            && matches!(state.active_player, P0 | P1)
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("the holding team passes");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("declare no attackers");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("declare no blockers");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::ChooseDrawStepOrder { player, .. } => {
                // CR 121.2d + CR 805.6a: the shared team's draw steps are
                // ordered; take the leading seat first.
                runner
                    .act(GameAction::ChooseDrawStepPlayer { player: *player })
                    .expect("choose the draw-step order");
            }
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                assert!(!answered_jon, "Jon prompts only once on the way");
                current_target_prompt(runner, "Jon recipient slot on the way");
                choose_target(&mut *runner, Some(TargetRef::Player(P2)));
                current_target_prompt(runner, "Jon object run on the way");
                choose_target(&mut *runner, None);
                resolve_jon_trigger(&mut *runner, jon);
                answered_jon = true;
            }
            other => panic!("unexpected prompt on the way: {other:?}"),
        }
    }
    panic!("never reached our next main phase");
}

/// CR 108.3 + CR 102.2 + CR 102.3 + CR 805.10: in a team game, a creature P0
/// owns but its teammate controls still satisfies "a creature you own but
/// don't control". P0 Donates the bear to teammate P1; on the shared team
/// turn the bear attacks P2 and Jon's second ability fires, so P0 draws. Jon
/// attacks too and draws nothing for it. The `Opponent`-scoped encoding
/// reddens this row (the team-aware opponent relation rejects teammates).
#[test]
fn jons_draw_fires_for_teammate_controlled_attacker() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 7791);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2, PlayerId(3)] {
        scenario.with_library_top(player, &["Forest"; 10]);
    }
    let jon = scenario
        .add_creature_from_oracle(P0, "Jon Irenicus, Shattered One", 3, 3, JON_IRENICUS)
        .id();
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let donate = scenario
        .add_spell_to_hand_from_oracle(P0, "Donate", false, DONATE)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();

    // P0 hands the bear to teammate P1.
    runner
        .cast(donate)
        .target_player(P1)
        .target_objects(&[bear])
        .commit();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&bear].controller,
        P1,
        "teammate P1 controls the donated bear"
    );

    // The handoff was this turn, so the bear is summoning-sick for P1 (CR
    // 302.6). Play through the opposing team's turn and back to our next
    // main phase; Jon's end-step trigger is answered with no handoff.
    let turn_before = runner.state().turn_number;
    team_next_main(&mut runner, jon, turn_before);

    // The bear attacks an opposing player on the shared team turn: Jon draws.
    // Jon attacks too, and draws nothing for it — Jon controls Jon.
    let hand_before = runner.state().players[0].hand.len();
    let attackers = team_attack_prompt(&mut runner);
    assert!(
        attackers.contains(&bear) && attackers.contains(&jon),
        "both creatures may attack: {attackers:?}"
    );
    runner
        .declare_attackers(&[
            (bear, AttackTarget::Player(P2)),
            (jon, AttackTarget::Player(P2)),
        ])
        .expect("the team attacks P2");
    // The shared team turn gives each seat a declaration window: the first
    // window declares the attack, the rest confirm with nothing further.
    for _ in 0..8 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("the team confirms");
            }
            _ => break,
        }
    }
    let top = runner
        .state()
        .stack
        .last()
        .expect("a trigger is on the stack");
    assert_eq!(top.source_id, jon, "Jon's draw trigger is on the stack");

    // Resolve the draw and play through combat into our end step. A blockers
    // window appears only when a defender could block; P2/P3 control no
    // creatures, so combat runs straight to damage. Jon's end-step trigger
    // is answered with no handoff, like on the way here.
    let mut answered_end_step = false;
    for _ in 0..120 {
        if runner.state().phase == Phase::End
            && runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("the holding team passes");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blockers");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::ChooseDrawStepOrder { player, .. } => {
                runner
                    .act(GameAction::ChooseDrawStepPlayer { player: *player })
                    .expect("choose the draw-step order");
            }
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                assert!(!answered_end_step, "Jon prompts only once at our end step");
                current_target_prompt(&runner, "Jon recipient slot at our end step");
                choose_target(&mut runner, Some(TargetRef::Player(P2)));
                current_target_prompt(&runner, "Jon object slot at our end step");
                choose_target(&mut runner, None);
                resolve_jon_trigger(&mut runner, jon);
                answered_end_step = true;
            }
            other => panic!("unexpected prompt after the attack: {other:?}"),
        }
    }
    assert!(answered_end_step, "our end step arrived with Jon's trigger");
    assert_eq!(
        runner.state().players[0].hand.len(),
        hand_before + 1,
        "P0 draws for the teammate-controlled bear's attack"
    );
    assert_priority_and_empty_stack(&runner, "team draw trigger");
}

/// CR 113.10 + CR 613.1f + CR 613.7: Jon's creature "gains" the ability that it
/// can't be sacrificed, so P2's later Dress Down ("Creatures lose all
/// abilities.") removes it, and P2 may sacrifice the bear to Village Rites. The
/// goad is not an ability (CR 701.15b), so the bear stays goaded.
#[test]
fn dress_down_lets_p2_sacrifice_the_creature_jon_gave_away() {
    let db = shared_card_db().expect("fixture database");
    let (mut scenario, jon, bear) = jon_scenario();
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Forest"; 10]);
    }
    let spare = scenario.add_creature(P2, "Grizzly Bears", 2, 2).id();
    for color in [ManaColor::Blue, ManaColor::Black] {
        scenario.add_basic_land(P2, color);
        scenario.add_basic_land(P2, color);
    }
    let dress_down = scenario.add_real_card(P2, "Dress Down", Zone::Hand, db);
    let rites = scenario.add_real_card(P2, "Village Rites", Zone::Hand, db);
    let mut runner = scenario.build();
    target_p2_and(&mut runner, bear);
    resolve_jon_trigger(&mut runner, jon);
    assert_eq!(runner.state().objects[&bear].controller, P2);
    next_turn(&mut runner, P2);
    assert_eq!(
        rites_sacrifice_choices(&runner, rites),
        HashSet::from([spare]),
        "the bear {bear:?} has the ability that it can't be sacrificed"
    );

    let dress_down_cast = runner.cast(dress_down).resolve();
    dress_down_cast.assert_zone(&[dress_down], Zone::Battlefield);
    dress_down_cast.assert_hand_drawn(P2, 1);
    assert_priority_and_empty_stack(&runner, "Dress Down");
    assert_eq!(
        rites_sacrifice_choices(&runner, rites),
        HashSet::from([spare, bear]),
        "the bear {bear:?} lost its abilities"
    );

    // CR 701.15b: the bear must still attack, and not P0 while it can attack P1.
    assert!(is_goaded(&runner, bear));
    let mut combat = GameRunner::from_state(runner.state().clone());
    let attackers = attack_prompt(&mut combat);
    assert!(
        attackers.contains(&bear),
        "the bear may attack: {attackers:?}"
    );
    assert_goad_refuses_other_attacks(&combat, bear, "with Dress Down");
    declare(&combat, &[(bear, AttackTarget::Player(P1))]).expect("the goaded bear attacks P1");

    let rites_cast = runner.cast(rites).sacrifice_with(&[bear]).resolve();
    rites_cast.assert_hand_drawn(P2, 2);
    assert!(
        runner.state().players[0].graveyard.contains(&bear),
        "the bear is in the graveyard of its owner P0"
    );
    assert_priority_and_empty_stack(&runner, "Village Rites");
}

/// P2's first turn with the bear Jon gave away, which can't be sacrificed. P2 has
/// eight Islands and whatever `setup` adds.
fn p2_turn_with_jons_bear<T>(
    setup: impl FnOnce(&mut GameScenario) -> T,
) -> (GameRunner, ObjectId, T) {
    let (mut scenario, jon, bear) = jon_scenario();
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Forest"; 10]);
    }
    for _ in 0..8 {
        scenario.add_basic_land(P2, ManaColor::Blue);
    }
    let added = setup(&mut scenario);
    let mut runner = scenario.build();
    target_p2_and(&mut runner, bear);
    resolve_jon_trigger(&mut runner, jon);
    next_turn(&mut runner, P2);
    assert_eq!(runner.state().objects[&bear].controller, P2);
    assert!(
        object_has_static_other(runner.state(), bear, "CantBeSacrificed"),
        "the bear can't be sacrificed"
    );
    (runner, bear, added)
}

/// The active player casts Sludge Monster and puts its slime counter on the bear.
/// "Non-Horror creatures with slime counters on them lose all abilities and have
/// base power and toughness 2/2."
fn slime_the_bear(runner: &mut GameRunner, sludge: ObjectId, bear: ObjectId) {
    runner.cast(sludge).commit();
    runner.resolve_top();
    choose_target(runner, Some(TargetRef::Object(bear)));
    pass_until_stack_empty(runner);
    let counters = runner.state().objects[&bear].counters(Reader::Outside);
    assert_eq!(
        counters.get(&CounterType::Generic("slime".to_string())),
        Some(&1)
    );
}

/// P2 answers one sacrifice prompt after the other, naming the permanents of each in
/// that order. They end in their owners' graveyards, or in exile when P1 has Rest in
/// Peace and Leyline of the Void. Then each of them waits for P2 to choose which of
/// the two exiles it (CR 616.1).
#[track_caller]
fn sacrifice_as_one_payment(runner: &mut GameRunner, prompts: &[&[ObjectId]], exiled: bool) {
    for named in prompts {
        runner
            .act(GameAction::SelectCards {
                cards: named.to_vec(),
            })
            .expect("the selection pays the cost");
    }
    let payment = prompts.concat();
    let (zone, choices) = if exiled {
        (Zone::Exile, payment.len())
    } else {
        (Zone::Graveyard, 0)
    };
    for _ in 0..choices {
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { player: P2, .. }
            ),
            "expected a replacement choice, found {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .expect("the payment goes on after the choice");
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected Priority after the payment, found {:?}",
        runner.state().waiting_for
    );
    for id in payment {
        assert_eq!(runner.state().objects[&id].zone, zone, "{id:?} is paid");
    }
}

/// CR 601.2h: a cost is paid in full or not at all, so the ten sacrifices are legal
/// when they were legal before the first one. P2 pays Bolas's Citadel ("{T},
/// Sacrifice ten nonland permanents: Each opponent loses 10 life.") and names Dress
/// Down, which took the bear's ability away, before the bear.
#[test]
fn citadel_is_paid_with_dress_down_named_before_the_bear() {
    let db = shared_card_db().expect("fixture database");
    for exilers in [&[][..], &["Rest in Peace", "Leyline of the Void"][..]] {
        let (mut runner, bear, (citadel, dress_down, others)) =
            p2_turn_with_jons_bear(|scenario| {
                for name in exilers {
                    scenario.add_real_card(P1, name, Zone::Battlefield, db);
                }
                let others: Vec<ObjectId> = (0..8)
                    .map(|_| scenario.add_creature(P2, "Grizzly Bears", 2, 2).id())
                    .collect();
                (
                    scenario.add_real_card(P2, "Bolas's Citadel", Zone::Battlefield, db),
                    scenario.add_real_card(P2, "Dress Down", Zone::Hand, db),
                    others,
                )
            });
        runner
            .cast(dress_down)
            .resolve()
            .assert_zone(&[dress_down], Zone::Battlefield);
        let life_before = [runner.life(P0), runner.life(P1)];
        runner
            .act(GameAction::ActivateAbility {
                source_id: citadel,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("Bolas's Citadel activates");
        let payment = [vec![dress_down, bear], others].concat();
        sacrifice_as_one_payment(&mut runner, &[&payment], !exilers.is_empty());
        pass_until_stack_empty(&mut runner);
        assert_priority_and_empty_stack(&runner, "Bolas's Citadel");
        assert_eq!(
            [runner.life(P0), runner.life(P1)],
            life_before.map(|life| life - 10),
            "each opponent loses 10 life"
        );
    }
}

/// CR 601.2h: a spell's costs are paid in any order, and "Unpayable costs can't be
/// paid." P2 casts Village Rites ("As an additional cost to cast this spell, sacrifice
/// a creature.") with casualty from Anhelo, the Painter ("The first instant or sorcery
/// spell you cast each turn has casualty 2."). The game asks for casualty first, and P2
/// names Sludge Monster, which took the bear's ability away. The bear can be sacrificed
/// only while Sludge Monster is on the battlefield, so the bear leaves first.
#[test]
fn village_rites_is_paid_with_sludge_monster_named_before_the_bear() {
    let db = shared_card_db().expect("fixture database");
    // What P1 and P2 control, and how many of the two creatures wait for P2 to choose
    // which enchantment exiles them (CR 616.1). "If a card would be put into an
    // opponent's graveyard from anywhere, exile it instead." covers the bear, which P0
    // owns, when Leyline of the Void is P2's.
    for (p1_controls, p2_controls, choices) in [
        (&[][..], &[][..], 0),
        (&["Rest in Peace", "Leyline of the Void"][..], &[][..], 2),
        (&["Rest in Peace"][..], &["Leyline of the Void"][..], 1),
    ] {
        let (mut runner, bear, (sludge, rites)) = p2_turn_with_jons_bear(|scenario| {
            for name in p1_controls {
                scenario.add_real_card(P1, name, Zone::Battlefield, db);
            }
            for name in p2_controls {
                scenario.add_real_card(P2, name, Zone::Battlefield, db);
            }
            scenario.add_real_card(P2, "Anhelo, the Painter", Zone::Battlefield, db);
            scenario.add_basic_land(P2, ManaColor::Black);
            (
                scenario.add_real_card(P2, "Sludge Monster", Zone::Hand, db),
                scenario.add_real_card(P2, "Village Rites", Zone::Hand, db),
            )
        });
        slime_the_bear(&mut runner, sludge, bear);
        let card_id = runner.state().objects[&rites].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: rites,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("Village Rites is announced");
        runner
            .act(GameAction::DecideOptionalCost { index: 0 })
            .expect("P2 pays casualty");
        let mut events = Vec::new();
        for named in [sludge, bear] {
            let result = runner
                .act(GameAction::SelectCards { cards: vec![named] })
                .expect("the creature pays the cost");
            events.extend(result.events);
        }
        for _ in 0..choices {
            assert!(
                matches!(
                    runner.state().waiting_for,
                    WaitingFor::ReplacementChoice { player: P2, .. }
                ),
                "expected a replacement choice, found {:?}",
                runner.state().waiting_for
            );
            assert_eq!(
                runner.state().objects[&sludge].zone,
                Zone::Battlefield,
                "Sludge Monster stays until the bear has left"
            );
            let result = runner
                .act(GameAction::ChooseReplacement { index: 0 })
                .expect("the payment goes on after the choice");
            events.extend(result.events);
        }
        assert_eq!(
            battlefield_departures(&events),
            [bear, sludge],
            "{p1_controls:?}"
        );

        // The bear paid for Village Rites itself, so Sludge Monster paid casualty.
        let stack = &runner.state().stack;
        assert_eq!(
            stack.len(),
            2,
            "Village Rites and the casualty trigger that copies it"
        );
        let spell = stack.front().expect("Village Rites is on the stack");
        assert_eq!(spell.id, rites);
        let paid = spell
            .ability()
            .and_then(|ability| ability.cost_paid_object.as_ref())
            .expect("Village Rites knows what was sacrificed for it");
        assert_eq!(
            (paid.object_id, paid.cost_origin),
            (bear, AdditionalCostOrigin::Printed)
        );
    }
}

/// CR 601.2h + CR 734.1: P2 casts Village Rites, naming Hill Giant for casualty and then the bear,
/// which can be sacrificed only because P1's Sludge Monster took its ability away. While P2 chooses
/// which enchantment exiles one of the two (CR 616.1), P1 concedes, and Sludge Monster leaves the
/// game. Or P0 concedes, and the bear leaves, which P0 owns. "Unpayable costs can't be paid", so
/// the cast is reversed with what was already paid for it, and only the concession stays: Super
/// Shredder ("Whenever another permanent leaves the battlefield, put a +1/+1 counter on Super
/// Shredder.") triggers for the permanents that left with the player, and not for Hill Giant.
/// P2 "retains" priority, also during P1's turn (CR 734.2).
#[test]
fn village_rites_is_reversed_when_a_concession_makes_the_bear_unpayable() {
    let db = shared_card_db().expect("fixture database");
    let [rest, leyline, omniscience] = ["Rest in Peace", "Leyline of the Void", "Omniscience"];
    // Whose turn it is, what each player controls, who concedes, where Hill Giant is when they do,
    // and whether P2 still chooses what exiles a creature: after the concession, and in the second
    // cast.
    for (turn, controls, leaver, giant_zone, asked) in [
        // P2 chooses for Hill Giant, and the payment goes on with that answer.
        (
            P2,
            [&[rest, leyline][..], &[], &[]],
            P1,
            Zone::Battlefield,
            [true, true],
        ),
        (
            P1,
            [&[], &[rest, leyline], &[]],
            P0,
            Zone::Battlefield,
            [true, true],
        ),
        // The concession leaves nothing to choose, so the payment goes on with it.
        (
            P2,
            [&[leyline], &[rest], &[]],
            P1,
            Zone::Battlefield,
            [false, false],
        ),
        (
            P2,
            [&[rest, leyline], &[], &[]],
            P0,
            Zone::Battlefield,
            [false, false],
        ),
        (
            P1,
            [&[leyline], &[rest], &[]],
            P0,
            Zone::Battlefield,
            [false, false],
        ),
        // P2's own Leyline of the Void applies only to the bear, so Hill Giant has left.
        (
            P2,
            [&[rest], &[], &[leyline]],
            P1,
            Zone::Exile,
            [true, false],
        ),
        // "You may cast spells from your hand without paying their mana costs."
        (
            P2,
            [&[rest, leyline], &[], &[omniscience]],
            P1,
            Zone::Battlefield,
            [true, true],
        ),
        (
            P2,
            [&[rest], &[], &[leyline, omniscience]],
            P1,
            Zone::Exile,
            [true, false],
        ),
    ] {
        let (mut scenario, jon, bear) = jon_scenario();
        for (player, names) in [P0, P1, P2].into_iter().zip(controls) {
            scenario.with_library_top(player, &["Forest"; 10]);
            for name in names {
                scenario.add_real_card(player, name, Zone::Battlefield, db);
            }
        }
        for _ in 0..5 {
            scenario.add_basic_land(P1, ManaColor::Blue);
        }
        let sludge = scenario.add_real_card(P1, "Sludge Monster", Zone::Hand, db);
        // Without mana, P2 can only cast Village Rites for free.
        let swamp = (!controls[2].contains(&omniscience))
            .then(|| scenario.add_basic_land(P2, ManaColor::Black));
        scenario.add_real_card(P2, "Anhelo, the Painter", Zone::Battlefield, db);
        let giant = scenario.add_real_card(P2, "Hill Giant", Zone::Battlefield, db);
        let shredder = scenario.add_real_card(P2, "Super Shredder", Zone::Battlefield, db);
        let rites = scenario.add_real_card(P2, "Village Rites", Zone::Hand, db);
        let mut runner = scenario.build();
        target_p2_and(&mut runner, bear);
        resolve_jon_trigger(&mut runner, jon);
        next_turn(&mut runner, P1);
        slime_the_bear(&mut runner, sludge, bear);
        next_turn(&mut runner, turn);
        pass_until_priority(&mut runner, P2);

        let card_id = runner.state().objects[&rites].card_id;
        let cast = GameAction::CastSpell {
            object_id: rites,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        };
        for action in [
            cast.clone(),
            GameAction::DecideOptionalCost { index: 0 },
            GameAction::SelectCards { cards: vec![giant] },
            GameAction::SelectCards { cards: vec![bear] },
        ] {
            runner.act(action).expect("P2 casts Village Rites");
        }
        let chooses = |runner: &GameRunner| {
            let waiting_for = &runner.state().waiting_for;
            matches!(
                waiting_for,
                WaitingFor::ReplacementChoice { player: P2, .. }
            )
        };
        assert!(chooses(&runner), "{:?}", runner.state().waiting_for);
        assert_eq!(runner.state().objects[&giant].zone, giant_zone);
        let state = runner.state();
        let leaving = state
            .battlefield
            .iter()
            .filter(|id| state.objects[*id].owner == leaver)
            .count();

        runner
            .act(GameAction::Concede { player_id: leaver })
            .expect("a player can concede at any time");
        assert_eq!(chooses(&runner), asked[0], "{controls:?}, {leaver:?}");
        if asked[0] {
            runner
                .act(GameAction::ChooseReplacement { index: 0 })
                .expect("the choice is still P2's");
        }
        let state = runner.state();
        for (id, stays) in [(bear, leaver != P0), (giant, true)] {
            let object = state.objects.get(&id);
            let on_battlefield = object
                .is_some_and(|object| object.zone == Zone::Battlefield && object.controller == P2);
            assert_eq!(on_battlefield, stays, "{controls:?}, {leaver:?}");
        }
        assert_eq!(state.objects[&rites].zone, Zone::Hand);
        assert!(swamp.is_none_or(|swamp| !state.objects[&swamp].tapped));
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player: P2 }),
            "{:?}",
            state.waiting_for
        );
        let triggers: Vec<_> = state.stack.iter().map(|entry| entry.source_id).collect();
        assert_eq!(triggers, vec![shredder; leaving], "{controls:?}");

        // Nothing of the reversed cast is left: Village Rites is again the first spell that P2
        // casts this turn, and P2 pays for it with Hill Giant alone.
        pass_until_stack_empty(&mut runner);
        pass_until_priority(&mut runner, P2);
        let library = runner.state().players[2].library.len();
        for action in [
            cast,
            GameAction::DecideOptionalCost { index: 1 },
            GameAction::SelectCards { cards: vec![giant] },
        ] {
            runner.act(action).expect("P2 casts Village Rites again");
        }
        assert_eq!(chooses(&runner), asked[1], "{controls:?}, {leaver:?}");
        if asked[1] {
            runner
                .act(GameAction::ChooseReplacement { index: 0 })
                .expect("P2 chooses what exiles Hill Giant");
        }
        pass_until_stack_empty(&mut runner);
        assert_ne!(runner.state().objects[&giant].zone, Zone::Battlefield);
        assert_eq!(runner.state().players[2].library.len(), library - 2);
    }
}

/// Passes priority until a resolving spell or ability offers P2 a card to cast.
#[track_caller]
fn pass_until_p2_is_offered_a_cast(runner: &mut GameRunner) {
    for _ in 0..12 {
        match &runner.state().waiting_for {
            WaitingFor::CastOffer { player: P2, .. } => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes");
            }
            other => panic!("expected an offer to P2, found {other:?}"),
        }
    }
    panic!("P2 is offered nothing: {:?}", runner.state().waiting_for);
}

/// CR 608.2g + CR 734.1: P2 casts Village Rites while Bloodbraid Elf's cascade or Geological
/// Appraiser's discover resolves. Both check its mana value before P2 pays for it. P0 concedes
/// while P2 chooses what exiles Hill Giant, and the bear leaves, which P0 owns. The cast is
/// reversed, and the ability goes on with a card that wasn't cast: cascade puts it on the bottom
/// of the library (CR 702.85a), and discover into P2's hand (CR 701.57a). That completes the
/// discover, so Curator of Sun's Creation triggers ("Whenever you discover, discover again for
/// the same value. This ability triggers only once each turn.", CR 701.57b).
#[test]
fn village_rites_cast_while_an_ability_resolves_is_reversed_when_the_bear_leaves() {
    let db = shared_card_db().expect("fixture database");
    let choice = CastChoice::Cast;
    for (name, offered, not_cast) in [
        (
            "Bloodbraid Elf",
            GameAction::CascadeChoice { choice },
            Zone::Library,
        ),
        (
            "Geological Appraiser",
            GameAction::DiscoverChoice { choice },
            Zone::Hand,
        ),
    ] {
        let (mut runner, bear, (giant, curator, sludge, source, rites)) =
            p2_turn_with_jons_bear(|scenario| {
                for exiler in ["Rest in Peace", "Leyline of the Void"] {
                    scenario.add_real_card(P1, exiler, Zone::Battlefield, db);
                }
                for color in [ManaColor::Red, ManaColor::Red, ManaColor::Green] {
                    scenario.add_basic_land(P2, color);
                }
                scenario.add_real_card(P2, "Anhelo, the Painter", Zone::Battlefield, db);
                (
                    scenario.add_real_card(P2, "Hill Giant", Zone::Battlefield, db),
                    scenario.add_real_card(P2, "Curator of Sun's Creation", Zone::Battlefield, db),
                    scenario.add_real_card(P2, "Sludge Monster", Zone::Hand, db),
                    scenario.add_real_card(P2, name, Zone::Hand, db),
                    scenario.add_real_card(P2, "Village Rites", Zone::Library, db),
                )
            });
        slime_the_bear(&mut runner, sludge, bear);
        move_to_library_position(runner.state_mut(), rites, true, &mut Vec::new());
        runner.cast(source).commit();
        pass_until_p2_is_offered_a_cast(&mut runner);
        for action in [
            offered,
            GameAction::DecideOptionalCost { index: 0 },
            GameAction::SelectCards { cards: vec![giant] },
            GameAction::SelectCards { cards: vec![bear] },
            GameAction::Concede { player_id: P0 },
            GameAction::ChooseReplacement { index: 0 },
        ] {
            runner.act(action).expect("P2 pays, and P0 concedes");
        }

        let zone = |runner: &GameRunner, id| runner.state().objects[&id].zone;
        assert_eq!(zone(&runner, giant), Zone::Battlefield, "{name}");
        assert_eq!(zone(&runner, rites), not_cast, "{name}");
        let state = runner.state();
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player: P2 }),
            "{name}: {:?}",
            state.waiting_for
        );
        // Bloodbraid Elf itself still has to resolve. Geological Appraiser has entered.
        let left = if not_cast == Zone::Hand {
            curator
        } else {
            source
        };
        let stack: Vec<_> = state.stack.iter().map(|entry| entry.source_id).collect();
        assert_eq!(stack, [left], "{name}");
        runner.resolve_top();
        assert_eq!(zone(&runner, source), Zone::Battlefield, "{name}");
    }
}

/// P2 casts Hit the Mother Lode ("Discover 10. If the discovered card's mana value is less than 10,
/// create a number of tapped Treasure tokens equal to the difference."), accepts Plumb the Forbidden
/// while it resolves, and chooses to sacrifice creatures for it. P2 controls Hill Giant, the bear,
/// which can be sacrificed, and `observers`. P1 controls Rest in Peace, and `leyline` Leyline of the
/// Void. Returns the two creatures, the observers, Hit the Mother Lode and Plumb the Forbidden.
fn hit_the_mother_lode_offers_plumb_the_forbidden<const N: usize>(
    leyline: PlayerId,
    observers: [&str; N],
) -> (GameRunner, [ObjectId; 2], [ObjectId; N], [ObjectId; 2]) {
    let db = shared_card_db().expect("fixture database");
    let (mut runner, bear, (giant, observers, sludge, lode, plumb)) =
        p2_turn_with_jons_bear(|scenario| {
            scenario.add_real_card(P1, "Rest in Peace", Zone::Battlefield, db);
            scenario.add_real_card(leyline, "Leyline of the Void", Zone::Battlefield, db);
            for _ in 0..7 {
                scenario.add_basic_land(P2, ManaColor::Red);
            }
            (
                scenario.add_real_card(P2, "Hill Giant", Zone::Battlefield, db),
                observers.map(|name| scenario.add_real_card(P2, name, Zone::Battlefield, db)),
                scenario.add_real_card(P2, "Sludge Monster", Zone::Hand, db),
                scenario.add_real_card(P2, "Hit the Mother Lode", Zone::Hand, db),
                scenario.add_real_card(P2, "Plumb the Forbidden", Zone::Library, db),
            )
        });
    slime_the_bear(&mut runner, sludge, bear);
    move_to_library_position(runner.state_mut(), plumb, true, &mut Vec::new());
    runner.cast(lode).commit();
    pass_until_p2_is_offered_a_cast(&mut runner);
    let choice = CastChoice::Cast;
    for action in [
        GameAction::DiscoverChoice { choice },
        GameAction::DecideOptionalCost { index: 0 },
    ] {
        runner.act(action).expect("P2 casts Plumb the Forbidden");
    }
    (runner, [giant, bear], observers, [lode, plumb])
}

/// The permanents whose replacement effects P2 chooses between.
#[track_caller]
fn p2_chooses_between(runner: &GameRunner) -> Vec<&str> {
    match &runner.state().waiting_for {
        WaitingFor::ReplacementChoice {
            player: P2,
            candidates,
            ..
        } => candidates
            .iter()
            .map(|candidate| candidate.source_name.as_str())
            .collect(),
        other => panic!("expected a choice of P2, found {other:?}"),
    }
}

/// CR 603.2 + CR 734.1: P0 concedes while P2 chooses what exiles Hill Giant for Plumb the Forbidden,
/// and the bear leaves, so the cast is reversed. Only the cast: Plumb the Forbidden goes into P2's
/// hand, and 8 Treasures enter. Reckless Fireweaver ("Whenever an artifact you control enters, this
/// creature deals 1 damage to each opponent.") triggers for each of them, although P2 first chooses
/// what exiles Hit the Mother Lode.
#[test]
fn treasures_trigger_reckless_fireweaver_after_plumb_the_forbidden_is_reversed() {
    let (mut runner, pays, [fireweaver], [lode, plumb]) =
        hit_the_mother_lode_offers_plumb_the_forbidden(P1, ["Reckless Fireweaver"]);
    for action in [
        GameAction::SelectCards {
            cards: pays.to_vec(),
        },
        GameAction::Concede { player_id: P0 },
        // What exiles Hill Giant. Then the bear can't be sacrificed.
        GameAction::ChooseReplacement { index: 0 },
    ] {
        runner.act(action).expect("P2 pays, and P0 concedes");
    }
    assert_eq!(runner.state().objects[&pays[0]].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&plumb].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&lode].zone, Zone::Stack);
    let exilers = ["Leyline of the Void", "Rest in Peace"];
    assert_eq!(p2_chooses_between(&runner), exilers);

    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("P2 chooses what exiles Hit the Mother Lode");
    let state = runner.state();
    assert_eq!(state.objects[&lode].zone, Zone::Exile);
    let triggers: Vec<_> = state.stack.iter().map(|entry| entry.source_id).collect();
    assert_eq!(triggers, [fireweaver; 8]);
}

/// CR 603.2 + CR 608.2g: P2 casts Plumb the Forbidden while Hit the Mother Lode resolves, and the
/// cast is undone: by P2's answer after a concession, by the concession, or because P2 cancels it.
/// Hit the Mother Lode then stops at the next choice, whether Jinnie Fay replaces the Treasures ("If
/// you would create one or more tokens, you may instead create that many 2/2 green Cat creature
/// tokens with haste or that many 3/1 green Dog creature tokens with vigilance."). P2 has already
/// discovered, so Curator of Sun's Creation triggers ("Whenever you discover, discover again for the
/// same value. This ability triggers only once each turn.").
#[test]
fn curator_triggers_when_a_discover_stops_at_a_choice_after_its_cast_is_undone() {
    type Undo = fn(Vec<ObjectId>) -> Vec<GameAction>;
    let rows: [(PlayerId, Undo); 3] = [
        (P1, |cards| {
            vec![
                GameAction::SelectCards { cards },
                GameAction::Concede { player_id: P0 },
                GameAction::ChooseReplacement { index: 0 },
            ]
        }),
        // P0's Leyline of the Void leaves too, so there is nothing left to choose.
        (P0, |cards| {
            vec![
                GameAction::SelectCards { cards },
                GameAction::Concede { player_id: P0 },
            ]
        }),
        (P1, |_| vec![GameAction::CancelCast]),
    ];
    for (leyline, undo) in rows {
        let jinnie = "Jinnie Fay, Jetmir's Second";
        let (mut runner, pays, [curator, _], [_, plumb]) =
            hit_the_mother_lode_offers_plumb_the_forbidden(
                leyline,
                ["Curator of Sun's Creation", jinnie],
            );
        for action in undo(pays.to_vec()) {
            runner.act(action).expect("the cast is undone");
        }
        assert_eq!(runner.state().objects[&pays[0]].zone, Zone::Battlefield);
        assert_eq!(runner.state().objects[&plumb].zone, Zone::Hand);
        assert!(p2_chooses_between(&runner).contains(&jinnie));

        for action in [
            GameAction::ChooseReplacement { index: 0 },
            GameAction::ChooseBranch { index: 0 },
        ] {
            runner.act(action).expect("P2 creates Cats instead");
        }
        assert_eq!(tokens_named(&runner, "Cat Token").len(), 8);
        if leyline == P1 {
            runner
                .act(GameAction::ChooseReplacement { index: 0 })
                .expect("P2 chooses what exiles Hit the Mother Lode");
        }
        let state = runner.state();
        let triggers: Vec<_> = state.stack.iter().map(|entry| entry.source_id).collect();
        assert_eq!(triggers, [curator], "{leyline:?}");
    }
}

/// CR 601.2h + CR 118.3: P2 casts Kaervek's Spite ("As an additional cost to cast this spell,
/// sacrifice all permanents you control and discard your hand.") with casualty from Anhelo, the
/// Painter. Once Sludge Monster has left for casualty, the bear can't be sacrificed, and paying for
/// Spite first takes Sludge Monster too. So Sludge Monster can't pay casualty, and nothing leaves.
/// Hill Giant can: then Sludge Monster and the bear leave together with P2's other permanents.
#[test]
fn kaerveks_spite_cannot_be_paid_after_sludge_monster_leaves_for_casualty() {
    let db = shared_card_db().expect("fixture database");
    let (mut runner, bear, (giant, sludge, spite)) = p2_turn_with_jons_bear(|scenario| {
        for _ in 0..3 {
            scenario.add_basic_land(P2, ManaColor::Black);
        }
        scenario.add_real_card(P2, "Anhelo, the Painter", Zone::Battlefield, db);
        (
            scenario.add_real_card(P2, "Hill Giant", Zone::Battlefield, db),
            scenario.add_real_card(P2, "Sludge Monster", Zone::Hand, db),
            scenario.add_real_card(P2, "Kaervek's Spite", Zone::Hand, db),
        )
    });
    slime_the_bear(&mut runner, sludge, bear);
    let battlefield = runner.state().battlefield.clone();

    let refused = runner
        .cast(spite)
        .accept_optional()
        .sacrifice_with(&[sludge])
        .target_player(P1)
        .try_resolve();
    assert!(matches!(refused, Err(EngineError::ActionNotAllowed(_))));
    assert_eq!(runner.state().battlefield, battlefield);
    runner
        .act(GameAction::CancelCast)
        .expect("P2 takes Kaervek's Spite back");

    // P2 also arranges its own cards for its graveyard (CR 404.3).
    let state = runner.state();
    let others: Vec<_> = battlefield
        .into_iter()
        .filter(|id| state.objects[id].controller == P2 && *id != giant)
        .collect();
    let mut named = vec![giant];
    named.extend(others.iter().filter(|id| state.objects[id].owner == P2));
    let cast = runner
        .cast(spite)
        .accept_optional()
        .sacrifice_with(&named)
        .target_player(P1)
        .commit();
    let departures = battlefield_departures(cast.events());
    assert_eq!(departures[0], giant);
    assert!(others.contains(&sludge) && others.contains(&bear));
    assert_eq!(
        HashSet::<ObjectId>::from_iter(departures[1..].iter().copied()),
        HashSet::from_iter(others)
    );
}

/// CR 118.12a: P2 may sacrifice other creatures for Phyrexian Dreadnought
/// ("sacrifice it unless you sacrifice any number of creatures with total power 12
/// or greater"). Sludge Monster (5), the bear (4) and Hill Giant (3) pay together,
/// also when P2 names Sludge Monster, which took the bear's ability away, first.
#[test]
fn dreadnought_is_paid_with_sludge_monster_named_before_the_bear() {
    let db = shared_card_db().expect("fixture database");
    for exilers in [&[][..], &["Rest in Peace", "Leyline of the Void"][..]] {
        let (mut runner, bear, (giant, sludge, dreadnought)) = p2_turn_with_jons_bear(|scenario| {
            for name in exilers {
                scenario.add_real_card(P1, name, Zone::Battlefield, db);
            }
            (
                scenario.add_creature(P2, "Hill Giant", 3, 3).id(),
                scenario.add_real_card(P2, "Sludge Monster", Zone::Hand, db),
                scenario.add_real_card(P2, "Phyrexian Dreadnought", Zone::Hand, db),
            )
        });
        slime_the_bear(&mut runner, sludge, bear);
        runner.cast(dreadnought).commit();
        runner.resolve_top();
        runner.resolve_top();
        runner
            .act(GameAction::PayUnlessCost { pay: true })
            .expect("P2 pays to keep the Dreadnought");
        sacrifice_as_one_payment(&mut runner, &[&[sludge, bear, giant]], !exilers.is_empty());
        assert_priority_and_empty_stack(&runner, "Phyrexian Dreadnought");
        assert_eq!(
            runner.state().objects[&dreadnought].zone,
            Zone::Battlefield,
            "the cost is paid, so the Dreadnought stays"
        );
    }
}

/// CR 702.37e: Skirk Volcanist ("Morph—Sacrifice two Mountains.") turns face up for
/// Sludge Monster and the bear, named in that order. Ashaya, Soul of the Wild
/// ("Nontoken creatures you control are Forest lands in addition to their other
/// types.") and Prismatic Omen ("Lands you control are every basic land type in
/// addition to their other types.") make both Mountains.
#[test]
fn volcanist_is_turned_up_with_sludge_monster_named_before_the_bear() {
    let db = shared_card_db().expect("fixture database");
    let (mut runner, bear, (sludge, volcanist)) = p2_turn_with_jons_bear(|scenario| {
        for name in ["Ashaya, Soul of the Wild", "Prismatic Omen"] {
            scenario.add_real_card(P2, name, Zone::Battlefield, db);
        }
        (
            scenario.add_real_card(P2, "Sludge Monster", Zone::Hand, db),
            scenario.add_real_card(P2, "Skirk Volcanist", Zone::Hand, db),
        )
    });
    slime_the_bear(&mut runner, sludge, bear);
    let card_id = runner.state().objects[&volcanist].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: volcanist,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Skirk Volcanist is announced");
    runner
        .act(GameAction::ChooseAlternativeCast {
            choice: AlternativeCastDecision::Alternative,
        })
        .expect("P2 casts it face down");
    runner.resolve_top();
    assert!(runner.state().objects[&volcanist].face_down);

    runner
        .act(GameAction::TurnFaceUp {
            object_id: volcanist,
            x: Some(0),
        })
        .expect("P2 turns it face up");
    runner
        .act(GameAction::SelectCards {
            cards: vec![sludge, bear],
        })
        .expect("two Mountains pay the morph cost");
    assert!(!runner.state().objects[&volcanist].face_down);
    for id in [sludge, bear] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
    }
}

/// CR 608.2b: P2 gains hexproof (CR 702.11c), so the opponent is an illegal
/// target and gains nothing. The creature is still legal, so the riders act on
/// it.
#[test]
fn jon_illegal_opponent_still_marks_the_creature() {
    let (mut scenario, jon, bear) = jon_scenario();
    let calm = scenario
        .add_spell_to_hand_from_oracle(P2, "Blossoming Calm", true, BLOSSOMING_CALM)
        .from_oracle_text_with_keywords(&["Rebound"], BLOSSOMING_CALM)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    let p2_life_before = runner.life(P2);
    target_p2_and(&mut runner, bear);

    pass_until_priority(&mut runner, P2);
    runner.cast(calm).commit();
    runner.resolve_top();
    assert_eq!(
        runner.life(P2),
        p2_life_before + 2,
        "Blossoming Calm resolved (P2 gained 2 life and hexproof)"
    );
    resolve_jon_trigger(&mut runner, jon);

    assert_eq!(runner.state().objects[&bear].controller, P0, "no handoff");
    assert_jon_riders_on(&runner, bear);
    assert_jon_untouched(&runner, jon);
}

/// CR 608.2b: P2 returns the bear to P0's hand, so the creature is an illegal
/// target and the riders do nothing. They never fall back to Jon.
#[test]
fn jon_illegal_creature_leaves_jon_untouched() {
    let (mut scenario, jon, bear) = jon_scenario();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P2, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    target_p2_and(&mut runner, bear);

    pass_until_priority(&mut runner, P2);
    runner.cast(unsummon).target_objects(&[bear]).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&bear].zone, Zone::Hand);
    resolve_jon_trigger(&mut runner, jon);

    let stored = stored_by_jon(&runner, jon);
    assert!(stored.is_empty(), "nothing to act on: {stored:?}");
    assert_jon_untouched(&runner, jon);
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
        tokens_named(&runner, "Ally Token").is_empty(),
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
// F1: restoring saves whose `GiveControl` recipient was never announced
// (released v0.146.0 and earlier). The L-rows read frozen saves exported by
// the released v0.145.0 engine (`legacy_saves/v0_145_0.provenance`); the
// C-rows save current games, built from printed cards with real actions,
// through the same writer and restore path.
// ---------------------------------------------------------------------------

/// Printed cards the restore database rehydrates (the integration card rows).
const RESTORE_DB_CARDS: [&str; 7] = [
    "Harmless Offering",
    "Donate",
    "Vislor Turlough",
    "Iroh, Tea Master",
    "Twincast",
    "Mizzix's Mastery",
    "Forest",
];

/// An installable card database holding the printed faces of
/// [`RESTORE_DB_CARDS`], copied from the integration card rows.
fn restore_db() -> Arc<CardDatabase> {
    static DB: OnceLock<Arc<CardDatabase>> = OnceLock::new();
    Arc::clone(DB.get_or_init(|| {
        let shared = shared_card_db().expect("integration card DB");
        let entries: serde_json::Map<String, serde_json::Value> = RESTORE_DB_CARDS
            .iter()
            .map(|name| {
                let face = shared
                    .get_face_by_name(name)
                    .unwrap_or_else(|| panic!("{name} is in the integration card rows"));
                let mut face_json = serde_json::to_value(face).expect("face serializes");
                face_json["face_index"] = serde_json::json!(0);
                (name.to_lowercase(), face_json)
            })
            .collect();
        Arc::new(
            CardDatabase::from_json_str(&serde_json::Value::Object(entries).to_string())
                .expect("restore database loads"),
        )
    }))
}

/// The engine-wasm restore path: decode, `prepare_for_restore`, card-DB
/// rehydration, then finalization.
fn restore_through_production(
    value: serde_json::Value,
    db: &Arc<CardDatabase>,
) -> Result<GameState, PersistedRestoreError> {
    let saved: PersistedGameState =
        serde_json::from_value(value).expect("saved payload decodes as PersistedGameState");
    saved
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .and_then(|prepared| {
            prepared.finalize_after_rehydration(|state| {
                rehydrate_game_from_card_db_with_finalization(
                    state,
                    db,
                    CardDbRehydrationFinalization::Defer,
                );
                install_card_db(state, Arc::clone(db));
                Ok(())
            })
        })
}

fn gunzip_fixture(gz: &[u8]) -> serde_json::Value {
    let mut json = String::new();
    flate2::read::GzDecoder::new(gz)
        .read_to_string(&mut json)
        .expect("fixture .json.gz must inflate to UTF-8 JSON");
    serde_json::from_str(&json).expect("fixture must be JSON")
}

/// Saves a current game through the trusted writer.
fn save_current(runner: &GameRunner) -> serde_json::Value {
    serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("the current game serializes")
}

/// Saves and restores a current game; a current save must always restore.
fn save_and_restore_current(runner: &GameRunner) -> GameRunner {
    GameRunner::from_state(
        restore_through_production(save_current(runner), &restore_db())
            .expect("a current save restores"),
    )
}

fn assert_refused(result: Result<GameState, PersistedRestoreError>, label: &str) {
    let error = result.expect_err(label);
    assert_eq!(
        error,
        PersistedRestoreError::LegacyGiveControlRecipientNotRestorable,
        "{label}"
    );
    assert!(
        error
            .to_string()
            .starts_with("RESTORE_INCOMPATIBLE_GIVE_CONTROL_RECIPIENT:"),
        "{label}: {error}"
    );
}

fn give_control_recipient_of(ability: &ResolvedAbility) -> &TargetFilter {
    match &ability.effect {
        Effect::GiveControl { recipient, .. } => recipient,
        other => panic!("expected a GiveControl node, found {other:?}"),
    }
}

/// REACH: the saved node is a released-layout `GiveControl` node: its
/// recipient claims a slot under the current gate, yet its saved targets are
/// `targets` (no recipient).
fn assert_released_give_control_node(
    node: &serde_json::Value,
    recipient: serde_json::Value,
    targets: serde_json::Value,
) {
    assert_eq!(node["effect"]["type"], serde_json::json!("GiveControl"));
    assert_eq!(node["effect"]["recipient"], recipient);
    assert_eq!(node["targets"], targets);
    let effect: Effect =
        serde_json::from_value(node["effect"].clone()).expect("the saved effect decodes");
    assert!(
        give_control_recipient_slot_filter(&effect).is_some(),
        "REACH: the current gate makes the saved recipient a declared target"
    );
    assert!(
        node.get("declared_player_target_slots").is_none(),
        "REACH: the released node never announced a player"
    );
}

fn typed_opponent_json() -> serde_json::Value {
    serde_json::json!({"controller": "Opponent", "properties": [], "type": "Typed", "type_filters": []})
}

/// Passes priority until the stack is empty, collecting every event.
fn pass_until_stack_empty(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..16 {
        if runner.state().stack.is_empty() {
            return events;
        }
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("priority passes")
                .events,
        );
    }
    panic!("the stack did not empty: {:?}", runner.state().waiting_for);
}

/// L-A: a released two-player save with Harmless Offering on the stack,
/// targeting only the Forest. Restore resolves its "target opponent" recipient
/// untargeted, as the released engine did, so the sole opponent gains the
/// Forest. Reverted, the current validator reads the Forest as the recipient
/// slot, drops it, and the spell is countered (`AllTargetsIllegal`).
#[test]
fn released_v0_145_two_player_harmless_offering_on_stack_resolves_untargeted() {
    let raw = gunzip_fixture(include_bytes!(
        "../fixtures/legacy_saves/v0_145_0/harmless_offering_stack_two_player.json.gz"
    ));
    let forest = ObjectId(1);
    assert_eq!(raw["state"]["players"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        raw["state"]["waiting_for"]["type"],
        serde_json::json!("Priority")
    );
    assert_released_give_control_node(
        &raw["state"]["stack"][0]["kind"]["data"]["ability"],
        typed_opponent_json(),
        serde_json::json!([{"Object": 1}]),
    );

    let state = restore_through_production(raw, &restore_db())
        .expect("a released two-player Harmless Offering restores");
    let entry = &state.stack[0];
    let offering = entry.id;
    let ability = entry.ability().expect("the spell's ability");
    assert_eq!(give_control_recipient_of(ability), &TargetFilter::Opponent);
    assert_eq!(ability.targets, vec![TargetRef::Object(forest)]);
    assert_eq!(state.objects[&forest].controller, P0);

    let mut runner = GameRunner::from_state(state);
    let events = pass_until_stack_empty(&mut runner);
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::StackResolved {
                object_id,
                outcome: StackResolutionOutcome::Resolved,
            } if *object_id == offering
        )),
        "CR 608.2b: the restored spell resolves with its Forest target: {events:?}"
    );
    assert_eq!(
        runner.state().objects[&forest].controller,
        P1,
        "the sole opponent gains control of the Forest"
    );
}

/// L-B: the same released save with two opponents. Resolving the recipient
/// untargeted would turn the caster's targeted choice into a resolution-time
/// one, so restore refuses. Paired positive: L-A (one opponent).
#[test]
fn released_v0_145_three_player_harmless_offering_is_refused() {
    let raw = gunzip_fixture(include_bytes!(
        "../fixtures/legacy_saves/v0_145_0/harmless_offering_stack_three_player.json.gz"
    ));
    assert_eq!(raw["state"]["players"].as_array().map(Vec::len), Some(3));
    assert_released_give_control_node(
        &raw["state"]["stack"][0]["kind"]["data"]["ability"],
        typed_opponent_json(),
        serde_json::json!([{"Object": 1}]),
    );
    assert_refused(
        restore_through_production(raw, &restore_db()),
        "two living opponents make the released recipient ambiguous",
    );
}

/// L-C (R-F6): a released two-player save with Vislor Turlough's ETB trigger
/// on the stack. The released parser stored its untargeted "an opponent" in
/// the same shape as "target opponent"; restore resolves it untargeted and
/// inserts no recipient target, matching the current parse.
#[test]
fn released_v0_145_vislor_trigger_resolves_untargeted() {
    let raw = gunzip_fixture(include_bytes!(
        "../fixtures/legacy_saves/v0_145_0/vislor_trigger_stack_two_player.json.gz"
    ));
    let vislor = ObjectId(1);
    assert_eq!(
        raw["state"]["stack"][0]["kind"]["type"],
        serde_json::json!("TriggeredAbility")
    );
    assert_released_give_control_node(
        &raw["state"]["stack"][0]["kind"]["data"]["ability"],
        typed_opponent_json(),
        serde_json::json!([]),
    );

    let state = restore_through_production(raw, &restore_db())
        .expect("a released two-player Vislor trigger restores");
    let ability = state.stack[0].ability().expect("the trigger's ability");
    assert_eq!(give_control_recipient_of(ability), &TargetFilter::Opponent);
    assert!(
        ability.targets.is_empty(),
        "no recipient target is inserted"
    );

    let mut runner = GameRunner::from_state(state);
    let (offered, events) = settle_with_optional_collecting(&mut runner, true);
    assert!(offered, "the 'you may' choice is offered");
    assert_eq!(runner.state().objects[&vislor].controller, P1);
    assert_eq!(runner.state().objects[&vislor].owner, P0);
    assert_eq!(
        resolved_kinds(&events),
        vec![EffectKind::GiveControl, EffectKind::Goad],
        "the restored trigger runs its handoff and its goad rider"
    );
    assert_priority_and_empty_stack(&runner, "L-C");
}

/// L-D: a released save paused at Iroh's `OptionalEffectChoice`. The trigger
/// is mid-resolution (CR 608.2n): `resolving_stack_entry` and its frame hold
/// the validated old-layout node, so restore refuses. Paired positive: C4.
#[test]
fn released_v0_145_iroh_mid_resolution_is_refused() {
    let raw = gunzip_fixture(include_bytes!(
        "../fixtures/legacy_saves/v0_145_0/iroh_optional_prompt_two_player.json.gz"
    ));
    assert_eq!(
        raw["state"]["waiting_for"]["type"],
        serde_json::json!("OptionalEffectChoice")
    );
    assert_released_give_control_node(
        &raw["state"]["resolving_stack_entry"]["kind"]["data"]["ability"],
        typed_opponent_json(),
        serde_json::json!([{"Object": 2}]),
    );
    assert_refused(
        restore_through_production(raw, &restore_db()),
        "a released node mid-resolution is refused",
    );
}

/// L-E: a released save parked at Harmless Offering's `TargetSelection`,
/// whose slots the released engine built without the recipient. Paired
/// positive: C2.
#[test]
fn released_v0_145_harmless_offering_target_prompt_is_refused() {
    let raw = gunzip_fixture(include_bytes!(
        "../fixtures/legacy_saves/v0_145_0/harmless_offering_target_prompt_two_player.json.gz"
    ));
    let prompt = &raw["state"]["waiting_for"];
    assert_eq!(prompt["type"], serde_json::json!("TargetSelection"));
    let slots = prompt["data"]["target_slots"]
        .as_array()
        .expect("saved target slots");
    assert_eq!(slots.len(), 1, "REACH: only the permanent slot was built");
    assert_eq!(
        slots[0]["legal_targets"],
        serde_json::json!([{"Object": 1}, {"Object": 2}])
    );
    assert_refused(
        restore_through_production(raw, &restore_db()),
        "a released target prompt without the recipient slot is refused",
    );
}

/// L-F: a released two-player save with Donate on the stack. "Target player"
/// has no untargeted reading (both players match), so restore refuses. Paired
/// positive: L-A.
#[test]
fn released_v0_145_donate_is_refused() {
    let raw = gunzip_fixture(include_bytes!(
        "../fixtures/legacy_saves/v0_145_0/donate_stack_two_player.json.gz"
    ));
    assert_eq!(raw["state"]["players"].as_array().map(Vec::len), Some(2));
    assert_released_give_control_node(
        &raw["state"]["stack"][0]["kind"]["data"]["ability"],
        serde_json::json!({"type": "Player"}),
        serde_json::json!([{"Object": 1}]),
    );
    assert_refused(
        restore_through_production(raw, &restore_db()),
        "a released 'target player' recipient is refused",
    );
}

/// CR 108.3 + CR 102.2 + CR 102.3: Coveted Falcon's attack trigger can only
/// take a permanent its controller doesn't already control. P0 owns Bears A
/// (kept), B and C (both Donated to P1); Falcon attacks P1, and exactly B
/// and C are offered — A and the Falcon itself are excluded. Choosing B hands
/// it back to P0 while C stays with P1.
#[test]
fn coveted_falcon_attack_trigger_skips_controlled_permanents() {
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let falcon = scenario
        .add_creature_from_oracle(P0, "Coveted Falcon", 1, 4, COVETED_FALCON)
        .id();
    let a = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let b = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let c = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let donate_b = scenario
        .add_spell_to_hand_from_oracle(P0, "Donate", false, DONATE)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let donate_c = scenario
        .add_spell_to_hand_from_oracle(P0, "Donate", false, DONATE)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();

    // P0 hands B and C to P1; A and the Falcon stay under P0's control.
    runner
        .cast(donate_b)
        .target_player(P1)
        .target_objects(&[b])
        .commit();
    runner.advance_until_stack_empty();
    runner
        .cast(donate_c)
        .target_player(P1)
        .target_objects(&[c])
        .commit();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&b].controller,
        P1,
        "P1 controls the first donated bear"
    );
    assert_eq!(
        runner.state().objects[&c].controller,
        P1,
        "P1 controls the second donated bear"
    );

    // Falcon attacks P1: with two legal targets the trigger prompts, offering
    // exactly the permanents P0 owns but doesn't control.
    let attackers = attack_prompt(&mut runner);
    assert!(
        attackers.contains(&falcon),
        "Falcon may attack: {attackers:?}"
    );
    runner
        .declare_attackers(&[(falcon, AttackTarget::Player(P1))])
        .expect("Falcon attacks P1");
    let mut answered = false;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                let (_, legal) = current_target_prompt(&runner, "Falcon attack trigger targets");
                assert_eq!(
                    legal.iter().collect::<HashSet<_>>(),
                    HashSet::from([&TargetRef::Object(b), &TargetRef::Object(c)]),
                    "only the uncontrolled owned permanents are offered"
                );
                choose_target(&mut runner, Some(TargetRef::Object(b)));
                answered = true;
                break;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes");
            }
            other => panic!("unexpected prompt before Falcon's target: {other:?}"),
        }
    }
    assert!(answered, "Falcon's attack trigger asked for a target");

    // Resolve the trigger, stopping as soon as the stack empties.
    for _ in 0..16 {
        if runner.state().stack.is_empty() {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes");
            }
            other => panic!("unexpected prompt while resolving Falcon's trigger: {other:?}"),
        }
    }
    assert_eq!(
        runner.state().objects[&b].controller,
        P0,
        "Falcon takes the chosen donated bear back"
    );
    assert_eq!(
        runner.state().objects[&c].controller,
        P1,
        "the unchosen donated bear stays with P1"
    );
    assert_eq!(
        runner.state().objects[&a].controller,
        P0,
        "the bear P0 kept never moves"
    );
    assert!(runner.state().stack.is_empty(), "Falcon's trigger resolved");
}

/// Pool mana for the current rows.
fn mana(color: ManaType) -> ManaUnit {
    ManaUnit::new(color, ObjectId(0), false, vec![])
}

fn harmless_offering_scenario(players: u8) -> (GameScenario, ObjectId, ObjectId) {
    let db = shared_card_db().expect("integration card DB");
    let mut scenario = if players == 2 {
        GameScenario::new()
    } else {
        GameScenario::new_n_player(players, 7)
    };
    scenario.at_phase(Phase::PreCombatMain);
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let offering = scenario.add_real_card(P0, "Harmless Offering", Zone::Hand, db);
    (scenario, forest, offering)
}

/// C1: a current two-player save with Harmless Offering on the stack keeps its
/// announced recipient and permanent, and resolves.
#[test]
fn current_harmless_offering_on_stack_restores_untouched() {
    let (mut scenario, forest, offering) = harmless_offering_scenario(2);
    scenario.with_mana_pool(
        P0,
        vec![
            mana(ManaType::Colorless),
            mana(ManaType::Colorless),
            mana(ManaType::Red),
        ],
    );
    let mut runner = scenario.build();
    runner
        .cast(offering)
        .target_player(P1)
        .target_objects(&[forest])
        .commit();
    let before = runner.state().stack[0]
        .ability()
        .expect("spell ability")
        .clone();
    assert_eq!(
        before.targets,
        vec![TargetRef::Player(P1), TargetRef::Object(forest)]
    );

    let mut restored = save_and_restore_current(&runner);
    let after = restored.state().stack[0].ability().expect("spell ability");
    assert_eq!(after.targets, before.targets);
    assert_eq!(
        give_control_recipient_of(after),
        give_control_recipient_of(&before)
    );
    pass_until_stack_empty(&mut restored);
    assert_eq!(restored.state().objects[&forest].controller, P1);
}

/// C2: a current three-player save at Harmless Offering's `TargetSelection`
/// (its recipient slot offered) restores with the same slots and continues.
#[test]
fn current_harmless_offering_target_prompt_restores_untouched() {
    let (mut scenario, forest, offering) = harmless_offering_scenario(3);
    scenario.with_mana_pool(
        P0,
        vec![
            mana(ManaType::Colorless),
            mana(ManaType::Colorless),
            mana(ManaType::Red),
        ],
    );
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&offering].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: offering,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce Harmless Offering");
    let (slots_before, _) = current_target_prompt(&runner, "C2 recipient slot");

    let mut restored = save_and_restore_current(&runner);
    let (slots_after, legals) = current_target_prompt(&restored, "C2 restored slot");
    assert_eq!(slots_after, slots_before);
    assert!(legals.contains(&TargetRef::Player(P2)), "{legals:?}");
    choose_target(&mut restored, Some(TargetRef::Player(P2)));
    choose_target(&mut restored, Some(TargetRef::Object(forest)));
    pass_until_stack_empty(&mut restored);
    assert_eq!(restored.state().objects[&forest].controller, P2);
}

/// C3 + C4: a current three-player Iroh save at its trigger's target prompt
/// restores untouched; after both targets are chosen, a save at the
/// mid-resolution `OptionalEffectChoice` restores and the handoff completes.
#[test]
fn current_iroh_target_prompt_and_optional_choice_restore_untouched() {
    let db = shared_card_db().expect("integration card DB");
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Iroh, Tea Master", Zone::Battlefield, db);
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();
    runner.advance_to_phase(Phase::BeginCombat);

    // C3: the trigger entry is under construction (no targets yet).
    let (slots_before, _) = current_target_prompt(&runner, "C3 recipient slot");
    let entry_id = runner
        .state()
        .pending_trigger_entry
        .expect("the trigger entry awaits its targets");
    let entry_before = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == entry_id)
        .and_then(|entry| entry.ability())
        .expect("trigger entry ability")
        .clone();
    assert!(entry_before.targets.is_empty());
    let mut runner = save_and_restore_current(&runner);
    let (slots_after, _) = current_target_prompt(&runner, "C3 restored slot");
    assert_eq!(slots_after, slots_before);
    let entry_after = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == entry_id)
        .and_then(|entry| entry.ability())
        .expect("restored trigger entry ability");
    assert_eq!(
        give_control_recipient_of(entry_after),
        give_control_recipient_of(&entry_before)
    );
    choose_target(&mut runner, Some(TargetRef::Player(P2)));
    choose_target(&mut runner, Some(TargetRef::Object(forest)));
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("the trigger starts resolving");
    }

    // C4: mid-resolution, the current node holds the recipient at position 0.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    let resolving = runner
        .state()
        .resolving_stack_entry
        .as_ref()
        .and_then(|entry| entry.ability())
        .expect("the resolving trigger");
    assert_eq!(
        resolving.targets,
        vec![TargetRef::Player(P2), TargetRef::Object(forest)]
    );
    let mut runner = save_and_restore_current(&runner);
    let offered = settle_with_optional(&mut runner, true);
    assert!(offered, "the restored optional choice is still offered");
    assert_eq!(runner.state().objects[&forest].controller, P2);
    let allies = tokens_named(&runner, "Ally Token");
    assert_eq!(allies.len(), 1, "the reflexive trigger creates the Ally");
    assert_eq!(runner.state().objects[&allies[0]].controller, P0);
}

/// C5: a current two-player save paused at Harmless Offering's mana payment
/// (a committed cast held by the external owner) restores untouched; paying
/// finishes the cast and it resolves.
#[test]
fn current_harmless_offering_at_mana_payment_restores_untouched() {
    let (mut scenario, forest, offering) = harmless_offering_scenario(2);
    let mountains = [
        scenario.add_basic_land(P0, ManaColor::Red),
        scenario.add_basic_land(P0, ManaColor::Red),
    ];
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&offering].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: offering,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("announce Harmless Offering");
    for _ in 0..2 {
        if let WaitingFor::TargetSelection { selection, .. } = &runner.state().waiting_for {
            let target = if selection
                .current_legal_targets
                .contains(&TargetRef::Player(P1))
            {
                TargetRef::Player(P1)
            } else {
                TargetRef::Object(forest)
            };
            choose_target(&mut runner, Some(target));
        }
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    let before = runner
        .state()
        .pending_cast
        .as_deref()
        .expect("the external owner holds the cast")
        .ability
        .clone();
    assert_eq!(
        before.targets,
        vec![TargetRef::Player(P1), TargetRef::Object(forest)]
    );

    let mut runner = save_and_restore_current(&runner);
    let after = &runner
        .state()
        .pending_cast
        .as_deref()
        .expect("the restored cast")
        .ability;
    assert_eq!(after.targets, before.targets);
    assert_eq!(
        give_control_recipient_of(after),
        give_control_recipient_of(&before)
    );
    for land in std::iter::once(forest).chain(mountains) {
        runner
            .act(GameAction::ActivateAbility {
                source_id: land,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("the land taps for mana");
    }
    runner
        .act(GameAction::PassPriority)
        .expect("the payment finishes");
    pass_until_stack_empty(&mut runner);
    assert_eq!(runner.state().objects[&forest].controller, P1);
}

/// C6: a current three-player save at Twincast's copy `CopyRetarget` prompt
/// (Retarget mode) restores untouched. Keeping every target, the copy gives
/// the Forest to P1; the original then finds its Forest target illegal.
#[test]
fn current_twincast_copy_retarget_restores_untouched() {
    let db = shared_card_db().expect("integration card DB");
    let (mut scenario, forest, offering) = harmless_offering_scenario(3);
    let twincast = scenario.add_real_card(P0, "Twincast", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        vec![
            mana(ManaType::Colorless),
            mana(ManaType::Colorless),
            mana(ManaType::Red),
            mana(ManaType::Blue),
            mana(ManaType::Blue),
        ],
    );
    let mut runner = scenario.build();
    runner
        .cast(offering)
        .target_player(P1)
        .target_objects(&[forest])
        .commit();
    let offering_entry = runner.state().stack[0].id;
    runner.cast(twincast).target_object(offering_entry).commit();
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::CopyRetarget { .. } => break,
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("choose new targets for the copy");
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("Twincast resolves");
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    let WaitingFor::CopyRetarget { copy_id, mode, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "expected CopyRetarget, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(mode, Some(CopyChoiceMode::Retarget));
    let prompt_before = serde_json::to_value(&runner.state().waiting_for).expect("prompt");
    let copy_before = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == copy_id)
        .and_then(|entry| entry.ability())
        .expect("the copy is on the stack")
        .clone();
    assert_eq!(
        copy_before.targets,
        vec![TargetRef::Player(P1), TargetRef::Object(forest)]
    );

    let mut runner = save_and_restore_current(&runner);
    assert_eq!(
        serde_json::to_value(&runner.state().waiting_for).expect("prompt"),
        prompt_before
    );
    let copy_after = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == copy_id)
        .and_then(|entry| entry.ability())
        .expect("the restored copy");
    assert_eq!(copy_after.targets, copy_before.targets);
    runner
        .act(GameAction::KeepAllCopyTargets)
        .expect("keep the copy's targets");
    let events = pass_until_stack_empty(&mut runner);
    assert_eq!(runner.state().objects[&forest].controller, P1);
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::StackResolved { object_id, .. } if *object_id == offering_entry
        )),
        "the original Harmless Offering leaves the stack: {events:?}"
    );
}

/// C7: a current three-player save at Panoptic Mirror's copy of Harmless
/// Offering, announcing its targets (`TargetSelection`). The prompt offers the
/// recipient slot; it restores untouched and the announced opponent gains the
/// Forest.
#[test]
fn current_mizzix_copy_announcement_restores_untouched() {
    let db = shared_card_db().expect("integration card DB");
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::End);
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let offering = scenario.add_real_card(P0, "Harmless Offering", Zone::Hand, db);
    let mirror = scenario.add_real_card(P0, "Panoptic Mirror", Zone::Battlefield, db);
    for p in [P0, P1, P2] {
        scenario.add_card_to_library_top(p, "Plains");
        scenario.add_card_to_library_top(p, "Plains");
    }
    scenario.with_mana_pool(
        P0,
        vec![
            mana(ManaType::Colorless),
            mana(ManaType::Colorless),
            mana(ManaType::Colorless),
        ],
    );
    let mut runner = scenario.build();
    // Start in P2's End step so activating Panoptic Mirror's Imprint and
    // passing advances straight into P0's Upkeep trigger.
    runner.state_mut().active_player = P2;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    runner
        .act(GameAction::ActivateAbility {
            source_id: mirror,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Panoptic Mirror imprint");
    for _ in 0..48 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => break,
            WaitingFor::ChooseXValue { .. } => {
                runner
                    .act(GameAction::ChooseX { value: 3 })
                    .expect("imprint X = 3 for Harmless Offering");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept imprint / copy / cast");
            }
            WaitingFor::ChooseFromZoneChoice { .. } => {
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![offering],
                    })
                    .expect("imprint Harmless Offering");
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("advance to Panoptic Mirror upkeep trigger");
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    let WaitingFor::TargetSelection { target_slots, .. } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected TargetSelection, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(
        target_slots
            .iter()
            .any(|slot| !slot.legal_targets.is_empty()
                && slot
                    .legal_targets
                    .iter()
                    .all(|target| matches!(target, TargetRef::Player(_)))),
        "REACH: the current announcement offers the recipient slot: {target_slots:?}"
    );
    let prompt_before = serde_json::to_value(&runner.state().waiting_for).expect("prompt");

    let mut runner = save_and_restore_current(&runner);
    assert_eq!(
        serde_json::to_value(&runner.state().waiting_for).expect("prompt"),
        prompt_before
    );
    choose_target(&mut runner, Some(TargetRef::Player(P2)));
    choose_target(&mut runner, Some(TargetRef::Object(forest)));
    pass_until_stack_empty(&mut runner);
    assert_eq!(runner.state().objects[&forest].controller, P2);
}
