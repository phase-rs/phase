//! "Whenever a creature dealt damage by equipped creature this turn dies"
//! (Scythe of the Wretched, Unscythe, Killer of Kings).
//!
//! CR 700.4 + CR 120.1 + CR 301.5a + CR 603.10a + CR 603.4 + CR 400.7 + CR 111.7:
//! the trigger checks, at the moment the creature dies, whether it was dealt
//! damage this turn by the creature the Equipment is attached to *then* — never
//! rechecked at resolution (not an intervening-if), pinned to exact host and
//! victim incarnations, looking back when the equipped creature dies in the
//! same event or kills itself, and seeing token deaths before CR 704.5d sweeps
//! the token from live storage.

use engine::game::coverage::card_face_coverage;
use engine::game::game_object::AttachTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{Effect, TriggerCondition};
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::card_type::{CardType, CoreType};
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

// Verbatim MTGJSON / Scryfall Oracle texts.
const SCYTHE: &str = "Equipped creature gets +2/+2.\nWhenever a creature dealt damage by equipped creature this turn dies, return that card to the battlefield under your control. Attach this Equipment to that creature.\nEquip {4}";
const UNSCYTHE: &str = "Equipped creature gets +3/+3 and has first strike.\nWhenever a creature dealt damage by equipped creature this turn dies, you may exile that card. If you do, create a 2/2 black Zombie creature token.\nEquip {2}";
const VAMPIRIC_EMBRACE: &str = "Enchant creature\nEnchanted creature gets +2/+2 and has flying.\nWhenever a creature dealt damage by enchanted creature this turn dies, put a +1/+1 counter on that creature.";
const KUMANOS_BLESSING: &str = "Flash\nEnchant creature\nIf a creature dealt damage by enchanted creature this turn would die, exile it instead.";
const PREY_UPON: &str = "Target creature you control fights target creature you don't control. (Each deals damage equal to its power to the other.)";
const DISARM: &str = "Unattach all Equipment from target creature.";
const CLOUDSHIFT: &str = "Exile target creature you control, then return that card to the battlefield under your control.";
const MURDER: &str = "Destroy target creature.";
const WAVE_OF_RECKONING: &str = "Each creature deals damage to itself equal to its power.";
const RAISE_THE_ALARM: &str = "Create two 1/1 white Soldier creature tokens.";
const HAWKEYE: &str = "Reach\nWhenever a creature an opponent controls dies, if Hawkeye dealt damage to it this turn, draw a card.\n{T}: Hawkeye deals 1 damage to any target.";
const AKROMAS_VENGEANCE: &str = "Destroy all artifacts, creatures, and enchantments.\nCycling {3} ({3}, Discard this card: Draw a card.)";

fn colorless_mana(count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, Vec::new()))
        .collect()
}

fn add_equip_mana(runner: &mut GameRunner, amount: usize) {
    let pool = &mut runner
        .state_mut()
        .players
        .get_mut(P0.0 as usize)
        .expect("P0 exists")
        .mana_pool;
    for unit in colorless_mana(amount) {
        pool.add(unit);
    }
}

/// Activate an Equipment's real Equip ability targeting `host` and resolve it.
fn activate_equip(runner: &mut GameRunner, equipment: ObjectId, host: ObjectId, mana: usize) {
    add_equip_mana(runner, mana);
    let equip_idx = runner.state().objects[&equipment]
        .abilities
        .iter()
        .position(|a| matches!(a.effect.as_ref(), Effect::Attach { .. }))
        .expect("Equipment must carry an Equip activated ability");
    runner
        .activate(equipment, equip_idx)
        .target_object(host)
        .resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&equipment].attached_to,
        Some(AttachTarget::Object(host)),
        "Equip must attach the Equipment to its target"
    );
}

fn assert_returned_with_equipment(runner: &GameRunner, equipment: ObjectId, creature: ObjectId) {
    let state = runner.state();
    let obj = &state.objects[&creature];
    assert_eq!(obj.zone, Zone::Battlefield, "the dead creature returns");
    assert_eq!(
        obj.controller, P0,
        "under the Equipment controller's control"
    );
    assert_eq!(
        state.objects[&equipment].attached_to,
        Some(AttachTarget::Object(creature)),
        "the Equipment moves onto the returned creature"
    );
}

