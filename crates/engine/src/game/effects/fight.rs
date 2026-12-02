use std::num::NonZeroU32;

use crate::game::effects::deal_damage::{
    run_object_damage_batch, DamageBatchCompletion, DamageContext, DamageTail,
};
use crate::game::game_object::ObjectIncarnationRefExt;
use crate::types::ability::{
    Effect, EffectError, EffectKind, FightPair, FightPairing, QuantityExpr, QuantityRef,
    ResolvedAbility, TargetFilter, TargetRef,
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

/// CR 608.2c + CR 701.7a: the head of a paired created-object fight ("For each
/// creature your opponents control, create a … token. Each of those tokens fights a
/// different one of those creatures."): one token specification whose count is an
/// `ObjectCount`, followed by a not-yet-stamped `Fight { LastCreated, ParentTarget }`,
/// neither looping. Returns the counted population's filter.
fn paired_fight_freeze_filter(head: &ResolvedAbility) -> Option<&TargetFilter> {
    let Effect::Token {
        count: QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount { filter },
        },
        attach_to: None,
        additional_members,
        ..
    } = &head.effect
    else {
        return None;
    };
    let sub = head.sub_ability.as_deref()?;
    let paired_fight = matches!(
        &sub.effect,
        Effect::Fight {
            subject: TargetFilter::LastCreated,
            target: TargetFilter::ParentTarget,
        }
    );
    // `CastingSpell` operands bind through the count's private referent binding; no
    // paired-fight head carries one (the class is Ezuri's Predation), so refuse
    // rather than read a different population than the count would.
    let reads_casting_spell = crate::game::filter::filter_operands_contain(filter, &|node| {
        matches!(node, TargetFilter::CastingSpell)
    });
    (additional_members.is_empty()
        && head.repeat_for.is_none()
        && paired_fight
        && sub.repeat_for.is_none()
        && sub.context.fight_pairing.is_none()
        && !reads_casting_spell)
        .then_some(filter)
}

/// CR 608.2h + CR 608.2c + CR 111.2: freeze "those creatures" before the creation.
/// The counted population is read once, when the count is (CR 608.2h), so tokens
/// the creation adds (CR 111.2: under the creator's control, or another player's
/// under a control-changing replacement, CR 616.1b) never join it. Pins the
/// members with the count's own resolver and context, rewrites the count to their
/// number so the two are one read, and stamps the paired fight's record. `None`
/// for any other shape. The stamped clone no longer matches, so re-entering the
/// body with it terminates.
pub(crate) fn freeze_paired_fight_head(
    state: &GameState,
    head: &ResolvedAbility,
) -> Option<ResolvedAbility> {
    let filter = paired_fight_freeze_filter(head)?;
    let ctx = crate::game::filter::FilterContext::from_ability_with_controller(
        head,
        head.original_controller.unwrap_or(head.controller),
    );
    let members: Vec<ObjectIncarnationRef> =
        crate::game::quantity::object_count_matching_ids(state, filter, &ctx, head.source_id)
            .into_iter()
            .filter_map(|id| {
                state
                    .objects
                    .get(&id)
                    .map(ObjectIncarnationRef::from_object)
            })
            .collect();
    let mut bound = head.clone();
    if let Effect::Token { count, .. } = &mut bound.effect {
        *count = QuantityExpr::Fixed {
            value: i32::try_from(members.len()).unwrap_or(i32::MAX),
        };
    }
    let sub = bound.sub_ability.as_deref_mut()?;
    sub.context.fight_pairing = Some(Box::new(FightPairing {
        members,
        fighters: None,
        pairs: Vec::new(),
    }));
    Some(bound)
}

/// CR 608.2d: which side of a paired fight the controller matches one at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnchorSide {
    Members,
    Fighters,
}

