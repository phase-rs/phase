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
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card::CardFace;
use engine::types::card_type::{CardType, CoreType, Supertype};
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastPaymentMode, PayCostKind, PersistedGameState, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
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
            obj.controller == P1 && obj.is_token && obj.name == "Soldier Token"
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

const VALOR_OF_THE_WORTHY: &str = "Enchant creature\nEnchanted creature gets +1/+1.\nWhen enchanted creature leaves the battlefield, create a 1/1 white Spirit creature token with flying.";
const CYCLONIC_RIFT: &str = "Return target nonland permanent you don't control to its owner's hand.\nOverload {6}{U} (You may cast this spell for its overload cost. If you do, change \"target\" in its text to \"each.\")";
const KAERVEKS_SPITE: &str = "As an additional cost to cast this spell, sacrifice all permanents you control and discard your hand.\nTarget player loses 5 life.";
const KULDOTHA_FORGEMASTER: &str = "{T}, Sacrifice three artifacts: Search your library for an artifact card, put it onto the battlefield, then shuffle.";
const TRISKELION: &str = "This creature enters with three +1/+1 counters on it.\nRemove a +1/+1 counter from this creature: It deals 1 damage to any target.";
const SOL_RING: &str = "{T}: Add {C}{C}.";
const RENOUNCE: &str =
    "Sacrifice any number of permanents. You gain 2 life for each permanent sacrificed this way.";

fn strip_departure_attachments_field(value: &mut serde_json::Value) -> usize {
    match value {
        serde_json::Value::Object(map) => {
            let mut stripped = usize::from(map.remove("departure_attachments").is_some());
            for child in map.values_mut() {
                stripped += strip_departure_attachments_field(child);
            }
            stripped
        }
        serde_json::Value::Array(items) => items
            .iter_mut()
            .map(strip_departure_attachments_field)
            .sum(),
        _ => 0,
    }
}

