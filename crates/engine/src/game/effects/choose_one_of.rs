use std::collections::HashSet;

use crate::game::ability_utils::build_resolved_from_def;
use crate::game::players;
use crate::types::ability::{
    AbilityDefinition, ChooseOneOfKind, Effect, EffectError, EffectKind, ResolvedAbility,
    TargetFilter, TargetRef,
};
use crate::types::events::GameEvent;
use crate::types::game_state::{
    GameState, ParentTargetOccurrences, PendingChooseOneOf, ResolvingTriggerContext, WaitingFor,
};
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;
use crate::types::proposed_event::AppliedReplacementKey;

/// CR 701.55a-b + CR 608.2d: Prompt the instructed player to choose one
/// branch at resolution. Villainous choices allow impossible options.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let (chooser, branches) = match &ability.effect {
        Effect::ChooseOneOf {
            chooser, branches, ..
        } => (chooser, branches.clone()),
        _ => return Err(EffectError::MissingParam("ChooseOneOf".to_string())),
    };

    if branches.is_empty() {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::ChooseOneOf,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    let players = choosing_players(state, ability, chooser);
    if players.is_empty() {
        // CR 608.2d: A branch choice must be made by an eligible player. An
        // empty chooser set means the effect cannot legally begin — fail loud
        // instead of silently resolving nothing (issue #927 class).
        return Err(EffectError::InvalidParam(format!(
            "ChooseOneOf: no eligible player for chooser {chooser:?}"
        )));
    }
    // CR 608.2 (run boon-blockers-20261010): capture the live trigger-event
    // context ONCE at prompt time — the pause below destroys
    // resolution-scoped context, and at branch time the event is already None.
    let trigger_context = ResolvingTriggerContext::capture(state);
    let mut context = ability.context.clone();
    context.branch_instruction_card_type = ability.instruction_card_type;
    let mut request = PromptRequest {
        controller: ability.controller,
        source_id: ability.source_id,
        branches,
        parent_occurrences: ParentTargetOccurrences::of(ability),
        context,
        continuation: ability.sub_ability.clone(),
        replacement_applied: ability.replacement_applied.clone(),
        players,
        trigger_context,
    };
    // CR 608.2d: only the disclosure must be possible, regardless of the card's type.
    if crate::types::ability::is_hand_or_top_reveal(&ability.effect) {
        let player = request.players[0];
        for branch in std::mem::take(&mut request.branches) {
            let head = bind_branch(
                &branch,
                request.source_id,
                request.controller,
                player,
                &request.parent_occurrences,
                request.context.clone(),
                request.replacement_applied.clone(),
            );
            let impossible = match head.effect {
                Effect::ChooseFromZone { .. } => {
                    super::choose_from_zone::choice_pool_is_empty(state, &head)?
                }
                _ => super::optional_instruction_is_infeasible(state, &head, None),
            };
            if !impossible {
                request.branches.push(branch);
            }
        }
        match request.branches.len() {
            0 => {
                // CR 609.3: skip the reveal-dependent instruction, not a later sibling.
                if let Some(next) = super::next_independent_instruction(
                    request
                        .continuation
                        .as_deref()
                        .and_then(|gate| gate.sub_ability.as_deref()),
                ) {
                    super::resolve_ability_chain(state, next, events, 1)?;
                }
            }
            1 => execute_branch(
                state,
                BranchSelection {
                    player,
                    controller: request.controller,
                    source_id: request.source_id,
                    branches: request.branches,
                    parent_occurrences: request.parent_occurrences,
                    context: request.context,
                    continuation: request.continuation,
                    replacement_applied: request.replacement_applied,
                    remaining_players: vec![],
                    trigger_context: request.trigger_context,
                    index: 0,
                },
                events,
            )?,
            _ => prompt_next(state, request),
        }
    } else {
        prompt_next(state, request);
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::ChooseOneOf,
        source_id: ability.source_id,
        subject: None,
    });
    Ok(())
}

pub(crate) struct PromptRequest {
    pub controller: PlayerId,
    pub source_id: ObjectId,
    pub branches: Vec<AbilityDefinition>,
    pub parent_occurrences: ParentTargetOccurrences,
    pub context: crate::types::ability::SpellContext,
    pub continuation: Option<Box<ResolvedAbility>>,
    pub replacement_applied: HashSet<AppliedReplacementKey>,
    pub players: Vec<PlayerId>,
    pub trigger_context: Option<ResolvingTriggerContext>,
}

pub(crate) fn prompt_next(state: &mut GameState, request: PromptRequest) {
    let PromptRequest {
        controller,
        source_id,
        branches,
        parent_occurrences,
        context,
        continuation,
        replacement_applied,
        mut players,
        trigger_context,
    } = request;
    let Some(player) = players.first().copied() else {
        return;
    };
    players.remove(0);
    let branch_descriptions = branch_descriptions(&branches);
    state.set_waiting_for(WaitingFor::ChooseOneOfBranch {
        player,
        controller,
        source_id,
        branches,
        branch_descriptions,
        parent_occurrences,
        context,
        continuation,
        replacement_applied,
        remaining_players: players,
        // CR 608.2: thread the STORED prompt-time context — never
        // fresh-capture here (`prompt_next` is also reached from
        // `resume_pending` at priority time, where a fresh capture returns
        // None and would discard the carry).
        trigger_context,
    });
    // `priority_player` routing to the chooser is owned by the centralized
    // post-apply sync (`public_state::sync_priority_player_from_waiting_for`),
    // which maps `WaitingFor::ChooseOneOfBranch { player, .. }` through
    // `turn_control::authorized_submitter_for_player` (CR 608.2d).
}