/// Issue #10754: the equipped 4/4 fights a 1/1; the 1/1 dies to that damage,
/// returns under P0's control, and the Scythe moves onto it.
#[test]
fn creature_killed_by_equipped_creature_returns_with_the_scythe() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let scythe = s
        .add_artifact_from_oracle(P0, "Scythe of the Wretched", SCYTHE)
        .with_subtypes(vec!["Equipment"])
        .id();
    let bear = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let hawk = s.add_creature(P1, "Suntail Hawk", 1, 1).flying().id();
    let prey = s
        .add_spell_to_hand_from_oracle(P0, "Prey Upon", false, PREY_UPON)
        .id();
    let mut runner = s.build();

    activate_equip(&mut runner, scythe, bear, 4);
    runner.cast(prey).target_objects(&[bear, hawk]).resolve();
    runner.advance_until_stack_empty();

    assert_returned_with_equipment(&runner, scythe, hawk);
}

/// Ruling: the Scythe needn't have equipped the creature when it dealt the
/// damage, and the death needn't come from that damage. Bear (unequipped)
/// deals 2 to Wall of Omens (0/4) which survives; the Scythe is then equipped
/// to Bear via Equip {4} and Wall of Omens is destroyed by Murder — the
/// ability triggers. (Also the unblinked positive control for F3.)
#[test]
fn equipped_after_the_damage_and_killed_by_another_cause_still_triggers() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let scythe = s
        .add_artifact_from_oracle(P0, "Scythe of the Wretched", SCYTHE)
        .with_subtypes(vec!["Equipment"])
        .id();
    let bear = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let wall = s.add_creature(P1, "Wall of Omens", 0, 4).defender().id();
    let prey = s
        .add_spell_to_hand_from_oracle(P0, "Prey Upon", false, PREY_UPON)
        .id();
    let murder = s
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let mut runner = s.build();

    runner.cast(prey).target_objects(&[bear, wall]).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&wall].zone, Zone::Battlefield);

    activate_equip(&mut runner, scythe, bear, 4);
    runner.cast(murder).target_objects(&[wall]).resolve();
    runner.advance_until_stack_empty();

    assert_returned_with_equipment(&runner, scythe, wall);
}

/// Ruling + F7: only the creature the Scythe equips when the other creature
/// dies is checked. Unequipped Other kills one Suntail Hawk while Scythe
/// equips Bear — no trigger; on the same board, equipped Bear then kills a
/// second Suntail Hawk and Scythe DOES trigger (so this test fails if the
/// trigger is disabled).
#[test]
fn damage_by_an_unequipped_creature_does_not_trigger() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let scythe = s
        .add_artifact_from_oracle(P0, "Scythe of the Wretched", SCYTHE)
        .with_subtypes(vec!["Equipment"])
        .id();
    let bear = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let other = s.add_creature(P0, "Suntail Hawk", 1, 1).flying().id();
    let hawk_unequipped = s.add_creature(P1, "Suntail Hawk", 1, 1).flying().id();
    let hawk_equipped = s.add_creature(P1, "Suntail Hawk", 1, 1).flying().id();
    let prey_1 = s
        .add_spell_to_hand_from_oracle(P0, "Prey Upon", false, PREY_UPON)
        .id();
    let prey_2 = s
        .add_spell_to_hand_from_oracle(P0, "Prey Upon", false, PREY_UPON)
        .id();
    let mut runner = s.build();

    activate_equip(&mut runner, scythe, bear, 4);

    // Unequipped creature kills hawk_unequipped -> stays in graveyard, Scythe stays on Bear.
    runner
        .cast(prey_1)
        .target_objects(&[other, hawk_unequipped])
        .resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&hawk_unequipped].zone,
        Zone::Graveyard
    );
    assert_eq!(
        runner.state().objects[&scythe].attached_to,
        Some(AttachTarget::Object(bear))
    );

    // Reach-guard on the same board: equipped Bear kills hawk_equipped -> returns with Scythe.
    runner
        .cast(prey_2)
        .target_objects(&[bear, hawk_equipped])
        .resolve();
    runner.advance_until_stack_empty();
    assert_returned_with_equipment(&runner, scythe, hawk_equipped);
}

