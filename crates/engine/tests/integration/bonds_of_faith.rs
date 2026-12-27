//! Bonds of Faith through the real cast, attack and block pipeline.
//!
//! Oracle text (Scryfall): "Enchant creature / Enchanted creature gets +2/+2 as
//! long as it's a Human. Otherwise, it can't attack or block."
//!
//! Clause reading:
//!   * "gets +2/+2 as long as it's a Human": Human is a creature type
//!     (CR 205.3m). The bonus is a layer 7c effect (CR 613.4c) that applies only
//!     while the enchanted creature is a Human (CR 611.3a).
//!   * "Otherwise, it can't attack or block": while that creature is not a
//!     Human, an attack restriction (CR 508.1c) and a block restriction
//!     (CR 509.1b). Both are effects of the Aura's own static ability.
//!   * The text has no "you", so who controls the Aura or the creature does not
//!     matter (CR 303.4e).
//!
//! Ruling: "Once the enchanted creature has been declared as an attacking or
//! blocking creature, causing it to stop being a Human won't remove it from
//! combat. It will lose the +2/+2 bonus, however." (CR 506.4a)
//!
//! Turn to Frog (Scryfall) ends the "is a Human" state: "Until end of turn,
//! target creature loses all abilities and becomes a blue Frog with base power
//! and toughness 1/1." Setting the subtype replaces the other creature types
//! (CR 205.1a). Ruling: "The creature will lose all other colors and creature
//! types, but it will retain any other card types (such as artifact) or
//! supertypes (such as legendary) it may have."
//!
//! Where a declaration must be refused, a second creature may legally attack or
//! block, so the prompt is real and the restriction is specific to the host.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;

const BONDS_OF_FAITH: &str = "Enchant creature\nEnchanted creature gets +2/+2 as long as it's a Human. Otherwise, it can't attack or block.";
const TURN_TO_FROG: &str = "Until end of turn, target creature loses all abilities and becomes a blue Frog with base power and toughness 1/1.";

/// Elite Vanguard: vanilla Human Soldier, 2/1.
fn add_elite_vanguard(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Elite Vanguard", 2, 1)
        .with_subtypes(vec!["Human", "Soldier"])
        .id()
}

/// Grizzly Bears: vanilla Bear, 2/2.
fn add_grizzly_bears(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id()
}

/// Two players in P0's precombat main phase, with libraries and enough lands for
/// P0 to cast Bonds of Faith ({1}{W}) and then Turn to Frog ({1}{U}).
fn base_scenario() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        for _ in 0..8 {
            scenario.add_card_to_library_top(player, "Filler");
        }
    }
    for color in [
        ManaColor::White,
        ManaColor::White,
        ManaColor::Blue,
        ManaColor::Blue,
    ] {
        scenario.add_basic_land(P0, color);
    }
    scenario
}

/// Parsed with the card's MTGJSON keyword list, which is what makes "Enchant
/// creature" a keyword line. The Aura subtype is set first so the parser sees it.
fn add_bonds_of_faith(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_enchantment_to_hand_from_oracle(P0, "Bonds of Faith", "")
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], BONDS_OF_FAITH)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 1,
        })
        .id()
}

fn add_turn_to_frog(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Turn to Frog", true, TURN_TO_FROG)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 1,
        })
        .id()
}

/// Build the runner with the creature types the board uses. Replacing creature
/// types (CR 205.1a) reads this registry, which a scenario leaves empty.
fn build(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = ["Bear", "Frog", "Human", "Soldier"]
        .map(String::from)
        .to_vec();
    runner
}

/// Cast `spell` on `target`, resolve it, and check the resolution completed.
fn cast_on(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    runner.cast(spell).target_object(target).resolve();
    let state = runner.state();
    assert!(state.stack.is_empty(), "the spell must have resolved");
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "resolution must complete to a priority window, got {:?}",
        state.waiting_for.variant_name()
    );
}

fn cast_bonds_on(runner: &mut GameRunner, aura: ObjectId, host: ObjectId) {
    cast_on(runner, aura, host);
    assert_eq!(runner.state().objects[&aura].zone, Zone::Battlefield);
}

/// Resolve Turn to Frog on `target`. CR 205.1a: Frog replaces its creature types.
fn turn_into_frog(runner: &mut GameRunner, frog: ObjectId, target: ObjectId) {
    assert!(runner.state().objects[&target]
        .card_types
        .subtypes
        .iter()
        .any(|subtype| subtype == "Human"));
    cast_on(runner, frog, target);
    assert_eq!(
        runner.state().objects[&target].card_types.subtypes,
        ["Frog"]
    );
}