/// CR 608.2d: the anchors are the side with fewer *open* pins (ties: the counted
/// creatures), recomputed at every step from the record and the board. Each pair
/// removes one open pin from each side, and nothing changes the board between picks
/// (no priority window), so the side is stable through a matching and the anchors
/// never outnumber the partners.
fn anchor_side(open_members: usize, open_fighters: usize) -> AnchorSide {
    if open_fighters < open_members {
        AnchorSide::Fighters
    } else {
        AnchorSide::Members
    }
}

/// The pair an anchor and its partner form, normalized: `fighter` is always the
/// created token (CR 701.7a: "those tokens"), `fought` the counted creature.
fn pair_for(
    side: AnchorSide,
    anchor: ObjectIncarnationRef,
    partner: ObjectIncarnationRef,
) -> FightPair {
    match side {
        AnchorSide::Members => FightPair {
            fighter: partner,
            fought: anchor,
        },
        AnchorSide::Fighters => FightPair {
            fighter: anchor,
            fought: partner,
        },
    }
}

/// The next step of a paired fight's matching.
#[derive(Debug, Clone, PartialEq, Eq)]
enum FightChoice {
    /// CR 608.2d + ruling (extra tokens fight nothing): one side has no open pin;
    /// the other side's open pins stay unmatched.
    Complete,
    /// Exactly one open pin remains on each side, the only state with exactly one
    /// completion of the matching: bound without a prompt.
    Forced(FightPair),
    /// Otherwise the controller picks the first open anchor's partner among every
    /// open partner.
    Choose {
        side: AnchorSide,
        anchor: ObjectIncarnationRef,
        partners: Vec<ObjectIncarnationRef>,
    },
}

/// CR 608.2d + CR 400.7: the single authority for the next matching step, read from the
/// record (members, pinned fighters, pairs so far) and the board. A pin is *open* while it
/// is current (CR 400.7) and not yet in a pair. Fight eligibility is not a matching
/// criterion: CR 701.14b is applied per pair at the batch (`resolve_fight`'s `eligible`
/// filter), so an ineligible pin is still a partner the controller may choose, and its
/// pair deals no damage.
fn next_fight_choice(state: &GameState, record: &FightPairing) -> FightChoice {
    let Some(fighters) = record.fighters.as_deref() else {
        return FightChoice::Complete;
    };
    let matched = |pin: &ObjectIncarnationRef| {
        record
            .pairs
            .iter()
            .any(|pair| pair.fighter == *pin || pair.fought == *pin)
    };
    let open = |pins: &[ObjectIncarnationRef]| -> Vec<ObjectIncarnationRef> {
        pins.iter()
            .filter(|pin| pin.is_current(state) && !matched(pin))
            .copied()
            .collect()
    };
    let open_members = open(&record.members);
    let open_fighters = open(fighters);
    let side = anchor_side(open_members.len(), open_fighters.len());
    let (anchors, partners) = match side {
        AnchorSide::Members => (open_members, open_fighters),
        AnchorSide::Fighters => (open_fighters, open_members),
    };
    let Some(&anchor) = anchors.first() else {
        return FightChoice::Complete;
    };
    match (anchors.len(), partners.as_slice()) {
        (_, []) => FightChoice::Complete,
        (1, &[partner]) => FightChoice::Forced(pair_for(side, anchor, partner)),
        _ => FightChoice::Choose {
            side,
            anchor,
            partners,
        },
    }
}

/// What a paired Fight node does next.
pub(crate) enum FightMatching {
    /// The matching is finished; resolve this node's pairs (phase 1's batch).
    Complete(Box<ResolvedAbility>),
    /// The controller chooses `anchor`'s partner among `partners`; `parked` is the
    /// node to park (forced pairs already recorded).
    Choose {
        parked: Box<ResolvedAbility>,
        anchor: ObjectId,
        partners: Vec<TargetRef>,
    },
}

