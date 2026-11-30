//! CR 508.1d + CR 510.2 + CR 608.2c: Silver Surfer, Galactus's Herald —
//! "Whenever Silver Surfer deals combat damage to a player, until the end of
//! your next turn, target creature attacks that player each combat if able."
//! "That player" is the combat-damaged player (TriggeringPlayer), not a
//! chosen player: binding ChosenPlayer { 0 } with no preceding choice falls
//! back to the ability controller, aiming the requirement at the wrong player.
//!
//! Drives the production pipeline end to end: verbatim Oracle text → combat
//! damage to P1 → trigger target selection → resolution grafts a P1-pinned
//! MustAttackDefender → the DeclareAttackers payload authority and legality
//! validator enforce it. REVERT-FAIL: with the ChosenPlayer binding the graft
//! pins P0 (controller fallback), whom the bears cannot attack, so the P1
//! assertions fail and the requirement evaporates.

use super::rules::{run_combat, GameScenario, Phase, P0, P1};
use engine::game::combat::{
    attacker_constraints_for_active_player, get_valid_attacker_ids, AttackTarget, CombatRequirement,
};
use engine::game::layers::evaluate_layers;
use engine::game::scenario::GameRunner;
use engine::types::ability::{ContinuousModification, TargetFilter, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::player::PlayerId;
use engine::types::statics::{RequiredDefender, StaticMode};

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
    let surfer = {
        let mut b = scenario.add_creature(P0, "Silver Surfer, Galactus's Herald", 4, 5);
        b.from_oracle_text_with_keywords(&["Flying"], SURFER_ORACLE);
        b.id()
    };
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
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

/// CR 508.1d enforcement through the production declare-attackers path: the
/// bears must attack P1 — attacking P1 commits, and declaring no attacker is
/// rejected (it is able to attack).
#[test]
fn surfer_requirement_enforced_at_declare_attackers() {
    let (mut runner, bears) = surfer_hits_p1_targeting_bears();

    // Park at declare-attackers with P0 active. The requirement lasts until
    // the end of P0's next turn, so it still binds on this turn; the
    // next-turn expiry axis is untouched by this fix.
    {
        let state = runner.state_mut();
        state.active_player = P0;
        state.priority_player = P0;
        state.phase = Phase::DeclareAttackers;
        state.layers_dirty.mark_full();
    }
    evaluate_layers(runner.state_mut());
    let valid = get_valid_attacker_ids(runner.state());
    assert!(
        valid.contains(&bears),
        "reach-guard: the bears are a valid attacker (the requirement is non-vacuous)"
    );
    runner.state_mut().waiting_for = WaitingFor::DeclareAttackers {
        player: P0,
        valid_attacker_ids: valid.clone(),
        valid_attack_targets: vec![AttackTarget::Player(P1)],
        valid_attack_targets_by_attacker: None,
        attacker_constraints: Default::default(),
    };

    // The payload authority surfaces P1 as the required defender.
    let constraints = attacker_constraints_for_active_player(runner.state(), &valid);
    let Some(CombatRequirement::MustAttack { defenders, .. }) = constraints.get(&bears) else {
        panic!(
            "expected a MustAttack requirement for the bears, got {:?}",
            constraints.get(&bears)
        );
    };
    assert_eq!(
        defenders,
        &vec![AttackTarget::Player(P1)],
        "the required defender must be P1, the damaged player"
    );

    // Attacking P1 satisfies CR 508.1d → commits.
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(bears, AttackTarget::Player(P1))],
            bands: vec![],
        })
        .expect("attacking P1 satisfies the requirement");
    assert!(
        runner.state().combat.is_some(),
        "the satisfying declaration must commit"
    );
}

/// The requirement binds: declining to attack with the bears is rejected.
#[test]
fn surfer_requirement_binds_declining_is_rejected() {
    let (mut runner, bears) = surfer_hits_p1_targeting_bears();
    {
        let state = runner.state_mut();
        state.active_player = P0;
        state.priority_player = P0;
        state.phase = Phase::DeclareAttackers;
        state.layers_dirty.mark_full();
    }
    evaluate_layers(runner.state_mut());
    let valid = get_valid_attacker_ids(runner.state());
    assert!(
        valid.contains(&bears),
        "reach-guard: the bears are a valid attacker (the requirement is non-vacuous)"
    );
    runner.state_mut().waiting_for = WaitingFor::DeclareAttackers {
        player: P0,
        valid_attacker_ids: valid,
        valid_attack_targets: vec![AttackTarget::Player(P1)],
        valid_attack_targets_by_attacker: None,
        attacker_constraints: Default::default(),
    };
    let empty = runner.act(GameAction::DeclareAttackers {
        attacks: vec![],
        bands: vec![],
    });
    assert!(
        empty.is_err(),
        "declaring no attacker leaves the requirement unmet — it still binds"
    );
}
