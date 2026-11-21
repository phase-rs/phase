//! Protection from a typed object quality: "protection from non-Spirit
//! creatures", "from God creatures", "from legendary creatures", "from snow",
//! "from non-Human creatures", "from creatures your opponents control".
//!
//! CR 702.16a: protection from a quality is protection from every object with
//! that quality. CR 702.16f: a creature with protection from a quality can't be
//! blocked by creatures with it; CR 702.16b: it can't be the target of spells or
//! abilities from sources with it. These printed cards' qualities used to stay
//! the parser's raw `ProtectionTarget::CardType(<text>)` catch-all, which the
//! matcher cannot read, so each card protected from nothing. They now lower to a
//! typed `ProtectionTarget::Filter` the matcher reads from the protection source.
//!
//! Every witness drives the public actions of printed cards from the committed
//! card fixture (`add_real_card`): attackers are declared, blockers are offered
//! by the engine's `DeclareBlockers` prompt (actor and options asserted), an
//! illegal block is refused, a legal one is accepted; abilities are activated
//! and the `TargetSelection` prompt's legal targets are asserted. A control run
//! with the same blockers against an unprotected attacker proves each exclusion
//! comes from the protection and not from the blocker.

use std::collections::HashMap;

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// The prompt P1 gets after P0 attacks: which of P1's creatures the engine
/// offers as a blocker for which attacker.
fn block_options(runner: &GameRunner) -> HashMap<ObjectId, Vec<ObjectId>> {
    let WaitingFor::DeclareBlockers {
        player,
        valid_block_targets,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "P0's attack must open the declare-blockers prompt, got {}",
            runner.waiting_for_kind()
        );
    };
    assert_eq!(player, P1, "the defending player declares blockers");
    valid_block_targets
}

/// Nothing is left on the stack and a player has priority: the scenario ran to a boundary and is not suspended mid-way.
fn assert_settled(runner: &GameRunner) {
    assert!(
        runner.state().stack.is_empty(),
        "the stack must be empty, got {:?}",
        runner.state().stack
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the game must be waiting for priority, got {}",
        runner.waiting_for_kind()
    );
}

/// Attack P1 with `attacker_name` (P0's creature on the battlefield) while P1
/// holds `blockers`, and return, for each blocker in order, whether the engine
/// offered it as a blocker of the attacker. `before_combat` runs in P0's first
/// main phase with the runner (a spell to cast, say).
fn who_may_block(
    attacker_name: &str,
    blockers: &[&str],
    spells_in_hand: &[&str],
    before_combat: impl FnOnce(&mut GameRunner, &[ObjectId]),
) -> (Vec<bool>, GameRunner, ObjectId, Vec<ObjectId>) {
    let Some(db) = shared_card_db() else {
        panic!("the committed integration card fixture is required");
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_real_card(P0, attacker_name, Zone::Battlefield, db);
    for _ in 0..2 {
        scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
    }
    let spells: Vec<ObjectId> = spells_in_hand
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Hand, db))
        .collect();
    let blocker_ids: Vec<ObjectId> = blockers
        .iter()
        .map(|name| scenario.add_real_card(P1, name, Zone::Battlefield, db))
        .collect();
    let mut runner = scenario.build();
    before_combat(&mut runner, &spells);
    assert_settled(&runner);
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("P0 declares the attack");
    // CR 508.2 + CR 117.3a: players pass priority in the declare-attackers step
    // before the declare-blockers step begins.
    for _ in 0..4 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("a player passes priority in the declare-attackers step");
    }
    let options = block_options(&runner);
    let may_block = blocker_ids
        .iter()
        .map(|blocker| {
            options
                .get(blocker)
                .is_some_and(|attackers| attackers.contains(&attacker))
        })
        .collect();
    (may_block, runner, attacker, blocker_ids)
}

