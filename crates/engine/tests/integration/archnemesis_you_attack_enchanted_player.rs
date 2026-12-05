//! Archnemesis — "Whenever you attack enchanted player, that player loses 2
//! life. You draw a card and gain 2 life."
//!
//! Before the fix this clause parsed as a bare `YouAttack` trigger with
//! `LoseLife { target: TriggeringPlayer }` and no defender scope, so:
//!   1. the *controller* (you) lost 2 life instead of the enchanted player, and
//!   2. the trigger fired on *any* attack the controller declared, not only
//!      attacks against the enchanted player.
//!
//! The fix routes the clause through the shared "attacks enchanted player"
//! grammar (`Attacks` mode, `valid_source = Controller`,
//! `valid_target = AttachedTo`, `attack_target_filter = Player`) and binds the
//! "that player" anaphor to the enchanted player the attack was declared
//! against via `TargetFilter::DefendingPlayer { reading: AsDeclared }` (CR 508.7a).
//!
//! These tests drive the real combat pipeline (declare attackers → attack
//! trigger onto the stack → resolve). Combat damage is isolated out by clearing
//! the declared attackers after the trigger fires (mirrors
//! `attack_qualifier_stack_conditions.rs`), so the asserted life deltas come
//! solely from the resolved trigger.
//!
//! The second trigger — "Whenever a player attacks you, you may attach this
//! Aura to that player." — used to parse its host as the object-only
//! `ParentTarget`, so accepting it attached the Aura to a creature (or failed).
//! "That player" is the attacking player (`TriggeringPlayer`, CR 508.3e), and
//! the Attach resolver now delivers to a player host (CR 702.5d + CR 701.3a).
//! Those tests drive declare attackers → the optional prompt → resolution.
//!
use engine::game::effects::attach::attach_to_player;
use engine::game::game_object::AttachTarget;
use engine::game::layers::evaluate_layers;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::trigger_index::reindex_object_triggers;
use engine::types::ability::{ControllerRef, EffectKind, TargetFilter};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use super::rules::AttackTarget;

const P2: PlayerId = PlayerId(2);

const ARCHNEMESIS_ORACLE: &str = "Enchant opponent\n\
     Whenever you attack enchanted player, that player loses 2 life. You draw a card and gain 2 life.\n\
     Whenever a player attacks you, you may attach this Aura to that player.";

const DISENCHANT_ORACLE: &str = "Destroy target artifact or enchantment.";

const TEFERIS_PROTECTION_ORACLE: &str = "Until your next turn, your life total can't change and you gain protection from everything. All permanents you control phase out. (While they're phased out, they're treated as though they don't exist. They phase in before you untap during your untap step.)\nExile Teferi's Protection.";

fn life(runner: &GameRunner, player: PlayerId) -> i32 {
    runner.state().players[player.0 as usize].life
}

fn hand_size(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].hand.len()
}

/// Set the active player and pass priority until the declare-attackers step.
fn hand_turn_to(runner: &mut GameRunner, attacker: PlayerId) {
    runner.state_mut().active_player = attacker;
    runner.state_mut().priority_player = attacker;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: attacker };

    for _ in 0..16 {
        if runner.waiting_for_kind() == "DeclareAttackers" {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority pass should advance toward declare attackers");
    }
    panic!("expected DeclareAttackers");
}

/// Pass priority until `player` holds it. Panics if play leaves the priority
/// cycle (a prompt or an empty stack) first.
fn pass_to(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..16 {
        if matches!(runner.state().waiting_for, WaitingFor::Priority { player: p } if p == player) {
            return;
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "expected a priority window for {player:?}, got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority should advance the turn");
    }
    panic!("{player:?} never received priority");
}

/// Attack triggers fire at declaration; drop the declared attackers so the
/// combat-damage step contributes nothing to the asserted life deltas.
fn resolve_trigger_only(runner: &mut GameRunner) {
    if let Some(combat) = &mut runner.state_mut().combat {
        combat.attackers.clear();
    }
    runner.advance_until_stack_empty();
}