/// Ruling (Unscythe / Scythe) + F7: only the currently equipped creature is
/// checked, not a creature the Equipment was attached to earlier in the turn.
/// Bear equipped deals 4 to a 1/5; Scythe moves onto Other via its real Equip
/// {4} ability; Murder kills the 1/5 -> no trigger; then newly equipped Other
/// kills a 1/1 -> DOES trigger (fails if the trigger is disabled).
#[test]
fn damage_by_a_formerly_equipped_creature_does_not_trigger() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let scythe = s
        .add_artifact_from_oracle(P0, "Scythe of the Wretched", SCYTHE)
        .with_subtypes(vec!["Equipment"])
        .id();
    let bear = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let other = s.add_creature(P0, "Suntail Hawk", 1, 1).flying().id();
    let survivor = s.add_creature(P1, "Armored Cancrix", 2, 5).id();
    let hawk = s.add_creature(P1, "Suntail Hawk", 1, 1).flying().id();
    let prey_1 = s
        .add_spell_to_hand_from_oracle(P0, "Prey Upon", false, PREY_UPON)
        .id();
    let murder = s
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let prey_2 = s
        .add_spell_to_hand_from_oracle(P0, "Prey Upon", false, PREY_UPON)
        .id();
    let mut runner = s.build();

    activate_equip(&mut runner, scythe, bear, 4);
    runner
        .cast(prey_1)
        .target_objects(&[bear, survivor])
        .resolve();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&survivor].zone, Zone::Battlefield);

    // Move Scythe to Other through the real Equip {4} ability.
    activate_equip(&mut runner, scythe, other, 4);
    runner.cast(murder).target_objects(&[survivor]).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&survivor].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&scythe].attached_to,
        Some(AttachTarget::Object(other))
    );

    // Reach-guard: newly equipped Other (3/3) kills hawk -> returns with Scythe.
    runner.cast(prey_2).target_objects(&[other, hawk]).resolve();
    runner.advance_until_stack_empty();
    assert_returned_with_equipment(&runner, scythe, hawk);
}

/// CR 603.10a: a dies trigger looks back in time. Equipped Grizzly Bears (4/4)
/// and Rumbling Baloth (4/4) fight and die simultaneously; immediately before
/// that event Scythe still equipped Bear, so the ability triggers, Baloth
/// returns under P0's control, and Scythe moves onto it.
#[test]
fn equipped_creature_dying_simultaneously_still_triggers() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let scythe = s
        .add_artifact_from_oracle(P0, "Scythe of the Wretched", SCYTHE)
        .with_subtypes(vec!["Equipment"])
        .id();
    let bear = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let baloth = s.add_creature(P1, "Rumbling Baloth", 4, 4).id();
    let prey = s
        .add_spell_to_hand_from_oracle(P0, "Prey Upon", false, PREY_UPON)
        .id();
    let mut runner = s.build();

    activate_equip(&mut runner, scythe, bear, 4);
    runner.cast(prey).target_objects(&[bear, baloth]).resolve();
    runner.advance_until_stack_empty();

    assert_eq!(runner.state().objects[&bear].zone, Zone::Graveyard);
    assert_returned_with_equipment(&runner, scythe, baloth);
}

/// F2 (CR 603.4): Scythe's trigger has no intervening "if" clause. If the
/// opponent casts Disarm while the death trigger is on the stack, unattaching
/// Scythe from Grizzly Bears, the trigger must still resolve — returning
/// Suntail Hawk under P0's control and attaching Scythe to it.
#[test]
fn disarm_while_scythe_trigger_is_on_stack_still_returns_and_attaches() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let scythe = s
        .add_artifact_from_oracle(P0, "Scythe of the Wretched", SCYTHE)
        .with_subtypes(vec!["Equipment"])
        .id();
    let bear = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let hawk = s.add_creature(P1, "Suntail Hawk", 1, 1).flying().id();
    let prey = s
        .add_spell_to_hand_from_oracle(P0, "Prey Upon", false, PREY_UPON)
        .id();
    let disarm = s
        .add_spell_to_hand_from_oracle(P1, "Disarm", true, DISARM)
        .id();
    let mut runner = s.build();

    activate_equip(&mut runner, scythe, bear, 4);

    // Resolve ONLY Prey Upon; stop while Scythe's death trigger sits on the stack.
    runner.cast(prey).target_objects(&[bear, hawk]).commit();
    runner.pass_both_players();
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Scythe's death trigger must be on the stack after Prey Upon resolves"
    );
    match &runner.state().stack[0].kind {
        StackEntryKind::TriggeredAbility {
            source_id,
            condition,
            ..
        } => {
            assert_eq!(*source_id, scythe);
            assert!(
                condition.is_none(),
                "CR 603.4: event-time dies condition must not be stacked for resolution recheck, got {condition:?}"
            );
        }
        other => panic!("expected Scythe TriggeredAbility on stack, got {other:?}"),
    }

    // P0 passes priority to P1; P1 casts Disarm targeting Bear and resolves only Disarm.
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority to P1");
    runner.cast(disarm).target_objects(&[bear]).commit();
    runner.pass_both_players();
    assert_eq!(
        runner.state().objects[&scythe].attached_to,
        None,
        "Disarm must unattach Scythe while Scythe's trigger is still on the stack"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Scythe's trigger must still wait on the stack after Disarm resolves"
    );

    // Now resolve Scythe's trigger: Hawk returns under P0's control with Scythe attached.
    runner.advance_until_stack_empty();
    assert_returned_with_equipment(&runner, scythe, hawk);
}