/// Run the witness: the unprotected `control` attacker may be blocked by every
/// listed creature (so no exclusion below is the blocker's own restriction),
/// and the protected attacker may be blocked exactly by those marked `true`.
/// An excluded blocker's declaration is refused and leaves the prompt open; a
/// permitted one is accepted and the combat settles.
fn assert_protection_from_blockers(
    protected: &str,
    control: &str,
    blockers: &[(&str, bool)],
    spells_in_hand: &[&str],
    before_combat: impl Fn(&mut GameRunner, &[ObjectId]) + Copy,
) {
    let names: Vec<&str> = blockers.iter().map(|(name, _)| *name).collect();

    let (control_options, mut control_runner, control_attacker, control_blockers) =
        who_may_block(control, &names, &[], |_, _| {});
    assert_eq!(
        control_options,
        vec![true; names.len()],
        "reach guard: {control} has no protection, so every listed creature may block it"
    );
    control_runner
        .declare_blockers(&[(control_blockers[0], control_attacker)])
        .expect("an unprotected attacker may be blocked");

    let (options, mut runner, attacker, blocker_ids) =
        who_may_block(protected, &names, spells_in_hand, before_combat);
    let expected: Vec<bool> = blockers.iter().map(|(_, may)| *may).collect();
    assert_eq!(
        options, expected,
        "the engine's block options against {protected} for {names:?}"
    );

    let (allowed, refused): (Vec<_>, Vec<_>) = blockers
        .iter()
        .zip(&blocker_ids)
        .partition(|((_, may), _)| *may);
    assert!(
        !allowed.is_empty() && !refused.is_empty(),
        "each witness has a creature that may block and one that may not"
    );
    let (_, refused_id) = refused[0];
    runner
        .declare_blockers(&[(*refused_id, attacker)])
        .expect_err("protection makes the block illegal (CR 702.16f)");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ),
        "a refused block leaves the declare-blockers prompt open"
    );
    let (_, allowed_id) = allowed[0];
    runner
        .declare_blockers(&[(*allowed_id, attacker)])
        .expect("a creature without the quality may still block");
    runner.combat_damage();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
}

#[test]
fn harbinger_of_spring_refuses_non_spirit_blockers() {
    // "Protection from non-Spirit creatures" (keyword line). Spectral Sailor is
    // a Spirit Pirate; Mistwalker is a Changeling (every creature type, CR
    // 702.73a) and so counts as a Spirit (CR 205.3m); Grizzly Bears is no Spirit.
    assert_protection_from_blockers(
        "Harbinger of Spring",
        "Grizzly Bears",
        &[
            ("Grizzly Bears", false),
            ("Spectral Sailor", true),
            ("Mistwalker", true),
        ],
        &[],
        |_, _| {},
    );
}

#[test]
fn sigrid_refuses_god_blockers() {
    // "First strike, protection from God creatures". Hazoret the Fervent is a
    // God creature that is always a creature (a devotion God could be built
    // only by seeding five blue permanents).
    assert_protection_from_blockers(
        "Sigrid, God-Favored",
        "Grizzly Bears",
        &[("Hazoret the Fervent", false), ("Grizzly Bears", true)],
        &[],
        |_, _| {},
    );
}

#[test]
fn tsabo_tavoc_refuses_legendary_blockers() {
    // "First strike, protection from legendary creatures": the supertype
    // (CR 205.4a) is read live from the blocker.
    assert_protection_from_blockers(
        "Tsabo Tavoc",
        "Grizzly Bears",
        &[("Hazoret the Fervent", false), ("Grizzly Bears", true)],
        &[],
        |_, _| {},
    );
}

#[test]
fn ronom_hulk_refuses_snow_blockers() {
    // "Protection from snow": a quality that is only a supertype (CR 205.4g).
    assert_protection_from_blockers(
        "Ronom Hulk",
        "Grizzly Bears",
        &[("Icehide Troll", false), ("Grizzly Bears", true)],
        &[],
        |_, _| {},
    );
}

/// `attacker` (P0) is blocked by `blocker` (P1) and combat damage is dealt; returns the
/// damage marked on the blocker afterwards.
fn damage_marked_on_blocker(attacker_name: &str, blocker_name: &str) -> u32 {
    let (may_block, mut runner, attacker, blockers) =
        who_may_block(attacker_name, &[blocker_name], &[], |_, _| {});
    assert_eq!(
        may_block,
        vec![true],
        "reach guard: {blocker_name} may block {attacker_name}"
    );
    runner
        .declare_blockers(&[(blockers[0], attacker)])
        .expect("the block is legal");
    runner.combat_damage();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    runner.state().objects[&blockers[0]].damage_marked
}