fn power_toughness(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside),
        object.toughness(Reader::Outside),
    )
}

/// The attack and block restrictions that `id` itself hosts.
fn hosted_restrictions(runner: &GameRunner, id: ObjectId) -> Vec<StaticMode> {
    runner.state().objects[&id]
        .static_definitions
        .iter_all()
        .filter(|def| matches!(def.mode, StaticMode::CantAttack | StaticMode::CantBlock))
        .map(|def| def.mode.clone())
        .collect()
}

/// The creatures P0 is offered at its declare-attackers prompt (CR 508.1).
fn valid_attackers(runner: &GameRunner) -> Vec<ObjectId> {
    match &runner.state().waiting_for {
        WaitingFor::DeclareAttackers {
            player,
            valid_attacker_ids,
            ..
        } => {
            assert_eq!(*player, P0);
            valid_attacker_ids.clone()
        }
        other => panic!(
            "expected the declare-attackers prompt, got {:?}",
            other.variant_name()
        ),
    }
}

/// Submit one attack on P1 on a clone, so the prompt stays available.
fn try_attack(runner: &GameRunner, attacker: ObjectId) -> Result<(), String> {
    let mut clone = GameRunner::from_state(runner.state().clone());
    clone
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .map(|_| ())
        .map_err(|e| format!("{e:?}"))
}

/// On a clone of `runner`, declare `attacker` attacking P1 and pass priority
/// (CR 508.2) to P1's declare-blockers prompt (CR 509.1).
fn to_declare_blockers(runner: &GameRunner, attacker: ObjectId) -> GameRunner {
    let mut combat = GameRunner::from_state(runner.state().clone());
    combat.advance_to_combat();
    combat
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("the attack must be legal");
    combat.pass_both_players();
    combat
}

/// The creatures P1 is offered at its declare-blockers prompt (CR 509.1).
fn valid_blockers(runner: &GameRunner) -> Vec<ObjectId> {
    match &runner.state().waiting_for {
        WaitingFor::DeclareBlockers {
            player,
            valid_blocker_ids,
            ..
        } => {
            assert_eq!(*player, P1);
            valid_blocker_ids.clone()
        }
        other => panic!(
            "expected the declare-blockers prompt, got {:?}",
            other.variant_name()
        ),
    }
}

/// Submit one block on a clone, so the prompt stays available.
fn try_block(runner: &GameRunner, blocker: ObjectId, attacker: ObjectId) -> Result<(), String> {
    let mut clone = GameRunner::from_state(runner.state().clone());
    clone
        .declare_blockers(&[(blocker, attacker)])
        .map(|_| ())
        .map_err(|e| format!("{e:?}"))
}

/// R1. CR 508.1c: a non-Human gets no bonus and can't attack.
#[test]
fn a_non_human_it_enchants_cannot_attack() {
    let mut scenario = base_scenario();
    let bears_a = add_grizzly_bears(&mut scenario, P0);
    let bears_b = add_grizzly_bears(&mut scenario, P0);
    let aura = add_bonds_of_faith(&mut scenario);
    let mut runner = build(scenario);
    cast_bonds_on(&mut runner, aura, bears_a);

    assert_eq!(power_toughness(&runner, bears_a), (Some(2), Some(2)));
    assert_eq!(
        hosted_restrictions(&runner, aura),
        vec![StaticMode::CantAttack, StaticMode::CantBlock]
    );
    assert!(
        hosted_restrictions(&runner, bears_a).is_empty(),
        "the restriction is the Aura's effect, not an ability of the creature"
    );

    runner.advance_to_combat();
    let valid = valid_attackers(&runner);
    assert!(!valid.contains(&bears_a), "{valid:?}");
    assert!(valid.contains(&bears_b), "{valid:?}");
    let refused = try_attack(&runner, bears_a).expect_err("the attack must be illegal");
    assert!(refused.contains("can't attack"), "{refused}");
    assert_eq!(try_attack(&runner, bears_b), Ok(()));
}

/// R2. CR 509.1b + CR 303.4e: P0's Aura on P1's non-Human stops it from blocking.
#[test]
fn a_non_human_it_enchants_cannot_block() {
    let mut scenario = base_scenario();
    let attacker = add_grizzly_bears(&mut scenario, P0);
    let bears_a = add_grizzly_bears(&mut scenario, P1);
    let bears_b = add_grizzly_bears(&mut scenario, P1);
    let aura = add_bonds_of_faith(&mut scenario);
    let mut runner = build(scenario);
    cast_bonds_on(&mut runner, aura, bears_a);

    assert_eq!(power_toughness(&runner, bears_a), (Some(2), Some(2)));

    let combat = to_declare_blockers(&runner, attacker);
    let valid = valid_blockers(&combat);
    assert!(!valid.contains(&bears_a), "{valid:?}");
    assert!(valid.contains(&bears_b), "{valid:?}");
    let refused = try_block(&combat, bears_a, attacker).expect_err("the block must be illegal");
    assert!(refused.contains("can't block"), "{refused}");
    assert_eq!(try_block(&combat, bears_b, attacker), Ok(()));
}