/// Build a 3-player game where P0 controls Archnemesis enchanting P1. Returns
/// the runner, attacking creature, and Aura object ids.
fn setup(attacker_controller: PlayerId) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);

    let curse_id = {
        let mut builder = scenario.add_creature(P0, "Archnemesis", 0, 0);
        builder.as_enchantment();
        builder.with_subtypes(vec!["Aura"]);
        builder.from_oracle_text(ARCHNEMESIS_ORACLE);
        builder.id()
    };
    let attacker = scenario
        .add_creature(attacker_controller, "Grizzly Bears", 2, 2)
        .id();
    // Give P0 a library so the controller's mandatory "draw a card" never
    // decks-out (also matters for the pre-fix comparison, which drew for P0).
    for _ in 0..10 {
        scenario.add_card_to_library_top(P0, "Plains");
    }

    let mut runner = scenario.build();
    attach_to_player(runner.state_mut(), curse_id, P1);
    evaluate_layers(runner.state_mut());
    reindex_object_triggers(runner.state_mut(), curse_id);
    (runner, attacker, curse_id)
}

/// NAMED FIX: P0 (controller) attacks P1 (the enchanted player). The enchanted
/// player loses 2 life, the controller draws a card and gains 2 life. Before the
/// fix the controller lost 2 life (net 0 after the gain) and the enchanted
/// player was untouched — so both life assertions flip on revert.
#[test]
fn archnemesis_drains_enchanted_player_when_controller_attacks_it() {
    let (mut runner, attacker, _) = setup(P0);

    let p0_life = life(&runner, P0);
    let p1_life = life(&runner, P1);
    let p0_hand = hand_size(&runner, P0);

    hand_turn_to(&mut runner, P0);
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("declaring an attack on the enchanted player should succeed");
    resolve_trigger_only(&mut runner);

    assert_eq!(
        life(&runner, P1),
        p1_life - 2,
        "the enchanted player (P1) must lose 2 life, not the controller"
    );
    assert_eq!(
        life(&runner, P0),
        p0_life + 2,
        "the controller (P0) only gains 2 life; it must NOT also lose 2"
    );
    assert_eq!(
        hand_size(&runner, P0),
        p0_hand + 1,
        "the controller draws a card"
    );
}

/// The player named by "that player" is fixed when attackers are declared.
/// Moving the Aura before its trigger resolves must not retarget the life loss.
#[test]
fn archnemesis_keeps_the_declared_defender_when_the_aura_moves() {
    let (mut runner, attacker, curse) = setup(P0);

    let p1_life = life(&runner, P1);
    let p2_life = life(&runner, P2);

    hand_turn_to(&mut runner, P0);
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("declaring an attack on the enchanted player should succeed");

    attach_to_player(runner.state_mut(), curse, P2);
    resolve_trigger_only(&mut runner);

    assert_eq!(
        life(&runner, P1),
        p1_life - 2,
        "the defender captured at attack declaration loses life"
    );
    assert_eq!(
        life(&runner, P2),
        p2_life,
        "moving the Aura before resolution must not retarget the trigger"
    );
}

/// DEFENDER SCOPE: P0 attacks P2, a player who is NOT enchanted. The trigger
/// must not fire — no draw, no life change. Before the fix (bare `YouAttack`,
/// no defender scope) the trigger fired on any attack by P0, so the controller
/// drew a card; the unchanged hand size flips on revert. The positive test above
/// proves the trigger *can* fire, so this negative is non-vacuous.
#[test]
fn archnemesis_no_effect_when_controller_attacks_non_enchanted_player() {
    let (mut runner, attacker, _) = setup(P0);

    let p0_life = life(&runner, P0);
    let p1_life = life(&runner, P1);
    let p2_life = life(&runner, P2);
    let p0_hand = hand_size(&runner, P0);

    hand_turn_to(&mut runner, P0);
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P2))])
        .expect("declaring an attack on a non-enchanted player should succeed");
    resolve_trigger_only(&mut runner);

    assert_eq!(
        hand_size(&runner, P0),
        p0_hand,
        "attacking a non-enchanted player must not fire the trigger (no draw)"
    );
    assert_eq!(life(&runner, P0), p0_life, "controller life unchanged");
    assert_eq!(
        life(&runner, P1),
        p1_life,
        "enchanted player life unchanged"
    );
    assert_eq!(life(&runner, P2), p2_life, "attacked player life unchanged");
}