pub(crate) fn resume_pending(state: &mut GameState, _events: &mut Vec<GameEvent>) {
    if !matches!(state.waiting_for, WaitingFor::Priority { .. })
        || state.active_choose_one_of().is_none()
    {
        return;
    }
    let Some(pending) = state
        .take_active_choose_one_of()
        .expect("choose-one-of resume may consume only its active frame")
    else {
        return;
    };
    prompt_next(
        state,
        PromptRequest {
            controller: pending.controller,
            source_id: pending.source_id,
            branches: pending.branches,
            parent_occurrences: pending.parent_occurrences,
            context: *pending.context,
            continuation: pending.continuation,
            replacement_applied: pending.replacement_applied,
            players: pending.remaining_players,
            // CR 608.2: thread the frame's STORED context (never recapture —
            // at priority time a fresh capture returns None).
            trigger_context: pending.trigger_context,
        },
    );
}

pub(crate) struct BranchSelection {
    pub player: PlayerId,
    pub controller: PlayerId,
    pub source_id: ObjectId,
    pub branches: Vec<AbilityDefinition>,
    pub parent_occurrences: ParentTargetOccurrences,
    pub context: crate::types::ability::SpellContext,
    pub continuation: Option<Box<ResolvedAbility>>,
    pub replacement_applied: HashSet<AppliedReplacementKey>,
    pub remaining_players: Vec<PlayerId>,
    pub trigger_context: Option<ResolvingTriggerContext>,
    pub index: usize,
}

pub(crate) fn resolve_branch(
    state: &mut GameState,
    selection: BranchSelection,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    execute_branch(state, selection, events)?;
    resume_pending(state, events);
    Ok(())
}

fn execute_branch(
    state: &mut GameState,
    selection: BranchSelection,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    let BranchSelection {
        player,
        controller,
        source_id,
        branches,
        parent_occurrences,
        context,
        continuation,
        replacement_applied,
        remaining_players,
        trigger_context,
        index,
    } = selection;
    let Some(branch) = branches.get(index) else {
        return Err(EffectError::InvalidParam(format!(
            "ChooseOneOf branch index {index} out of range"
        )));
    };
    let is_final_chooser = remaining_players.is_empty();

    if !is_final_chooser {
        state.push_choose_one_of(PendingChooseOneOf {
            controller,
            source_id,
            branches: branches.clone(),
            parent_occurrences: parent_occurrences.clone(),
            context: Box::new(context.clone()),
            continuation: continuation.clone(),
            replacement_applied: replacement_applied.clone(),
            remaining_players,
            // CR 608.2: copy the STORED prompt-time context forward (never
            // re-capture — the event is already None at branch time).
            trigger_context: trigger_context.clone(),
        });
    }

    let mut resolved = bind_branch(
        branch,
        source_id,
        controller,
        player,
        &parent_occurrences,
        context,
        replacement_applied,
    );

    // CR 608.2c + CR 701.55d: Instructions after a multi-player branch choice
    // run once, after the final chooser's selected branch. Keeping the runtime
    // continuation in the typed choice carrier preserves its exact resolved
    // context without converting it back into an AbilityDefinition.
    if is_final_chooser {
        if let Some(continuation) = continuation {
            crate::game::ability_utils::append_to_sub_chain(&mut resolved, *continuation);
        }
    }

    // CR 608.2: replay the carried prompt-time context around branch
    // resolution (the ChooseZoneChoice mirror) so
    // `resolve_event_context_target(TriggeringSource)` answers exactly what
    // it would have answered without the pause; `None`-carry is a
    // byte-identical no-op and the restore bounds the window to this branch.
    let trigger_snapshot = trigger_context
        .as_ref()
        .map(|ctx| super::super::triggers::push_resolving_trigger_context(state, ctx));
    let result = super::resolve_ability_chain(state, &resolved, events, 1);
    if let Some(snapshot) = trigger_snapshot {
        super::super::triggers::restore_trigger_event_context(state, snapshot);
    }
    result
}

