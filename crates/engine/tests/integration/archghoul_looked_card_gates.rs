//! Archghoul of Thraben — "Whenever this creature or another Zombie you
//! control dies, look at the top card of your library. If it's a Zombie card,
//! you may reveal it and put it into your hand. If you don't put the card
//! into your hand, you may put it into your graveyard." (CR 608.2c +
//! CR 205.3a/m).
//!
//! These tests drive the dies trigger through public combat and the
//! production zone-change and trigger pipeline and prove the Zombie check
//! reads the looked-at card, the hand move happens only on accept, and the
//! graveyard fallback appears exactly when the hand move did not happen.

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::actions::GameAction;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const ARCHGHOUL: &str = "Whenever this creature or another Zombie you control dies, look at the top card of your library. If it's a Zombie card, you may reveal it and put it into your hand. If you don't put the card into your hand, you may put it into your graveyard.";

struct ArchghoulBoard {
    archghoul: ObjectId,
    fodder: ObjectId,
    blocker: ObjectId,
    top_card: ObjectId,
}

fn setup(top_name: &str, top_is_zombie: bool) -> (GameRunner, ArchghoulBoard) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut archghoul =
        scenario.add_creature_from_oracle(P0, "Archghoul of Thraben", 3, 2, ARCHGHOUL);
    archghoul.with_subtypes(vec!["Zombie", "Cleric"]);
    let archghoul = archghoul.id();
    let mut fodder = scenario.add_creature(P0, "Fodder Zombie", 2, 2);
    fodder.with_subtypes(vec!["Zombie"]);
    let fodder = fodder.id();
    // Lethal vanilla blocker: mutual destruction with the 2/2 fodder.
    let blocker = scenario.add_vanilla(P1, 2, 2);
    // Library filler under the staged top card so draws never run dry.
    for i in 0..5 {
        scenario.add_card_to_library_top(P0, &format!("Library Filler {i}"));
    }
    for i in 0..5 {
        scenario.add_card_to_library_top(P1, &format!("P1 Filler {i}"));
    }
    let top_card = scenario.add_card_to_library_top(P0, top_name);
    let mut runner = scenario.build();
    if top_is_zombie {
        let state = runner.state_mut();
        let obj = state.objects.get_mut(&top_card).unwrap();
        obj.card_types
            .core_types
            .push(engine::types::card_type::CoreType::Creature);
        obj.card_types.subtypes.push("Zombie".to_string());
        obj.base_card_types = obj.card_types.clone();
    }
    (
        runner,
        ArchghoulBoard {
            archghoul,
            fodder,
            blocker,
            top_card,
        },
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Spell,
    Activated,
    Triggered,
    Other,
}

/// The stack, bottom to top, as (kind, source, controller).
fn stack(r: &GameRunner) -> Vec<(Kind, ObjectId, PlayerId)> {
    r.state()
        .stack
        .iter()
        .map(|entry| {
            let kind = match &entry.kind {
                StackEntryKind::Spell { .. } => Kind::Spell,
                StackEntryKind::ActivatedAbility { .. } => Kind::Activated,
                StackEntryKind::TriggeredAbility { .. } => Kind::Triggered,
                _ => Kind::Other,
            };
            (kind, entry.source_id, entry.controller)
        })
        .collect()
}

fn stack_triggers_from(r: &GameRunner, source: ObjectId) -> usize {
    stack(r)
        .iter()
        .filter(|(kind, src, _)| *kind == Kind::Triggered && *src == source)
        .count()
}