/// ATTACKER SCOPE: P2 (not the Aura's controller) attacks P1 (the enchanted
/// player). The trigger belongs to P0 and fires only when P0 attacks, so it must
/// stay silent here. Regression guard for `valid_source = Controller`; the
/// positive test above is the paired reach-guard.
#[test]
fn archnemesis_does_not_fire_when_non_controller_attacks_enchanted_player() {
    let (mut runner, attacker, _) = setup(P2);

    let p0_life = life(&runner, P0);
    let p1_life = life(&runner, P1);
    let p0_hand = hand_size(&runner, P0);

    hand_turn_to(&mut runner, P2);
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("P2 attacking the enchanted player should be a legal declaration");
    resolve_trigger_only(&mut runner);

    assert_eq!(
        life(&runner, P1),
        p1_life,
        "enchanted player unaffected when a non-controller attacks it"
    );
    assert_eq!(life(&runner, P0), p0_life, "controller life unchanged");
    assert_eq!(
        hand_size(&runner, P0),
        p0_hand,
        "controller does not draw when it is not the attacker"
    );
}

// ---------------------------------------------------------------------------
// "Whenever a player attacks you, you may attach this Aura to that player."
// ---------------------------------------------------------------------------

const P3: PlayerId = PlayerId(3);

const JACE_BELEREN_ORACLE: &str = "[+2]: Each player draws a card.\n\
     [−1]: Target player draws a card.\n\
     [−10]: Target player mills twenty cards.";

/// An `players`-player scenario where P0 controls Archnemesis and every player
/// controls `bears_per_seat` Grizzly Bears. Returns the scenario, the Aura, and
/// each player's creatures (indexed by seat). Callers attach the Aura and add
/// any cards they need in hand before `build`.
fn attacks_you_scenario(
    players: u8,
    bears_per_seat: usize,
) -> (GameScenario, ObjectId, Vec<Vec<ObjectId>>) {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);

    let curse = {
        let mut builder =
            scenario.add_enchantment_from_oracle(P0, "Archnemesis", ARCHNEMESIS_ORACLE);
        builder.from_oracle_text_with_keywords(&["Enchant"], ARCHNEMESIS_ORACLE);
        builder.with_subtypes(vec!["Aura"]);
        builder.id()
    };
    let bears = (0..players)
        .map(|seat| {
            (0..bears_per_seat)
                .map(|_| {
                    scenario
                        .add_creature(PlayerId(seat), "Grizzly Bears", 2, 2)
                        .id()
                })
                .collect()
        })
        .collect();
    for _ in 0..10 {
        scenario.add_card_to_library_top(P0, "Plains");
    }
    (scenario, curse, bears)
}

/// An `players`-player game where P0 controls Archnemesis enchanting
/// `enchanted`, and every player controls `bears_per_seat` Grizzly Bears.
/// Returns the runner, the Aura, and each player's creatures (indexed by seat).
fn setup_attacks_you(
    players: u8,
    enchanted: PlayerId,
    bears_per_seat: usize,
) -> (GameRunner, ObjectId, Vec<Vec<ObjectId>>) {
    let (scenario, curse, bears) = attacks_you_scenario(players, bears_per_seat);
    let mut runner = scenario.build();
    attach_to_player(runner.state_mut(), curse, enchanted);
    evaluate_layers(runner.state_mut());
    reindex_object_triggers(runner.state_mut(), curse);
    assert_enchants_opponents(&runner, curse);
    (runner, curse, bears)
}

