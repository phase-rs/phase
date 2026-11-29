//! Jasmine Boreal of the Seven — runtime witness for the blocking restriction
//! "Creatures you control with no abilities can't be blocked by creatures with
//! abilities."
//!
//! CR 509.1a: the defending player declares blockers, and each declared blocker
//!   becomes blocking the attacker it was assigned to.
//! CR 509.1b: a declared blocker must satisfy every restriction on the attacker.
//!   Jasmine's static prohibits a blocker that has an ability from blocking a
//!   creature the source's controller controls that has no abilities; a blocker
//!   with no abilities is still legal. The parser must therefore read "with
//!   abilities" as `Not(HasNoAbilities)`, not drop the qualifier (which would
//!   prohibit every blocker).
//!
//! Verbatim printed Oracle text (MTGJSON AtomicCards):
//! "{T}: Add {G}{W}. Spend this mana only to cast creature spells with no
//! abilities.
//! Creatures you control with no abilities can't be blocked by creatures with
//! abilities."

use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db as load_db;

fn db() -> &'static CardDatabase {
    load_db().expect("the committed integration card fixture is present")
}

/// Pass priority (or drain a trigger-ordering prompt) until `stop` holds.
fn drive_to(runner: &mut GameRunner, stop: impl Fn(&GameRunner) -> bool) {
    for _ in 0..64 {
        if stop(runner) {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order triggers");
            }
            other => panic!("unexpected prompt while advancing: {other:?}"),
        }
    }
    panic!("the game never reached the expected step");
}

fn advance_to_declare_attackers(runner: &mut GameRunner) {
    drive_to(runner, |r| {
        matches!(r.state().waiting_for, WaitingFor::DeclareAttackers { .. })
    });
}

fn advance_to_declare_blockers(runner: &mut GameRunner) {
    drive_to(runner, |r| {
        matches!(r.state().waiting_for, WaitingFor::DeclareBlockers { .. })
    });
}

/// CR 509.1b: a blocker with no abilities may block a no-abilities attacker.
/// This is the assertion that fails when the parser drops "with abilities" from
/// the blocker filter (the filter then matches every creature, so this block is
/// rejected).
#[test]
fn vanilla_blocker_may_block_the_protected_attacker() {
    let db = db();

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Jasmine Boreal of the Seven", Zone::Battlefield, db);
    let attacker = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let blocker = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);

    let mut runner = scenario.build();
    advance_to_declare_attackers(&mut runner);
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("P0 attacks with Grizzly Bears");
    advance_to_declare_blockers(&mut runner);
    runner
        .declare_blockers(&[(blocker, attacker)])
        .expect("a creature with no abilities may block the protected attacker (CR 509.1b)");
}

/// CR 509.1b: a blocker WITH an ability is prohibited from blocking the
/// no-abilities attacker. Llanowar Elves has the printed mana ability "{T}: Add
/// {G}."
///
/// P1 also controls a Grizzly Bears so a legal block exists: with no legal
/// blocker at all the engine correctly skips the DeclareBlockers prompt and the
/// unblocked attack ends the game. The prompt payload built from the engine's
/// own pair-legality sweep must therefore offer the Bears and omit the Elves;
/// declaring the Elves pair directly is then rejected, and the rejected action
/// (restored to its pre-action snapshot) leaves the prompt pending so the legal
/// declaration can still be made.
#[test]
fn ability_blocker_is_rejected_by_jasmine() {
    let db = db();

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Jasmine Boreal of the Seven", Zone::Battlefield, db);
    let attacker = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let legal_blocker = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let illegal_blocker = scenario.add_real_card(P1, "Llanowar Elves", Zone::Battlefield, db);

    let mut runner = scenario.build();
    advance_to_declare_attackers(&mut runner);
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("P0 attacks with Grizzly Bears");
    advance_to_declare_blockers(&mut runner);

    let valid_blocker_ids = match runner.state().waiting_for.clone() {
        WaitingFor::DeclareBlockers {
            valid_blocker_ids, ..
        } => valid_blocker_ids,
        other => panic!("expected the DeclareBlockers prompt, got {other:?}"),
    };
    assert!(
        valid_blocker_ids.contains(&legal_blocker),
        "the no-abilities Bears must be offered as a blocker, got {valid_blocker_ids:?}"
    );
    assert!(
        !valid_blocker_ids.contains(&illegal_blocker),
        "the ability-bearing Elves must not be offered, got {valid_blocker_ids:?}"
    );

    let error = runner
        .declare_blockers(&[(illegal_blocker, attacker)])
        .expect_err("a creature with an ability must not block the protected attacker");
    assert!(
        error
            .to_string()
            .contains("can't be blocked by this creature"),
        "expected the blocking-restriction rejection, got: {error}"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ),
        "the rejected declaration must leave the prompt pending, got {:?}",
        runner.state().waiting_for
    );
    runner
        .declare_blockers(&[(legal_blocker, attacker)])
        .expect("the abilityless Bears may block the protected attacker (CR 509.1b)");
}

/// CR 509.1b control: without Jasmine on the battlefield the same Llanowar
/// Elves block is legal, so the rejection above is caused by the restriction
/// and not by an unrelated blocker-legality rule.
#[test]
fn without_jasmine_the_same_block_is_legal() {
    let db = db();

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let blocker = scenario.add_real_card(P1, "Llanowar Elves", Zone::Battlefield, db);

    let mut runner = scenario.build();
    advance_to_declare_attackers(&mut runner);
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("P0 attacks with Grizzly Bears");
    advance_to_declare_blockers(&mut runner);
    runner
        .declare_blockers(&[(blocker, attacker)])
        .expect("without Jasmine the Elves block is legal");
}

