use crate::game::filter::{matches_target_filter, FilterContext};
use crate::game::quantity::resolve_quantity_with_targets;
use crate::types::ability::{
    ChooseFromZoneConstraint, DigRestOrder, DigRestRemainder, DigSecondKeep, DigSource, Effect,
    EffectError, EffectKind, ParentTargetMissingReason, QuantityExpr, ResolvedAbility,
    TargetFilter,
};
use crate::types::counter::CounterType;
use crate::types::events::GameEvent;
use crate::types::game_state::{
    BatchCompletion, DigChoiceMode, DigSecondKeepPrompt, EntryWithheldKeep, GameState, WaitingFor,
};
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;
use crate::types::resolution::LookEvidence;
use crate::types::zones::{EtbTapState, Zone};

/// CR 401.4 + CR 701.20e: ask `player` for the bottom order of `cards`, which only
/// they may look at until they answer.
pub(crate) fn pause_bottom_order(
    state: &mut GameState,
    player: PlayerId,
    source_id: ObjectId,
    cards: Vec<ObjectId>,
) {
    state.private_look_ids.clone_from(&cards);
    state.private_look_player = Some(player);
    state.set_waiting_for(WaitingFor::DigBottomOrder {
        player,
        source_id,
        cards,
    });
}

/// CR 701.20e + CR 608.2c: Look at top N cards (shown only to the looking player),
/// select some to keep per the effect's instructions, rest go elsewhere.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    resolve_with_look(state, ability, events).map(drop)
}