/// CR 702.5a + CR 702.5d: the fixture Aura carries the PARSED "Enchant
/// opponent" restriction, so every player attach below is judged against the
/// real enchant ability rather than an unrestricted Aura.
fn assert_enchants_opponents(runner: &GameRunner, curse: ObjectId) {
    let obj = &runner.state().objects[&curse];
    assert!(
        obj.keywords.iter().any(|keyword| matches!(
            keyword,
            Keyword::Enchant(TargetFilter::Typed(tf))
                if tf.type_filters.is_empty()
                    && tf.controller == Some(ControllerRef::Opponent)
        )),
        "Archnemesis must carry the parsed Enchant opponent keyword, got {:?}",
        obj.keywords
    );
}

fn host_of(runner: &GameRunner, curse: ObjectId) -> Option<AttachTarget> {
    runner.state().objects[&curse].attached_to
}

fn is_attach_prompt(runner: &GameRunner, curse: ObjectId) -> bool {
    matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == curse
    )
}

/// Pass priority until the Archnemesis "attach" prompt appears. Returns `false`
/// if the stack empties first (no trigger, or it resolved without asking).
fn pass_until_attach_prompt(runner: &mut GameRunner, curse: ObjectId) -> bool {
    for _ in 0..20 {
        if is_attach_prompt(runner, curse) {
            return true;
        }
        if runner.state().stack.is_empty()
            || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return false;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority with the attack trigger on the stack");
    }
    panic!(
        "attack trigger never resolved; waiting for {:?}",
        runner.state().waiting_for
    );
}

/// Answer the attach prompt, then resolve the rest of the stack, declining
/// (and counting) any further attach prompt. Returns the events of the answer
/// and the number of extra prompts seen.
fn answer_and_drain(
    runner: &mut GameRunner,
    curse: ObjectId,
    accept: bool,
) -> (Vec<GameEvent>, usize) {
    let mut events = runner
        .act(GameAction::DecideOptionalEffect { accept })
        .expect("answering the attach prompt resolves without error")
        .events;
    let mut extra_prompts = 0;
    for _ in 0..20 {
        if is_attach_prompt(runner, curse) {
            extra_prompts += 1;
            events.extend(
                runner
                    .act(GameAction::DecideOptionalEffect { accept: false })
                    .expect("declining a further attach prompt")
                    .events,
            );
            continue;
        }
        if runner.state().stack.is_empty()
            || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("resolving the rest of the stack")
                .events,
        );
    }
    assert!(
        runner.state().stack.is_empty(),
        "the stack must finish resolving; waiting for {:?}",
        runner.state().waiting_for
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "play must return to priority, not a leftover prompt; waiting for {:?}",
        runner.state().waiting_for
    );
    (events, extra_prompts)
}

/// Resolve the whole stack for a trigger whose attach has become impossible,
/// accepting the attach prompt if the engine still offers it. CR 608.2d says an
/// impossible option can't be chosen, so callers must not require the prompt.
fn resolve_accepting_any_attach_prompt(runner: &mut GameRunner, curse: ObjectId) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..30 {
        let action = if is_attach_prompt(runner, curse) {
            GameAction::DecideOptionalEffect { accept: true }
        } else if runner.state().stack.is_empty() {
            break;
        } else {
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
                "unexpected prompt while resolving the stack; waiting for {:?}",
                runner.state().waiting_for
            );
            GameAction::PassPriority
        };
        events.extend(
            runner
                .act(action)
                .expect("resolving the stack with an impossible attach")
                .events,
        );
    }
    assert!(
        runner.state().stack.is_empty(),
        "the stack must finish resolving; waiting for {:?}",
        runner.state().waiting_for
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "play must return to priority; waiting for {:?}",
        runner.state().waiting_for
    );
    events
}