/// F2 contrast (CR 603.4): a real intervening "if" clause ("Whenever a creature
/// an opponent controls dies, if Hawkeye dealt damage to it this turn, draw a
/// card.") MUST keep its stacked condition so it is rechecked at resolution.
#[test]
fn hawkeye_intervening_if_remains_stacked_for_resolution_recheck() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let hawkeye = s
        .add_creature_from_oracle(P0, "Hawkeye, Avenging Archer", 3, 4, HAWKEYE)
        .id();
    let hawk = s.add_creature(P1, "Suntail Hawk", 1, 1).flying().id();
    s.with_library_top(P0, &["Forest"]);
    let mut runner = s.build();

    let ping_idx = runner.state().objects[&hawkeye]
        .abilities
        .iter()
        .position(|a| matches!(a.effect.as_ref(), Effect::DealDamage { .. }))
        .expect("Hawkeye must have its {T} ping ability");
    let hand_before = runner.state().players[P0.0 as usize].hand.len();

    runner
        .act(GameAction::ActivateAbility {
            source_id: hawkeye,
            ability_index: ping_idx,
            payment_mode: Default::default(),
        })
        .expect("activate Hawkeye's {T} ping");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::SelectTargets {
                targets: vec![engine::types::ability::TargetRef::Object(hawk)],
            })
            .expect("target Suntail Hawk with Hawkeye's ping");
    }
    runner.pass_both_players();
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Hawkeye's death trigger must be on the stack"
    );
    match &runner.state().stack[0].kind {
        StackEntryKind::TriggeredAbility {
            source_id,
            condition,
            ..
        } => {
            assert_eq!(*source_id, hawkeye);
            assert_eq!(
                *condition,
                Some(TriggerCondition::DealtDamageBySourceThisTurn),
                "CR 603.4: Hawkeye's real intervening-if must stay stacked for resolution recheck"
            );
        }
        other => panic!("expected Hawkeye TriggeredAbility on stack, got {other:?}"),
    }

    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().players[P0.0 as usize].hand.len(),
        hand_before + 1,
        "Hawkeye's trigger resolves and draws a card"
    );
}

/// F3 (CR 400.7): unequipped Grizzly Bears deals 2 damage to Wall of Omens
/// (0/4); Cloudshift blinks Grizzly Bears into a new object; P0 equips Scythe
/// to the new Bears and casts Murder on Wall of Omens. Wall of Omens stays in
/// P1's graveyard because the new incarnation never dealt damage to it.
#[test]
fn blinked_and_reequipped_host_does_not_credit_prior_incarnation_damage() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let scythe = s
        .add_artifact_from_oracle(P0, "Scythe of the Wretched", SCYTHE)
        .with_subtypes(vec!["Equipment"])
        .id();
    let bear = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let wall = s.add_creature(P1, "Wall of Omens", 0, 4).defender().id();
    let hawk = s.add_creature(P1, "Suntail Hawk", 1, 1).flying().id();
    let prey_1 = s
        .add_spell_to_hand_from_oracle(P0, "Prey Upon", false, PREY_UPON)
        .id();
    let cloudshift = s
        .add_spell_to_hand_from_oracle(P0, "Cloudshift", true, CLOUDSHIFT)
        .id();
    let murder = s
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let prey_2 = s
        .add_spell_to_hand_from_oracle(P0, "Prey Upon", false, PREY_UPON)
        .id();
    let mut runner = s.build();

    let initial_incarnation = runner.state().objects[&bear].incarnation;
    runner.cast(prey_1).target_objects(&[bear, wall]).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&wall].zone, Zone::Battlefield);

    // Blink Bears into a brand-new CR 400.7 object, then re-equip with Scythe.
    runner.cast(cloudshift).target_objects(&[bear]).resolve();
    runner.advance_until_stack_empty();
    assert!(
        runner.state().objects[&bear].incarnation > initial_incarnation,
        "Cloudshift must advance the creature's incarnation"
    );
    activate_equip(&mut runner, scythe, bear, 4);

    // Wall of Omens dies: must NOT return because the new Bears incarnation dealt no damage to it.
    runner.cast(murder).target_objects(&[wall]).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&wall].zone,
        Zone::Graveyard,
        "CR 400.7: blinked host must not inherit its previous incarnation's damage"
    );
    assert_eq!(
        runner.state().objects[&scythe].attached_to,
        Some(AttachTarget::Object(bear))
    );

    // Reach-guard: damage dealt by the NEW incarnation DOES trigger Scythe.
    runner.cast(prey_2).target_objects(&[bear, hawk]).resolve();
    runner.advance_until_stack_empty();
    assert_returned_with_equipment(&runner, scythe, hawk);
}