/// Review 5 F1 (CR 603.10a + CR 903.9b): A v0.147.1 save paused mid-batch on a
/// commander's bounce replacement choice has `DepartureCombatSnapshot` entries
/// without `departure_attachments`. Restoring that save must fall back to the
/// live object rather than overwriting Isamaru's still-live Valor of the Worthy
/// Aura with empty defaults, so the Spirit token trigger still fires.
#[test]
fn legacy_v0147_save_mid_batch_bounce_keeps_live_valor_of_the_worthy_trigger() {
    for to_command_zone in [true, false] {
        let mut s = GameScenario::new_with_format(FormatConfig::commander(), 2, 10754);
        s.at_phase(Phase::PreCombatMain);
        let isamaru = s
            .add_creature(P0, "Isamaru, Hound of Konda", 2, 2)
            .with_subtypes(vec!["Hound"])
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::White],
                generic: 0,
            })
            .id();
        s.with_commander(isamaru);
        let valor = s
            .add_enchantment_to_hand_from_oracle(P0, "Valor of the Worthy", "")
            .with_subtypes(vec!["Aura"])
            .from_oracle_text_with_keywords(&["Enchant"], VALOR_OF_THE_WORTHY)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::White],
                generic: 0,
            })
            .id();
        let rift = s
            .add_spell_to_hand(P1, "Cyclonic Rift", true)
            .from_oracle_text_with_keywords(&["Overload"], CYCLONIC_RIFT)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 1,
            })
            .id();
        s.with_mana_pool(
            P0,
            vec![
                ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]),
            ],
        );
        let mut p1_mana = vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![])];
        p1_mana.extend(colorless_mana(6));
        s.with_mana_pool(P1, p1_mana);

        let mut runner = s.build();
        runner
            .state_mut()
            .objects
            .get_mut(&isamaru)
            .expect("Isamaru exists")
            .card_types
            .supertypes
            .push(Supertype::Legendary);
        // P0 casts commander Isamaru from the command zone, then enchants it with Valor of the Worthy.
        runner.cast(isamaru).resolve();
        runner.advance_until_stack_empty();
        assert_eq!(
            runner.state().objects[&isamaru].zone,
            Zone::Battlefield,
            "reach guard: Isamaru enters the battlefield from the command zone"
        );
        // P0 casts Valor of the Worthy enchanting Isamaru.
        runner.cast(valor).target_objects(&[isamaru]).resolve();
        runner.advance_until_stack_empty();
        assert_eq!(
            runner.state().objects[&valor].attached_to,
            Some(AttachTarget::Object(isamaru)),
            "reach guard: Valor of the Worthy enchants Isamaru before Cyclonic Rift (zone={:?}, waiting_for={:?})",
            runner.state().objects[&valor].zone,
            runner.state().waiting_for
        );

        // P0 passes priority so P1 can cast overloaded Cyclonic Rift.
        runner
            .act(GameAction::PassPriority)
            .expect("P0 passes priority");
        let rift_card_id = runner.state().objects[&rift].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: rift,
                card_id: rift_card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("P1 initiates Cyclonic Rift cast");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::AlternativeCastChoice { .. }
            ),
            "reach guard: Cyclonic Rift offers Overload, got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::ChooseAlternativeCast {
                choice: AlternativeCastDecision::Alternative,
            })
            .expect("P1 chooses Overload");

        // Pass priority until the overloaded bounce pauses on Isamaru's CR 903.9b
        // command-zone replacement choice.
        for _ in 0..8 {
            if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                break;
            }
            runner.act(GameAction::PassPriority).expect("pass priority");
        }
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::CommanderZoneChoice {
                    player: P0,
                    commander_id,
                    ..
                } if commander_id == isamaru
            ) || matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { player: P0, .. }
            ),
            "reach guard: Cyclonic Rift pauses on P0's CR 903.9b choice for Isamaru, got {:?}",
            runner.state().waiting_for
        );

        // Reach guard: Valor of the Worthy is still live on the battlefield and
        // attached to Isamaru at the CR 903.9b pause; a v0.147.1 save without
        // `departure_attachments` would otherwise overwrite this live attachment
        // with empty defaults.
        assert_eq!(
            (
                runner.state().objects[&valor].zone,
                runner.state().objects[&valor].attached_to,
            ),
            (Zone::Battlefield, Some(AttachTarget::Object(isamaru))),
            "reach guard: Valor of the Worthy is still live on Isamaru at the pause"
        );

        // Simulate a v0.147.1 save by stripping `departure_attachments` from every
        // `DepartureCombatSnapshot` in the persisted state.
        let mut wire = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
            .expect("paused state serializes");
        let stripped = strip_departure_attachments_field(&mut wire);
        assert!(
            stripped >= 1,
            "reach guard: paused batch save carried departure_attachments before legacy stripping"
        );

        let restored_state = serde_json::from_value::<PersistedGameState>(wire)
            .expect("legacy v0.147.1 save deserializes")
            .into_game_state()
            .expect("legacy v0.147.1 save restores");
        let mut restored = GameRunner::from_state(restored_state);

        // Answer Isamaru's CR 903.9b choice (either Command zone or Hand).
        match restored.state().waiting_for.clone() {
            WaitingFor::CommanderZoneChoice { .. } => {
                restored
                    .act(GameAction::DecideOptionalEffect {
                        accept: to_command_zone,
                    })
                    .expect("answer commander zone choice");
            }
            WaitingFor::ReplacementChoice { candidates, .. } => {
                let wanted = if to_command_zone {
                    "command zone"
                } else {
                    "hand"
                };
                let index = candidates
                    .iter()
                    .position(|c| c.description.to_ascii_lowercase().contains(wanted))
                    .unwrap_or_else(|| {
                        panic!("expected a {wanted:?} candidate, got {candidates:?}")
                    });
                restored
                    .act(GameAction::ChooseReplacement { index })
                    .expect("answer CR 903.9b replacement choice");
            }
            other => panic!("unexpected restored prompt: {other:?}"),
        }
        restored.advance_until_stack_empty();

        let expected_isamaru_zone = if to_command_zone {
            Zone::Command
        } else {
            Zone::Hand
        };
        assert_eq!(
            restored.state().objects[&isamaru].zone,
            expected_isamaru_zone,
            "to_command_zone={to_command_zone}: Isamaru moved to the chosen zone"
        );
        let spirit_tokens: Vec<_> = restored
            .state()
            .battlefield
            .iter()
            .filter_map(|id| restored.state().objects.get(id))
            .filter(|obj| obj.is_token && obj.controller == P0 && obj.name == "Spirit Token")
            .collect();
        assert_eq!(
            spirit_tokens.len(),
            1,
            "to_command_zone={to_command_zone}: Valor of the Worthy's LTB trigger must create a 1/1 white Spirit token after restoring a legacy save"
        );
    }
}