/// NAMED FIX: P2 attacks P0 (the Aura's controller) and P0 accepts. The Aura
/// moves from P1 to P2 — the attacking player — not onto a creature. Before the
/// fix the host parsed as the object-only `ParentTarget`, so the Aura never
/// reached P2; the `Player(P2)` host assertion flips on revert.
///
/// Follow-on: the Aura now enchants P2, so P0 attacking P2 drains P2.
#[test]
fn archnemesis_attaches_to_the_player_who_attacks_you() {
    let (mut runner, curse, bears) = setup_attacks_you(3, P1, 1);

    hand_turn_to(&mut runner, P2);
    runner
        .declare_attackers(&[(bears[2][0], AttackTarget::Player(P0))])
        .expect("P2 attacking the Aura's controller");
    assert!(
        pass_until_attach_prompt(&mut runner, curse),
        "a player attacking you offers the optional attach"
    );
    let (events, _) = answer_and_drain(&mut runner, curse, true);

    assert_eq!(
        host_of(&runner, curse),
        Some(AttachTarget::Player(P2)),
        "the Aura must enchant the attacking player"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::Attached { attachment_id, target }
                if *attachment_id == curse && *target == engine::types::ability::TargetRef::Player(P2)
        )),
        "the move is published as an Attached event to P2"
    );

    // Follow-on: P0 attacks the newly enchanted P2, who loses 2 life.
    runner.state_mut().combat = None;
    runner.state_mut().phase = Phase::PreCombatMain;
    let p2_life = life(&runner, P2);
    hand_turn_to(&mut runner, P0);
    runner
        .declare_attackers(&[(bears[0][0], AttackTarget::Player(P2))])
        .expect("P0 attacking the newly enchanted player");
    resolve_trigger_only(&mut runner);
    assert_eq!(
        life(&runner, P2),
        p2_life - 2,
        "the newly enchanted player is drained when its enchanter attacks it"
    );
}

/// Declining the "you may" leaves the Aura where it was. The prompt assertion is
/// the reach-guard that the trigger fired and asked.
#[test]
fn archnemesis_declined_attach_stays_on_the_enchanted_player() {
    let (mut runner, curse, bears) = setup_attacks_you(3, P1, 1);

    hand_turn_to(&mut runner, P2);
    runner
        .declare_attackers(&[(bears[2][0], AttackTarget::Player(P0))])
        .expect("P2 attacking the Aura's controller");
    assert!(
        pass_until_attach_prompt(&mut runner, curse),
        "the attach prompt appears before it can be declined"
    );
    answer_and_drain(&mut runner, curse, false);

    assert_eq!(
        host_of(&runner, curse),
        Some(AttachTarget::Player(P1)),
        "declining keeps the Aura on P1"
    );
}

/// CR 508.3e: each player who attacks you causes one trigger, however many
/// creatures they attack with — two attackers from P2 yield exactly one prompt.
#[test]
fn archnemesis_two_attackers_offer_one_attach() {
    let (mut runner, curse, bears) = setup_attacks_you(3, P1, 2);

    hand_turn_to(&mut runner, P2);
    runner
        .declare_attackers(&[
            (bears[2][0], AttackTarget::Player(P0)),
            (bears[2][1], AttackTarget::Player(P0)),
        ])
        .expect("two of P2's creatures attacking the Aura's controller");
    assert!(
        pass_until_attach_prompt(&mut runner, curse),
        "the attack offers the attach"
    );
    let (_, extra_prompts) = answer_and_drain(&mut runner, curse, true);
    assert_eq!(
        extra_prompts, 0,
        "one attack declaration offers exactly one attach"
    );
    assert_eq!(host_of(&runner, curse), Some(AttachTarget::Player(P2)));
}