/// F3 sibling (CR 400.7): `matches_target_filter_on_damage_record_source` is
/// shared with `ReplacementCondition::DealtDamageThisTurnBySource` (Kumano's
/// Blessing). A blinked host's prior incarnation damage must NOT cause Kumano's
/// Blessing to exile Wall of Omens on death, while damage from the current
/// incarnation DOES exile Suntail Hawk.
#[test]
fn kumanos_blessing_ignores_blinked_host_prior_incarnation_damage() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let blessing = s
        .add_enchantment_to_hand_from_oracle(P0, "Kumano's Blessing", KUMANOS_BLESSING)
        .with_subtypes(vec!["Aura"])
        .id();
    let bear = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let wall = s.add_creature(P1, "Wall of Omens", 0, 4).defender().id();
    let hawk = s.add_creature(P1, "Suntail Hawk", 1, 1).flying().id();
    let prey_1 = s
        .add_spell_to_hand_from_oracle(P0, "Prey Upon", false, PREY_UPON)
        .id();
    let cloudshift = s
        .add_spell_to_hand_from_oracle(P0, "Cloudshift", true, CLOUDSHIFT)
        .id();
    let murder = s
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let prey_2 = s
        .add_spell_to_hand_from_oracle(P0, "Prey Upon", false, PREY_UPON)
        .id();
    let mut runner = s.build();

    runner.cast(prey_1).target_objects(&[bear, wall]).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&wall].zone, Zone::Battlefield);

    runner.cast(cloudshift).target_objects(&[bear]).resolve();
    runner.advance_until_stack_empty();
    runner.cast(blessing).target_objects(&[bear]).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&blessing].attached_to,
        Some(AttachTarget::Object(bear)),
        "Kumano's Blessing must attach to the post-Cloudshift Bears"
    );

    // Wall dies — prior incarnation's damage must NOT trigger Kumano's Blessing exile.
    runner.cast(murder).target_objects(&[wall]).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&wall].zone,
        Zone::Graveyard,
        "CR 400.7: Kumano's Blessing must not exile a victim damaged only by the host's prior incarnation"
    );

    // Reach-guard: damage by the current enchanted Bears DOES exile Suntail Hawk.
    runner.cast(prey_2).target_objects(&[bear, hawk]).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&hawk].zone,
        Zone::Exile,
        "Kumano's Blessing must exile a creature dealt damage by the current enchanted incarnation"
    );
}

/// F4 (CR 603.10a): an equipped creature that deals lethal damage to itself
/// (Wave of Reckoning) dies as its own damage source. Even though a lone
/// departing creature has an empty `co_departed` list, Scythe's look-back must
/// read the dying creature's own departure attachment snapshot, return it under
/// P0's control, and re-attach Scythe to it.
#[test]
fn equipped_creature_killing_itself_with_wave_of_reckoning_returns_with_scythe() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let scythe = s
        .add_artifact_from_oracle(P0, "Scythe of the Wretched", SCYTHE)
        .with_subtypes(vec!["Equipment"])
        .id();
    let bear = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let wave = s
        .add_spell_to_hand_from_oracle(P0, "Wave of Reckoning", false, WAVE_OF_RECKONING)
        .id();
    let mut runner = s.build();

    activate_equip(&mut runner, scythe, bear, 4);
    let pre_death_incarnation = runner.state().objects[&bear].incarnation;

    runner.cast(wave).resolve();
    runner.advance_until_stack_empty();

    assert_returned_with_equipment(&runner, scythe, bear);
    assert!(
        runner.state().objects[&bear].incarnation > pre_death_incarnation,
        "Bear must have died and returned as a new incarnation (not stayed alive)"
    );
}