/// Kill the fodder in public combat (CR 508.1 attack, CR 509.1 block, CR 510.2
/// damage) and drive until the trigger's first optional prompt opens — left
/// open for the test body — or to quiescence when no prompt opens
/// (empty library). The fodder attacks alone so its death is the only trigger
/// event (Archghoul stays home). Returns the most Archghoul triggers ever
/// simultaneously observed on the stack (CR 603.3).
///
/// The watch loop drives THROUGH the damage step itself and records the stack
/// at the top of every iteration, so the prompt-break path cannot skip the
/// observation.
fn kill_fodder_in_combat(
    runner: &mut GameRunner,
    fodder: ObjectId,
    blocker: ObjectId,
    archghoul: ObjectId,
) -> usize {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(fodder, AttackTarget::Player(P1))])
        .expect("fodder attacks");
    let mut blocked = false;
    for _ in 0..20 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .declare_blockers(&[(blocker, fodder)])
                    .expect("vanilla blocks the fodder");
                blocked = true;
                break;
            }
            other => panic!("unexpected combat pause, got {other:?}"),
        }
    }
    assert!(blocked, "never reached the declare blockers step");
    let mut max_triggers = 0;
    let mut saw_death = false;
    for _ in 0..60 {
        max_triggers = max_triggers.max(stack_triggers_from(runner, archghoul));
        if matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ) {
            return max_triggers;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => runner.pass_both_players(),
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            other => panic!("unexpected resolution pause, got {other:?}"),
        }
        saw_death |= runner.state().objects[&fodder].zone == Zone::Graveyard;
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && saw_death
        {
            return max_triggers;
        }
    }
    panic!("trigger never resolved");
}

fn assert_optional_prompt(runner: &GameRunner, what: &str) {
    match &runner.state().waiting_for {
        WaitingFor::OptionalEffectChoice { player, .. } => {
            assert_eq!(
                *player, P0,
                "expected {what} optional prompt for P0, got {player:?}"
            );
        }
        other => panic!("expected {what} optional prompt, got {other:?}"),
    }
}

fn accept(runner: &mut GameRunner) {
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept");
    runner.advance_until_stack_empty();
}

fn decline(runner: &mut GameRunner) {
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline");
    runner.advance_until_stack_empty();
}

fn assert_resolved_cleanly(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty(),
        "trigger resolves cleanly, got {:?}",
        runner.state().waiting_for
    );
}

/// A Zombie on top: accepting the reveal puts it into hand and the graveyard
/// fallback never appears.
#[test]
fn archghoul_accept_puts_zombie_into_hand() {
    let (mut runner, board) = setup("Top Zombie", true);
    let max_triggers =
        kill_fodder_in_combat(&mut runner, board.fodder, board.blocker, board.archghoul);
    assert!(
        max_triggers >= 1,
        "the combat death queues the Archghoul trigger onto the stack"
    );

    assert_optional_prompt(&runner, "reveal-and-hand");
    accept(&mut runner);
    assert_resolved_cleanly(&runner);

    assert!(
        runner.state().players[0].hand.contains(&board.top_card),
        "accepted Zombie is in hand"
    );
    assert!(
        !runner.state().players[0]
            .graveyard
            .contains(&board.top_card),
        "nothing falls through to the graveyard"
    );
}

/// A Zombie on top: declining the reveal offers the graveyard instead.
#[test]
fn archghoul_decline_offers_graveyard() {
    let (mut runner, board) = setup("Top Zombie", true);
    let max_triggers =
        kill_fodder_in_combat(&mut runner, board.fodder, board.blocker, board.archghoul);
    assert!(
        max_triggers >= 1,
        "the combat death queues the Archghoul trigger onto the stack"
    );

    assert_optional_prompt(&runner, "reveal-and-hand");
    decline(&mut runner);

    assert_optional_prompt(&runner, "graveyard fallback");
    accept(&mut runner);
    assert_resolved_cleanly(&runner);

    assert!(
        runner.state().players[0]
            .graveyard
            .contains(&board.top_card),
        "declined Zombie goes to the graveyard"
    );
    assert!(
        !runner.state().players[0].hand.contains(&board.top_card),
        "declined Zombie is not in hand"
    );
}