#[test]
fn ronom_hulk_takes_no_combat_damage_from_a_snow_creature() {
    // CR 702.16e: damage that would be dealt to a permanent by a source with the
    // quality is prevented. Icehide Troll is a Snow Creature; Grizzly Bears is the
    // control that the same blocker does take damage from a creature without it.
    assert_eq!(
        damage_marked_on_blocker("Grizzly Bears", "Ronom Hulk"),
        2,
        "control: an ordinary 2/2 attacker deals its damage to the blocking Hulk"
    );
    assert_eq!(
        damage_marked_on_blocker("Icehide Troll", "Ronom Hulk"),
        0,
        "protection from snow prevents the snow attacker's combat damage"
    );
}

#[test]
fn spare_from_evil_grants_protection_from_non_humans_to_each_creature() {
    // "Creatures you control gain protection from non-Human creatures until end
    // of turn." Thalia's Lieutenant is a Human Soldier: a Human in addition to
    // other types is not a non-Human creature (the card's ruling), and Mistwalker
    // is a Changeling, so both may block. Runeclaw Bear is no Human.
    assert_protection_from_blockers(
        "Grizzly Bears",
        "Grizzly Bears",
        &[
            ("Runeclaw Bear", false),
            ("Thalia's Lieutenant", true),
            ("Mistwalker", true),
        ],
        &["Spare from Evil"],
        |runner, spells| {
            runner.cast(spells[0]).resolve();
        },
    );
}

/// Activate `source`'s first ability as its controller and return the legal
/// targets the engine offers for its target slot, asserting the prompt's actor.
fn activation_targets(
    runner: &mut GameRunner,
    source: ObjectId,
    actor: engine::types::player::PlayerId,
) -> Vec<TargetRef> {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the creature's ability may be activated");
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "activating a targeted ability must open target selection, got {}",
            runner.waiting_for_kind()
        );
    };
    assert_eq!(player, actor, "the activating player announces the target");
    assert_eq!(
        target_slots.len(),
        1,
        "Prodigal Sorcerer has one target slot"
    );
    target_slots[0].legal_targets.clone()
}

/// Choose `target` for the pending target slot and let the stack resolve.
fn finish_ping(runner: &mut GameRunner, target: TargetRef) {
    runner
        .act(GameAction::ChooseTarget {
            target: Some(target),
        })
        .expect("the offered target is accepted");
    runner.pass_both_players();
    runner.advance_until_stack_empty();
}

fn cast_with_target(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the spell may be cast");
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "casting a targeted spell must open target selection, got {}",
            runner.waiting_for_kind()
        );
    };
    assert_eq!(player, P0, "the caster announces the target");
    assert!(
        target_slots[0]
            .legal_targets
            .contains(&TargetRef::Object(target)),
        "the intended target is offered, got {:?}",
        target_slots[0].legal_targets
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .expect("the offered target is accepted");
}

