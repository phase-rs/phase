use std::num::NonZeroU32;

use crate::game::effects::deal_damage::{
    run_object_damage_batch, DamageBatchCompletion, DamageContext, DamageTail,
};
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::types::ability::{
    Effect, EffectError, EffectKind, ResolvedAbility, TargetFilter, TargetRef,
};
use crate::types::card_type::CoreType;
use crate::types::events::GameEvent;
use crate::types::game_state::GameState;
use crate::types::identifiers::{ObjectId, ObjectIncarnationRef};
use crate::types::zones::Zone;

/// CR 701.14a: Resolve the subject creature for a fight effect.
/// - `SelfRef` → the ability's source object (default: "~ fights").
/// - `AttachedTo` → the permanent this Aura/Equipment is attached to
///   ("enchanted creature fights" / "equipped creature fights").
fn resolve_fight_subject(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Result<ObjectId, EffectError> {
    let subject = match &ability.effect {
        Effect::Fight { subject, .. } => subject,
        _ => return Ok(ability.source_id),
    };
    if refers_to_attached(subject) {
        // CR 303.4 + CR 701.14a: "Enchanted creature fights" requires an Object
        // host (a creature). If the source is attached to a player (CR 303.4 +
        // CR 702.5d, Curse cycle), there's no creature subject — surface the
        // same MissingParam error as the unattached case.
        state
            .objects
            .get(&ability.source_id)
            .and_then(|obj| obj.attached_to)
            .and_then(|t| t.as_object())
            .ok_or_else(|| {
                EffectError::MissingParam("Fight subject: source not attached to anything".into())
            })
    } else {
        Ok(ability.source_id)
    }
}

/// Returns true if this filter refers to the permanent the source is attached to
/// (enchanted creature / equipped creature).
fn refers_to_attached(filter: &TargetFilter) -> bool {
    use crate::types::ability::FilterProp;
    matches!(filter, TargetFilter::AttachedTo)
        || matches!(filter, TargetFilter::Typed(tf) if tf.properties.iter().any(|p|
            matches!(p, FilterProp::EnchantedBy | FilterProp::EquippedBy)
        ))
}

/// CR 701.14a + CR 120.10: Resolve the two fighters as `(subject, fought
/// creature)` without mutating state. This is the single authority for the
/// fighter split, so the damage resolver and the "[the fought creature] is
/// dealt excess damage this way" recipient lookup
/// (`previous_effect_excess_amount_from_events`, The Last Agni Kai) never
/// disagree on which object receives the fight damage.
///
/// - Two chosen object targets ("target creature you control fights target
///   creature an opponent controls") → both are fighters and the fought
///   creature is the *second* target.
/// - One chosen object target ("~ fights target creature" / "enchanted creature
///   fights target creature") → the subject is the ability source / attached
///   host and the sole object target is the fought creature.
///
/// `Ok(None)` means the fight can't happen (a dual-target fight reduced to a
/// lone surviving fighter) and must resolve with no damage. It is also the
/// answer for a paired instruction (one carrying a `FightPairing`), which names
/// no single fought creature: its pairs come from [`fight_pairs`].
pub(crate) fn resolve_fight_fighters(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Result<Option<(ObjectId, ObjectId)>, EffectError> {
    // CR 701.14a + CR 608.2c: a paired instruction names no single fought creature; its pairs
    // come from `fight_pairs`.
    if ability.context.fight_pairing.is_some() {
        return Ok(None);
    }
    let object_targets: Vec<ObjectId> = ability
        .targets
        .iter()
        .filter_map(|t| match t {
            TargetRef::Object(id) => Some(*id),
            _ => None,
        })
        .collect();

    // CR 701.14b + CR 608.2b: resolution validation stamped one of THIS node's
    // own declared fighters illegal ("If one or both creatures are illegal
    // targets for a resolving spell or ability that instructs them to fight,
    // neither of them fights or deals damage"). Its declared shape is known, so
    // it must not fall through to the root-slot pair below, which would read
    // another instruction's targets as the fighters.
    if !ability.illegal_local_target_slots.is_empty() {
        return Ok(None);
    }
    // CR 701.14a + CR 608.2c: "those creatures fight each other" — a two-fighter
    // chain (Malamet/Longstalk/Duel) whose declared fighters live in the two
    // earliest chain slots. Under most-recent-only chain propagation the Fight
    // node's LOCAL `targets` carry at most one object, so recover BOTH fighters
    // from the flattened chain root. Fire ONLY when the root genuinely declares
    // two distinct object slots; otherwise fall through untouched, protecting
    // incumbent single-fighter `Fight{ParentTarget}` cards (time to feed,
    // joust, …) whose root has <2 object slots (slot 1 → None).
    //
    // The DECLARED slots decide the shape; the live slot authority decides
    // participation. CR 701.14b: "If one or both creatures are illegal targets
    // for a resolving spell or ability that instructs them to fight, neither of
    // them fights or deals damage" — so a declared pair with an illegal (CR
    // 608.2b) or departed (CR 400.7) fighter is no fight, never a fall-through
    // to the single-fighter shape below.
    if object_targets.len() < 2 {
        if let (Some(TargetRef::Object(a)), Some(TargetRef::Object(b))) = (
            crate::game::targeting::resolve_parent_slot_from_root(state, ability, 0),
            crate::game::targeting::resolve_parent_slot_from_root(state, ability, 1),
        ) {
            if a != b {
                let slot_is_live = |index| {
                    crate::game::targeting::resolve_live_parent_slot_from_root(
                        state, ability, index,
                    )
                    .is_some()
                };
                return Ok((slot_is_live(0) && slot_is_live(1)).then_some((a, b)));
            }
        }
    }

    if object_targets.len() >= 2 {
        return Ok(Some((object_targets[0], object_targets[1])));
    }
    if let Effect::Fight { subject, .. } = &ability.effect {
        if crate::types::ability::fight_subject_needs_target_slot(subject) {
            // CR 701.14a: Dual-target fights require both chosen fighters; do
            // not reinterpret a lone survivor as "~ fights target creature".
            return Ok(None);
        }
        // CR 701.14b + CR 400.7: "~ fights …" whose source left and returned
        // before resolution — the fighter is no longer on the battlefield (the
        // returned permanent is a new object), so neither creature fights.
        if !refers_to_attached(subject) && ability.self_ref_binding(state).is_none() {
            return Ok(None);
        }
    }
    let source_id = resolve_fight_subject(state, ability)?;
    let target_id = object_targets
        .first()
        .copied()
        .ok_or_else(|| EffectError::MissingParam("Fight target".to_string()))?;
    Ok(Some((source_id, target_id)))
}

/// CR 701.14a: the pairs one Fight instruction fights, by its shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FightPairs {
    /// An unpaired instruction ("~ fights target creature", Prey Upon's "Target creature you
    /// control fights target creature you don't control."): at most one pair, from
    /// [`resolve_fight_fighters`].
    Single(Option<(ObjectId, ObjectId)>),
    /// A paired instruction's `FightPairing` pairs whose pins are both current (CR 400.7).
    Paired(Vec<(ObjectId, ObjectId)>),
}

impl FightPairs {
    /// Every pair, whatever the instruction's shape.
    pub(crate) fn into_pairs(self) -> Vec<(ObjectId, ObjectId)> {
        match self {
            Self::Single(pair) => pair.into_iter().collect(),
            Self::Paired(pairs) => pairs,
        }
    }
}

/// CR 701.14a + CR 608.2c: the single source of a Fight instruction's pairs. A paired
/// instruction (one carrying a `FightPairing`, Ezuri's Predation: "Each of those tokens fights a
/// different one of those creatures.") fights its recorded pairs; any other fights the one pair
/// [`resolve_fight_fighters`] names, if any.
pub(crate) fn fight_pairs(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Result<FightPairs, EffectError> {
    match ability.context.fight_pairing.as_deref() {
        Some(record) => Ok(FightPairs::Paired(
            record
                .pairs
                .iter()
                // CR 400.7: a pinned fighter that changed zones is a new object; its pair is gone.
                .filter(|pair| pair.fighter.is_current(state) && pair.fought.is_current(state))
                .map(|pair| (pair.fighter.object_id, pair.fought.object_id))
                .collect(),
        )),
        None => Ok(FightPairs::Single(resolve_fight_fighters(state, ability)?)),
    }
}

/// CR 701.14b + CR 702.26b: A creature can fight only while it is on the
/// battlefield, still a creature, and phased in. A phased-out permanent is
/// treated as though it does not exist (CR 702.26b), so a creature that phased
/// out in response to the fight (e.g. via Teferi's Protection) deals and takes
/// no damage even though its `zone` is still `Battlefield`.
fn fight_eligible(state: &GameState, id: ObjectId) -> bool {
    state.objects.get(&id).is_some_and(|obj| {
        obj.zone == Zone::Battlefield
            && obj.card_types.core_types.contains(&CoreType::Creature)
            && obj.is_phased_in()
    })
}

/// CR 701.14a: Fight — each creature deals damage equal to its power to the other.
///
/// CR 701.14a + CR 608.2f: a fight's pairs, each in both directions, are one simultaneous damage
/// event, so they resolve as one batch: a printed "while" guard on a prevention shield is read once and
/// every portion meets that reading, even one a redirection brings to the guarded host
/// (Undergrowth Champion behind two Nomads en-Kor, then Pit Fight between the Nomads).
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    resolve_fight_damage(state, ability, events).map(|_| ())
}

/// CR 701.14a + CR 608.2f + CR 608.2c: a fight's pairs, each in both directions, as one damage
/// batch, reporting who places its tail.
pub(crate) fn resolve_fight_damage(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<DamageTail, EffectError> {
    crate::game::replacement::with_damage_batch(state, ability, |state| {
        resolve_fight(state, ability, events)
    })
}

/// The body of [`resolve_fight_damage`], run inside the fight's damage batch.
fn resolve_fight(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<DamageTail, EffectError> {
    // CR 701.14a: Resolve the instruction's pairs (`fight_pairs`).
    // - "~ fights target creature" / "it fights target …": one chosen object target;
    //   the subject (~ / enchanted creature) is the other fighter.
    // - "Target creature you control fights another target creature": two chosen
    //   object targets are the fighters; the ability's source (e.g. Ulvenwald
    //   Tracker) is not a participant.
    // - A paired instruction (Ezuri's Predation): its recorded pairs.
    let pairs = fight_pairs(state, ability)?;
    // CR 701.14b + CR 702.26b: a pair with a fighter that left the battlefield, stopped
    // being a creature or phased out doesn't fight; the others still do.
    let eligible = |pairs: Vec<(ObjectId, ObjectId)>| -> Vec<(ObjectId, ObjectId)> {
        pairs
            .into_iter()
            .filter(|&(a, b)| fight_eligible(state, a) && fight_eligible(state, b))
            .collect()
    };
    let fought = match pairs {
        FightPairs::Single(pair) => {
            let fought = eligible(pair.into_iter().collect());
            if fought.is_empty() {
                // CR 701.14a: the unpaired instruction keeps its report of a fight that did
                // not happen (a dual-target fight reduced to a lone fighter, or a fighter that
                // is no longer eligible), so downstream "when a creature fights" triggers
                // observe the (no-op) resolution as before.
                events.push(GameEvent::EffectResolved {
                    kind: EffectKind::Fight,
                    source_id: ability.source_id,
                    subject: None,
                });
                return Ok(DamageTail::Caller);
            }
            fought
        }
        // CR 701.14b + CR 603.2c: a paired instruction reports one occurrence per pair that
        // fought, and none when no pair fought (Foe-Razer Regent ruling: "won't fight and its
        // last ability won't trigger").
        FightPairs::Paired(pairs) => eligible(pairs),
    };
    let Some(occurrences) = NonZeroU32::new(u32::try_from(fought.len()).unwrap_or(u32::MAX)) else {
        return Ok(DamageTail::Caller);
    };

    // CR 701.14a + CR 120.8: past the CR 701.14b checks both creatures of every pair that
    // fights have fought, even one that deals no damage, whatever effect made them fight
    // (Boxing Ring ruling: "a creature that fought due to any effect").
    for &(a, b) in &fought {
        for id in [a, b] {
            if let Some(obj) = state.objects.get(&id) {
                let fighter = ObjectIncarnationRef::from_object(obj);
                state.creatures_fought_this_turn.insert(fighter);
            }
        }
    }

    // CR 701.14a + CR 608.2f + CR 608.2h: every pair's portions are staged from the board before
    // any damage is dealt (ruling: "Each of the "fights" happens at the same time."; "The power
    // of the creatures when the effect resolves is used").
    let mut portions = Vec::new();
    for &pair in &fought {
        stage_fight_portions(state, pair, &mut portions)?;
    }
    run_object_damage_batch(
        state,
        ability,
        DamageBatchCompletion {
            kind: EffectKind::Fight,
            occurrences,
        },
        portions,
        events,
    )
}

/// CR 701.14a: stage one pair's fight damage — each creature deals damage equal to its power to
/// the other — reading both powers from the board as it is now.
fn stage_fight_portions(
    state: &GameState,
    (source_id, target_id): (ObjectId, ObjectId),
    portions: &mut Vec<(DamageContext, TargetRef, u32)>,
) -> Result<(), EffectError> {
    // Read power and controller for both creatures before mutable damage phase.
    let (source_power, source_controller) = {
        let obj = state
            .objects
            .get(&source_id)
            .ok_or(EffectError::ObjectNotFound(source_id))?;
        (obj.power.unwrap_or(0), obj.controller)
    };
    let (target_power, target_controller) = {
        let obj = state
            .objects
            .get(&target_id)
            .ok_or(EffectError::ObjectNotFound(target_id))?;
        (obj.power.unwrap_or(0), obj.controller)
    };

    // CR 701.14a + CR 608.2f + CR 700.1: "Each of those creatures deals damage equal to its
    // power to the other creature": both directions are one simultaneous damage event, so the
    // batch owner applies every replacement to both before dealing either, and asks their
    // CR 616.1 choices in APNAP order, and the instruction completes after all of it. CR 701.14c: a
    // creature fighting itself deals twice its power to itself as a single damage instance.
    // CR 701.14d + CR 120.2b: fight damage is not combat damage.
    let portion = |dealer: ObjectId, controller, recipient: ObjectId, amount| {
        let ctx = DamageContext::from_source(state, dealer)
            .unwrap_or_else(|| DamageContext::fallback(dealer, controller));
        (ctx, TargetRef::Object(recipient), amount)
    };
    if source_id == target_id {
        if source_power > 0 {
            let amount = (source_power as u32).saturating_mul(2);
            portions.push(portion(source_id, source_controller, source_id, amount));
        }
    } else {
        if source_power > 0 {
            portions.push(portion(
                source_id,
                source_controller,
                target_id,
                source_power as u32,
            ));
        }
        if target_power > 0 {
            portions.push(portion(
                target_id,
                target_controller,
                source_id,
                target_power as u32,
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::scenario::{GameRunner, GameScenario, P0, P1};
    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityCondition, Comparator, Effect, FightPair, FightPairing, ManaContribution,
        ManaProduction, QuantityExpr, QuantityRef, TargetFilter,
    };
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::mana::{ManaColor, ManaType};
    use crate::types::player::PlayerId;
    use crate::types::zones::Zone;

    fn make_creature(
        state: &mut GameState,
        owner: PlayerId,
        name: &str,
        power: i32,
        toughness: i32,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            owner,
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.power = Some(power);
        obj.toughness = Some(toughness);
        obj.base_power = Some(power);
        obj.base_toughness = Some(toughness);
        obj.card_types.core_types.push(CoreType::Creature);
        id
    }

    fn make_fight_ability(source: ObjectId, target: ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::Fight {
                target: TargetFilter::Any,
                subject: TargetFilter::SelfRef,
            },
            vec![TargetRef::Object(target)],
            source,
            PlayerId(0),
        )
    }

    #[test]
    fn test_fight_mutual_damage() {
        let mut state = GameState::new_two_player(42);
        let bear = make_creature(&mut state, PlayerId(0), "Bear", 3, 3);
        let wolf = make_creature(&mut state, PlayerId(1), "Wolf", 2, 2);

        let ability = make_fight_ability(bear, wolf);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Bear (3/3) deals 3 damage to Wolf -> Wolf has 3 damage
        assert_eq!(state.objects[&wolf].damage_marked, 3);
        // Wolf (2/2) deals 2 damage to Bear -> Bear has 2 damage
        assert_eq!(state.objects[&bear].damage_marked, 2);
    }

    #[test]
    fn dual_target_fight_uses_both_chosen_creatures_not_ability_source() {
        // CR 701.14a: "Target creature you control fights another target creature"
        // — both chosen creatures fight; the activated source is not a fighter.
        let mut state = GameState::new_two_player(42);
        let tracker = make_creature(&mut state, PlayerId(0), "Ulvenwald Tracker", 1, 1);
        let bear = make_creature(&mut state, PlayerId(0), "Bear", 3, 3);
        let wolf = make_creature(&mut state, PlayerId(1), "Wolf", 2, 2);

        let ability = ResolvedAbility::new(
            Effect::Fight {
                target: TargetFilter::Any,
                subject: TargetFilter::SelfRef,
            },
            vec![TargetRef::Object(bear), TargetRef::Object(wolf)],
            tracker,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&wolf].damage_marked, 3);
        assert_eq!(state.objects[&bear].damage_marked, 2);
        assert_eq!(state.objects[&tracker].damage_marked, 0);
    }

    #[test]
    fn test_fight_emits_damage_events() {
        let mut state = GameState::new_two_player(42);
        let bear = make_creature(&mut state, PlayerId(0), "Bear", 3, 3);
        let wolf = make_creature(&mut state, PlayerId(1), "Wolf", 2, 2);

        let ability = make_fight_ability(bear, wolf);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Should have 2 DamageDealt events + 1 EffectResolved
        let damage_events: Vec<_> = events
            .iter()
            .filter(|e| matches!(e, GameEvent::DamageDealt { .. }))
            .collect();
        assert_eq!(damage_events.len(), 2);
    }

    #[test]
    fn fight_threads_target_excess_damage_to_followup_quantity() {
        let mut state = GameState::new_two_player(42);
        let bear = make_creature(&mut state, PlayerId(0), "Bear", 3, 3);
        let wall = make_creature(&mut state, PlayerId(1), "Wall", 0, 2);
        let mut ability = make_fight_ability(bear, wall);
        let mut mana = ResolvedAbility::new(
            Effect::Mana {
                produced: ManaProduction::AnyOneColor {
                    count: QuantityExpr::Ref {
                        qty: QuantityRef::EventContextAmount,
                    },
                    color_options: vec![ManaColor::Red],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
            vec![],
            bear,
            PlayerId(0),
        );
        mana.condition = Some(AbilityCondition::PreviousEffectAmount {
            comparator: Comparator::GT,
            rhs: QuantityExpr::Fixed { value: 0 },
            channel: crate::types::ability::DamageChannel::Excess,
        });
        ability.sub_ability = Some(Box::new(mana));

        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 1);
    }

    #[test]
    fn fight_excess_damage_followup_condition_rejects_zero_excess() {
        let mut state = GameState::new_two_player(42);
        let bear = make_creature(&mut state, PlayerId(0), "Bear", 2, 2);
        let wall = make_creature(&mut state, PlayerId(1), "Wall", 0, 3);
        let mut ability = make_fight_ability(bear, wall);
        let mut mana = ResolvedAbility::new(
            Effect::Mana {
                produced: ManaProduction::AnyOneColor {
                    count: QuantityExpr::Ref {
                        qty: QuantityRef::EventContextAmount,
                    },
                    color_options: vec![ManaColor::Red],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
            vec![],
            bear,
            PlayerId(0),
        );
        mana.condition = Some(AbilityCondition::PreviousEffectAmount {
            comparator: Comparator::GT,
            rhs: QuantityExpr::Fixed { value: 0 },
            channel: crate::types::ability::DamageChannel::Excess,
        });
        ability.sub_ability = Some(Box::new(mana));

        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 0);
    }

    /// CR 120.10 + CR 701.14a: In a *dual-target* fight (The Last Agni Kai —
    /// "target creature you control fights target creature an opponent controls.
    /// If the creature the opponent controls is dealt excess damage this way,
    /// add that much {R}"), both the excess-gate condition and the "that much"
    /// quantity must read excess dealt to the FOUGHT creature (the second chosen
    /// object target), never the fighting subject (the first).
    ///
    /// Discriminates the fix: the attacker (5/5) is fat and takes no excess from
    /// the 0/1 victim, so the old first-object-target lookup read 0 excess off
    /// the subject and produced no mana. The victim receives 5 damage — 4 excess
    /// beyond its 1 lethal — so the correct recipient lookup adds 4 red mana.
    #[test]
    fn dual_target_fight_excess_reads_fought_creature_not_subject() {
        let mut state = GameState::new_two_player(42);
        let attacker = make_creature(&mut state, PlayerId(0), "Attacker", 5, 5);
        let victim = make_creature(&mut state, PlayerId(1), "Victim", 0, 1);

        // Dual-target fight: both fighters are chosen object targets, ordered
        // [your creature, opponent's creature].
        let mut ability = ResolvedAbility::new(
            Effect::Fight {
                target: TargetFilter::Any,
                subject: TargetFilter::Any,
            },
            vec![TargetRef::Object(attacker), TargetRef::Object(victim)],
            attacker,
            PlayerId(0),
        );
        let mut mana = ResolvedAbility::new(
            Effect::Mana {
                produced: ManaProduction::AnyOneColor {
                    count: QuantityExpr::Ref {
                        qty: QuantityRef::EventContextAmount,
                    },
                    color_options: vec![ManaColor::Red],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
            vec![],
            attacker,
            PlayerId(0),
        );
        mana.condition = Some(AbilityCondition::PreviousEffectAmount {
            comparator: Comparator::GT,
            rhs: QuantityExpr::Fixed { value: 0 },
            channel: crate::types::ability::DamageChannel::Excess,
        });
        ability.sub_ability = Some(Box::new(mana));

        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

        // 4 excess dealt to the fought creature → "add that much {R}" = 4 red.
        assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 4);
        // The subject took no excess (victim has 0 power) — the old lookup would
        // have read 0 here and added no mana.
        assert_eq!(state.objects[&attacker].damage_marked, 0);
        assert_eq!(state.objects[&victim].damage_marked, 5);
    }

    #[test]
    fn test_fight_zero_power_no_damage() {
        let mut state = GameState::new_two_player(42);
        let wall = make_creature(&mut state, PlayerId(0), "Wall", 0, 5);
        let bear = make_creature(&mut state, PlayerId(1), "Bear", 2, 2);

        let ability = make_fight_ability(wall, bear);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Wall has 0 power, deals no damage to Bear
        assert_eq!(state.objects[&bear].damage_marked, 0);
        // Bear has 2 power, deals 2 damage to Wall
        assert_eq!(state.objects[&wall].damage_marked, 2);
    }

    #[test]
    fn fight_lifelink_gains_life() {
        let mut state = GameState::new_two_player(42);
        let lifelinker = make_creature(&mut state, PlayerId(0), "Lifelinker", 3, 3);
        state
            .objects
            .get_mut(&lifelinker)
            .unwrap()
            .keywords
            .push(crate::types::keywords::Keyword::Lifelink);
        let wolf = make_creature(&mut state, PlayerId(1), "Wolf", 2, 2);

        let ability = make_fight_ability(lifelinker, wolf);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // CR 702.15b: Lifelink — controller gains life equal to damage dealt.
        assert_eq!(state.objects[&wolf].damage_marked, 3);
        assert_eq!(state.objects[&lifelinker].damage_marked, 2);
        assert_eq!(state.players[0].life, 23); // 20 + 3 from lifelink
        assert_eq!(state.players[1].life, 20); // unchanged (no lifelink)
    }

    #[test]
    fn fight_aura_enchanted_creature_is_subject() {
        // "Enchanted creature fights target creature" — the Aura is the source,
        // but the enchanted creature should be the fighter, not the Aura.
        let mut state = GameState::new_two_player(42);
        let bear = make_creature(&mut state, PlayerId(0), "Bear", 3, 3);
        let wolf = make_creature(&mut state, PlayerId(1), "Wolf", 2, 2);

        // Create an Aura attached to the bear
        let aura_card_id = CardId(state.next_object_id);
        let aura_id = create_object(
            &mut state,
            aura_card_id,
            PlayerId(0),
            "Test Aura".to_string(),
            Zone::Battlefield,
        );
        let aura = state.objects.get_mut(&aura_id).unwrap();
        aura.card_types.core_types.push(CoreType::Enchantment);
        aura.attached_to = Some(crate::game::game_object::AttachTarget::Object(bear));

        // Fight with subject = enchanted creature (Typed filter with EnchantedBy)
        let ability = ResolvedAbility::new(
            Effect::Fight {
                target: TargetFilter::Any,
                subject: TargetFilter::Typed(
                    crate::types::ability::TypedFilter::creature()
                        .properties(vec![crate::types::ability::FilterProp::EnchantedBy]),
                ),
            },
            vec![TargetRef::Object(wolf)],
            aura_id,
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Bear (3/3) should fight Wolf (2/2), not the Aura
        assert_eq!(state.objects[&wolf].damage_marked, 3);
        assert_eq!(state.objects[&bear].damage_marked, 2);
    }

    /// CR 120.3 + CR 616.1e: When the first direction of fight damage pauses on a
    /// replacement choice, the second direction must be stashed as
    /// `pending_continuation` so it resumes after the choice is answered — not
    /// silently vanish.
    #[test]
    fn fight_with_damage_replacement_on_first_direction() {
        use crate::game::game_object::GameObject;
        use crate::types::ability::{ReplacementDefinition, ReplacementMode};
        use crate::types::game_state::WaitingFor;
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let bear = make_creature(&mut state, PlayerId(0), "Bear", 3, 3);
        let wolf = make_creature(&mut state, PlayerId(1), "Wolf", 2, 2);

        // Install an Optional DamageDone replacement on a host object so the first
        // damage event (bear → wolf) pauses for a player choice.
        let shield_id = ObjectId(state.next_object_id);
        state.next_object_id += 1;
        let mut shield = GameObject::new(
            shield_id,
            CardId(99),
            PlayerId(1),
            "Shield".to_string(),
            Zone::Battlefield,
        );
        shield.replacement_definitions.push(
            ReplacementDefinition::new(ReplacementEvent::DamageDone)
                .mode(ReplacementMode::Optional { decline: None })
                .description("Shield".to_string()),
        );
        state.objects.insert(shield_id, shield);
        state.battlefield.push_back(shield_id);

        let ability = make_fight_ability(bear, wolf);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // First direction paused on the replacement choice.
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ));
        // The rest of the fight was parked for the second direction — previously this
        // branch silently returned Ok(()) and the second direction was dropped.
        let cont = state
            .active_ability_continuation()
            .expect("expected pending_continuation for second-direction fight damage");
        // CR 701.14a + CR 616.1 + CR 101.4: both directions are one batch, carried to their
        // choices before either is asked. The active player P0's bear is affected first (the
        // wolf's 2), so that choice is asked; the bear's 3 to the wolf waits, and the parked
        // fight completes itself once both are dealt.
        match &cont.chain.effect {
            Effect::ResumeDamageBatch {
                kind,
                remaining,
                awaiting,
                ..
            } => {
                assert_eq!(*kind, EffectKind::Fight);
                assert!(remaining.is_empty());
                assert_eq!(awaiting.as_ref().map(|portion| portion.source), Some(wolf));
                let waiting: Vec<(ObjectId, u32)> = cont
                    .chain
                    .context
                    .parked_damage_batch
                    .iter()
                    .flat_map(|parked| {
                        parked
                            .deferred
                            .iter()
                            .map(|choice| (choice.source, choice.amount))
                    })
                    .collect();
                assert_eq!(
                    waiting,
                    vec![(bear, 3)],
                    "bear.power = 3 drives the other direction"
                );
            }
            other => panic!("expected the parked fight, got {other:?}"),
        }
        // Nothing is dealt before every replacement is chosen (CR 120.4b).
        assert_eq!(state.objects[&bear].damage_marked, 0);
        assert_eq!(state.objects[&wolf].damage_marked, 0);
    }

    /// CR 120.3 + CR 616.1e: End-to-end fight+replacement accept delivery.
    /// After accepting the replacement for the first direction, BOTH the
    /// first direction (bear → wolf, previously dropped by handle_replacement_choice)
    /// AND the second direction (wolf → bear, via pending_continuation) must land.
    #[test]
    fn fight_replacement_accepted_delivers_both_directions() {
        use crate::game::engine::apply_as_current;
        use crate::game::game_object::GameObject;
        use crate::types::ability::{ReplacementDefinition, ReplacementMode};
        use crate::types::actions::GameAction;
        use crate::types::game_state::WaitingFor;
        use crate::types::replacements::ReplacementEvent;

        let mut state = GameState::new_two_player(42);
        let bear = make_creature(&mut state, PlayerId(0), "Bear", 3, 3);
        let wolf = make_creature(&mut state, PlayerId(1), "Wolf", 2, 2);

        // Optional DamageDone replacement — fires once, so the first direction pauses
        // for a choice but the second direction applies without prompting.
        let shield_id = ObjectId(state.next_object_id);
        state.next_object_id += 1;
        let mut shield = GameObject::new(
            shield_id,
            CardId(99),
            PlayerId(1),
            "Shield".to_string(),
            Zone::Battlefield,
        );
        shield.replacement_definitions.push(
            ReplacementDefinition::new(ReplacementEvent::DamageDone)
                .mode(ReplacementMode::Optional { decline: None })
                .description("Shield".to_string()),
        );
        state.objects.insert(shield_id, shield);
        state.battlefield.push_back(shield_id);

        // Ensure the controlling player matches the waiting_for player so apply() accepts the action.
        state.priority_player = PlayerId(1);
        state.active_player = PlayerId(1);

        let ability = make_fight_ability(bear, wolf);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        let WaitingFor::ReplacementChoice { player, .. } = &state.waiting_for else {
            panic!("expected ReplacementChoice, got {:?}", state.waiting_for);
        };
        // Set the priority/active player to match the replacement choice player.
        state.priority_player = *player;
        state.waiting_for = WaitingFor::ReplacementChoice {
            player: *player,
            candidate_count: 1,
            candidates: vec![crate::types::game_state::ReplacementCandidateSummary {
                source_id: bear,
                source_name: String::new(),
                description: "Shield".to_string(),
            }],
            kind: Default::default(),
            last_applied_decides: false,
            remember_identity: None,
        };

        // Accept the replacement for bear → wolf (first direction).
        let result = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
            .expect("accept replacement");
        let mut all_events = result.events;

        // CR 120.4b: nothing is dealt until both directions' replacements are chosen.
        assert_eq!(state.objects[&wolf].damage_marked, 0);

        // The other direction (wolf → bear) also meets the Optional Shield replacement.
        // Accept it, and both directions land.
        if matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) {
            let result = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
                .expect("accept second-direction replacement");
            all_events.extend(result.events);
        }

        // CR 120.1 + CR 704.5g: the events record both directions before
        // state-based actions move the lethal-damaged Wolf to its graveyard
        // (CR 400.7: its marked damage does not follow it there).
        let dealt = |source: ObjectId, target: ObjectId, dealt_amount: u32| {
            all_events.iter().any(|event| {
                matches!(
                    event,
                    GameEvent::DamageDealt {
                        source_id,
                        target: TargetRef::Object(recipient),
                        amount,
                        is_combat: false,
                        ..
                    } if *source_id == source && *recipient == target && *amount == dealt_amount
                )
            })
        };
        assert!(
            dealt(bear, wolf, 3),
            "first direction (bear → wolf, 3 damage) must apply"
        );
        assert!(
            dealt(wolf, bear, 2),
            "second direction (wolf → bear, 2 damage) must apply"
        );
        assert_eq!(state.objects[&wolf].zone, Zone::Graveyard);
        assert_eq!(state.objects[&bear].zone, Zone::Battlefield);
        assert_eq!(
            state.objects[&bear].damage_marked, 2,
            "second direction (wolf → bear, 2 damage) must apply"
        );
        assert!(
            state.active_ability_continuation().is_none(),
            "continuation must be consumed"
        );

        // CR 701.14a: The parent `EffectKind::Fight` event must be emitted on the
        // pause-and-resume path so "when a creature fights" triggers (see
        // `trigger_matchers.rs::match_fight`) fire the same way they do on the
        // non-pause tail. Without parent_kind on PendingContinuation, the drain
        // would emit only per-node DealDamage events and the Fight event would
        // be silently lost.
        let fight_events = all_events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    GameEvent::EffectResolved {
                        kind: EffectKind::Fight,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(
            fight_events, 1,
            "exactly one EffectKind::Fight event must fire across the pause-and-resume path; got events = {all_events:#?}",
        );
    }

    #[test]
    fn fight_no_damage_when_source_left_battlefield() {
        use crate::game::zones::move_to_zone;

        let mut state = GameState::new_two_player(42);
        let bear = make_creature(&mut state, PlayerId(0), "Bear", 3, 3);
        let wolf = make_creature(&mut state, PlayerId(1), "Wolf", 2, 2);

        let mut events = Vec::new();
        move_to_zone(&mut state, bear, Zone::Graveyard, &mut events);

        let ability = make_fight_ability(bear, wolf);
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&wolf].damage_marked, 0);
        assert_eq!(state.objects[&bear].damage_marked, 0);
    }

    #[test]
    fn fight_no_damage_when_source_is_no_longer_creature() {
        let mut state = GameState::new_two_player(42);
        let bear = make_creature(&mut state, PlayerId(0), "Bear", 3, 3);
        let wolf = make_creature(&mut state, PlayerId(1), "Wolf", 2, 2);

        state
            .objects
            .get_mut(&bear)
            .unwrap()
            .card_types
            .core_types
            .retain(|t| *t != CoreType::Creature);
        state
            .objects
            .get_mut(&bear)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Land);

        let ability = make_fight_ability(bear, wolf);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&wolf].damage_marked, 0);
        assert_eq!(state.objects[&bear].damage_marked, 0);
    }

    #[test]
    fn fight_no_damage_when_target_left_battlefield() {
        use crate::game::zones::move_to_zone;

        let mut state = GameState::new_two_player(42);
        let bear = make_creature(&mut state, PlayerId(0), "Bear", 3, 3);
        let wolf = make_creature(&mut state, PlayerId(1), "Wolf", 2, 2);

        let mut events = Vec::new();
        move_to_zone(&mut state, wolf, Zone::Exile, &mut events);

        let ability = make_fight_ability(bear, wolf);
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&wolf].damage_marked, 0);
        assert_eq!(state.objects[&bear].damage_marked, 0);
    }

    /// CR 701.14b + CR 702.26b: a fighter that phased out in response to the
    /// fight (e.g. via Teferi's Protection) is treated as though it does not
    /// exist — neither creature deals damage, even though its zone is still
    /// `Battlefield` and it is still a creature. This discriminates the
    /// `is_phased_in()` gate: without it, the stale phased-out creature would
    /// pass `fight_eligible` and wrongly deal/take damage.
    #[test]
    fn fight_no_damage_when_source_phased_out() {
        use crate::game::game_object::{PhaseOutCause, PhaseStatus};

        let mut state = GameState::new_two_player(42);
        let bear = make_creature(&mut state, PlayerId(0), "Bear", 3, 3);
        let wolf = make_creature(&mut state, PlayerId(1), "Wolf", 2, 2);
        // Bear phases out (still on the battlefield, still a creature) before the
        // fight resolves.
        state.objects.get_mut(&bear).unwrap().phase_status = PhaseStatus::PhasedOut {
            cause: PhaseOutCause::Directly,
        };

        let ability = make_fight_ability(bear, wolf);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(
            state.objects[&wolf].damage_marked, 0,
            "wolf takes no damage"
        );
        assert_eq!(
            state.objects[&bear].damage_marked, 0,
            "phased-out bear deals no damage"
        );
    }

    /// CR 701.14a + CR 608.2c: the b2 dual-fight divert must fire ONLY when the
    /// flattened chain root declares two distinct object slots. A 1-slot root
    /// (`resolve_parent_slot_from_root(1) == None`) falls through to the
    /// single-target path; a 2-slot root recovers both fighters. Synthetic,
    /// zero card-data dependency: the two cases differ only in whether a second
    /// chain slot exists. Reverting to a naive `len<2 && ParentTarget` guard
    /// makes the 1-slot case wrongly reinterpret the lone target as a divert.
    #[test]
    fn dual_fight_divert_guarded_on_two_distinct_root_slots() {
        let mut state = GameState::new_two_player(42);
        let a = make_creature(&mut state, PlayerId(0), "A", 3, 3);
        let b = make_creature(&mut state, PlayerId(1), "B", 2, 2);

        // 1-slot root: top node is the Fight with a single local object target and
        // NO sub-chain. flatten_targets_in_chain == [a] → slot 1 is None → divert
        // off → single-target fall-through (subject SelfRef → source, target a).
        let one_slot = ResolvedAbility::new(
            Effect::Fight {
                target: TargetFilter::ParentTarget,
                subject: TargetFilter::SelfRef,
            },
            vec![TargetRef::Object(a)],
            a, // source
            PlayerId(0),
        );
        let fighters = resolve_fight_fighters(&state, &one_slot).unwrap();
        assert_eq!(
            fighters,
            Some((a, a)),
            "1-slot root: no divert; SelfRef subject + sole target → (source, target)"
        );

        // 2-slot root: top node holds [a], a sub-ability node holds [b]. The
        // flattened root is [a, b] → both slots Some & distinct → divert fires.
        let mut two_slot = ResolvedAbility::new(
            Effect::Fight {
                target: TargetFilter::ParentTarget,
                subject: TargetFilter::ParentTarget,
            },
            vec![TargetRef::Object(a)],
            a,
            PlayerId(0),
        );
        let sub = ResolvedAbility::new(
            Effect::TargetOnly {
                target: TargetFilter::Any,
            },
            vec![TargetRef::Object(b)],
            a,
            PlayerId(0),
        );
        two_slot.sub_ability = Some(Box::new(sub));
        let fighters = resolve_fight_fighters(&state, &two_slot).unwrap();
        assert_eq!(
            fighters,
            Some((a, b)),
            "2-slot root: divert recovers both declared fighters (slot0, slot1)"
        );
    }

    #[test]
    fn fight_self_deals_twice_power() {
        let mut state = GameState::new_two_player(42);
        let bear = make_creature(&mut state, PlayerId(0), "Bear", 3, 3);

        let ability = make_fight_ability(bear, bear);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.objects[&bear].damage_marked, 6);

        let damage_events: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::DamageDealt { amount, .. } => Some(*amount),
                _ => None,
            })
            .collect();
        assert_eq!(damage_events, vec![6]);
    }

    // --- Paired fights (one Fight instruction, several pairs: CR 701.14a + CR 608.2f) ---
    //
    // No producer stamps a `FightPairing` yet, so these rows hand-build the paired Fight node
    // that Ezuri's Predation's resolution will stamp ("Each of those tokens fights a different
    // one of those creatures.") and drive it through `resolve_ability_chain`. The node is
    // synthetic; its source is a real Ezuri's Predation object, and every card whose text is
    // exercised is built from its verbatim Oracle text. Grizzly Bears are textless filler.

    const EZURIS_PREDATION: &str = "For each creature your opponents control, create a 4/4 green Phyrexian Beast creature token. Each of those tokens fights a different one of those creatures.";
    const FURNACE_OF_RATH: &str = "If a source would deal damage to a permanent or player, it deals double that damage to that permanent or player instead.";
    const LASHKNIFE_BARRIER: &str = "When this enchantment enters, draw a card.\nIf a source would deal damage to a creature you control, it deals that much damage minus 1 to that creature instead.";
    const NEYITH_OF_THE_DIRE_HUNT: &str = "Whenever one or more creatures you control fight or become blocked, draw a card.\nAt the beginning of combat on your turn, you may pay {2}{R/G}. If you do, double target creature's power until end of turn. That creature must be blocked this combat if able. ({R/G} can be paid with either {R} or {G}.)";
    const FOE_RAZER_REGENT: &str = "Flying\nWhen this creature enters, you may have it fight target creature you don't control.\nWhenever a creature you control fights, put two +1/+1 counters on it at the beginning of the next end step.";

    /// The four Grizzly Bears of a two-pair board: P0's `a` and `b` fight P1's `x` and `y`.
    struct PairBoard {
        predation: ObjectId,
        a: ObjectId,
        b: ObjectId,
        x: ObjectId,
        y: ObjectId,
    }

    fn pair_board(scenario: &mut GameScenario) -> PairBoard {
        let predation = scenario
            .add_spell_to_hand_from_oracle(P0, "Ezuri's Predation", false, EZURIS_PREDATION)
            .id();
        let a = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let b = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let x = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let y = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        PairBoard {
            predation,
            a,
            b,
            x,
            y,
        }
    }

    /// A Fight instruction carrying a `FightPairing` of `pairs` (fighter, fought), each pin the
    /// object's current incarnation.
    fn paired_fight_node(
        state: &GameState,
        source: ObjectId,
        pairs: &[(ObjectId, ObjectId)],
    ) -> ResolvedAbility {
        let pin = |id: ObjectId| ObjectIncarnationRef::from_object(&state.objects[&id]);
        let mut node = ResolvedAbility::new(
            Effect::Fight {
                target: TargetFilter::Any,
                subject: TargetFilter::Any,
            },
            vec![],
            source,
            P0,
        );
        node.context.fight_pairing = Some(Box::new(FightPairing {
            members: pairs.iter().map(|&(_, fought)| pin(fought)).collect(),
            fighters: Some(pairs.iter().map(|&(fighter, _)| pin(fighter)).collect()),
            pairs: pairs
                .iter()
                .map(|&(fighter, fought)| FightPair {
                    fighter: pin(fighter),
                    fought: pin(fought),
                })
                .collect(),
        }));
        node
    }

    fn fight_completions(events: &[GameEvent], source: ObjectId) -> usize {
        events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    GameEvent::EffectResolved {
                        kind: EffectKind::Fight,
                        source_id,
                        ..
                    } if *source_id == source
                )
            })
            .count()
    }

    fn dealt(events: &[GameEvent], source: ObjectId, recipient: ObjectId) -> bool {
        events.iter().any(|event| {
            matches!(
                event,
                GameEvent::DamageDealt {
                    source_id,
                    target: TargetRef::Object(target),
                    is_combat: false,
                    ..
                } if *source_id == source && *target == recipient
            )
        })
    }

    fn fought_this_turn(state: &GameState, id: ObjectId) -> bool {
        state
            .creatures_fought_this_turn
            .iter()
            .any(|fighter| fighter.object_id == id)
    }

    /// CR 120.4b + CR 616.1 + CR 101.4 + CR 603.2c + CR 608.2f: a paired fight is one damage
    /// batch. Every pair's replacements are settled before any pair's damage is dealt, across
    /// every pause, and the batch's one completion carries one occurrence per pair (ruling: "Each
    /// of the "fights" happens at the same time."). Damage to P1's Bears meets both Furnace of
    /// Rath and Lashknife Barrier, so each pair raises at least one CR 616.1 order choice.
    #[test]
    fn paired_fight_settles_every_replacement_before_any_damage_and_completes_once_per_pair() {
        use crate::types::actions::GameAction;
        use crate::types::game_state::WaitingFor;

        let mut scenario = GameScenario::new();
        let board = pair_board(&mut scenario);
        scenario.add_enchantment_from_oracle(P1, "Furnace of Rath", FURNACE_OF_RATH);
        scenario.add_enchantment_from_oracle(P1, "Lashknife Barrier", LASHKNIFE_BARRIER);
        let mut runner: GameRunner = scenario.build();
        let PairBoard {
            predation,
            a,
            b,
            x,
            y,
        } = board;

        let node = paired_fight_node(runner.state(), predation, &[(a, x), (b, y)]);
        let mut all_events = Vec::new();
        crate::game::effects::resolve_ability_chain(runner.state_mut(), &node, &mut all_events, 0)
            .expect("the paired fight resolves");

        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { .. }
            ),
            "reach: a replacement order choice was raised, got {:?}",
            runner.state().waiting_for
        );
        let mut answers = 0;
        while matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ) {
            // CR 120.4b: nothing is dealt while any pair's replacement is still to be chosen.
            for id in [a, b, x, y] {
                assert_eq!(
                    runner.state().objects[&id].damage_marked,
                    0,
                    "no damage before the last answer (after {answers} answers)"
                );
            }
            assert!(
                !all_events
                    .iter()
                    .any(|event| matches!(event, GameEvent::DamageDealt { .. })),
                "no DamageDealt before the last answer (after {answers} answers)"
            );
            // CR 603.2c: the parked batch carries the occurrence count fixed at staging, and
            // never the pair record.
            let carrier = runner
                .state()
                .active_ability_continuation()
                .expect("the paired batch is parked");
            match &carrier.chain.effect {
                Effect::ResumeDamageBatch {
                    kind, occurrences, ..
                } => {
                    assert_eq!(*kind, EffectKind::Fight);
                    assert_eq!(occurrences.get(), 2, "one occurrence per pair");
                }
                other => panic!("expected the parked fight batch, got {other:?}"),
            }
            assert!(
                carrier.chain.context.fight_pairing.is_none(),
                "the pair record stays off the batch carrier"
            );

            let result = runner
                .act(GameAction::ChooseReplacement { index: 0 })
                .expect("the replacement order answer is accepted");
            all_events.extend(result.events);
            answers += 1;
            assert!(answers <= 16, "the paired batch must not loop");
        }
        assert!(
            answers >= 2,
            "reach: each pair raised a choice, got {answers}"
        );

        // CR 701.14a: the last answer delivers all four directions.
        for (source, recipient) in [(a, x), (x, a), (b, y), (y, b)] {
            assert!(
                dealt(&all_events, source, recipient),
                "{source:?} must deal its fight damage to {recipient:?}"
            );
        }
        // CR 603.2c: one completion, two occurrences, after the batch's last damage.
        assert_eq!(fight_completions(&all_events, predation), 2);
        let last_damage = all_events
            .iter()
            .rposition(|event| matches!(event, GameEvent::DamageDealt { .. }))
            .expect("damage was dealt");
        let first_completion = all_events
            .iter()
            .position(|event| {
                matches!(
                    event,
                    GameEvent::EffectResolved {
                        kind: EffectKind::Fight,
                        ..
                    }
                )
            })
            .expect("the fight completed");
        assert!(
            first_completion > last_damage,
            "the completion follows the batch's last damage"
        );
        assert!(runner.state().active_ability_continuation().is_none());
        assert!(runner.state().stack.is_empty());
    }

    /// CR 603.2c: the paired completion's occurrences meet the existing trigger grouping. A
    /// "one or more" trigger fires once (Neyith ruling: "You draw just one card … no matter how
    /// many creatures you control fought"); a per-creature trigger fires once per pair (Foe-Razer
    /// Regent: "Whenever a creature you control fights").
    #[test]
    fn paired_fight_occurrences_meet_one_or_more_and_per_creature_fight_triggers() {
        let trigger_counts = |paired: bool| -> (usize, usize) {
            let mut scenario = GameScenario::new();
            let neyith = scenario
                .add_creature_from_oracle(
                    P0,
                    "Neyith of the Dire Hunt",
                    3,
                    3,
                    NEYITH_OF_THE_DIRE_HUNT,
                )
                .id();
            let foe_razer = scenario
                .add_creature(P0, "Foe-Razer Regent", 4, 5)
                .from_oracle_text_with_keywords(&["Flying"], FOE_RAZER_REGENT)
                .id();
            let board = pair_board(&mut scenario);
            let mut runner = scenario.build();
            let node = if paired {
                paired_fight_node(
                    runner.state(),
                    board.predation,
                    &[(board.a, board.x), (board.b, board.y)],
                )
            } else {
                // Prey Upon's shape: "Target creature you control fights target creature you
                // don't control."
                ResolvedAbility::new(
                    Effect::Fight {
                        target: TargetFilter::Any,
                        subject: TargetFilter::Any,
                    },
                    vec![TargetRef::Object(board.a), TargetRef::Object(board.x)],
                    board.predation,
                    P0,
                )
            };
            let mut events = Vec::new();
            crate::game::effects::resolve_ability_chain(runner.state_mut(), &node, &mut events, 0)
                .expect("the fight resolves");
            let pending =
                crate::game::triggers::collect_pending_triggers(runner.state_mut(), &events);
            let count = |source: ObjectId| {
                pending
                    .iter()
                    .filter(|context| context.pending.source_id == source)
                    .count()
            };
            (count(neyith), count(foe_razer))
        };

        assert_eq!(
            trigger_counts(false),
            (1, 1),
            "reach: one unpaired fight meets both triggers once"
        );
        let (neyith, foe_razer) = trigger_counts(true);
        assert_eq!(neyith, 1, "one or more creatures fought: one trigger");
        assert_eq!(foe_razer, 2, "a creature you control fought in each pair");
    }

    /// CR 701.14b + CR 702.26b: a paired instruction fights each pair whose creatures can still
    /// fight, and reports nothing when none can (Foe-Razer Regent ruling: "won't fight and its
    /// last ability won't trigger").
    #[test]
    fn paired_fight_with_no_fighting_pair_deals_and_reports_nothing() {
        use crate::game::game_object::{PhaseOutCause, PhaseStatus};

        let assert_nothing = |state: &GameState, events: &[GameEvent], case: &str| {
            assert!(
                !events.iter().any(|event| matches!(
                    event,
                    GameEvent::EffectResolved {
                        kind: EffectKind::Fight,
                        ..
                    } | GameEvent::DamageDealt { .. }
                )),
                "{case}: no Fight occurrence and no damage"
            );
            assert!(state.creatures_fought_this_turn.is_empty(), "{case}");
            assert!(state.active_ability_continuation().is_none(), "{case}");
        };

        // (i) A record with no pairs.
        let mut scenario = GameScenario::new();
        let board = pair_board(&mut scenario);
        let mut runner = scenario.build();
        let node = paired_fight_node(runner.state(), board.predation, &[]);
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(runner.state_mut(), &node, &mut events, 0)
            .expect("an empty paired fight resolves");
        assert_nothing(runner.state(), &events, "no pairs");

        // (ii) Two pairs whose fought creatures both phased out.
        let mut scenario = GameScenario::new();
        let board = pair_board(&mut scenario);
        let mut runner = scenario.build();
        let node = paired_fight_node(
            runner.state(),
            board.predation,
            &[(board.a, board.x), (board.b, board.y)],
        );
        for id in [board.x, board.y] {
            runner
                .state_mut()
                .objects
                .get_mut(&id)
                .unwrap()
                .phase_status = PhaseStatus::PhasedOut {
                cause: PhaseOutCause::Directly,
            };
        }
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(runner.state_mut(), &node, &mut events, 0)
            .expect("an ineligible paired fight resolves");
        assert_nothing(runner.state(), &events, "every fought creature phased out");

        // (iii) Reach-guard: the same board with only `y` phased out fights the other pair.
        let mut scenario = GameScenario::new();
        let board = pair_board(&mut scenario);
        let mut runner = scenario.build();
        let node = paired_fight_node(
            runner.state(),
            board.predation,
            &[(board.a, board.x), (board.b, board.y)],
        );
        runner
            .state_mut()
            .objects
            .get_mut(&board.y)
            .unwrap()
            .phase_status = PhaseStatus::PhasedOut {
            cause: PhaseOutCause::Directly,
        };
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(runner.state_mut(), &node, &mut events, 0)
            .expect("a partly eligible paired fight resolves");
        assert_eq!(fight_completions(&events, board.predation), 1);
        assert!(dealt(&events, board.a, board.x));
        assert!(dealt(&events, board.x, board.a));
        assert!(!dealt(&events, board.b, board.y));
        assert!(!dealt(&events, board.y, board.b));
        let state = runner.state();
        assert!(fought_this_turn(state, board.a) && fought_this_turn(state, board.x));
        assert!(
            !fought_this_turn(state, board.b) && !fought_this_turn(state, board.y),
            "the phased-out pair did not fight"
        );
    }

    /// CR 400.7: a pair whose pinned creature changed zones is gone, even when the new object
    /// is back on the battlefield under the same storage id; the other pairs still fight.
    #[test]
    fn paired_fight_drops_a_pair_whose_pin_is_no_longer_current() {
        use crate::game::zones::move_to_zone;

        let mut scenario = GameScenario::new();
        let board = pair_board(&mut scenario);
        let mut runner = scenario.build();
        let node = paired_fight_node(
            runner.state(),
            board.predation,
            &[(board.a, board.x), (board.b, board.y)],
        );
        let mut moves = Vec::new();
        move_to_zone(runner.state_mut(), board.y, Zone::Graveyard, &mut moves);
        move_to_zone(runner.state_mut(), board.y, Zone::Battlefield, &mut moves);
        let returned = &runner.state().objects[&board.y];
        assert_eq!(returned.zone, Zone::Battlefield);
        assert!(
            returned.card_types.core_types.contains(&CoreType::Creature),
            "the returned object can fight, so only its pin keeps it out"
        );

        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(runner.state_mut(), &node, &mut events, 0)
            .expect("the paired fight resolves");

        let state = runner.state();
        assert_eq!(state.objects[&board.y].damage_marked, 0);
        assert_eq!(state.objects[&board.b].damage_marked, 0);
        assert!(!fought_this_turn(state, board.y));
        assert!(!fought_this_turn(state, board.b));
        // Reach: the current pair fought.
        assert_eq!(state.objects[&board.a].damage_marked, 2);
        assert_eq!(state.objects[&board.x].damage_marked, 2);
        assert_eq!(fight_completions(&events, board.predation), 1);
    }

    /// CR 701.14a + CR 608.2c: a paired instruction names no single fought creature, and its
    /// pairs come from its record, not from its targets.
    #[test]
    fn a_paired_node_names_no_single_fought_creature() {
        let mut scenario = GameScenario::new();
        let board = pair_board(&mut scenario);
        let runner = scenario.build();
        let state = runner.state();

        let mut paired = paired_fight_node(state, board.predation, &[(board.a, board.x)]);
        paired.targets = vec![TargetRef::Object(board.a), TargetRef::Object(board.x)];
        assert_eq!(resolve_fight_fighters(state, &paired).unwrap(), None);
        assert_eq!(
            fight_pairs(state, &paired).unwrap(),
            FightPairs::Paired(vec![(board.a, board.x)])
        );

        // Reach: the same node without its record is the unpaired dual-target fight.
        let mut unpaired = paired.clone();
        unpaired.context.fight_pairing = None;
        assert_eq!(
            resolve_fight_fighters(state, &unpaired).unwrap(),
            Some((board.a, board.x))
        );
        assert_eq!(
            fight_pairs(state, &unpaired).unwrap(),
            FightPairs::Single(Some((board.a, board.x)))
        );

        // The record wins when it and the targets disagree.
        let mut disagreeing = paired_fight_node(state, board.predation, &[(board.b, board.y)]);
        disagreeing.targets = vec![TargetRef::Object(board.a), TargetRef::Object(board.x)];
        assert_eq!(
            fight_pairs(state, &disagreeing).unwrap(),
            FightPairs::Paired(vec![(board.b, board.y)])
        );
    }

    /// CR 701.14a + CR 608.2d: a Fight instruction's pair record is node-local. The chain
    /// hand-off never gives a child its parent's record and never erases the child's own.
    #[test]
    fn a_fight_pairing_never_reaches_a_child_and_survives_the_hand_off() {
        let mut scenario = GameScenario::new();
        let board = pair_board(&mut scenario);
        let mut runner = scenario.build();
        let record_node = paired_fight_node(runner.state(), board.predation, &[(board.a, board.x)]);
        let plain_fight = || {
            ResolvedAbility::new(
                Effect::Fight {
                    target: TargetFilter::Any,
                    subject: TargetFilter::Any,
                },
                vec![],
                board.predation,
                P0,
            )
        };

        // (a) A parent with a record hands its context to a child without one.
        let mut parent = record_node.clone();
        parent.context.cast_from_zone = Some(Zone::Hand);
        let mut child = plain_fight();
        crate::game::effects::apply_parent_chain_context(
            &mut child,
            &parent,
            None,
            runner.state_mut(),
        );
        assert_eq!(
            child.context.cast_from_zone,
            Some(Zone::Hand),
            "reach: the hand-off ran"
        );
        assert!(
            child.context.fight_pairing.is_none(),
            "a child never inherits its parent's pair record"
        );

        // (b) A child with its own record keeps it under a parent without one.
        let mut parent = plain_fight();
        parent.context.cast_from_zone = Some(Zone::Hand);
        let mut child = record_node.clone();
        crate::game::effects::apply_parent_chain_context(
            &mut child,
            &parent,
            None,
            runner.state_mut(),
        );
        assert_eq!(
            child.context.cast_from_zone,
            Some(Zone::Hand),
            "reach: the hand-off ran"
        );
        assert_eq!(
            child.context.fight_pairing, record_node.context.fight_pairing,
            "the child keeps its own pair record"
        );
    }
}