/// Review 5 F2 (CR 603.10a + CR 601.2h): Equip Hawkeye with Scythe, have him
/// deal 1 damage to himself, then cast Kaervek's Spite ("As an additional cost
/// to cast this spell, sacrifice all permanents you control and discard your
/// hand."). Whichever sacrifice order the player chooses, Scythe's trigger
/// must see the pre-sacrifice attachment edge, return Hawkeye under P0's
/// control, and leave Scythe in the graveyard.
fn kaerveks_spite_with_scythe_and_self_damaged_hawkeye(order: CastOrder) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let scythe = s
        .add_artifact_from_oracle(P0, "Scythe of the Wretched", SCYTHE)
        .with_subtypes(vec!["Equipment"])
        .id();
    let hawkeye = s
        .add_creature_from_oracle(P0, "Hawkeye, Avenging Archer", 3, 4, HAWKEYE)
        .id();
    let spite = s
        .add_spell_to_hand_from_oracle(P0, "Kaervek's Spite", true, KAERVEKS_SPITE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![
                ManaCostShard::Black,
                ManaCostShard::Black,
                ManaCostShard::Black,
            ],
            generic: 0,
        })
        .id();
    let mut runner = s.build();

    activate_equip(&mut runner, scythe, hawkeye, 4);
    activate_hawkeye_ping(&mut runner, hawkeye, hawkeye);

    for _ in 0..3 {
        runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
            ManaType::Black,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    let spite_card_id = runner.state().objects[&spite].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spite,
            card_id: spite_card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("initiate Kaervek's Spite cast");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(engine::types::ability::TargetRef::Player(P1)),
            })
            .expect("target P1 with Kaervek's Spite");
    }

    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::PayCost {
                player: P0,
                kind: PayCostKind::Sacrifice,
                ..
            }
        ),
        "{order:?}: reach guard: Kaervek's Spite prompts to order sacrificed permanents, got {:?}",
        runner.state().waiting_for
    );
    let sacrifice_order = match order {
        CastOrder::EquipmentFirst => vec![scythe, hawkeye],
        CastOrder::HostFirst => vec![hawkeye, scythe],
    };
    runner
        .act(GameAction::SelectCards {
            cards: sacrifice_order,
        })
        .expect("submit sacrifice order");
    runner.advance_until_stack_empty();

    let state = runner.state();
    assert_eq!(
        (
            state.objects[&hawkeye].zone,
            state.objects[&hawkeye].controller
        ),
        (Zone::Battlefield, P0),
        "{order:?}: Hawkeye must return to the battlefield under P0's control"
    );
    assert_eq!(
        state.objects[&scythe].zone,
        Zone::Graveyard,
        "{order:?}: Scythe stays in the graveyard"
    );
    assert_eq!(
        state.players[1].life, 15,
        "{order:?}: Kaervek's Spite resolved for 5 life loss"
    );
}

#[test]
fn kaerveks_spite_returns_self_damaged_host_when_scythe_sacrificed_first() {
    kaerveks_spite_with_scythe_and_self_damaged_hawkeye(CastOrder::EquipmentFirst);
}

#[test]
fn kaerveks_spite_returns_self_damaged_host_when_host_sacrificed_first() {
    kaerveks_spite_with_scythe_and_self_damaged_hawkeye(CastOrder::HostFirst);
}