/// R3. CR 611.3a + CR 613.4c: a Human gets +2/+2 and may attack and block. Not
/// revert-failing by design: it guards against an ungated or inverted
/// restriction.
#[test]
fn a_human_it_enchants_gets_the_bonus_and_can_attack_and_block() {
    let mut scenario = base_scenario();
    let vanguard = add_elite_vanguard(&mut scenario, P0);
    let aura = add_bonds_of_faith(&mut scenario);
    let mut runner = build(scenario);
    cast_bonds_on(&mut runner, aura, vanguard);

    assert_eq!(power_toughness(&runner, vanguard), (Some(4), Some(3)));
    runner.advance_to_combat();
    let valid = valid_attackers(&runner);
    assert!(valid.contains(&vanguard), "{valid:?}");
    assert_eq!(try_attack(&runner, vanguard), Ok(()));

    let mut scenario = base_scenario();
    let attacker = add_grizzly_bears(&mut scenario, P0);
    let vanguard = add_elite_vanguard(&mut scenario, P1);
    let _bears = add_grizzly_bears(&mut scenario, P1);
    let aura = add_bonds_of_faith(&mut scenario);
    let mut runner = build(scenario);
    cast_bonds_on(&mut runner, aura, vanguard);

    assert_eq!(power_toughness(&runner, vanguard), (Some(4), Some(3)));
    let combat = to_declare_blockers(&runner, attacker);
    let valid = valid_blockers(&combat);
    assert!(valid.contains(&vanguard), "{valid:?}");
    assert_eq!(try_block(&combat, vanguard, attacker), Ok(()));
}

/// R4. CR 611.3a: the gate is live. A Human that becomes a Frog before combat
/// loses the bonus and can't attack (CR 508.1c).
#[test]
fn an_enchanted_human_that_becomes_a_frog_cannot_attack() {
    let mut scenario = base_scenario();
    let vanguard = add_elite_vanguard(&mut scenario, P0);
    let bears = add_grizzly_bears(&mut scenario, P0);
    let aura = add_bonds_of_faith(&mut scenario);
    let frog = add_turn_to_frog(&mut scenario);
    let mut runner = build(scenario);
    cast_bonds_on(&mut runner, aura, vanguard);
    assert_eq!(power_toughness(&runner, vanguard), (Some(4), Some(3)));

    turn_into_frog(&mut runner, frog, vanguard);
    assert_eq!(power_toughness(&runner, vanguard), (Some(1), Some(1)));

    runner.advance_to_combat();
    let valid = valid_attackers(&runner);
    assert!(!valid.contains(&vanguard), "{valid:?}");
    assert!(valid.contains(&bears), "{valid:?}");
    let refused = try_attack(&runner, vanguard).expect_err("the attack must be illegal");
    assert!(refused.contains("can't attack"), "{refused}");
}

/// R5. CR 506.4a and the card's ruling: a Human that becomes a Frog after it was
/// declared as an attacker loses the bonus and stays in combat. The 1/1
/// assertion proves that the gate flipped.
#[test]
fn an_attacking_human_that_becomes_a_frog_stays_in_combat_without_the_bonus() {
    let mut scenario = base_scenario();
    let vanguard = add_elite_vanguard(&mut scenario, P0);
    let aura = add_bonds_of_faith(&mut scenario);
    let frog = add_turn_to_frog(&mut scenario);
    let mut runner = build(scenario);
    cast_bonds_on(&mut runner, aura, vanguard);
    assert_eq!(power_toughness(&runner, vanguard), (Some(4), Some(3)));

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(vanguard, AttackTarget::Player(P1))])
        .expect("a Human may attack");
    // CR 508.2: the active player gets priority after attackers are declared.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "got {:?}",
        runner.state().waiting_for.variant_name()
    );
    turn_into_frog(&mut runner, frog, vanguard);

    assert_eq!(runner.state().phase, Phase::DeclareAttackers);
    assert_eq!(power_toughness(&runner, vanguard), (Some(1), Some(1)));
    let combat = runner
        .state()
        .combat
        .as_ref()
        .expect("combat is in progress");
    assert!(combat
        .attackers
        .iter()
        .any(|attacker| attacker.object_id == vanguard));
}
