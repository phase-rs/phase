//! CR 508.1d + CR 510.2 + CR 608.2c: Silver Surfer, Galactus's Herald —
//! "Whenever Silver Surfer deals combat damage to a player, until the end of
//! your next turn, target creature attacks that player each combat if able."
//! "That player" is the combat-damaged player (TriggeringPlayer), not a
//! chosen player: binding ChosenPlayer { 0 } with no preceding choice falls
//! back to the ability controller, aiming the requirement at the wrong player.
//!
//! Drives the production pipeline end to end through normal play: verbatim
//! Oracle text → combat damage to P1 → trigger target selection → resolution
//! grafts a P1-pinned MustAttackDefender → P1's combat passes → P0's next
//! combat arrives via the live transition, and the engine-issued
//! DeclareAttackers prompt plus the declaration validator enforce the
//! requirement. REVERT-FAIL: with the ChosenPlayer binding the graft
//! pins P0 (controller fallback), whom the bears cannot attack, so the P1
//! assertions fail and the requirement evaporates.

use super::rules::{run_combat, GameScenario, Phase, P0, P1};
use engine::game::combat::{AttackTarget, CombatRequirement};
use engine::game::scenario::GameRunner;
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ContinuousModification, TargetFilter, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::player::PlayerId;
use engine::types::statics::{RequiredDefender, StaticMode};
use engine::types::zones::Zone;

/// Silver Surfer, Galactus's Herald — verbatim Oracle text (Scryfall).
const SURFER_ORACLE: &str = concat!(
    "Flying\n",
    "When Silver Surfer enters, you may search your library for a card named ",
    "Galactus, Devourer of Worlds, reveal it, put it into your hand, then shuffle.\n",
    "Whenever Silver Surfer deals combat damage to a player, until the end of ",
    "your next turn, target creature attacks that player each combat if able.",
);

fn setup() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let surfer = scenario
        .add_creature(P0, "Silver Surfer, Galactus's Herald", 4, 5)
        .as_legendary()
        .with_subtypes(vec!["Alien", "Hero"])
        .with_mana_cost(ManaCost::generic(5))
        .from_oracle_text_with_keywords(&["Flying"], SURFER_ORACLE)
        .id();
    let db = crate::support::shared_card_db().expect("printed Grizzly Bears fixture");
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    // Stock both libraries: the live-flow tests play through P1's turn and
    // into P0's next turn, and an empty library loses the game at the draw
    // step (CR 104.3c).
    for i in 0..3 {
        scenario.add_card_to_library_top(P0, &format!("P0 Lib Card {i}"));
        scenario.add_card_to_library_top(P1, &format!("P1 Lib Card {i}"));
    }
    (scenario.build(), surfer, bears)
}

/// Read back the installed forced-attack graft on `member`: the pinned
/// required-defender player. Panics unless the member carries exactly one
/// per-object MustAttackDefender graft.
fn grafted_defender(runner: &GameRunner, member: ObjectId) -> PlayerId {
    let state = runner.state();
    let defender = state
        .transient_continuous_effects
        .iter()
        .filter(|ce| ce.affected == TargetFilter::SpecificObject { id: member })
        .flat_map(|ce| ce.modifications.iter())
        .find_map(|m| match m {
            ContinuousModification::AddStaticMode {
                mode: StaticMode::MustAttackDefender { defender },
            } => Some(defender.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("member {member:?} gets its own graft"));
    let RequiredDefender::Fixed { player } = defender else {
        panic!("member {member:?} defender must be a fixed player, got {defender:?}");
    };
    player
}

/// Surfer damages P1, the trigger targets the bears, the trigger resolves.
/// Returns the runner with the requirement installed and the stack empty.
fn surfer_hits_p1_targeting_bears() -> (GameRunner, ObjectId) {
    let (mut runner, surfer, bears) = setup();
    let p1_before = runner.state().players[P1.0 as usize].life;

    run_combat(&mut runner, vec![surfer], vec![]);

    // Reach-guard: combat actually happened — Surfer dealt 4 to P1.
    assert_eq!(
        runner.state().players[P1.0 as usize].life,
        p1_before - 4,
        "Surfer must deal 4 combat damage to P1"
    );

    // The damage trigger announces its "target creature" slot as it goes on
    // the stack (CR 603.3d + CR 601.2c); answer it with the bears.
    for _ in 0..16 {
        match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected waiting state: {other:?}"),
        }
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. }
        ),
        "the damage trigger must ask for its target, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bears)),
        })
        .expect("choosing the bears must be accepted");
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty(), "the trigger must resolve");
    (runner, bears)
}

