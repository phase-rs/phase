//! Read-only evidence for an issued, mandatory land return.
use std::collections::HashSet;

use super::{candidates::SELECTION_POOL_CAP, AiDecisionContract};
use crate::game::{
    exile_links,
    game_object::{GameObject, ObjectIncarnationRefExt},
    replacement, turn_control,
};
use crate::types::{
    ability::{
        AbilityKind, BounceSelection, ControllerRef, Effect, EffectKind, TargetFilter,
        TriggerDefinition, TriggerDefinitionRef, TypedFilter,
    },
    actions::GameAction,
    card_type::CoreType,
    game_state::{GameState, StackEntry, StackEntryKind, WaitingFor},
    identifiers::{ObjectId, ObjectIncarnationRef, LEGACY_INCARNATION},
    player::PlayerId,
    triggers::TriggerMode,
    zones::Zone,
};
use crate::util::Deadline;

pub struct LandReturnPrompt<'a> {
    state: &'a GameState,
    owner: PlayerId,
    pool: &'a [ObjectId],
    pub entering: ObjectIncarnationRef,
}

pub struct LandReturnOption<'a> {
    pub action: &'a GameAction,
    pub land: ObjectIncarnationRef,
    object: &'a GameObject,
    pub linked_hideaway_cards: usize,
}

impl LandReturnOption<'_> {
    pub fn tapped(&self) -> bool {
        self.object.tapped
    }

    /// CR 614.12a: this describes the printed choice, without predicting payment.
    pub fn replay_life(&self) -> Option<i32> {
        let land = self.object;
        // CR 707.5: an unresolved entry copy need not have this face's abilities.
        if land.face_down
            || land.is_copy
            || land.is_token
            || land.layer1_copy_effect.is_some()
            || land.copied_from_zone.is_some()
            || land.base_name_origin.is_some()
            || land.transformed
            || land.modal_back_face
            || land.back_face.is_some()
            || !land.merged_components.is_empty()
            || !land.base_card_types.core_types.contains(&CoreType::Land)
        {
            return None;
        }
        replacement::fixed_untapped_entry_life(&land.base_replacement_definitions)
    }
}

/// CR 608.2d: only the mandatory resolution choice produced by a single bounce.
pub fn mandatory_land_return_prompt(
    state: &GameState,
    owner: PlayerId,
) -> Option<LandReturnPrompt<'_>> {
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        source_id,
        effect_kind: EffectKind::ChangeZone,
        zone: Zone::Battlefield,
        destination: Some(Zone::Hand),
        count: 1,
        min_count: 1,
        up_to: false,
        is_cost_payment: false,
        mass_library_order: None,
        performed_by: None,
        ..
    } = &state.waiting_for
    else {
        return None;
    };
    if *player != owner || cards.is_empty() {
        return None;
    }
    // CR 603.3 + CR 603.6a: authenticate the self-entry occurrence on the stack.
    let entry = state.resolving_stack_entry.as_ref()?;
    let entering = return_occurrence(entry, owner, *source_id, usize::MAX)?.source;
    Some(LandReturnPrompt {
        state,
        owner,
        pool: cards,
        entering,
    })
}

/// CR 603.6a: recognize the definition, independent of any particular entry.
pub fn is_mandatory_land_return_trigger(trigger: &TriggerDefinition) -> bool {
    let Some(head) = trigger.execute.as_deref() else {
        return false;
    };
    if trigger.mode != TriggerMode::ChangesZone
        || trigger.valid_card != Some(TargetFilter::SelfRef)
        || trigger.origin.is_some()
        || !trigger.origin_zones.is_empty()
        || !trigger.zone_change_clauses.is_empty()
        || trigger.destination != Some(Zone::Battlefield)
        || trigger.trigger_zones != [Zone::Battlefield]
        || trigger.optional
        || trigger.condition.is_some()
        || trigger.unless_pay.is_some()
        || head.kind != AbilityKind::Spell
        || head.cost.is_some()
        || head.optional
        || head.optional_targeting
        || head.multi_target.is_some()
        || head.condition.is_some()
        || head.unless_pay.is_some()
    {
        return false;
    }
    // CR 115.1d + CR 608.2c: match the untargeted head, allowing subsequent instructions.
    let Effect::Bounce {
        target: TargetFilter::Typed(filter),
        selection: BounceSelection::AtResolution,
        destination: None | Some(Zone::Hand),
    } = head.effect.as_ref()
    else {
        return false;
    };
    *filter == TypedFilter::land().controller(ControllerRef::You)
}