/// F5 (CR 111.7 + CR 704.5d): a token dealt lethal damage by an equipped
/// creature dies and ceases to exist in SBA before triggers are collected.
/// Unscythe, Killer of Kings must still trigger and put its ability on the
/// stack (where Stifle could counter it); resolving it cannot exile the ceased
/// token and creates no 2/2 black Zombie token.
#[test]
fn unscythe_triggers_on_lethal_damage_token_death_without_creating_zombie() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let unscythe = s
        .add_artifact_from_oracle(P0, "Unscythe, Killer of Kings", UNSCYTHE)
        .with_subtypes(vec!["Equipment"])
        .id();
    let bear = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let raise = s
        .add_spell_to_hand_from_oracle(P1, "Raise the Alarm", true, RAISE_THE_ALARM)
        .id();
    let prey = s
        .add_spell_to_hand_from_oracle(P0, "Prey Upon", false, PREY_UPON)
        .id();
    let mut runner = s.build();

    activate_equip(&mut runner, unscythe, bear, 2);

    // P1 casts Raise the Alarm to create two 1/1 Soldier creature tokens.
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority to P1");
    runner.cast(raise).resolve();
    runner.advance_until_stack_empty();
    let soldier = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| {
            let obj = &runner.state().objects[id];
            obj.controller == P1 && obj.is_token && obj.name == "Soldier"
        })
        .expect("Raise the Alarm must create Soldier tokens under P1's control");

    // P0 fights the Soldier token with Unscythe-equipped Grizzly Bears (5/5).
    // Resolve ONLY Prey Upon so we can observe Unscythe's trigger on the stack.
    runner.cast(prey).target_objects(&[bear, soldier]).commit();
    runner.pass_both_players();

    // CR 704.5d: the Soldier token has already ceased to exist in state.objects,
    // yet CR 111.7 requires Unscythe's trigger to be placed on the stack.
    assert!(
        !runner.state().objects.contains_key(&soldier),
        "CR 704.5d: the dead Soldier token must have ceased to exist before priority"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "CR 111.7: Unscythe's death trigger must go on the stack for the dying token"
    );
    assert!(
        matches!(
            &runner.state().stack[0].kind,
            StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == unscythe
        ),
        "stack top must be Unscythe's triggered ability, got {:?}",
        runner.state().stack[0].kind
    );

    // Let Unscythe's trigger resolve; if prompted for the optional exile, accept it.
    for _ in 0..20 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        if matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ) {
            runner
                .act(GameAction::DecideOptionalEffect { accept: true })
                .expect("accept optional exile on Unscythe trigger");
        } else {
            runner
                .act(GameAction::PassPriority)
                .expect("advance Unscythe trigger resolution");
        }
    }

    assert!(
        runner.state().stack.is_empty(),
        "trigger must finish resolving"
    );
    assert!(
        runner.state().exile.is_empty(),
        "ceased token cannot be exiled"
    );
    let has_zombie = runner.state().battlefield.iter().any(|id| {
        let obj = &runner.state().objects[id];
        obj.controller == P0 && obj.card_types.subtypes.iter().any(|s| s == "Zombie")
    });
    assert!(
        !has_zombie,
        "Unscythe must NOT create a 2/2 Zombie token when the ceased token couldn't be exiled"
    );
}

/// F1 + F6 narrow fence: Vampiric Embrace's "enchanted creature" dies trigger
/// stays `TriggerMode::Unknown` (unsupported in coverage and silent at runtime)
/// rather than firing and mis-targeting the dying creature with the counter.
#[test]
fn vampiric_embrace_stays_unsupported_in_coverage_and_runtime() {
    let parsed = parse_oracle_text(
        VAMPIRIC_EMBRACE,
        "Vampiric Embrace",
        &[],
        &["Enchantment".to_string()],
        &["Aura".to_string()],
    );
    assert!(
        parsed
            .triggers
            .iter()
            .any(|t| matches!(t.mode, TriggerMode::Unknown(_))),
        "Vampiric Embrace's dies trigger must parse as Unknown, got {:?}",
        parsed.triggers
    );

    let face = CardFace {
        name: "Vampiric Embrace".to_string(),
        mana_cost: ManaCost::Cost {
            shards: vec![
                engine::types::mana::ManaCostShard::Black,
                engine::types::mana::ManaCostShard::Black,
            ],
            generic: 2,
        },
        card_type: CardType {
            supertypes: Vec::new(),
            core_types: vec![CoreType::Enchantment],
            subtypes: vec!["Aura".to_string()],
        },
        oracle_text: Some(VAMPIRIC_EMBRACE.to_string()),
        keywords: parsed.extracted_keywords,
        abilities: parsed.abilities,
        triggers: parsed.triggers,
        static_abilities: parsed.statics,
        replacements: parsed.replacements,
        color_identity: vec![ManaColor::Black],
        ..CardFace::default()
    };
    assert!(
        !card_face_coverage(&face).is_supported(),
        "Vampiric Embrace must stay unsupported in coverage"
    );

    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let embrace = s
        .add_enchantment_to_hand_from_oracle(P0, "Vampiric Embrace", "")
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], VAMPIRIC_EMBRACE)
        .id();
    let bear = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let hawk = s.add_creature(P1, "Suntail Hawk", 1, 1).flying().id();
    let prey = s
        .add_spell_to_hand_from_oracle(P0, "Prey Upon", false, PREY_UPON)
        .id();
    let mut runner = s.build();

    runner.cast(embrace).target_objects(&[bear]).resolve();
    runner.advance_until_stack_empty();
    let obj = &runner.state().objects[&embrace];
    assert_eq!(
        obj.attached_to,
        Some(AttachTarget::Object(bear)),
        "embrace zone={:?} keywords={:?} subtypes={:?}",
        obj.zone,
        obj.keywords,
        obj.card_types.subtypes
    );
    // Resolve ONLY Prey Upon (no further priority passes), so a trigger the
    // fight put on the stack would still be sitting there to be observed.
    runner.cast(prey).target_objects(&[bear, hawk]).commit();
    runner.pass_both_players();
    assert_eq!(
        runner.state().objects[&hawk].zone,
        Zone::Graveyard,
        "the fight must kill Suntail Hawk, the creature the trigger would watch"
    );
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Battlefield,
        "the enchanted Grizzly Bears survive the fight"
    );
    assert!(
        runner.state().stack.is_empty(),
        "Vampiric Embrace must stay fenced and put no trigger on the stack, got {:?}",
        runner.state().stack
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "no trigger prompt may be pending, got {:?}",
        runner.state().waiting_for
    );
}