/// CR 509.1b sibling negative: Jasmine's restriction applies only to creatures
/// its controller controls that have NO abilities. An attacking Llanowar Elves
/// is outside the affected population, so an ability blocker may block it.
#[test]
fn jasmine_does_not_protect_an_attacker_with_abilities() {
    let db = db();

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Jasmine Boreal of the Seven", Zone::Battlefield, db);
    let attacker = scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
    let blocker = scenario.add_real_card(P1, "Llanowar Elves", Zone::Battlefield, db);

    let mut runner = scenario.build();
    advance_to_declare_attackers(&mut runner);
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("P0 attacks with Llanowar Elves");
    advance_to_declare_blockers(&mut runner);
    runner
        .declare_blockers(&[(blocker, attacker)])
        .expect("the restriction does not cover an attacker that has abilities");
}

/// CR 509.1b: the restriction asks whether the blocker HAS an ability.
/// CR 701.19a: a resolving Regenerate creates a one-shot shield — an effect on
/// the permanent (CR 611.2c), not an ability it has — so the shield must not
/// turn a vanilla creature into an "ability-bearing" blocker for Jasmine.
///
/// Verbatim printed Oracle text (MTGJSON AtomicCards): Regenerate — {1}{G}
/// Instant — "Regenerate target creature. (The next time that creature would
/// be destroyed this turn, instead tap it, remove it from combat, and heal all
/// damage on it.)"
#[test]
fn regenerate_shield_does_not_make_blocker_have_abilities() {
    let db = db();

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Jasmine Boreal of the Seven", Zone::Battlefield, db);
    let attacker = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let shielded = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let unshielded = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let elves = scenario.add_real_card(P1, "Llanowar Elves", Zone::Battlefield, db);
    let regenerate = scenario.add_real_card(P1, "Regenerate", Zone::Hand, db);
    // Production-like funding: P1 taps two real Forests for {1}{G}.
    scenario.add_real_card(P1, "Forest", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Forest", Zone::Battlefield, db);

    let mut runner = scenario.build();
    advance_to_declare_attackers(&mut runner);
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("P0 attacks with Grizzly Bears");

    // CR 508.2 + CR 117.3d: after declaring attackers the active player (P0) receives
    // priority; exactly one pass hands it to P1, who may cast the instant in
    // this step.
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes after declaring attackers");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    assert!(
        runner.state().stack.is_empty(),
        "the declare-attackers announcement is over"
    );

    let _ = runner.cast(regenerate).target_object(shielded).resolve();

    // Reach guards: the spell resolved, and its shield sits on P1's Bears as a
    // resolution-origin rule effect (CR 611.2c), leaving its other ability
    // kinds empty.
    assert_eq!(
        runner.state().objects[&regenerate].zone,
        Zone::Graveyard,
        "reach guard: Regenerate resolved"
    );
    {
        let bears = &runner.state().objects[&shielded];
        assert_eq!(bears.zone, Zone::Battlefield, "the target stayed");
        assert_eq!(
            bears.replacement_definitions.len(),
            1,
            "reach guard: the resolved Regenerate installed its shield"
        );
        assert!(
            bears
                .replacement_definitions
                .iter_all()
                .all(|def| def.is_resolution_installed()),
            "reach guard: the shield is resolution-installed, not a printed replacement"
        );
        assert!(bears.abilities.is_empty(), "Grizzly Bears has no abilities");
        assert!(bears.trigger_definitions.is_empty());
        assert!(bears.keywords.is_empty());
    }
    assert!(
        runner.state().objects[&unshielded]
            .replacement_definitions
            .is_empty(),
        "control: the unshielded Bears carries no replacement"
    );

    advance_to_declare_blockers(&mut runner);
    let valid_blocker_ids = match runner.state().waiting_for.clone() {
        WaitingFor::DeclareBlockers {
            valid_blocker_ids, ..
        } => valid_blocker_ids,
        other => panic!("expected the DeclareBlockers prompt, got {other:?}"),
    };
    assert!(
        valid_blocker_ids.contains(&shielded),
        "the shielded no-abilities Bears must be offered as a blocker, got {valid_blocker_ids:?}"
    );
    assert!(
        valid_blocker_ids.contains(&unshielded),
        "the unshielded Bears must be offered as a blocker, got {valid_blocker_ids:?}"
    );
    assert!(
        !valid_blocker_ids.contains(&elves),
        "the ability-bearing Elves must not be offered, got {valid_blocker_ids:?}"
    );

    let error = runner
        .declare_blockers(&[(elves, attacker)])
        .expect_err("the shield does not lift Jasmine's restriction on the Elves");
    assert!(
        error
            .to_string()
            .contains("can't be blocked by this creature"),
        "expected the blocking-restriction rejection, got: {error}"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ),
        "the rejected declaration must leave the prompt pending, got {:?}",
        runner.state().waiting_for
    );

    runner
        .declare_blockers(&[(shielded, attacker)])
        .expect("a regeneration shield grants no ability, so the Bears may block (CR 509.1b)");
}