/// The live prompt has no forecast budget. Only speculative callers may
/// decline a lookup when the entering source has too many definitions.
pub(super) fn return_occurrence(
    entry: &StackEntry,
    owner: PlayerId,
    source_id: ObjectId,
    limit: usize,
) -> Option<&TriggerDefinitionRef> {
    let StackEntryKind::TriggeredAbility {
        source_id: trigger_id,
        ability,
        condition: None,
        ..
    } = &entry.kind
    else {
        return None;
    };
    let snapshot = ability.trigger_source.as_ref()?;
    // CR 113.7a + CR 400.7: entry identity survives departure, including a later return.
    let entering = snapshot.identity.reference;
    // An unknown incarnation cannot tell the entering land from an earlier or later one.
    if snapshot.trigger_entries.len() > limit
        || entering.incarnation == LEGACY_INCARNATION
        || entering.object_id != source_id
        || entry.source_id != source_id
        || *trigger_id != source_id
        || ability.source_id != source_id
        || ability.trigger_definition_ref.as_ref()?.source != entering
        || ability
            .source_incarnation
            .is_some_and(|i| i != entering.incarnation)
        || entry.controller != owner
        || ability.controller != owner
        || snapshot.identity.expected_zone != Zone::Battlefield
        || !snapshot.lki.card_types.contains(&CoreType::Land)
    {
        return None;
    }
    let trigger = ability.triggered_definition()?;
    let head = trigger.execute.as_deref()?;
    if !is_mandatory_land_return_trigger(trigger)
        || ability.kind != AbilityKind::Spell
        || ability.optional
        || ability.optional_targeting
        || ability.multi_target.is_some()
        || ability.condition.is_some()
        || ability.unless_pay.is_some()
        || !ability.targets.is_empty()
        || *head.effect != ability.effect
    {
        return None;
    }
    ability.trigger_definition_ref.as_ref()
}

impl<'a> LandReturnPrompt<'a> {
    /// Authenticate the issued subset before inspecting any linked opportunities.
    /// On expiry only the issued identities are usable for selection.
    pub fn options(
        &self,
        contract: &'a AiDecisionContract,
        deadline: Deadline,
    ) -> Option<Vec<LandReturnOption<'a>>> {
        // CR 724.3 + CR 724.5: the submitter may differ from the controller.
        if contract.state_revision != self.state.state_revision
            || contract.semantic_owner != self.owner
            || contract.authorized_actor
                != turn_control::contract_actor_for_owner(self.state, self.owner)
            || contract.candidates.is_empty()
            || contract.candidates.len() > SELECTION_POOL_CAP
        {
            return None;
        }
        let mut pool: HashSet<_> = self.pool.iter().take(SELECTION_POOL_CAP).copied().collect();
        let mut options = Vec::with_capacity(contract.candidates.len());
        for candidate in &contract.candidates {
            let GameAction::SelectCards { cards } = &candidate.action else {
                return None;
            };
            let [id] = cards.as_slice() else { return None };
            if !pool.remove(id)
                || candidate.metadata.semantic_owner != Some(self.owner)
                || candidate.metadata.actor != Some(contract.authorized_actor)
            {
                return None;
            }
            let object = self.state.objects.get(id)?;
            if object.zone != Zone::Battlefield
                || object.controller != self.owner
                || !object.card_types.core_types.contains(&CoreType::Land)
            {
                return None;
            }
            options.push(LandReturnOption {
                action: &candidate.action,
                land: ObjectIncarnationRef::from_object(object),
                object,
                linked_hideaway_cards: 0,
            });
        }
        if !deadline.expired() {
            if let Some(counts) =
                exile_links::hideaway_counts(self.state, options.iter().map(|o| o.land), deadline)
            {
                for option in &mut options {
                    option.linked_hideaway_cards = counts[&option.land];
                }
            }
        }
        Some(options)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::scenario::{GameScenario, P0, P1};
    use crate::types::phase::Phase;