/// Activate Hawkeye's "{T}: Hawkeye deals 1 damage to any target." at `target`
/// and resolve it (and anything it triggers).
fn activate_hawkeye_ping(runner: &mut GameRunner, hawkeye: ObjectId, target: ObjectId) {
    let ping_idx = runner.state().objects[&hawkeye]
        .abilities
        .iter()
        .position(|a| matches!(a.effect.as_ref(), Effect::DealDamage { .. }))
        .expect("Hawkeye must have its {T} ping ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: hawkeye,
            ability_index: ping_idx,
            payment_mode: Default::default(),
        })
        .expect("activate Hawkeye's {T} ping");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::SelectTargets {
                targets: vec![engine::types::ability::TargetRef::Object(target)],
            })
            .expect("target Hawkeye's ping");
    }
    runner.advance_until_stack_empty();
}

/// Who Hawkeye's ping hits before the wipe.
#[derive(Clone, Copy, Debug)]
enum PingVictim {
    /// Hawkeye pings himself: the dying creature is its own damage source.
    Hawkeye,
    /// Hawkeye pings Wall of Omens (0/4), which survives the ping: the dying
    /// creature is another member of the wipe.
    WallOfOmens,
}

/// Battlefield order, which is the order a board wipe moves its permanents.
#[derive(Clone, Copy, Debug)]
enum CastOrder {
    EquipmentFirst,
    HostFirst,
}

/// CR 603.10a + CR 603.6e: Akroma's Vengeance destroys Scythe, the creature
/// it equips, and the creature that creature damaged in one event. Every
/// leaves-the-battlefield record of that event must describe the battlefield
/// immediately before it, whichever member the wipe moves first: Scythe still
/// equipped Hawkeye then, so Scythe's look-back trigger fires for the victim,
/// which returns under P0's control while Scythe stays in the graveyard.
fn wipe_with_scythe_and_equipped_host(order: CastOrder, victim: PingVictim) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let add_scythe = |s: &mut GameScenario| {
        s.add_artifact_from_oracle(P0, "Scythe of the Wretched", SCYTHE)
            .with_subtypes(vec!["Equipment"])
            .id()
    };
    let add_hawkeye = |s: &mut GameScenario| {
        s.add_creature_from_oracle(P0, "Hawkeye, Avenging Archer", 3, 4, HAWKEYE)
            .id()
    };
    let (scythe, hawkeye) = match order {
        CastOrder::EquipmentFirst => {
            let scythe = add_scythe(&mut s);
            (scythe, add_hawkeye(&mut s))
        }
        CastOrder::HostFirst => {
            let hawkeye = add_hawkeye(&mut s);
            (add_scythe(&mut s), hawkeye)
        }
    };
    let wall = s.add_creature(P1, "Wall of Omens", 0, 4).id();
    let vengeance = s
        .add_spell_to_hand_from_oracle(P0, "Akroma's Vengeance", false, AKROMAS_VENGEANCE)
        .id();
    s.with_library_top(P0, &["Forest", "Forest"]);
    let mut runner = s.build();

    activate_equip(&mut runner, scythe, hawkeye, 4);
    let returner = match victim {
        PingVictim::Hawkeye => hawkeye,
        PingVictim::WallOfOmens => wall,
    };
    activate_hawkeye_ping(&mut runner, hawkeye, returner);
    assert_eq!(
        runner.state().objects[&returner].zone,
        Zone::Battlefield,
        "{order:?}/{victim:?}: the ping must not kill its target"
    );

    runner.cast(vengeance).resolve();
    runner.advance_until_stack_empty();

    let state = runner.state();
    assert_eq!(
        state.objects[&scythe].zone,
        Zone::Graveyard,
        "{order:?}/{victim:?}: Akroma's Vengeance destroys Scythe and it stays there"
    );
    let returned = &state.objects[&returner];
    assert_eq!(
        (returned.zone, returned.controller),
        (Zone::Battlefield, P0),
        "{order:?}/{victim:?}: the creature dealt damage by the equipped creature returns \
         under the Scythe controller's control"
    );
    if let PingVictim::WallOfOmens = victim {
        assert_eq!(
            state.objects[&hawkeye].zone,
            Zone::Graveyard,
            "{order:?}/{victim:?}: Hawkeye dealt no damage to himself and stays dead"
        );
    }
}