pub(super) fn resolve_with_look(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<Option<LookEvidence>, EffectError> {
    let (
        library_owner_filter,
        dig_num,
        raw_keep_num,
        is_up_to,
        filter,
        kept_dest,
        rest_dest,
        rest_remainder,
        rest_split_top,
        rest_order,
        is_reveal,
        enter_tapped,
        enters_attacking,
        dig_source,
        keep_counter_exprs,
        second_keep,
        constraint,
    ) = match &ability.effect {
        Effect::Dig {
            player,
            up_to,
            filter,
            destination,
            rest_destination,
            rest_remainder,
            rest_split_top_count,
            rest_order,
            reveal,
            enter_tapped,
            enters_attacking,
            source,
            enter_with_counters,
            second_keep,
            constraint,
            ..
        } => {
            let counts = dig_counts(state, ability).unwrap_or(DigCounts { looked: 1, kept: 1 });
            (
                player,
                counts.looked,
                counts.kept,
                *up_to,
                filter.clone(),
                *destination,
                *rest_destination,
                *rest_remainder,
                // CR 608.2c + CR 107.1b: the split size is fixed as the effect
                // is applied (and clamped non-negative), exactly like the
                // sibling `keep_count_expr` above.
                rest_split_top_count
                    .as_ref()
                    .map(|e| resolve_quantity_with_targets(state, e, ability).max(0) as usize),
                *rest_order,
                *reveal,
                *enter_tapped,
                *enters_attacking,
                *source,
                enter_with_counters.clone(),
                second_keep.clone(),
                constraint.clone(),
            )
        }
        _ => (
            &TargetFilter::Controller,
            1,
            1,
            false,
            TargetFilter::Any,
            None,
            None,
            DigRestRemainder::Route,
            None,
            DigRestOrder::Preserve,
            false,
            false,
            false,
            DigSource::Library,
            Vec::new(),
            None,
            None,
        ),
    };

    // CR 122.1 + CR 614.1c: resolve entry-counter counts to concrete u32
    // values up front so the prompt and the zone-move pipeline carry
    // fully-resolved counts (mirrors the ChangeZone resolver).
    let keep_counters = resolve_entry_counters(state, ability, &keep_counter_exprs);

    let Some(library_owner) =
        super::resolve_player_for_context_ref(state, ability, library_owner_filter)
    else {
        super::publish_reveal_result(state, Vec::new());
        state.last_parent_target_missing_reason = Some(ParentTargetMissingReason::Dig);
        return Ok(None);
    };

    // CR 608.2c: This Dig's own outcome — not a stale value from an
    // earlier link in the same chain — is what `apply_parent_chain_context`
    // relays to this Dig's immediate sub_ability. Reset here; the two "found
    // nothing" returns below (and in `resolve_from_prior_look`) set it back
    // to `true`.
    state.last_parent_target_missing_reason = None;

    // CR 701.20e + CR 608.2c: PriorLook means the card set was already populated
    // by a preceding look-only Dig (e.g. Birthing Ritual: sacrifice sits between
    // the look step and the choice step). Read from private_look_ids so that
    // effect_context_object (the sacrifice snapshot) is available when
    // selectable_cards is computed.
    if dig_source == DigSource::PriorLook {
        return resolve_from_prior_look(
            state,
            ability,
            events,
            library_owner,
            raw_keep_num,
            is_up_to,
            filter,
            kept_dest,
            rest_dest,
            rest_remainder,
            rest_split_top,
            rest_order,
            enter_tapped,
            enters_attacking,
            keep_counters,
            second_keep,
            constraint,
        )
        .map(|()| None);
    }

    let player = state
        .players
        .iter()
        .find(|p| p.id == library_owner)
        .ok_or(EffectError::PlayerNotFound)?;

    let cards = top_of_library(state, player.id, dig_num);
    if cards.is_empty() {
        // CR 608.2c: Nothing was looked at — a chained `ParentTarget` consumer
        // ("put up to one of them on top … the rest on the bottom") has no
        // cards to act on and must not fall back to acting on this ability's
        // own source (issue #1365).
        super::publish_reveal_result(state, Vec::new());
        state.last_parent_target_missing_reason = Some(ParentTargetMissingReason::Dig);
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(None);
    }

    // CR 701.20e + CR 609.3: record only a fresh private look, clamped to
    // what was actually shown. Public reveals and prior piles are not looks.
    let record_look = || {
        u32::try_from(cards.len()).ok().map(|count| LookEvidence {
            library: library_owner,
            count,
        })
    };
    let raw_keep_count = raw_keep_num.min(cards.len());

    // CR 701.20e / CR 701.20a: Pure-peek pattern (keep_count = 0): "look at" /
    // "reveal the top N" with no player selection on this step — a following
    // ForEachCategory / LastRevealed move decides disposition (Portent of
    // Calamity). Set last_revealed_ids (and emit CardsRevealed for public
    // reveals) then return without creating a DigChoice interaction.
    if raw_keep_count == 0 {
        super::publish_reveal_result(state, cards.clone());
        let look = if is_reveal {
            // CR 701.20a: public reveal — show to all players.
            for &card_id in &cards {
                state.revealed_cards.insert(card_id);
            }
            let card_names: Vec<String> = cards
                .iter()
                .filter_map(|id| state.objects.get(id).map(|o| o.name.clone()))
                .collect();
            events.push(GameEvent::CardsRevealed {
                player: ability.controller,
                occurrences: state.disclosed_occurrences(&cards),
                card_ids: cards.clone(),
                card_names,
            });
            None
        } else {
            // CR 701.20e: "look at" privately reveals the cards to the looking
            // player. The looker is the ability controller (e.g. Delver of Secrets'
            // "look at the top card of your library"). Record the looker-scoped peek
            // window so `filter_state_for_viewer` keeps these cards visible to the
            // looker — and only the looker — through any subsequent "you may reveal
            // that card" optional decision, instead of leaving the looking player to
            // choose blind.
            state.remember_card_identities(
                crate::game::turn_control::decision_audience_for_player(state, ability.controller),
                &cards,
            );
            state.private_look_ids = cards.clone();
            state.private_look_player = Some(ability.controller);
            record_look()
        };
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(look);
    }

    // CR 701.20a: If this is a reveal-dig, mark all cards as publicly revealed
    // and emit CardsRevealed before the player makes their selection.
    if is_reveal {
        for &card_id in &cards {
            state.revealed_cards.insert(card_id);
        }
        super::record_revealed_result(state, cards.clone());
        let card_names: Vec<String> = cards
            .iter()
            .filter_map(|id| state.objects.get(id).map(|o| o.name.clone()))
            .collect();
        events.push(GameEvent::CardsRevealed {
            player: ability.controller,
            occurrences: state.disclosed_occurrences(&cards),
            card_ids: cards.clone(),
            card_names,
        });
    }
    if !is_reveal {
        state.remember_card_identities(
            crate::game::turn_control::decision_audience_for_player(state, ability.controller),
            &cards,
        );
    }

    let (selectable_cards, withheld) = keep_options(state, ability, &filter, &cards, kept_dest);
    // CR 608.2c + CR 701.20a/701.20e: A mass "put ALL <filter> from among them
    // onto [destination] and the rest [elsewhere]" instruction is deterministic —
    // the controller keeps EVERY matching looked-at card with no selection step.
    // The parser lowers this to the unbounded keep sentinel (`u32::MAX`) with
    // `up_to == false` and a concrete kept `destination`. Resolve it directly
    // instead of surfacing a `WaitingFor::DigChoice`, which would force a bogus
    // "choose N" prompt (issue #2896, Muxus, Goblin Grandee). When the kept
    // destination is `None` (the reveal-only tracked-set form, e.g. Zimone's
    // Experiment), downstream sub_abilities route the kept cards by type, so that
    // form still goes through the choice path below. A pending second keep also
    // takes the choice path: the mass shortcut delivers one partition only, and
    // the prompt below clamps the unbounded first keep to a select-all.
    if raw_keep_num == u32::MAX as usize && !is_up_to && second_keep.is_none() {
        if let Some(dest) = kept_dest {
            resolve_mass_put_all(
                state,
                ability,
                &cards,
                &selectable_cards,
                dest,
                rest_dest,
                rest_remainder,
                rest_order,
                enter_tapped,
                enters_attacking,
                keep_counters,
                events,
            );
            return Ok(None);
        }
    }

    let keep_count_over = |selectable: usize| {
        if raw_keep_num == u32::MAX as usize {
            selectable
        } else if is_up_to {
            raw_keep_count
        } else {
            // CR 609.3: an exact pick demands only as many cards as the filter
            // lets the player keep, so one with nothing eligible confirms empty.
            raw_keep_count.min(selectable)
        }
    };
    let keep_count = keep_count_over(selectable_cards.len());
    let entry_withheld = entry_withheld_keep(withheld, selectable_cards.len(), keep_count_over);
    // CR 701.20e + CR 608.2h: the count viewers without private access see —
    // the printed count clamped by the public pile size (`raw_keep_count`
    // is already pile-clamped above); the pile size for the unbounded
    // sentinel, which keeps everything rather than naming a number.
    let public_keep_count = if raw_keep_num == u32::MAX as usize {
        Some(cards.len())
    } else {
        Some(raw_keep_count)
    };

    // A split keep or a move cannot settle as a simple reorder. Never
    // leave provenance available to a second keep or a replacement prompt.
    let pending_look = if !is_reveal
        && kept_dest == Some(Zone::Library)
        && second_keep.is_none()
        && keep_count == cards.len()
    {
        record_look()
    } else {
        None
    };
    state.set_waiting_for(WaitingFor::DigChoice {
        mode: dig_choice_mode(
            &filter,
            kept_dest,
            rest_dest,
            keep_count,
            cards.len(),
            is_up_to,
            constraint.as_ref(),
        ),
        player: ability.controller,
        library_owner,
        selectable_cards,
        cards: cards.clone(),
        keep_count,
        public_keep_count,
        up_to: is_up_to,
        kept_destination: kept_dest,
        rest_destination: rest_dest,
        rest_remainder,
        rest_split_top_count: rest_split_top,
        rest_order,
        source_id: Some(ability.source_id),
        enter_tapped,
        enters_attacking,
        enter_with_counters: keep_counters,
        second_keep: second_keep.as_ref().map(|second| {
            Box::new(second_keep_prompt(
                state,
                ability,
                second,
                &cards,
                library_owner,
            ))
        }),
        prior_kept: vec![],
        constraint,
        explore_completion: None,
        entry_withheld,
    });

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(pending_look)
}

/// How many cards a Dig looks at and how many it keeps on this step.
struct DigCounts {
    looked: usize,
    kept: usize,
}

// CR 401.4 + CR 608.2c: an unrestricted, mandatory full pile going back
// on top only needs its order. The unrestricted filter also makes this mode
// safe to disclose, since it conveys nothing about the hidden cards.
fn dig_choice_mode(
    filter: &TargetFilter,
    kept_destination: Option<Zone>,
    rest_destination: Option<Zone>,
    keep_count: usize,
    pile_size: usize,
    up_to: bool,
    constraint: Option<&ChooseFromZoneConstraint>,
) -> DigChoiceMode {
    if matches!(filter, TargetFilter::Any)
        && kept_destination == Some(Zone::Library)
        && rest_destination == Some(Zone::Library)
        && keep_count == pile_size
        && !up_to
        && constraint.is_none()
    {
        DigChoiceMode::ReorderAllToLibraryTop
    } else {
        DigChoiceMode::Select
    }
}

/// CR 107.1b + CR 608.2c: `ability`'s Dig counts, fixed as the effect is
/// applied, or `None` when its effect is not a Dig. Shared by [`resolve`] and
/// [`looked_cards`], so the handler and every reader of its selection count
/// the same cards.
fn dig_counts(state: &GameState, ability: &ResolvedAbility) -> Option<DigCounts> {
    let Effect::Dig {
        count,
        keep_count,
        keep_count_expr,
        destination,
        rest_destination,
        ..
    } = &ability.effect
    else {
        return None;
    };
    let looked = resolve_quantity_with_targets(state, count, ability).max(0) as usize;
    // CR 107.1b: a dynamic keep count that resolves negative is clamped
    // to zero (no card is kept), never a negative selection bound.
    let dynamic_keep = keep_count_expr
        .as_ref()
        .map(|e| resolve_quantity_with_targets(state, e, ability).max(0) as usize);
    let keep_all_for_reorder = destination == &Some(Zone::Library)
        && rest_destination == &Some(Zone::Library)
        && keep_count.is_none()
        && dynamic_keep.is_none();
    let kept = if keep_all_for_reorder {
        looked
    } else {
        dynamic_keep.unwrap_or_else(|| keep_count.unwrap_or(1) as usize)
    };
    Some(DigCounts { looked, kept })
}

// CR 608.2d: a card that can't be put onto the battlefield is not an option to keep there; it is
// returned as withheld, beside the selectable cards.
fn keep_options(
    state: &GameState,
    ability: &ResolvedAbility,
    filter: &TargetFilter,
    cards: &[ObjectId],
    destination: Option<Zone>,
) -> (Vec<ObjectId>, Vec<ObjectId>) {
    // CR 107.3a + CR 601.2b: Use ability context so dynamic thresholds (e.g.
    // `CmcLE { Variable("X") }`) resolve against the caster's announced X.
    let ctx = FilterContext::from_ability(ability);
    let matching = cards.iter().copied().filter(|&id| {
        matches!(filter, TargetFilter::Any) || matches_target_filter(state, id, filter, &ctx)
    });
    match destination {
        Some(Zone::Battlefield) => {
            crate::game::zone_pipeline::BattlefieldPickGate::new(state, None, false, None)
                .partition(matching)
        }
        _ => (matching.collect(), Vec::new()),
    }
}

/// CR 608.2d + CR 800.4a: the withheld keep record, with the keep count `keep_count_over` gives
/// had the withheld cards been selectable; `None` when nothing was withheld.
pub(crate) fn entry_withheld_keep(
    withheld: Vec<ObjectId>,
    selectable: usize,
    keep_count_over: impl Fn(usize) -> usize,
) -> Option<EntryWithheldKeep> {
    (!withheld.is_empty()).then(|| EntryWithheldKeep {
        keep_count: keep_count_over(selectable + withheld.len()),
        cards: withheld,
    })
}

/// CR 122.1 + CR 614.1c: resolve entry-counter `QuantityExpr` counts to
/// concrete u32 values up front (mirrors the ChangeZone resolver).
fn resolve_entry_counters(
    state: &GameState,
    ability: &ResolvedAbility,
    counters: &[(CounterType, QuantityExpr)],
) -> Vec<(CounterType, u32)> {
    counters
        .iter()
        .map(|(counter_type, qty)| {
            let n = resolve_quantity_with_targets(state, qty, ability).max(0) as u32;
            (counter_type.clone(), n)
        })
        .collect()
}

/// CR 701.20e + CR 608.2c: build the pending-second-keep carrier for a
/// `DigChoice` prompt over `cards` — the FULL looked-at pile, not the
/// remainder (the first keep has not been chosen yet). The completion
/// intersects `selectable_cards` with the remainder the first keep leaves.
/// Counts and counters resolve here, at apply time, like the first keep's.
fn second_keep_prompt(
    state: &GameState,
    ability: &ResolvedAbility,
    second: &DigSecondKeep,
    cards: &[ObjectId],
    library_owner: PlayerId,
) -> DigSecondKeepPrompt {
    // CR 608.2c: the second keep's entry gate runs when that prompt is raised.
    let (selectable_cards, _) = keep_options(state, ability, &second.filter, cards, None);
    DigSecondKeepPrompt {
        keep_count: second.keep_count.unwrap_or(1) as usize,
        up_to: second.up_to,
        selectable_cards,
        destination: second.destination,
        enter_tapped: second.enter_tapped,
        enters_attacking: second.enters_attacking,
        enter_with_counters: resolve_entry_counters(state, ability, &second.enter_with_counters),
        prior_kept: Vec::new(),
        library_owner,
    }
}

/// CR 401.5: the top `count` cards of `owner`'s library, top first. If the
/// library has fewer cards than required, as many as there are.
fn top_of_library(state: &GameState, owner: PlayerId, count: usize) -> Vec<ObjectId> {
    state
        .library_of(owner)
        .iter()
        .take(count)
        .copied()
        .collect()
}

/// The cards a library Dig looks at, and whether it hands them on.
pub(crate) struct DigLook {
    pub(crate) cards: Vec<ObjectId>,
    /// CR 701.20e + CR 608.2c: whether resolving the Dig publishes `cards` to
    /// `last_revealed_ids` for its sub-abilities and returns — the pure peek,
    /// which keeps nothing on this step. A Dig that keeps one or more pauses
    /// on `WaitingFor::DigChoice` instead, and its continuation is bound to the
    /// cards the player keeps.
    pub(crate) publishes_revealed: bool,
}

/// CR 701.20e + CR 401.5: what resolving `ability`'s library Dig would look
/// at right now — the same owner, counts and selection [`resolve`] uses.
/// `None` for a non-Dig effect, a Dig over an earlier look
/// (`DigSource::PriorLook`, which reads `private_look_ids`), a player
/// reference that names no one, and an owner who is not in the game.
pub(crate) fn looked_cards(state: &GameState, ability: &ResolvedAbility) -> Option<DigLook> {
    let Effect::Dig { player, source, .. } = &ability.effect else {
        return None;
    };
    if *source == DigSource::PriorLook {
        return None;
    }
    let counts = dig_counts(state, ability)?;
    // CR 608.2b: a player reference that names no one looks at nothing.
    let owner = super::resolve_player_for_context_ref(state, ability, player)?;
    if !state.players.iter().any(|candidate| candidate.id == owner) {
        return None;
    }
    let cards = top_of_library(state, owner, counts.looked);
    let publishes_revealed = !cards.is_empty() && counts.kept.min(cards.len()) == 0;
    Some(DigLook {
        cards,
        publishes_revealed,
    })
}

/// CR 701.20e + CR 608.2c: Resolve a Dig whose card set comes from a
/// preceding look-only Dig (`source: DigSource::PriorLook`). Two sub-paths:
///
/// 1. **Decline branch** (`raw_keep_num == 0` with `rest_dest == Library`):
///    No interactive choice. Route ALL looked-at cards to library bottom then
///    clear the private look window. This fires when the player declined the
///    optional sacrifice that gates the "if you do, put … from among those"
///    instruction (Birthing Ritual).
///
/// 2. **Interactive path** (`raw_keep_num > 0`): Present `WaitingFor::DigChoice`
///    reading from `state.private_look_ids`. The sacrifice snapshot is already
///    stored in `ability.context.effect_context_object` at this point, so the
///    CMC filter (`CmcLE { CostPaidObject MV + 1 }`) evaluates correctly.
#[allow(clippy::too_many_arguments)]
fn resolve_from_prior_look(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
    library_owner: crate::types::player::PlayerId,
    raw_keep_num: usize,
    is_up_to: bool,
    filter: TargetFilter,
    kept_dest: Option<Zone>,
    rest_dest: Option<Zone>,
    rest_remainder: DigRestRemainder,
    rest_split_top: Option<usize>,
    rest_order: DigRestOrder,
    enter_tapped: bool,
    enters_attacking: bool,
    keep_counters: Vec<(CounterType, u32)>,
    second_keep: Option<DigSecondKeep>,
    constraint: Option<ChooseFromZoneConstraint>,
) -> Result<(), EffectError> {
    // CR 701.20e: a silent remainder was only looked at, so nothing is routed —
    // the two "route the rest" branches below take no destination and therefore
    // leave those cards exactly where they are.
    let rest_dest = if rest_remainder.is_route() {
        rest_dest
    } else {
        None
    };
    let cards = state.private_look_ids.clone();
    if cards.is_empty() {
        // CR 608.2c: mirrors the empty-library branch in `resolve` (issue
        // #1365) — no cards were looked at, so a chained `ParentTarget`
        // consumer must not self-fallback.
        super::publish_reveal_result(state, Vec::new());
        state.last_parent_target_missing_reason = Some(ParentTargetMissingReason::Dig);
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::Dig,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    let raw_keep_count = raw_keep_num.min(cards.len());

    // Decline branch: keep_count=0 means "put all on rest_dest" (player declined
    // the gating action, e.g. the optional sacrifice). Route all looked-at
    // cards to rest_dest without any interactive prompt.
    if raw_keep_count == 0 {
        if let Some(dest) = rest_dest {
            // CR 701.20e + CR 608.2c: If the rest cards are being placed on the
            // bottom of the library in any order (PlayerChoice) and there are 2
            // or more cards, pause for the controller to announce their
            // permutation. This handles cards like Petals of Insight where the
            // player chooses "put on bottom in any order" as one of the options.
            if dest == Zone::Library && rest_order == DigRestOrder::PlayerChoice && cards.len() >= 2
            {
                pause_bottom_order(state, ability.controller, ability.source_id, cards);
                events.push(GameEvent::EffectResolved {
                    kind: EffectKind::Dig,
                    source_id: ability.source_id,
                    subject: None,
                });
                return Ok(());
            }
            match crate::game::engine_resolution_choices::route_rest_partition(
                state,
                &cards,
                dest,
                rest_order,
                Some(ability.source_id),
                events,
            ) {
                crate::game::zone_pipeline::BatchMoveResult::Done => {}
                crate::game::zone_pipeline::BatchMoveResult::NeedsChoice => {
                    crate::game::zone_pipeline::defer_completion_on_pause(
                        state,
                        BatchCompletion::DigPriorLookRestComplete {
                            player: ability.controller,
                            source_id: ability.source_id,
                        },
                    );
                    return Ok(());
                }
            }
        }
        state.private_look_ids.clear();
        state.private_look_player = None;
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::Dig,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    // Interactive path: present DigChoice. selectable_cards uses the sacrifice
    // snapshot already stamped onto ability.context.effect_context_object.
    let (selectable_cards, withheld) = keep_options(state, ability, &filter, &cards, kept_dest);

    // CR 608.2c: If no cards pass the filter, auto-resolve by routing all to
    // rest_dest instead of surfacing an impossible DigChoice prompt.
    if selectable_cards.is_empty() {
        if let Some(dest) = rest_dest {
            match crate::game::engine_resolution_choices::route_rest_partition(
                state,
                &cards,
                dest,
                rest_order,
                Some(ability.source_id),
                events,
            ) {
                crate::game::zone_pipeline::BatchMoveResult::Done => {}
                crate::game::zone_pipeline::BatchMoveResult::NeedsChoice => {
                    crate::game::zone_pipeline::defer_completion_on_pause(
                        state,
                        BatchCompletion::DigPriorLookRestComplete {
                            player: ability.controller,
                            source_id: ability.source_id,
                        },
                    );
                    return Ok(());
                }
            }
        }
        state.private_look_ids.clear();
        state.private_look_player = None;
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::Dig,
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    // Cap keep_count to selectable count — can't keep more than there are legal
    // choices, regardless of what the effect text specifies.
    let keep_count_over = |selectable: usize| {
        if raw_keep_num == u32::MAX as usize {
            selectable
        } else {
            raw_keep_num.min(selectable)
        }
    };
    let keep_count = keep_count_over(selectable_cards.len());
    let entry_withheld = entry_withheld_keep(withheld, selectable_cards.len(), keep_count_over);
    // CR 701.20e + CR 608.2h: the count viewers without private access see —
    // the printed count clamped by the public pile size (`raw_keep_count`
    // is already pile-clamped above); the pile size for the unbounded
    // sentinel, which keeps everything rather than naming a number.
    let public_keep_count = if raw_keep_num == u32::MAX as usize {
        Some(cards.len())
    } else {
        Some(raw_keep_count)
    };

    state.set_waiting_for(WaitingFor::DigChoice {
        mode: dig_choice_mode(
            &filter,
            kept_dest,
            rest_dest,
            keep_count,
            cards.len(),
            is_up_to,
            constraint.as_ref(),
        ),
        player: ability.controller,
        library_owner,
        selectable_cards,
        cards: cards.clone(),
        keep_count,
        public_keep_count,
        up_to: is_up_to,
        kept_destination: kept_dest,
        rest_destination: rest_dest,
        rest_remainder,
        rest_split_top_count: rest_split_top,
        rest_order,
        source_id: Some(ability.source_id),
        enter_tapped,
        enters_attacking,
        enter_with_counters: keep_counters,
        second_keep: second_keep.as_ref().map(|second| {
            Box::new(second_keep_prompt(
                state,
                ability,
                second,
                &cards,
                library_owner,
            ))
        }),
        prior_kept: vec![],
        constraint,
        explore_completion: None,
        entry_withheld,
    });

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::Dig,
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

/// CR 608.2c + CR 701.20a/701.20e: Deterministically resolve a mass "put ALL
/// <filter> from among them" Dig — every filter-matching looked-at card
/// (`selectable`) goes to `dest`, every other looked-at card goes to
/// `rest_destination` (None = bottom of library; CR 701.20a "in a random
/// order"). No `DigChoice` interaction is surfaced because the instruction
/// admits no player choice.
///
/// The rest pile is routed first (a deterministic library/zone placement), so a
/// replacement-choice pause cannot let the selected delivery or its tracked-set
/// publication overtake the printed rest instruction. Selected cards then move
/// as one pipeline batch, with a typed completion that publishes only cards that
/// actually reached the requested destination after every redirect settles.
#[allow(clippy::too_many_arguments)]
fn resolve_mass_put_all(
    state: &mut GameState,
    ability: &ResolvedAbility,
    cards: &[crate::types::identifiers::ObjectId],
    selectable: &[crate::types::identifiers::ObjectId],
    dest: Zone,
    rest_destination: Option<Zone>,
    rest_remainder: DigRestRemainder,
    rest_order: DigRestOrder,
    enter_tapped: bool,
    enters_attacking: bool,
    enter_with_counters: Vec<(CounterType, u32)>,
    events: &mut Vec<GameEvent>,
) {
    let rest: Vec<_> = if rest_remainder.is_route() {
        cards
            .iter()
            .filter(|id| !selectable.contains(id))
            .copied()
            .collect()
    } else {
        // CR 701.20e: the instruction never sent the unkept cards anywhere, so
        // there is no rest pile to move — they stay in the library untouched.
        Vec::new()
    };

    if !rest_remainder.is_route() {
        // CR 701.20a + CR 701.20e: the mass-put form leaves its unchosen
        // looked-at cards in the library, so their reveal ends with the
        // instruction that caused it instead of publishing the positions a
        // later shuffle gives them (CR 401.2).
        let unkept: Vec<_> = cards
            .iter()
            .filter(|id| !selectable.contains(id))
            .copied()
            .collect();
        crate::game::engine_resolution_choices::end_reveal_for_cards_left_in_library(
            state, &unkept,
        );
    }

    // Route the (deterministic) rest pile first so a kept-card pause cannot
    // strand it. None => bottom of library (CR 701.20a "in a random order").
    match crate::game::engine_resolution_choices::route_rest_partition(
        state,
        &rest,
        rest_destination.unwrap_or(Zone::Library),
        rest_order,
        Some(ability.source_id),
        events,
    ) {
        crate::game::zone_pipeline::BatchMoveResult::Done => move_mass_put_all_selected(
            state,
            ability.controller,
            ability.source_id,
            selectable.to_vec(),
            dest,
            EtbTapState::from_legacy_bool(enter_tapped),
            enters_attacking,
            enter_with_counters,
            events,
        ),
        crate::game::zone_pipeline::BatchMoveResult::NeedsChoice => {
            crate::game::zone_pipeline::defer_completion_on_pause(
                state,
                BatchCompletion::DigMassPutAllRestComplete {
                    player: ability.controller,
                    source_id: ability.source_id,
                    selected: selectable.to_vec(),
                    destination: dest,
                    enter_tapped: EtbTapState::from_legacy_bool(enter_tapped),
                    enters_attacking,
                    enter_with_counters,
                },
            );
        }
    }
}

/// CR 608.2c + CR 614.1 + CR 616.1: Deliver the selected half of a deterministic
/// mass Dig. The typed batch completion is the single authority for publication
/// and the parent result, so a replacement pause cannot expose a pre-redirect
/// selected set to a chained instruction.
#[allow(clippy::too_many_arguments)]
pub(crate) fn move_mass_put_all_selected(
    state: &mut GameState,
    player: crate::types::player::PlayerId,
    source_id: crate::types::identifiers::ObjectId,
    selected: Vec<crate::types::identifiers::ObjectId>,
    destination: Zone,
    enter_tapped: EtbTapState,
    enters_attacking: bool,
    enter_with_counters: Vec<(CounterType, u32)>,
    events: &mut Vec<GameEvent>,
) {
    let requests = selected
        .iter()
        .map(|&object_id| {
            let mut request = crate::game::zone_pipeline::ZoneMoveRequest::effect(
                object_id,
                destination,
                source_id,
            )
            .hand_taker(player);
            request.mods.enter_tapped = enter_tapped;
            request.mods.enters_attacking = enters_attacking;
            // CR 122.6 + CR 614.1c: entry counters ride the battlefield
            // entry only.
            if destination == Zone::Battlefield {
                request.mods.enter_with_counters = enter_with_counters.clone();
            }
            request
        })
        .collect();
    let completion = BatchCompletion::DigMassPutAllComplete {
        player,
        source_id,
        selected,
        destination,
    };
    crate::game::zone_pipeline::move_objects_simultaneously_then(
        state,
        requests,
        Some(completion),
        events,
    );
}

/// Shared fixture for the whole-set-constraint (total mana value budget) dig
/// tests in this module and in `ai_support::candidates`, `game::interaction`
/// and `game::visibility`.
#[cfg(test)]
pub(crate) mod constrained_dig_fixture {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::ability::Comparator;
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::CardId;
    use crate::types::mana::ManaCost;
    use crate::types::phase::Phase;

    pub(crate) const P0: PlayerId = PlayerId(0);

    /// Ao, the Dawn Sky's budget: "with total mana value 4 or less".
    pub(crate) fn budget_le_4() -> ChooseFromZoneConstraint {
        ChooseFromZoneConstraint::TotalManaValue {
            comparator: Comparator::LE,
            value: 4,
        }
    }

    /// The looked-at artifact cards (top first: mana values 1, 3, 2, 5, 0) and
    /// three filler cards beneath them, in a main-phase state where P0 holds
    /// priority.
    pub(crate) struct BudgetPile {
        pub(crate) state: GameState,
        pub(crate) source: ObjectId,
        pub(crate) mv1: ObjectId,
        pub(crate) mv3: ObjectId,
        pub(crate) mv2: ObjectId,
        pub(crate) mv5: ObjectId,
        pub(crate) mv0: ObjectId,
        pub(crate) fillers: Vec<ObjectId>,
    }

    impl BudgetPile {
        pub(crate) fn new() -> Self {
            let (mut state, source) = main_phase_state();
            let mut artifact = |mana_value| {
                library_card(
                    &mut state,
                    ManaCost::generic(mana_value),
                    CoreType::Artifact,
                )
            };
            let (mv1, mv3, mv2, mv5, mv0) = (
                artifact(1),
                artifact(3),
                artifact(2),
                artifact(5),
                artifact(0),
            );
            let fillers = (0..3)
                .map(|_| library_card(&mut state, ManaCost::zero(), CoreType::Sorcery))
                .collect();
            Self {
                state,
                source,
                mv1,
                mv3,
                mv2,
                mv5,
                mv0,
                fillers,
            }
        }

        /// The five looked-at cards, top first.
        pub(crate) fn looked(&self) -> Vec<ObjectId> {
            vec![self.mv1, self.mv3, self.mv2, self.mv5, self.mv0]
        }
    }

    /// A two-player state in P0's precombat main phase with P0 holding
    /// priority, and a battlefield source object for the dig.
    pub(crate) fn main_phase_state() -> (GameState, ObjectId) {
        let mut state = GameState::new_two_player(42);
        state.turn_number = 2;
        state.phase = Phase::PreCombatMain;
        state.active_player = P0;
        state.priority_player = P0;
        state.set_waiting_for(WaitingFor::Priority { player: P0 });
        let source_card = CardId(state.next_object_id);
        let source = create_object(
            &mut state,
            source_card,
            P0,
            "Dig source".to_string(),
            Zone::Battlefield,
        );
        (state, source)
    }

    /// Puts a card of `core_type` costing `cost` on the bottom of P0's library.
    pub(crate) fn library_card(
        state: &mut GameState,
        cost: ManaCost,
        core_type: CoreType,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            P0,
            "Library card".to_string(),
            Zone::Library,
        );
        let object = state.objects.get_mut(&id).expect("object was just created");
        object.mana_cost = cost;
        object.card_types.core_types.push(core_type);
        id
    }

    /// A constructed dig keep in the shape of Ao, the Dawn Sky's first mode
    /// ("Look at the top seven cards of your library. Put any number of nonland
    /// permanent cards with total mana value 4 or less from among them onto the
    /// battlefield. Put the rest on the bottom of your library in a random
    /// order."), narrowed for unit tests: it looks at the top five cards and
    /// keeps any card, with the whole-set constraint as a parameter.
    pub(crate) fn budget_dig(constraint: Option<ChooseFromZoneConstraint>) -> Effect {
        Effect::Dig {
            player: TargetFilter::Controller,
            count: QuantityExpr::Fixed { value: 5 },
            destination: Some(Zone::Battlefield),
            keep_count: Some(u32::MAX),
            keep_count_expr: None,
            up_to: true,
            filter: TargetFilter::Any,
            rest_destination: Some(Zone::Library),
            rest_remainder: DigRestRemainder::Route,
            rest_split_top_count: None,
            rest_order: DigRestOrder::Random,
            reveal: false,
            enter_tapped: false,
            enters_attacking: false,
            source: DigSource::Library,
            enter_with_counters: vec![],
            second_keep: None,
            constraint,
        }
    }

    /// Resolves `effect` as P0's ability from `source` through the production
    /// resolver dispatch.
    pub(crate) fn resolve_dig(state: &mut GameState, source: ObjectId, effect: Effect) {
        let ability = ResolvedAbility::new(effect, vec![], source, P0);
        crate::game::effects::resolve_ability_chain(state, &ability, &mut Vec::new(), 0)
            .expect("the dig must resolve to its keep prompt");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::engine_resolution_choices::{
        handle_resolution_choice, ResolutionChoiceOutcome,
    };
    use crate::game::zones::create_object;
    use crate::parser::oracle_effect::parse_effect_chain;
    use crate::types::ability::SpellContext;
    use crate::types::ability::{
        AbilityCondition, AbilityKind, FilterProp, QuantityExpr, TypedFilter,
    };
    use crate::types::actions::GameAction;
    use crate::types::card_type::CoreType;
    use crate::types::card_type::Supertype;
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::mana::{ManaCost, ManaCostShard};
    use crate::types::player::PlayerId;
    use crate::types::zones::Zone;
    use rand::seq::SliceRandom;

    use super::constrained_dig_fixture::{
        budget_dig, budget_le_4, library_card, main_phase_state, resolve_dig, BudgetPile, P0,
    };
    use crate::game::engine::{apply_as_current, EngineError};
    use crate::types::identifiers::TrackedSetId;

    fn make_dig_ability(dig_num: u32) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::Dig {
                player: TargetFilter::Controller,
                count: QuantityExpr::Fixed {
                    value: dig_num as i32,
                },
                destination: None,
                keep_count: None,
                keep_count_expr: None,
                up_to: false,
                filter: TargetFilter::Any,
                rest_destination: None,
                rest_remainder: crate::types::ability::DigRestRemainder::Route,
                rest_split_top_count: None,
                rest_order: DigRestOrder::Preserve,
                reveal: false,
                enter_tapped: false,
                enters_attacking: false,
                source: DigSource::Library,
                enter_with_counters: vec![],
                second_keep: None,
                constraint: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
    }

    /// CR 701.20a + CR 701.20e: the deterministic "put ALL matching cards" form
    /// resolves with no choice prompt. With a silent remainder its unchosen
    /// looked-at cards never move, so the reveal has to end here too — a marker
    /// left on a library card pairs its name with the position any later shuffle
    /// gives it, disclosing library order (CR 401.2).
    #[test]
    fn mass_put_all_with_a_silent_remainder_ends_the_reveal_of_the_unkept_cards() {
        let mut state = GameState::new_two_player(42);
        let mut cards = Vec::new();
        for i in 0..3u64 {
            let id = create_object(
                &mut state,
                CardId(i + 1),
                PlayerId(0),
                format!("Card {i}"),
                Zone::Library,
            );
            if i == 0 {
                state
                    .objects
                    .get_mut(&id)
                    .unwrap()
                    .card_types
                    .core_types
                    .push(CoreType::Land);
            }
            cards.push(id);
        }
        // A reveal-dig makes every looked-at card public while it runs.
        for &card in &cards {
            state.revealed_cards.insert(card);
        }

        let ability = ResolvedAbility::new(
            Effect::Dig {
                player: TargetFilter::Controller,
                count: QuantityExpr::Fixed { value: 3 },
                destination: Some(Zone::Battlefield),
                keep_count: Some(u32::MAX),
                keep_count_expr: None,
                up_to: false,
                filter: TargetFilter::Typed(TypedFilter::land()),
                rest_destination: None,
                rest_remainder: crate::types::ability::DigRestRemainder::StayInLibrary,
                rest_split_top_count: None,
                rest_order: DigRestOrder::Preserve,
                reveal: true,
                enter_tapped: true,
                enters_attacking: false,
                source: DigSource::Library,
                enter_with_counters: vec![],
                second_keep: None,
                constraint: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        // Positive reach guards: the deterministic form really resolved (no
        // prompt) and the matching land really moved.
        assert!(
            !matches!(state.waiting_for, WaitingFor::DigChoice { .. }),
            "the deterministic mass form must not prompt, got {:?}",
            state.waiting_for
        );
        assert_eq!(state.objects[&cards[0]].zone, Zone::Battlefield);
        assert_eq!(state.objects[&cards[1]].zone, Zone::Library);
        assert_eq!(state.objects[&cards[2]].zone, Zone::Library);
        assert!(
            !state.revealed_cards.contains(&cards[1]) && !state.revealed_cards.contains(&cards[2]),
            "the reveal ends with the instruction that caused it, got {:?}",
            state.revealed_cards
        );
    }

    #[test]
    fn test_dig_5_keep_1_sets_waiting_for_dig_choice() {
        let mut state = GameState::new_two_player(42);
        for i in 0..7 {
            create_object(
                &mut state,
                CardId(i + 1),
                PlayerId(0),
                format!("Card {}", i),
                Zone::Library,
            );
        }
        let top_5: Vec<_> = state.players[0]
            .library
            .iter()
            .take(5)
            .copied()
            .collect::<Vec<_>>();

        let ability = make_dig_ability(5);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::DigChoice {
                player,
                cards,
                keep_count,
                ..
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(cards.len(), 5);
                assert_eq!(*cards, top_5);
                assert_eq!(*keep_count, 1);
            }
            other => panic!("Expected DigChoice, got {:?}", other),
        }
    }

    #[test]
    fn test_dig_with_empty_library_does_nothing() {
        let mut state = GameState::new_two_player(42);
        assert!(state.players[0].library.is_empty());

        let ability = make_dig_ability(3);
        let mut events = Vec::new();

        let result = resolve(&mut state, &ability, &mut events);
        assert!(result.is_ok());
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert!(
            state.last_parent_target_missing_reason == Some(ParentTargetMissingReason::Dig),
            "an empty-library Dig must flag that it found nothing, so a chained \
             ParentTarget consumer does not self-fallback (issue #1365)"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, GameEvent::EffectResolved { .. })),
            "an empty-library Dig must still emit EffectResolved"
        );
    }

    #[test]
    fn pure_peek_uses_target_players_library_without_moving_cards() {
        let mut state = GameState::new_two_player(42);
        create_object(
            &mut state,
            CardId(1),
            PlayerId(1),
            "Opponent Top".to_string(),
            Zone::Library,
        );
        let top_card = state.players[1].library[0];
        let ability = ResolvedAbility::new(
            Effect::Dig {
                player: TargetFilter::Player,
                count: QuantityExpr::Fixed { value: 1 },
                destination: None,
                keep_count: Some(0),
                keep_count_expr: None,
                up_to: false,
                filter: TargetFilter::Any,
                rest_destination: None,
                rest_remainder: crate::types::ability::DigRestRemainder::Route,
                rest_split_top_count: None,
                rest_order: DigRestOrder::Preserve,
                reveal: false,
                enter_tapped: false,
                enters_attacking: false,
                source: DigSource::Library,
                enter_with_counters: vec![],
                second_keep: None,
                constraint: None,
            },
            vec![crate::types::ability::TargetRef::Player(PlayerId(1))],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.last_revealed_ids, vec![top_card]);
        assert_eq!(state.objects[&top_card].zone, Zone::Library);
        assert_eq!(state.players[1].library.front(), Some(&top_card));
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        // CR 701.20e: the looker is the ability controller, not the library
        // owner — the peeked opponent card is visible to the controller only.
        assert_eq!(state.private_look_ids, vec![top_card]);
        assert_eq!(state.private_look_player, Some(PlayerId(0)));
    }

    /// CR 701.20e (issue #2021, Delver of Secrets): a bare "look at the top card
    /// of your library" peek must privately reveal the card to the looking
    /// player, so they can SEE it before deciding a subsequent "you may reveal
    /// that card" optional. The peek records a looker-scoped window
    /// (`private_look_ids` / `private_look_player`) that `filter_state_for_viewer`
    /// surfaces to the looker and hides from opponents.
    #[test]
    fn look_at_top_card_makes_peek_visible_to_looker_only() {
        use crate::game::visibility::filter_state_for_viewer;

        let mut state = GameState::new_two_player(42);
        create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Delver Top Card".to_string(),
            Zone::Library,
        );
        let top_card = state.players[0].library[0];

        // "look at the top card of your library" — Dig keep_count 0, no reveal.
        let ability = ResolvedAbility::new(
            Effect::Dig {
                player: TargetFilter::Controller,
                count: QuantityExpr::Fixed { value: 1 },
                destination: None,
                keep_count: Some(0),
                keep_count_expr: None,
                up_to: false,
                filter: TargetFilter::Any,
                rest_destination: None,
                rest_remainder: crate::types::ability::DigRestRemainder::Route,
                rest_split_top_count: None,
                rest_order: DigRestOrder::Preserve,
                reveal: false,
                enter_tapped: false,
                enters_attacking: false,
                source: DigSource::Library,
                enter_with_counters: vec![],
                second_keep: None,
                constraint: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(state.private_look_ids, vec![top_card]);
        assert_eq!(state.private_look_player, Some(PlayerId(0)));
        // CR 701.20e: a private "look at" must NOT publicly reveal the card.
        assert!(!state.revealed_cards.contains(&top_card));

        // The looking player (PlayerId(0)) can see the peeked card's identity.
        let looker_view = filter_state_for_viewer(&state, PlayerId(0));
        assert_eq!(
            looker_view.objects[&top_card].name, "Delver Top Card",
            "the looking player must see the card they looked at"
        );

        // The opponent (PlayerId(1)) must NOT see it — the library card is hidden.
        let opp_view = filter_state_for_viewer(&state, PlayerId(1));
        assert_ne!(
            opp_view.objects[&top_card].name, "Delver Top Card",
            "the private look must not leak the card to opponents"
        );
    }

    #[test]
    fn dig_reorder_mode_requires_a_mandatory_unrestricted_pile() {
        let mut state = GameState::new_two_player(42);
        for i in 0..5 {
            let card = create_object(
                &mut state,
                CardId(i + 1),
                PlayerId(0),
                format!("Card {}", i),
                Zone::Library,
            );
            state
                .objects
                .get_mut(&card)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Land);
        }
        let ability = ResolvedAbility::new(
            Effect::Dig {
                player: TargetFilter::Controller,
                count: QuantityExpr::Fixed { value: 3 },
                destination: Some(Zone::Library),
                keep_count: None,
                keep_count_expr: None,
                up_to: false,
                filter: TargetFilter::Any,
                rest_destination: Some(Zone::Library),
                rest_remainder: crate::types::ability::DigRestRemainder::Route,
                rest_split_top_count: None,
                rest_order: DigRestOrder::Preserve,
                reveal: false,
                enter_tapped: false,
                enters_attacking: false,
                source: DigSource::Library,
                enter_with_counters: vec![],
                second_keep: None,
                constraint: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        // The first row is the printed whole-pile shape: Index, "Look at the
        // top five cards of your library, then put them back in any order",
        // which `dig_choice_mode.rs` also casts through the production path.
        // The other rows are synthetic: each adds one of a type filter, an
        // "up to" keep or a total mana value budget to Index's shape to pin
        // one guard in `dig_choice_mode`. No printed whole-pile keep has a
        // type filter or a budget. The one printed shape known to reach the
        // "up to" guard is Thassa's Oracle with a one-card pile (a one-card
        // library, or devotion to blue of 1 at resolution), where the guard
        // keeps its top-or-bottom choice. A filtered or optional
        // pile can leave a card unkept, and a budget can reject the full set,
        // so none of them may skip the selection. Removing any one guard
        // turns its row into `ReorderAllToLibraryTop` and fails it.
        for (filter_value, optional, budget, expected) in [
            (
                TargetFilter::Any,
                false,
                None,
                DigChoiceMode::ReorderAllToLibraryTop,
            ),
            (
                TargetFilter::Typed(TypedFilter::land()),
                false,
                None,
                DigChoiceMode::Select,
            ),
            (TargetFilter::Any, true, None, DigChoiceMode::Select),
            (
                TargetFilter::Any,
                false,
                Some(budget_le_4()),
                DigChoiceMode::Select,
            ),
        ] {
            let mut state = state.clone();
            let mut ability = ability.clone();
            let Effect::Dig {
                filter,
                up_to,
                constraint,
                ..
            } = &mut ability.effect
            else {
                unreachable!();
            };
            *filter = filter_value;
            *up_to = optional;
            *constraint = budget;
            resolve(&mut state, &ability, &mut Vec::new()).unwrap();

            let WaitingFor::DigChoice {
                mode,
                cards,
                keep_count,
                selectable_cards,
                ..
            } = &state.waiting_for
            else {
                panic!("expected DigChoice, got {:?}", state.waiting_for);
            };
            assert_eq!(cards.len(), 3);
            assert_eq!(*keep_count, 3);
            assert_eq!(selectable_cards, cards);
            assert_eq!(*mode, expected);
        }
    }

    /// CR 701.20b + CR 608.2c: After the player's `SelectCards` resolves a
    /// `DigChoice`, the kept (revealed) cards must be published to
    /// `state.tracked_object_sets` so downstream sub_abilities can route
    /// them by type via `TargetFilter::TrackedSetFiltered`. Zimone's
    /// Experiment depends on this — its post-Dig `"Put all land cards
    /// revealed this way onto the battlefield tapped"` resolves against
    /// the tracked set the Dig choice publishes.
    #[test]
    fn dig_choice_publishes_kept_cards_as_tracked_set() {
        use crate::game::engine_resolution_choices::{
            handle_resolution_choice, ResolutionChoiceOutcome,
        };
        use crate::types::actions::GameAction;
        use crate::types::identifiers::TrackedSetId;

        let mut state = GameState::new_two_player(42);
        let mut card_ids = Vec::new();
        for i in 0..5 {
            let id = create_object(
                &mut state,
                CardId(i + 1),
                PlayerId(0),
                format!("Card {}", i),
                Zone::Library,
            );
            card_ids.push(id);
        }
        let cards_on_top: Vec<_> = state.players[0]
            .library
            .iter()
            .take(5)
            .copied()
            .collect::<Vec<_>>();
        let kept: Vec<_> = cards_on_top[..2].to_vec();

        // Simulate Zimone's Dig setup: keep up to 2, no inline destination,
        // rest → library bottom. Matches the parse shape of Zimone's post-
        // `parse_dig_from_among`-patch Dig.
        let waiting = WaitingFor::DigChoice {
            mode: DigChoiceMode::Select,
            player: PlayerId(0),
            library_owner: PlayerId(0),
            selectable_cards: cards_on_top.clone(),
            cards: cards_on_top.clone(),
            keep_count: 2,
            public_keep_count: Some(2),
            up_to: true,
            kept_destination: None,
            rest_destination: Some(Zone::Library),
            rest_remainder: crate::types::ability::DigRestRemainder::Route,
            rest_split_top_count: None,
            rest_order: DigRestOrder::Preserve,
            source_id: Some(ObjectId(100)),
            enter_tapped: false,
            enters_attacking: false,
            enter_with_counters: vec![],
            second_keep: None,
            prior_kept: vec![],
            constraint: None,
            explore_completion: None,
            entry_withheld: None,
        };
        let action = GameAction::SelectCards {
            cards: kept.clone(),
        };
        let next_id_before = state.next_tracked_set_id;
        let mut events = Vec::new();

        let outcome = handle_resolution_choice(&mut state, waiting, action, &mut events)
            .expect("DigChoice resolution must succeed");
        assert!(matches!(outcome, ResolutionChoiceOutcome::WaitingFor(_)));
        for &obj_id in &kept {
            assert_eq!(
                state.objects[&obj_id].zone,
                Zone::Library,
                "reveal-only DigChoice must not auto-route kept cards"
            );
            assert!(
                !state.players[0].hand.contains(&obj_id),
                "reveal-only DigChoice must not move kept cards to hand"
            );
        }

        // A fresh tracked set must publish the kept/revealed selection so
        // downstream TrackedSetFiltered routing (Zimone land/creature split)
        // resolves against the cards the player chose to keep.
        let tracked_id = TrackedSetId(next_id_before);
        let set = state
            .tracked_object_sets
            .get(&tracked_id)
            .expect("tracked set must be inserted for the kept cards");
        assert_eq!(
            *set, kept,
            "tracked set must contain exactly the kept cards"
        );
        assert_eq!(
            state.next_tracked_set_id,
            next_id_before + 1,
            "next_tracked_set_id must have advanced"
        );
        assert_eq!(
            state.chain_tracked_set_id,
            Some(tracked_id),
            "TrackedSetId(0) continuations must bind to the kept-card set"
        );
    }

    #[test]
    fn dig_choice_empty_selection_rebinds_fresh_tracked_set() {
        use crate::game::engine_resolution_choices::{
            handle_resolution_choice, ResolutionChoiceOutcome,
        };
        use crate::types::actions::GameAction;
        use crate::types::identifiers::TrackedSetId;

        let mut state = GameState::new_two_player(42);
        let prior = TrackedSetId(7);
        state.tracked_object_sets.insert(prior, vec![ObjectId(999)]);
        state.chain_tracked_set_id = Some(prior);
        let cards: Vec<_> = (0..2)
            .map(|i| {
                create_object(
                    &mut state,
                    CardId(i + 20),
                    PlayerId(0),
                    format!("Card {}", i),
                    Zone::Library,
                )
            })
            .collect();
        let next_id_before = state.next_tracked_set_id;
        let waiting = WaitingFor::DigChoice {
            mode: DigChoiceMode::Select,
            player: PlayerId(0),
            library_owner: PlayerId(0),
            selectable_cards: cards.clone(),
            cards,
            keep_count: 2,
            public_keep_count: Some(2),
            up_to: true,
            kept_destination: None,
            rest_destination: Some(Zone::Library),
            rest_remainder: crate::types::ability::DigRestRemainder::Route,
            rest_split_top_count: None,
            rest_order: DigRestOrder::Preserve,
            source_id: Some(ObjectId(100)),
            enter_tapped: false,
            enters_attacking: false,
            enter_with_counters: vec![],
            second_keep: None,
            prior_kept: vec![],
            constraint: None,
            explore_completion: None,
            entry_withheld: None,
        };
        let mut events = Vec::new();

        let outcome = handle_resolution_choice(
            &mut state,
            waiting,
            GameAction::SelectCards { cards: Vec::new() },
            &mut events,
        )
        .expect("DigChoice resolution must succeed");

        assert!(matches!(outcome, ResolutionChoiceOutcome::WaitingFor(_)));
        let fresh = TrackedSetId(next_id_before);
        assert_eq!(state.tracked_object_sets.get(&fresh), Some(&Vec::new()));
        assert_eq!(state.chain_tracked_set_id, Some(fresh));
    }

    #[test]
    fn dig_choice_reorders_all_looked_at_cards_on_top_before_continuation() {
        use crate::game::engine_resolution_choices::{
            handle_resolution_choice, ResolutionChoiceOutcome,
        };
        use crate::types::actions::GameAction;
        use crate::types::game_state::PendingContinuation;

        let mut state = GameState::new_two_player(42);
        for i in 0..5 {
            create_object(
                &mut state,
                CardId(i + 1),
                PlayerId(0),
                format!("Card {}", i),
                Zone::Library,
            );
        }
        let cards_on_top: Vec<_> = state.players[0]
            .library
            .iter()
            .take(3)
            .copied()
            .collect::<Vec<_>>();
        let remaining_library: Vec<_> = state.players[0]
            .library
            .iter()
            .skip(3)
            .copied()
            .collect::<Vec<_>>();
        let selected_order = vec![cards_on_top[2], cards_on_top[0], cards_on_top[1]];

        let waiting = WaitingFor::DigChoice {
            mode: DigChoiceMode::Select,
            player: PlayerId(0),
            library_owner: PlayerId(0),
            selectable_cards: cards_on_top.clone(),
            cards: cards_on_top,
            keep_count: 3,
            public_keep_count: Some(3),
            up_to: false,
            kept_destination: Some(Zone::Library),
            rest_destination: Some(Zone::Library),
            rest_remainder: crate::types::ability::DigRestRemainder::Route,
            rest_split_top_count: None,
            rest_order: DigRestOrder::Preserve,
            source_id: Some(ObjectId(100)),
            enter_tapped: false,
            enters_attacking: false,
            enter_with_counters: vec![],
            second_keep: None,
            prior_kept: vec![],
            constraint: None,
            explore_completion: None,
            entry_withheld: None,
        };
        state.park_ability_continuation(PendingContinuation::new(
            Box::new(ResolvedAbility::new(
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            )),
            &state,
        ));

        let mut events = Vec::new();
        let outcome = handle_resolution_choice(
            &mut state,
            waiting,
            GameAction::SelectCards {
                cards: selected_order.clone(),
            },
            &mut events,
        )
        .expect("DigChoice resolution must succeed");

        assert!(matches!(outcome, ResolutionChoiceOutcome::WaitingFor(_)));
        assert!(
            state.players[0].hand.contains(&selected_order[0]),
            "draw continuation must draw the first card in the selected order"
        );
        let expected_library: Vec<_> = selected_order[1..]
            .iter()
            .chain(remaining_library.iter())
            .copied()
            .collect();
        assert_eq!(
            state.players[0].library.iter().copied().collect::<Vec<_>>(),
            expected_library,
            "selected order must become top-of-library order before drawing"
        );
    }

    #[test]
    fn dig_choice_rejects_duplicate_selected_cards() {
        use crate::game::engine_resolution_choices::handle_resolution_choice;
        use crate::types::actions::GameAction;

        let mut state = GameState::new_two_player(42);
        for i in 0..3 {
            create_object(
                &mut state,
                CardId(i + 1),
                PlayerId(0),
                format!("Card {}", i),
                Zone::Library,
            );
        }
        let original_library = state.players[0].library.iter().copied().collect::<Vec<_>>();
        let cards_on_top = original_library.clone();

        let waiting = WaitingFor::DigChoice {
            mode: DigChoiceMode::Select,
            player: PlayerId(0),
            library_owner: PlayerId(0),
            selectable_cards: cards_on_top.clone(),
            cards: cards_on_top.clone(),
            keep_count: 3,
            public_keep_count: Some(3),
            up_to: false,
            kept_destination: Some(Zone::Library),
            rest_destination: Some(Zone::Library),
            rest_remainder: crate::types::ability::DigRestRemainder::Route,
            rest_split_top_count: None,
            rest_order: DigRestOrder::Preserve,
            source_id: Some(ObjectId(100)),
            enter_tapped: false,
            enters_attacking: false,
            enter_with_counters: vec![],
            second_keep: None,
            prior_kept: vec![],
            constraint: None,
            explore_completion: None,
            entry_withheld: None,
        };

        let mut events = Vec::new();
        let result = handle_resolution_choice(
            &mut state,
            waiting,
            GameAction::SelectCards {
                cards: vec![cards_on_top[0], cards_on_top[0], cards_on_top[1]],
            },
            &mut events,
        );

        assert!(result.is_err(), "duplicate selections must be rejected");
        assert_eq!(
            state.players[0].library.iter().copied().collect::<Vec<_>>(),
            original_library,
            "invalid duplicate selection must not mutate library order"
        );
    }

    /// CR 401.2 + CR 608.2c: a `DigChoice` selection must be drawn from the cards
    /// actually looked at. Regression guard for the freeform-selection hole — the
    /// old handler skipped this check whenever `selectable_cards` was empty (a
    /// filtered dig that matched nothing), so an `apply`-level `SelectCards` with
    /// a foreign object id was accepted and moved into the chooser's hand.
    #[test]
    fn dig_choice_rejects_card_not_looked_at() {
        use crate::game::engine_resolution_choices::handle_resolution_choice;
        use crate::types::actions::GameAction;

        let mut state = GameState::new_two_player(42);
        for i in 0..3 {
            create_object(
                &mut state,
                CardId(i + 1),
                PlayerId(0),
                format!("Card {i}"),
                Zone::Library,
            );
        }
        let cards_on_top = state.players[0].library.iter().copied().collect::<Vec<_>>();
        // A card the dig never looked at.
        let foreign = create_object(
            &mut state,
            CardId(99),
            PlayerId(0),
            "Foreign".to_string(),
            Zone::Library,
        );
        let original_library = state.players[0].library.iter().copied().collect::<Vec<_>>();

        // Filtered dig that matched nothing -> empty selectable set (the hole).
        let waiting = WaitingFor::DigChoice {
            mode: DigChoiceMode::Select,
            player: PlayerId(0),
            library_owner: PlayerId(0),
            selectable_cards: Vec::new(),
            cards: cards_on_top,
            keep_count: 1,
            public_keep_count: Some(1),
            up_to: true,
            kept_destination: Some(Zone::Hand),
            rest_destination: Some(Zone::Graveyard),
            rest_remainder: crate::types::ability::DigRestRemainder::Route,
            rest_split_top_count: None,
            rest_order: DigRestOrder::Preserve,
            source_id: Some(ObjectId(100)),
            enter_tapped: false,
            enters_attacking: false,
            enter_with_counters: vec![],
            second_keep: None,
            prior_kept: vec![],
            constraint: None,
            explore_completion: None,
            entry_withheld: None,
        };

        let mut events = Vec::new();
        let result = handle_resolution_choice(
            &mut state,
            waiting,
            GameAction::SelectCards {
                cards: vec![foreign],
            },
            &mut events,
        );

        assert!(
            result.is_err(),
            "a card that was not looked at must be rejected (CR 401.2)"
        );
        assert!(
            !state.players[0].hand.contains(&foreign),
            "rejected selection must not move the foreign card to hand"
        );
        assert_eq!(
            state.players[0].library.iter().copied().collect::<Vec<_>>(),
            original_library,
            "rejected selection must not mutate the library"
        );
    }

    /// CR 401.2 + CR 608.2c: when a dig's filter matches nothing, the only legal
    /// keep-selection is empty — a looked-at card that doesn't match the filter
    /// must still be rejected. Regression guard for the same empty-`selectable`
    /// hole: the old handler accepted it and moved it to hand.
    #[test]
    fn dig_choice_rejects_card_excluded_by_empty_filter() {
        use crate::game::engine_resolution_choices::handle_resolution_choice;
        use crate::types::actions::GameAction;

        let mut state = GameState::new_two_player(42);
        for i in 0..3 {
            create_object(
                &mut state,
                CardId(i + 1),
                PlayerId(0),
                format!("Card {i}"),
                Zone::Library,
            );
        }
        let cards_on_top = state.players[0].library.iter().copied().collect::<Vec<_>>();
        let original_library = cards_on_top.clone();

        let waiting = WaitingFor::DigChoice {
            mode: DigChoiceMode::Select,
            player: PlayerId(0),
            library_owner: PlayerId(0),
            selectable_cards: Vec::new(),
            cards: cards_on_top.clone(),
            keep_count: 1,
            public_keep_count: Some(1),
            up_to: true,
            kept_destination: Some(Zone::Hand),
            rest_destination: Some(Zone::Graveyard),
            rest_remainder: crate::types::ability::DigRestRemainder::Route,
            rest_split_top_count: None,
            rest_order: DigRestOrder::Preserve,
            source_id: Some(ObjectId(100)),
            enter_tapped: false,
            enters_attacking: false,
            enter_with_counters: vec![],
            second_keep: None,
            prior_kept: vec![],
            constraint: None,
            explore_completion: None,
            entry_withheld: None,
        };

        let mut events = Vec::new();
        let result = handle_resolution_choice(
            &mut state,
            waiting,
            GameAction::SelectCards {
                cards: vec![cards_on_top[0]],
            },
            &mut events,
        );

        assert!(
            result.is_err(),
            "a looked-at card that doesn't match the filter must be rejected when the filter matched nothing"
        );
        assert!(
            !state.players[0].hand.contains(&cards_on_top[0]),
            "rejected selection must not move the card to hand"
        );
        assert_eq!(
            state.players[0].library.iter().copied().collect::<Vec<_>>(),
            original_library,
            "rejected selection must not mutate the library"
        );
    }

    #[test]
    fn dig_choice_forwards_kept_cards_to_conditional_continuation() {
        use crate::game::engine_resolution_choices::{
            handle_resolution_choice, ResolutionChoiceOutcome,
        };
        use crate::types::actions::GameAction;
        use crate::types::game_state::PendingContinuation;

        let mut state = GameState::new_two_player(42);
        let kept = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Legendary Creature".to_string(),
            Zone::Library,
        );
        state
            .objects
            .get_mut(&kept)
            .unwrap()
            .card_types
            .supertypes
            .push(Supertype::Legendary);

        let other = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Other Creature".to_string(),
            Zone::Library,
        );
        let waiting = WaitingFor::DigChoice {
            mode: DigChoiceMode::Select,
            player: PlayerId(0),
            library_owner: PlayerId(0),
            selectable_cards: vec![kept, other],
            cards: vec![kept, other],
            keep_count: 1,
            public_keep_count: Some(1),
            up_to: true,
            kept_destination: Some(Zone::Hand),
            rest_destination: Some(Zone::Library),
            rest_remainder: crate::types::ability::DigRestRemainder::Route,
            rest_split_top_count: None,
            rest_order: DigRestOrder::Preserve,
            source_id: Some(ObjectId(100)),
            enter_tapped: false,
            enters_attacking: false,
            enter_with_counters: vec![],
            second_keep: None,
            prior_kept: vec![],
            constraint: None,
            explore_completion: None,
            entry_withheld: None,
        };
        let mut gain_life = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 3 },
                player: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        gain_life.kind = AbilityKind::Spell;
        gain_life.condition = Some(AbilityCondition::TargetMatchesFilter {
            filter: TargetFilter::Typed(TypedFilter::default().properties(vec![
                FilterProp::HasSupertype {
                    value: Supertype::Legendary,
                },
            ])),
            use_lki: false,
            subject_slot: None,
            subject: crate::types::ability::ObjectScope::Target,
        });
        state.park_ability_continuation(PendingContinuation::new(Box::new(gain_life), &state));

        let mut events = Vec::new();
        let outcome = handle_resolution_choice(
            &mut state,
            waiting,
            GameAction::SelectCards { cards: vec![kept] },
            &mut events,
        )
        .expect("DigChoice resolution must succeed");

        assert!(matches!(outcome, ResolutionChoiceOutcome::WaitingFor(_)));
        assert_eq!(
            state.players[0].life, 23,
            "conditional continuation must evaluate against the selected card"
        );
    }

    #[test]
    fn dig_choice_marks_optional_context_from_kept_selection() {
        use crate::game::engine_resolution_choices::{
            handle_resolution_choice, ResolutionChoiceOutcome,
        };
        use crate::types::actions::GameAction;
        use crate::types::game_state::PendingContinuation;

        let mut state = GameState::new_two_player(42);
        let first = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creature".to_string(),
            Zone::Library,
        );
        let second = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Spell".to_string(),
            Zone::Library,
        );
        let waiting = WaitingFor::DigChoice {
            mode: DigChoiceMode::Select,
            player: PlayerId(0),
            library_owner: PlayerId(0),
            selectable_cards: vec![first],
            cards: vec![first, second],
            keep_count: 1,
            public_keep_count: Some(1),
            up_to: true,
            kept_destination: Some(Zone::Hand),
            rest_destination: Some(Zone::Library),
            rest_remainder: crate::types::ability::DigRestRemainder::Route,
            rest_split_top_count: None,
            rest_order: DigRestOrder::Preserve,
            source_id: Some(ObjectId(100)),
            enter_tapped: false,
            enters_attacking: false,
            enter_with_counters: vec![],
            second_keep: None,
            prior_kept: vec![],
            constraint: None,
            explore_completion: None,
            entry_withheld: None,
        };
        let mut gain_life = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 3 },
                player: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        gain_life.kind = AbilityKind::Spell;
        gain_life.condition = Some(AbilityCondition::Not {
            condition: Box::new(AbilityCondition::effect_performed()),
        });
        state.park_ability_continuation(PendingContinuation::new(Box::new(gain_life), &state));

        let mut events = Vec::new();
        let outcome = handle_resolution_choice(
            &mut state,
            waiting,
            GameAction::SelectCards { cards: vec![] },
            &mut events,
        )
        .expect("DigChoice resolution must succeed");

        assert!(matches!(outcome, ResolutionChoiceOutcome::WaitingFor(_)));
        assert_eq!(
            state.players[0].life, 23,
            "declining an up-to Dig selection must satisfy Not(IfYouDo)"
        );
    }

    #[test]
    fn dig_choice_marks_optional_context_from_nonempty_selection() {
        use crate::game::engine_resolution_choices::{
            handle_resolution_choice, ResolutionChoiceOutcome,
        };
        use crate::types::actions::GameAction;
        use crate::types::game_state::PendingContinuation;

        let mut state = GameState::new_two_player(42);
        let first = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creature".to_string(),
            Zone::Library,
        );
        let second = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Spell".to_string(),
            Zone::Library,
        );
        let waiting = WaitingFor::DigChoice {
            mode: DigChoiceMode::Select,
            player: PlayerId(0),
            library_owner: PlayerId(0),
            selectable_cards: vec![first],
            cards: vec![first, second],
            keep_count: 1,
            public_keep_count: Some(1),
            up_to: true,
            kept_destination: Some(Zone::Hand),
            rest_destination: Some(Zone::Library),
            rest_remainder: crate::types::ability::DigRestRemainder::Route,
            rest_split_top_count: None,
            rest_order: DigRestOrder::Preserve,
            source_id: Some(ObjectId(100)),
            enter_tapped: false,
            enters_attacking: false,
            enter_with_counters: vec![],
            second_keep: None,
            prior_kept: vec![],
            constraint: None,
            explore_completion: None,
            entry_withheld: None,
        };
        let mut gain_life = ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 3 },
                player: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        gain_life.kind = AbilityKind::Spell;
        gain_life.condition = Some(AbilityCondition::Not {
            condition: Box::new(AbilityCondition::effect_performed()),
        });
        state.park_ability_continuation(PendingContinuation::new(Box::new(gain_life), &state));

        let mut events = Vec::new();
        let outcome = handle_resolution_choice(
            &mut state,
            waiting,
            GameAction::SelectCards { cards: vec![first] },
            &mut events,
        )
        .expect("DigChoice resolution must succeed");

        assert!(matches!(outcome, ResolutionChoiceOutcome::WaitingFor(_)));
        assert_eq!(
            state.players[0].life, 20,
            "keeping a card must make Not(IfYouDo) false"
        );
    }

    /// CR 107.3a + CR 601.2b: Dig's filter evaluation must flow through
    /// `FilterContext::from_ability`, so dynamic thresholds (e.g. `CmcLE { X }`)
    /// resolve against the caster's announced `chosen_x`. Bucket-B regression test
    /// for the filter-context migration — ensures Dig doesn't lose X resolution.
    #[test]
    fn dig_filter_resolves_x_against_chosen_x() {
        use crate::types::ability::{FilterProp, QuantityExpr, QuantityRef, TypedFilter};
        use crate::types::card_type::CoreType;
        use crate::types::mana::ManaCost;
        let mut state = GameState::new_two_player(42);
        // Build three creatures of different CMCs in the library.
        for (i, cmc) in [(1u64, 1u32), (2, 3), (3, 6)].into_iter() {
            let id = create_object(
                &mut state,
                CardId(i),
                PlayerId(0),
                format!("CMC {}", cmc),
                Zone::Library,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.mana_cost = ManaCost::generic(cmc);
        }

        let filter =
            TargetFilter::Typed(TypedFilter::creature().properties(vec![FilterProp::Cmc {
                comparator: crate::types::ability::Comparator::LE,
                value: QuantityExpr::Ref {
                    qty: QuantityRef::Variable {
                        name: "X".to_string(),
                    },
                },
            }]));
        let mut ability = ResolvedAbility::new(
            Effect::Dig {
                player: TargetFilter::Controller,
                count: QuantityExpr::Fixed { value: 3 },
                destination: None,
                keep_count: Some(1),
                keep_count_expr: None,
                up_to: false,
                filter,
                rest_destination: None,
                rest_remainder: crate::types::ability::DigRestRemainder::Route,
                rest_split_top_count: None,
                rest_order: DigRestOrder::Preserve,
                reveal: false,
                enter_tapped: false,
                enters_attacking: false,
                source: DigSource::Library,
                enter_with_counters: vec![],
                second_keep: None,
                constraint: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.chosen_x = Some(3);

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::DigChoice {
                selectable_cards, ..
            } => {
                // Selectable set should be exactly the CMC-1 and CMC-3 creatures.
                assert_eq!(selectable_cards.len(), 2);
            }
            other => panic!("Expected DigChoice, got {:?}", other),
        }
    }

    /// CR 608.2c + CR 701.20e: an unbounded ("put ALL", `keep_count == u32::MAX`,
    /// `up_to == false`) Dig with a concrete kept `destination` is deterministic —
    /// every filter-matching looked-at card is kept with NO `DigChoice` prompt
    /// (issue #2896). Here "put all creature cards from among the top three into
    /// your hand" must move exactly the two creatures to hand and bottom the
    /// non-matching card, surfacing no choice.
    #[test]
    fn dig_unbounded_exact_count_resolves_all_matching_no_choice() {
        use crate::types::card_type::CoreType;

        let mut state = GameState::new_two_player(42);
        let creature_a = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Creature A".to_string(),
            Zone::Library,
        );
        let creature_b = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Creature B".to_string(),
            Zone::Library,
        );
        let instant = create_object(
            &mut state,
            CardId(3),
            PlayerId(0),
            "Instant".to_string(),
            Zone::Library,
        );
        for id in [creature_a, creature_b] {
            state
                .objects
                .get_mut(&id)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Creature);
        }

        let ability = ResolvedAbility::new(
            Effect::Dig {
                player: TargetFilter::Controller,
                count: QuantityExpr::Fixed { value: 3 },
                destination: Some(Zone::Hand),
                keep_count: Some(u32::MAX),
                keep_count_expr: None,
                up_to: false,
                filter: TargetFilter::Typed(TypedFilter::creature()),
                rest_destination: Some(Zone::Library),
                rest_remainder: crate::types::ability::DigRestRemainder::Route,
                rest_split_top_count: None,
                rest_order: DigRestOrder::Preserve,
                reveal: false,
                enter_tapped: false,
                enters_attacking: false,
                source: DigSource::Library,
                enter_with_counters: vec![],
                second_keep: None,
                constraint: None,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert!(
            !matches!(state.waiting_for, WaitingFor::DigChoice { .. }),
            "a mass 'put all' Dig must not surface a DigChoice, got {:?}",
            state.waiting_for
        );
        // Both creatures kept to hand; the non-matching instant bottomed.
        for id in [creature_a, creature_b] {
            assert!(
                state.players[0].hand.contains(&id),
                "every matching creature must reach the hand"
            );
        }
        assert_eq!(
            state.objects[&instant].zone,
            Zone::Library,
            "the non-matching card must go to the library, not the graveyard"
        );
    }

    /// Runtime regression test for issue #4273 (Birthing Ritual). The parser
    /// now assembles: look-only Dig → Sacrifice → `from_prior_look` choice Dig.
    /// The choice Dig reads `state.private_look_ids` and evaluates the CMC
    /// filter AFTER the sacrifice snapshot is available in
    /// `effect_context_object`.
    ///
    /// CR 202.3 + CR 608.2c: the "where X is 1 plus the sacrificed creature's
    /// mana value" bound resolves against the sacrificed creature snapshot held
    /// in `ResolvedAbility.effect_context_object`. CR 701.20e: the look-only
    /// step populates `private_look_ids`; the PriorLook step reads it and
    /// presents WaitingFor::DigChoice with selectable_cards correctly filtered.
    #[test]
    fn birthing_ritual_runtime_dig_filter_respects_sacrificed_creature_mana_value() {
        use crate::parser::oracle_effect::parse_effect_chain;
        use crate::types::ability::{AbilityKind, CostPaidObjectSnapshot};
        use crate::types::card_type::CoreType;
        use crate::types::mana::ManaCost;

        // Parse the Birthing Ritual effect text and extract the from_prior_look
        // choice Dig — it is wired as Sacrifice.sub_ability in the new chain.
        let def = parse_effect_chain(
            "look at the top seven cards of your library. Then you may sacrifice a creature. \
             If you do, you may put a creature card with mana value X or less from among those \
             cards onto the battlefield, where X is 1 plus the sacrificed creature's mana value. \
             Put the rest on the bottom of your library in a random order.",
            AbilityKind::Spell,
        );
        // Chain: def(Dig, look-only) → sub(Sacrifice) → sub(Dig, PriorLook)
        let sac_def = def
            .sub_ability
            .as_deref()
            .expect("Dig must have Sacrifice as sub_ability");
        let choice_def = sac_def
            .sub_ability
            .as_deref()
            .expect("Sacrifice must have PriorLook Dig as sub_ability");
        assert!(
            matches!(
                &*choice_def.effect,
                Effect::Dig {
                    source: DigSource::PriorLook,
                    ..
                }
            ),
            "Sacrifice.sub_ability must be a PriorLook Dig, got {:?}",
            choice_def.effect
        );

        let mut state = GameState::new_two_player(42);

        // The creature being sacrificed lives on the battlefield with mana
        // value 3 — the bound becomes mana value ≤ 3 + 1 = 4.
        let sacrificed = create_object(
            &mut state,
            CardId(900),
            PlayerId(0),
            "Sacrificed Creature".into(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&sacrificed).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.mana_cost = ManaCost::generic(3);
        }
        // CR 608.2h: this fixture exercises the LKI-only
        // `ObjectScope::CostPaidObject` reader, which reads `snapshot.lki` and
        // never validates currentness — so the literal `incarnation: 0` here is
        // legacy/LKI compatibility coverage, not a live-reference binding. A
        // live-object consumer would instead capture through
        // `CostPaidObjectSnapshot::capture`.
        let sac_snapshot = CostPaidObjectSnapshot {
            resolution_read_zone: None,
            cost_origin: Default::default(),
            object_id: sacrificed,
            lki: state
                .objects
                .get(&sacrificed)
                .unwrap()
                .snapshot_for_mana_spent(),
            incarnation: 0,
        };

        // The looked-at set (normally populated by the look-only Dig): a
        // mana-value-4 creature (selectable, 4 ≤ 4) and a mana-value-5
        // creature (NOT selectable, 5 > 4). Place them in Library so
        // DigChoice's `library_owner` resolution still finds the player.
        let mv4 = create_object(
            &mut state,
            CardId(901),
            PlayerId(0),
            "MV4 Creature".into(),
            Zone::Library,
        );
        let mv5 = create_object(
            &mut state,
            CardId(902),
            PlayerId(0),
            "MV5 Creature".into(),
            Zone::Library,
        );
        for (id, cmc) in [(mv4, 4u64), (mv5, 5)] {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.mana_cost = ManaCost::generic(cmc as u32);
        }

        // Simulate what the look-only Dig would have stored.
        state.private_look_ids = vec![mv4, mv5];
        state.private_look_player = Some(PlayerId(0));

        // Build ResolvedAbility from the PriorLook choice Dig, carrying
        // the sacrifice snapshot the runtime reads for the CMC bound.
        let mut ability = ResolvedAbility::new(
            (*choice_def.effect).clone(),
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        ability.effect_context_object = Some(sac_snapshot);

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::DigChoice {
                selectable_cards,
                cards,
                kept_destination,
                ..
            } => {
                assert_eq!(
                    cards.len(),
                    2,
                    "both looked-at creatures appear in the DigChoice (CR 701.20e)"
                );
                assert_eq!(
                    selectable_cards,
                    &vec![mv4],
                    "only the mana-value-4 creature is ≤ (sacrificed MV 3 + 1)"
                );
                assert!(
                    !selectable_cards.contains(&mv5),
                    "the mana-value-5 creature exceeds the bound and is not selectable"
                );
                assert_eq!(
                    *kept_destination,
                    Some(Zone::Battlefield),
                    "the chosen creature is put onto the battlefield"
                );
            }
            other => panic!("Expected DigChoice, got {:?}", other),
        }
    }

    /// CR 608.2c + CR 701.20e: decline branch — when the player declines the
    /// optional sacrifice (Birthing Ritual), ALL looked-at cards must go to the
    /// bottom of the library via the `PriorLook` Dig with `keep_count=0`
    /// wired as the choice Dig's `else_ability`. No WaitingFor::DigChoice is
    /// surfaced.
    #[test]
    fn birthing_ritual_decline_sacrifice_puts_all_looked_at_cards_on_bottom() {
        use crate::parser::oracle_effect::parse_effect_chain;
        use crate::types::ability::AbilityKind;

        let def = parse_effect_chain(
            "look at the top seven cards of your library. Then you may sacrifice a creature. \
             If you do, you may put a creature card with mana value X or less from among those \
             cards onto the battlefield, where X is 1 plus the sacrificed creature's mana value. \
             Put the rest on the bottom of your library in a random order.",
            AbilityKind::Spell,
        );
        let sac_def = def.sub_ability.as_deref().unwrap();
        let choice_def = sac_def.sub_ability.as_deref().unwrap();
        // The decline branch is the choice Dig's else_ability.
        let decline_def = choice_def
            .else_ability
            .as_deref()
            .expect("choice Dig must have else_ability (decline: all on bottom)");
        assert!(
            matches!(
                &*decline_def.effect,
                Effect::Dig {
                    source: DigSource::PriorLook,
                    keep_count: Some(0),
                    ..
                }
            ),
            "else_ability must be a PriorLook Dig with keep_count=0, got {:?}",
            decline_def.effect
        );

        let mut state = GameState::new_two_player(42);

        // Place two "looked at" cards at the library top and pre-populate
        // private_look_ids so the decline-branch Dig sees them.
        let card_a = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "CardA".into(),
            Zone::Library,
        );
        let card_b = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "CardB".into(),
            Zone::Library,
        );
        state.private_look_ids = vec![card_a, card_b];
        state.private_look_player = Some(PlayerId(0));

        let ability = ResolvedAbility::new(
            (*decline_def.effect).clone(),
            vec![],
            ObjectId(100),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // No interactive choice must be surfaced.
        assert!(
            !matches!(state.waiting_for, WaitingFor::DigChoice { .. }),
            "decline branch must not surface a DigChoice"
        );
        // Both cards must be at the library bottom (last positions).
        let lib = &state.players[0].library;
        assert!(
            lib.last() == Some(&card_a) || lib.last() == Some(&card_b),
            "declined looked-at cards must be at library bottom, got {lib:?}"
        );
        // private_look_ids is cleared after the decline branch.
        assert!(
            state.private_look_ids.is_empty(),
            "private_look_ids must be cleared after decline-branch routing"
        );
    }

    /// CR 201.2 + CR 201.2a: `FilterProp::NameMatchesAnyPermanent` must restrict
    /// the Dig's selectable set to library cards whose printed name equals the
    /// name of some permanent on the battlefield. Controllers of the on-board
    /// permanents don't matter when `controller = None` — any permanent
    /// anywhere on the battlefield counts. This is the Mitotic Manipulation
    /// primitive: `filter = NameMatchesAnyPermanent { controller: None }`.
    #[test]
    fn dig_with_name_matches_any_permanent_filter() {
        use crate::types::ability::{ControllerRef, FilterProp, QuantityExpr, TypedFilter};
        let mut state = GameState::new_two_player(42);
        // Library has three cards: "Forest", "Goblin", "Island".
        for (i, name) in ["Forest", "Goblin", "Island"].iter().enumerate() {
            create_object(
                &mut state,
                CardId(i as u64 + 1),
                PlayerId(0),
                (*name).into(),
                Zone::Library,
            );
        }
        // Opponent controls a "Forest" permanent on the battlefield; controller
        // doesn't matter when controller=None.
        create_object(
            &mut state,
            CardId(100),
            PlayerId(1),
            "Forest".into(),
            Zone::Battlefield,
        );

        let filter = TargetFilter::Typed(TypedFilter::default().properties(vec![
            FilterProp::NameMatchesAnyPermanent { controller: None },
        ]));
        let ability = ResolvedAbility::new(
            Effect::Dig {
                player: TargetFilter::Controller,
                count: QuantityExpr::Fixed { value: 3 },
                destination: Some(Zone::Battlefield),
                keep_count: Some(1),
                keep_count_expr: None,
                up_to: true,
                filter: filter.clone(),
                rest_destination: Some(Zone::Library),
                rest_remainder: crate::types::ability::DigRestRemainder::Route,
                rest_split_top_count: None,
                rest_order: DigRestOrder::Preserve,
                reveal: false,
                enter_tapped: false,
                enters_attacking: false,
                source: DigSource::Library,
                enter_with_counters: vec![],
                second_keep: None,
                constraint: None,
            },
            vec![],
            ObjectId(200),
            PlayerId(0),
        );

        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::DigChoice {
                selectable_cards,
                cards,
                kept_destination,
                rest_destination,
                ..
            } => {
                assert_eq!(cards.len(), 3, "all 3 library cards are revealed");
                assert_eq!(
                    selectable_cards.len(),
                    1,
                    "only Forest matches an on-battlefield permanent"
                );
                let forest_obj = state
                    .objects
                    .get(&selectable_cards[0])
                    .expect("selectable object exists");
                assert_eq!(forest_obj.name, "Forest");
                assert_eq!(*kept_destination, Some(Zone::Battlefield));
                assert_eq!(*rest_destination, Some(Zone::Library));
            }
            other => panic!("Expected DigChoice, got {:?}", other),
        }

        // Verify the controller-scoped variant: with controller=You, the filter
        // only matches permanents controlled by the ability's controller. The
        // on-board "Forest" is controlled by PlayerId(1), so no library card
        // should match.
        let filter_you = TargetFilter::Typed(TypedFilter::default().properties(vec![
            FilterProp::NameMatchesAnyPermanent {
                controller: Some(ControllerRef::You),
            },
        ]));
        let ability_you = ResolvedAbility::new(
            Effect::Dig {
                player: TargetFilter::Controller,
                count: QuantityExpr::Fixed { value: 3 },
                destination: Some(Zone::Battlefield),
                keep_count: Some(1),
                keep_count_expr: None,
                up_to: true,
                filter: filter_you,
                rest_destination: Some(Zone::Library),
                rest_remainder: crate::types::ability::DigRestRemainder::Route,
                rest_split_top_count: None,
                rest_order: DigRestOrder::Preserve,
                reveal: false,
                enter_tapped: false,
                enters_attacking: false,
                source: DigSource::Library,
                enter_with_counters: vec![],
                second_keep: None,
                constraint: None,
            },
            vec![],
            ObjectId(201),
            PlayerId(0),
        );
        let mut events2 = Vec::new();
        resolve(&mut state, &ability_you, &mut events2).unwrap();
        match &state.waiting_for {
            WaitingFor::DigChoice {
                selectable_cards, ..
            } => {
                assert_eq!(
                    selectable_cards.len(),
                    0,
                    "no library card shares a name with a permanent you control"
                );
            }
            other => panic!("Expected DigChoice, got {:?}", other),
        }
    }

    /// CR 608.2c + CR 701.20e: Dig with `destination = Some(Battlefield)` and
    /// `rest_destination = Some(Library)` must route the chosen card to the
    /// battlefield (ETB triggers fire) and the unchosen cards to the bottom of
    /// the owner's library. This is the Mitotic Manipulation primitive at
    /// resolution time — no sub_ability chain required.
    #[test]
    fn dig_resolves_kept_to_battlefield_and_rest_to_library_bottom() {
        use crate::game::engine_resolution_choices::{
            handle_resolution_choice, ResolutionChoiceOutcome,
        };
        use crate::types::actions::GameAction;
        let mut state = GameState::new_two_player(42);
        for i in 0..5 {
            create_object(
                &mut state,
                CardId(i + 1),
                PlayerId(0),
                format!("Card {}", i),
                Zone::Library,
            );
        }
        let cards_on_top: Vec<_> = state.players[0]
            .library
            .iter()
            .take(5)
            .copied()
            .collect::<Vec<_>>();
        let kept = vec![cards_on_top[2]]; // pick the middle card
        let rest_ids: Vec<_> = cards_on_top
            .iter()
            .filter(|id| !kept.contains(id))
            .copied()
            .collect();

        let waiting = WaitingFor::DigChoice {
            mode: DigChoiceMode::Select,
            player: PlayerId(0),
            library_owner: PlayerId(0),
            selectable_cards: cards_on_top.clone(),
            cards: cards_on_top.clone(),
            keep_count: 1,
            public_keep_count: Some(1),
            up_to: true,
            kept_destination: Some(Zone::Battlefield),
            rest_destination: Some(Zone::Library),
            rest_remainder: crate::types::ability::DigRestRemainder::Route,
            rest_split_top_count: None,
            rest_order: DigRestOrder::Preserve,
            source_id: Some(ObjectId(100)),
            enter_tapped: false,
            enters_attacking: false,
            enter_with_counters: vec![],
            second_keep: None,
            prior_kept: vec![],
            constraint: None,
            explore_completion: None,
            entry_withheld: None,
        };
        let action = GameAction::SelectCards {
            cards: kept.clone(),
        };
        let mut events = Vec::new();
        let outcome =
            handle_resolution_choice(&mut state, waiting, action, &mut events).expect("ok");
        assert!(matches!(outcome, ResolutionChoiceOutcome::WaitingFor(_)));

        // Kept card is on the battlefield.
        let kept_obj = state.objects.get(&kept[0]).expect("kept object exists");
        assert_eq!(kept_obj.zone, Zone::Battlefield);
        // Rest of the cards are at the bottom of PlayerId(0)'s library.
        let library = &state.players[0].library;
        let bottom: Vec<_> = library
            .iter()
            .rev()
            .take(rest_ids.len())
            .rev()
            .copied()
            .collect();
        for id in &rest_ids {
            assert!(
                bottom.contains(id),
                "card {:?} must be at library bottom",
                id
            );
            let obj = state.objects.get(id).expect("rest object exists");
            assert_eq!(obj.zone, Zone::Library);
        }
    }

    /// Issue #2896 (Muxus, Goblin Grandee). CR 608.2c + CR 701.20a/701.20e: a
    /// mass "put ALL <filter> from among them onto the battlefield and the rest
    /// on the bottom of your library in a random order" Dig is a *deterministic*
    /// instruction — there is no "choose" step. The resolver must put every
    /// filter-matching looked-at card onto the battlefield with NO `DigChoice`
    /// prompt, and bottom the non-matching cards (NOT graveyard).
    ///
    /// Pre-fix this surfaced a `WaitingFor::DigChoice` (forcing a player/AI
    /// selection — the reported "made to choose one Goblin" bug) and routed the
    /// rest pile to the graveyard because the parser left `rest_destination =
    /// None`. This test drives the real parser-produced AST through the real
    /// resolver, so it discriminates both defects at once.
    #[test]
    fn muxus_mass_put_all_resolves_deterministically_no_choice() {
        use crate::parser::oracle_effect::parse_effect_chain;
        use crate::types::ability::AbilityKind;
        use crate::types::card_type::CoreType;
        use crate::types::mana::ManaCost;

        // Parse Muxus's ETB effect text (the portion after the trigger prefix).
        let def = parse_effect_chain(
            "reveal the top six cards of your library. Put all Goblin creature cards \
             with mana value 5 or less from among them onto the battlefield and the rest \
             on the bottom of your library in a random order.",
            AbilityKind::Spell,
        );

        // The parser must yield a mass-put Dig: all matching Goblins to the
        // battlefield, rest to the bottom of the library.
        match &*def.effect {
            Effect::Dig {
                keep_count,
                up_to,
                destination,
                rest_destination,
                rest_order,
                ..
            } => {
                assert_eq!(
                    *keep_count,
                    Some(u32::MAX),
                    "'put all' must lower to the unbounded keep sentinel"
                );
                assert!(!*up_to, "'put all' is not an up-to choice");
                assert_eq!(*destination, Some(Zone::Battlefield));
                assert_eq!(
                    *rest_destination,
                    Some(Zone::Library),
                    "the in-clause 'and the rest on the bottom' rider must set rest=Library, \
                     not fall through to the graveyard default"
                );
                assert_eq!(
                    *rest_order,
                    DigRestOrder::Random,
                    "Muxus's exact random-order rider must reach the mass Dig resolver"
                );
            }
            other => panic!("expected a Dig effect, got {other:?}"),
        }

        let mut state = GameState::new_two_player(42);

        // Library top six: two Goblin creatures with mana value <= 5 (matching)
        // and four non-matching cards.
        let goblin_a = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Goblin A".into(),
            Zone::Library,
        );
        let goblin_b = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Goblin B".into(),
            Zone::Library,
        );
        for id in [goblin_a, goblin_b] {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.card_types.subtypes.push("Goblin".to_string());
            obj.mana_cost = ManaCost::generic(3);
        }
        let rest: Vec<_> = (0..4)
            .map(|i| {
                create_object(
                    &mut state,
                    CardId(10 + i),
                    PlayerId(0),
                    format!("Rest {i}"),
                    Zone::Library,
                )
            })
            .collect();

        let ability =
            ResolvedAbility::new((*def.effect).clone(), vec![], ObjectId(100), PlayerId(0));
        let mut expected_rest = rest.clone();
        let mut expected_rng = state.rng.clone();
        expected_rest.shuffle(expected_rng.draw(crate::types::game_state::RandomDraw::Placement));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        // The discriminating assertion: NO player choice is surfaced.
        assert!(
            !matches!(state.waiting_for, WaitingFor::DigChoice { .. }),
            "a mass 'put all' Dig must not surface a DigChoice prompt, got {:?}",
            state.waiting_for
        );

        // Both Goblins are on the battlefield.
        for id in [goblin_a, goblin_b] {
            assert_eq!(
                state.objects[&id].zone,
                Zone::Battlefield,
                "every matching Goblin must enter the battlefield with no choice"
            );
        }

        // Every non-matching card is on the bottom of the library — NOT the graveyard.
        let library: Vec<_> = state.players[0].library.iter().copied().collect();
        for id in &rest {
            assert_eq!(
                state.objects[id].zone,
                Zone::Library,
                "a non-matching revealed card must go to the library, not the graveyard"
            );
            assert!(
                library.contains(id),
                "non-matching card {id:?} must remain in the library"
            );
        }
        assert_eq!(
            library, expected_rest,
            "Muxus's random-order rest pile must use the seeded shuffle before bottom placement"
        );
        assert_eq!(
            state.rng.get_word_pos(),
            expected_rng.get_word_pos(),
            "the deterministic mass path must consume exactly its rest-pile shuffle"
        );
        let bottom: Vec<_> = library
            .iter()
            .rev()
            .take(rest.len())
            .rev()
            .copied()
            .collect();
        for id in &rest {
            assert!(
                bottom.contains(id),
                "non-matching card {id:?} must be at the bottom of the library"
            );
        }
    }

    /// Issue #738 (Consult the Star Charts): "Look at the top X cards of your
    /// library, where X is the number of lands you control. Put one of those
    /// cards into your hand. If this spell was kicked, put two of those cards
    /// into your hand instead. Put the rest on the bottom of your library in
    /// a random order." Parses the real Oracle text through the live parser
    /// (`parse_effect_chain` — same entry point `birthing_ritual_runtime_dig_
    /// filter_respects_sacrificed_creature_mana_value` uses) so the test tracks
    /// the actual parser output rather than a hand-authored AST, and asserts
    /// the shape: a top-level `Dig` (kicked, keep_count 2) gated by
    /// `AbilityCondition::AdditionalCostPaidInstead`, with an `else_ability`
    /// carrying the unkicked `Dig` (keep_count 1) — see `resolve_ability_
    /// chain`'s top-level-condition + `else_ability` fallback (CR 608.2c).
    fn consult_the_star_charts_ability(
        controller: crate::types::player::PlayerId,
        source: ObjectId,
        kicked: bool,
    ) -> ResolvedAbility {
        let def = parse_effect_chain(
            "Look at the top X cards of your library, where X is the number of lands you \
             control. Put one of those cards into your hand. If this spell was kicked, put \
             two of those cards into your hand instead. Put the rest on the bottom of your \
             library in a random order.",
            AbilityKind::Spell,
        );
        assert!(
            matches!(
                &*def.effect,
                Effect::Dig {
                    keep_count: Some(2),
                    ..
                }
            ),
            "parser must assemble the kicked Dig (keep_count 2) as the root effect, got {:?}",
            def.effect
        );
        assert_eq!(
            def.condition,
            Some(AbilityCondition::AdditionalCostPaidInstead),
            "the root Dig must be gated on AdditionalCostPaidInstead"
        );
        match def.else_ability.as_deref() {
            Some(else_def) => assert!(
                matches!(
                    &*else_def.effect,
                    Effect::Dig {
                        keep_count: Some(1),
                        ..
                    }
                ),
                "else_ability must carry the unkicked Dig (keep_count 1), got {:?}",
                else_def.effect
            ),
            None => panic!("parser must produce an else_ability for the unkicked branch"),
        }

        let mut ability = ResolvedAbility::new((*def.effect).clone(), vec![], source, controller);
        ability.condition = def.condition.clone();
        ability.else_ability = def.else_ability.as_deref().map(|e| {
            Box::new(ResolvedAbility::new(
                (*e.effect).clone(),
                vec![],
                source,
                controller,
            ))
        });
        ability.context = SpellContext {
            additional_cost_paid: kicked,
            ..Default::default()
        };
        ability
    }

    fn run_consult_the_star_charts(kicked: bool) -> (GameState, usize) {
        let mut state = GameState::new_two_player(42);
        let source = ObjectId(100);
        let controller = PlayerId(0);

        for i in 0..3 {
            let land = create_object(
                &mut state,
                CardId(i + 1),
                controller,
                format!("Land {i}"),
                Zone::Battlefield,
            );
            state
                .objects
                .get_mut(&land)
                .unwrap()
                .card_types
                .core_types
                .push(CoreType::Land);
        }
        for i in 0..5 {
            create_object(
                &mut state,
                CardId(i + 10),
                controller,
                format!("Library Card {i}"),
                Zone::Library,
            );
        }

        let ability = consult_the_star_charts_ability(controller, source, kicked);
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0)
            .expect("Consult the Star Charts resolution must succeed");

        let (selectable_cards, keep_count) = match &state.waiting_for {
            WaitingFor::DigChoice {
                selectable_cards,
                keep_count,
                ..
            } => (selectable_cards.clone(), *keep_count),
            other => panic!("expected DigChoice, got {other:?}"),
        };
        let chosen: Vec<_> = selectable_cards.into_iter().take(keep_count).collect();
        let waiting = state.waiting_for.clone();
        let outcome = handle_resolution_choice(
            &mut state,
            waiting,
            GameAction::SelectCards { cards: chosen },
            &mut events,
        )
        .expect("DigChoice resolution must succeed");
        assert!(matches!(outcome, ResolutionChoiceOutcome::WaitingFor(_)));

        (state, keep_count)
    }

    #[test]
    fn consult_the_star_charts_unkicked_puts_one_card_in_hand() {
        let (state, keep_count) = run_consult_the_star_charts(false);
        assert_eq!(keep_count, 1, "unkicked must keep exactly 1 card");
        assert_eq!(
            state.players[0].hand.len(),
            1,
            "unkicked Consult the Star Charts must put exactly 1 card into hand"
        );
    }

    #[test]
    fn consult_the_star_charts_kicked_puts_two_cards_in_hand() {
        let (state, keep_count) = run_consult_the_star_charts(true);
        assert_eq!(keep_count, 2, "kicked must keep exactly 2 cards");
        assert_eq!(
            state.players[0].hand.len(),
            2,
            "kicked Consult the Star Charts must put exactly 2 cards into hand"
        );
    }

    /// Issue #1365 (Thassa's Oracle reanimated via Dread Return with an empty
    /// library — Hermit Druid milled the whole deck first). CR 609.3: a Dig
    /// against an empty library looks at zero cards. The chained "put up to
    /// one of them on top … the rest on the bottom" instruction has nothing to
    /// place, but the trailing `WinTheGame` gate (devotion >= library size)
    /// must still evaluate against the UNDISTURBED game state — Thassa's
    /// Oracle must still be on the battlefield and the library must still be
    /// empty when the condition is checked.
    ///
    /// The current parser folds placement into `Dig`. The historical chain
    /// used a separate `PutAtLibraryPosition` link. Its `ParentTarget` resolution
    /// fell back to "self" (no prior Dig selection, empty `ability.targets`),
    /// moving Thassa's Oracle itself from the battlefield onto its own
    /// library — corrupting devotion (no longer on the battlefield) and the
    /// library count (now 1, not 0) before `WinTheGame`'s condition evaluated.
    #[test]
    fn thassas_oracle_dread_return_empty_library_still_wins() {
        let def = parse_effect_chain(
            "Look at the top X cards of your library, where X is your devotion to blue. \
             Put up to one of them on top of your library and the rest on the bottom of \
             your library in a random order. If X is greater than or equal to the number \
             of cards in your library, you win the game.",
            AbilityKind::Spell,
        );

        let mut state = GameState::new_two_player(42);
        assert!(state.players[0].library.is_empty(), "library milled to 0");

        // Thassa's Oracle reanimated onto the battlefield (e.g. via Dread
        // Return) — its own {1}{U} cost contributes 1 to devotion to blue.
        let oracle = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Thassa's Oracle".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&oracle).unwrap().mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 1,
        };

        let ability =
            crate::game::ability_utils::build_resolved_from_def(&def, oracle, PlayerId(0));
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0)
            .expect("Thassa's Oracle ETB chain must resolve");

        assert_eq!(
            state.objects[&oracle].zone,
            Zone::Battlefield,
            "Thassa's Oracle itself must NOT be moved into the library — there was \
             nothing looked at to place"
        );
        assert!(
            state.eliminated_players.contains(&PlayerId(1)),
            "devotion (1) >= library size (0) must win the game (CR 104.2b)"
        );
    }

    fn select(state: &mut GameState, cards: Vec<ObjectId>) -> Result<(), EngineError> {
        apply_as_current(state, GameAction::SelectCards { cards }).map(|_| ())
    }

    fn assert_priority(state: &GameState) {
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
            "the dig must complete and return priority, got {:?}",
            state.waiting_for
        );
    }

    /// CR 701.20e + CR 608.2d + CR 202.3: a dig keep with a total mana value
    /// budget raises its prompt carrying the budget, and a set within the
    /// budget is kept: those cards enter the battlefield and the rest go to the
    /// library bottom beneath the cards that were never looked at.
    #[test]
    fn budgeted_dig_prompt_carries_the_budget_and_keeps_a_conforming_set() {
        let BudgetPile {
            mut state,
            source,
            mv1,
            mv3,
            mv2,
            mv5,
            mv0,
            fillers,
        } = BudgetPile::new();
        resolve_dig(&mut state, source, budget_dig(Some(budget_le_4())));

        match &state.waiting_for {
            WaitingFor::DigChoice {
                keep_count,
                up_to,
                selectable_cards,
                constraint,
                ..
            } => {
                assert_eq!(*keep_count, 5);
                assert!(*up_to);
                assert_eq!(selectable_cards.len(), 5);
                assert_eq!(*constraint, Some(budget_le_4()));
            }
            other => panic!("expected the budgeted DigChoice, got {other:?}"),
        }

        let next_set = state.next_tracked_set_id;
        select(&mut state, vec![mv1, mv3]).expect("1 + 3 is within the budget of 4");
        for id in [mv1, mv3] {
            assert_eq!(state.objects[&id].zone, Zone::Battlefield);
            assert_eq!(state.objects[&id].controller, P0);
        }
        let library = &state.players[0].library;
        assert_eq!(library.len(), 6);
        assert_eq!(library.iter().take(3).copied().collect::<Vec<_>>(), fillers);
        let mut bottom: Vec<_> = library.iter().skip(3).copied().collect();
        bottom.sort();
        let mut rest = vec![mv2, mv5, mv0];
        rest.sort();
        assert_eq!(bottom, rest, "the rest go beneath the unlooked-at cards");
        assert_eq!(
            state.tracked_object_sets.get(&TrackedSetId(next_set)),
            Some(&vec![mv1, mv3]),
            "the kept set is still published"
        );
        assert_priority(&state);
    }

    /// CR 608.2d + CR 202.3: a set over the budget is refused before any card
    /// moves, whether it is several cards or one card over the budget alone.
    #[test]
    fn budgeted_dig_refuses_an_over_budget_set_before_any_card_moves() {
        let BudgetPile {
            mut state,
            source,
            mv3,
            mv2,
            mv5,
            mv0,
            ..
        } = BudgetPile::new();
        resolve_dig(&mut state, source, budget_dig(Some(budget_le_4())));
        let prompt = state.waiting_for.clone();
        let library = state.players[0].library.clone();
        let battlefield = state.battlefield.clone();

        for over in [vec![mv3, mv2], vec![mv5]] {
            let err = select(&mut state, over.clone()).expect_err("over the budget of 4");
            assert!(
                matches!(err, EngineError::InvalidAction(_)),
                "{over:?}: {err:?}"
            );
            assert_eq!(state.waiting_for, prompt, "the prompt stays open");
            assert_eq!(
                state.players[0].library, library,
                "no card left the library"
            );
            assert_eq!(state.battlefield, battlefield, "nothing entered");
        }

        // Reach-guard: the same prompt accepts a set within the budget.
        select(&mut state, vec![mv3, mv0]).expect("3 + 0 is within the budget");
        assert_eq!(state.objects[&mv3].zone, Zone::Battlefield);
        assert_priority(&state);
    }

    /// Sibling of the refusal: without a budget the same set is accepted, so
    /// the refusal comes from the budget and not from the count or filter gates.
    #[test]
    fn unbudgeted_dig_accepts_the_set_a_budget_refuses() {
        let BudgetPile {
            mut state,
            source,
            mv3,
            mv2,
            ..
        } = BudgetPile::new();
        resolve_dig(&mut state, source, budget_dig(None));
        assert!(matches!(
            state.waiting_for,
            WaitingFor::DigChoice {
                constraint: None,
                ..
            }
        ));
        select(&mut state, vec![mv3, mv2]).expect("no budget, any number");
        assert_eq!(state.objects[&mv3].zone, Zone::Battlefield);
        assert_eq!(state.objects[&mv2].zone, Zone::Battlefield);
        assert_priority(&state);
    }

    /// CR 107.1c + CR 608.2d: "any number" includes zero, and the empty set's
    /// total of 0 is within any budget; every looked-at card goes to the bottom.
    #[test]
    fn budgeted_dig_accepts_the_empty_keep() {
        let pile = BudgetPile::new();
        let mut looked = pile.looked();
        looked.sort();
        let BudgetPile {
            mut state,
            source,
            fillers,
            ..
        } = pile;
        resolve_dig(&mut state, source, budget_dig(Some(budget_le_4())));
        let next_set = state.next_tracked_set_id;

        select(&mut state, vec![]).expect("the empty keep is legal");
        let library = &state.players[0].library;
        assert_eq!(library.len(), 8);
        assert_eq!(library.iter().take(3).copied().collect::<Vec<_>>(), fillers);
        let mut bottom: Vec<_> = library.iter().skip(3).copied().collect();
        bottom.sort();
        assert_eq!(bottom, looked);
        assert_eq!(
            state.tracked_object_sets.get(&TrackedSetId(next_set)),
            Some(&vec![])
        );
        assert_priority(&state);
    }

    /// CR 202.3e: X is 0 for a card in the library, so a `{X}{G}` card counts
    /// 1 toward the budget (Michelangelo's Technique ruling).
    #[test]
    fn budgeted_dig_counts_x_as_zero_in_the_library() {
        let (mut state, source) = main_phase_state();
        let mv3 = library_card(&mut state, ManaCost::generic(3), CoreType::Artifact);
        let xg = library_card(
            &mut state,
            ManaCost::Cost {
                shards: vec![ManaCostShard::X, ManaCostShard::Green],
                generic: 0,
            },
            CoreType::Creature,
        );
        let mv2 = library_card(&mut state, ManaCost::generic(2), CoreType::Artifact);
        assert_eq!(state.objects[&xg].effective_mana_value(), 1);
        resolve_dig(&mut state, source, budget_dig(Some(budget_le_4())));

        assert!(
            select(&mut state, vec![mv3, mv2]).is_err(),
            "3 + 2 breaks the budget, so the boundary bites"
        );
        select(&mut state, vec![mv3, xg]).expect("3 + 1 (X is 0) is within the budget");
        assert_eq!(state.objects[&xg].zone, Zone::Battlefield);
        assert_priority(&state);
    }

    /// The prior-look path (a look-only dig, then the keep from the looked-at
    /// cards) carries the budget onto its prompt and the handler enforces it.
    #[test]
    fn prior_look_dig_carries_and_enforces_the_budget() {
        let BudgetPile {
            mut state,
            source,
            mv1,
            mv3,
            mv2,
            ..
        } = BudgetPile::new();
        let mut look = budget_dig(None);
        let Effect::Dig {
            destination,
            keep_count,
            rest_destination,
            ..
        } = &mut look
        else {
            unreachable!("budget_dig builds a Dig");
        };
        *destination = None;
        *keep_count = Some(0);
        *rest_destination = None;
        let mut keep = budget_dig(Some(budget_le_4()));
        let Effect::Dig {
            source: dig_source,
            keep_count,
            ..
        } = &mut keep
        else {
            unreachable!("budget_dig builds a Dig");
        };
        *dig_source = DigSource::PriorLook;
        *keep_count = Some(2);
        let chain = ResolvedAbility {
            sub_ability: Some(Box::new(ResolvedAbility::new(keep, vec![], source, P0))),
            ..ResolvedAbility::new(look, vec![], source, P0)
        };
        crate::game::effects::resolve_ability_chain(&mut state, &chain, &mut Vec::new(), 0)
            .expect("the look and then the keep must resolve to the keep prompt");

        assert!(matches!(
            &state.waiting_for,
            WaitingFor::DigChoice { constraint, .. } if *constraint == Some(budget_le_4())
        ));
        assert!(select(&mut state, vec![mv3, mv2]).is_err(), "3 + 2 > 4");
        select(&mut state, vec![mv1, mv3]).expect("1 + 3 is within the budget");
        assert_eq!(state.objects[&mv1].zone, Zone::Battlefield);
        assert_eq!(state.objects[&mv3].zone, Zone::Battlefield);
        assert_priority(&state);
    }

    /// The second keep's prompt has no budget: the first keep's budget does
    /// not leak onto it.
    #[test]
    fn second_keep_prompt_does_not_inherit_the_first_keeps_budget() {
        let BudgetPile {
            mut state,
            source,
            mv1,
            mv5,
            ..
        } = BudgetPile::new();
        let mut effect = budget_dig(Some(budget_le_4()));
        let Effect::Dig { second_keep, .. } = &mut effect else {
            unreachable!("budget_dig builds a Dig");
        };
        *second_keep = Some(DigSecondKeep {
            destination: Some(Zone::Hand),
            keep_count: Some(1),
            up_to: true,
            filter: TargetFilter::Any,
            enter_tapped: false,
            enters_attacking: false,
            enter_with_counters: vec![],
        });
        resolve_dig(&mut state, source, effect);

        assert!(matches!(
            &state.waiting_for,
            WaitingFor::DigChoice { constraint, .. } if *constraint == Some(budget_le_4())
        ));
        select(&mut state, vec![mv1]).expect("1 is within the budget");
        match &state.waiting_for {
            WaitingFor::DigChoice {
                constraint,
                prior_kept,
                ..
            } => {
                assert_eq!(*constraint, None);
                assert_eq!(*prior_kept, vec![mv1]);
            }
            other => panic!("expected the second keep's prompt, got {other:?}"),
        }
        // mv5 alone breaks the first keep's budget.
        select(&mut state, vec![mv5]).expect("the second keep has no budget");
        assert!(state.players[0].hand.contains(&mv5));
        assert_priority(&state);
    }

    /// The new field is omitted from the serialized effect and prompt when
    /// absent (so existing card data stays byte-identical) and round-trips when
    /// present.
    #[test]
    fn dig_constraint_serializes_only_when_present() {
        let absent = serde_json::to_value(budget_dig(None)).unwrap();
        assert!(absent.get("constraint").is_none(), "{absent}");

        let present = budget_dig(Some(budget_le_4()));
        let value = serde_json::to_value(&present).unwrap();
        assert_eq!(
            value["constraint"],
            serde_json::json!({"type": "TotalManaValue", "comparator": "LE", "value": 4})
        );
        assert_eq!(serde_json::from_value::<Effect>(value).unwrap(), present);

        let BudgetPile {
            mut state, source, ..
        } = BudgetPile::new();
        resolve_dig(&mut state, source, budget_dig(Some(budget_le_4())));
        let prompt = state.waiting_for.clone();
        let value = serde_json::to_value(&prompt).unwrap();
        assert_eq!(
            value["data"]["constraint"],
            serde_json::json!({"type": "TotalManaValue", "comparator": "LE", "value": 4})
        );
        assert_eq!(serde_json::from_value::<WaitingFor>(value).unwrap(), prompt);

        let WaitingFor::DigChoice { constraint, .. } = &mut state.waiting_for else {
            unreachable!("resolve_dig raised a DigChoice");
        };
        *constraint = None;
        let value = serde_json::to_value(&state.waiting_for).unwrap();
        assert!(value["data"].get("constraint").is_none(), "{value}");
    }
}