/// CR 701.7a + CR 608.2d: the matching gate of a paired Fight node. Pins "those
/// tokens" (every object the instruction created, CR 701.7a) on first entry, binds
/// the forced pair (exactly one open pin left on each side), and stops at the first
/// step with a real choice. `None` for a node without a pairing record.
pub(crate) fn fight_matching(
    state: &GameState,
    ability: &ResolvedAbility,
) -> Option<FightMatching> {
    let mut record = ability.context.fight_pairing.as_deref()?.clone();
    if record.fighters.is_none() {
        record.fighters = Some(
            state
                .last_created_token_ids
                .iter()
                .filter_map(|id| state.objects.get(id).map(ObjectIncarnationRef::from_object))
                .collect(),
        );
    }
    let pending = loop {
        match next_fight_choice(state, &record) {
            FightChoice::Complete => break None,
            FightChoice::Forced(pair) => record.pairs.push(pair),
            FightChoice::Choose {
                anchor, partners, ..
            } => break Some((anchor, partners)),
        }
    };
    let mut node = ability.clone();
    node.context.fight_pairing = Some(Box::new(record));
    Some(match pending {
        None => FightMatching::Complete(Box::new(node)),
        Some((anchor, partners)) => FightMatching::Choose {
            parked: Box::new(node),
            anchor: anchor.object_id,
            partners: partners
                .iter()
                .map(|pin| TargetRef::Object(pin.object_id))
                .collect(),
        },
    })
}

/// The pick a parked paired-fight prompt offers: the anchor, its partners, and how a
/// partner becomes a pair.
pub(crate) struct ParkedFightChoice {
    pub(crate) partners: Vec<TargetRef>,
    side: AnchorSide,
    anchor: ObjectIncarnationRef,
    partner_pins: Vec<ObjectIncarnationRef>,
}

/// CR 608.2d: the paired-fight pick a parked chain is waiting on, recomputed from its
/// record by the same authority the gate used (`next_fight_choice`), so the answer and
/// the gate cannot disagree. `None` when the chain is not a parked paired Fight.
pub(crate) fn parked_fight_pairing_pool(
    state: &GameState,
    chain: &ResolvedAbility,
) -> Option<ParkedFightChoice> {
    let record = chain.context.fight_pairing.as_deref()?;
    record.fighters.as_ref()?;
    let FightChoice::Choose {
        side,
        anchor,
        partners,
    } = next_fight_choice(state, record)
    else {
        return None;
    };
    Some(ParkedFightChoice {
        partners: partners
            .iter()
            .map(|pin| TargetRef::Object(pin.object_id))
            .collect(),
        side,
        anchor,
        partner_pins: partners,
    })
}

impl ParkedFightChoice {
    /// CR 608.2d: record the controller's pick on the parked chain. `false` when the pick
    /// is not one of the offered partners.
    pub(crate) fn record(&self, chain: &mut ResolvedAbility, picked: &TargetRef) -> bool {
        let TargetRef::Object(picked) = picked else {
            return false;
        };
        let Some(&partner) = self
            .partner_pins
            .iter()
            .find(|pin| pin.object_id == *picked)
        else {
            return false;
        };
        let Some(record) = chain.context.fight_pairing.as_deref_mut() else {
            return false;
        };
        record.pairs.push(pair_for(self.side, self.anchor, partner));
        true
    }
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
    // The producer (`freeze_paired_fight_head` + `fight_matching`) is covered end-to-end in
    // `tests/integration/ezuri_predation_pairing.rs`; these rows hand-build the paired node to
    // exercise the batch on shapes the matching never reaches (a departed pin). The node is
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

    // --- Paired-fight producer: the freeze recognizer, the matching authority and the parked
    // pick (CR 608.2h + CR 608.2d). Public-cast coverage lives in
    // `tests/integration/ezuri_predation_pairing.rs`; these rows pin each building block's
    // branches on hand-built records. ---

    /// The Ezuri's Predation head as the engine resolves it, built from the card's parsed
    /// Oracle text.
    fn predation_head(state: &GameState, predation: ObjectId) -> ResolvedAbility {
        crate::game::ability_utils::build_resolved_from_def(
            &state.objects[&predation].abilities[0],
            predation,
            P0,
        )
    }