/// Theme 2 sibling (CR 603.10a + CR 602.2b): Multi-permanent activated
/// sacrifice cost (`SelectedNonSelf`, Kuldotha Forgemaster) must preserve
/// pre-sacrifice attachment edges in both selection orders.
fn kuldotha_forgemaster_sacrifice_cost_with_scythe_and_self_damaged_triskelion(order: CastOrder) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let scythe = s
        .add_artifact_from_oracle(P0, "Scythe of the Wretched", SCYTHE)
        .with_subtypes(vec!["Equipment"])
        .id();
    let triskelion = s
        .add_creature_from_oracle(P0, "Triskelion", 1, 1, TRISKELION)
        .with_plus_counters(3)
        .id();
    let sol_ring = s.add_artifact_from_oracle(P0, "Sol Ring", SOL_RING).id();
    let forgemaster = s
        .add_creature_from_oracle(P0, "Kuldotha Forgemaster", 3, 5, KULDOTHA_FORGEMASTER)
        .id();
    let mut runner = s.build();
    for id in [triskelion, forgemaster] {
        let obj = runner.state_mut().objects.get_mut(&id).unwrap();
        if !obj.card_types.core_types.contains(&CoreType::Artifact) {
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.base_card_types = obj.card_types.clone();
        }
    }

    activate_equip(&mut runner, scythe, triskelion, 4);
    // Have Triskelion deal 1 damage to itself by removing a +1/+1 counter.
    let ping_idx = runner.state().objects[&triskelion]
        .abilities
        .iter()
        .position(|a| matches!(a.effect.as_ref(), Effect::DealDamage { .. }))
        .expect("Triskelion must carry its ping activated ability");
    runner
        .activate(triskelion, ping_idx)
        .target_object(triskelion)
        .resolve();
    runner.advance_until_stack_empty();

    runner
        .act(GameAction::ActivateAbility {
            source_id: forgemaster,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Kuldotha Forgemaster");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::PayCost {
                player: P0,
                kind: PayCostKind::Sacrifice,
                ..
            }
        ),
        "{order:?}: reach guard: Kuldotha Forgemaster prompts to choose three artifacts, got {:?}",
        runner.state().waiting_for
    );
    let sacrifice_order = match order {
        CastOrder::EquipmentFirst => vec![scythe, triskelion, sol_ring],
        CastOrder::HostFirst => vec![triskelion, scythe, sol_ring],
    };
    runner
        .act(GameAction::SelectCards {
            cards: sacrifice_order,
        })
        .expect("choose Kuldotha Forgemaster sacrifices");
    // Kuldotha Forgemaster's ability resolves (empty library -> SearchChoice if prompted).
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::SearchChoice { .. } => {
                runner
                    .act(GameAction::SelectCards { cards: vec![] })
                    .expect("decline empty search");
            }
            other => panic!("{order:?}: unexpected prompt while settling Forgemaster: {other:?}"),
        }
    }

    let state = runner.state();
    assert_eq!(
        (
            state.objects[&triskelion].zone,
            state.objects[&triskelion].controller
        ),
        (Zone::Battlefield, P0),
        "{order:?}: Triskelion must return to the battlefield under P0's control"
    );
    assert_eq!(
        state.objects[&scythe].zone,
        Zone::Graveyard,
        "{order:?}: Scythe stays in the graveyard"
    );
}

#[test]
fn kuldotha_forgemaster_sacrifice_cost_returns_self_damaged_host_scythe_first() {
    kuldotha_forgemaster_sacrifice_cost_with_scythe_and_self_damaged_triskelion(
        CastOrder::EquipmentFirst,
    );
}

#[test]
fn kuldotha_forgemaster_sacrifice_cost_returns_self_damaged_host_host_first() {
    kuldotha_forgemaster_sacrifice_cost_with_scythe_and_self_damaged_triskelion(
        CastOrder::HostFirst,
    );
}

/// Theme 2 sibling (CR 603.10a + CR 701.21a): Simultaneous player-scope
/// sacrifice effect (Renounce) must preserve pre-sacrifice attachment edges
/// whichever permanent is ordered first.
fn renounce_sacrifice_effect_with_scythe_and_self_damaged_hawkeye(order: CastOrder) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let scythe = s
        .add_artifact_from_oracle(P0, "Scythe of the Wretched", SCYTHE)
        .with_subtypes(vec!["Equipment"])
        .id();
    let hawkeye = s
        .add_creature_from_oracle(P0, "Hawkeye, Avenging Archer", 3, 4, HAWKEYE)
        .id();
    let renounce = s
        .add_spell_to_hand_from_oracle(P0, "Renounce", true, RENOUNCE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 1,
        })
        .id();
    let mut runner = s.build();

    activate_equip(&mut runner, scythe, hawkeye, 4);
    activate_hawkeye_ping(&mut runner, hawkeye, hawkeye);

    runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
        ManaType::White,
        ObjectId(0),
        false,
        vec![],
    ));
    runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
        ManaType::Colorless,
        ObjectId(0),
        false,
        vec![],
    ));
    runner.cast(renounce).commit();
    for _ in 0..8 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::EffectZoneChoice { player: P0, .. }
        ),
        "{order:?}: reach guard: Renounce prompts P0 to choose permanents to sacrifice, got {:?}",
        runner.state().waiting_for
    );
    let sacrifice_order = match order {
        CastOrder::EquipmentFirst => vec![scythe, hawkeye],
        CastOrder::HostFirst => vec![hawkeye, scythe],
    };
    runner
        .act(GameAction::SelectCards {
            cards: sacrifice_order,
        })
        .expect("choose permanents for Renounce");
    runner.advance_until_stack_empty();

    let state = runner.state();
    assert_eq!(
        (
            state.objects[&hawkeye].zone,
            state.objects[&hawkeye].controller
        ),
        (Zone::Battlefield, P0),
        "{order:?}: Hawkeye must return to the battlefield under P0's control"
    );
    assert_eq!(
        state.objects[&scythe].zone,
        Zone::Graveyard,
        "{order:?}: Scythe stays in the graveyard"
    );
    assert_eq!(
        state.players[0].life, 24,
        "{order:?}: Renounce gained 4 life for sacrificing two permanents"
    );
}