/// A non-Zombie on top: no reveal is offered and the card may go straight to
/// the graveyard — never to the hand.
#[test]
fn archghoul_non_zombie_skips_hand_for_graveyard() {
    let (mut runner, board) = setup("Top Non-Zombie", false);
    let max_triggers =
        kill_fodder_in_combat(&mut runner, board.fodder, board.blocker, board.archghoul);
    assert!(
        max_triggers >= 1,
        "the combat death queues the Archghoul trigger onto the stack"
    );

    assert_optional_prompt(&runner, "graveyard fallback");
    accept(&mut runner);
    assert_resolved_cleanly(&runner);

    assert!(
        runner.state().players[0]
            .graveyard
            .contains(&board.top_card),
        "non-Zombie goes to the graveyard"
    );
    assert!(
        !runner.state().players[0].hand.contains(&board.top_card),
        "non-Zombie is never put into hand"
    );
}

/// CR 702.73a + CR 205.3m: "If it's a Zombie card" must match a noncreature
/// Kindred Instant with changeling (Nameless Inversion), not only creatures.
#[test]
fn archghoul_offers_changeling_kindred_instant() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut archghoul =
        scenario.add_creature_from_oracle(P0, "Archghoul of Thraben", 3, 2, ARCHGHOUL);
    archghoul.with_subtypes(vec!["Zombie", "Cleric"]);
    let archghoul = archghoul.id();
    let mut fodder = scenario.add_creature(P0, "Fodder Zombie", 2, 2);
    fodder.with_subtypes(vec!["Zombie"]);
    let fodder = fodder.id();
    let blocker = scenario.add_vanilla(P1, 2, 2);
    for i in 0..5 {
        scenario.add_card_to_library_top(P0, &format!("Library Filler {i}"));
    }
    for i in 0..5 {
        scenario.add_card_to_library_top(P1, &format!("P1 Filler {i}"));
    }
    let nameless = scenario.add_card_to_library_top(P0, "Nameless Inversion");
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = vec!["Zombie".to_string(), "Shapeshifter".to_string()];
    {
        let obj = runner.state_mut().objects.get_mut(&nameless).unwrap();
        obj.card_types.core_types = vec![
            engine::types::card_type::CoreType::Kindred,
            engine::types::card_type::CoreType::Instant,
        ];
        obj.card_types.subtypes = vec!["Shapeshifter".to_string()];
        obj.keywords
            .push(engine::types::keywords::Keyword::Changeling);
        obj.base_card_types = obj.card_types.clone();
        obj.base_keywords = obj.keywords.clone();
    }

    let max_triggers = kill_fodder_in_combat(&mut runner, fodder, blocker, archghoul);
    assert!(
        max_triggers >= 1,
        "the combat death queues the Archghoul trigger onto the stack"
    );
    assert_optional_prompt(&runner, "reveal-and-hand for Nameless Inversion");
    accept(&mut runner);
    assert_resolved_cleanly(&runner);
    assert!(
        runner.state().players[0].hand.contains(&nameless),
        "changeling Kindred instant counts as a Zombie card and is put into hand"
    );
}

/// CR 608.2d: With an empty library, nothing was looked at, so the optional
/// `LastRevealed` graveyard fallback must not prompt.
#[test]
fn archghoul_empty_library_skips_graveyard_prompt() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut archghoul =
        scenario.add_creature_from_oracle(P0, "Archghoul of Thraben", 3, 2, ARCHGHOUL);
    archghoul.with_subtypes(vec!["Zombie", "Cleric"]);
    let archghoul = archghoul.id();
    let mut fodder = scenario.add_creature(P0, "Fodder Zombie", 2, 2);
    fodder.with_subtypes(vec!["Zombie"]);
    let fodder = fodder.id();
    let blocker = scenario.add_vanilla(P1, 2, 2);
    for i in 0..5 {
        scenario.add_card_to_library_top(P1, &format!("P1 Filler {i}"));
    }
    let mut runner = scenario.build();
    runner.state_mut().players[0].library.clear();

    let max_triggers = kill_fodder_in_combat(&mut runner, fodder, blocker, archghoul);
    assert!(
        max_triggers >= 1,
        "the combat death queues the Archghoul trigger onto the stack"
    );
    assert_resolved_cleanly(&runner);
    assert!(
        runner.state().last_revealed_ids.is_empty(),
        "empty library publishes no looked-at card"
    );
}