/// Play through to P0's next declare-attackers step through normal play.
/// P1 controls nothing, so P1's attackerless combat auto-resolves with no
/// prompt and the advance lands directly at P0's next combat. Returns parked
/// at the live engine-issued DeclareAttackers prompt with P0 active; the
/// Surfer requirement (until the end of P0's next turn) still binds.
fn surfer_hits_p1_then_live_p0_combat() -> (GameRunner, ObjectId) {
    let (mut runner, bears) = surfer_hits_p1_targeting_bears();
    let start_turn = runner.state().turn_number;

    runner.advance_to_combat();
    assert_eq!(
        runner.state().turn_number,
        start_turn + 2,
        "a full round (P1's turn, then P0's) must pass, got {:?} in turn {}",
        runner.state().waiting_for,
        runner.state().turn_number
    );
    assert_eq!(
        runner.state().active_player,
        P0,
        "the combat must be P0's next turn"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, .. } if player == P0
        ),
        "expected P0's live DeclareAttackers prompt, got {:?}",
        runner.state().waiting_for
    );
    (runner, bears)
}

/// The installed requirement names P1 (the damaged player) — not P0 (the
/// controller fallback the ChosenPlayer misbinding produced).
#[test]
fn surfer_damage_requirement_names_the_damaged_player() {
    let (runner, bears) = surfer_hits_p1_targeting_bears();
    assert_eq!(
        grafted_defender(&runner, bears),
        P1,
        "the requirement must name P1, the damaged player"
    );
}

/// CR 508.1d enforcement through the live declare-attackers path: the
/// engine-issued prompt names P1 for the bears, and attacking P1 commits
/// with the bears recorded on P1.
#[test]
fn surfer_requirement_enforced_at_declare_attackers() {
    let (mut runner, bears) = surfer_hits_p1_then_live_p0_combat();

    // Read the requirement from the live engine-issued prompt payload.
    let WaitingFor::DeclareAttackers {
        valid_attacker_ids,
        attacker_constraints,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the live DeclareAttackers prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(
        valid_attacker_ids.contains(&bears),
        "reach-guard: the bears are a valid attacker (the requirement is non-vacuous)"
    );
    let Some(CombatRequirement::MustAttack { defenders, .. }) = attacker_constraints.get(&bears)
    else {
        panic!(
            "expected a MustAttack requirement for the bears, got {:?}",
            attacker_constraints.get(&bears)
        );
    };
    assert_eq!(
        defenders,
        &vec![AttackTarget::Player(P1)],
        "the required defender must be P1, the damaged player"
    );

    // Attacking P1 satisfies CR 508.1d → commits with the bears on P1.
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(bears, AttackTarget::Player(P1))],
            bands: vec![],
        })
        .expect("attacking P1 satisfies the requirement");
    let combat = runner
        .state()
        .combat
        .as_ref()
        .expect("the satisfying declaration must commit combat");
    assert!(
        combat
            .attackers
            .iter()
            .any(|a| a.object_id == bears && a.attack_target == AttackTarget::Player(P1)),
        "the committed declaration must record the bears attacking P1, got {:?}",
        combat
            .attackers
            .iter()
            .map(|a| (a.object_id, a.attack_target))
            .collect::<Vec<_>>()
    );
}

/// The requirement binds: omitting the bears is rejected with the specific
/// CR 508.1d maximum-requirement error (0 obeyed, 1 obtainable).
#[test]
fn surfer_requirement_binds_declining_is_rejected() {
    let (mut runner, _) = surfer_hits_p1_then_live_p0_combat();
    let err = runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![],
            bands: vec![],
        })
        .expect_err("declaring no attacker leaves the requirement unmet");
    assert!(
        format!("{err:?}").contains(
            "Declaration obeys 0 attack requirement(s) but 1 are obtainable \
             without paying a cost (CR 508.1d)"
        ),
        "want the specific 508.1d maximum-requirement rejection, got {err:?}"
    );
}