fn bind_branch(
    branch: &AbilityDefinition,
    source_id: ObjectId,
    controller: PlayerId,
    player: PlayerId,
    parent_occurrences: &ParentTargetOccurrences,
    context: crate::types::ability::SpellContext,
    replacement_applied: HashSet<AppliedReplacementKey>,
) -> ResolvedAbility {
    let mut resolved = build_resolved_from_def(branch, source_id, controller);
    resolved.context = context;
    let instruction_card_type = resolved.context.branch_instruction_card_type.take();
    if resolved.instruction_card_type.is_some() {
        resolved.instruction_card_type = instruction_card_type.or(resolved.instruction_card_type);
    }
    // CR 400.7: the branch inherits the parent's OCCURRENCES, pins included.
    // CR 608.2d: a branch that makes its own resolution-time choice ("they
    // shuffle another creature they own into their library") is not bound by
    // the parent's targets; the shared inheritance authority decides, as it
    // does for every other chain descent.
    if crate::game::effects::can_inherit_parent_targets(&resolved) {
        resolved.replace_target_occurrences(parent_occurrences.occurrences());
    }
    resolved.set_replacement_applied_recursive(replacement_applied);
    resolved.set_scoped_player_recursive(player);
    // CR 603.2 + CR 608.2c (run boon-blockers-20261010): skip the chooser-target
    // push when the SELECTED branch is event-context-bound (`target: None` with
    // an `affected: TriggeringSource` carrier — the boon-fired keyword-choice
    // shape, e.g. Swiftspear's Teachings' "it gains your choice of prowess or
    // haste"). The unconditional push fills `ability.targets`, which defeats
    // the `affected: TriggeringSource` early-return in effect.rs (gated on
    // `ability.targets.is_empty()`) and misbinds the grant to
    // `SpecificPlayer(chooser)` instead of the triggering object. Every other
    // branch keeps the push byte-identically — ordinary `target: Some`
    // branches, `affected: None`/`Controller`/broadcast recipients (the push
    // is their recipient), and non-context `affected` — including the
    // villainous-choice branches the push was introduced for (de2e0db063),
    // which never carry `TriggeringSource`.
    let branch_is_event_context_bound = matches!(
        branch.effect.as_ref(),
        Effect::GenericEffect {
            target: None,
            static_abilities,
            ..
        } if static_abilities
            .iter()
            .any(|s| matches!(s.affected, Some(TargetFilter::TriggeringSource)))
    );
    if !branch_is_event_context_bound
        && !resolved
            .targets
            .iter()
            .any(|target| matches!(target, TargetRef::Player(pid) if *pid == player))
    {
        resolved.push_target(TargetRef::Player(player));
    }

    resolved
}

fn choosing_players(
    state: &GameState,
    ability: &ResolvedAbility,
    chooser: &crate::types::ability::PlayerFilter,
) -> Vec<PlayerId> {
    use crate::types::ability::PlayerFilter;

    // CR 701.55c vs CR 608.2d: only the printed villainous-choice instruction
    // ("… faces a villainous choice — A, or B") is doubled by
    // `GrantsExtraVillainousChoice`. An ordinary "choice of" / "choose one"
    // resolves once no matter how many Valeyards are out — the pre-fix
    // authority doubled every `ChooseOneOf` unconditionally.
    let villainous = matches!(
        &ability.effect,
        Effect::ChooseOneOf {
            kind: ChooseOneOfKind::Villainous,
            ..
        }
    );
    let expand = |state: &GameState, players: Vec<PlayerId>| {
        if villainous {
            expand_extra_villainous_instances(state, players)
        } else {
            players
        }
    };

    let apnap = players::apnap_order(state);

    // CR 608.2c + CR 108.3 + CR 109.4: Four chooser filters are anchored to
    // resolution-scoped state that `matches_player_scope` cannot see (it carries
    // no `ResolvedAbility`): `ChosenPlayer` reads the player chosen earlier this
    // resolution from `ability.chosen_players`; `ParentObjectTargetOwner` reads
    // the owner of the ability's first object target (CR 108.3);
    // `ParentObjectTargetController` reads its controller (CR 109.4) — the chooser
    // for "that creature's controller faces a villainous choice" (Hunted by The
    // Family), where the targeted creature's controller (not owner) makes the
    // choice and the two differ for a stolen creature; and `ParentPlayerTarget`
    // reads the ability's first player target directly (CR 115.1). Resolve them
    // here — this is the one caller that has the ability in scope — and order
    // the result in APNAP (CR 701.55d). All filter out eliminated players
    // (CR 104.3a — a player who loses leaves the game and can no longer be a
    // chooser) and yield a single chooser, which is correct for the
    // villainous-choice patterns these power (The Master, This Is How It Ends,
    // Hunted by The Family).
    let anchored: Option<PlayerId> = match chooser {
        PlayerFilter::ChosenPlayer { index } => {
            ability.chosen_players.get(*index as usize).copied()
        }
        PlayerFilter::ParentObjectTargetOwner => {
            crate::game::ability_utils::parent_target_owner(ability, state)
        }
        PlayerFilter::ParentObjectTargetController => {
            crate::game::ability_utils::parent_target_controller(ability, state)
        }
        PlayerFilter::TargetPlayer => {
            crate::game::filter::target_player_from_ability_or_root(state, Some(ability))
        }
        _ => None,
    };
    if let Some(player) = anchored {
        let alive = state
            .players
            .iter()
            .any(|p| p.id == player && !p.is_eliminated);
        let players = if alive { vec![player] } else { Vec::new() };
        return expand(state, players);
    }

    let targeted: Vec<PlayerId> = ability
        .targets
        .iter()
        .filter_map(|target| match target {
            TargetRef::Player(player) => Some(*player),
            _ => None,
        })
        .filter(|player| {
            super::matches_player_scope(
                state,
                *player,
                chooser,
                ability.controller,
                ability.source_id,
            )
        })
        .collect();

    if !targeted.is_empty() {
        let players = apnap
            .into_iter()
            .filter(|player| targeted.contains(player))
            .collect();
        return expand(state, players);
    }

    let players = apnap
        .into_iter()
        .filter(|player| {
            super::matches_player_scope(
                state,
                *player,
                chooser,
                ability.controller,
                ability.source_id,
            )
        })
        .collect();
    expand(state, players)
}