#[test]
fn renounce_sacrifice_effect_returns_self_damaged_host_scythe_first() {
    renounce_sacrifice_effect_with_scythe_and_self_damaged_hawkeye(CastOrder::EquipmentFirst);
}

#[test]
fn renounce_sacrifice_effect_returns_self_damaged_host_host_first() {
    renounce_sacrifice_effect_with_scythe_and_self_damaged_hawkeye(CastOrder::HostFirst);
}

const SIMIAN_SLING: &str = "Equipped creature gets +1/+1.\nWhenever this creature or equipped creature becomes blocked, it deals 1 damage to defending player.\nReconfigure {2} ({2}: Attach to target creature you control; or unattach from a creature. Reconfigure only as a sorcery. While attached, this isn't a creature.)";
const SILVERQUILL: &str = "Flying, vigilance\nEach instant and sorcery spell you cast has casualty 1. (As you cast that spell, you may sacrifice a creature with power 1 or greater. When you do, copy the spell and you may choose new targets for the copy.)";
const AKKI: &str = "Whenever a nontoken modified creature you control dies, create a 1/1 colorless Spirit creature token. (Equipment, Auras you control, and counters are modifications.)";

/// Review 7 F1 (CR 603.10a + CR 700.9 + CR 601.2h + CR 702.151a): a spell's
/// separate sacrifice payments each snapshot and depart as their own group.
/// Reconfigure Simian Sling onto Silverquill, the Disputant; cast Kaervek's
/// Spite and sacrifice Silverquill for casualty (leaving Simian Sling
/// unattached), then sacrifice the remaining permanents (including Simian
/// Sling) for Spite's own additional cost. Silverquill was modified when it
/// died (CR 700.9), so Akki Ember-Keeper creates a Spirit token; Simian Sling
/// departed in the later payment after Silverquill was already gone, so its
/// departure record must carry `attached_to == None`.
#[test]
fn second_sacrifice_payment_does_not_see_attachment_first_payment_severed() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let akki = s
        .add_creature_from_oracle(P0, "Akki Ember-Keeper", 2, 1, AKKI)
        .id();
    let host = s
        .add_creature(P0, "Silverquill, the Disputant", 4, 4)
        .as_legendary()
        .with_subtypes(vec!["Elder", "Dragon"])
        .from_oracle_text_with_keywords(&["Flying", "Vigilance"], SILVERQUILL)
        .id();
    let sling = s
        .add_creature(P0, "Simian Sling", 1, 1)
        .as_artifact_creature()
        .with_subtypes(vec!["Equipment", "Monkey"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .from_oracle_text_with_keywords(&["Reconfigure"], SIMIAN_SLING)
        .id();
    let spite = s
        .add_spell_to_hand_from_oracle(P0, "Kaervek's Spite", true, KAERVEKS_SPITE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black; 3],
            generic: 0,
        })
        .id();
    let mut runner = s.build();

    // Reach guard + public Reconfigure activation (CR 702.151a + CR 702.151b):
    // attach Simian Sling to Silverquill through its real Reconfigure ability.
    activate_equip(&mut runner, sling, host, 2);
    assert_eq!(
        runner.state().objects[&sling].attached_to,
        Some(AttachTarget::Object(host)),
        "reach guard: Reconfigure attached Simian Sling to Silverquill"
    );
    assert!(
        !runner.state().objects[&sling]
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "CR 702.151b: while attached, Simian Sling is not a creature"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "priority resumed cleanly after Reconfigure resolved"
    );

    let spirits_before = spirit_tokens(&runner);
    let life_before = runner.state().players[1].life;

    for _ in 0..3 {
        runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
            ManaType::Black,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    let card_id = runner.state().objects[&spite].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spite,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Kaervek's Spite");

    let mut paid_casualty = false;
    let mut paid_spite_cost = false;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(engine::types::ability::TargetRef::Player(P1)),
                    })
                    .expect("target P1");
            }
            WaitingFor::OptionalCostChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalCost { index: 0 })
                    .expect("pay casualty 1");
            }
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                choices,
                count,
                ..
            } => {
                if count == 1 {
                    assert!(
                        choices.contains(&host),
                        "reach guard: Silverquill is legal for casualty 1, choices={choices:?}"
                    );
                    paid_casualty = true;
                    runner
                        .act(GameAction::SelectCards { cards: vec![host] })
                        .expect("sacrifice Silverquill for casualty");
                } else {
                    assert!(
                        choices.contains(&sling) && choices.contains(&akki),
                        "reach guard: Spite's cost sacrifices remaining permanents, choices={choices:?}"
                    );
                    paid_spite_cost = true;
                    runner
                        .act(GameAction::SelectCards { cards: choices })
                        .expect("sacrifice remaining permanents for Kaervek's Spite");
                }
            }
            WaitingFor::ManaPayment { .. } => {
                runner.act(GameAction::PassPriority).expect("pay mana");
            }
            _ => break,
        }
    }
    runner.advance_until_stack_empty();

    assert!(
        paid_casualty && paid_spite_cost,
        "reach guard: cast must prompt for both sacrifice payments (casualty={paid_casualty}, spite={paid_spite_cost})"
    );
    let state = runner.state();
    assert!(
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "expected full resolution back to Priority, got stack={} waiting_for={:?}",
        state.stack.len(),
        state.waiting_for
    );
    assert_eq!(
        state.objects[&host].zone,
        Zone::Graveyard,
        "casualty sacrificed Silverquill"
    );
    assert_eq!(
        state.objects[&sling].zone,
        Zone::Graveyard,
        "Spite's cost sacrificed Simian Sling"
    );
    assert_eq!(
        state.objects[&akki].zone,
        Zone::Graveyard,
        "Spite's cost sacrificed Akki Ember-Keeper"
    );
    assert_eq!(
        state.players[1].life,
        life_before - 5,
        "Kaervek's Spite resolved for 5 life loss (Silverquill left during cost payment before CR 601.2i, so its static casualty grant does not trigger a copy)"
    );

    // Positive control (CR 700.9): Silverquill was equipped by Simian Sling
    // when casualty sacrificed it, so Akki Ember-Keeper created one Spirit.
    let host_departure = state
        .zone_changes_this_turn
        .iter()
        .find(|r| r.object_id == host && r.from_zone == Some(Zone::Battlefield))
        .expect("Silverquill battlefield departure record must exist");
    assert!(
        host_departure.attachments.iter().any(|a| a.object_id == sling),
        "CR 603.10a: Silverquill's departure record reflects Simian Sling attached when casualty sacrificed it"
    );
    assert_eq!(
        spirit_tokens(&runner),
        spirits_before + 1,
        "CR 700.9 positive control: Silverquill was modified when casualty sacrificed it, so Akki makes a Spirit"
    );

    // Primary assertion (CR 601.2h + CR 603.10a): Simian Sling left in the
    // second sacrifice payment after Silverquill had already departed and
    // severed the attachment, so its departure record must have no host.
    let sling_departure = state
        .zone_changes_this_turn
        .iter()
        .find(|r| r.object_id == sling && r.from_zone == Some(Zone::Battlefield))
        .expect("Simian Sling battlefield departure record must exist");
    assert!(
        host_departure.turn_zone_change_index < sling_departure.turn_zone_change_index,
        "Silverquill departed in casualty payment before Simian Sling departed in Spite's cost"
    );
    assert_eq!(
        sling_departure.attached_to, None,
        "CR 601.2h + CR 603.10a: Simian Sling left in the second payment after Silverquill was gone, so its departure record must not name Silverquill"
    );
}

fn spirit_tokens(runner: &GameRunner) -> usize {
    runner
        .state()
        .objects
        .values()
        .filter(|o| o.zone == Zone::Battlefield && o.is_token && o.name == "Spirit Token")
        .count()
}
