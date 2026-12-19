//! "Whenever a creature dealt damage by equipped/enchanted creature this turn
//! dies" (Scythe of the Wretched, Unscythe, Killer of Kings, Vampiric Embrace).
//!
//! CR 700.4 + CR 120.1 + CR 301.5a: the trigger checks, at the moment the
//! creature dies, whether it was dealt damage this turn by the creature the
//! source is attached to *then*. Scythe of the Wretched's rulings: "Scythe of
//! the Wretched needs to equip your creature when the other creature goes to
//! the graveyard for the ability to trigger, but it doesn't matter whether the
//! Scythe equipped your creature when the damage was actually dealt", and "The
//! Scythe's ability triggers even if something other than the damage dealt by
//! the equipped creature causes the creature to be put into a graveyard".

use engine::game::effects::attach;
use engine::game::game_object::AttachTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const SCYTHE: &str = "Equipped creature gets +2/+2.\nWhenever a creature dealt damage by equipped creature this turn dies, return that card to the battlefield under your control. Attach this Equipment to that creature.\nEquip {4}";
const PREY_UPON: &str = "Target creature you control fights target creature you don't control.";
const MURDER: &str = "Destroy target creature.";

struct Board {
    runner: GameRunner,
    scythe: ObjectId,
    bear: ObjectId,
    other: ObjectId,
    foe: ObjectId,
    prey: ObjectId,
    murder: ObjectId,
}

/// P0: Bear 2/2, Other 1/1, Scythe of the Wretched (unattached), Prey Upon and
/// Murder in hand. P1: Foe with the given P/T.
fn board(foe_pt: (i32, i32)) -> Board {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let scythe = s
        .add_artifact_from_oracle(P0, "Scythe of the Wretched", SCYTHE)
        .with_subtypes(vec!["Equipment"])
        .id();
    let bear = s.add_creature(P0, "Bear", 2, 2).id();
    let other = s.add_creature(P0, "Other", 1, 1).id();
    let foe = s.add_creature(P1, "Foe", foe_pt.0, foe_pt.1).id();
    let prey = s
        .add_spell_to_hand_from_oracle(P0, "Prey Upon", false, PREY_UPON)
        .id();
    let murder = s
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    Board {
        runner: s.build(),
        scythe,
        bear,
        other,
        foe,
        prey,
        murder,
    }
}

fn equip(b: &mut Board, host: ObjectId) {
    attach::attach_to(b.runner.state_mut(), b.scythe, host);
}

fn fight(b: &mut Board, mine: ObjectId) {
    b.runner
        .cast(b.prey)
        .target_objects(&[mine, b.foe])
        .resolve();
    b.runner.advance_until_stack_empty();
}

fn murder_foe(b: &mut Board) {
    let foe = b.foe;
    b.runner.cast(b.murder).target_objects(&[foe]).resolve();
    b.runner.advance_until_stack_empty();
}

fn assert_returned_with_scythe(b: &Board) {
    let state = b.runner.state();
    let foe = &state.objects[&b.foe];
    assert_eq!(foe.zone, Zone::Battlefield, "the dead creature returns");
    assert_eq!(foe.controller, P0, "under the Scythe controller's control");
    assert_eq!(
        state.objects[&b.scythe].attached_to,
        Some(AttachTarget::Object(b.foe)),
        "the Scythe moves onto the returned creature"
    );
}

fn assert_stays_dead(b: &Board, host: ObjectId) {
    let state = b.runner.state();
    assert_eq!(state.objects[&b.foe].zone, Zone::Graveyard);
    assert_eq!(state.objects[&b.foe].owner, P1);
    assert_eq!(
        state.objects[&b.scythe].attached_to,
        Some(AttachTarget::Object(host)),
        "the Scythe stays where it was"
    );
}

/// Issue #10754: the equipped 4/4 fights a 1/1; the 1/1 dies to that damage,
/// returns under P0's control, and the Scythe moves onto it.
#[test]
fn creature_killed_by_equipped_creature_returns_with_the_scythe() {
    let mut b = board((1, 1));
    let bear = b.bear;
    equip(&mut b, bear);
    fight(&mut b, bear);
    assert_returned_with_scythe(&b);
}

/// Ruling: the Scythe needn't have equipped the creature when it dealt the
/// damage, and the death needn't come from that damage. Bear (unequipped)
/// deals 2 to a 1/5 that survives; the Scythe is then attached to Bear and the
/// 1/5 is destroyed by Murder — the ability triggers.
#[test]
fn equipped_after_the_damage_and_killed_by_another_cause_still_triggers() {
    let mut b = board((1, 5));
    let (bear, other) = (b.bear, b.other);
    equip(&mut b, other);
    fight(&mut b, bear);
    assert_eq!(b.runner.state().objects[&b.foe].zone, Zone::Battlefield);
    equip(&mut b, bear);
    murder_foe(&mut b);
    assert_returned_with_scythe(&b);
}

/// Ruling: only the creature the Scythe equips when the other creature dies is
/// checked. Bear (unequipped) kills the 1/1 in a fight while the Scythe equips
/// Other — no trigger.
#[test]
fn damage_by_an_unequipped_creature_does_not_trigger() {
    let mut b = board((1, 1));
    let (bear, other) = (b.bear, b.other);
    equip(&mut b, other);
    fight(&mut b, bear);
    assert_stays_dead(&b, other);
}

/// Ruling (Unscythe, Killer of Kings): "Only the currently equipped creature is
/// checked, not any creatures that Unscythe may have been attached to earlier
/// in the turn." Bear equipped deals 4 to a 1/5 that survives; the Scythe moves
/// to Other; the 1/5 is then destroyed — no trigger.
#[test]
fn damage_by_a_formerly_equipped_creature_does_not_trigger() {
    let mut b = board((1, 5));
    let (bear, other) = (b.bear, b.other);
    equip(&mut b, bear);
    fight(&mut b, bear);
    assert_eq!(b.runner.state().objects[&b.foe].zone, Zone::Battlefield);
    equip(&mut b, other);
    murder_foe(&mut b);
    assert_stays_dead(&b, other);
}

/// CR 603.10a: a dies trigger looks back in time. The equipped 4/4 and a 4/4
/// fight and die simultaneously; immediately before that event the Scythe
/// still equipped the creature that dealt the damage, so the ability
/// triggers, the 4/4 returns under P0's control, and the (now unattached)
/// Scythe moves onto it.
#[test]
fn equipped_creature_dying_simultaneously_still_triggers() {
    let mut b = board((4, 4));
    let bear = b.bear;
    equip(&mut b, bear);
    fight(&mut b, bear);
    assert_eq!(b.runner.state().objects[&bear].zone, Zone::Graveyard);
    assert_returned_with_scythe(&b);
}