    #[test]
    fn land_return_requires_bound_trigger_and_current_offers() {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let source=s.add_land_to_hand(P0,"Guildless Commons").from_oracle_text(
            "This land enters tapped.\nWhen this land enters, return a land you control to its owner's hand.\n{T}: Add {C}{C}."
        ).id();
        let other=s.add_land_from_oracle(P0,"Stomping Ground","({T}: Add {R} or {G}.)\nAs this land enters, you may pay 2 life. If you don't, it enters tapped.").id();
        let mut r = s.build();
        r.act(GameAction::PlayLand {
            object_id: source,
            card_id: r.state().objects[&source].card_id,
        })
        .unwrap();
        r.resolve_top();
        let st = r.state();
        let c = AiDecisionContract::issue(st, P0);
        let prompt = mandatory_land_return_prompt(st, P0).unwrap();
        let options = prompt.options(&c, Deadline::none()).unwrap();
        assert_eq!(options.len(), 2);
        assert_eq!(options[1].land.object_id, other);
        assert_eq!(options[1].replay_life(), Some(2));
        assert_eq!(options[0].replay_life(), None);
        assert!(mandatory_land_return_prompt(st, P1).is_none());
        let mut bad = st.clone();
        let StackEntryKind::TriggeredAbility { ability, .. } =
            &mut bad.resolving_stack_entry.as_mut().unwrap().kind
        else {
            panic!()
        };
        ability.trigger_source = None;
        assert!(mandatory_land_return_prompt(&bad, P0).is_none());
        let mut unknown = st.clone();
        let StackEntryKind::TriggeredAbility { ability, .. } =
            &mut unknown.resolving_stack_entry.as_mut().unwrap().kind
        else {
            panic!()
        };
        // Both references agree on the sentinel, so only its rejection declines.
        ability
            .trigger_source
            .as_mut()
            .unwrap()
            .identity
            .reference
            .incarnation = LEGACY_INCARNATION;
        ability
            .trigger_definition_ref
            .as_mut()
            .unwrap()
            .source
            .incarnation = LEGACY_INCARNATION;
        ability.source_incarnation = None;
        assert!(mandatory_land_return_prompt(&unknown, P0).is_none());
        let mut stale = st.clone();
        stale.objects.get_mut(&other).unwrap().controller = P1;
        assert!(mandatory_land_return_prompt(&stale, P0)
            .unwrap()
            .options(&c, Deadline::none())
            .is_none());
        r.act(options[1].action.clone()).unwrap();
        assert_eq!(r.state().objects[&other].zone, Zone::Hand);
        assert!(
            r.state().stack.is_empty()
                && matches!(r.state().waiting_for, WaitingFor::Priority { .. })
        );
    }

    /// Only a choice to pay life as the land enters is a replay cost. Life paid to
    /// activate (Ifnir Deadlands) and a conditional entry (Dragonskull Summit) are not.
    #[test]
    fn life_to_activate_and_conditional_entry_are_not_replay_life() {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let source=s.add_land_to_hand(P0,"Guildless Commons").from_oracle_text(
            "This land enters tapped.\nWhen this land enters, return a land you control to its owner's hand.\n{T}: Add {C}{C}."
        ).id();
        let deadlands=s.add_land_from_oracle(P0,"Ifnir Deadlands","{T}: Add {C}.\n{T}, Pay 1 life: Add {B}.\n{2}{B}{B}, {T}, Sacrifice a Desert: Put two -1/-1 counters on target creature an opponent controls. Activate only as a sorcery.").id();
        let summit=s.add_land_from_oracle(P0,"Dragonskull Summit","This land enters tapped unless you control a Swamp or a Mountain.\n{T}: Add {B} or {R}.").id();
        let mut r = s.build();
        r.act(GameAction::PlayLand {
            object_id: source,
            card_id: r.state().objects[&source].card_id,
        })
        .unwrap();
        r.resolve_top();
        let st = r.state();
        let c = AiDecisionContract::issue(st, P0);
        let options = mandatory_land_return_prompt(st, P0)
            .unwrap()
            .options(&c, Deadline::none())
            .unwrap();
        for land in [deadlands, summit] {
            let option = options.iter().find(|o| o.land.object_id == land).unwrap();
            assert_eq!(option.replay_life(), None);
        }
    }
}