/// CR 701.55c: Count the number of ADDITIONAL villainous-choice instances a
/// `facing` player must perform — one per active `GrantsExtraVillainousChoice`
/// static on a battlefield permanent controlled by an OPPONENT of that player
/// (The Valeyard — "If an opponent would face a villainous choice, they face
/// that choice an additional time."). Returns the additional count (default 0),
/// not `1 + count`: the base instance is already represented by the player's
/// single occurrence in the facing-player list.
///
/// This is the controller-inverted mirror of `vote::votes_per_session_for`
/// (CR 701.38d), where the source is controlled by the voting player themselves;
/// here the source (the Valeyard) is controlled by the facing player's opponent.
fn villainous_extra_instances_for(state: &GameState, facing: PlayerId) -> u32 {
    use crate::game::functioning_abilities::active_static_definitions;
    use crate::types::statics::StaticMode;

    let mut extras: u32 = 0;
    for &src_id in state.battlefield.iter() {
        let Some(obj) = state.objects.get(&src_id) else {
            continue;
        };
        if !players::is_opponent(state, facing, obj.controller) {
            continue;
        }
        for s in active_static_definitions(state, obj) {
            if matches!(s.mode, StaticMode::GrantsExtraVillainousChoice) {
                extras = extras.saturating_add(1);
            }
        }
    }
    extras
}

/// CR 701.55c + CR 701.55d: Expand a facing-player list so each player appears
/// once per total instance of the villainous choice they must face — their base
/// occurrence plus `villainous_extra_instances_for` additional copies, inserted
/// consecutively so APNAP order (CR 701.55d) across distinct players is
/// preserved while each player resolves all of their instances one at a time
/// (CR 701.55c).
fn expand_extra_villainous_instances(state: &GameState, players: Vec<PlayerId>) -> Vec<PlayerId> {
    let mut expanded = Vec::with_capacity(players.len());
    for p in players {
        expanded.push(p);
        for _ in 0..villainous_extra_instances_for(state, p) {
            expanded.push(p);
        }
    }
    expanded
}