#[test]
fn crypsis_protects_its_target_from_opposing_creatures_only() {
    // "Target creature you control gains protection from creatures your
    // opponents control until end of turn. Untap it." Prodigal Sorcerer ("{T}:
    // This creature deals 1 damage to any target.") is the source: P1's cannot
    // target the protected creature (CR 702.16b), P0's own can, and while Crypsis
    // is still on the stack nothing is protected yet.
    let Some(db) = shared_card_db() else {
        panic!("the committed integration card fixture is required");
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_real_card(P0, "Runeclaw Bear", Zone::Battlefield, db);
    let own_sorcerer = scenario.add_real_card(P0, "Prodigal Sorcerer", Zone::Battlefield, db);
    let crypsis = scenario.add_real_card(P0, "Crypsis", Zone::Hand, db);
    for _ in 0..2 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    let early_ping = scenario.add_real_card(P1, "Prodigal Sorcerer", Zone::Battlefield, db);
    let late_ping = scenario.add_real_card(P1, "Prodigal Sorcerer", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.auto_advance_to_main_phase();

    cast_with_target(&mut runner, crypsis, host);
    assert_eq!(runner.state().stack.len(), 1, "Crypsis waits on the stack");
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority with Crypsis on the stack");

    // Reach guard: before Crypsis resolves the host is an ordinary target.
    let before = activation_targets(&mut runner, early_ping, P1);
    assert!(
        before.contains(&TargetRef::Object(host)),
        "before Crypsis resolves P1's Sorcerer may target the host, offered {before:?}"
    );
    finish_ping(&mut runner, TargetRef::Object(host));
    assert!(
        runner.state().stack.is_empty(),
        "the ping and Crypsis resolved"
    );

    // The host now has protection from creatures P1 controls; P0's creature is
    // not an opponent's, and the opposing Sorcerer (untapped) is.
    let own = activation_targets(&mut runner, own_sorcerer, P0);
    assert!(
        own.contains(&TargetRef::Object(host)),
        "P0's own Sorcerer is not 'a creature your opponents control', offered {own:?}"
    );
    finish_ping(&mut runner, TargetRef::Player(P1));
    assert_eq!(
        runner.state().objects[&host].zone,
        Zone::Battlefield,
        "the host survived (one ping of damage on a 2/2), so the next check is not vacuous"
    );

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    let WaitingFor::Priority { player } = runner.state().waiting_for else {
        panic!(
            "P1 must receive priority, got {}",
            runner.waiting_for_kind()
        );
    };
    assert_eq!(player, P1);
    let after = activation_targets(&mut runner, late_ping, P1);
    assert!(
        !after.contains(&TargetRef::Object(host)),
        "protection from creatures your opponents control: P1's Sorcerer may not target the host, offered {after:?}"
    );
    assert!(
        after.contains(&TargetRef::Player(P0)),
        "the same activation may still target P0, offered {after:?}"
    );
    finish_ping(&mut runner, TargetRef::Player(P0));
    assert_settled(&runner);
}

#[test]
fn crypsis_reads_the_sources_current_controller() {
    // CR 702.16a + the Crypsis ruling ("If another player gains control of the
    // creature after Crypsis resolves, the creature will have protection from
    // creatures controlled by opponents of its new controller"): "creatures your
    // opponents control" is read against the creature's controller NOW. P0 first takes P1's Prodigal Sorcerer with
    // Act of Treason (untapped, with haste); it is then no opponent's creature,
    // so it may target the Crypsis host, while the Sorcerer P1 kept may not.
    let Some(db) = shared_card_db() else {
        panic!("the committed integration card fixture is required");
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_real_card(P0, "Runeclaw Bear", Zone::Battlefield, db);
    let act_of_treason = scenario.add_real_card(P0, "Act of Treason", Zone::Hand, db);
    let crypsis = scenario.add_real_card(P0, "Crypsis", Zone::Hand, db);
    for _ in 0..3 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    for _ in 0..3 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    let stolen = scenario.add_real_card(P1, "Prodigal Sorcerer", Zone::Battlefield, db);
    let kept = scenario.add_real_card(P1, "Prodigal Sorcerer", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.auto_advance_to_main_phase();

    cast_with_target(&mut runner, act_of_treason, stolen);
    runner.pass_both_players();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&stolen].controller, P0);
    cast_with_target(&mut runner, crypsis, host);
    runner.pass_both_players();
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());

    let taken = activation_targets(&mut runner, stolen, P0);
    assert!(
        taken.contains(&TargetRef::Object(host)),
        "the stolen Sorcerer is controlled by P0 now, so Crypsis does not cover it, offered {taken:?}"
    );
    finish_ping(&mut runner, TargetRef::Player(P1));

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    let left = activation_targets(&mut runner, kept, P1);
    assert!(
        !left.contains(&TargetRef::Object(host)),
        "the Sorcerer P1 kept is an opponent's creature, offered {left:?}"
    );
    finish_ping(&mut runner, TargetRef::Player(P0));
    assert_settled(&runner);
}