/// Review F1 (CR 603.10a): the equipped creature damaged itself; the wipe
/// moves Scythe first, then Hawkeye.
#[test]
fn wipe_moving_scythe_first_still_returns_self_damaged_host() {
    wipe_with_scythe_and_equipped_host(CastOrder::EquipmentFirst, PingVictim::Hawkeye);
}

/// Review F1 control: the same game with Hawkeye moved first.
#[test]
fn wipe_moving_host_first_returns_self_damaged_host() {
    wipe_with_scythe_and_equipped_host(CastOrder::HostFirst, PingVictim::Hawkeye);
}

/// Review F1 (CR 603.10a): the equipped creature damaged another creature that
/// dies in the same wipe; the wipe moves Scythe first, then Hawkeye.
#[test]
fn wipe_moving_scythe_first_still_returns_co_destroyed_victim() {
    wipe_with_scythe_and_equipped_host(CastOrder::EquipmentFirst, PingVictim::WallOfOmens);
}

/// Review F1 control: the same game with Hawkeye moved first.
#[test]
fn wipe_moving_host_first_returns_co_destroyed_victim() {
    wipe_with_scythe_and_equipped_host(CastOrder::HostFirst, PingVictim::WallOfOmens);
}

const BONESPLITTER: &str = "Equipped creature gets +2/+0.\nEquip {1}";

/// The building block behind review F1 (CR 603.10a + CR 603.6e): every
/// battlefield-departure record of one simultaneous event describes the
/// battlefield immediately before that event. When a wipe destroys an
/// Equipment and the creature it equips, the creature's record lists the
/// Equipment and the Equipment's record names the creature, whichever of the
/// two the wipe moves first.
fn wipe_records_keep_the_equipment_edge(order: CastOrder) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let add_equipment = |s: &mut GameScenario| {
        s.add_artifact_from_oracle(P0, "Bonesplitter", BONESPLITTER)
            .with_subtypes(vec!["Equipment"])
            .id()
    };
    let (equipment, bear) = match order {
        CastOrder::EquipmentFirst => {
            let equipment = add_equipment(&mut s);
            (equipment, s.add_creature(P0, "Grizzly Bears", 2, 2).id())
        }
        CastOrder::HostFirst => {
            let bear = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
            (add_equipment(&mut s), bear)
        }
    };
    let vengeance = s
        .add_spell_to_hand_from_oracle(P0, "Akroma's Vengeance", false, AKROMAS_VENGEANCE)
        .id();
    let mut runner = s.build();

    activate_equip(&mut runner, equipment, bear, 1);
    let equipment_incarnation = runner.state().objects[&equipment].incarnation;
    runner.cast(vengeance).resolve();
    runner.advance_until_stack_empty();

    let state = runner.state();
    let departure = |id: ObjectId| {
        state
            .zone_changes_this_turn
            .iter()
            .rev()
            .find(|row| row.object_id == id && row.from_zone == Some(Zone::Battlefield))
            .unwrap_or_else(|| panic!("{order:?}: the wipe must record {id:?}'s departure"))
    };
    let bear_row = departure(bear);
    let equipment_row = departure(equipment);
    assert_eq!(
        (state.objects[&bear].zone, state.objects[&equipment].zone),
        (Zone::Graveyard, Zone::Graveyard),
        "{order:?}: the one wipe destroys both"
    );
    assert!(
        bear_row.attachments.iter().any(|attachment| {
            attachment.object_id == equipment
                && attachment
                    .identity
                    .is_some_and(|identity| identity.incarnation == equipment_incarnation)
        }),
        "{order:?}: the creature's record must still list its Equipment, got {:?}",
        bear_row.attachments
    );
    assert_eq!(
        equipment_row.attached_to,
        Some(AttachTarget::Object(bear)),
        "{order:?}: the Equipment's record must still name the creature it equipped"
    );
}

#[test]
fn wipe_records_keep_the_equipment_edge_when_the_equipment_moves_first() {
    wipe_records_keep_the_equipment_edge(CastOrder::EquipmentFirst);
}

#[test]
fn wipe_records_keep_the_equipment_edge_when_the_host_moves_first() {
    wipe_records_keep_the_equipment_edge(CastOrder::HostFirst);
}