fn branch_descriptions(branches: &[AbilityDefinition]) -> Vec<String> {
    branches
        .iter()
        .enumerate()
        .map(|(index, branch)| {
            if let Some(description) = branch
                .description
                .as_ref()
                .map(|text| text.trim())
                .filter(|text| !text.is_empty())
            {
                return description.to_string();
            }
            if let Effect::Token { name, .. } = &*branch.effect {
                return format!("Create a {name} token");
            }
            format!("Option {}", index + 1)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::engine::apply_as_current;
    use crate::game::zones::create_object;
    use crate::types::ability::TurnWindow;
    use crate::types::ability::{
        AbilityKind, CardSelectionMode, Chooser, Comparator, PlayerFilter, PlayerRelation,
        PlayerScope, PtValue, QuantityExpr, QuantityRef, TargetFilter, ZoneOwner,
    };
    use crate::types::actions::GameAction;
    use crate::types::format::FormatConfig;
    use crate::types::game_state::WaitingFor;
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::resolution::FrameKind;
    use crate::types::zones::Zone;
    use crate::types::PlayerId;

    #[test]
    fn only_exact_disclosure_alternatives_skip_impossible_choices() {
        use crate::types::ability::{is_hand_or_top_reveal, ZoneChoiceCandidateSource};
        let pick = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Hand,
                additional_zones: vec![],
                zone_owner: ZoneOwner::Controller,
                filter: None,
                chooser: Chooser::Controller.into(),
                candidate_source: ZoneChoiceCandidateSource::Direct,
                reciprocal_role: None,
                gather_role: None,
                up_to: false,
                selection: CardSelectionMode::Chosen,
                constraint: None,
            },
        )
        .sub_ability(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Reveal {
                target: TargetFilter::ParentTarget,
            },
        ));
        let top = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::RevealTop {
                player: TargetFilter::Controller,
                count: 1,
            },
        );
        let choice = |branches, kind| Effect::ChooseOneOf {
            chooser: PlayerFilter::Controller,
            branches,
            kind,
        };
        let ordinary = ChooseOneOfKind::Ordinary;
        let pair = choice(vec![top.clone(), pick.clone()], ordinary);
        assert!(is_hand_or_top_reveal(&pair));
        assert!(!is_hand_or_top_reveal(&choice(vec![top.clone()], ordinary)));
        assert!(!is_hand_or_top_reveal(&choice(
            vec![top.clone(), top.clone()],
            ordinary
        )));
        let mut optional = pick.clone();
        optional.sub_ability.as_mut().unwrap().optional = true;
        let mut filtered = pick.clone();
        let Effect::ChooseFromZone { filter, .. } = filtered.effect.as_mut() else {
            unreachable!()
        };
        *filter = Some(TargetFilter::Any);
        for effect in [
            choice(vec![top.clone(), optional], ordinary),
            choice(vec![top.clone(), filtered], ordinary),
            choice(vec![top, pick], ChooseOneOfKind::Villainous),
        ] {
            let mut state = GameState::new_two_player(42);
            let ability = ResolvedAbility::new(effect, vec![], ObjectId(1), PlayerId(0));
            resolve(&mut state, &ability, &mut vec![]).unwrap();
            assert!(matches!(
                state.waiting_for,
                WaitingFor::ChooseOneOfBranch { .. }
            ));
        }
        // Synthetic tail, nearest Eladamri, Korvecdal: a repeated life gain
        // shows up where a repeated move would not. With one source left the
        // tail runs once. With none, the dependent instruction is skipped.
        for (library_cards, gained) in [(1, 1), (0, 0)] {
            let mut state = GameState::new_two_player(42);
            for _ in 0..library_cards {
                create_object(
                    &mut state,
                    CardId(1),
                    PlayerId(0),
                    "Forest".into(),
                    Zone::Library,
                );
            }
            let mut ability = ResolvedAbility::new(pair.clone(), vec![], ObjectId(1), PlayerId(0));
            ability.sub_ability = Some(Box::new(ResolvedAbility::new(
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 1 },
                    player: TargetFilter::Controller,
                },
                vec![],
                ObjectId(1),
                PlayerId(0),
            )));
            let life = state.players[0].life;
            super::super::resolve_ability_chain(&mut state, &ability, &mut vec![], 0).unwrap();
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
            assert_eq!(state.players[0].life, life + gained);
        }
    }

    #[test]
    fn empty_chooser_set_fails_loudly() {
        let mut state = GameState::new_two_player(42);
        state.players[0].is_eliminated = true;
        state.players[1].is_eliminated = true;

        let branch = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        let ability = ResolvedAbility::new(
            Effect::ChooseOneOf {
                chooser: PlayerFilter::Controller,
                branches: vec![branch],
                kind: ChooseOneOfKind::Ordinary,
            },
            Vec::new(),
            ObjectId(1),
            PlayerId(0),
        );
        let mut events = Vec::new();

        let err = resolve(&mut state, &ability, &mut events).unwrap_err();
        assert!(
            err.to_string().contains("no eligible player"),
            "expected chooser failure, got {err}"
        );
        assert!(!matches!(
            state.waiting_for,
            WaitingFor::ChooseOneOfBranch { .. }
        ));
    }

    #[test]
    fn multi_chooser_branch_pause_drains_before_next_chooser() {
        // CR 701.55d + CR 608.2c: after player 1 chooses a branch that pauses,
        // its continuation must finish before player 2 faces the same choice.
        // The outer `ChooseOneOf` frame is the continuation's immediate parent;
        // reversing those frames would resume player 2 prematurely.
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        state.turn_number = 2;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let source = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Villainous Source".to_string(),
            Zone::Battlefield,
        );
        let choice = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Choice Card".to_string(),
            Zone::Graveyard,
        );

        let branch = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Graveyard,
                additional_zones: Vec::new(),
                zone_owner: ZoneOwner::Controller,
                filter: None,
                chooser: Chooser::Controller.into(),
                candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: false,
                constraint: None,
                selection: CardSelectionMode::Chosen,
            },
        )
        .sub_ability(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 1 },
                player: TargetFilter::Controller,
            },
        ));
        let ability = ResolvedAbility::new(
            Effect::ChooseOneOf {
                chooser: PlayerFilter::Opponent,
                branches: vec![branch],
                kind: ChooseOneOfKind::Ordinary,
            },
            Vec::new(),
            source,
            PlayerId(0),
        )
        .sub_ability(ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 10 },
                player: TargetFilter::Controller,
            },
            Vec::new(),
            source,
            PlayerId(0),
        ));
        let mut events = Vec::new();

        super::resolve(&mut state, &ability, &mut events).expect("first opponent is prompted");
        apply_as_current(&mut state, GameAction::ChooseBranch { index: 0 })
            .expect("first opponent chooses the pausing branch");
        assert_eq!(
            state
                .resolution_stack
                .iter()
                .map(crate::types::resolution::ResolutionFrame::kind)
                .collect::<Vec<_>>(),
            vec![FrameKind::ChooseOneOf, FrameKind::AbilityContinuation],
            "the first branch continuation must remain above the queued second chooser"
        );
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ChooseFromZoneChoice {
                player: PlayerId(0),
                ..
            }
        ));

        apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![choice],
            },
        )
        .expect("resolving the pause must drain its branch continuation");
        assert_eq!(
            state.players[0].life, 21,
            "the outer tail must not run until the paused first branch and every chooser finish"
        );
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ChooseOneOfBranch {
                player: PlayerId(2),
                remaining_players: ref rest,
                ..
            } if rest.is_empty()
        ));

        apply_as_current(&mut state, GameAction::ChooseBranch { index: 0 })
            .expect("second opponent chooses the branch after the first branch drained");
        apply_as_current(
            &mut state,
            GameAction::SelectCards {
                cards: vec![choice],
            },
        )
        .expect("second branch pause resolves");
        assert_eq!(
            state.players[0].life, 32,
            "two branch gains plus exactly one outer tail after the final paused branch"
        );
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert!(state.resolution_stack.is_empty());
    }

    #[test]
    fn multi_chooser_runtime_tail_runs_once_after_final_choice() {
        // CR 701.55d + CR 608.2c: each instructed player resolves a branch in
        // APNAP order, then the instruction following the whole choice runs
        // once. It must not run after every player's branch.
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        let branch = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 1 },
                player: TargetFilter::Controller,
            },
        );
        let tail = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 10 },
                player: TargetFilter::Controller,
            },
            Vec::new(),
            ObjectId(1),
            PlayerId(0),
        );
        let ability = ResolvedAbility::new(
            Effect::ChooseOneOf {
                chooser: PlayerFilter::Opponent,
                branches: vec![branch],
                kind: ChooseOneOfKind::Ordinary,
            },
            Vec::new(),
            ObjectId(1),
            PlayerId(0),
        )
        .sub_ability(tail);
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).expect("first opponent is prompted");
        apply_as_current(&mut state, GameAction::ChooseBranch { index: 0 })
            .expect("first opponent chooses a branch");
        assert_eq!(
            state.players[0].life, 21,
            "the outer tail cannot run before the final chooser"
        );
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ChooseOneOfBranch {
                player: PlayerId(2),
                ..
            }
        ));

        apply_as_current(&mut state, GameAction::ChooseBranch { index: 0 })
            .expect("final opponent chooses a branch");
        assert_eq!(
            state.players[0].life, 32,
            "two branch gains plus exactly one ten-life outer tail"
        );
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    #[test]
    fn token_branches_without_descriptions_get_create_labels() {
        let food = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Token {
                enters_blocking: None,
                name: "Food".to_string(),
                power: PtValue::Fixed(0),
                toughness: PtValue::Fixed(0),
                types: vec!["Artifact".into(), "Food".into()],
                colors: vec![],
                keywords: vec![],
                tapped: false,
                count: QuantityExpr::Fixed { value: 1 },
                owner: TargetFilter::Controller,
                attach_to: None,
                enters_attacking: false,
                attack_destination:
                    crate::types::ability::TokenAttackDestination::ControllerChooses,
                supertypes: vec![],
                static_abilities: vec![],
                enter_with_counters: vec![],
                additional_members: Vec::new(),
            },
        );
        let treasure = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Token {
                enters_blocking: None,
                name: "Treasure".to_string(),
                power: PtValue::Fixed(0),
                toughness: PtValue::Fixed(0),
                types: vec!["Artifact".into(), "Treasure".into()],
                colors: vec![],
                keywords: vec![],
                tapped: false,
                count: QuantityExpr::Fixed { value: 1 },
                owner: TargetFilter::Controller,
                attach_to: None,
                enters_attacking: false,
                attack_destination:
                    crate::types::ability::TokenAttackDestination::ControllerChooses,
                supertypes: vec![],
                static_abilities: vec![],
                enter_with_counters: vec![],
                additional_members: Vec::new(),
            },
        );
        let labels = branch_descriptions(&[food, treasure]);
        assert_eq!(
            labels,
            vec!["Create a Food token", "Create a Treasure token"]
        );
    }

    #[test]
    fn explicit_branch_descriptions_reach_waiting_for_prompt() {
        let mut state = GameState::new_two_player(42);
        let colorless = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        )
        .description("Colorless".to_string());
        let white = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        )
        .description("White".to_string());
        let ability = ResolvedAbility::new(
            Effect::ChooseOneOf {
                chooser: PlayerFilter::Controller,
                branches: vec![colorless, white],
                kind: ChooseOneOfKind::Ordinary,
            },
            Vec::new(),
            ObjectId(1),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::ChooseOneOfBranch {
                branch_descriptions,
                ..
            } => {
                assert_eq!(
                    branch_descriptions,
                    &vec!["Colorless".to_string(), "White".to_string()]
                );
            }
            other => panic!("expected ChooseOneOfBranch, got {other:?}"),
        }
    }

    #[test]
    fn chosen_player_chooser_prompts_chosen_opponent() {
        // CR 608.2c + CR 109.4: A `ChooseOneOf` whose chooser is
        // `PlayerFilter::ChosenPlayer { index: 0 }` must prompt the player
        // recorded in `ability.chosen_players[0]` (the opponent chosen earlier
        // this resolution — The Master, Gallifrey's End), not the controller.
        let mut state = GameState::new(FormatConfig::commander(), 3, 42);

        let branch = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        let mut ability = ResolvedAbility::new(
            Effect::ChooseOneOf {
                chooser: PlayerFilter::ChosenPlayer { index: 0 },
                branches: vec![branch],
                kind: ChooseOneOfKind::Ordinary,
            },
            Vec::new(),
            ObjectId(1),
            PlayerId(0),
        );
        ability.chosen_players = vec![PlayerId(2)];
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::ChooseOneOfBranch {
                player,
                remaining_players,
                ..
            } => {
                assert_eq!(*player, PlayerId(2));
                assert!(remaining_players.is_empty());
            }
            other => panic!("expected ChooseOneOfBranch, got {other:?}"),
        }
    }

    #[test]
    fn parent_object_target_owner_chooser_prompts_target_owner() {
        // CR 108.3 + CR 109.4: A `ChooseOneOf` whose chooser is
        // `ParentObjectTargetOwner` must prompt the owner of the ability's first
        // object target (This Is How It Ends — the targeted creature's owner
        // faces the villainous choice).
        let mut state = GameState::new(FormatConfig::commander(), 3, 42);
        // Create an object owned by player 2 and bind it as the parent target.
        let obj_id = ObjectId(99);
        let obj = crate::game::game_object::GameObject::new(
            obj_id,
            crate::types::identifiers::CardId(0),
            PlayerId(2),
            "Test Creature".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        state.objects.insert(obj_id, obj);

        let branch = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        let ability = ResolvedAbility::new(
            Effect::ChooseOneOf {
                chooser: PlayerFilter::ParentObjectTargetOwner,
                branches: vec![branch],
                kind: ChooseOneOfKind::Ordinary,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(1),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::ChooseOneOfBranch { player, .. } => {
                assert_eq!(*player, PlayerId(2), "owner of target should be chooser");
            }
            other => panic!("expected ChooseOneOfBranch, got {other:?}"),
        }
    }

    #[test]
    fn life_lost_player_attribute_chooser_prompts_only_matching_opponents() {
        let mut state = GameState::new(FormatConfig::commander(), 3, 42);
        state.players[1].life_lost_this_turn = 3;
        state.players[2].life_lost_this_turn = 2;

        let branch = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        let ability = ResolvedAbility::new(
            Effect::ChooseOneOf {
                chooser: PlayerFilter::PlayerAttribute {
                    relation: PlayerRelation::Opponent,
                    attr: Box::new(QuantityRef::LifeLost {
                        player: PlayerScope::ScopedPlayer,
                        window: TurnWindow::ThisTurn,
                    }),
                    comparator: Comparator::GE,
                    value: Box::new(QuantityExpr::Fixed { value: 3 }),
                },
                branches: vec![branch],
                kind: ChooseOneOfKind::Ordinary,
            },
            Vec::new(),
            ObjectId(1),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::ChooseOneOfBranch {
                player,
                remaining_players,
                ..
            } => {
                assert_eq!(*player, PlayerId(1));
                assert!(remaining_players.is_empty());
            }
            other => panic!("expected ChooseOneOfBranch, got {other:?}"),
        }
    }

    /// CR 701.55c (cluster 32, Class D — The Valeyard): A
    /// `GrantsExtraVillainousChoice` static on a battlefield permanent
    /// controlled by an OPPONENT of the facing player makes that player face the
    /// choice one additional time. The facing-player list expands so the player
    /// appears twice consecutively (base + 1 extra); without the static they
    /// appear exactly once. Tests the building block
    /// (`expand_extra_villainous_instances`) via the live resolver, not a card.
    #[test]
    fn villainous_choice_doubled_when_opponent_controls_extra_instance_static() {
        // Player 1 faces the choice; player 0 controls a Valeyard-like source.
        let mut state = GameState::new(FormatConfig::commander(), 3, 42);

        let branch = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );

        // Sanity baseline: with no extra-instance source, player 1 faces the
        // choice exactly once (no remaining players queued for a re-face).
        let ability = ResolvedAbility::new(
            Effect::ChooseOneOf {
                chooser: PlayerFilter::ParentObjectTargetOwner,
                branches: vec![branch.clone()],
                kind: ChooseOneOfKind::Villainous,
            },
            vec![TargetRef::Object(ObjectId(99))],
            ObjectId(1),
            PlayerId(0),
        );
        // Bind the parent target to an object owned by player 1.
        let obj_id = ObjectId(99);
        let target_obj = crate::game::game_object::GameObject::new(
            obj_id,
            crate::types::identifiers::CardId(0),
            PlayerId(1),
            "Faced Creature".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        state.objects.insert(obj_id, target_obj);

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::ChooseOneOfBranch {
                player,
                remaining_players,
                ..
            } => {
                assert_eq!(*player, PlayerId(1));
                assert!(
                    remaining_players.is_empty(),
                    "without an extra-instance static the facing player faces the choice once"
                );
            }
            other => panic!("expected ChooseOneOfBranch, got {other:?}"),
        }

        // Now add a Valeyard-like permanent controlled by player 0 (an opponent
        // of the facing player 1) carrying GrantsExtraVillainousChoice.
        let valeyard_id = ObjectId(50);
        let mut valeyard = crate::game::game_object::GameObject::new(
            valeyard_id,
            crate::types::identifiers::CardId(1),
            PlayerId(0),
            "The Valeyard".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        valeyard.static_definitions.push(
            crate::types::ability::StaticDefinition::new(
                crate::types::statics::StaticMode::GrantsExtraVillainousChoice,
            )
            .affected(TargetFilter::Player),
        );
        state.objects.insert(valeyard_id, valeyard);
        state.battlefield.push_back(valeyard_id);

        let mut events2 = Vec::new();
        resolve(&mut state, &ability, &mut events2).unwrap();
        match &state.waiting_for {
            WaitingFor::ChooseOneOfBranch {
                player,
                remaining_players,
                ..
            } => {
                assert_eq!(*player, PlayerId(1));
                // CR 701.55c: the same player faces the choice one more time,
                // queued consecutively right after their first instance.
                assert_eq!(
                    remaining_players.as_slice(),
                    &[PlayerId(1)],
                    "the facing player must face the choice twice (base + 1 extra)"
                );
            }
            other => panic!("expected ChooseOneOfBranch, got {other:?}"),
        }
    }

    /// CR 701.55c + CR 608.2: the second-instance continuation of a doubled
    /// villainous choice carries the SAME prompt-time trigger context — the
    /// `resume_pending` copy-forward, not a re-capture (the live event is
    /// already None at branch time). Explicitly synthetic continuation
    /// fixture: no printed card pairs a villainous instruction with a
    /// trigger-context earner, so the test seeds `current_trigger_event`
    /// directly, clears it after the first prompt (simulating the real
    /// pause, which destroys resolution-scoped context), and drives both
    /// instances through `GameAction::ChooseBranch`.
    #[test]
    fn villainous_second_instance_continuation_preserves_trigger_context() {
        let mut state = GameState::new(FormatConfig::commander(), 3, 42);

        let obj_id = ObjectId(99);
        let target_obj = crate::game::game_object::GameObject::new(
            obj_id,
            crate::types::identifiers::CardId(0),
            PlayerId(1),
            "Faced Creature".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        state.objects.insert(obj_id, target_obj);

        // A Valeyard-like permanent controlled by player 0 (an opponent of
        // the facing player 1) carrying GrantsExtraVillainousChoice.
        let valeyard_id = ObjectId(50);
        let mut valeyard = crate::game::game_object::GameObject::new(
            valeyard_id,
            crate::types::identifiers::CardId(1),
            PlayerId(0),
            "The Valeyard".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        valeyard.static_definitions.push(
            crate::types::ability::StaticDefinition::new(
                crate::types::statics::StaticMode::GrantsExtraVillainousChoice,
            )
            .affected(TargetFilter::Player),
        );
        state.objects.insert(valeyard_id, valeyard);
        state.battlefield.push_back(valeyard_id);

        // Seed a live trigger event; the prompt captures it.
        let event = crate::types::events::GameEvent::PhaseChanged {
            phase: crate::types::phase::Phase::Upkeep,
        };
        state.current_trigger_event = Some(event.clone());
        state.current_trigger_events = vec![event.clone()];

        let branch = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        let ability = ResolvedAbility::new(
            Effect::ChooseOneOf {
                chooser: PlayerFilter::ParentObjectTargetOwner,
                branches: vec![branch],
                kind: ChooseOneOfKind::Villainous,
            },
            vec![TargetRef::Object(ObjectId(99))],
            ObjectId(1),
            PlayerId(0),
        );

        let mut events = Vec::new();
        super::resolve(&mut state, &ability, &mut events).expect("villainous choice prompts");
        let first_context = match &state.waiting_for {
            WaitingFor::ChooseOneOfBranch {
                player,
                remaining_players,
                trigger_context: Some(captured),
                ..
            } => {
                assert_eq!(*player, PlayerId(1));
                assert_eq!(
                    remaining_players.as_slice(),
                    &[PlayerId(1)],
                    "the doubled choice queues its second instance up front"
                );
                assert_eq!(
                    captured.event,
                    Some(event.clone()),
                    "the first prompt captures the live trigger event"
                );
                captured.clone()
            }
            other => panic!("expected first ChooseOneOfBranch, got {other:?}"),
        };

        // Simulate the real pause: resolution-scoped context is gone by
        // branch time, so the second prompt's context can only arrive via
        // the stored copy-forward — never a re-capture.
        state.current_trigger_event = None;
        state.current_trigger_events.clear();

        apply_as_current(&mut state, GameAction::ChooseBranch { index: 0 })
            .expect("first instance answers");
        match &state.waiting_for {
            WaitingFor::ChooseOneOfBranch {
                player,
                trigger_context: Some(carried),
                ..
            } => {
                assert_eq!(*player, PlayerId(1));
                assert!(
                    carried.event.is_some(),
                    "the carried context must still hold the event after the live one cleared"
                );
                assert_eq!(
                    carried.event, first_context.event,
                    "the second instance must carry the SAME captured event, not a re-capture"
                );
            }
            other => panic!("expected second ChooseOneOfBranch, got {other:?}"),
        }

        apply_as_current(&mut state, GameAction::ChooseBranch { index: 0 })
            .expect("second instance answers");
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { .. }),
            "both instances answered, back to priority: {:?}",
            state.waiting_for
        );
    }

    /// CR 701.55c (cluster 32, Class D): an extra-instance source controlled by
    /// the FACING player themselves (not an opponent) grants no extra instance —
    /// the static reads "if an OPPONENT would face a villainous choice". Guards
    /// the controller-inversion in `villainous_extra_instances_for`.
    #[test]
    fn villainous_choice_not_doubled_by_self_controlled_static() {
        let mut state = GameState::new(FormatConfig::commander(), 3, 42);

        let obj_id = ObjectId(99);
        let target_obj = crate::game::game_object::GameObject::new(
            obj_id,
            crate::types::identifiers::CardId(0),
            PlayerId(1),
            "Faced Creature".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        state.objects.insert(obj_id, target_obj);

        // Source controlled by player 1 (the facing player) — must NOT count.
        let src_id = ObjectId(50);
        let mut src = crate::game::game_object::GameObject::new(
            src_id,
            crate::types::identifiers::CardId(1),
            PlayerId(1),
            "Self Valeyard".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        src.static_definitions.push(
            crate::types::ability::StaticDefinition::new(
                crate::types::statics::StaticMode::GrantsExtraVillainousChoice,
            )
            .affected(TargetFilter::Player),
        );
        state.objects.insert(src_id, src);
        state.battlefield.push_back(src_id);

        let branch = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Draw {
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
        );
        let ability = ResolvedAbility::new(
            Effect::ChooseOneOf {
                chooser: PlayerFilter::ParentObjectTargetOwner,
                branches: vec![branch],
                kind: ChooseOneOfKind::Villainous,
            },
            vec![TargetRef::Object(obj_id)],
            ObjectId(1),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::ChooseOneOfBranch {
                player,
                remaining_players,
                ..
            } => {
                assert_eq!(*player, PlayerId(1));
                assert!(
                    remaining_players.is_empty(),
                    "a self-controlled extra-instance static must not double the choice"
                );
            }
            other => panic!("expected ChooseOneOfBranch, got {other:?}"),
        }
    }
}