/// "Attacks you" means the player, not your planeswalker (CR 508.3e):
/// attacking only P0's Jace Beleren offers no attach. The paired control on the
/// same board — attacking P0 — does prompt, so the negative is not vacuous.
#[test]
fn archnemesis_attacking_only_your_planeswalker_offers_no_attach() {
    for (attack_player, expect_prompt) in [(false, false), (true, true)] {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let curse = {
            let mut builder =
                scenario.add_enchantment_from_oracle(P0, "Archnemesis", ARCHNEMESIS_ORACLE);
            builder.from_oracle_text_with_keywords(&["Enchant"], ARCHNEMESIS_ORACLE);
            builder.with_subtypes(vec!["Aura"]);
            builder.id()
        };
        let jace = scenario
            .add_planeswalker_from_oracle(P0, "Jace Beleren", "Jace", 3, JACE_BELEREN_ORACLE)
            .id();
        let bear = scenario.add_creature(P2, "Grizzly Bears", 2, 2).id();
        let mut runner = scenario.build();
        attach_to_player(runner.state_mut(), curse, P1);
        evaluate_layers(runner.state_mut());
        reindex_object_triggers(runner.state_mut(), curse);
        assert_enchants_opponents(&runner, curse);

        let defender = if attack_player {
            AttackTarget::Player(P0)
        } else {
            AttackTarget::Planeswalker(jace)
        };
        hand_turn_to(&mut runner, P2);
        runner
            .declare_attackers(&[(bear, defender)])
            .expect("P2's attack declaration is legal");
        assert_eq!(
            pass_until_attach_prompt(&mut runner, curse),
            expect_prompt,
            "attacking the player: {attack_player}"
        );
        assert_eq!(
            host_of(&runner, curse),
            Some(AttachTarget::Player(P1)),
            "no attach has resolved yet (attacking the player: {attack_player})"
        );
    }
}

/// CR 701.3b: attaching an Aura to the player it already enchants does nothing.
/// Accepting still resolves cleanly, and no Attached event is published. The
/// `EffectResolved { Attach }` assertion is the reach-guard that the Attach
/// instruction actually ran.
#[test]
fn archnemesis_attach_to_the_already_enchanted_attacker_is_a_no_op() {
    let (mut runner, curse, bears) = setup_attacks_you(3, P2, 1);

    hand_turn_to(&mut runner, P2);
    runner
        .declare_attackers(&[(bears[2][0], AttackTarget::Player(P0))])
        .expect("the enchanted P2 attacking the Aura's controller");
    assert!(pass_until_attach_prompt(&mut runner, curse));
    let (events, _) = answer_and_drain(&mut runner, curse, true);

    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved { kind: EffectKind::Attach, source_id, subject: None }
                if *source_id == curse
        )),
        "the Attach instruction resolved, moving nothing; events: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, GameEvent::Attached { .. })),
        "re-attaching to the same player publishes no Attached event"
    );
    assert_eq!(host_of(&runner, curse), Some(AttachTarget::Player(P2)));
}

/// In a four-player game the Aura goes to whichever player attacked — here the
/// last seat, P3 — not to the first opponent or the defending player.
#[test]
fn archnemesis_attaches_to_a_non_first_opponent_who_attacks_you() {
    let (mut runner, curse, bears) = setup_attacks_you(4, P1, 1);

    hand_turn_to(&mut runner, P3);
    runner
        .declare_attackers(&[(bears[3][0], AttackTarget::Player(P0))])
        .expect("P3 attacking the Aura's controller");
    assert!(pass_until_attach_prompt(&mut runner, curse));
    answer_and_drain(&mut runner, curse, true);

    assert_eq!(
        host_of(&runner, curse),
        Some(AttachTarget::Player(P3)),
        "the Aura lands on the attacking player P3"
    );
}