    fn pin_of(state: &GameState, id: ObjectId) -> ObjectIncarnationRef {
        ObjectIncarnationRef::from_object(&state.objects[&id])
    }

    fn matching_record(
        members: &[ObjectIncarnationRef],
        fighters: &[ObjectIncarnationRef],
        pairs: &[FightPair],
    ) -> FightPairing {
        FightPairing {
            members: members.to_vec(),
            fighters: Some(fighters.to_vec()),
            pairs: pairs.to_vec(),
        }
    }

    /// Moves `id` to the graveyard, so a pin taken before the move is no longer current
    /// (CR 400.7).
    fn depart(state: &mut GameState, id: ObjectId) {
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(state, id, Zone::Graveyard, &mut events);
    }

    /// UF-REC: the freeze recognizer accepts the parsed Ezuri's Predation head and refuses
    /// every other shape, including its own stamped output (the termination proof).
    #[test]
    fn paired_fight_freeze_filter_recognizes_only_the_unstamped_paired_head() {
        use crate::types::ability::{ControllerRef, TokenCreationMember, TypedFilter};

        let mut scenario = GameScenario::new();
        let predation = scenario
            .add_spell_to_hand_from_oracle(P0, "Ezuri's Predation", false, EZURIS_PREDATION)
            .id();
        let runner = scenario.build();
        let head = predation_head(runner.state(), predation);
        let opponents_creatures =
            TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::Opponent));
        assert_eq!(
            paired_fight_freeze_filter(&head),
            Some(&opponents_creatures),
            "the parsed head is recognized: {head:#?}"
        );

        // (a) Stamped: the freeze's own output never matches again.
        let mut stamped = head.clone();
        stamped
            .sub_ability
            .as_deref_mut()
            .expect("the head chains the fight")
            .context
            .fight_pairing = Some(Box::default());
        assert_eq!(paired_fight_freeze_filter(&stamped), None, "stamped");

        // (b) A second token specification in the same instruction.
        let mut multi = head.clone();
        let member = TokenCreationMember::new(head.effect.clone()).expect("a single-member token");
        if let Effect::Token {
            additional_members, ..
        } = &mut multi.effect
        {
            additional_members.push(member);
        }
        assert_eq!(
            paired_fight_freeze_filter(&multi),
            None,
            "multi-member head"
        );

        // (c) A looping head.
        let mut looping = head.clone();
        looping.repeat_for = Some(QuantityExpr::Fixed { value: 2 });
        assert_eq!(paired_fight_freeze_filter(&looping), None, "looping head");

        // (d) A fight whose subject is not the created objects.
        let mut self_fight = head.clone();
        self_fight
            .sub_ability
            .as_deref_mut()
            .expect("the head chains the fight")
            .effect = Effect::Fight {
            subject: TargetFilter::SelfRef,
            target: TargetFilter::ParentTarget,
        };
        assert_eq!(paired_fight_freeze_filter(&self_fight), None, "self fight");

        // (e) A fixed count.
        let mut fixed = head.clone();
        if let Effect::Token { count, .. } = &mut fixed.effect {
            *count = QuantityExpr::Fixed { value: 2 };
        }
        assert_eq!(paired_fight_freeze_filter(&fixed), None, "fixed count");

        // (f) A counted population that reads the spell being cast.
        let casting_spell = TargetFilter::Or {
            filters: vec![opponents_creatures.clone(), TargetFilter::CastingSpell],
        };
        assert!(
            crate::game::filter::filter_operands_contain(&casting_spell, &|node| {
                matches!(node, TargetFilter::CastingSpell)
            }),
            "reach: the population names the casting spell"
        );
        let mut casting = head.clone();
        if let Effect::Token { count, .. } = &mut casting.effect {
            *count = QuantityExpr::Ref {
                qty: QuantityRef::ObjectCount {
                    filter: casting_spell,
                },
            };
        }
        assert_eq!(paired_fight_freeze_filter(&casting), None, "casting spell");
    }

    /// UF-FREEZE — CR 608.2h: the freeze pins the counted creatures with the count's resolver,
    /// rewrites the count to their number, stamps the fight's record and changes nothing else.
    #[test]
    fn freeze_paired_fight_head_pins_the_counted_creatures_and_fixes_the_count() {
        let mut scenario = GameScenario::new();
        let predation = scenario
            .add_spell_to_hand_from_oracle(P0, "Ezuri's Predation", false, EZURIS_PREDATION)
            .id();
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
        scenario.add_creature(P0, "Grizzly Bears", 2, 2);
        let runner = scenario.build();
        let state = runner.state();
        let head = predation_head(state, predation);

        let bound = freeze_paired_fight_head(state, &head).expect("the paired head freezes");
        assert!(
            matches!(
                bound.effect,
                Effect::Token {
                    count: QuantityExpr::Fixed { value: 2 },
                    ..
                }
            ),
            "the count is the members' number: {:?}",
            bound.effect
        );
        let record = bound
            .sub_ability
            .as_deref()
            .and_then(|sub| sub.context.fight_pairing.as_deref())
            .expect("the fight is stamped");
        let mut members = record.members.clone();
        members.sort_by_key(|pin| pin.object_id.0);
        let mut expected = vec![pin_of(state, bears), pin_of(state, giant)];
        expected.sort_by_key(|pin| pin.object_id.0);
        assert_eq!(members, expected, "the opponent's creatures, pinned");
        assert_eq!(record.fighters, None);
        assert!(record.pairs.is_empty());

        // Every other field is the input's.
        let mut restored = bound.clone();
        restored.effect = head.effect.clone();
        restored
            .sub_ability
            .as_deref_mut()
            .expect("the head chains the fight")
            .context
            .fight_pairing = None;
        assert_eq!(restored, head);
        assert!(
            freeze_paired_fight_head(state, &bound).is_none(),
            "the stamped head does not freeze again"
        );
    }

    /// UF-SIDE + UF-NEXT (g) — CR 608.2d + CR 400.7: the anchors are the side with fewer open
    /// pins (ties: members), so a departed pin moves the anchors to its side.
    #[test]
    fn the_anchor_side_is_the_side_with_fewer_open_pins() {
        assert_eq!(anchor_side(2, 3), AnchorSide::Members);
        assert_eq!(anchor_side(3, 2), AnchorSide::Fighters);
        assert_eq!(anchor_side(2, 2), AnchorSide::Members, "tie");

        let mut scenario = GameScenario::new();
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
        let b1 = scenario.add_creature(P0, "Phyrexian Beast", 4, 4).id();
        let b2 = scenario.add_creature(P0, "Phyrexian Beast", 4, 4).id();
        let mut runner = scenario.build();
        let [bears_pin, giant_pin, b1_pin, b2_pin] =
            [bears, giant, b1, b2].map(|id| pin_of(runner.state(), id));
        let record = matching_record(&[bears_pin, giant_pin], &[b1_pin, b2_pin], &[]);

        // Reach: with every pin current the entries tie and the members anchor.
        assert_eq!(
            next_fight_choice(runner.state(), &record),
            FightChoice::Choose {
                side: AnchorSide::Members,
                anchor: bears_pin,
                partners: vec![b1_pin, b2_pin],
            }
        );

        depart(runner.state_mut(), b2);
        assert_eq!(
            next_fight_choice(runner.state(), &record),
            FightChoice::Choose {
                side: AnchorSide::Fighters,
                anchor: b1_pin,
                partners: vec![bears_pin, giant_pin],
            },
            "one open fighter left: it anchors and the controller still chooses"
        );
    }

    /// UF-NEXT (a)–(f) — CR 608.2d + CR 400.7 + CR 701.14b: the matching authority's steps.
    #[test]
    fn next_fight_choice_offers_every_open_partner_and_forces_only_the_last_pair() {
        let mut scenario = GameScenario::new();
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
        let b1 = scenario.add_creature(P0, "Phyrexian Beast", 4, 4).id();
        let b2 = scenario.add_creature(P0, "Phyrexian Beast", 4, 4).id();
        let b3 = scenario.add_creature(P0, "Phyrexian Beast", 4, 4).id();
        let land = scenario.add_basic_land(P0, ManaColor::Green);
        let mut runner = scenario.build();
        let [bears_pin, giant_pin, b1_pin, b2_pin, b3_pin, land_pin] =
            [bears, giant, b1, b2, b3, land].map(|id| pin_of(runner.state(), id));
        let state = runner.state();

        // (a) Two open partners: the first open anchor chooses among them.
        assert_eq!(
            next_fight_choice(
                state,
                &matching_record(&[bears_pin, giant_pin], &[b1_pin, b2_pin], &[])
            ),
            FightChoice::Choose {
                side: AnchorSide::Members,
                anchor: bears_pin,
                partners: vec![b1_pin, b2_pin],
            }
        );

        // (b) One open pin on each side: forced, normalized `fighter` = the token.
        assert_eq!(
            next_fight_choice(state, &matching_record(&[bears_pin], &[b1_pin], &[])),
            FightChoice::Forced(FightPair {
                fighter: b1_pin,
                fought: bears_pin,
            })
        );

        // (c) A matched anchor (and its partner) is skipped.
        assert_eq!(
            next_fight_choice(
                state,
                &matching_record(
                    &[bears_pin, giant_pin],
                    &[b1_pin, b2_pin, b3_pin],
                    &[FightPair {
                        fighter: b1_pin,
                        fought: bears_pin,
                    }],
                )
            ),
            FightChoice::Choose {
                side: AnchorSide::Members,
                anchor: giant_pin,
                partners: vec![b2_pin, b3_pin],
            }
        );

        // (f) A current noncreature pin is still offered: CR 701.14b is applied per pair at
        // the batch, not here.
        assert!(!fight_eligible(state, land), "reach: the land cannot fight");
        assert_eq!(
            next_fight_choice(
                state,
                &matching_record(&[bears_pin], &[b1_pin, land_pin], &[])
            ),
            FightChoice::Choose {
                side: AnchorSide::Members,
                anchor: bears_pin,
                partners: vec![b1_pin, land_pin],
            },
            "the noncreature pin is a partner"
        );
        // Positive twin: a creature pin in its place.
        assert_eq!(
            next_fight_choice(
                state,
                &matching_record(&[bears_pin], &[b1_pin, b2_pin], &[])
            ),
            FightChoice::Choose {
                side: AnchorSide::Members,
                anchor: bears_pin,
                partners: vec![b1_pin, b2_pin],
            }
        );

        // (d) A departed partner pin is not offered.
        depart(runner.state_mut(), b3);
        let state = runner.state();
        assert_eq!(
            next_fight_choice(
                state,
                &matching_record(&[bears_pin, giant_pin], &[b1_pin, b2_pin, b3_pin], &[])
            ),
            FightChoice::Choose {
                side: AnchorSide::Members,
                anchor: bears_pin,
                partners: vec![b1_pin, b2_pin],
            }
        );

        // (e) One side has no open pin: complete, the other side's open pins unmatched.
        assert_eq!(
            next_fight_choice(state, &matching_record(&[bears_pin], &[b3_pin], &[])),
            FightChoice::Complete
        );
        assert_eq!(
            next_fight_choice(state, &matching_record(&[], &[b1_pin, b2_pin], &[])),
            FightChoice::Complete
        );
        // An unpinned record is complete defensively.
        assert_eq!(
            next_fight_choice(
                state,
                &FightPairing {
                    members: vec![bears_pin],
                    fighters: None,
                    pairs: Vec::new(),
                }
            ),
            FightChoice::Complete
        );
    }

    /// UF-POOL — CR 608.2d: the parked pick offers the gate's partners in the gate's order,
    /// records only an offered partner, normalizes the pair whichever side anchors, and the
    /// gate then forces the last pair.
    #[test]
    fn the_parked_fight_pick_records_one_normalized_pair_of_an_offered_partner() {
        let mut scenario = GameScenario::new();
        let predation = scenario
            .add_spell_to_hand_from_oracle(P0, "Ezuri's Predation", false, EZURIS_PREDATION)
            .id();
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
        let b1 = scenario.add_creature(P0, "Phyrexian Beast", 4, 4).id();
        let b2 = scenario.add_creature(P0, "Phyrexian Beast", 4, 4).id();
        let runner = scenario.build();
        let state = runner.state();
        let [bears_pin, giant_pin, b1_pin, b2_pin] =
            [bears, giant, b1, b2].map(|id| pin_of(state, id));
        let mut node = ResolvedAbility::new(
            Effect::Fight {
                target: TargetFilter::ParentTarget,
                subject: TargetFilter::LastCreated,
            },
            vec![],
            predation,
            P0,
        );
        node.context.fight_pairing = Some(Box::new(matching_record(
            &[bears_pin, giant_pin],
            &[b1_pin, b2_pin],
            &[],
        )));

        let Some(FightMatching::Choose {
            parked,
            anchor,
            partners,
        }) = fight_matching(state, &node)
        else {
            panic!("two open partners raise a choice");
        };
        assert_eq!(anchor, bears);
        assert_eq!(partners, vec![TargetRef::Object(b1), TargetRef::Object(b2)]);
        let choice = parked_fight_pairing_pool(state, &parked).expect("the parked node waits");
        assert_eq!(
            choice.partners, partners,
            "the gate's pool, in the gate's order"
        );

        let mut chain = (*parked).clone();
        assert!(
            !choice.record(&mut chain, &TargetRef::Object(giant)),
            "not offered"
        );
        assert!(
            !choice.record(&mut chain, &TargetRef::Player(P1)),
            "a player"
        );
        assert_eq!(chain.context.fight_pairing, parked.context.fight_pairing);
        assert!(choice.record(&mut chain, &TargetRef::Object(b2)));
        assert_eq!(
            chain
                .context
                .fight_pairing
                .as_deref()
                .map(|r| r.pairs.clone()),
            Some(vec![FightPair {
                fighter: b2_pin,
                fought: bears_pin,
            }])
        );

        // The resumed gate forces the last pair and completes.
        let Some(FightMatching::Complete(done)) = fight_matching(state, &chain) else {
            panic!("one open pin on each side completes");
        };
        assert_eq!(
            done.context
                .fight_pairing
                .as_deref()
                .map(|r| r.pairs.clone()),
            Some(vec![
                FightPair {
                    fighter: b2_pin,
                    fought: bears_pin,
                },
                FightPair {
                    fighter: b1_pin,
                    fought: giant_pin,
                },
            ])
        );
        assert!(
            parked_fight_pairing_pool(state, &done).is_none(),
            "a complete matching waits on nothing"
        );

        // Fighters anchoring: the pick still records `fighter` = the token.
        let mut fewer_fighters = node.clone();
        fewer_fighters.context.fight_pairing = Some(Box::new(matching_record(
            &[bears_pin, giant_pin],
            &[b1_pin],
            &[],
        )));
        let choice =
            parked_fight_pairing_pool(state, &fewer_fighters).expect("the lone fighter chooses");
        assert_eq!(
            choice.partners,
            vec![TargetRef::Object(bears), TargetRef::Object(giant)]
        );
        assert!(choice.record(&mut fewer_fighters, &TargetRef::Object(giant)));
        assert_eq!(
            fewer_fighters
                .context
                .fight_pairing
                .as_deref()
                .map(|r| r.pairs.clone()),
            Some(vec![FightPair {
                fighter: b1_pin,
                fought: giant_pin,
            }])
        );
    }
}