/// CR 702.26b: a phased-out permanent is treated as though it doesn't exist and
/// can't be affected. P0 casts Teferi's Protection ("All permanents you control
/// phase out.") in response to the trigger, so its Archnemesis phases out while
/// the trigger is still on the stack. The trigger still resolves (CR 113.7a), but
/// the Aura must stay on P1, whether or not the impossible attach is offered.
#[test]
fn archnemesis_phased_out_by_the_trigger_stays_on_the_enchanted_player() {
    let (mut scenario, curse, bears) = attacks_you_scenario(3, 1);
    let protection = scenario
        .add_spell_to_hand_from_oracle(P0, "Teferi's Protection", true, TEFERIS_PROTECTION_ORACLE)
        .id();
    let mut runner = scenario.build();
    attach_to_player(runner.state_mut(), curse, P1);
    evaluate_layers(runner.state_mut());
    reindex_object_triggers(runner.state_mut(), curse);
    assert_enchants_opponents(&runner, curse);

    hand_turn_to(&mut runner, P2);
    runner
        .declare_attackers(&[(bears[2][0], AttackTarget::Player(P0))])
        .expect("P2 attacking the Aura's controller");
    assert!(
        !runner.state().stack.is_empty(),
        "the attack trigger is on the stack before Teferi's Protection resolves"
    );

    // P2 passes, P0 gets priority and casts Teferi's Protection in response.
    pass_to(&mut runner, P0);
    let mut events = runner.cast(protection).commit().events().to_vec();

    events.extend(resolve_accepting_any_attach_prompt(&mut runner, curse));
    assert!(
        runner.state().objects[&curse].is_phased_out(),
        "reach: Teferi's Protection phased the Aura out"
    );

    assert_eq!(
        host_of(&runner, curse),
        Some(AttachTarget::Player(P1)),
        "a phased-out Aura can't move to the attacking player"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, GameEvent::Attached { .. })),
        "the phased-out Aura publishes no Attached event; events: {events:?}"
    );
}

/// CR 400.7 + CR 113.7a: once the Aura leaves the battlefield, the card in the
/// graveyard is a new object — "this Aura" no longer exists to attach, so the
/// trigger resolves and attaches nothing. P0 destroys it with Disenchant in
/// response to the trigger. CR 608.2d makes attaching an impossible option, so
/// the test doesn't require the prompt the engine currently offers.
#[test]
fn archnemesis_that_left_the_battlefield_attaches_nothing() {
    let (mut scenario, curse, bears) = attacks_you_scenario(3, 1);
    let disenchant = scenario
        .add_spell_to_hand_from_oracle(P0, "Disenchant", true, DISENCHANT_ORACLE)
        .id();
    let mut runner = scenario.build();
    attach_to_player(runner.state_mut(), curse, P1);
    evaluate_layers(runner.state_mut());
    reindex_object_triggers(runner.state_mut(), curse);
    assert_enchants_opponents(&runner, curse);

    hand_turn_to(&mut runner, P2);
    runner
        .declare_attackers(&[(bears[2][0], AttackTarget::Player(P0))])
        .expect("P2 attacking the Aura's controller");
    assert!(
        !runner.state().stack.is_empty(),
        "the attack trigger is on the stack before the Aura leaves"
    );

    // P2 passes, P0 gets priority and destroys the Aura with Disenchant.
    pass_to(&mut runner, P0);
    let mut events = runner
        .cast(disenchant)
        .target_object(curse)
        .commit()
        .events()
        .to_vec();
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == disenchant),
        "Disenchant is on the stack above the trigger"
    );

    events.extend(resolve_accepting_any_attach_prompt(&mut runner, curse));

    assert_eq!(
        runner.state().objects[&curse].zone,
        Zone::Graveyard,
        "reach: Disenchant destroyed the Aura"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, GameEvent::Attached { .. })),
        "nothing is attached once the Aura has left; events: {events:?}"
    );
    assert!(
        runner.state().players.iter().all(|player| runner
            .state()
            .objects
            .values()
            .all(|obj| obj.attached_to != Some(AttachTarget::Player(player.id)))),
        "no player is enchanted after the Aura left the battlefield"
    );
}
