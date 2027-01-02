use crate::game::object_reads::Reader;
use std::cell::OnceCell;
use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, HashMap, HashSet};

use crate::game::casting;
use crate::game::combat::AttackTarget;
use crate::game::deck_loading::DeckEntry;
use crate::game::effects::deal_damage::DivisionDamage;
use crate::game::effects::prepare;
use crate::game::keywords;
use crate::game::mana_sources;
use crate::game::mulligan;
use crate::game::play_trace::AnswerOptionality;
use crate::types::ability::{
    ChoiceType, ChooseFromZoneConstraint, CoinFlipResult, CounterCostSelection,
    ObjectSelectionCardinality, SharedQuality, SharedQualityRelation, TapCreaturesSelectionMode,
    TargetRef,
};
use crate::types::actions::{
    CastChoice, GameAction, LearnOption, MulliganChoice, OutsideGameSelection,
    ResolutionOptionalPaymentChoice, ResolveAllConsentDecision,
};
use crate::types::card::LayoutKind;
use crate::types::card_type::CoreType;
use crate::types::counter::CounterMatch;
use crate::types::game_state::{
    CastOfferKind, CastPaymentMode, CollectEvidenceResume, CompanionDeclaration, ConvokeMode,
    CostResume, CounterCostChoice, CounterMoveChoice, CounterRemovalBudget, CounterRemovalResponse,
    DamageRow, DistributionScope, GameState, HighBid, MulliganDecisionPhase, PayCostKind,
    PendingMulliganAction, RetargetScope, RetargetSlotAddress, TargetSelectionSlot, WaitingFor,
};
use crate::types::identifiers::ObjectId;
use crate::types::interaction::MAX_INTERACTION_LIST_LEN;
use crate::types::mana::ManaType;
use crate::types::match_config::DeckCardCount;
use crate::types::phase::Phase;
use crate::types::player::PlayerId;
use crate::types::un_actions::SayPhraseReport;
use crate::types::zones::Zone;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TacticalClass {
    Pass,
    Land,
    Spell,
    Ability,
    Attack,
    Block,
    Target,
    Selection,
    Replacement,
    Mana,
    Utility,
}

#[derive(Debug, Clone)]
pub struct ActionMetadata {
    /// Player whose game decision this candidate answers. This remains stable
    /// when `actor` is remapped to a turn/search decision controller.
    pub semantic_owner: Option<PlayerId>,
    pub actor: Option<PlayerId>,
    pub tactical_class: TacticalClass,
}

impl ActionMetadata {
    /// Constructs metadata for the ordinary case where the authenticated actor
    /// owns the game decision. Authorization remapping may later change only
    /// `actor`, while `semantic_owner` remains stable.
    pub const fn for_actor(actor: Option<PlayerId>, tactical_class: TacticalClass) -> Self {
        Self {
            semantic_owner: actor,
            actor,
            tactical_class,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CandidateAction {
    pub action: GameAction,
    pub metadata: ActionMetadata,
}

pub(super) const SELECTION_POOL_CAP: usize = 12;
const SELECTION_CANDIDATE_CAP: usize = 64;
/// With up to 15 name representatives, every legal representative singleton
/// and pair fits (1 + 15 + 105 = 121, including the empty choice). Larger
/// pools get representative singletons first, then pairs in relevance order,
/// up to this cap. Additional copies and swaps share the remaining budget.
pub const DISTINCT_NAME_CANDIDATE_CAP: usize = 128;

/// Bounds for gang-block proposal enumeration against a CR 509.1b
/// minimum-blocker restriction. Sized so the widest realistic case stays cheap:
/// `C(10, 3) = 120` combinations trimmed to 32 per attacker, mirroring the
/// `SELECTION_*` precedent above — take the first `pool_cap` eligible blockers in
/// the engine's deterministic order, then cap the emitted set.
const GANG_BLOCK_POOL_CAP: usize = 10;
const GANG_BLOCK_CANDIDATE_CAP: usize = 32;

fn collect_mana_combinations(
    count: usize,
    options: &[ManaType],
    current: &mut Vec<ManaType>,
    choices: &mut Vec<Vec<ManaType>>,
) {
    const MAX_MANA_COMBINATION_CANDIDATES: usize = 64;
    if choices.len() >= MAX_MANA_COMBINATION_CANDIDATES {
        return;
    }
    if current.len() == count {
        choices.push(current.clone());
        return;
    }
    for &option in options {
        current.push(option);
        collect_mana_combinations(count, options, current, choices);
        current.pop();
    }
}

fn collect_evidence_candidate_combos(
    state: &GameState,
    cards: &[ObjectId],
    minimum_mana_value: u32,
) -> Vec<Vec<ObjectId>> {
    const MAX_COMBOS: usize = 16;
    fn push_collect_evidence_combo(
        state: &GameState,
        combos: &mut Vec<Vec<ObjectId>>,
        seen: &mut HashSet<Vec<u64>>,
        minimum_mana_value: u32,
        combo: Vec<ObjectId>,
    ) {
        if combo.is_empty() || combos.len() >= MAX_COMBOS {
            return;
        }
        // CR 202.3d + CR 701.59a: a split card in the graveyard is off the stack, so
        // collect-evidence exile totals must use its combined mana value.
        let total: u32 = combo
            .iter()
            .filter_map(|id| state.objects.get(id))
            .map(|obj| obj.effective_mana_value())
            .sum();
        if total < minimum_mana_value {
            return;
        }
        let mut key: Vec<u64> = combo.iter().map(|id| id.0).collect();
        key.sort_unstable();
        if seen.insert(key) {
            combos.push(combo);
        }
    }

    let mut valued_cards: Vec<(ObjectId, u32)> = cards
        .iter()
        .filter_map(|&id| {
            state
                .objects
                .get(&id)
                .map(|obj| (id, obj.effective_mana_value()))
        })
        .collect();
    valued_cards.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0 .0.cmp(&a.0 .0)));

    let mut combos = Vec::new();
    let mut seen = HashSet::new();

    for &(id, value) in &valued_cards {
        if value >= minimum_mana_value {
            push_collect_evidence_combo(
                state,
                &mut combos,
                &mut seen,
                minimum_mana_value,
                vec![id],
            );
        }
    }

    for start_idx in 0..valued_cards.len() {
        if combos.len() >= MAX_COMBOS {
            break;
        }
        let mut combo = vec![valued_cards[start_idx].0];
        let mut total = valued_cards[start_idx].1;
        for &(id, value) in valued_cards.iter().skip(start_idx + 1) {
            if total >= minimum_mana_value {
                break;
            }
            combo.push(id);
            total += value;
        }
        push_collect_evidence_combo(state, &mut combos, &mut seen, minimum_mana_value, combo);
    }

    let mut ascending = valued_cards.clone();
    ascending.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0 .0.cmp(&b.0 .0)));
    let mut combo = Vec::new();
    let mut total = 0;
    for &(id, value) in &ascending {
        if total >= minimum_mana_value {
            break;
        }
        combo.push(id);
        total += value;
    }
    push_collect_evidence_combo(state, &mut combos, &mut seen, minimum_mana_value, combo);

    combos
}

/// CR 603.3b: Enumerate candidate orderings for a `WaitingFor::OrderTriggers`
/// group of `len` triggers. Identity + reverse are always emitted; for
/// `len <= 4` every permutation is enumerated (max 24 candidates at len 4).
/// Larger groups don't enumerate full permutations to avoid factorial blowup
/// (5! = 120, 6! = 720, 8! = 40320). AI evaluation needs no change — ordering
/// only affects resolution sequence, which existing search scores via lookahead.
fn order_triggers_candidates(player: PlayerId, len: usize) -> Vec<CandidateAction> {
    if len == 0 {
        return Vec::new();
    }
    let identity: Vec<usize> = (0..len).collect();
    let mut orderings: Vec<Vec<usize>> = Vec::new();
    if len <= 4 {
        permute_into(
            &identity,
            &mut Vec::new(),
            &mut vec![false; len],
            &mut orderings,
        );
    } else {
        orderings.push(identity.clone());
        let mut reverse = identity.clone();
        reverse.reverse();
        orderings.push(reverse);
    }
    orderings
        .into_iter()
        .map(|order| {
            candidate(
                GameAction::OrderTriggers { order },
                TacticalClass::Selection,
                Some(player),
            )
        })
        .collect()
}

fn counter_move_distribution_candidates(
    player: PlayerId,
    available: &[(crate::types::counter::CounterType, u32)],
    destinations: &[ObjectId],
) -> Vec<CandidateAction> {
    let mut actions = vec![candidate(
        GameAction::ChooseCounterMoveDistribution { selections: vec![] },
        TacticalClass::Selection,
        Some(player),
    )];
    let Some((counter_type, count)) = available.iter().find(|(_, count)| *count > 0) else {
        return actions;
    };
    let Some(&first_destination) = destinations.first() else {
        return actions;
    };
    let all_to_first: Vec<CounterMoveChoice> = available
        .iter()
        .filter(|(_, count)| *count > 0)
        .map(|(counter_type, count)| CounterMoveChoice {
            destination_id: first_destination,
            counter_type: counter_type.clone(),
            count: *count,
        })
        .collect();
    if !all_to_first.is_empty() {
        actions.push(candidate(
            GameAction::ChooseCounterMoveDistribution {
                selections: all_to_first,
            },
            TacticalClass::Selection,
            Some(player),
        ));
    }
    actions.push(candidate(
        GameAction::ChooseCounterMoveDistribution {
            selections: vec![CounterMoveChoice {
                destination_id: first_destination,
                counter_type: counter_type.clone(),
                count: *count,
            }],
        },
        TacticalClass::Selection,
        Some(player),
    ));
    actions.push(candidate(
        GameAction::ChooseCounterMoveDistribution {
            selections: vec![CounterMoveChoice {
                destination_id: first_destination,
                counter_type: counter_type.clone(),
                count: 1,
            }],
        },
        TacticalClass::Selection,
        Some(player),
    ));
    if *count >= 2 {
        if let Some(&second_destination) = destinations.get(1) {
            actions.push(candidate(
                GameAction::ChooseCounterMoveDistribution {
                    selections: vec![
                        CounterMoveChoice {
                            destination_id: first_destination,
                            counter_type: counter_type.clone(),
                            count: 1,
                        },
                        CounterMoveChoice {
                            destination_id: second_destination,
                            counter_type: counter_type.clone(),
                            count: count.saturating_sub(1),
                        },
                    ],
                },
                TacticalClass::Selection,
                Some(player),
            ));
        }
    }
    actions
}

/// CR 107.1c + CR 608.2d: Coarse candidates for a `RemoveCountersChoice`
/// prompt — the two extremal legal answers: "remove none" (empty selection,
/// offered only when the prompt's published `min_total` is zero) and "remove
/// the most" (every available counter of every type, or — for a capped prompt
/// — the first `max_total` of them in published order). A printed count
/// ("remove a counter") publishes `min_total == max_total`, so its only coarse
/// answer removes exactly that many. The full legal space (any per-type subset)
/// is combinatorial, so the AI only needs enough variety to never wedge. The
/// engine validates every submitted selection directly.
// ponytail: two extremal candidates; add per-type partials if a policy ever
// wants finer counter-shedding control.
fn counter_removal_candidates(
    player: PlayerId,
    available: &[CounterRemovalBudget],
    max_total: Option<u32>,
    min_total: u32,
    optionality: AnswerOptionality,
) -> Vec<CandidateAction> {
    let make_candidate = |response| {
        candidate(
            GameAction::ChooseCountersToRemove { response },
            TacticalClass::Selection,
            Some(player),
        )
    };
    let mut actions = Vec::new();
    if min_total == 0 {
        actions.push(make_candidate(CounterRemovalResponse::Remove(Vec::new())));
    }
    if optionality == AnswerOptionality::Optional {
        actions.push(make_candidate(CounterRemovalResponse::Decline));
    }
    let mut budget = max_total.unwrap_or(u32::MAX);
    let remove_all: Vec<_> = available
        .iter()
        .flat_map(CounterRemovalBudget::rows)
        .filter_map(|row| {
            let count = row.count.min(budget);
            budget -= count;
            (count > 0).then_some(CounterCostChoice { count, ..row })
        })
        .collect();
    if !remove_all.is_empty() {
        actions.push(make_candidate(CounterRemovalResponse::Remove(remove_all)));
    }
    actions
}

fn permute_into(
    items: &[usize],
    current: &mut Vec<usize>,
    used: &mut [bool],
    out: &mut Vec<Vec<usize>>,
) {
    if current.len() == items.len() {
        out.push(current.clone());
        return;
    }
    for (i, &item) in items.iter().enumerate() {
        if used[i] {
            continue;
        }
        used[i] = true;
        current.push(item);
        permute_into(items, current, used, out);
        current.pop();
        used[i] = false;
    }
}

/// `GameAction::Concede` is intentionally NOT produced by any of the
/// `candidate_actions*` enumerators. Per CR 104.3a a player may concede "at any
/// time" regardless of priority or `WaitingFor` state, so `engine.rs::apply()`
/// dispatches it before the normal `(WaitingFor, action)` match. Exposing it as
/// a legal-action candidate would (a) let AI search prune toward suicide and
/// (b) duplicate the always-available UI affordance the network/UI layer
/// surfaces directly. Callers that need to submit a concede do so by
/// constructing `GameAction::Concede { player_id }` directly.
pub fn candidate_actions_exact(state: &GameState) -> Vec<CandidateAction> {
    match &state.waiting_for {
        WaitingFor::ResolveAllConsent {
            epoch,
            representative,
        } => {
            // The consent prompt alone does not prove the reducer will accept a
            // response to it. `ResolveAllConsentRun::accepts_response_from` is
            // the same authority `respond_resolve_all_consent` applies, so a
            // prompt standing over an absent or superseded run issues nothing
            // rather than a Grant that can only be rejected. This prompt's
            // contract is issued without reducer simulation
            // (`decision_contract_requires_reducer_validation`), so this is the
            // only place the mismatch can be caught before an AI submits.
            let mut actions = Vec::new();
            if state
                .resolve_all_consent_run
                .as_ref()
                .is_some_and(|run| run.accepts_response_from(*epoch, *representative))
            {
                actions.extend([
                    candidate(
                        GameAction::RespondResolveAllConsent {
                            epoch: *epoch,
                            decision: ResolveAllConsentDecision::Grant,
                        },
                        TacticalClass::Selection,
                        Some(*representative),
                    ),
                    candidate(
                        GameAction::RespondResolveAllConsent {
                            epoch: *epoch,
                            decision: ResolveAllConsentDecision::Decline,
                        },
                        TacticalClass::Selection,
                        Some(*representative),
                    ),
                ]);
            }
            append_resolve_all_revocations(state, *epoch, &mut actions);
            actions
        }
        WaitingFor::ResolveAllReady { epoch } => {
            let mut actions = Vec::new();
            append_resolve_all_revocations(state, *epoch, &mut actions);
            actions
        }
        WaitingFor::MeldPairChoice { player, choices } => choices
            .iter()
            .map(|choice| {
                candidate(
                    GameAction::ChooseMeldPair {
                        source_id: choice.source_id,
                        partner_id: choice.partner_id,
                    },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        WaitingFor::MeldAttackTargetChoice {
            player,
            valid_targets,
            ..
        }
        | WaitingFor::EntryAttackTargetChoice {
            player,
            valid_targets,
            ..
        } => valid_targets
            .iter()
            .map(|target| {
                candidate(
                    GameAction::ChooseEntryAttackTarget { target: *target },
                    TacticalClass::Attack,
                    Some(*player),
                )
            })
            .collect(),
        WaitingFor::EntryBlockingAttackerChoice {
            player,
            valid_attackers,
            ..
        } => valid_attackers
            .iter()
            .map(|attacker| {
                candidate(
                    GameAction::ChooseTarget {
                        target: Some(crate::types::ability::TargetRef::Object(*attacker)),
                    },
                    TacticalClass::Attack,
                    Some(*player),
                )
            })
            .collect(),
        WaitingFor::ReplacementChoice {
            candidate_count,
            player,
            ..
        } => (0..*candidate_count)
            .map(|i| {
                candidate(
                    GameAction::ChooseReplacement { index: i },
                    TacticalClass::Replacement,
                    Some(*player),
                )
            })
            .collect(),
        WaitingFor::EntryControllerChoice { player, candidates } => candidates
            .iter()
            .copied()
            .map(|opponent| {
                candidate(
                    GameAction::ChooseEntryController { opponent },
                    TacticalClass::Replacement,
                    Some(*player),
                )
            })
            .collect(),
        // CR 101.4c: choose which of this player's simultaneous replacement
        // decisions to make first; each object is one decision.
        WaitingFor::ReplacementDecisionOrder { player, objects } => objects
            .iter()
            .map(|&object| {
                candidate(
                    GameAction::SelectCards {
                        cards: vec![object],
                    },
                    TacticalClass::Replacement,
                    Some(*player),
                )
            })
            .collect(),
        WaitingFor::MoveCountersDistribution {
            player,
            available,
            destinations,
            ..
        } => counter_move_distribution_candidates(*player, available, destinations),
        WaitingFor::RemoveCountersChoice {
            player,
            available,
            max_total,
            min_total,
            optionality,
            ..
        } => counter_removal_candidates(*player, available, *max_total, *min_total, *optionality),
        // CR 603.3b: Trigger ordering enumeration. Full n! permutations explode
        // (8! = 40320) so cap at n <= 4 (24 perms); larger groups generate only
        // identity + reverse, which is enough variety for search lookahead to
        // see "front-load vs back-load this resolution sequence" while keeping
        // branching tractable.
        WaitingFor::OrderTriggers {
            player, triggers, ..
        } => order_triggers_candidates(*player, triggers.len()),
        WaitingFor::CopyTargetChoice {
            player,
            valid_targets,
            ..
        } => {
            if valid_targets.is_empty() {
                // No legal copy targets — skip with no target.
                vec![candidate(
                    GameAction::ChooseTarget { target: None },
                    TacticalClass::Selection,
                    Some(*player),
                )]
            } else {
                valid_targets
                    .iter()
                    .map(|&target_id| {
                        candidate(
                            GameAction::ChooseTarget {
                                target: Some(TargetRef::Object(target_id)),
                            },
                            TacticalClass::Selection,
                            Some(*player),
                        )
                    })
                    .collect()
            }
        }
        WaitingFor::ExploreChoice {
            player, choosable, ..
        } => {
            if choosable.is_empty() {
                // No choosable creatures — skip with no target.
                vec![candidate(
                    GameAction::ChooseTarget { target: None },
                    TacticalClass::Selection,
                    Some(*player),
                )]
            } else {
                choosable
                    .iter()
                    .map(|&target_id| {
                        candidate(
                            GameAction::ChooseTarget {
                                target: Some(TargetRef::Object(target_id)),
                            },
                            TacticalClass::Selection,
                            Some(*player),
                        )
                    })
                    .collect()
            }
        }
        // CR 303.4 + CR 303.4g + CR 115.1: Return-as-Aura attach pick — emit
        // exactly one candidate per legal target. The engine guarantees
        // `legal_targets` is non-empty when this `WaitingFor` is set, so no
        // `None` arm is needed.
        WaitingFor::ReturnAsAuraTarget {
            player,
            legal_targets,
            ..
        } => legal_targets
            .iter()
            .map(|target| {
                candidate(
                    GameAction::ChooseTarget {
                        target: Some(target.clone()),
                    },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        // Digital-only Alchemy (no CR entry): a batch-semantics boon's "one
        // of them" token-host pick — one candidate per legal entrant. The
        // token resolver only pauses with 2+ candidates, so no `None` arm
        // is needed.
        WaitingFor::ChooseTokenHost {
            player,
            legal_targets,
            ..
        } => legal_targets
            .iter()
            .map(|target| {
                candidate(
                    GameAction::ChooseTarget {
                        target: Some(target.clone()),
                    },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        WaitingFor::CastOffer {
            player,
            kind: CastOfferKind::Discover { .. },
        } => vec![
            candidate(
                GameAction::DiscoverChoice {
                    choice: CastChoice::Cast,
                },
                TacticalClass::Selection,
                Some(*player),
            ),
            candidate(
                GameAction::DiscoverChoice {
                    choice: CastChoice::Decline,
                },
                TacticalClass::Selection,
                Some(*player),
            ),
        ],
        // CR 608.2g + CR 609.4b: paid graveyard cast (Quistis Trepe, Tinybones)
        // offers a binary cast/decline; emit both for the search to explore.
        WaitingFor::CastOffer {
            player,
            kind: CastOfferKind::GraveyardPaidCast { .. },
        } => vec![
            candidate(
                GameAction::GraveyardPaidCastChoice {
                    choice: CastChoice::Cast,
                },
                TacticalClass::Selection,
                Some(*player),
            ),
            candidate(
                GameAction::GraveyardPaidCastChoice {
                    choice: CastChoice::Decline,
                },
                TacticalClass::Selection,
                Some(*player),
            ),
        ],
        // CR 701.20a + CR 608.2c: "You may put that card onto the battlefield" —
        // both accept (put onto the battlefield) and decline (hand / rest pile)
        // are legitimate plays, so emit both for the search to explore.
        WaitingFor::RevealUntilKeptChoice { player, .. } => vec![
            candidate(
                GameAction::DecideOptionalEffect { accept: true },
                TacticalClass::Selection,
                Some(*player),
            ),
            candidate(
                GameAction::DecideOptionalEffect { accept: false },
                TacticalClass::Selection,
                Some(*player),
            ),
        ],
        // CR 107.1c: "you may repeat this process any number of times" — both
        // repeating and stopping are legitimate plays, so emit both for the
        // search to explore.
        WaitingFor::RepeatDecision { player, .. } => vec![
            candidate(
                GameAction::DecideOptionalEffect { accept: true },
                TacticalClass::Selection,
                Some(*player),
            ),
            candidate(
                GameAction::DecideOptionalEffect { accept: false },
                TacticalClass::Selection,
                Some(*player),
            ),
        ],
        // CR 702.85a: Cascade offers a binary cast/decline choice. Tactical
        // ordering: place Cast first when the hit has at least one legal
        // target (or no targets at all — typically a permanent or untargeted
        // spell). When the hit would fizzle (targeted spell with no legal
        // targets), place Decline first so the bottom-shuffle outcome is
        // preferred over a no-effect cast that still consumes the resource.
        // Both candidates remain legal — the selector / search may still
        // pick either based on deeper evaluation.
        WaitingFor::CastOffer {
            player,
            kind: CastOfferKind::Cascade { hit_card, .. },
        } => {
            let cast_first = state.objects.get(hit_card).is_some_and(|obj| {
                crate::game::casting::spell_has_legal_targets(state, obj, *player)
            });
            let cast = candidate(
                GameAction::CascadeChoice {
                    choice: CastChoice::Cast,
                },
                TacticalClass::Selection,
                Some(*player),
            );
            let decline = candidate(
                GameAction::CascadeChoice {
                    choice: CastChoice::Decline,
                },
                TacticalClass::Selection,
                Some(*player),
            );
            if cast_first {
                vec![cast, decline]
            } else {
                vec![decline, cast]
            }
        }
        // CR 702.60a: Ripple — offer casting the revealed same-named card for free
        // or declining (mirrors the Cascade offer above).
        WaitingFor::CastOffer {
            player,
            kind: CastOfferKind::Ripple { hit_card, .. },
        } => {
            let cast_first = state.objects.get(hit_card).is_some_and(|obj| {
                crate::game::casting::spell_has_legal_targets(state, obj, *player)
            });
            let cast = candidate(
                GameAction::RippleChoice {
                    choice: CastChoice::Cast,
                },
                TacticalClass::Selection,
                Some(*player),
            );
            let decline = candidate(
                GameAction::RippleChoice {
                    choice: CastChoice::Decline,
                },
                TacticalClass::Selection,
                Some(*player),
            );
            if cast_first {
                vec![cast, decline]
            } else {
                vec![decline, cast]
            }
        }
        // CR 702.60a: Ripple's initial "you may reveal the top N" decision —
        // reveal (Cast) or decline (Decline). The AI always reveals: burying
        // non-matches at the bottom is strictly information-neutral for it.
        WaitingFor::RippleRevealChoice { player, .. } => vec![
            candidate(
                GameAction::RippleChoice {
                    choice: CastChoice::Cast,
                },
                TacticalClass::Selection,
                Some(*player),
            ),
            candidate(
                GameAction::RippleChoice {
                    choice: CastChoice::Decline,
                },
                TacticalClass::Selection,
                Some(*player),
            ),
        ],
        // CR 608.2g + CR 601.2: Invoke Calamity's free-cast window — offer
        // casting each eligible candidate plus a decline to finish the window.
        // The engine handler re-validates the MV budget and candidate set, so
        // every candidate plus the decline is a legal action here.
        WaitingFor::CastOffer {
            player,
            kind: CastOfferKind::FreeCastWindow { candidates, .. },
        } => {
            let mut actions: Vec<_> = candidates
                .iter()
                .map(|&id| {
                    candidate(
                        GameAction::FreeCastWindowChoice {
                            selection: Some(id),
                        },
                        TacticalClass::Selection,
                        Some(*player),
                    )
                })
                .collect();
            actions.push(candidate(
                GameAction::FreeCastWindowChoice { selection: None },
                TacticalClass::Selection,
                Some(*player),
            ));
            actions
        }
        WaitingFor::LearnChoice { player, hand_cards } => {
            let mut actions: Vec<_> = hand_cards
                .iter()
                .map(|&card_id| {
                    candidate(
                        GameAction::LearnDecision {
                            choice: LearnOption::Rummage { card_id },
                        },
                        TacticalClass::Selection,
                        Some(*player),
                    )
                })
                .collect();
            actions.push(candidate(
                GameAction::LearnDecision {
                    choice: LearnOption::Skip,
                },
                TacticalClass::Selection,
                Some(*player),
            ));
            actions
        }
        WaitingFor::TopOrBottomChoice { player, .. }
        | WaitingFor::ClashCardPlacement { player, .. } => vec![
            candidate(
                GameAction::ChooseTopOrBottom { top: true },
                TacticalClass::Selection,
                Some(*player),
            ),
            candidate(
                GameAction::ChooseTopOrBottom { top: false },
                TacticalClass::Selection,
                Some(*player),
            ),
        ],
        // CR 701.30b: One candidate per choosable opponent.
        WaitingFor::ClashChooseOpponent {
            player, candidates, ..
        } => candidates
            .iter()
            .map(|opponent| {
                candidate(
                    GameAction::ChooseClashOpponent {
                        opponent: *opponent,
                    },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        // CR 608.2d: One candidate per opponent the controller could pick to
        // make a resolving "an opponent chooses …" zone selection.
        WaitingFor::ChooseFromZoneOpponentChooser {
            player, candidates, ..
        } => candidates
            .iter()
            .map(|opponent| {
                candidate(
                    GameAction::ChooseZoneOpponentChooser {
                        opponent: *opponent,
                    },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        WaitingFor::ChooseAnnouncingOpponent {
            player, candidates, ..
        } => candidates
            .iter()
            .map(|opponent| {
                candidate(
                    GameAction::ChooseAnnouncingOpponent {
                        opponent: *opponent,
                    },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        WaitingFor::ChooseGiftRecipient {
            player, candidates, ..
        } => candidates
            .iter()
            .map(|opponent| {
                candidate(
                    GameAction::ChooseGiftRecipient {
                        opponent: *opponent,
                    },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        WaitingFor::BetweenGamesChoosePlayDraw { player, .. } => vec![
            candidate(
                GameAction::ChoosePlayDraw { play_first: true },
                TacticalClass::Selection,
                Some(*player),
            ),
            candidate(
                GameAction::ChoosePlayDraw { play_first: false },
                TacticalClass::Selection,
                Some(*player),
            ),
        ],
        WaitingFor::ChooseStartingPlayer { player, candidates } => candidates
            .iter()
            .map(|seat| {
                candidate(
                    GameAction::ChooseStartingPlayer { player: *seat },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        WaitingFor::ChooseDrawStepOrder {
            player, candidates, ..
        } => candidates
            .iter()
            .map(|seat| {
                candidate(
                    GameAction::ChooseDrawStepPlayer { player: *seat },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        // CR 103.5 + 103.5b: For simultaneous mulligan, generate candidates
        // for each pending player. AI search iterates over the cross-product;
        // the engine accepts them in any arrival order. Serum Powder and
        // FreeReveal depend on one seat's own hand, so they are issued only by
        // the owner-scoped enumerator.
        WaitingFor::MulliganDecision { pending, .. } => pending
            .iter()
            .flat_map(|entry| match &entry.phase {
                MulliganDecisionPhase::Declare => vec![
                    candidate(
                        GameAction::MulliganDecision {
                            choice: MulliganChoice::Keep,
                        },
                        TacticalClass::Selection,
                        Some(entry.player),
                    ),
                    candidate(
                        GameAction::MulliganDecision {
                            choice: MulliganChoice::Mulligan,
                        },
                        TacticalClass::Selection,
                        Some(entry.player),
                    ),
                ],
                MulliganDecisionPhase::BottomCards { count, then } => {
                    let exclude = match then {
                        PendingMulliganAction::UseSerumPowder { object_id } => Some(*object_id),
                        PendingMulliganAction::Keep => None,
                    };
                    bottom_card_actions(state, entry.player, *count, exclude)
                }
            })
            .collect(),
        WaitingFor::OpeningHandBottomCards { pending, .. } => pending
            .iter()
            .flat_map(|entry| bottom_card_actions(state, entry.player, entry.count, None))
            .collect(),
        _ => Vec::new(),
    }
}

fn append_resolve_all_revocations(
    state: &GameState,
    epoch: u64,
    actions: &mut Vec<CandidateAction>,
) {
    let Some(run) = state
        .resolve_all_consent_run
        .as_ref()
        .filter(|run| run.epoch == epoch)
    else {
        return;
    };
    actions.extend(
        run.participants
            .iter()
            .filter(|participant| participant.granted)
            .map(|participant| {
                candidate(
                    GameAction::RevokeResolveAllConsent {
                        epoch,
                        representative: participant.representative,
                    },
                    TacticalClass::Selection,
                    Some(participant.representative),
                )
            }),
    );
}

/// States whose finite candidate domain `candidate_actions_exact` enumerates in
/// full. The broad enumerator delegates them to the exact one, and
/// `semantic_candidate_actions_with_probe` skips the broad pass for them, so
/// each candidate is issued exactly once. Duplicates are not harmless: search
/// policies that sample over candidates (softmax) would weight a duplicated
/// choice twice.
fn exact_owns_candidate_domain(waiting_for: &WaitingFor) -> bool {
    matches!(
        waiting_for,
        WaitingFor::ResolveAllConsent { .. }
            | WaitingFor::ResolveAllReady { .. }
            | WaitingFor::MeldPairChoice { .. }
            | WaitingFor::MeldAttackTargetChoice { .. }
            | WaitingFor::EntryAttackTargetChoice { .. }
            | WaitingFor::EntryBlockingAttackerChoice { .. }
            | WaitingFor::EntryControllerChoice { .. }
            | WaitingFor::ReplacementDecisionOrder { .. }
            | WaitingFor::ChooseAnnouncingOpponent { .. }
            | WaitingFor::ChooseGiftRecipient { .. }
            | WaitingFor::MoveCountersDistribution { .. }
            | WaitingFor::RemoveCountersChoice { .. }
    )
}

pub fn candidate_actions_broad(state: &GameState) -> Vec<CandidateAction> {
    candidate_actions_broad_with_probe(state, None)
}

/// Enumerates the broad candidate actions for the current `WaitingFor`.
///
/// Priority enumeration asks many off-zone keyword questions of one unchanged
/// state, so it runs inside an off-zone keyword scope and shares one gather.
pub fn candidate_actions_broad_with_probe(
    state: &GameState,
    probe: Option<&casting::PriorityCastProbe>,
) -> Vec<CandidateAction> {
    let actions = match &state.waiting_for {
        // Keep in sync with `exact_owns_candidate_domain`; the match below is
        // exhaustive, so a guard arm cannot stand in for these patterns.
        WaitingFor::ResolveAllConsent { .. }
        | WaitingFor::ResolveAllReady { .. }
        | WaitingFor::MeldPairChoice { .. }
        | WaitingFor::MeldAttackTargetChoice { .. }
        | WaitingFor::EntryAttackTargetChoice { .. }
        | WaitingFor::EntryBlockingAttackerChoice { .. }
        | WaitingFor::EntryControllerChoice { .. }
        | WaitingFor::ReplacementDecisionOrder { .. }
        | WaitingFor::ChooseAnnouncingOpponent { .. }
        | WaitingFor::ChooseGiftRecipient { .. }
        | WaitingFor::MoveCountersDistribution { .. }
        | WaitingFor::RemoveCountersChoice { .. } => {
            debug_assert!(exact_owns_candidate_domain(&state.waiting_for));
            candidate_actions_exact(state)
        }
        WaitingFor::Priority { player } => {
            crate::game::off_zone_characteristics::with_off_zone_keyword_scope(state, || {
                // CR 805.5a: A player may cast a spell, activate an ability, or
                // take a special action when their team has priority. The window
                // names one member at a time, but every living member needs
                // their own candidates with their own semantic owner. The shared
                // cast probe belongs to the holder; teammates enumerate without
                // it (direct castability, same result, no wrong-player reuse).
                if crate::game::topology::side_takes_shared_turn(state, *player) {
                    let members = crate::game::topology::team_members(state, *player);
                    let mut actions = Vec::new();
                    for member in members {
                        let member_probe = if member == *player { probe } else { None };
                        actions.extend(priority_actions_with_probe(state, member, member_probe));
                    }
                    actions
                } else {
                    priority_actions_with_probe(state, *player, probe)
                }
            })
        }
        WaitingFor::ManaPayment {
            player,
            convoke_mode,
        } => mana_payment_actions(state, *player, *convoke_mode),
        // CR 605.3a + CR 734.1: activate a mana ability toward the pending one's
        // mana cost, or withdraw the pending activation.
        WaitingFor::ManaAbilityManaPayment {
            player,
            pending_mana_ability,
        } => {
            let mut actions = mana_tap_actions(state, *player);
            // CR 601.2h via CR 602.2b: a manual payment is confirmed by passing,
            // as `mana_payment_actions` does for a spell. Pins are never offered.
            if crate::game::casting::payment_mode_pays_mana_manually(
                pending_mana_ability.payment_mode,
            ) {
                actions.push(candidate(
                    GameAction::PassPriority,
                    TacticalClass::Pass,
                    Some(*player),
                ));
            }
            actions.push(candidate(
                GameAction::CancelCast,
                TacticalClass::Pass,
                Some(*player),
            ));
            actions
        }
        WaitingFor::ManaSourceSelection {
            player, options, ..
        } => {
            let mut actions = options
                .iter()
                .cloned()
                .map(|selection| {
                    candidate(
                        GameAction::ActivateManaSource { selection },
                        TacticalClass::Mana,
                        Some(*player),
                    )
                })
                .collect::<Vec<_>>();
            actions.push(candidate(
                GameAction::BackToManaPayment,
                TacticalClass::Pass,
                Some(*player),
            ));
            actions
        }
        WaitingFor::TargetSelection {
            player,
            target_slots,
            selection,
            ..
        } => {
            let mut actions = target_step_actions(
                *player,
                target_slots,
                selection.current_slot,
                &selection.current_legal_targets,
            );
            if state
                .waiting_for
                .allows_cancel_cast(state.pending_cast.as_deref())
            {
                actions.push(candidate(
                    GameAction::CancelCast,
                    TacticalClass::Pass,
                    Some(*player),
                ));
            }
            actions
        }
        WaitingFor::TriggerTargetSelection {
            player,
            target_slots,
            selection,
            ..
        } => target_step_actions(
            *player,
            target_slots,
            selection.current_slot,
            &selection.current_legal_targets,
        ),
        WaitingFor::DeclareAttackers {
            player,
            valid_attacker_ids,
            valid_attack_targets,
            valid_attack_targets_by_attacker,
            ..
        } => {
            // CR 805.10b: the combined attack declaration is team-owned —
            // every living member needs the proposals with their own
            // semantic owner, mirroring the Priority arm. Holder-stamped
            // declarations are dropped from a teammate's contract by the
            // owner filter, leaving an AI teammate no legal action (the
            // driver then faults and wedges the game).
            if crate::game::topology::side_takes_shared_turn(state, *player) {
                let mut actions = Vec::new();
                for member in crate::game::topology::team_members(state, *player) {
                    actions.extend(attacker_actions(
                        state,
                        member,
                        valid_attacker_ids,
                        valid_attack_targets,
                        valid_attack_targets_by_attacker.as_ref(),
                    ));
                }
                actions
            } else {
                attacker_actions(
                    state,
                    *player,
                    valid_attacker_ids,
                    valid_attack_targets,
                    valid_attack_targets_by_attacker.as_ref(),
                )
            }
        }
        WaitingFor::DeclareBlockers {
            player,
            valid_blocker_ids,
            valid_block_targets,
            block_requirements,
            ..
        } => blocker_actions(
            state,
            *player,
            valid_blocker_ids,
            valid_block_targets,
            block_requirements,
        ),
        WaitingFor::UntapChoice {
            player, candidates, ..
        } => candidates
            .iter()
            .map(|object_id| {
                candidate(
                    GameAction::ChooseUntap {
                        object_id: *object_id,
                        untap: true,
                    },
                    TacticalClass::Utility,
                    Some(*player),
                )
            })
            .collect(),
        // CR 502.3: bounded untap-subset selection under a MaxUntapPerType cap
        // (Smoke / Stoic Angel / Damping Field). The active player chooses which
        // `max` of `group` untap. Offer the cap-saturating choice — untap the
        // first `max` members — as the single AI candidate; untapping fewer is
        // never advantageous to the AI, and the engine validates `len() <= max`.
        // Search may still enumerate alternative subsets via legal-actions if a
        // richer policy is wired later; this guarantees the AI never wedges.
        WaitingFor::ChooseUntapSubset {
            player, group, max, ..
        } => {
            let chosen: Vec<ObjectId> = group.iter().copied().take(*max).collect();
            vec![candidate(
                GameAction::SelectCards { cards: chosen },
                TacticalClass::Utility,
                Some(*player),
            )]
        }
        // CR 508.1g + CR 701.43d: exert-as-attack is optional — offer both
        // paying the exert cost and declining so search can weigh the linked
        // "when you do" payoff against losing the next untap.
        WaitingFor::ExertChoice { player, .. } => vec![
            candidate(
                GameAction::ChooseExert { exert: true },
                TacticalClass::Utility,
                Some(*player),
            ),
            candidate(
                GameAction::ChooseExert { exert: false },
                TacticalClass::Pass,
                Some(*player),
            ),
        ],
        // CR 508.1g + CR 702.154a: Enlist is optional and the engine has
        // already computed the eligible tap set for this instance.
        WaitingFor::EnlistChoice {
            player, eligible, ..
        } => std::iter::once(candidate(
            GameAction::ChooseEnlist { target: None },
            TacticalClass::Pass,
            Some(*player),
        ))
        .chain(eligible.iter().map(|target| {
            candidate(
                GameAction::ChooseEnlist {
                    target: Some(*target),
                },
                TacticalClass::Utility,
                Some(*player),
            )
        }))
        .collect(),
        WaitingFor::EquipTarget {
            player,
            equipment_id,
            valid_targets,
        } => {
            if valid_targets.is_empty() {
                // No legal targets — the engine entry rejects this before the
                // prompt exists, and the generic CancelCast push below owns the
                // back-out offer.
                Vec::new()
            } else {
                valid_targets
                    .iter()
                    .map(|&target_id| {
                        candidate(
                            GameAction::Equip {
                                equipment_id: *equipment_id,
                                target_id,
                            },
                            TacticalClass::Utility,
                            Some(*player),
                        )
                    })
                    .collect()
            }
        }
        // CR 702.122a: Generate valid creature subsets whose total power >= crew_power.
        WaitingFor::CrewVehicle {
            player,
            vehicle_id,
            crew_power,
            eligible_creatures,
            ..
        } => {
            // The generic CancelCast push below owns the back-out offer
            // (CR 602.2b + CR 601.2h: no crew cost is paid until the selected
            // creatures are tapped).
            crew_vehicle_candidates(state, *player, *vehicle_id, *crew_power, eligible_creatures)
        }
        // CR 702.184a: Offer each eligible creature as the station cost payer.
        WaitingFor::StationTarget {
            player,
            spacecraft_id,
            eligible_creatures,
        } => station_target_candidates(*player, *spacecraft_id, eligible_creatures),
        // CR 702.171a: Generate valid creature subsets whose total power >= saddle_power.
        WaitingFor::SaddleMount {
            player,
            mount_id,
            saddle_power,
            eligible_creatures,
            ..
        } => saddle_mount_candidates(state, *player, *mount_id, *saddle_power, eligible_creatures),
        WaitingFor::PayManaAbilityMana {
            player, options, ..
        } => options
            .iter()
            .map(|plan| {
                candidate(
                    GameAction::PayManaAbilityMana {
                        payment: plan.clone(),
                    },
                    TacticalClass::Mana,
                    Some(*player),
                )
            })
            .collect(),
        WaitingFor::ChooseManaColor { player, choice, .. } => {
            use crate::types::game_state::{ManaChoice, ManaChoicePrompt};
            match choice {
                ManaChoicePrompt::SingleColor { options } => options
                    .iter()
                    .map(|&color| {
                        candidate(
                            GameAction::ChooseManaColor {
                                choice: ManaChoice::SingleColor(color),
                                count: 1,
                            },
                            TacticalClass::Mana,
                            Some(*player),
                        )
                    })
                    .collect(),
                ManaChoicePrompt::Combination { options } => options
                    .iter()
                    .map(|combo| {
                        candidate(
                            GameAction::ChooseManaColor {
                                choice: ManaChoice::Combination(combo.clone()),
                                count: 1,
                            },
                            TacticalClass::Mana,
                            Some(*player),
                        )
                    })
                    .collect(),
                ManaChoicePrompt::AnyCombination { count, options } => {
                    let mut choices = Vec::new();
                    collect_mana_combinations(*count, options, &mut Vec::new(), &mut choices);
                    choices
                        .into_iter()
                        .map(|combo| {
                            candidate(
                                GameAction::ChooseManaColor {
                                    choice: ManaChoice::Combination(combo),
                                    count: 1,
                                },
                                TacticalClass::Mana,
                                Some(*player),
                            )
                        })
                        .collect()
                }
            }
        }
        WaitingFor::LibraryTopArrangement { chooser, sets } => vec![candidate(
            super::library_top_arrangement_action(*chooser, sets, |_, id| {
                state
                    .objects
                    .get(&id)
                    .map_or(0.0, |card| f64::from(card.mana_cost.mana_value()))
            }),
            TacticalClass::Selection,
            Some(*chooser),
        )],
        WaitingFor::ScryChoice { player, cards } => select_cards_variants(*player, cards, None),
        // CR 702.60a + CR 608.2d + CR 401.4: the bottom-order response is a full
        // permutation of the revealed pile. The owner of those cards may arrange
        // them in any order (CR 401.4). `bounded_select_card_permutations` yields
        // bounded permutations (identity, reverse, and variants up to output cap).
        WaitingFor::RippleBottomOrder { player, cards, .. }
        | WaitingFor::RevealUntilBottomOrder { player, cards, .. }
        | WaitingFor::DigBottomOrder { player, cards, .. } => {
            bounded_select_card_permutations(*player, cards)
        }
        WaitingFor::ArrangePlanarDeckTopChoice {
            player,
            cards,
            keep_on_top,
        } => select_cards_variants(*player, cards, Some(*keep_on_top)),
        // CR 119.7 + CR 119.8: every enumerated redistribution option is legal by
        // construction (the resolver filtered CR 119.7/119.8), so each is a
        // candidate submission.
        WaitingFor::RedistributeLifeTotals { player, options } => (0..options.len())
            .map(|option_index| {
                candidate(
                    GameAction::SubmitLifeRedistribution { option_index },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        // CR 705.1 + CR 614.1a: Krark's Thumb keep choice, one coin per set.
        WaitingFor::CoinFlipKeepChoice { player, sets, .. } => coin_keep_variants(sets)
            .into_iter()
            .map(|keep_indices| {
                candidate(
                    GameAction::SelectCoinFlips { keep_indices },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        WaitingFor::DieKeepChoice {
            player,
            ignorable_indices,
            ignore_count,
            ..
        } => {
            // CR 706.6: "if multiple results are tied for the lowest, the player
            // chooses one of those rolls to be ignored." Only the engine-narrowed
            // `ignorable_indices` are legal choices — the AI must not consider
            // ignoring a roll that is not tied at the extreme.
            //
            // `ignore_count` is NOT always 1: CR 706.6 applies once per
            // instructing effect, so two stacked replacements (Barbarian Class +
            // Wyll — both legal in the same Commander dice deck) make it 2 and
            // the roller owes two picks. Enumerating only the single-index shape
            // would leave an AI seat with an EMPTY legal-action set, which
            // `AiDecisionContract::contains_action` then uses to reject even
            // `phase-ai`'s `fallback_action` rescue — the softlock class #6942
            // fixed. Enumerate the real C(ignorable, ignore_count) domain
            // instead, bounded like every other selection enumerator here.
            bounded_ignore_combinations(ignorable_indices, *ignore_count)
                .into_iter()
                .map(|ignore_indices| {
                    candidate(
                        GameAction::SelectDieRolls { ignore_indices },
                        TacticalClass::Selection,
                        Some(*player),
                    )
                })
                .collect()
        }
        WaitingFor::DigChoice {
            player,
            keep_count,
            up_to,
            selectable_cards,
            constraint,
            ..
        } => {
            // Use pre-filtered selectable_cards for combination generation
            let max_keep = (*keep_count).min(selectable_cards.len());
            let sizes = if *up_to {
                // Generate combinations for all valid sizes 0..=max_keep
                (0..=max_keep).collect::<Vec<_>>()
            } else {
                vec![max_keep]
            };
            constrained_select_card_candidates(
                state,
                *player,
                selectable_cards,
                sizes,
                constraint.as_ref(),
                crate::game::effects::choose_from_zone::TotalManaValueReading::OffStackCard,
            )
        }
        // CR 401.2 + CR 401.4 + CR 608.2c: the submission is a full
        // arrangement of the fixed remainder pile — leading `top_count`
        // entries to the library top, the rest to the bottom.
        //
        // The strategically meaningful axis is WHICH cards take the top, so
        // the partition is still enumerated with the same bounded combination
        // helper the sibling `DigChoice` arm uses (identical pool/candidate
        // caps). Each combination is then completed into the one canonical
        // full permutation it implies: the chosen top cards in their
        // combination order, followed by the unchosen cards in pile order.
        // Order WITHIN a pile is deliberately not enumerated — it would be
        // factorial for no tactical gain, and `phase-ai`'s `search.rs` heuristic
        // orders both piles by intrinsic value when it actually picks. This
        // mirrors `RippleBottomOrder` above, which likewise enumerates one
        // arrangement rather than every permutation.
        //
        // CR 401.4: an `OrderOnly` prompt has no partition left to enumerate —
        // the acting player is the library's OWNER and may only reorder within
        // each already-settled pile. Enumerating combinations there would emit
        // actions the resolver rejects, so it offers the one canonical
        // arrangement (the pile as parked), matching the "order within a pile
        // is not enumerated" rule above.
        WaitingFor::DigRestSplitChoice {
            player,
            cards,
            scope,
            ..
        } if !scope.partition_is_open() => vec![candidate(
            GameAction::SelectCards {
                cards: cards.clone(),
            },
            TacticalClass::Selection,
            Some(*player),
        )],
        WaitingFor::DigRestSplitChoice {
            player,
            cards,
            top_count,
            ..
        } => bounded_select_card_candidates(*player, cards, [(*top_count).min(cards.len())])
            .into_iter()
            .map(|mut candidate| {
                if let GameAction::SelectCards { cards: chosen } = &mut candidate.action {
                    let bottom: Vec<_> = cards
                        .iter()
                        .filter(|id| !chosen.contains(id))
                        .copied()
                        .collect();
                    chosen.extend(bottom);
                }
                candidate
            })
            .collect(),
        WaitingFor::SurveilChoice { player, cards } => select_cards_variants(*player, cards, None),
        WaitingFor::RevealChoice {
            player,
            cards,
            optional,
            cardinality,
            ..
        } => {
            // CR 608.2d: issue the selections the prompt's published cardinality
            // admits. Normal post-reveal choices take exactly one card; CR 107.1c
            // "any number" (Metalworker) admits every subset, which the shared
            // any-size enumerator covers with none, all, and each single card.
            let mut variants = match cardinality {
                // CR 608.2d: order only the selected subset, within the
                // same overall candidate budget as an unordered selection.
                ObjectSelectionCardinality::Exactly { count }
                    if state.waiting_for.reveal_choice_is_ordered() =>
                {
                    bounded_combinations_for_sizes(
                        cards,
                        [*count as usize],
                        SELECTION_POOL_CAP,
                        SELECTION_CANDIDATE_CAP,
                    )
                    .into_iter()
                    .flat_map(|subset| bounded_select_card_permutations(*player, &subset))
                    .take(SELECTION_CANDIDATE_CAP)
                    .collect()
                }
                // CR 608.2d: a pick of at most one card is linear, so every card is
                // offered. The caps bound combinations only (see `SearchChoice`).
                ObjectSelectionCardinality::Exactly {
                    count: count @ 0..=1,
                } => combinations_generic(cards, *count as usize)
                    .into_iter()
                    .map(|cards| {
                        candidate(
                            GameAction::SelectCards { cards },
                            TacticalClass::Selection,
                            Some(*player),
                        )
                    })
                    .collect(),
                ObjectSelectionCardinality::Exactly { count } => {
                    select_cards_variants(*player, cards, Some(*count as usize))
                }
                ObjectSelectionCardinality::AnyNumber => {
                    select_cards_variants(*player, cards, None)
                }
            };
            // CR 701.20a: an optional reveal (e.g., reveal-lands) additionally
            // permits an empty selection to signal "I decline to reveal" — the
            // source's decline branch fires.
            if *optional && !matches!(cardinality, ObjectSelectionCardinality::AnyNumber) {
                variants.push(candidate(
                    GameAction::SelectCards { cards: vec![] },
                    TacticalClass::Selection,
                    Some(*player),
                ));
            }
            variants
        }
        WaitingFor::SearchChoice {
            player,
            cards,
            count,
            up_to,
            allows_partial_find,
            constraint,
            ..
        } => {
            // CR 701.23b/d: "up to N", hidden-zone stated-quality searches, or
            // explicit stated-quality selection constraints enumerate 0..=count
            // so the legal-action set contains fail-to-find plus valid partials.
            // Pure-quantity exact-count searches enumerate only `count`.
            let sizes: Vec<usize> =
                if *up_to || *allows_partial_find || constraint.permits_partial_find() {
                    (0..=*count).collect()
                } else {
                    vec![*count]
                };
            // Engine-side beam cap for *combinatorial* enumerations only. The AI
            // scores every candidate returned here one selection at a time, and
            // `SimulationFilter` and phase-ai's planner legality gate simulate
            // each one `structurally_valid_prompt_answer` defers. The gate
            // simulates every one on phase-ai's score-only route, in each
            // determinized sample, and when phase-ai scores a decision again
            // after an answer the gate admitted without simulating it fails. So
            // a count=4 search against an 80-card library would produce
            // ~C(80,4) ≈ 1.6M combinations and stall the AI for hours.
            // The cap is constraint-aware so
            // distinct-name searches collapse duplicate-named entries before
            // combinatorial explosion (Gifts Ungiven against an 80-card pool with
            // 8 distinct names → 8 candidate ids, C(8,4)=70 legal combos).
            //
            // A search that selects at most one card is NOT combinatorial:
            // `C(n,0) + C(n,1) = n + 1` is linear, so the full pool is issued.
            // Capping a linear enumeration is what let the AI's own argmax fall
            // outside the domain this list defines — `choose_action` then refused
            // its own pick and returned `None`, which the AI controller cannot
            // distinguish from "no decision owed" (Praetor's Grasp against an
            // 88-card library: the AI scored all 88 and picked outside the 12).
            //
            // Correctness note: where the cap does apply it may exclude legal
            // moves the AI could theoretically prefer, so it is a perf-bounded
            // approximation, not a legality filter. Player-driven SearchChoice
            // flows through the engine's submission guard regardless of what this
            // list contains.
            const ENGINE_CANDIDATE_CAP: usize = 12;
            // An exact count above the cap keeps a beam it can fill, which is one combination.
            let width = if sizes == [*count] {
                ENGINE_CANDIDATE_CAP.max(*count)
            } else {
                ENGINE_CANDIDATE_CAP
            };
            let beam_cards = if sizes.iter().copied().max().unwrap_or(0) >= 2 {
                cap_search_choice_pool(state, cards, constraint, width)
            } else {
                cards.clone()
            };
            sizes
                .into_iter()
                .flat_map(|size| combinations_generic(&beam_cards, size))
                // CR 608.2c: Drop combinations that violate the printed-text
                // selection restriction (e.g., Gifts Ungiven's "with different
                // names") so the AI never scores or submits an illegal pick.
                .filter(|combo| {
                    crate::game::effects::search_library::selection_satisfies_constraint(
                        state, combo, constraint,
                    )
                })
                .map(|combo| {
                    candidate(
                        GameAction::SelectCards { cards: combo },
                        TacticalClass::Selection,
                        Some(*player),
                    )
                })
                .collect()
        }
        // CR 701.23a + CR 608.2c: Cultivate-class partition pick — choose exactly
        // `primary_count` of the found cards for the battlefield (the rest go to
        // hand). C(found, primary_count) is small (found <= 4), so enumerate every
        // exact-size combination as a candidate.
        WaitingFor::SearchPartitionChoice {
            player,
            cards,
            primary_count,
            ..
        } => combinations_generic(cards, *primary_count as usize)
            .into_iter()
            .map(|combo| {
                candidate(
                    GameAction::SelectCards { cards: combo },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        WaitingFor::OutsideGameChoice {
            player,
            choices,
            count,
            up_to,
            constraint,
            ..
        } => {
            // CR 400.11 + CR 406.3 + CR 201.2b: Expand each offered choice into
            // one selection per available copy. When the constraint forbids
            // sharing a name (`DoesNotShare` containing `SharedQuality::Name`),
            // expand at most one copy per unique name so a 4-of sideboard card
            // does not consume the combinatorial pool cap.
            use crate::types::ability::{
                SearchSelectionConstraint, SharedQuality, SharedQualityRelation,
            };
            use crate::types::game_state::OutsideGameChoiceSource;
            let distinct_names = matches!(
                constraint,
                SearchSelectionConstraint::SharesQualities {
                    qualities,
                    relation: SharedQualityRelation::DoesNotShare,
                } if qualities.contains(&SharedQuality::Name)
            );
            let mut seen_name_sets: std::collections::HashSet<Vec<String>> =
                std::collections::HashSet::new();
            let mut pool: Vec<OutsideGameSelection> = Vec::new();
            for choice in choices.iter() {
                if distinct_names {
                    let Some(names) =
                        crate::game::effects::search_outside_game::entry_name_values(state, choice)
                    else {
                        continue;
                    };
                    // CR 201.2b: Nameless objects cannot satisfy different names.
                    if names.is_empty() {
                        continue;
                    }
                    let mut key: Vec<String> = names.into_iter().collect();
                    key.sort();
                    if !seen_name_sets.insert(key) {
                        continue;
                    }
                }
                match &choice.source {
                    OutsideGameChoiceSource::Sideboard {
                        sideboard_index, ..
                    } => {
                        let copies = if distinct_names {
                            choice.count.min(1)
                        } else {
                            choice.count
                        };
                        for _ in 0..copies {
                            pool.push(OutsideGameSelection::Sideboard {
                                sideboard_index: *sideboard_index,
                            });
                        }
                    }
                    OutsideGameChoiceSource::FaceUpExile { object_id } => {
                        pool.push(OutsideGameSelection::FaceUpExile {
                            object_id: *object_id,
                        });
                    }
                    // CR 400.11b: one physical card per opened pack slot.
                    OutsideGameChoiceSource::BoosterPack { pack_slot, .. } => {
                        pool.push(OutsideGameSelection::BoosterPack {
                            pack_slot: *pack_slot,
                        });
                    }
                    // CR 702.139a: the revealed companion is one card.
                    OutsideGameChoiceSource::Companion { .. } => {
                        pool.push(OutsideGameSelection::Companion);
                    }
                    // MTR 7.2 + CR 305.6: basic land from Limited supply.
                    OutsideGameChoiceSource::LimitedBasicLand { land_type, .. } => {
                        let copies = if distinct_names {
                            choice.count.min(1)
                        } else {
                            choice.count
                        };
                        for _ in 0..copies {
                            pool.push(OutsideGameSelection::LimitedBasicLand {
                                land_type: *land_type,
                            });
                        }
                    }
                }
            }
            let sizes = if *up_to {
                (0..=*count).collect()
            } else {
                vec![*count]
            };
            bounded_combinations_generic(&pool, sizes, SELECTION_POOL_CAP, SELECTION_CANDIDATE_CAP)
                .into_iter()
                .filter(|selections| {
                    crate::game::effects::search_outside_game::selection_satisfies_constraint(
                        state, choices, selections, constraint,
                    )
                })
                .map(|selections| {
                    candidate(
                        GameAction::ChooseOutsideGameCards { selections },
                        TacticalClass::Selection,
                        Some(*player),
                    )
                })
                .collect()
        }
        // CR 608.2d: Choose card(s) from a tracked set (exiled/revealed cards).
        WaitingFor::ChooseFromZoneChoice {
            player,
            cards,
            count,
            up_to,
            constraint,
            ..
        } => {
            let sizes = (if *up_to { 0 } else { *count })..=*count;
            if let Some(
                constraint @ ChooseFromZoneConstraint::SharesQualities {
                    qualities,
                    relation: SharedQualityRelation::DoesNotShare,
                },
            ) = constraint
            {
                distinct_quality_select_card_candidates(
                    state, *player, cards, *count, *up_to, qualities, constraint,
                )
            } else {
                constrained_select_card_candidates(
                    state,
                    *player,
                    cards,
                    sizes,
                    constraint.as_ref(),
                    crate::game::effects::choose_from_zone::choose_from_zone_total_mv_reading(
                        state,
                    ),
                )
            }
        }
        // CR 701.4a: behold picks exactly one beholdable object. Each candidate is
        // a single-object `SelectCards`. The choice is rational-neutral for the
        // corpus (the rider fires regardless of which object), but a battlefield
        // permanent leaks nothing while a hand card is publicly revealed — so a
        // rational agent prefers the battlefield leg. All picks are legal; policy
        // scoring orders them.
        WaitingFor::BeholdChoice { player, choices } => choices
            .iter()
            .map(|&id| {
                candidate(
                    GameAction::SelectCards { cards: vec![id] },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        // CR 701.71a + CR 608.2d: empower Jace chooses exactly one Jace token
        // from the engine-provided candidates; every candidate is a legal pick.
        WaitingFor::EmpowerJaceChoice {
            player, choices, ..
        } => choices
            .iter()
            .map(|&id| {
                candidate(
                    GameAction::SelectCards { cards: vec![id] },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        // CR 608.2f + CR 405.3: the next member of an ordered loop may be any
        // member still awaiting an iteration; every offered member is legal.
        WaitingFor::MemberOrderChoice {
            player, choices, ..
        } => choices
            .iter()
            .map(|&id| {
                candidate(
                    GameAction::SelectCards { cards: vec![id] },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        WaitingFor::ChooseOneOfBranch {
            player, branches, ..
        } => (0..branches.len())
            .map(|index| {
                candidate(
                    GameAction::ChooseBranch { index },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        WaitingFor::EffectZoneChoice {
            player,
            cards,
            count,
            min_count,
            up_to,
            mass_library_order,
            ..
        } => {
            // CR 401.4: an owner-ordering EffectZoneChoice prompt (mass library order)
            // must enumerate alternate permutations, not only a single combination.
            if mass_library_order.is_some() {
                bounded_select_card_permutations(*player, cards)
            } else {
                let sizes = if *up_to {
                    (*min_count..=*count).collect()
                } else {
                    vec![*count]
                };
                bounded_select_card_candidates(*player, cards, sizes)
            }
        }
        WaitingFor::DrawnThisTurnTopdeckChoice {
            player,
            cards,
            count,
            min_count,
            ..
        } => bounded_select_card_candidates(*player, cards, *min_count..=*count),
        // CR 101.4: Generate all valid per-category permanent assignments.
        WaitingFor::CategoryChoice {
            player,
            eligible_per_category,
            ..
        } => {
            // Generate all valid combinations: one choice per category (or None if empty).
            // For AI simplicity, enumerate the Cartesian product of per-category options.
            let mut all_combos: Vec<Vec<Option<ObjectId>>> = vec![vec![]];
            for category_eligible in eligible_per_category {
                let mut new_combos = Vec::new();
                let options: Vec<Option<ObjectId>> = if category_eligible.is_empty() {
                    vec![None]
                } else {
                    category_eligible.iter().map(|&id| Some(id)).collect()
                };
                for existing in &all_combos {
                    for opt in &options {
                        let mut combo = existing.clone();
                        combo.push(*opt);
                        new_combos.push(combo);
                    }
                }
                all_combos = new_combos;
            }
            // Cap at a reasonable number to avoid combinatorial explosion.
            all_combos.truncate(100);
            all_combos
                .into_iter()
                .map(|choices| {
                    candidate(
                        GameAction::SelectCategoryPermanents { choices },
                        TacticalClass::Selection,
                        Some(*player),
                    )
                })
                .collect()
        }
        // CR 101.4 + CR 707.2: EachPlayerCopyChosen selection — enumerate each
        // single object (copy first only) plus representative first+second pairs
        // when a second object may be chosen. Ordered: index 0 is copied, index 1
        // scales the copy.
        WaitingFor::EachPlayerCopyChosenSelection {
            player,
            eligible,
            min,
            max,
            ..
        } => {
            let mut actions: Vec<CandidateAction> = Vec::new();
            if *min <= 1 {
                for e in eligible {
                    actions.push(candidate(
                        GameAction::SelectTargets {
                            targets: vec![e.clone()],
                        },
                        TacticalClass::Selection,
                        Some(*player),
                    ));
                }
            }
            if *max >= 2 {
                'outer: for first in eligible {
                    for second in eligible {
                        if first == second {
                            continue;
                        }
                        actions.push(candidate(
                            GameAction::SelectTargets {
                                targets: vec![first.clone(), second.clone()],
                            },
                            TacticalClass::Selection,
                            Some(*player),
                        ));
                        // Cap to avoid combinatorial explosion on wide boards.
                        if actions.len() >= 64 {
                            break 'outer;
                        }
                    }
                }
            }
            actions
        }
        WaitingFor::KeepWithinTotalPowerChoice {
            player,
            eligible,
            cap,
            ..
        } => {
            // Offer a few valid kept-subsets within the cap: keep nothing
            // (sacrifice all) and a greedy subset that keeps the most creatures
            // (lowest power first while the running total fits the cap).
            let power = |id: &ObjectId| {
                state
                    .objects
                    .get(id)
                    .and_then(|o| o.power(Reader::Outside))
                    .unwrap_or(0)
            };
            let mut by_power = eligible.clone();
            by_power.sort_by_key(power);
            let mut greedy = Vec::new();
            // CR 107.1b: negative power counts, so the running total is signed and
            // exact (i64, as `arithmetic::sum_exact_i64` adds): later positive powers
            // cancel earlier negative ones even past the i32 limits. The action check
            // (`choose_and_sacrifice_rest::total_power`) sums the same powers exactly
            // and narrows once, so it accepts every subset offered here.
            let mut total = 0i64;
            for id in by_power {
                let next = total.saturating_add(i64::from(power(&id)));
                if next <= i64::from(*cap) {
                    total = next;
                    greedy.push(id);
                }
            }
            let mut keeps: Vec<Vec<ObjectId>> = vec![Vec::new()];
            if !greedy.is_empty() {
                keeps.push(greedy);
            }
            keeps
                .into_iter()
                .map(|kept| {
                    candidate(
                        GameAction::ChooseKeptCreatures { kept },
                        TacticalClass::Selection,
                        Some(*player),
                    )
                })
                .collect()
        }
        WaitingFor::KeepExactPermanentsChoice {
            player,
            eligible,
            required_count,
            ..
        } => {
            // CR 101.4 + CR 701.21a: the first required_count eligible
            // permanents are within min..=max for exact and up-to prompts alike.
            // Enumerate a compact deterministic baseline and leave richer board
            // evaluation to the tactical policy layer.
            let kept = eligible.iter().copied().take(*required_count).collect();
            vec![candidate(
                GameAction::ChooseKeptPermanents { kept },
                TacticalClass::Selection,
                Some(*player),
            )]
        }
        WaitingFor::BetweenGamesSideboard { player, .. } => sideboard_actions(state, *player),
        WaitingFor::NamedChoice {
            player,
            options,
            choice_type,
            source,
            ..
        } => named_choice_actions(
            state,
            *player,
            options,
            choice_type,
            source
                .as_ref()
                .map(|source| source.prompt.display_name.as_str()),
        ),
        // CR 608.2d: every printed guess is a legal candidate. Enumerated
        // uniformly here for legality + server validation; the AI's actual pick
        // is made by a hidden-info determinization pre-emption in
        // `phase-ai::search::choose_action` so it cannot read the committed value.
        WaitingFor::OpponentGuess {
            player, options, ..
        } => options
            .iter()
            .map(|choice| {
                candidate(
                    GameAction::ChooseOption {
                        choice: choice.clone(),
                    },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        // CR 601.2b + CR 701.4a: pre-choice behold type prompt — one ChooseOption
        // per FEASIBLE creature type (options already exclude unpayable types).
        WaitingFor::CostTypeChoice {
            player,
            options,
            choice_type,
            pending_cast: _,
        } => named_choice_actions(state, *player, options, choice_type, None),
        // Alchemy spellbook draft: one candidate per card in the spellbook list.
        WaitingFor::SpellbookDraft {
            player, options, ..
        } => options
            .iter()
            .map(|card| {
                candidate(
                    GameAction::SubmitSpellbookDraft { card: card.clone() },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        WaitingFor::DamageSourceChoice {
            player, options, ..
        } => options
            .iter()
            .copied()
            .map(|source| {
                candidate(
                    GameAction::ChooseDamageSource { source },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        // CR 701.38: Vote — every option is a legal candidate; the AI picks via
        // the standard ChooseOption action. Each remaining vote produces an
        // identical action set (CR 701.38d allows repeats), so emitting one
        // candidate per option is correct: the engine re-enters VoteChoice for
        // each subsequent vote.
        // For `ControllerLabels` (Battlebond friend-or-foe; no explicit CR
        // section), the ACTOR is the spell controller, not the labeled
        // `player`. AI candidate enumeration must tag each `ChooseOption`
        // with the player who is authorized to submit it; otherwise the
        // action gets routed to the wrong AI seat in multiplayer. The
        // `actor` field is always set to the authorized submitter.
        // CR 608.2d + CR 700.3: AI opponent choice for pile separation — offer each
        // candidate opponent as a legal action.
        WaitingFor::SeparatePilesChooseOpponent {
            player, candidates, ..
        } => candidates
            .iter()
            .map(|&opp| {
                candidate(
                    GameAction::ChoosePileOpponent { opponent: opp },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        // CR 700.3 + CR 700.3a: AI partition candidates. The full powerset is
        // exponential, so the set is four heuristics: all-in-A (chooser sees an
        // empty pile B), all-in-B (chooser sees a full pile A), a
        // count-balanced half split, and the value-balanced split from
        // [`balanced_pile_partition`]. The tactical layer re-prices these with
        // real card values (`phase-ai`'s `policies::pile_partition`), which is
        // what actually separates a 5-0 from a 3-2.
        WaitingFor::SeparatePilesPartition {
            player, eligible, ..
        } => {
            let elig: Vec<ObjectId> = eligible.iter().copied().collect();
            let mut variants: Vec<Vec<ObjectId>> = Vec::new();
            variants.push(Vec::new()); // all in pile B
            variants.push(elig.clone()); // all in pile A
            if elig.len() >= 2 {
                let mid = elig.len() / 2;
                variants.push(elig[..mid].to_vec());
            }
            variants.push(balanced_pile_partition(state, &elig));
            // The decision contract matches `SubmitPilePartition` by exact
            // vector equality, so two equal vectors would be two identical
            // contract entries. Dedupe by value, keeping emission order.
            let mut seen: HashSet<Vec<ObjectId>> = HashSet::new();
            variants.retain(|variant| seen.insert(variant.clone()));
            variants
                .into_iter()
                .map(|pile_a| {
                    candidate(
                        GameAction::SubmitPilePartition { pile_a },
                        TacticalClass::Selection,
                        Some(*player),
                    )
                })
                .collect()
        }
        // CR 700.3: AI pile-choice — both sides are legal. The evaluator
        // picks the larger pile by default; the tactical layer can refine.
        WaitingFor::SeparatePilesChoice { player, .. } => vec![
            candidate(
                GameAction::ChoosePile {
                    pile: crate::types::game_state::PileSide::A,
                },
                TacticalClass::Selection,
                Some(*player),
            ),
            candidate(
                GameAction::ChoosePile {
                    pile: crate::types::game_state::PileSide::B,
                },
                TacticalClass::Selection,
                Some(*player),
            ),
        ],
        WaitingFor::AuctionBid {
            player,
            high,
            raise,
            controller,
            ..
        } => {
            let cap = auction_cap(state, *player, *high, *controller);
            let fallback = high.is_none().then_some(0);
            let jump = match raise {
                Some(crate::types::ability::FreeEntry::Number { min, max })
                    if (*min..=*max).contains(&cap) && Some(cap) != fallback =>
                {
                    Some(Some(cap))
                }
                _ => None,
            };
            std::iter::once(fallback)
                .chain(jump)
                .map(|amount| {
                    candidate(
                        GameAction::SubmitBid { amount },
                        TacticalClass::Selection,
                        Some(*player),
                    )
                })
                .collect()
        }
        WaitingFor::VoteChoice {
            options,
            actor,
            player,
            candidate_objects,
            candidate_players,
            withdrawn_candidates,
            ..
        } => {
            let actor = actor.resolve(*player);
            let count = crate::types::game_state::vote_candidate_count(
                candidate_objects,
                candidate_players,
            );
            let mut actions: Vec<_> = if count == 0 {
                // CR 701.38: named vote — each option is a legal ballot.
                options
                    .iter()
                    .map(|opt| {
                        candidate(
                            GameAction::ChooseOption {
                                choice: opt.clone(),
                            },
                            TacticalClass::Selection,
                            Some(actor),
                        )
                    })
                    .collect()
            } else {
                // CR 701.38b: object-pool vote — each candidate object is a
                // legal ballot, submitted by index (disambiguates same-named
                // candidates that the string path cannot). CR 608.2d: a withdrawn
                // candidate is no longer a legal ballot.
                (0..count as u32)
                    .filter(|index| !withdrawn_candidates.contains(index))
                    .map(|candidate_index| {
                        candidate(
                            GameAction::SubmitVoteCandidate { candidate_index },
                            TacticalClass::Selection,
                            Some(actor),
                        )
                    })
                    .collect()
            };
            if crate::types::game_state::VoteRoundState::from_waiting_for(state.waiting_for.clone())
                .is_some_and(|round| round.may_decline_votes())
            {
                actions.push(candidate(
                    GameAction::DecideOptionalEffect { accept: false },
                    TacticalClass::Selection,
                    Some(actor),
                ));
            }
            actions
        }
        WaitingFor::ModeChoice {
            player,
            modal,
            pending_cast,
            unavailable_modes,
        } => {
            let available: Vec<usize> = (0..modal.mode_count)
                .filter(|&i| {
                    !crate::types::game_state::UnavailableMode::contains_index(unavailable_modes, i)
                })
                .collect();
            let actions = if modal.allow_repeat_modes {
                // Build a filtered ModalChoice for sequence generation with repeats.
                let filtered = crate::types::ability::ModalChoice {
                    mode_count: available.len(),
                    min_choices: modal.min_choices,
                    max_choices: modal.max_choices,
                    allow_repeat_modes: true,
                    ..modal.clone()
                };
                crate::game::ability_utils::generate_modal_index_sequences(&filtered)
                    .into_iter()
                    .map(|local_indices| {
                        let indices = local_indices.into_iter().map(|i| available[i]).collect();
                        candidate(
                            GameAction::SelectModes { indices },
                            TacticalClass::Selection,
                            Some(*player),
                        )
                    })
                    .collect()
            } else {
                mode_actions_from_available(
                    *player,
                    &available,
                    modal.min_choices,
                    modal.max_choices,
                )
            };
            // CR 700.2i: For pawprint points-budget modals, prune to budget-legal
            // mode sequences (Σ weight ≤ budget). Index the UNFILTERED `modal`
            // (real indices 0..mode_count). Mutually exclusive with Spree.
            if !modal.mode_pawprints.is_empty() {
                actions
                    .into_iter()
                    .filter(|ca| match &ca.action {
                        GameAction::SelectModes { indices } => {
                            crate::game::ability_utils::pawprint_budget_satisfied(modal, indices)
                        }
                        _ => true,
                    })
                    .collect()
            } else if modal.mode_costs.is_empty() {
                actions
            } else {
                // CR 702.172a: For Spree spells, filter out mode combinations the player
                // cannot afford. Each mode has an additional cost that sums with the base cost.
                let local_probe = casting::PriorityCastProbe::new(state, *player);
                actions
                    .into_iter()
                    .filter(|ca| {
                        let indices = match &ca.action {
                            GameAction::SelectModes { indices } => indices,
                            _ => return true,
                        };
                        let spree_total = indices.iter().fold(
                            crate::types::mana::ManaCost::zero(),
                            |acc, &idx| {
                                crate::game::restrictions::add_mana_cost(
                                    &acc,
                                    &modal.mode_costs[idx],
                                )
                            },
                        );
                        let total = crate::game::restrictions::add_mana_cost(
                            &pending_cast.cost,
                            &spree_total,
                        );
                        casting::can_pay_cost_after_auto_tap_with_probe(
                            local_probe.state(),
                            *player,
                            pending_cast.object_id,
                            &total,
                            Some(&local_probe),
                        )
                    })
                    .collect()
            }
        }
        WaitingFor::AbilityModeChoice {
            player,
            modal,
            unavailable_modes,
            is_activated,
            ..
        } => {
            let available: Vec<usize> = (0..modal.mode_count)
                .filter(|&i| {
                    !crate::types::game_state::UnavailableMode::contains_index(unavailable_modes, i)
                })
                .collect();
            let actions = if modal.allow_repeat_modes {
                // Build a filtered ModalChoice for sequence generation with repeats.
                let filtered = crate::types::ability::ModalChoice {
                    mode_count: available.len(),
                    min_choices: modal.min_choices,
                    max_choices: modal.max_choices,
                    allow_repeat_modes: true,
                    ..modal.clone()
                };
                crate::game::ability_utils::generate_modal_index_sequences(&filtered)
                    .into_iter()
                    .map(|local_indices| {
                        // Map local indices back to original mode indices.
                        let indices = local_indices.into_iter().map(|i| available[i]).collect();
                        candidate(
                            GameAction::SelectModes { indices },
                            TacticalClass::Selection,
                            Some(*player),
                        )
                    })
                    .collect()
            } else {
                mode_actions_from_available(
                    *player,
                    &available,
                    modal.min_choices,
                    modal.max_choices,
                )
            };
            // CR 700.2i: For pawprint points-budget modals, prune to budget-legal
            // mode sequences. Index the UNFILTERED `modal` (real indices
            // 0..mode_count). No-op for non-pawprint modals.
            let mut actions = if modal.mode_pawprints.is_empty() {
                actions
            } else {
                actions
                    .into_iter()
                    .filter(|ca| match &ca.action {
                        GameAction::SelectModes { indices } => {
                            crate::game::ability_utils::pawprint_budget_satisfied(modal, indices)
                        }
                        _ => true,
                    })
                    .collect()
            };
            // CR 602.2b: An activated modal ability can be cancelled at the mode-choice
            // sub-step (see engine.rs). Surfacing CancelCast here feeds BOTH the AI search
            // and the multiplayer exact-legal-actions gate (candidate_actions_broad flows
            // through candidate_actions → validated_candidate_actions → flat_priority_actions
            // → legal_actions_full), so a human in MP can submit cancel. Triggered modal
            // abilities (CR 603.3c) must choose a mode — no cancel.
            if *is_activated {
                actions.push(candidate(
                    GameAction::CancelCast,
                    TacticalClass::Pass,
                    Some(*player),
                ));
            }
            actions
        }
        WaitingFor::ConniveDiscard {
            player,
            count,
            cards,
            ..
        }
        | WaitingFor::DiscardToHandSize {
            player,
            count,
            cards,
        } => bounded_select_card_candidates(*player, cards, [*count]),
        WaitingFor::DiscardChoice {
            player,
            count,
            cards,
            up_to,
            min_count,
            unless_filter,
            source_id,
            ..
        } => {
            // CR 701.9b: the discarding player chooses the cards. When up_to,
            // generate combinations for every size min_count..=count: the
            // floor is 0 for "up to N" / "any number" (CR 107.1c: "any number"
            // includes zero) and 1 for the card's own "one or more" wording.
            let sizes = if *up_to {
                (*min_count..=*count).collect()
            } else {
                vec![*count]
            };
            let mut actions = bounded_select_card_candidates(*player, cards, sizes);
            // CR 608.2c: "discard N unless you discard a [type]" — also generate
            // single-card selections for cards matching the unless filter.
            // Guard: skip when count == 1, since combinations already covers all singles.
            if *count > 1 && !*up_to {
                if let Some(filter) = unless_filter {
                    let ctx = crate::game::filter::FilterContext::from_source(state, *source_id);
                    for &card_id in cards {
                        if crate::game::filter::matches_target_filter(state, card_id, filter, &ctx)
                        {
                            actions.push(candidate(
                                GameAction::SelectCards {
                                    cards: vec![card_id],
                                },
                                TacticalClass::Selection,
                                Some(*player),
                            ));
                        }
                    }
                }
            }
            actions
        }
        // Turtle Team-Up hero-choice: the same SelectCards combinations as a
        // discard (all valid sizes when up_to). No unless-filter shape.
        WaitingFor::HeroEventChoice {
            player,
            count,
            cards,
            up_to,
            min,
            ..
        } => {
            let sizes = if *up_to {
                (*min..=*count).collect()
            } else {
                vec![*count]
            };
            bounded_select_card_candidates(*player, cards, sizes)
        }
        // CR 601.2b: one candidate per option the prompt actually presents.
        // `optional_cost_options` is the shared authority for the index domain,
        // so candidate enumeration cannot disagree with the handler's
        // bounds check about how many answers exist.
        WaitingFor::OptionalCostChoice { player, cost, .. } => (0
            ..crate::game::casting_costs::optional_cost_options(cost).len())
            .map(|index| {
                candidate(
                    GameAction::DecideOptionalCost { index },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        // CR 702.47a–e: splice another eligible card onto the spell, or finish.
        WaitingFor::SpliceOffer {
            player, eligible, ..
        } => {
            let mut actions = vec![candidate(
                GameAction::RespondToSpliceOffer { card: None },
                TacticalClass::Selection,
                Some(*player),
            )];
            actions.extend(eligible.iter().map(|&card| {
                candidate(
                    GameAction::RespondToSpliceOffer { card: Some(card) },
                    TacticalClass::Selection,
                    Some(*player),
                )
            }));
            actions
        }
        // CR 107.4f + CR 601.2f: Every mana-or-life vector is a distinct
        // payment route. Generate all structurally available combinations so
        // the legality filter can retain every fully payable route.
        WaitingFor::PhyrexianPayment { player, shards, .. } => {
            use crate::types::game_state::{ShardChoice, ShardOptions};
            let mut routes = vec![Vec::with_capacity(shards.len())];
            for shard in shards {
                match shard.options {
                    ShardOptions::ManaOnly => {
                        routes
                            .iter_mut()
                            .for_each(|route| route.push(ShardChoice::PayMana));
                    }
                    ShardOptions::LifeOnly => {
                        routes
                            .iter_mut()
                            .for_each(|route| route.push(ShardChoice::PayLife));
                    }
                    ShardOptions::ManaOrLife => {
                        let mut mana_routes = routes.clone();
                        routes
                            .iter_mut()
                            .for_each(|route| route.push(ShardChoice::PayLife));
                        mana_routes
                            .iter_mut()
                            .for_each(|route| route.push(ShardChoice::PayMana));
                        routes.extend(mana_routes);
                    }
                }
            }
            routes
                .into_iter()
                .map(|choices| {
                    candidate(
                        GameAction::SubmitPhyrexianChoices { choices },
                        TacticalClass::Selection,
                        Some(*player),
                    )
                })
                .collect()
        }
        // CR 601.2b: Defiler cycle — accept or decline life payment for mana reduction.
        WaitingFor::DefilerPayment { player, .. } => vec![
            candidate(
                GameAction::DecideOptionalCost { index: 0 },
                TacticalClass::Selection,
                Some(*player),
            ),
            candidate(
                GameAction::DecideOptionalCost { index: 1 },
                TacticalClass::Selection,
                Some(*player),
            ),
        ],
        // CR 601.2f: one candidate per engine-authored representative order.
        // The engine already proved that every distinct locked total cost is
        // reachable by exactly one of these, so there is no size-based
        // synthetic fallback to add here — enumerating more permutations would
        // only hand the search duplicate outcomes to evaluate.
        WaitingFor::OrderCostReductions {
            player, outcomes, ..
        } => outcomes
            .iter()
            .map(|outcome| {
                candidate(
                    GameAction::OrderCostReductions {
                        order: outcome.order.clone(),
                        hybrid_announcement: outcome.hybrid_announcement.clone(),
                    },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        // CR 118.3 + CR 601.2b + CR 605.3b: AI selects objects to pay a cost.
        // Single-object RemoveCounter chooses one source per candidate;
        // from-among RemoveCounter, Sacrifice, and optional zone-exile costs
        // honor the [min, max] range;
        // every other kind selects exactly `count` objects.
        WaitingFor::PayCost {
            player,
            kind:
                PayCostKind::RemoveCounter {
                    selection: CounterCostSelection::SingleObject,
                    ..
                },
            choices,
            ..
        } => choices
            .iter()
            .map(|id| {
                candidate(
                    GameAction::SelectCards { cards: vec![*id] },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        WaitingFor::PayCost {
            player,
            kind:
                PayCostKind::RemoveCounter {
                    selection: CounterCostSelection::AmongObjects,
                    counter_type,
                    count: counter_count,
                    ..
                },
            choices,
            ..
        } => remove_counter_cost_distribution_candidate(
            state,
            *player,
            choices,
            counter_type,
            *counter_count,
        ),
        WaitingFor::PayCost {
            player,
            kind: PayCostKind::Sacrifice,
            choices,
            count,
            resume: CostResume::ManaAbility { .. },
            ..
        } => bounded_select_card_candidates(*player, choices, [*count]),
        WaitingFor::PayCost {
            player,
            kind: kind @ (PayCostKind::Sacrifice | PayCostKind::ExileFromZone { .. }),
            choices,
            count,
            min_count,
            resume,
        } => pay_cost_select_card_candidates(
            state,
            *player,
            kind,
            resume,
            choices,
            *min_count..=*count,
        ),
        // CR 601.2f + CR 208.1: The aggregate Crew/Saddle/Teamwork tap cost is
        // paid by ANY creature subset whose summed current power satisfies the
        // advertised comparator — not a fixed cardinality. Enumerate minimal-cover
        // subsets (mirroring crew/saddle) so the AI/MP legal-action set offers
        // them; measure each creature via the same current-power authority, and
        // evaluate acceptance through the same `satisfied_by` the payment
        // validator uses, so all three seams agree. The `Fixed`/`VariableX`/
        // `AnyNumber` forms are handled by the range arm immediately below.
        WaitingFor::PayCost {
            player,
            kind:
                PayCostKind::TapCreatures {
                    mode: TapCreaturesSelectionMode::Aggregate(aggregate),
                    ..
                },
            choices,
            ..
        } => minimal_power_subset_candidates(
            state,
            *player,
            choices,
            |total| aggregate.satisfied_by(total),
            crate::game::casting_costs::tap_creature_power_contribution,
            |cards| GameAction::SelectCards { cards },
        ),
        // CR 107.3a + CR 118.3: mirror the Sacrifice/ExileFromZone arm above — the
        // Fixed/VariableX/AnyNumber tap-creatures forms select any count in [min_count, count]
        // (a fixed requirement has min_count == count, degenerating to the single
        // exact-count candidate unchanged). Without this arm the AI can only ever
        // consider tapping every eligible creature for an X-sentinel cost, never a
        // smaller announced X.
        WaitingFor::PayCost {
            player,
            kind:
                PayCostKind::TapCreatures {
                    mode:
                        TapCreaturesSelectionMode::Fixed
                        | TapCreaturesSelectionMode::VariableX
                        | TapCreaturesSelectionMode::AnyNumber,
                    ..
                },
            choices,
            count,
            min_count,
            resume,
        } => {
            // CR 601.2g + CR 601.2h: the AI plans its mana-ability payments, so
            // it doesn't spend a creature held for the spell's deferred tap cost.
            let choices: Vec<ObjectId> = choices
                .iter()
                .copied()
                .filter(|&id| {
                    !matches!(resume, CostResume::ManaAbility { .. })
                        || !crate::game::restrictions::payment_tap_reserved(state, id)
                })
                .collect();
            // CR 107.1c: every legal number of creatures shares the candidate cap,
            // the largest first, so a wide board can't crowd out the large payments.
            let largest = (*count).min(choices.len());
            let sizes = (largest >= *min_count)
                .then_some(largest)
                .into_iter()
                .chain(*min_count..largest);
            filtered_select_card_candidates(*player, &choices, sizes, |_| true)
        }
        // CR 117.1 + CR 601.2b: Aggregate-threshold "exile any number" cost
        // (Baron Helmut Zemo's Boast). The threshold is satisfied by ANY chosen
        // subset whose summed `property` meets the comparator, so enumerate
        // minimal-cover subsets (mirroring the Crew/Saddle aggregate-tap path)
        // rather than a fixed-cardinality selection. `minimal_power_subset_candidates`
        // is sum-based, so this arm handles the `Sum` aggregate (the only shape in
        // the corpus); other aggregate functions fall through to the generic arm.
        WaitingFor::PayCost {
            player,
            kind:
                PayCostKind::ExileAggregate {
                    function: crate::types::ability::AggregateFunction::Sum,
                    property,
                    comparator,
                    value,
                    ..
                },
            choices,
            ..
        } => {
            let property = *property;
            minimal_power_subset_candidates(
                state,
                *player,
                choices,
                |total| comparator.evaluate(total, *value),
                move |state, id| {
                    crate::game::quantity::aggregate_property_over(
                        state,
                        &[id],
                        crate::types::ability::AggregateFunction::Sum,
                        property,
                    )
                },
                |cards| GameAction::SelectCards { cards },
            )
        }
        // CR 701.20a: A shared-quality reveal ("two cards that share a color")
        // offers only selections the payment validator accepts.
        // CR 701.20a: The AI must consider the full eligible pool, not just the
        // first SELECTION_POOL_CAP cards. Group by shared quality value first,
        // then enumerate combinations within each qualifying group so legal pairs
        // beyond the pool boundary are not omitted.
        WaitingFor::PayCost {
            player,
            kind: PayCostKind::Reveal {
                shared_quality: Some(quality),
            },
            choices,
            count,
            ..
        } => {
            // Group eligible cards by each quality value they have.
            // A card can belong to multiple groups (e.g., a multicolor card).
            // We need combinations of `count` cards that share at least one quality value.
            // Approach: find the largest qualifying groups and enumerate combinations within them.

            // `count` is `&usize` because we match on a reference to `WaitingFor::PayCost`
            let count = *count;
            if choices.len() < count {
                return Vec::new();
            }

            // Build mapping from quality value -> list of card IDs that have that value.
            // Use BTreeMap for stable iteration order so candidate generation is
            // deterministic across runs.
            let mut value_to_cards: std::collections::BTreeMap<String, Vec<ObjectId>> =
                std::collections::BTreeMap::new();
            for &id in choices {
                let Some(obj) = state.objects.get(&id) else {
                    continue;
                };
                let values = crate::game::filter::object_shared_quality_values_public(
                    obj,
                    quality,
                    &state.all_creature_types,
                );
                for value in values {
                    value_to_cards.entry(value).or_default().push(id);
                }
            }

            // Filter to qualifying groups (those with at least `count` cards) and
            // collect them in stable order.
            let qualifying_groups: Vec<_> = value_to_cards
                .into_iter()
                .filter(|(_, _cards)| _cards.len() >= count)
                .collect();

            if qualifying_groups.is_empty() {
                return Vec::new();
            }

            // Allocate the SELECTION_CANDIDATE_CAP budget fairly across qualifying
            // groups so a single large group cannot consume the entire cap before
            // later groups contribute candidates. Give each group a base share, then
            // distribute remaining slots round-robin by group size (largest first).
            let num_groups = qualifying_groups.len();
            let base_share = SELECTION_CANDIDATE_CAP / num_groups;
            let mut remaining = SELECTION_CANDIDATE_CAP % num_groups;

            // Sort groups by size descending for fair remainder distribution.
            let mut groups_by_size = qualifying_groups.clone();
            groups_by_size.sort_by_key(|b| std::cmp::Reverse(b.1.len()));

            let mut per_group_cap: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();
            for (value, _cards) in &groups_by_size {
                let mut cap = base_share;
                if remaining > 0 {
                    cap += 1;
                    remaining -= 1;
                }
                // Ensure at least 1 slot per qualifying group.
                per_group_cap.insert(value.clone(), cap.max(1));
            }

            let mut all_combos = Vec::new();
            for (value, cards_with_value) in qualifying_groups {
                let group_cap = *per_group_cap.get(&value).unwrap_or(&1);
                if all_combos.len() >= SELECTION_CANDIDATE_CAP {
                    break;
                }
                // Enumerate combinations within this group using the full group as the pool.
                // The pool cap (SELECTION_POOL_CAP) must not be applied here — a legal
                // combination beyond the first 12 cards of a qualifying group would
                // otherwise be omitted. Combinatorial blowup is prevented because
                // bounded_combinations_for_sizes stops recursion as soon as the output budget
                // (group_cap) is reached while keeping the full eligible pool.
                let group_combos = bounded_combinations_for_sizes(
                    &cards_with_value,
                    [count],
                    cards_with_value.len(),
                    group_cap,
                );
                for combo in group_combos {
                    if all_combos.len() >= SELECTION_CANDIDATE_CAP {
                        break;
                    }
                    all_combos.push(combo);
                }
            }

            all_combos
                .into_iter()
                .map(|combo| {
                    candidate(
                        GameAction::SelectCards { cards: combo },
                        TacticalClass::Selection,
                        Some(*player),
                    )
                })
                .collect()
        }
        WaitingFor::PayCost {
            player,
            kind,
            choices,
            count,
            resume,
            ..
        } => pay_cost_select_card_candidates(state, *player, kind, resume, choices, [*count]),
        // CR 601.2h: AI selects a branch of a disjunctive activation cost.
        WaitingFor::ActivationCostOneOfChoice {
            player,
            costs,
            pending_cast,
        } => costs
            .iter()
            .enumerate()
            .filter(|(_, cost)| {
                casting::activation_one_of_branch_payable(state, *player, pending_cast, cost)
            })
            .map(|(i, _)| {
                candidate(
                    GameAction::ChooseActivationCostBranch { index: i },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        // CR 701.68a: AI selects exactly one creature to put N -1/-1 counters on as cost.
        WaitingFor::BlightChoice {
            player,
            counters,
            creatures,
            ..
        }
        | WaitingFor::UnlessBlightChoice {
            player,
            counters,
            creatures,
            ..
        } => {
            let eligible =
                crate::game::effects::blight::eligible_blight_creatures(state, *player, *counters);
            creatures
                .iter()
                .filter(|id| eligible.contains(id))
                .map(|id| {
                    candidate(
                        GameAction::SelectCards { cards: vec![*id] },
                        TacticalClass::Selection,
                        Some(*player),
                    )
                })
                .chain(
                    matches!(state.waiting_for, WaitingFor::UnlessBlightChoice { .. }).then(|| {
                        candidate(
                            GameAction::PayUnlessCost { pay: false },
                            TacticalClass::Selection,
                            Some(*player),
                        )
                    }),
                )
                .collect()
        }
        WaitingFor::CollectEvidenceChoice {
            player,
            minimum_mana_value,
            cards,
            resume,
        } => {
            // CR 601.2h: a cast's evidence prompt offers only the selections its payment accepts.
            let check = match resume.as_ref() {
                CollectEvidenceResume::Casting { pending_cast, .. } => {
                    match crate::game::casting_costs::SpellSelectionCheck::moving(
                        state,
                        *player,
                        pending_cast,
                    ) {
                        Ok(check) => check,
                        Err(_) => return Vec::new(),
                    }
                }
                CollectEvidenceResume::Effect { .. }
                | CollectEvidenceResume::Resolution { .. }
                | CollectEvidenceResume::ManaAbility { .. } => None,
            };
            let select = |cards: Vec<ObjectId>| {
                candidate(
                    GameAction::SelectCards { cards },
                    TacticalClass::Selection,
                    Some(*player),
                )
            };
            match check {
                Some(check) => {
                    let is_legal = |selection: &[ObjectId]| {
                        crate::game::effects::collect_evidence::total_mana_value(state, selection)
                            >= *minimum_mana_value
                            && check.keeps_companions_payable(selection)
                    };
                    // The capped enumerator reads only the first prompt cards, so the
                    // authority's own selection leads whenever one exists.
                    let witness = check
                        .evidence_beside_companions(*minimum_mana_value)
                        .map(|freed| {
                            cards
                                .iter()
                                .copied()
                                .filter(|id| freed.contains(id))
                                .collect::<Vec<_>>()
                        })
                        .filter(|selection| is_legal(selection))
                        .map(select);
                    let enumerated =
                        filtered_select_card_candidates(*player, cards, 1..=cards.len(), is_legal);
                    witness
                        .clone()
                        .into_iter()
                        .chain(enumerated.into_iter().filter(|candidate| {
                            witness
                                .as_ref()
                                .is_none_or(|witness| witness.action != candidate.action)
                        }))
                        .take(SELECTION_CANDIDATE_CAP)
                        .collect()
                }
                None => collect_evidence_candidate_combos(state, cards, *minimum_mana_value)
                    .into_iter()
                    .map(select)
                    .collect(),
            }
        }
        WaitingFor::HarmonizeTapChoice {
            player,
            eligible_creatures,
            ..
        } => {
            let mut actions = vec![candidate(
                GameAction::HarmonizeTap { creature_id: None },
                TacticalClass::Pass,
                Some(*player),
            )];
            for &cid in eligible_creatures {
                actions.push(candidate(
                    GameAction::HarmonizeTap {
                        creature_id: Some(cid),
                    },
                    TacticalClass::Selection,
                    Some(*player),
                ));
            }
            actions
        }
        WaitingFor::MultiTargetSelection {
            player,
            legal_targets,
            min_targets,
            max_targets,
            ..
        } => bounded_select_card_candidates(*player, legal_targets, *min_targets..=*max_targets),
        WaitingFor::CastOffer {
            player,
            kind: CastOfferKind::Adventure { object_id, .. },
        } => [true, false]
            .into_iter()
            // CR 716.3a: A cast offer may expose only faces whose own
            // characteristics make them castable. This matters for land-front
            // Adventure cards, whose normal face cannot be cast as a spell.
            .filter(|&creature| {
                casting::can_cast_adventure_face_now(state, *player, *object_id, creature)
            })
            .map(|creature| {
                candidate(
                    GameAction::ChooseAdventureFace { creature },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        // CR 712.8b-c / CR 709.3-3a: a face election exposes only faces whose
        // own characteristics can be cast. Ordinary MDFC land/spell prompts
        // retain both actions. A resolution-owned prompt, however, exposes
        // only faces the exact temporary permission can still cast — plus,
        // under a Play election, the land face when it can be played now
        // (CR 701.18b + CR 712.9); the handler independently enforces the
        // same policy for forged direct submissions.
        WaitingFor::ModalFaceChoice {
            player,
            object_id,
            card_id,
            ..
        } => {
            let resolution_permission =
                crate::game::casting::current_resolution_cast_permission_index(
                    state, *player, *object_id, *card_id,
                );
            let legal_faces = resolution_permission.and_then(|index| {
                state
                    .objects
                    .get(object_id)
                    .and_then(|object| object.casting_permissions.get(index.0))
                    .and_then(|permission| match permission {
                        crate::types::ability::CastingPermission::ExileWithAltCost {
                            resolution_cleanup: Some(cleanup),
                            ..
                        } => Some(
                            crate::game::casting::resolution_face_legality_for_current_permission(
                                state,
                                *player,
                                *object_id,
                                &cleanup.face_policy,
                                index,
                            ),
                        ),
                        _ => None,
                    })
            });
            let filtered_spell_choice = resolution_permission.is_none()
                && crate::game::casting::spell_face_choice_is_filtered(state, *object_id);
            let mut actions: Vec<_> = [false, true]
                .into_iter()
                .filter(|back_face| {
                    legal_faces.is_none_or(|faces| faces.face(*back_face).is_some())
                        && (!filtered_spell_choice
                            || crate::game::casting::spell_face_is_castable(
                                state,
                                *player,
                                *object_id,
                                crate::game::casting::ModalCardFace::from_back_face(*back_face),
                            ))
                })
                .map(|back_face| {
                    candidate(
                        GameAction::ChooseModalFace { back_face },
                        TacticalClass::Selection,
                        Some(*player),
                    )
                })
                .collect();
            // A resolution-owned face election is pre-announcement, but it is
            // still an elected cast transaction.  Surface its exact CancelCast
            // authority; ordinary modal land/spell prompts intentionally have
            // no such permission and remain uncancellable here.
            if resolution_permission.is_some() {
                actions.push(candidate(
                    GameAction::CancelCast,
                    TacticalClass::Pass,
                    Some(*player),
                ));
            }
            actions
        }
        // CR 118.9: Alternative-cast prompt — surface both cost paths
        // uniformly across all keywords. The keyword discriminator lives on the
        // waiting state; the action shape is identical.
        WaitingFor::AlternativeCastChoice { player, .. } => {
            let mut actions = vec![
                candidate(
                    GameAction::ChooseAlternativeCast {
                        choice: crate::types::actions::AlternativeCastDecision::Alternative,
                    },
                    TacticalClass::Selection,
                    Some(*player),
                ),
                candidate(
                    GameAction::ChooseAlternativeCast {
                        choice: crate::types::actions::AlternativeCastDecision::Normal,
                    },
                    TacticalClass::Selection,
                    Some(*player),
                ),
            ];
            // CR 719.3 + CR 608.2g: the prototype choice of a cast made during a
            // resolution can also be declined, like the face choice above.
            if crate::game::casting::resolution_owned_election_permission(state, &state.waiting_for)
                .is_some()
            {
                actions.push(candidate(
                    GameAction::CancelCast,
                    TacticalClass::Pass,
                    Some(*player),
                ));
            }
            actions
        }
        // CR 702.140c + CR 731.2a: Mutate merge — the controller chooses whether
        // the mutating spell goes on top of or under the target creature. Both
        // sides are always legal options.
        WaitingFor::MutateMergeChoice { player, .. } => vec![
            candidate(
                GameAction::ChooseMutateMergeSide {
                    side: crate::game::merge::MergeSide::Top,
                },
                TacticalClass::Selection,
                Some(*player),
            ),
            candidate(
                GameAction::ChooseMutateMergeSide {
                    side: crate::game::merge::MergeSide::Bottom,
                },
                TacticalClass::Selection,
                Some(*player),
            ),
        ],
        // CR 702.99a: Cipher encode — encode on each legal host creature, or
        // decline (`creature: None`, card → graveyard).
        WaitingFor::CipherEncodeChoice {
            player, creatures, ..
        } => std::iter::once(candidate(
            GameAction::CipherEncode { creature: None },
            TacticalClass::Selection,
            Some(*player),
        ))
        .chain(creatures.iter().map(|id| {
            candidate(
                GameAction::CipherEncode {
                    creature: Some(*id),
                },
                TacticalClass::Selection,
                Some(*player),
            )
        }))
        .collect(),
        WaitingFor::CastingVariantChoice {
            player, options, ..
        } => options
            .iter()
            .enumerate()
            .map(|(index, _)| {
                candidate(
                    GameAction::ChooseCastingVariant { index },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        WaitingFor::ChoosePermanentTypeSlot {
            player,
            available_slots,
            ..
        } => available_slots
            .iter()
            .map(|slot| {
                candidate(
                    GameAction::ChoosePermanentTypeSlot { slot: *slot },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        WaitingFor::ResolutionOptionalPaymentChoice { player, costs, .. } => {
            std::iter::once(candidate(
                GameAction::ChooseResolutionOptionalPaymentBranch {
                    choice: ResolutionOptionalPaymentChoice::Decline,
                },
                TacticalClass::Utility,
                Some(*player),
            ))
            .chain(costs.iter().map(|option| {
                candidate(
                    GameAction::ChooseResolutionOptionalPaymentBranch {
                        choice: ResolutionOptionalPaymentChoice::Pay {
                            index: option.index,
                        },
                    },
                    TacticalClass::Utility,
                    Some(*player),
                )
            }))
            .collect()
        }
        WaitingFor::OptionalEffectChoice { .. }
        | WaitingFor::OpponentMayChoice { .. }
        | WaitingFor::TributeChoice { .. } => {
            vec![
                candidate(
                    GameAction::DecideOptionalEffect { accept: true },
                    TacticalClass::Utility,
                    state.waiting_for.acting_player(),
                ),
                candidate(
                    GameAction::DecideOptionalEffect { accept: false },
                    TacticalClass::Utility,
                    state.waiting_for.acting_player(),
                ),
            ]
        }
        WaitingFor::PairChoice {
            player, choices, ..
        } => choices
            .iter()
            .map(|&partner| {
                candidate(
                    GameAction::ChoosePair {
                        partner: Some(partner),
                    },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .chain(std::iter::once(candidate(
                GameAction::ChoosePair { partner: None },
                TacticalClass::Selection,
                Some(*player),
            )))
            .collect(),
        // Un-card (no CR entry) + CR 118.12a: a TIMED spoken payment (Toy
        // Boat's "Say \"Toy Boat\" quickly") is paid by host-stamped
        // `GameAction::SayPhrase` observations. Offer the next saying and the
        // explicit decline. The projected saying is a pure function of state —
        // it never reads a clock, so the payload (and its interaction action
        // id) is identical on every read and the projection runs on hosts with
        // no `std` clock (browser WASM). `at_ms` is a placeholder: the
        // authoritative submission boundary stamps the instant the action is
        // submitted (`GameAction::stamped_by_host`). The sequence continues
        // from the last ACCEPTED one, not from the count of sayings, so a
        // number skipped by a lost attempt never makes the next saying stale.
        WaitingFor::UnlessPayment { player, cost, .. }
            if crate::game::un_actions::is_timed_saying(cost) =>
        {
            let payment = state.say_payment.as_ref();
            let payment_id = payment.map_or(0, |p| p.id);
            let next_seq = payment
                .and_then(|p| p.last_seq)
                .map_or(1, |seq| seq.saturating_add(1));
            vec![
                candidate(
                    GameAction::SayPhrase {
                        payment: payment_id,
                        seq: next_seq,
                        at_ms: 0,
                        report: SayPhraseReport::Saying,
                    },
                    TacticalClass::Selection,
                    Some(*player),
                ),
                candidate(
                    GameAction::PayUnlessCost { pay: false },
                    TacticalClass::Selection,
                    Some(*player),
                ),
            ]
        }
        // CR 118.12: "Counter unless pays" — opponent chooses pay or decline.
        WaitingFor::UnlessPayment { player, .. } => {
            let mut answers = vec![candidate(
                GameAction::PayUnlessCost { pay: true },
                TacticalClass::Selection,
                Some(*player),
            )];
            // CR 702.24a: a repeated payment already begun only continues.
            if !crate::game::engine_payment_choices::awaits_payment_continuation(state) {
                answers.push(candidate(
                    GameAction::PayUnlessCost { pay: false },
                    TacticalClass::Selection,
                    Some(*player),
                ));
            }
            answers
        }
        // CR 118.12a: Disjunctive unless-cost — paying player chooses **which**
        // sub-cost (by index) or declines all. One `ChooseUnlessCostBranch`
        // candidate per sub-cost plus one `UnlessCostBranch::Decline`.
        WaitingFor::UnlessPaymentChooseCost { player, costs, .. } => {
            use crate::types::actions::UnlessCostBranch;
            let mut out = Vec::with_capacity(costs.len() + 1);
            for idx in 0..costs.len() {
                out.push(candidate(
                    GameAction::ChooseUnlessCostBranch {
                        choice: UnlessCostBranch::Pay { index: idx },
                    },
                    TacticalClass::Selection,
                    Some(*player),
                ));
            }
            out.push(candidate(
                GameAction::ChooseUnlessCostBranch {
                    choice: UnlessCostBranch::Decline,
                },
                TacticalClass::Selection,
                Some(*player),
            ));
            out
        }
        // CR 508.1d + CR 509.1c: Combat tax — active player (attacks) or defending
        // player (blocks) chooses to pay the locked-in aggregate cost or decline
        // (dropping the taxed creatures from the declaration).
        WaitingFor::CombatTaxPayment { player, .. } => {
            vec![
                candidate(
                    GameAction::PayCombatTax { accept: true },
                    TacticalClass::Selection,
                    Some(*player),
                ),
                candidate(
                    GameAction::PayCombatTax { accept: false },
                    TacticalClass::Selection,
                    Some(*player),
                ),
            ]
        }
        // CR 702.21a: Ward discard cost — choose a card from hand.
        WaitingFor::WardDiscardChoice { player, cards, .. } => {
            if cards.is_empty() {
                // No cards to discard — empty selection signals inability to pay.
                vec![candidate(
                    GameAction::SelectCards { cards: vec![] },
                    TacticalClass::Selection,
                    Some(*player),
                )]
            } else {
                cards
                    .iter()
                    .map(|&card| {
                        candidate(
                            GameAction::SelectCards { cards: vec![card] },
                            TacticalClass::Selection,
                            Some(*player),
                        )
                    })
                    .collect()
            }
        }
        // CR 702.21a: Ward may require either one permanent or an
        // aggregate-power set. The
        // aggregate form uses the same deterministic,
        // non-combinatorial threshold witness exposed to the interaction
        // contract, so AI and human progress detection cannot disagree.
        WaitingFor::WardSacrificeChoice {
            player,
            permanents,
            min_total_power,
            ..
        } => {
            if permanents.is_empty() {
                vec![candidate(
                    GameAction::SelectCards { cards: vec![] },
                    TacticalClass::Selection,
                    Some(*player),
                )]
            } else if let Some(threshold) = min_total_power {
                power_threshold_witness(state, permanents, *threshold)
                    .map(|cards| {
                        vec![candidate(
                            GameAction::SelectCards { cards },
                            TacticalClass::Selection,
                            Some(*player),
                        )]
                    })
                    .unwrap_or_default()
            } else {
                permanents
                    .iter()
                    .map(|&perm| {
                        candidate(
                            GameAction::SelectCards { cards: vec![perm] },
                            TacticalClass::Selection,
                            Some(*player),
                        )
                    })
                    .collect()
            }
        }
        // CR 118.12: Unless bounce cost — choose a permanent to return to hand.
        WaitingFor::UnlessBounceChoice {
            player, permanents, ..
        } => {
            if permanents.is_empty() {
                vec![candidate(
                    GameAction::SelectCards { cards: vec![] },
                    TacticalClass::Selection,
                    Some(*player),
                )]
            } else {
                permanents
                    .iter()
                    .map(|&perm| {
                        candidate(
                            GameAction::SelectCards { cards: vec![perm] },
                            TacticalClass::Selection,
                            Some(*player),
                        )
                    })
                    .collect()
            }
        }
        // CR 704.5j: Choose which legend to keep.
        WaitingFor::ChooseLegend {
            player, candidates, ..
        } => candidates
            .iter()
            .map(|&keep| {
                candidate(
                    GameAction::ChooseLegend { keep },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        // CR 903.9a: Commander owner may return it to the command zone.
        WaitingFor::CommanderZoneChoice { player, .. } => [true, false]
            .into_iter()
            .map(|accept| {
                candidate(
                    GameAction::DecideOptionalEffect { accept },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        // CR 310.11 + CR 704.5x: controller chooses a new protector.
        WaitingFor::BattleProtectorChoice {
            player, candidates, ..
        } => candidates
            .iter()
            .map(|&protector| {
                candidate(
                    GameAction::ChooseBattleProtector { protector },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        // CR 701.54a: Choose a ring-bearer from candidate creatures.
        WaitingFor::ChooseRingBearer { player, candidates } => candidates
            .iter()
            .map(|&target| {
                candidate(
                    GameAction::ChooseRingBearer { target },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        // CR 709.5f-g: Choose which door (half) of the targeted Room to
        // lock/unlock — one candidate per offered (operation, door) pair so AI
        // games never soft-lock on the door-choice prompt.
        WaitingFor::ChooseRoomDoor {
            player,
            object_id,
            options,
        } => options
            .iter()
            .map(|&(op, door)| {
                candidate(
                    GameAction::ChooseRoomDoor {
                        object_id: *object_id,
                        op,
                        door,
                    },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        // CR 701.49a: Choose which dungeon to venture into.
        WaitingFor::ChooseDungeon { player, options } => options
            .iter()
            .map(|option| {
                candidate(
                    GameAction::ChooseDungeon {
                        dungeon: option.dungeon,
                    },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        // CR 309.5a: Choose which room to advance to at a branch point.
        WaitingFor::ChooseDungeonRoom {
            player, options, ..
        } => options
            .iter()
            .map(|option| {
                candidate(
                    GameAction::ChooseDungeonRoom {
                        room_index: option.index,
                    },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        WaitingFor::SpecializeColor {
            player, options, ..
        } => options
            .iter()
            .map(|&color| {
                candidate(
                    GameAction::ChooseSpecializeColor { color },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        // CR 702.106a / CR 702.106f: Secret agenda names are one atomic answer.
        WaitingFor::SecretAgendaChoice {
            player, name_count, ..
        } => {
            let mut seen = HashSet::new();
            let names: Vec<String> = card_name_choice_candidates(state, *player, None)
                .into_iter()
                .chain(state.all_card_names.iter().cloned())
                .filter(|name| seen.insert(name.to_lowercase()))
                .take(usize::from(*name_count))
                .collect();
            if names.len() == usize::from(*name_count) {
                vec![candidate(
                    GameAction::ChooseSecretAgendaNames { names },
                    TacticalClass::Selection,
                    Some(*player),
                )]
            } else {
                Vec::new()
            }
        }
        // CR 702.139a: Companion reveal candidates
        WaitingFor::CompanionReveal {
            player,
            eligible_companions,
        } => {
            let mut actions: Vec<CandidateAction> = eligible_companions
                .iter()
                .map(|choice| {
                    candidate(
                        GameAction::DeclareCompanion {
                            choice: CompanionDeclaration::Reveal(choice.clone()),
                        },
                        TacticalClass::Selection,
                        Some(*player),
                    )
                })
                .collect();
            // Always offer the option to decline
            actions.push(candidate(
                GameAction::DeclareCompanion {
                    choice: CompanionDeclaration::Decline,
                },
                TacticalClass::Selection,
                Some(*player),
            ));
            actions
        }
        // CR 701.34a: Proliferate — choose any subset of eligible permanents/players.
        WaitingFor::ProliferateChoice { player, eligible } => {
            let mut actions = vec![
                candidate(
                    GameAction::SelectTargets {
                        targets: eligible.clone(),
                    },
                    TacticalClass::Selection,
                    Some(*player),
                ),
                candidate(
                    GameAction::SelectTargets {
                        targets: Vec::new(),
                    },
                    TacticalClass::Selection,
                    Some(*player),
                ),
            ];
            for target in eligible {
                actions.push(candidate(
                    GameAction::SelectTargets {
                        targets: vec![target.clone()],
                    },
                    TacticalClass::Selection,
                    Some(*player),
                ));
            }
            actions
        }
        // CR 701.56a: Time travel — choose any subset of eligible objects for the
        // current phase (remove a time counter, then add). Mirrors the
        // ProliferateChoice subset offer over `GameAction::SelectTargets`.
        WaitingFor::TimeTravelChoice {
            player, eligible, ..
        } => {
            let mut actions = vec![
                candidate(
                    GameAction::SelectTargets {
                        targets: eligible.clone(),
                    },
                    TacticalClass::Selection,
                    Some(*player),
                ),
                candidate(
                    GameAction::SelectTargets {
                        targets: Vec::new(),
                    },
                    TacticalClass::Selection,
                    Some(*player),
                ),
            ];
            for target in eligible {
                actions.push(candidate(
                    GameAction::SelectTargets {
                        targets: vec![target.clone()],
                    },
                    TacticalClass::Selection,
                    Some(*player),
                ));
            }
            actions
        }
        // CR 702.132a: Assist — caster may decline or pick any eligible helper.
        WaitingFor::AssistChoosePlayer {
            player, candidates, ..
        } => {
            let mut actions = vec![candidate(
                GameAction::ChooseAssistPlayer { player: None },
                TacticalClass::Selection,
                Some(*player),
            )];
            for &helper in candidates {
                actions.push(candidate(
                    GameAction::ChooseAssistPlayer {
                        player: Some(helper),
                    },
                    TacticalClass::Selection,
                    Some(*player),
                ));
            }
            actions
        }
        // CR 702.132a: Assist — the chosen player contributes nothing or the full
        // amount they were offered (the engine validates feasibility on commit).
        WaitingFor::AssistPayment {
            chosen,
            max_generic,
            ..
        } => {
            let mut actions = vec![candidate(
                GameAction::CommitAssistPayment { generic: 0 },
                TacticalClass::Selection,
                Some(*chosen),
            )];
            if *max_generic > 0 {
                actions.push(candidate(
                    GameAction::CommitAssistPayment {
                        generic: *max_generic,
                    },
                    TacticalClass::Selection,
                    Some(*chosen),
                ));
            }
            actions
        }
        // CR 608.2c: ChooseObjectsIntoTrackedSet — emit only distinct subsets
        // within the resolution choice's printed cardinality.
        WaitingFor::ChooseObjectsSelection {
            player,
            eligible,
            min,
            max,
            ..
        } => {
            let mut unique = Vec::with_capacity(eligible.len());
            for target in eligible {
                if !unique.contains(target) {
                    unique.push(target.clone());
                }
            }
            let floor = *min as usize;
            let ceiling = max
                .map(|maximum| maximum as usize)
                .unwrap_or(unique.len())
                .min(unique.len());
            if floor > ceiling {
                return Vec::new();
            }

            bounded_combinations_generic(
                &unique,
                floor..=ceiling,
                SELECTION_POOL_CAP,
                SELECTION_CANDIDATE_CAP,
            )
            .into_iter()
            .map(|targets| {
                candidate(
                    GameAction::SelectTargets { targets },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect()
        }
        // CR 701.36a: Populate — choose a creature token to copy.
        WaitingFor::PopulateChoice {
            player,
            valid_tokens,
            ..
        } => {
            if valid_tokens.is_empty() {
                // No creature tokens to copy — skip with no target.
                vec![candidate(
                    GameAction::ChooseTarget { target: None },
                    TacticalClass::Selection,
                    Some(*player),
                )]
            } else {
                valid_tokens
                    .iter()
                    .map(|&token_id| {
                        candidate(
                            GameAction::ChooseTarget {
                                target: Some(TargetRef::Object(token_id)),
                            },
                            TacticalClass::Selection,
                            Some(*player),
                        )
                    })
                    .collect()
            }
        }
        // CR 707.10c / CR 601.2c: only the engine-derived answers — each
        // offered alternative, a keep where `can_keep`, a decline where
        // `can_decline`, and "keep the rest" where `can_keep_rest` — so every
        // candidate is answerable.
        WaitingFor::CopyRetarget {
            player,
            announcer_election: Some(election),
            ..
        } => election
            .candidates
            .iter()
            .map(|opponent| {
                candidate(
                    GameAction::ChooseAnnouncingOpponent {
                        opponent: *opponent,
                    },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        WaitingFor::CopyRetarget {
            player,
            target_slots,
            current_slot,
            can_keep_rest,
            ..
        } => {
            let Some(slot) = target_slots.get(*current_slot) else {
                return Vec::new();
            };
            let mut out: Vec<_> = slot
                .legal_alternatives
                .iter()
                .map(|alt| {
                    candidate(
                        GameAction::ChooseTarget {
                            target: Some(alt.clone()),
                        },
                        TacticalClass::Selection,
                        Some(*player),
                    )
                })
                .collect();
            // CR 707.10c keep / CR 115.6 decline: both answer `None`, each
            // only where the engine permits it.
            if slot.can_keep || slot.can_decline {
                out.push(candidate(
                    GameAction::ChooseTarget { target: None },
                    TacticalClass::Selection,
                    Some(*player),
                ));
            }
            if *can_keep_rest {
                out.push(candidate(
                    GameAction::KeepAllCopyTargets,
                    TacticalClass::Selection,
                    Some(*player),
                ));
            }
            out
        }
        // CR 510.1c/d: Assign combat damage — greedy (lethal to each in order, remainder to last).
        WaitingFor::AssignCombatDamage {
            player,
            attacker_id,
            total_damage,
            blockers,
            assignment_modes,
            trample,
            pw_loyalty,
            attack_target,
            ..
        } => {
            use crate::game::combat::TrampleKind;
            use crate::game::combat_damage::{lethal_first_split, ExcessRoute};
            use crate::types::game_state::CombatDamageSplit;

            let has_recipient = state
                .combat
                .as_ref()
                .and_then(|combat| {
                    combat
                        .attackers
                        .iter()
                        .find(|info| info.object_id == *attacker_id)
                })
                .and_then(|info| {
                    info.resolve_damage_target(
                        state,
                        *trample == Some(TrampleKind::OverPlaneswalkers),
                    )
                })
                .is_some();
            let route = match (trample, attack_target) {
                (None, _) => ExcessRoute::ToBlockers,
                (Some(TrampleKind::Standard | TrampleKind::OverPlaneswalkers), _)
                    if !has_recipient =>
                {
                    ExcessRoute::ToBlockers
                }
                (Some(TrampleKind::OverPlaneswalkers), AttackTarget::Planeswalker(_)) => {
                    ExcessRoute::OverPlaneswalker {
                        loyalty: pw_loyalty.unwrap_or(0),
                    }
                }
                (Some(TrampleKind::Standard | TrampleKind::OverPlaneswalkers), _) => {
                    ExcessRoute::Trample
                }
            };
            let CombatDamageSplit {
                assignments,
                trample_damage,
                controller_damage,
            } = lethal_first_split(*total_damage, blockers, route);
            let mut candidates = vec![candidate(
                GameAction::AssignCombatDamage {
                    mode: crate::types::game_state::CombatDamageAssignmentMode::Normal,
                    assignments,
                    trample_damage,
                    controller_damage,
                },
                TacticalClass::Selection,
                Some(*player),
            )];
            if assignment_modes
                .contains(&crate::types::game_state::CombatDamageAssignmentMode::AsThoughUnblocked)
            {
                candidates.push(candidate(
                    GameAction::AssignCombatDamage {
                        mode:
                            crate::types::game_state::CombatDamageAssignmentMode::AsThoughUnblocked,
                        assignments: Vec::new(),
                        trample_damage: 0,
                        controller_damage: 0,
                    },
                    TacticalClass::Selection,
                    Some(*player),
                ));
            }
            candidates
        }
        // CR 510.1d + CR 702.22k: A banded blocker's damage is divided by the
        // ACTIVE player among the attackers it blocks. AI heuristic: dump the
        // blocker's full power onto the first (lowest-ObjectId, deterministic)
        // blocked attacker. The handler validates total conservation,
        // blocked-attacker membership and distinct recipients (no lethal
        // rule), so this is always legal.
        WaitingFor::AssignBlockerDamage {
            player,
            total_damage,
            attackers,
            ..
        } => {
            let mut assignments: Vec<(crate::types::identifiers::ObjectId, u32)> = Vec::new();
            if let Some(first) = attackers.first() {
                assignments.push((*first, *total_damage));
            }
            vec![candidate(
                GameAction::AssignBlockerDamage { assignments },
                TacticalClass::Selection,
                Some(*player),
            )]
        }
        WaitingFor::DistributeAmong {
            player,
            total,
            targets,
            scope,
            ..
        } => {
            let (class, distributions) = match scope {
                DistributionScope::DamageReplacement { rows, .. } => (
                    TacticalClass::Replacement,
                    redirect_distributions(*total, rows),
                ),
                DistributionScope::ResolutionCandidates { .. } => (
                    TacticalClass::Selection,
                    resolution_division_distributions(
                        state,
                        *total,
                        targets,
                        *player,
                        &mut DivisionDamage::pending(state, scope),
                    ),
                ),
                DistributionScope::AnnouncedTargets => (
                    TacticalClass::Selection,
                    announced_division_distributions(state, *total, targets),
                ),
            };
            distributions
                .into_iter()
                .map(|distribution| {
                    candidate(
                        GameAction::DistributeAmong { distribution },
                        class,
                        Some(*player),
                    )
                })
                .collect()
        }
        // CR 115.7a: propose every legal alternative. The previous arm proposed
        // ONLY `current_targets`, which `apply_retarget` rejects whenever the
        // current target is not in `legal_new_targets` — three rejections in a
        // row halt the AI controller and freeze the game.
        WaitingFor::RetargetChoice {
            player,
            stack_entry_index,
            stack_entry_id: _,
            scope,
            current_targets,
            slots,
            slot_pools,
            keep_is_distinct: _,
            legal_new_targets,
        } => retarget_actions(
            state,
            *stack_entry_index,
            scope,
            slots,
            slot_pools,
            current_targets,
            legal_new_targets,
        )
        .into_iter()
        .map(|action| candidate(action, TacticalClass::Selection, Some(*player)))
        .collect(),
        // CR 701.62a: AI selects one card to manifest — one action per card option
        WaitingFor::ManifestDreadChoice { player, cards, .. } => {
            if cards.is_empty() {
                vec![candidate(
                    GameAction::SelectCards { cards: vec![] },
                    TacticalClass::Selection,
                    Some(*player),
                )]
            } else {
                cards
                    .iter()
                    .map(|&card_id| {
                        candidate(
                            GameAction::SelectCards {
                                cards: vec![card_id],
                            },
                            TacticalClass::Selection,
                            Some(*player),
                        )
                    })
                    .collect()
            }
        }
        WaitingFor::ChooseXValue {
            player, min, max, ..
        } => (*min..=*max)
            .map(|value| {
                candidate(
                    GameAction::ChooseX { value },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        // CR 107.1c + CR 107.14: Enumerate every legal amount in [min, max].
        // AI search layer picks among these; for a damage-scaling effect like
        // Galvanic Discharge the evaluator prefers the maximum (most damage).
        WaitingFor::PayAmountChoice {
            player, min, max, ..
        } => (*min..=*max)
            .map(|amount| {
                candidate(
                    GameAction::SubmitPayAmount { amount },
                    TacticalClass::Selection,
                    Some(*player),
                )
            })
            .collect(),
        WaitingFor::GameOver { .. } => Vec::new(),
        WaitingFor::ReplacementChoice { .. }
        | WaitingFor::CopyTargetChoice { .. }
        | WaitingFor::ExploreChoice { .. }
        | WaitingFor::ReturnAsAuraTarget { .. }
        | WaitingFor::ChooseTokenHost { .. }
        | WaitingFor::CastOffer {
            kind: CastOfferKind::Discover { .. },
            ..
        }
        | WaitingFor::CastOffer {
            kind: CastOfferKind::GraveyardPaidCast { .. },
            ..
        }
        | WaitingFor::CastOffer {
            kind: CastOfferKind::Cascade { .. },
            ..
        }
        | WaitingFor::CastOffer {
            kind: CastOfferKind::Ripple { .. },
            ..
        }
        | WaitingFor::RippleRevealChoice { .. }
        | WaitingFor::CastOffer {
            kind: CastOfferKind::FreeCastWindow { .. },
            ..
        }
        | WaitingFor::RevealUntilKeptChoice { .. }
        | WaitingFor::RepeatDecision { .. }
        | WaitingFor::LearnChoice { .. }
        | WaitingFor::TopOrBottomChoice { .. }
        | WaitingFor::ClashChooseOpponent { .. }
        | WaitingFor::ChooseFromZoneOpponentChooser { .. }
        | WaitingFor::ClashCardPlacement { .. }
        | WaitingFor::PhysicalContest { .. }
        | WaitingFor::BetweenGamesChoosePlayDraw { .. }
        | WaitingFor::ChooseStartingPlayer { .. }
        | WaitingFor::ChooseDrawStepOrder { .. }
        | WaitingFor::OrderTriggers { .. }
        | WaitingFor::MulliganDecision { .. }
        | WaitingFor::OpeningHandBottomCards { .. } => Vec::new(),
        // CR 702.xxx: Paradigm (Strixhaven) — enumerate each exiled paradigm
        // source as a cast candidate plus a pass option. Assign when WotC
        // publishes SOS CR update.
        // CR 702.94a + CR 603.11: Miracle reveal — offer accept (cast for the
        // miracle mana cost) and decline (DecideOptionalEffect { accept: false }).
        // AI heuristic: reveal-and-cast when the miracle cost is affordable from
        // the player's current mana pool including auto-tappable lands; otherwise
        // decline so the AI isn't blocked on an unaffordable offer.
        // CR 702.94a: Miracle reveal — AI always reveals (pushes a trigger
        // on the stack; cost is checked at MiracleCastOffer resolution).
        WaitingFor::MiracleReveal {
            player, object_id, ..
        } => {
            let card_id = state
                .objects
                .get(object_id)
                .map(|o| o.card_id)
                .unwrap_or(crate::types::identifiers::CardId(0));
            vec![
                candidate(
                    GameAction::CastSpellAsMiracle {
                        object_id: *object_id,
                        card_id,

                        payment_mode: CastPaymentMode::Auto,
                    },
                    TacticalClass::Spell,
                    Some(*player),
                ),
                candidate(
                    GameAction::DecideOptionalEffect { accept: false },
                    TacticalClass::Pass,
                    Some(*player),
                ),
            ]
        }
        // CR 702.94a: Miracle cast offer — the trigger has resolved; cast if
        // the miracle cost is affordable, otherwise decline.
        WaitingFor::CastOffer {
            player,
            kind: CastOfferKind::Miracle { object_id, cost },
        } => {
            let card_id = state
                .objects
                .get(object_id)
                .map(|o| o.card_id)
                .unwrap_or(crate::types::identifiers::CardId(0));
            let can_pay =
                crate::game::casting::can_pay_cost_after_auto_tap(state, *player, *object_id, cost);
            let mut v: Vec<CandidateAction> = Vec::new();
            if can_pay {
                v.push(candidate(
                    GameAction::CastSpellAsMiracle {
                        object_id: *object_id,
                        card_id,

                        payment_mode: CastPaymentMode::Auto,
                    },
                    TacticalClass::Spell,
                    Some(*player),
                ));
            }
            v.push(candidate(
                GameAction::DecideOptionalEffect { accept: false },
                TacticalClass::Pass,
                Some(*player),
            ));
            v
        }
        // CR 702.35a: Madness cast offer — cast if the madness cost is affordable,
        // otherwise decline and put the card into its owner's graveyard.
        WaitingFor::CastOffer {
            player,
            kind: CastOfferKind::Madness { object_id, cost },
        } => {
            let card_id = state
                .objects
                .get(object_id)
                .map(|o| o.card_id)
                .unwrap_or(crate::types::identifiers::CardId(0));
            let can_pay =
                crate::game::casting::can_pay_cost_after_auto_tap(state, *player, *object_id, cost);
            let mut v: Vec<CandidateAction> = Vec::new();
            if can_pay {
                v.push(candidate(
                    GameAction::CastSpellAsMadness {
                        object_id: *object_id,
                        card_id,

                        payment_mode: CastPaymentMode::Auto,
                    },
                    TacticalClass::Spell,
                    Some(*player),
                ));
            }
            v.push(candidate(
                GameAction::DecideOptionalEffect { accept: false },
                TacticalClass::Pass,
                Some(*player),
            ));
            v
        }
        WaitingFor::CastOffer {
            player,
            kind: CastOfferKind::Paradigm { offers },
        } => {
            let mut v: Vec<CandidateAction> = offers
                .iter()
                .map(|source| {
                    candidate(
                        GameAction::CastParadigmCopy { source: *source },
                        TacticalClass::Spell,
                        Some(*player),
                    )
                })
                .collect();
            v.push(candidate(
                GameAction::PassParadigmOffer,
                TacticalClass::Selection,
                Some(*player),
            ));
            v
        }
        // CR 733.2a: proposing a shortcut is optional. Offer both legal actions so the
        // policy/search layer, rather than the candidate generator, decides whether an AI
        // proposer declares or returns to ordinary priority.
        // (Scored by `phase_ai::policies::loop_shortcut::LoopShortcutPolicy`.)
        WaitingFor::LoopShortcut {
            proposer,
            schema,
            declaration,
            certificate,
            period,
            ..
        } => {
            let unprovable =
                crate::analysis::loop_check::offer_proves_no_count(schema, certificate, period);
            // Emit only the quantity choices the offer can actually take. An offer gets `Fixed`
            // at the count below when its pin set permits a `template: None` declaration; where
            // neither applies, `DeclineShortcut` really is the only legal answer at the node,
            // and representing that honestly is the point.
            let mut v = Vec::new();
            // CR 733.2a: an offer to repeat without end is declared as one.
            let unbounded = match schema.iteration_count {
                crate::analysis::decision_template::IterationCount::WithoutEnd => {
                    Some(crate::analysis::decision_template::IterationCount::WithoutEnd)
                }
                crate::analysis::decision_template::IterationCount::Fixed(_) => None,
            };
            if let Some(count) = unbounded {
                v.push(candidate(
                    GameAction::DeclareShortcut {
                        count,
                        template: None,
                    },
                    TacticalClass::Utility,
                    Some(*proposer),
                ));
            }
            // CR 733.2a: every offer with a `Fixed` suggestion is shown at one count, the one
            // `ai_support::proposer_count` reads; the AI never constructs a count.
            //
            // The three admissible pin states, and nothing else: an EMPTY published point set
            // (nothing to pin, so `template: None` is the complete answer), a published set
            // the offer ALREADY carries a declaration for, or a recorded period the take replays,
            // whose recorded answers `handle_declare_shortcut` admits with `template: None`. That
            // `template` is the ENGINE'S OWN suggestion (`ShortcutDecisionSchema::suggestion`) —
            // the very value `handle_declare_shortcut` resolves `template: None` to and validates
            // — so there is exactly one pin authority at this node and the AI never constructs
            // one. An offer with an empty period,
            // published points and NO declaration (a seat that never answered, or a `Conflicted`
            // latch) still fail-closes: the conjunct below is false, and `DeclineShortcut`
            // remains the only candidate.
            // CR 733.2a: THE SUGGESTION, not the capacity — and the two are no longer one number.
            // The capacity is the widest count SOME legal declaration may specify; the suggestion
            // is the count the offer's suggested declaration drives (see
            // `ShortcutDecisionSchema::suggested_declaration`), which is the declaration this
            // candidate carries (and which `template: None` would resolve to anyway). A
            // candidate at the capacity opens the CR 733.2b window and is then refused by the
            // consumption seam's drivability gate, committing zero cycles — the engine refusing
            // its own candidate. `proposer_count` reads `iteration_count` and only lowers it, so
            // no count shown exceeds the producer's; a `WithoutEnd` suggestion names none.
            if let Some(n) = super::proposer_count(state).filter(|_| {
                !unprovable
                    && (schema.points.is_empty() || declaration.is_some() || !period.is_empty())
            }) {
                v.push(candidate(
                    GameAction::DeclareShortcut {
                        count: crate::analysis::decision_template::IterationCount::Fixed(n),
                        template: schema.suggestion(declaration.as_ref()).cloned(),
                    },
                    TacticalClass::Utility,
                    Some(*proposer),
                ));
            }
            v.push(candidate(
                GameAction::DeclineShortcut,
                TacticalClass::Pass,
                Some(*proposer),
            ));
            v
        }
        // CR 733.2b: "Each other player ... may either accept the proposed sequence, or shorten
        // it"; the legality filter keeps the answers the proposal admits, and `apply()` still
        // refuses a `Shorten` whose place names no different choice. Place 0, before any
        // repetition, is offered whenever the proposal admits it.
        WaitingFor::RespondToShortcut {
            player, proposal, ..
        } => {
            let zero = proposal.shortening_places().contains(&0).then_some(0);
            std::iter::once(candidate(
                GameAction::RespondToShortcut {
                    response: crate::analysis::loop_check::ShortcutResponse::Accept,
                },
                TacticalClass::Pass,
                Some(*player),
            ))
            .chain(
                zero.into_iter()
                    .chain(std::iter::once(crate::ai_support::AI_SHORTEN_PLACE))
                    .map(|at_iteration| {
                        candidate(
                            GameAction::RespondToShortcut {
                                response: crate::analysis::loop_check::ShortcutResponse::Shorten {
                                    at_iteration,
                                },
                            },
                            TacticalClass::Utility,
                            Some(*player),
                        )
                    }),
            )
            .collect()
        }
        WaitingFor::PrecastCopyShortcutOffer {
            proposer, epoch, ..
        } => vec![
            candidate(
                GameAction::PrecastCopyShortcut {
                    epoch: *epoch,
                    response: crate::types::actions::PrecastCopyShortcutResponse::Propose {
                        route_id: *epoch,
                    },
                },
                TacticalClass::Utility,
                Some(*proposer),
            ),
            candidate(
                GameAction::PrecastCopyShortcut {
                    epoch: *epoch,
                    response: crate::types::actions::PrecastCopyShortcutResponse::Decline,
                },
                TacticalClass::Pass,
                Some(*proposer),
            ),
        ],
        // CR 733.2b: the pre-cast route is accepted or shortened at an issued breakpoint.
        // Every issued breakpoint is a candidate here. The filter asks the live
        // admission gate whether the responder has a different game choice.
        WaitingFor::RespondToPrecastCopyShortcut {
            player,
            epoch,
            breakpoint_ids,
            ..
        } => std::iter::once((
            crate::types::actions::PrecastCopyShortcutResponse::Accept,
            TacticalClass::Pass,
        ))
        .chain(breakpoint_ids.iter().map(|breakpoint_id| {
            (
                crate::types::actions::PrecastCopyShortcutResponse::Shorten {
                    breakpoint_id: *breakpoint_id,
                },
                TacticalClass::Utility,
            )
        }))
        .map(|(response, class)| {
            candidate(
                GameAction::PrecastCopyShortcut {
                    epoch: *epoch,
                    response,
                },
                class,
                Some(*player),
            )
        })
        .collect(),
    };

    actions
}

/// Return one deterministic non-empty sacrifice subset whose signed current
/// power reaches the threshold. Taking greatest power first is complete for an
/// at-least constraint: once the remaining powers are non-positive they cannot
/// make an unsatisfied total larger. IDs break equal-power ties for stable
/// projections.
pub(crate) fn power_threshold_witness(
    state: &GameState,
    eligible: &[crate::types::identifiers::ObjectId],
    threshold: i32,
) -> Option<Vec<crate::types::identifiers::ObjectId>> {
    let mut objects: Vec<_> = eligible
        .iter()
        .copied()
        .collect::<HashSet<_>>()
        .into_iter()
        .filter(|id| state.objects.contains_key(id))
        .map(|id| {
            (
                id,
                crate::game::sacrifice::selected_total_power(state, std::slice::from_ref(&id)),
            )
        })
        .collect();
    objects.sort_by(|a, b| b.1.cmp(&a.1).then(a.0 .0.cmp(&b.0 .0)));

    let mut total = 0i32;
    let mut chosen = Vec::new();
    for (id, power) in objects {
        if power <= 0 && !chosen.is_empty() {
            break;
        }
        if chosen.len() == MAX_INTERACTION_LIST_LEN {
            return None;
        }
        chosen.push(id);
        total = total.saturating_add(power);
        if total >= threshold {
            return Some(chosen);
        }
    }
    None
}

pub fn candidate_actions(state: &GameState) -> Vec<CandidateAction> {
    candidate_actions_with_probe(state, None)
}

pub fn candidate_actions_with_probe(
    state: &GameState,
    probe: Option<&casting::PriorityCastProbe>,
) -> Vec<CandidateAction> {
    let mut actions = semantic_candidate_actions_with_probe(state, probe);
    authorize_candidate_actors(state, &mut actions);
    actions
}

pub(crate) fn candidate_actions_for_semantic_owner_with_probe(
    state: &GameState,
    semantic_owner: PlayerId,
    probe: Option<&casting::PriorityCastProbe>,
) -> Vec<CandidateAction> {
    let mut actions = semantic_candidate_actions_with_probe(state, probe);
    actions.retain(|action| {
        action
            .metadata
            .semantic_owner
            .is_none_or(|actor| actor == semantic_owner)
    });
    // CR 103.5 + CR 103.5b: `UseSerumPowder` and `FreeReveal` depend on one
    // seat's own hand, so they are issued only to the owner whose hand qualifies.
    for object_id in mulligan::serum_powders_offered_to(state, semantic_owner) {
        actions.push(candidate(
            GameAction::MulliganDecision {
                choice: MulliganChoice::UseSerumPowder { object_id },
            },
            TacticalClass::Selection,
            Some(semantic_owner),
        ));
    }
    if mulligan::free_reveal_offered_to(state, semantic_owner) {
        actions.push(candidate(
            GameAction::MulliganDecision {
                choice: MulliganChoice::FreeReveal,
            },
            TacticalClass::Selection,
            Some(semantic_owner),
        ));
    }
    authorize_candidate_actors(state, &mut actions);
    actions
}

fn semantic_candidate_actions_with_probe(
    state: &GameState,
    probe: Option<&casting::PriorityCastProbe>,
) -> Vec<CandidateAction> {
    let mut actions = candidate_actions_exact(state);
    // The broad enumerator delegates exact-owned states back to
    // `candidate_actions_exact` for broad-only callers, so composing both here
    // would expose every choice twice.
    if !exact_owns_candidate_domain(&state.waiting_for) {
        actions.extend(candidate_actions_broad_with_probe(state, probe));
    }

    let allows_cancel_cast = state
        .waiting_for
        .allows_cancel_cast(state.pending_cast.as_deref())
        || (matches!(
            state.waiting_for,
            WaitingFor::DistributeAmong {
                scope: DistributionScope::AnnouncedTargets,
                ..
            }
        ) && state
            .pending_cast
            .as_deref()
            .is_some_and(|pending| !pending.activation_cost_committed));
    // `allows ⟹ has` for every cast state, so a `has_pending_cast` conjunct
    // here would be redundant; keyword-activation announcements (CR 602.2b)
    // allow cancel without a pending cast, and this generic push is their
    // single offer site.
    // An X turn-up can always be completed for zero. Withdrawal is only
    // offered to humans (legal_actions_full), never as a search alternative.
    // `TargetSelection` and `ManaAbilityManaPayment` emit their own cancel in
    // their broad arms, so the generic push must not duplicate them.
    if allows_cancel_cast
        && !state.waiting_for.is_turn_face_up_announcement()
        && !matches!(
            state.waiting_for,
            WaitingFor::TargetSelection { .. } | WaitingFor::ManaAbilityManaPayment { .. }
        )
    {
        if let Some(player) = state.waiting_for.acting_player() {
            actions.push(candidate(
                GameAction::CancelCast,
                TacticalClass::Pass,
                Some(player),
            ));
        }
    }

    actions
}

fn authorize_candidate_actors(state: &GameState, actions: &mut [CandidateAction]) {
    for action in actions {
        action.metadata.actor = match &action.action {
            GameAction::RespondResolveAllConsent { epoch, .. } => match &state.waiting_for {
                WaitingFor::ResolveAllConsent {
                    epoch: active_epoch,
                    representative,
                } if *epoch == *active_epoch => state
                    .resolve_all_consent_run
                    .as_ref()
                    .filter(|run| run.epoch == *active_epoch)
                    .and_then(|run| run.authorized_submitter_for(*representative)),
                _ => None,
            },
            GameAction::RevokeResolveAllConsent {
                epoch,
                representative,
            } => crate::game::turn_control::resolve_all_granted_submitter(
                state,
                *epoch,
                *representative,
            ),
            _ => action.metadata.actor.map(|player| {
                crate::game::turn_control::authorized_submitter_for_player(state, player)
            }),
        };
    }
}

/// CR 115.7: Submissions `apply_retarget` will accept for a parked
/// `RetargetChoice`, derived from the prompt's own payload and filtered through
/// the same per-slot authority the reducer consults. Sound by construction, and
/// complete for `Single` and `ForcedTo`; the `All` arm bounds its enumeration deliberately —
/// see ENUMERATION BOUND below. Not a legality oracle: a submission absent from
/// this set is not thereby illegal.
///
/// Shared by the engine's candidate generator and `phase-ai`'s fallback so the
/// two cannot disagree about what a legal retarget is — they previously agreed
/// only in being wrong the same way.
///
/// CR 115.7d, INVARIANT SC: proposals are enumerated PER POSITION, from
/// `slot_pools[slot]` (via `pool_for`) — the pool that position's OWN authority
/// produced, which is the same set `apply_retarget` admits there. Every
/// proposal is therefore accepted by construction, because the generator and
/// the reducer read the same stored vector and the same alignment authority
/// (`retarget_slots_aligned`) — not because two sets were proven equal.
/// `legal_new_targets` is the UNION and is what the UI projects; it is NOT the
/// admission set for any single position, and enumerating from it would
/// propose (and the reducer would reject) a sub-node-only object at a `Legacy`
/// position — phase-rs/phase#8355's round-3 defect. Empty OUTER `slot_pools`
/// means the prompt was never widened, or a payload predating the field, and
/// the union IS the cascade there, so `pool_for`'s fallback is BASE behaviour.
/// An empty INNER pool means that position has no legal alternative, and
/// correctly yields no proposal for it — it must NOT fall back to the union.
fn retarget_proposals(
    state: &GameState,
    stack_entry_index: usize,
    scope: &RetargetScope,
    slots: &[RetargetSlotAddress],
    slot_pools: &[Vec<TargetRef>],
    current_targets: &[TargetRef],
    legal_new_targets: &[TargetRef],
) -> Vec<Vec<Option<TargetRef>>> {
    // M15/M5: the generator's own copy of `apply_retarget`'s alignment check —
    // if the payload's addresses no longer describe the stack entry they were
    // derived from, no proposal built from `slot_pools`/`current_targets`
    // (indexed by that stale address space) can be sound. Every proposal this
    // function could emit would be rejected by the reducer's own prefix check,
    // so proposing none keeps "every proposal is accepted" true BY
    // CONSTRUCTION rather than by coincidence.
    let Some(entry) = state.stack.get(stack_entry_index) else {
        return Vec::new();
    };
    let Some(stack_ability) = entry.ability() else {
        return Vec::new();
    };
    let bindings = crate::game::ability_utils::chain_retarget_slots(stack_ability);
    if !crate::game::ability_utils::retarget_slots_aligned(&bindings, slots) {
        return Vec::new();
    }

    // CR 115.7d, INVARIANT SC + N16 (phase-rs/phase#8355 round-8 review
    // finding H3): an OUTER-empty `slot_pools` means a `#[serde(default)]`
    // payload predating the field (or version-skewed) — under Invariant SC a
    // production prompt of ANY scope, including `Single`, is never built with
    // an empty `slot_pools`. Falling back to the flat `legal_new_targets`
    // union for every position degrades every position to the same set and
    // reopens round-5 defect B2 (a candidate legal only for another slot
    // would be proposed here). Re-derive REAL per-position pools from the
    // freshly-derived `bindings` instead, via the same one computation
    // (`change_targets::derive_slot_pools`) `apply_retarget` now uses. An
    // empty INNER pool at a given position is NOT re-derived — `get(idx)`
    // already returns `Some(&[])` for it, which correctly admits nothing
    // (N16's sibling: an all-empty INNER `slot_pools` of the right length
    // must admit nothing, not fall back to the union).
    let derived_pools;
    let effective_pools: &[Vec<TargetRef>] = if !slot_pools.is_empty() {
        slot_pools
    } else {
        derived_pools = crate::game::effects::change_targets::derive_slot_pools(
            state,
            entry,
            stack_ability,
            &bindings,
            Some(crate::game::targeting::StackTriggerContext::for_entry(
                state, entry,
            )),
        );
        // CR 115.7a + INVARIANT SC (phase-rs/phase#8355 round-8 review finding
        // H1, second pass): mirrors `engine::apply_retarget`'s same guard — a
        // re-derived per-position pool can disagree with the compat payload's
        // OWN `legal_new_targets` (measured on a B10-shaped Hallow board,
        // `derive_slot_pools` returning `[[]]`), which would otherwise make
        // this generator propose NOTHING for a payload the reducer can
        // actually discharge via the union fallback. Ask the same question
        // `resolve` asks before parking, and fall back to `legal_new_targets`
        // when it fails — the field's own doc's promise ("behaves as at
        // BASE").
        if crate::game::effects::change_targets::retarget_prompt_is_dischargeable(
            scope,
            &derived_pools,
            legal_new_targets,
        ) {
            &derived_pools
        } else {
            &[]
        }
    };

    let pool_for = |idx: usize| -> &[TargetRef] {
        effective_pools
            .get(idx)
            .map_or(legal_new_targets, Vec::as_slice)
    };

    match scope {
        // CR 115.7a: one proposal per pool member; the reducer's shared
        // changed-occurrence check removes unchanged picks, including for
        // outer-empty legacy pools. No alternative means no response.
        //
        // KNOWN GAP, carried deliberately. Each proposal is a ONE-element list,
        // because the reducer's `Single` arm requires exactly one target, and it
        // changes the first position only. `Single` is the wording "change the
        // target of", and CR 115.7a ends: "If all the targets aren't changed to
        // other legal targets, none of them are changed." So a spell with several
        // targets needs one new target for each of them. Bolt Bend's "with a
        // single target" never finds such a spell. Torchling's "that targets only
        // this creature" does when Seeds of Strength targets Torchling three times
        // (CR 115.9c). An effect that names the new target has no such gap:
        // `change_targets::resolve` changes every target or none (Muck Drubb), and
        // "change a target of" (`OneOf`, CR 115.7b, Spellskite) asks with `ForcedTo`,
        // whose answer has one entry per position.
        //
        // The one-element answer on a multi-target entry is pinned by
        // `retarget_prompt_softlock.rs` row 2e and `phase-ai`'s
        // `retarget_fallback_action.rs` row 2f, whose SCOPE notes record the
        // acceptance as observed behaviour and explicitly not as CR-115.7a
        // legality.
        RetargetScope::Single | RetargetScope::OneOf => pool_for(0)
            .iter()
            .map(|target| vec![Some(target.clone())])
            .collect(),
        // CR 115.7d: "the player may leave any number of the targets unchanged,
        // even if those targets would be illegal." Keeping every position
        // (`None` at each) anchors the list; each single-position choice of a
        // pool member is offered on top of it. `retarget_actions` keeps a
        // proposal only when the reducer's own validator
        // (`engine::validate_retarget_submission`) accepts it; the anchor goes
        // through that same check as every other proposal — no carve-out.
        //
        // ENUMERATION BOUND, stated rather than left silent: this emits the
        // unchanged anchor plus every SINGLE-slot substitution. CR 115.7d permits
        // changing several targets at once ("any number of the targets
        // unchanged"), and those simultaneous multi-slot proposals are NOT
        // enumerated — the set would be the product of the per-slot pools, and
        // bounding the AI's branching factor is worth more than the extra
        // proposals. This is a search-space bound, not a legality claim: the
        // reducer accepts a multi-slot change if some other agent submits one,
        // because `retarget_slot_violation` validates each changed position
        // independently and never requires that only one position moved.
        RetargetScope::All => {
            // CR 115.7a + INVARIANT SC (phase-rs/phase#8355 round-8 review
            // finding MED-1): mirrors `engine::apply_retarget`'s same guard.
            // `pool_for(slot)` degrades PER-INDEX past `effective_pools`'s own
            // length, and the validator's `retarget_slot_violation` zips
            // `bindings` against the submission — both silently stop
            // validating at `effective_pools.len()`/`bindings.len()`, so a
            // NON-EMPTY, short `effective_pools` would let this loop propose
            // a submission for a position neither authority actually
            // checked, and the reducer's own MED-1 guard now rejects it
            // outright: proposing it would violate "every proposal is
            // accepted by construction." `effective_pools.is_empty()` is
            // excluded: that is the deliberate uniform union fallback
            // (H1/H3), not a mix.
            if !effective_pools.is_empty() && effective_pools.len() < current_targets.len() {
                return Vec::new();
            }
            // The anchor first: keeping every target is literally no change
            // (CR 115.7d), so it is always accepted. Each substitution chooses
            // one position's pool member; choosing the announced object itself
            // is offered only where it is a DISTINCT election — its announced
            // incarnation is gone, so the id names the returned object
            // (CR 400.7) — since otherwise it is the anchor again.
            let addresses: Vec<RetargetSlotAddress> =
                bindings.iter().map(|b| b.address.clone()).collect();
            let keep_is_distinct = crate::game::ability_utils::retarget_keep_is_distinct(
                state,
                stack_ability,
                &addresses,
            );
            let mut proposals = vec![vec![None; current_targets.len()]];
            for slot in 0..current_targets.len() {
                for target in pool_for(slot) {
                    if current_targets[slot] == *target
                        && !keep_is_distinct.get(slot).copied().unwrap_or(false)
                    {
                        continue;
                    }
                    let mut new_targets = vec![None; current_targets.len()];
                    new_targets[slot] = Some(target.clone());
                    proposals.push(new_targets);
                }
            }
            proposals
        }
        // CR 115.7b: one proposal per target that could change to the named one.
        // `retarget_actions` keeps those the reducer accepts.
        RetargetScope::ForcedTo(new_target) => (0..current_targets.len())
            .map(|position| {
                crate::game::effects::change_targets::one_new_target(
                    current_targets.len(),
                    position,
                    new_target,
                )
            })
            .collect(),
    }
}

/// The retarget responses the AI may issue: [`retarget_proposals`] (the
/// anchor plus every single-slot substitution, CR 115.7d), each kept only when
/// the reducer accepts it (`engine::validate_retarget_submission`, CR 115.7a +
/// CR 115.7d + CR 115.7e). Raw generation, the decision contract and
/// `phase-ai`'s fallback all read this list, so none issues a rejected
/// response.
pub fn retarget_actions(
    state: &GameState,
    stack_entry_index: usize,
    scope: &RetargetScope,
    slots: &[RetargetSlotAddress],
    slot_pools: &[Vec<TargetRef>],
    current_targets: &[TargetRef],
    legal_new_targets: &[TargetRef],
) -> Vec<GameAction> {
    retarget_proposals(
        state,
        stack_entry_index,
        scope,
        slots,
        slot_pools,
        current_targets,
        legal_new_targets,
    )
    .into_iter()
    .filter(|new_targets| {
        let Some(entry) = state.stack.get(stack_entry_index) else {
            return false;
        };
        crate::game::engine::validate_retarget_submission(
            state,
            entry,
            &crate::game::engine::RetargetProposal {
                scope,
                current_targets,
                slots,
                slot_pools,
                legal_new_targets,
                new_targets,
            },
        )
        .is_ok()
    })
    .map(|new_targets| GameAction::RetargetSpell { new_targets })
    .collect()
}

/// CR 115.7d: whether the reducer accepts at least one response to this
/// prompt, stopping at the first. Exact: `All` always proposes the anchor,
/// which is always accepted; `Single` proposes every member of its one pool and
/// `ForcedTo` every position, which is every possible response.
pub(crate) fn retarget_response_exists(
    state: &GameState,
    stack_entry_index: usize,
    scope: &RetargetScope,
    slots: &[RetargetSlotAddress],
    slot_pools: &[Vec<TargetRef>],
    current_targets: &[TargetRef],
    legal_new_targets: &[TargetRef],
) -> bool {
    retarget_proposals(
        state,
        stack_entry_index,
        scope,
        slots,
        slot_pools,
        current_targets,
        legal_new_targets,
    )
    .iter()
    .any(|new_targets| {
        let Some(entry) = state.stack.get(stack_entry_index) else {
            return false;
        };
        crate::game::engine::validate_retarget_submission(
            state,
            entry,
            &crate::game::engine::RetargetProposal {
                scope,
                current_targets,
                slots,
                slot_pools,
                legal_new_targets,
                new_targets,
            },
        )
        .is_ok()
    })
}

fn candidate(
    action: GameAction,
    tactical_class: TacticalClass,
    actor: Option<PlayerId>,
) -> CandidateAction {
    CandidateAction {
        action,
        metadata: ActionMetadata::for_actor(actor, tactical_class),
    }
}

/// How a side comes out of an auction, from worst to best: a player of its own loses the
/// game, it has something worth this much life, only an opponent loses, or it wins the game.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum AuctionResult {
    Loss,
    Worth(u32),
    OpponentOut,
    Win,
}

// The most life `player` should bid: what winning is worth beyond declining, which lets the
// standing bid win. Both are played out on a copy of the game. While valuations and life
// totals stay stable each seat raises at most once, unless a raise decides who loses.
fn auction_cap(
    state: &GameState,
    player: PlayerId,
    high: Option<HighBid>,
    controller: PlayerId,
) -> u32 {
    use crate::game::effects::{first_object_target, gain_control};
    use crate::game::engine_resolution_choices::preview_winning_bid;
    use crate::game::players::{is_alive, is_opponent};
    use crate::game::sba;
    use crate::types::ability::Effect;
    // CR 800.4g: a substitute opens for the controller who left, so a high opening
    // wins it nothing and only raises the price of its own later bid.
    if high.is_none() && player != controller {
        return 0;
    }
    let Some(tail) = state.active_ability_continuation().map(|p| &p.chain) else {
        return 0;
    };
    let prize = tail.sub_ability.as_deref().map(|prize| &prize.effect);
    let ours = |seat: PlayerId| !is_opponent(state, player, seat);
    // What `player`'s side has in `after`, in life: a card is worth 2, a creature its mana
    // value and power, and a spell twice its mana value while it does what the side wants.
    let worth = |after: &GameState| {
        let object = match prize {
            Some(Effect::GiveControl { target, .. }) => {
                gain_control::give_control_object_targets(state, tail, target)
                    .first()
                    .and_then(|id| Some((state.objects.get(id)?, after.objects.get(id)?)))
                    .filter(|(_, now)| now.zone == Zone::Battlefield && ours(now.controller))
                    .map_or(0, |(o, _)| {
                        let power = o.power(Reader::Outside).unwrap_or(0).max(0) as u32;
                        o.effective_mana_value().saturating_add(power).max(1)
                    })
            }
            Some(Effect::Counter { .. }) => first_object_target(&tail.targets)
                .and_then(|id| state.objects.get(&id))
                .filter(|spell| {
                    let still_there = after.stack.iter().any(|entry| entry.id == spell.id);
                    still_there == ours(spell.controller)
                })
                .map_or(0, |o| o.spell_mana_value().saturating_mul(2).max(2)),
            _ => 0,
        };
        let cards: u32 = std::iter::zip(&state.players, &after.players)
            .filter(|(p, _)| ours(p.id))
            .map(|(p, q)| q.cards_drawn_this_turn - p.cards_drawn_this_turn)
            .sum();
        cards.saturating_mul(2).saturating_add(object)
    };
    let (our_seats, their_seats): (Vec<_>, Vec<_>) = state
        .players
        .iter()
        .map(|p| p.id)
        .filter(|seat| is_alive(state, *seat))
        .partition(|seat| ours(*seat));
    let result = |bid: HighBid| {
        let Some(mut after) = preview_winning_bid(state, bid) else {
            return AuctionResult::Worth(0);
        };
        // CR 704.3: state-based actions wait for a resolution that stopped at a choice.
        if matches!(after.waiting_for, WaitingFor::Priority { .. }) {
            sba::check_state_based_actions(&mut after, &mut Vec::new());
        }
        // CR 104.2: an effect can win the game at once, or the last opponent can lose.
        if let WaitingFor::GameOver { winner } = after.waiting_for {
            return match winner {
                Some(winner) if ours(winner) => AuctionResult::Win,
                Some(_) => AuctionResult::Loss,
                None => AuctionResult::Worth(0),
            };
        }
        let any_lost = |seats: &[PlayerId]| {
            seats.iter().any(|seat| !is_alive(&after, *seat))
                || sba::has_pending_player_loss_sba(&after, Some(seats))
        };
        if any_lost(&our_seats) {
            AuctionResult::Loss
        } else if any_lost(&their_seats) {
            AuctionResult::OpponentOut
        } else if matches!(after.waiting_for, WaitingFor::Priority { .. }) {
            AuctionResult::Worth(worth(&after))
        } else {
            // A choice such as dredge or the legend rule still decides what the side has,
            // so don't pay for it.
            AuctionResult::Worth(0)
        }
    };
    let own_bid = |amount| HighBid {
        bidder: player,
        amount,
    };
    let raise = |amount| result(own_bid(amount));
    let next_bid = high.map_or(1, |h| h.amount.saturating_add(1));
    let declining = high.map_or_else(|| AuctionResult::Worth(worth(state)), result);
    // What the bid really costs: a replacement can raise it (CR 614.6), and life the prize gives
    // back later (CR 608.2c) doesn't lower it. The count starts at 0, since it can't pass the
    // largest `u32`.
    let mut uncounted = state.clone();
    for p in &mut uncounted.players {
        p.life_lost_this_turn = 0;
    }
    let life_lost = |amount| {
        preview_winning_bid(&uncounted, own_bid(amount)).map_or(u32::MAX, |after| {
            let ours = after.players.iter().filter(|p| ours(p.id));
            ours.map(|p| p.life_lost_this_turn)
                .fold(0, u32::saturating_add)
        })
    };
    // Nobody can top this bid. It costs nothing when the life total can't change (CR 101.2).
    let highest = raise(u32::MAX);
    let (value, decides_who_loses) = match (raise(next_bid), declining) {
        (winning, declining) if winning <= declining => return 0,
        // The game ends before the bidder's life total matters.
        _ if highest == AuctionResult::Win => return u32::MAX,
        _ if highest > declining && life_lost(u32::MAX) == 0 => return u32::MAX,
        (AuctionResult::Worth(won), AuctionResult::Worth(left)) => (won - left, false),
        // Staying in the game is worth any life the bidder can do without.
        (_, AuctionResult::Loss) if highest > declining => return u32::MAX,
        (AuctionResult::Worth(won), _) => (won, true),
        // An opponent loses the game over this bid.
        _ => (0, true),
    };
    // The played-out bid, not the life total, shows whether the side survives it: the prize can
    // give life back before state-based actions look (CR 704.4).
    largest_bid(next_bid, value, |amount| {
        (life_lost(amount) <= value || (decides_who_loses && amount == next_bid))
            && raise(amount) > declining
    })
    .unwrap_or(0)
}

/// How many amounts in a row an auction plays out one by one.
const BIDS_PLAYED_OUT: u32 = 64;

/// The largest bid from `lowest` to `most` worth making, or `lowest` alone when `most` is below it.
/// A higher bid can be worth making when a lower one isn't (at 5 life, Gavony Ironwright gives the
/// prize toughness), so a short range is tried from the top. A longer one is halved first, which
/// keeps a huge life total from taking longer but misses a larger bid above a wide gap.
fn largest_bid(lowest: u32, most: u32, worth_making: impl Fn(u32) -> bool) -> Option<u32> {
    let most = most.max(lowest);
    let mut found = None;
    if most - lowest >= BIDS_PLAYED_OUT {
        if !worth_making(lowest) {
            return None;
        }
        let (mut best, mut limit) = (lowest, most);
        while best < limit {
            let middle = limit - (limit - best) / 2;
            if worth_making(middle) {
                best = middle;
            } else {
                limit = middle - 1;
            }
        }
        found = Some(best);
    }
    let first = found.map_or(lowest, |best| best.saturating_add(1));
    let last = most.min(first.saturating_add(BIDS_PLAYED_OUT - 1));
    (first..=last)
        .rev()
        .find(|&bid| worth_making(bid))
        .or(found)
}

#[cfg(test)]
fn priority_actions(state: &GameState, player: PlayerId) -> Vec<CandidateAction> {
    priority_actions_with_probe(state, player, None)
}

pub(crate) fn priority_actions_with_probe(
    state: &GameState,
    player: PlayerId,
    probe: Option<&casting::PriorityCastProbe>,
) -> Vec<CandidateAction> {
    crate::game::casting::with_untap_witness_search_scope(|| {
        priority_actions_with_probe_inner(state, player, probe)
    })
}

fn priority_actions_with_probe_inner(
    state: &GameState,
    player: PlayerId,
    probe: Option<&casting::PriorityCastProbe>,
) -> Vec<CandidateAction> {
    let mut actions = Vec::new();
    // CR 733.2c + CR 724.5: the pass is issued only where the reducer's own pass guard admits it.
    if crate::game::priority::pass_priority_legality(state, player).is_ok() {
        actions.push(candidate(
            GameAction::PassPriority,
            TacticalClass::Pass,
            Some(player),
        ));
    }

    // CR 702.61a + CR 702.61b: While a spell with split second is on the stack,
    // players can't cast spells or activate non-mana abilities. Special actions
    // (PlayLand, Foretell) and mana abilities remain permitted.
    let split_second_active = crate::game::keywords::stack_has_split_second(state);
    let mana_source_selections = OnceCell::new();

    let p = &state.players[player.0 as usize];
    let is_main_phase = matches!(state.phase, Phase::PreCombatMain | Phase::PostCombatMain);
    let stack_empty = state.stack.is_empty();
    // CR 805.4a + CR 805.5a: under the shared team turns option the active
    // TEAM takes the turn, and any member may act when the team has priority.
    // Sorcery-speed gates (land, foretell, plot, room unlock) treat every
    // living teammate of the active player as active, through the shared
    // membership authority.
    let is_active = crate::game::restrictions::acts_on_active_turn(state, player);
    let activation_restriction_gates =
        crate::game::restrictions::ActivationRestrictionStaticGates::compute(state);

    if crate::game::planechase::can_roll_planar_die(state, player) {
        actions.push(candidate(
            GameAction::RollPlanarDie,
            TacticalClass::Utility,
            Some(player),
        ));
    }

    // CR 805.4c: Each player on a team may play a land during each of that
    // team's turns. Under shared team turns the allowance is per-player, so a
    // teammate who has not played their land is still offered theirs after the
    // representative plays theirs. Mirrors `land_play_allowance_refusal`.
    if is_main_phase
        && stack_empty
        && is_active
        && !crate::game::static_abilities::land_allowance_reached(state, player)
        // CR 305.2: Don't offer PlayLand candidates while the player is under a
        // CantPlayLand prohibition — mirrors the runtime guard in handle_play_land.
        && !crate::game::static_abilities::player_has_static_other(state, player, "CantPlayLand")
    {
        for &obj_id in &p.hand {
            if let Some(obj) = state.objects.get(&obj_id) {
                // CR 712.9: Also detect MDFCs where the back face is a land
                let is_playable_land = obj.card_types.core_types.contains(&CoreType::Land)
                    || obj.back_face.as_ref().is_some_and(|bf| {
                        bf.layout_kind == Some(LayoutKind::Modal)
                            && bf.card_types.core_types.contains(&CoreType::Land)
                    });
                // CR 305.1: Don't offer a land whose specific card is denied by
                // a `PlayLands` restriction (Conjurer's Ban) — mirrors the
                // blanket `CantPlayLand` gate above, but per-object.
                if is_playable_land && !casting::is_blocked_by_cant_play_lands(state, player, obj) {
                    actions.push(candidate(
                        GameAction::PlayLand {
                            object_id: obj_id,
                            card_id: obj.card_id,
                        },
                        TacticalClass::Land,
                        Some(player),
                    ));
                }
            }
        }
        // CR 604.2 + CR 305.1: Lands playable from graveyard via static permission
        for (obj_id, _source) in casting::graveyard_lands_playable_by_permission(state, player) {
            if let Some(obj) = state.objects.get(&obj_id) {
                if !casting::is_blocked_by_cant_play_lands(state, player, obj) {
                    actions.push(candidate(
                        GameAction::PlayLand {
                            object_id: obj_id,
                            card_id: obj.card_id,
                        },
                        TacticalClass::Land,
                        Some(player),
                    ));
                }
            }
        }
        // CR 401.5 + CR 305.1: Land on top of library playable via
        // `TopOfLibraryCastPermission { play_mode: Play }` (Future Sight,
        // Bolas's Citadel, Magus of the Future).
        for top_id in casting::top_of_library_lands_playable_by_permission(state, player) {
            if let Some(obj) = state.objects.get(&top_id) {
                if !casting::is_blocked_by_cant_play_lands(state, player, obj) {
                    actions.push(candidate(
                        GameAction::PlayLand {
                            object_id: top_id,
                            card_id: obj.card_id,
                        },
                        TacticalClass::Land,
                        Some(player),
                    ));
                }
            }
        }
        for (obj_id, _source) in casting::exile_lands_playable_by_permission(state, player) {
            if let Some(obj) = state.objects.get(&obj_id) {
                if !casting::is_blocked_by_cant_play_lands(state, player, obj) {
                    actions.push(candidate(
                        GameAction::PlayLand {
                            object_id: obj_id,
                            card_id: obj.card_id,
                        },
                        TacticalClass::Land,
                        Some(player),
                    ));
                }
            }
        }
    }

    // CR 702.61a: Spells and non-mana activated abilities are suppressed by split second.
    if !split_second_active {
        // CR 601.2g-h: Mana abilities are activated before the total cost is
        // paid. When every available capability requires a sacrifice, retain
        // the spell offer but stop at that irreversible source choice.
        for object_id in casting::spell_objects_available_to_cast(state, player) {
            let Some(obj) = state.objects.get(&object_id) else {
                continue;
            };
            let selections = mana_source_selections
                .get_or_init(|| mana_sources::activatable_mana_source_selections(state, player));
            if let Some(payment_mode) = casting::castable_spell_payment_mode_with_probe(
                state, player, object_id, selections, probe,
            ) {
                actions.push(candidate(
                    GameAction::CastSpell {
                        object_id,
                        card_id: obj.card_id,
                        targets: Vec::new(),

                        payment_mode,
                    },
                    TacticalClass::Spell,
                    Some(player),
                ));
            }
        }

        // CR 601.2b + CR 118.9a: Opt-in CastFromHandFree once-per-turn candidates
        // (Zaffai and the Tempests). Each (hand spell, source) pair that passes the
        // filter AND hasn't had its slot consumed this turn yields one candidate.
        for (object_id, source_id, _freq) in
            casting::hand_cast_free_candidates_with_probe(state, player, probe)
        {
            let Some(obj) = state.objects.get(&object_id) else {
                continue;
            };
            actions.push(candidate(
                GameAction::CastSpellForFree {
                    object_id,
                    card_id: obj.card_id,
                    source_id,

                    payment_mode: CastPaymentMode::Auto,
                },
                TacticalClass::Spell,
                Some(player),
            ));
        }

        let mut prepare_castability_sim: Option<GameState> = None;
        for &obj_id in &state.battlefield {
            if let Some(obj) = state.objects.get(&obj_id) {
                let controls = obj.controller == player;
                // CR 602.2: a permanent's activated abilities are its controller's
                // to activate "unless the object specifically says otherwise"
                // (Oft-Nabbed Goat, Mercenaries) — those are offered to the other
                // players it names. The legality authority below decides each one.
                if controls || casting::object_permits_non_controller_activation(state, player, obj)
                {
                    for (i, ability_def) in casting::activated_ability_definitions(state, obj_id) {
                        if ability_def.kind != crate::types::ability::AbilityKind::Activated
                            || crate::game::mana_abilities::is_mana_ability(&ability_def)
                        {
                            continue;
                        }
                        // CR 602.2b + CR 601.2g: offered in the payment mode the
                        // reducer honours — `Manual` only when no automatic
                        // payment can complete the activation.
                        if let Some(payment_mode) = casting::activation_offer_payment_mode(
                            state,
                            player,
                            obj_id,
                            i,
                            &activation_restriction_gates,
                        ) {
                            actions.push(candidate(
                                GameAction::ActivateAbility {
                                    source_id: obj_id,
                                    ability_index: i,
                                    payment_mode,
                                },
                                TacticalClass::Ability,
                                Some(player),
                            ));
                        }
                    }
                }
                if controls {
                    // CR 702.xxx: Prepare (Strixhaven) — priority-time offer to
                    // cast a copy of the prepare-spell face. Gated on
                    // `prepared.is_some()` (single-authority state flag managed
                    // by `game::effects::prepare`). Assign when WotC publishes
                    // SOS CR update.
                    if obj.prepared.is_some() {
                        let simulated =
                            prepare_castability_sim.get_or_insert_with(|| state.clone());
                        if prepare::can_cast_prepared_copy_now_with_simulation(
                            simulated, player, obj_id,
                        ) {
                            actions.push(candidate(
                                GameAction::CastPreparedCopy { source: obj_id },
                                TacticalClass::Spell,
                                Some(player),
                            ));
                        }
                    }
                }
            }
        }

        // CR 114.4 + CR 602.1: Command-zone activated abilities (Momir Basic
        // emblem). Mirrors the battlefield loop above; `can_activate_ability_now`
        // honors each ability's `activation_zone` (casting.rs), so legality is
        // unchanged. Gated on the format's command-zone capability so non-Momir
        // games pay no extra scan.
        if state.format_config.command_zone {
            for &obj_id in &state.command_zone {
                if let Some(obj) = state.objects.get(&obj_id) {
                    if obj.controller == player {
                        for (i, ability_def) in
                            casting::activated_ability_definitions(state, obj_id)
                        {
                            if ability_def.kind != crate::types::ability::AbilityKind::Activated
                                || crate::game::mana_abilities::is_mana_ability(&ability_def)
                            {
                                continue;
                            }
                            // CR 602.2b + CR 601.2g: the payment mode the reducer
                            // honours, as for the battlefield loop above.
                            if let Some(payment_mode) = casting::activation_offer_payment_mode(
                                state,
                                player,
                                obj_id,
                                i,
                                &activation_restriction_gates,
                            ) {
                                actions.push(candidate(
                                    GameAction::ActivateAbility {
                                        source_id: obj_id,
                                        ability_index: i,
                                        payment_mode,
                                    },
                                    TacticalClass::Ability,
                                    Some(player),
                                ));
                            }
                        }
                    }
                }
            }
        }

        if is_main_phase && stack_empty && is_active {
            // CR 709.5e: the unlockable doors come from `room::eligible_doors`,
            // the same authority the human offer reads
            // (`room::priority_unlock_room_door_announcements`). Enumerating
            // them here by hand answered differently for a permanent that is a
            // COPY of a Room: its own `back_face` is empty, so the right door —
            // which `room::effective_room_halves` reads off the COPIED halves
            // (CR 709.5b + CR 707.2) — never appeared, and a bot could never
            // unlock it.
            for &obj_id in &state.battlefield {
                let Some(obj) = state.objects.get(&obj_id) else {
                    continue;
                };
                if obj.controller != player {
                    continue;
                }
                for (_, door) in crate::game::room::eligible_doors(
                    state,
                    obj_id,
                    crate::types::ability::DoorLockOp::Unlock,
                ) {
                    actions.push(candidate(
                        GameAction::UnlockRoomDoor {
                            object_id: obj_id,
                            door,
                        },
                        TacticalClass::Ability,
                        Some(player),
                    ));
                }
            }
        }

        for obj_id in super::off_battlefield_activation_sources(state, player) {
            for i in super::ordinary_activation_indices(state, player, obj_id, None) {
                if let Some(payment_mode) = casting::activation_offer_payment_mode(
                    state,
                    player,
                    obj_id,
                    i,
                    &activation_restriction_gates,
                ) {
                    actions.push(candidate(
                        GameAction::ActivateAbility {
                            source_id: obj_id,
                            ability_index: i,
                            payment_mode,
                        },
                        TacticalClass::Ability,
                        Some(player),
                    ));
                }
            }
        }
    }

    // CR 605.1a + CR 605.3b: Hand-zone mana abilities (Elvish Spirit Guide
    // class) are still legal under split second because they are mana
    // abilities. Non-mana hand activations remain in the split-second-gated
    // block above.
    for &obj_id in &state.players[player.0 as usize].hand {
        if let Some(obj) = state.objects.get(&obj_id) {
            // CR 108.4 + CR 108.4a: owner fallback for a card with no
            // controller, mirroring the non-mana hand loop above.
            if obj.owner == player {
                for (i, ability_def) in obj.abilities.iter().enumerate() {
                    if ability_def.kind == crate::types::ability::AbilityKind::Activated
                        && ability_def.activation_zone == Some(crate::types::zones::Zone::Hand)
                        && crate::game::mana_abilities::is_mana_ability(ability_def)
                        && crate::game::mana_abilities::can_activate_mana_ability_now(
                            state,
                            player,
                            obj_id,
                            i,
                            ability_def,
                        )
                    {
                        actions.push(candidate(
                            GameAction::ActivateAbility {
                                source_id: obj_id,
                                ability_index: i,
                                payment_mode: CastPaymentMode::Auto,
                            },
                            TacticalClass::Mana,
                            Some(player),
                        ));
                    }
                }
            }
        }
    }

    // CR 605.1a + CR 605.3b: Graveyard-zone mana abilities (Jack-o'-Lantern's
    // "{1}, Exile this card from your graveyard: Add one mana of any color")
    // remain legal under split second because they are mana abilities, so this
    // loop lives outside the split-second-gated block — mirroring the hand-zone
    // mana loop above. CR 602.2: only the object's controller — or its owner,
    // when it has none (CR 108.4 + CR 108.4a) — can activate it.
    for &obj_id in state.graveyard_of(player) {
        if let Some(obj) = state.objects.get(&obj_id) {
            if obj.owner == player {
                for (i, ability_def) in obj.abilities.iter().enumerate() {
                    if ability_def.kind == crate::types::ability::AbilityKind::Activated
                        && ability_def.activation_zone == Some(crate::types::zones::Zone::Graveyard)
                        && crate::game::mana_abilities::is_mana_ability(ability_def)
                        && crate::game::mana_abilities::can_activate_mana_ability_now(
                            state,
                            player,
                            obj_id,
                            i,
                            ability_def,
                        )
                    {
                        actions.push(candidate(
                            GameAction::ActivateAbility {
                                source_id: obj_id,
                                ability_index: i,
                                payment_mode: CastPaymentMode::Auto,
                            },
                            TacticalClass::Mana,
                            Some(player),
                        ));
                    }
                }
            }
        }
    }

    // CR 116.2b + CR 702.37e / CR 702.168d / CR 701.40b: turning a face-down
    // permanent face up is a special action available ANY time its controller
    // has priority — no timing gate, no stack, either player's turn.
    //
    // Offered from the same admission authority the Priority preflight uses
    // (`morph::turn_face_up_offer`), so the engine's progress gate and the list
    // the client renders cannot disagree. They did until now: the reducer
    // accepted `GameAction::TurnFaceUp` and the preflight counted it as
    // progress, but this list never emitted it, so no client could ever send it
    // and the whole morph / megamorph / disguise / manifest / cloak class was
    // unturnable in play (#6732, #4381).
    //
    // Split second does NOT stop it: CR 702.61b prohibits casting spells and
    // activating abilities, and a special action is neither (CR 116.1).
    for &object_id in &state.battlefield {
        let Some(object) = state.objects.get(&object_id) else {
            continue;
        };
        if !object.face_down || object.controller != player {
            continue;
        }
        let x = match crate::game::morph::turn_face_up_offer(state, player, object_id) {
            Some(crate::game::morph::TurnFaceUpOffer::Ready) => Some(0),
            // CR 107.3d: offer the announcement, not a value chosen for the player.
            Some(crate::game::morph::TurnFaceUpOffer::RequiresChosenX(_)) => None,
            None => continue,
        };
        actions.push(candidate(
            GameAction::TurnFaceUp { object_id, x },
            TacticalClass::Ability,
            Some(player),
        ));
    }

    // CR 702.106c / CR 116.2j / CR 905.4a: turning a face-down hidden agenda conspiracy in
    // the command zone face up is a special action available any time its
    // controller has priority.
    for &object_id in &state.command_zone {
        if let Some(crate::game::morph::TurnFaceUpOffer::Ready) =
            crate::game::morph::turn_face_up_offer(state, player, object_id)
        {
            actions.push(candidate(
                GameAction::TurnFaceUp {
                    object_id,
                    x: Some(0),
                },
                TacticalClass::Ability,
                Some(player),
            ));
        }
    }

    // CR 702.143a-b: Foretell is a priority-time special action from hand
    // during the player's own turn. It does not use the stack; the runtime
    // handler pays {2}, exiles the card, marks it foretold, and grants the
    // later-turn foretell-cost cast permission.
    if is_active {
        for &object_id in &state.players[player.0 as usize].hand {
            let Some(obj) = state.objects.get(&object_id) else {
                continue;
            };
            if casting::can_foretell_card(state, player, object_id) {
                actions.push(candidate(
                    GameAction::Foretell {
                        object_id,
                        card_id: obj.card_id,
                    },
                    TacticalClass::Ability,
                    Some(player),
                ));
            }
        }
    }

    // CR 702.170f + CR 116.2k: Plot the top card of the library as a special
    // action (Fblthp, Lost on the Range). Surfaced as the runtime-granted
    // activated plot ability that lives only on the authorized top card, offered
    // via the existing `GameAction::ActivateAbility` — a top-card-only query,
    // never a generic library loop (no non-top library card carries the ability).
    // `can_activate_ability_now` independently enforces the CR 702.170a sorcery-
    // speed timing (main phase + empty stack + active player); the `is_active`
    // + `stack_empty` guard just short-circuits the battlefield scan off-turn.
    if is_active && stack_empty {
        if let Some((top_id, _src_id)) = casting::top_of_library_plot_source(state, player) {
            for (i, ability_def) in casting::activated_ability_definitions(state, top_id) {
                if ability_def.kind == crate::types::ability::AbilityKind::Activated
                    && ability_def.activation_zone == Some(crate::types::zones::Zone::Library)
                    && !crate::game::mana_abilities::is_mana_ability(&ability_def)
                    && casting::can_activate_ability_now_with_restriction_gates(
                        state,
                        player,
                        top_id,
                        i,
                        &activation_restriction_gates,
                    )
                {
                    actions.push(candidate(
                        GameAction::ActivateAbility {
                            source_id: top_id,
                            ability_index: i,
                            payment_mode: CastPaymentMode::Auto,
                        },
                        TacticalClass::Ability,
                        Some(player),
                    ));
                }
            }
        }
    }

    // CR 702.61a: Crew/Saddle/Station are activated abilities — blocked by split second.
    if !split_second_active {
        // Loop-invariant hoist: the set of this player's untapped creatures (and
        // the crew-eligible subset) is identical for every Vehicle/Mount/
        // Spacecraft, so compute it once instead of re-scanning the whole
        // battlefield per permanent. Each per-permanent check below still applies
        // its own `cid != obj_id` self-exclusion, so behavior is byte-identical.
        crate::game::perf_counters::record_crew_eligibility_scan();
        let untapped_creatures: Vec<ObjectId> = state
            .battlefield
            .iter()
            .copied()
            // CR 701.26a + CR 508.1f: crew/saddle/station all tap the chosen
            // creature, so a "can't become tapped" creature is never eligible
            // (attacking, CR 508.1f, is the only exemption and is not a cost).
            .filter(|&cid| crate::game::engine::is_tappable_creature_for_cost(state, cid, player))
            .collect();
        // CR 702.122a: Crew additionally excludes creatures with a "can't crew"
        // static (card-identity authority `object_has_cant_crew`, which depends
        // only on the creature id). Saddle/Station have no such restriction.
        let crew_eligible: Vec<ObjectId> = untapped_creatures
            .iter()
            .copied()
            .filter(|&cid| !crate::game::static_abilities::object_has_cant_crew(state, cid))
            .collect();

        // CR 702.122a: Crew actions for Vehicles (keyword action, not ActivateAbility).
        // Unlike Equip/Saddle, Crew has no "Activate only as a sorcery" restriction —
        // it can be activated any time the controller has priority.
        for &obj_id in &state.battlefield {
            if let Some(obj) = state.objects.get(&obj_id) {
                if obj.controller == player {
                    for kw in &obj.keywords {
                        if let crate::types::keywords::Keyword::Crew { once_per_turn, .. } = kw {
                            // CR 602.5 + CR 702.122a: Do not offer Crew when a
                            // `CantActivateDuring` static blocks this Vehicle's abilities.
                            if casting::non_mana_keyword_activation_block_reason(
                                state,
                                player,
                                obj_id,
                                split_second_active,
                            )
                            .is_some()
                            {
                                break;
                            }
                            // CR 602.5b: "Activate only once each turn" — don't offer a
                            // second crew candidate for a Vehicle already crewed this turn.
                            if matches!(
                                once_per_turn.as_deref(),
                                Some(
                                    crate::types::ability::ActivationRestriction::OnlyOnceEachTurn
                                )
                            ) && crate::game::engine::crew_activated_this_turn_contains(
                                state, obj_id,
                            ) {
                                break;
                            }
                            // CR 702.122a: a Vehicle can't crew itself, so exclude
                            // `obj_id` (a crewed Vehicle is an artifact creature).
                            let has_eligible = crew_eligible.iter().any(|&cid| cid != obj_id);
                            if has_eligible {
                                actions.push(candidate(
                                    GameAction::CrewVehicle {
                                        vehicle_id: obj_id,
                                        creature_ids: vec![],
                                    },
                                    TacticalClass::Utility,
                                    Some(player),
                                ));
                            }
                            break; // One crew action per Vehicle
                        }
                    }
                }
            }
        }

        // CR 702.171a: Saddle actions for Mounts (keyword action, not
        // ActivateAbility). Sorcery-speed only — the duplicate check here keeps the
        // AI search tree free of illegal candidates (mirrors the Station guard).
        if crate::game::restrictions::is_sorcery_speed_window(state, player) {
            for &obj_id in &state.battlefield {
                if let Some(obj) = state.objects.get(&obj_id) {
                    if obj.controller != player {
                        continue;
                    }
                    if !obj
                        .keywords
                        .iter()
                        .any(|k| matches!(k, crate::types::keywords::Keyword::Saddle(_)))
                    {
                        continue;
                    }
                    // CR 602.5 + CR 702.171a: Do not offer Saddle when blocked by
                    // a `CantActivateDuring` static.
                    if casting::non_mana_keyword_activation_block_reason(
                        state,
                        player,
                        obj_id,
                        split_second_active,
                    )
                    .is_some()
                    {
                        continue;
                    }
                    // CR 702.171a: Saddle taps "any number of OTHER untapped
                    // creatures", so the Mount can't saddle itself — preserve the
                    // `cid != obj_id` self-skip.
                    let has_eligible = untapped_creatures.iter().any(|&cid| cid != obj_id);
                    if has_eligible {
                        actions.push(candidate(
                            GameAction::SaddleMount {
                                mount_id: obj_id,
                                creature_ids: vec![],
                            },
                            TacticalClass::Utility,
                            Some(player),
                        ));
                    }
                }
            }
        }

        // CR 702.184a: Station actions for Spacecraft (keyword action, not
        // ActivateAbility). Sorcery-speed only — guarded by the priority arm of
        // `handle_station_activation`; duplicating the check here keeps the AI
        // search tree free of illegal candidates.
        if crate::game::restrictions::is_sorcery_speed_window(state, player) {
            for &obj_id in &state.battlefield {
                if let Some(obj) = state.objects.get(&obj_id) {
                    if obj.controller != player {
                        continue;
                    }
                    if !obj
                        .keywords
                        .iter()
                        .any(|k| matches!(k, crate::types::keywords::Keyword::Station))
                    {
                        continue;
                    }
                    // CR 602.5 + CR 702.184a: Do not offer Station when blocked by
                    // a `CantActivateDuring` static.
                    if casting::non_mana_keyword_activation_block_reason(
                        state,
                        player,
                        obj_id,
                        split_second_active,
                    )
                    .is_some()
                    {
                        continue;
                    }
                    // CR 702.184a: Station taps "ANOTHER untapped creature you
                    // control", so the Spacecraft can't station itself — preserve
                    // the `cid != obj_id` self-skip.
                    let has_eligible = untapped_creatures.iter().any(|&cid| cid != obj_id);
                    if has_eligible {
                        actions.push(candidate(
                            GameAction::ActivateStation {
                                spacecraft_id: obj_id,
                                creature_id: None,
                            },
                            TacticalClass::Utility,
                            Some(player),
                        ));
                    }
                }
            }
        }
    }

    // NOTE: TapLandForMana is intentionally excluded from priority candidates.
    // The engine auto-taps mana sources during mana payment (pay_mana_cost → auto_tap_mana_sources),
    // so the AI never needs to manually tap lands during priority. Including them
    // pollutes the search tree — shallow evaluations see "hand unchanged" for tapping
    // vs "hand shrinks" for casting, causing the AI to prefer tapping over casting.
    // Mana tap candidates are still generated for ManaPayment/UnlessPayment contexts
    // via mana_payment_actions().

    // CR 702.139a: Companion special action — pay {3} to put companion into hand.
    if crate::game::companion::can_activate_companion(state, player) {
        actions.push(candidate(
            GameAction::CompanionToHand,
            TacticalClass::Ability,
            Some(player),
        ));
    }

    // CR 116.2c: pay a continuous effect's printed cost to end it ("You may pay
    // {W} to end this effect"). No timing gate — the rule grants the action "any
    // time they have priority, unless that effect specifies another timing
    // restriction", and no card in this class states one, so unlike
    // `CompanionToHand` above there is no sorcery-speed window to check.
    //
    // This enumeration is the ONLY offering path: `engine.rs`'s dispatcher ends
    // in a catch-all, so a missing entry here leaves the action legal but
    // undiscoverable rather than producing a compile error.
    for offer in crate::game::end_continuous_effect::end_continuous_effect_candidates(state, player)
    {
        actions.push(candidate(
            GameAction::EndContinuousEffect {
                group: offer.group,
                source_name: offer.source_name,
                cost: offer.cost,
            },
            TacticalClass::Ability,
            Some(player),
        ));
    }

    // CR 702.49: Offer Ninjutsu-family activations during combat
    // CR 702.61a: Ninjutsu is an activated ability — blocked by split second.
    // CR 805.5a: any living teammate may act when the team has priority.
    if !split_second_active && is_active {
        let family_cards = keywords::ninjutsu_family_activatable_sources(state, player);
        for (ninjutsu_object_id, _card_id, variant, cost) in &family_cards {
            // CR 602.5 + CR 702.49a: Do not offer Ninjutsu when blocked by a
            // `CantActivateDuring` static.
            if casting::non_mana_keyword_activation_block_reason(
                state,
                player,
                *ninjutsu_object_id,
                split_second_active,
            )
            .is_some()
            {
                continue;
            }
            let returnable = keywords::returnable_creatures_for_variant(state, player, variant);
            let timing_ok = keywords::ninjutsu_timing_ok(&state.phase, variant);
            if timing_ok {
                // CR 702.49a/d: Only offer ninjutsu if the player can afford its activation cost.
                let can_afford = casting::can_pay_ability_mana_cost_after_auto_tap(
                    state,
                    player,
                    *ninjutsu_object_id,
                    None,
                    cost,
                );
                if !can_afford {
                    continue;
                }
                for &creature_id in &returnable {
                    actions.push(candidate(
                        GameAction::ActivateNinjutsu {
                            ninjutsu_object_id: *ninjutsu_object_id,
                            creature_to_return: creature_id,
                        },
                        TacticalClass::Ability,
                        Some(player),
                    ));
                }
            }
        }
    }

    // CR 702.190a: Offer Sneak-casts from HAND during declare blockers. For
    // each hand object the player owns with an effective Sneak cost
    // (intrinsic or granted via an off-zone keyword rider), pair it with each
    // of the player's unblocked attackers as the cost-payment creature.
    // Applies to any card type — CR 702.190a does not restrict the printed
    // keyword to permanent spells; CR 702.190b's enter-attacking-alongside
    // only applies when the cast spell is a permanent (handled at
    // resolution).
    // CR 702.61a: Sneak is a spell cast — blocked by split second.
    if !split_second_active
        && state.active_player == player
        && state.phase == Phase::DeclareBlockers
    {
        let unblocked: Vec<ObjectId> = crate::game::combat::unblocked_attackers(state)
            .into_iter()
            .filter(|&id| {
                state
                    .objects
                    .get(&id)
                    .is_some_and(|o| o.controller == player)
            })
            .collect();
        if !unblocked.is_empty() {
            let hand_ids: Vec<ObjectId> = state
                .players
                .iter()
                .find(|p| p.id == player)
                .map(|p| p.hand.iter().copied().collect::<Vec<_>>())
                .unwrap_or_default();
            for hand_id in hand_ids {
                if keywords::effective_sneak_cost(state, hand_id).is_none() {
                    continue;
                }
                // CR 601.2g-h: Mana abilities are activated before the total
                // cost is paid, so affordability must consider mana that those
                // activations can produce, including irreversible manual ones.
                let Some(card_id) = state.objects.get(&hand_id).map(|o| o.card_id) else {
                    continue;
                };
                for &creature_id in &unblocked {
                    let Some(prepared_cost) = casting::effective_spell_cost_for_variant(
                        state,
                        player,
                        hand_id,
                        crate::types::game_state::CastingVariant::Sneak {
                            returned_creature: creature_id,
                            placement: None,
                        },
                    ) else {
                        continue;
                    };
                    let selections = mana_source_selections.get_or_init(|| {
                        mana_sources::activatable_mana_source_selections(state, player)
                    });
                    let Some(payment_mode) = casting::prepared_spell_payment_verdict_with_probe(
                        state,
                        player,
                        hand_id,
                        &prepared_cost,
                        selections,
                        probe,
                    ) else {
                        continue;
                    };
                    actions.push(candidate(
                        GameAction::CastSpellAsSneak {
                            hand_object: hand_id,
                            card_id,
                            creature_to_return: creature_id,

                            payment_mode,
                        },
                        TacticalClass::Ability,
                        Some(player),
                    ));
                }
            }
        }
    }

    // CR 702.188a: Offer Web-slinging casts from hand by pairing each
    // Web-slinging spell with each tapped creature the caster controls.
    // Unlike Sneak, Web-slinging grants no special timing permission; the
    // casting helper below enforces normal spell timing plus restrictions.
    if !split_second_active {
        let tapped_creatures: Vec<ObjectId> = state
            .objects
            .iter()
            .filter_map(|(&id, obj)| {
                (obj.zone == Zone::Battlefield
                    && obj.controller == player
                    && obj.tapped
                    && obj.card_types.core_types.contains(&CoreType::Creature))
                .then_some(id)
            })
            .collect();
        if !tapped_creatures.is_empty() {
            let hand_ids: Vec<ObjectId> = state
                .players
                .iter()
                .find(|p| p.id == player)
                .map(|p| p.hand.iter().copied().collect::<Vec<_>>())
                .unwrap_or_default();
            for hand_id in hand_ids {
                if keywords::effective_web_slinging_cost(state, player, hand_id).is_none() {
                    continue;
                }
                let Some(card_id) = state.objects.get(&hand_id).map(|o| o.card_id) else {
                    continue;
                };
                for &creature_id in &tapped_creatures {
                    let Some(prepared_cost) = casting::effective_spell_cost_for_variant(
                        state,
                        player,
                        hand_id,
                        crate::types::game_state::CastingVariant::WebSlinging {
                            returned_creature: creature_id,
                        },
                    ) else {
                        continue;
                    };
                    let selections = mana_source_selections.get_or_init(|| {
                        mana_sources::activatable_mana_source_selections(state, player)
                    });
                    let Some(payment_mode) = casting::prepared_spell_payment_verdict_with_probe(
                        state,
                        player,
                        hand_id,
                        &prepared_cost,
                        selections,
                        probe,
                    ) else {
                        continue;
                    };
                    actions.push(candidate(
                        GameAction::CastSpellAsWebSlinging {
                            hand_object: hand_id,
                            card_id,
                            creature_to_return: creature_id,

                            payment_mode,
                        },
                        TacticalClass::Spell,
                        Some(player),
                    ));
                }
            }
        }
    }

    actions
}

fn target_step_actions(
    player: PlayerId,
    target_slots: &[TargetSelectionSlot],
    current_slot: usize,
    current_legal_targets: &[TargetRef],
) -> Vec<CandidateAction> {
    let mut actions: Vec<CandidateAction> = current_legal_targets
        .iter()
        .cloned()
        .map(|target| {
            candidate(
                GameAction::ChooseTarget {
                    target: Some(target),
                },
                TacticalClass::Target,
                Some(player),
            )
        })
        .collect();

    if target_slots
        .get(current_slot)
        .is_some_and(|slot| slot.optional)
    {
        actions.push(candidate(
            GameAction::ChooseTarget { target: None },
            TacticalClass::Target,
            Some(player),
        ));
    }

    actions
}

fn attacker_actions(
    state: &GameState,
    player: PlayerId,
    valid_attacker_ids: &[ObjectId],
    valid_attack_targets: &[AttackTarget],
    targets_by_attacker: Option<&std::collections::HashMap<ObjectId, Vec<AttackTarget>>>,
) -> Vec<CandidateAction> {
    // CR 508.1a–d: build heuristic proposals from the engine's PER-ATTACKER legal
    // map (falling back to the aggregate list only when the map is legacy-absent),
    // then run each proposal through the single engine completion authority
    // (`complete_attacker_proposal`). Completion returns a legal proposal unchanged
    // and repairs an illegal / under-max / taxed one into the deterministic tax-free
    // maximum witness — so every emitted candidate is engine-legal by construction,
    // no aggregate-only-illegal (target,attacker) pairing escapes, and the empty and
    // forced-multi cases are covered without a bespoke forced-legal builder.
    let legal_for = |id: ObjectId| -> Vec<AttackTarget> {
        match targets_by_attacker {
            Some(map) => map.get(&id).cloned().unwrap_or_default(),
            None => valid_attack_targets.to_vec(),
        }
    };

    // Proposal set: empty, each (attacker → its own legal target) single, and an
    // alpha-strike per shared target (only attackers that legally reach it).
    let mut proposals: Vec<Vec<(ObjectId, AttackTarget)>> = vec![Vec::new()];
    for &id in valid_attacker_ids {
        for target in legal_for(id) {
            proposals.push(vec![(id, target)]);
        }
    }
    if valid_attacker_ids.len() > 1 {
        for &target in valid_attack_targets {
            let attacks: Vec<(ObjectId, AttackTarget)> = valid_attacker_ids
                .iter()
                .copied()
                .filter(|&id| legal_for(id).contains(&target))
                .map(|id| (id, target))
                .collect();
            if attacks.len() > 1 {
                proposals.push(attacks);
            }
        }
    }

    // Complete every proposal through the engine in ONE pass (shared constraints
    // model + single CR 508.1d solver run) and dedup on the resulting attack
    // assignment (completion collapses many illegal proposals to the same witness).
    let mut seen: HashSet<Vec<(ObjectId, AttackTarget)>> = HashSet::new();
    let mut actions = Vec::new();
    // CR 508.1d: the combat AI completes its own declaration with the tax
    // posture it planned, at the root and in rollouts alike. These enumerated
    // proposals carry no such plan, so they complete tax-free: no scorer here is
    // positioned to commit to paying for an arbitrary proposal.
    // CR 805.10b: a staged flow lists shares, not whole declarations. With
    // nothing staged the completion output is stageable by construction, so
    // emit it unchanged (zero added model builds on the common path). With
    // shares staged, filter through the reducer's own gate — one shared
    // model for the whole batch, not one sweep per candidate — so the list
    // never offers a move the submit would refuse.
    let gate_model = if state.staged_attack_declarations.is_empty() {
        None
    } else {
        Some(crate::game::combat::AttackDeclarationConstraints::build(
            state,
        ))
    };
    for action in crate::game::combat::complete_attacker_proposals(
        state,
        &proposals,
        crate::game::combat::CombatTaxPosture::Refuse,
    ) {
        if let GameAction::DeclareAttackers { attacks, bands } = &action {
            if let Some(constraints) = &gate_model {
                if crate::game::combat::staged_share_stageable_with(
                    state,
                    constraints,
                    player,
                    attacks,
                    bands,
                )
                .is_err()
                {
                    continue;
                }
            }
            let mut key = attacks.clone();
            key.sort_unstable();
            if seen.insert(key) {
                actions.push(candidate(action, TacticalClass::Attack, Some(player)));
            }
        }
    }
    if actions.is_empty() && !state.staged_attack_declarations.contains_key(&player) {
        // No proposal stages (e.g. a cap the combination would break): the
        // empty share always does while this seat still owes one, so the AI
        // still has a legal move and combat never stalls for lack of one.
        actions.push(candidate(
            GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            TacticalClass::Attack,
            Some(player),
        ));
    }

    actions
}

fn blocker_actions(
    state: &GameState,
    player: PlayerId,
    valid_blocker_ids: &[crate::types::identifiers::ObjectId],
    valid_block_targets: &std::collections::HashMap<
        crate::types::identifiers::ObjectId,
        Vec<crate::types::identifiers::ObjectId>,
    >,
    block_requirements: &std::collections::HashMap<
        crate::types::identifiers::ObjectId,
        crate::game::combat::BlockRequirement,
    >,
) -> Vec<CandidateAction> {
    let mut proposals = vec![Vec::new()];

    for &blocker_id in valid_blocker_ids {
        if let Some(targets) = valid_block_targets.get(&blocker_id) {
            for &attacker_id in targets {
                proposals.push(vec![(blocker_id, attacker_id)]);
            }
        }
    }

    // CR 509.1b + CR 702.111b: an attacker carrying menace or a `MinBlockers`
    // restriction can't be blocked except by `count` or more creatures, so every
    // one-blocker proposal seeded above is an illegal declaration against it and
    // `complete_blocker_proposals` collapses each to the same tax-free witness.
    // Without an explicit gang-block seed the defending player's whole candidate
    // set degenerates to "don't block" and the AI can never block a menace-class
    // attacker at all. Seed the bounded set of `count`-sized combinations drawn
    // from that attacker's own eligible blockers; legality is still decided by
    // `complete_blocker_proposals` below, which is the single authority.
    //
    // `block_requirements` only carries attackers whose floor exceeds 1 (see
    // `block_requirements_for_player`); the `<= 1` guard keeps that contract
    // local rather than assumed. Attackers are visited in `ObjectId` order so a
    // `HashMap` iteration order can't perturb candidate ordering (issue #4878).
    let mut gang_attackers: Vec<_> = block_requirements
        .iter()
        .filter(|(_, requirement)| requirement.count > 1)
        .map(|(&attacker_id, requirement)| (attacker_id, requirement.count as usize))
        .collect();
    gang_attackers.sort_unstable();
    for (attacker_id, needed) in gang_attackers {
        let eligible: Vec<crate::types::identifiers::ObjectId> = valid_blocker_ids
            .iter()
            .copied()
            .filter(|blocker_id| {
                valid_block_targets
                    .get(blocker_id)
                    .is_some_and(|targets| targets.contains(&attacker_id))
            })
            .collect();
        for combo in bounded_combinations_for_sizes(
            &eligible,
            [needed],
            GANG_BLOCK_POOL_CAP,
            GANG_BLOCK_CANDIDATE_CAP,
        ) {
            proposals.push(combo.into_iter().map(|b| (b, attacker_id)).collect());
        }
    }

    let mut seen = HashSet::new();
    crate::game::combat::complete_blocker_proposals(
        state,
        player,
        &proposals,
        crate::game::combat::CombatTaxPosture::Refuse,
    )
    .into_iter()
    .filter_map(|action| {
        let GameAction::DeclareBlockers { assignments } = &action else {
            return None;
        };
        let mut key = assignments.clone();
        key.sort_unstable();
        seen.insert(key)
            .then(|| candidate(action, TacticalClass::Block, Some(player)))
    })
    .collect()
}

fn select_cards_variants(
    player: PlayerId,
    cards: &[crate::types::identifiers::ObjectId],
    exact_count: Option<usize>,
) -> Vec<CandidateAction> {
    match exact_count {
        Some(count) => bounded_select_card_candidates(player, cards, [count]),
        None => {
            let mut actions = vec![candidate(
                GameAction::SelectCards { cards: Vec::new() },
                TacticalClass::Selection,
                Some(player),
            )];
            actions.push(candidate(
                GameAction::SelectCards {
                    cards: cards.to_vec(),
                },
                TacticalClass::Selection,
                Some(player),
            ));
            if cards.len() > 1 {
                for &card in cards {
                    actions.push(candidate(
                        GameAction::SelectCards { cards: vec![card] },
                        TacticalClass::Selection,
                        Some(player),
                    ));
                }
            }
            actions
        }
    }
}

/// A failed Suspend offer search may rule out payment only across domains it
/// can fully enumerate. Other carriers can still supply a positive witness.
pub(super) fn suspend_payment_candidates_are_exhaustive(
    state: &GameState,
    actions: &[GameAction],
) -> bool {
    match &state.waiting_for {
        WaitingFor::ManaPayment {
            convoke_mode: None, ..
        } => actions.iter().all(|action| match action {
            // Candidate mana activations, land taps included, use Auto. A nested
            // mana leg can have a different manually funded route that this
            // list doesn't offer.
            GameAction::ActivateAbility { .. } | GameAction::TapLandForMana { .. } => {
                casting::activates_mana_ability_without_mana_payment(state, action)
            }
            GameAction::PassPriority | GameAction::CancelCast => true,
            _ => false,
        }),
        WaitingFor::PayCost {
            kind:
                PayCostKind::Discard | PayCostKind::Sacrifice | PayCostKind::ExileFromManaZone { .. },
            choices,
            count: 1,
            resume: CostResume::ManaAbility { .. },
            ..
        } => {
            // Single-object choices are exhaustive if the pool fits. With
            // multiple objects, the mana ability can use the first selection
            // and the candidate generator lists combinations without ordering.
            choices.len() <= SELECTION_POOL_CAP
        }
        WaitingFor::ChooseManaColor {
            choice:
                crate::types::game_state::ManaChoicePrompt::SingleColor { .. }
                | crate::types::game_state::ManaChoicePrompt::Combination { .. },
            ..
        } => true,
        _ => false,
    }
}

fn bounded_select_card_candidates(
    player: PlayerId,
    cards: &[crate::types::identifiers::ObjectId],
    sizes: impl IntoIterator<Item = usize>,
) -> Vec<CandidateAction> {
    bounded_combinations_for_sizes(cards, sizes, SELECTION_POOL_CAP, SELECTION_CANDIDATE_CAP)
        .into_iter()
        .map(|combo| {
            candidate(
                GameAction::SelectCards { cards: combo },
                TacticalClass::Selection,
                Some(player),
            )
        })
        .collect()
}

/// CR 608.2d: bounded selections of a resolution-time chosen set, keeping only
/// those that satisfy its whole-set constraint (the same authority the handler
/// applies). An unconstrained choice offers the unfiltered bounded enumeration.
fn constrained_select_card_candidates(
    state: &GameState,
    player: PlayerId,
    cards: &[ObjectId],
    sizes: impl IntoIterator<Item = usize>,
    constraint: Option<&ChooseFromZoneConstraint>,
    mv_reading: crate::game::effects::choose_from_zone::TotalManaValueReading,
) -> Vec<CandidateAction> {
    let Some(constraint) = constraint else {
        return bounded_select_card_candidates(player, cards, sizes);
    };
    let sizes: Vec<usize> = sizes
        .into_iter()
        .filter(|&size| size <= cards.len())
        .collect();
    let max_pool_len = sizes
        .iter()
        .map(|&size| selection_pool_len(cards.len(), size))
        .max()
        .unwrap_or(0);
    let prepared = crate::game::effects::choose_from_zone::PreparedChooseFromZoneConstraint::new(
        state,
        &cards[..max_pool_len],
        constraint,
        mv_reading,
    );
    filtered_select_card_candidates(player, cards, sizes, |selection| {
        prepared.satisfies(state, selection)
    })
}

/// CR 601.2h: a spell-cost selection prompt offers only the selections its payment dispatch accepts.
fn pay_cost_select_card_candidates(
    state: &GameState,
    player: PlayerId,
    kind: &PayCostKind,
    resume: &CostResume,
    cards: &[ObjectId],
    sizes: impl IntoIterator<Item = usize>,
) -> Vec<CandidateAction> {
    let check = match resume {
        CostResume::Spell { spell } | CostResume::SpellCost { spell, .. } => {
            match crate::game::casting_costs::SpellSelectionCheck::new(state, player, kind, spell) {
                Ok(check) => check,
                // The dispatch refuses every selection when the check can't be prepared.
                Err(_) => return Vec::new(),
            }
        }
        CostResume::ManaAbility { .. }
        | CostResume::Resolution
        | CostResume::TeamTapPayment { .. }
        | CostResume::TurnFaceUp { .. } => None,
    };
    match check {
        Some(check) => {
            let sizes: Vec<usize> = sizes.into_iter().collect();
            let mut offered = filtered_select_card_candidates(
                player,
                cards,
                sizes.iter().copied(),
                |selection| check.keeps_companions_payable(selection),
            );
            // The enumeration reads only the leading cards, so an empty size takes
            // the authority's selection from the whole prompt.
            let largest = sizes.iter().copied().max().unwrap_or(0);
            let witness = check.selection_beside_companions(cards, largest);
            for size in sizes.into_iter().filter(|&size| size >= 1) {
                let offers_size = offered.iter().any(|offer| {
                    matches!(&offer.action, GameAction::SelectCards { cards } if cards.len() == size)
                });
                if !offers_size && size <= witness.len() && offered.len() < SELECTION_CANDIDATE_CAP
                {
                    offered.push(candidate(
                        GameAction::SelectCards {
                            cards: witness[..size].to_vec(),
                        },
                        TacticalClass::Selection,
                        Some(player),
                    ));
                }
            }
            offered
        }
        None => bounded_select_card_candidates(player, cards, sizes),
    }
}

/// The candidate cap counts legal selections only. Each requested size is
/// enumerated lazily over the capped pool and filtered through `is_legal`;
/// a first pass takes an equal share of the cap (at least one) from every size,
/// so each size with a legal selection is offered one whenever the sizes fit in
/// the cap, and a second pass fills what is left of the cap, smallest size
/// first. Every combination is built and checked at most once, so the
/// `is_legal` checks are bounded by the capped pool's subset count,
/// 2^`SELECTION_POOL_CAP`, plus one per size above the pool cap (which offers
/// only its leading cards, as the unconstrained enumeration does).
fn filtered_select_card_candidates(
    player: PlayerId,
    cards: &[ObjectId],
    sizes: impl IntoIterator<Item = usize>,
    is_legal: impl Fn(&[ObjectId]) -> bool,
) -> Vec<CandidateAction> {
    let mut legal_by_size: Vec<_> = sizes
        .into_iter()
        .filter(|&size| size <= cards.len())
        .map(|size| {
            LazyCombinations::new(&cards[..selection_pool_len(cards.len(), size)], size)
                .filter(|selection| is_legal(selection))
        })
        .collect();
    let share = (SELECTION_CANDIDATE_CAP / legal_by_size.len().max(1)).max(1);
    let mut seen = HashSet::new();
    let mut selections = Vec::new();
    for per_size_limit in [share, SELECTION_CANDIDATE_CAP] {
        for legal in &mut legal_by_size {
            let room = per_size_limit.min(SELECTION_CANDIDATE_CAP - selections.len());
            selections.extend(
                legal
                    .by_ref()
                    .filter(|selection| seen.insert(selection.clone()))
                    .take(room),
            );
        }
    }
    selections
        .into_iter()
        .map(|cards| {
            candidate(
                GameAction::SelectCards { cards },
                TacticalClass::Selection,
                Some(player),
            )
        })
        .collect()
}

/// The leading cards a `size`-card selection is drawn from: none for the empty
/// selection, the capped pool, or the first `size` cards above the cap.
fn selection_pool_len(cards: usize, size: usize) -> usize {
    if size == 0 {
        0
    } else if size > SELECTION_POOL_CAP {
        size
    } else {
        cards.min(SELECTION_POOL_CAP)
    }
}

/// CR 201.2b + CR 608.2d: bounded selections of a chosen set with disjoint qualities.
/// Under a name-only constraint, keep the first card per name as its representative.
/// Sample nonlands first, then descending mana value, breaking ties by prompt order.
/// For name-only up-to choices of two or more cards, prioritize representative
/// singletons and pairs across the full pool, then the greedy set and bounded
/// larger combinations. Other prompts start with the bounded sample and
/// backfill uncovered representatives and the greedy set when eligible.
/// Remaining capacity can offer copy singletons and same-name swaps, which can
/// differ in game state such as Skullbriar's retained counters (CR 101.1 and 122.2).
fn distinct_quality_select_card_candidates(
    state: &GameState,
    player: PlayerId,
    cards: &[ObjectId],
    count: usize,
    up_to: bool,
    qualities: &[SharedQuality],
    constraint: &ChooseFromZoneConstraint,
) -> Vec<CandidateAction> {
    let legal = |combo: &[ObjectId]| {
        crate::game::effects::choose_from_zone::selection_satisfies_constraint(
            state,
            combo,
            Some(constraint),
        )
    };
    // CR 201.2b: Cards with a name in common cannot be chosen together.
    // Group only for a name-only constraint, since copies can differ in
    // other qualities as well as in state such as retained counters.
    let groups_by_name = matches!(qualities, [SharedQuality::Name]);
    let mut name_groups = HashMap::<_, Vec<ObjectId>>::new();
    let mut representatives: Vec<_> = cards
        .iter()
        .copied()
        .filter(|id| {
            let Some(object) = state.objects.get(id).filter(|_| groups_by_name) else {
                return true;
            };
            let mut names: Vec<_> = crate::game::filter::object_shared_quality_values_public(
                object,
                &SharedQuality::Name,
                &state.all_creature_types,
            )
            .into_iter()
            .collect();
            names.sort_unstable();
            // A nameless object shares no name, so it stays individually eligible.
            if names.is_empty() {
                return true;
            }
            let group = name_groups.entry(names).or_default();
            group.push(*id);
            group.len() == 1
        })
        .collect();
    // CR 205.2a + CR 202.3: Use card type and mana value as relevance proxies
    // so pools with many distinct land names leave room for nonlands. CR 202.3d:
    // a split card off the stack has the combined mana value of its halves.
    representatives.sort_by_key(|id| {
        state.objects.get(id).map_or((true, Reverse(0)), |object| {
            (
                object.card_types.core_types.contains(&CoreType::Land),
                Reverse(object.effective_mana_value()),
            )
        })
    });
    let prioritize_pairs = groups_by_name && up_to && count >= 2;
    let cap = if prioritize_pairs {
        DISTINCT_NAME_CANDIDATE_CAP
    } else {
        SELECTION_CANDIDATE_CAP
    };
    let mut selections = if prioritize_pairs {
        (0..=2)
            .flat_map(|size| LazyCombinations::new(&representatives, size))
            .filter(|combo| legal(combo))
            .take(cap)
            .collect()
    } else {
        let mut selections = bounded_combinations_for_sizes(
            &representatives,
            (if up_to { 0 } else { count })..=count,
            SELECTION_POOL_CAP,
            cap,
        );
        selections.retain(|combo| legal(combo));
        if up_to && count > 0 {
            for &card in &representatives {
                if selections.len() >= cap {
                    break;
                }
                if !selections.iter().flatten().any(|&id| id == card)
                    && legal(std::slice::from_ref(&card))
                {
                    selections.push(vec![card]);
                }
            }
        }
        selections
    };
    if selections.len() < cap {
        let mut maximal = Vec::new();
        for &card in &representatives {
            if maximal.len() == count {
                break;
            }
            maximal.push(card);
            if !legal(&maximal) {
                maximal.pop();
            }
        }
        if maximal.len() >= 2 && (up_to || maximal.len() == count) && !selections.contains(&maximal)
        {
            selections.push(maximal);
        }
    }
    if prioritize_pairs && selections.len() < cap {
        let remaining = cap - selections.len();
        // Allow one extra result in case the greedy set is also in the sample.
        let mut larger = bounded_combinations_for_sizes(
            &representatives,
            3..=count.min(SELECTION_POOL_CAP),
            SELECTION_POOL_CAP,
            remaining + 1,
        );
        larger.retain(|combo| legal(combo) && !selections.contains(combo));
        larger.truncate(remaining);
        selections.extend(larger);
    }
    if up_to && count > 0 {
        for &card in cards {
            if selections.len() >= cap {
                break;
            }
            let singleton = vec![card];
            if !selections.contains(&singleton) && legal(&singleton) {
                selections.push(singleton);
            }
        }
    }
    if groups_by_name && selections.len() < cap {
        let siblings_by_representative: HashMap<_, _> = name_groups
            .values()
            .filter(|group| group.len() > 1)
            .map(|group| (group[0], &group[1..]))
            .collect();
        if !siblings_by_representative.is_empty() {
            // Visit only the selections from the earlier passes, so each
            // additional candidate differs from its original by one swap.
            'selections: for index in 0..selections.len() {
                if selections[index].len() < 2 {
                    continue;
                }
                let original = selections[index].clone();
                for (position, card) in original.iter().enumerate() {
                    let Some(&siblings) = siblings_by_representative.get(card) else {
                        continue;
                    };
                    for &sibling in siblings {
                        let mut swapped = original.clone();
                        swapped[position] = sibling;
                        if legal(&swapped) && !selections.contains(&swapped) {
                            selections.push(swapped);
                            if selections.len() == cap {
                                break 'selections;
                            }
                        }
                    }
                }
            }
        }
    }
    selections
        .into_iter()
        .map(|cards| {
            candidate(
                GameAction::SelectCards { cards },
                TacticalClass::Selection,
                Some(player),
            )
        })
        .collect()
}

/// CR 401.4 + CR 608.2d + CR 702.60a: The bottom-order response is a full
/// permutation of the revealed pile. The owner of those cards may arrange them
/// in any order (CR 401.4). `bounded_select_card_permutations` yields bounded
/// permutations (identity, alternate permutations, and reverse up to output cap).
fn bounded_select_card_permutations(
    player: PlayerId,
    cards: &[crate::types::identifiers::ObjectId],
) -> Vec<CandidateAction> {
    bounded_permutations(cards, SELECTION_CANDIDATE_CAP)
        .into_iter()
        .map(|permutation| {
            candidate(
                GameAction::SelectCards { cards: permutation },
                TacticalClass::Selection,
                Some(player),
            )
        })
        .collect()
}

fn remove_counter_cost_distribution_candidate(
    state: &GameState,
    player: PlayerId,
    cards: &[ObjectId],
    counter_type: &CounterMatch,
    count: u32,
) -> Vec<CandidateAction> {
    let mut remaining = count;
    let mut distribution = Vec::new();
    for mut row in crate::game::effects::counters::counter_removal_budgets(
        state,
        cards.iter().copied(),
        counter_type,
    )
    .iter()
    .flat_map(CounterRemovalBudget::rows)
    {
        if remaining == 0 {
            break;
        }
        row.count = row.count.min(remaining);
        remaining -= row.count;
        distribution.push(row);
    }
    if remaining == 0 {
        vec![candidate(
            GameAction::ChooseRemoveCounterCostDistribution { distribution },
            TacticalClass::Selection,
            Some(player),
        )]
    } else {
        Vec::new()
    }
}

fn mode_actions_from_available(
    player: PlayerId,
    available: &[usize],
    min: usize,
    max: usize,
) -> Vec<CandidateAction> {
    let mut actions = Vec::new();
    for pick_count in min..=max.min(available.len()) {
        for combo in combinations_usize(available, pick_count) {
            actions.push(candidate(
                GameAction::SelectModes { indices: combo },
                TacticalClass::Selection,
                Some(player),
            ));
        }
    }
    actions
}

fn sideboard_actions(state: &GameState, player: PlayerId) -> Vec<CandidateAction> {
    let Some(pool) = state.deck_pools.iter().find(|pool| pool.player == player) else {
        return Vec::new();
    };

    vec![candidate(
        GameAction::SubmitSideboard {
            main: deck_entries_to_counts(&pool.current_main),
            sideboard: deck_entries_to_counts(&pool.current_sideboard),
        },
        TacticalClass::Selection,
        Some(player),
    )]
}

fn deck_entries_to_counts(entries: &[DeckEntry]) -> Vec<DeckCardCount> {
    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    for entry in entries {
        if entry.count > 0 {
            *counts.entry(entry.card.name.clone()).or_insert(0) += entry.count;
        }
    }

    counts
        .into_iter()
        .map(|(name, count)| DeckCardCount { name, count })
        .collect()
}

fn named_choice_actions(
    state: &GameState,
    player: PlayerId,
    options: &[String],
    choice_type: &ChoiceType,
    source_display_name: Option<&str>,
) -> Vec<CandidateAction> {
    // CR 107.1a/b: an unbounded number choice ("a number 0 or greater") offers no
    // option list, so the AI must SAMPLE a domain it cannot enumerate. The sample
    // is deliberately small and game-relevant rather than a truncated 0..=N walk:
    // on Wheel of Misfortune the meaningful decisions are "bid nothing", "bid just
    // enough to wheel", and "bid past a life total", so the ladder is anchored to
    // the live life totals rather than to an arbitrary ceiling.
    //
    // Every candidate is filtered through `accepts_free_entry_answer`, the same
    // authority the answer seam uses, so the AI can never propose a value the
    // engine would then reject.
    if options.is_empty() {
        if let ChoiceType::NumberRange { min, max: None, .. } = choice_type {
            let highest_life = state
                .players
                .iter()
                .map(|p| p.life.max(0) as u32)
                .max()
                .unwrap_or(0);
            let mut sample: Vec<u32> = vec![
                *min,
                min.saturating_add(1),
                min.saturating_add(2),
                highest_life,
                highest_life.saturating_add(1),
            ];
            sample.sort_unstable();
            sample.dedup();
            return sample
                .into_iter()
                .map(|n| n.to_string())
                .filter(|choice| {
                    choice_type
                        .accepts_free_entry_answer(choice)
                        .unwrap_or(false)
                })
                .map(|choice| {
                    candidate(
                        GameAction::ChooseOption { choice },
                        TacticalClass::Selection,
                        Some(player),
                    )
                })
                .collect();
        }
    }

    if options.is_empty() && matches!(choice_type, ChoiceType::CardName { .. }) {
        return card_name_choice_candidates(state, player, source_display_name)
            .into_iter()
            .map(|choice| {
                candidate(
                    GameAction::ChooseOption { choice },
                    TacticalClass::Selection,
                    Some(player),
                )
            })
            .collect();
    }

    options
        .iter()
        .cloned()
        .map(|choice| {
            candidate(
                GameAction::ChooseOption { choice },
                TacticalClass::Selection,
                Some(player),
            )
        })
        .collect()
}

fn card_name_choice_candidates(
    state: &GameState,
    player: PlayerId,
    source_display_name: Option<&str>,
) -> Vec<String> {
    const MAX_CARD_NAME_CANDIDATES: usize = 24;

    if state.all_card_names.is_empty() {
        return Vec::new();
    }

    let legal_names: HashSet<String> = state
        .all_card_names
        .iter()
        .map(|name| name.to_ascii_lowercase())
        .collect();
    let mut seen = HashSet::new();
    let mut choices = Vec::new();

    fn push_name(
        name: &str,
        legal_names: &HashSet<String>,
        seen: &mut HashSet<String>,
        choices: &mut Vec<String>,
    ) {
        let key = name.to_ascii_lowercase();
        if !legal_names.contains(&key) || !seen.insert(key) {
            return;
        }
        choices.push(name.to_string());
    }

    if let Some(source_display_name) = source_display_name {
        push_name(source_display_name, &legal_names, &mut seen, &mut choices);
    }

    fn object_names<'a>(
        state: &'a GameState,
        ids: &'a im::Vector<ObjectId>,
    ) -> impl Iterator<Item = &'a str> {
        ids.iter()
            .filter_map(|id| state.objects.get(id))
            .map(|obj| obj.name.as_str())
    }

    let mut push_candidate = |name: &str| {
        if choices.len() < MAX_CARD_NAME_CANDIDATES {
            push_name(name, &legal_names, &mut seen, &mut choices);
        }
    };

    object_names(state, &state.battlefield).for_each(&mut push_candidate);
    if let Some(controller) = state.players.iter().find(|p| p.id == player) {
        object_names(state, &controller.hand).for_each(&mut push_candidate);
        object_names(state, state.graveyard_of(controller.id)).for_each(&mut push_candidate);
        // CR 400.2: the library is a hidden zone, so the chooser's domain is the pile's
        // registered pool names, not its live identities.
        match state.shared_zone_holder(Zone::Library) {
            Some(_) => state
                .deck_pool_of(controller.id)
                .into_iter()
                .flat_map(|pool| pool.current_main.iter())
                .for_each(|entry| push_candidate(&entry.card.name)),
            None => {
                object_names(state, state.library_of(controller.id)).for_each(&mut push_candidate)
            }
        }
    }
    object_names(state, &state.exile).for_each(&mut push_candidate);

    if choices.is_empty() {
        let fallback = state
            .all_card_names
            .iter()
            .find(|name| seen.insert(name.to_ascii_lowercase()))
            .cloned();
        if let Some(name) = fallback {
            choices.push(name);
        }
    }

    choices.truncate(MAX_CARD_NAME_CANDIDATES);
    choices
}

fn bottom_card_actions(
    state: &GameState,
    player: PlayerId,
    count: u8,
    exclude: Option<ObjectId>,
) -> Vec<CandidateAction> {
    let p = &state.players[player.0 as usize];
    let hand: Vec<_> = p
        .hand
        .iter()
        .copied()
        .filter(|id| Some(*id) != exclude)
        .collect();

    if count == 0 || hand.is_empty() {
        return vec![candidate(
            GameAction::SelectCards { cards: Vec::new() },
            TacticalClass::Selection,
            Some(player),
        )];
    }

    combinations_generic(&hand, count as usize)
        .into_iter()
        .map(|combo| {
            candidate(
                GameAction::SelectCards { cards: combo },
                TacticalClass::Selection,
                Some(player),
            )
        })
        .collect()
}

/// CR 605.3a: Generate mana activation candidates for untapped permanents.
/// Used for ManaPayment/UnlessPayment contexts only — NOT for priority (the engine
/// auto-taps mana sources during spell casting via pay_mana_cost → auto_tap_mana_sources).
// Note: UntapLandForMana is intentionally omitted — it is a human-only undo action.
// AI never populates lands_tapped_for_mana, so the handler would reject it anyway.
fn mana_tap_actions(state: &GameState, player: PlayerId) -> Vec<CandidateAction> {
    mana_sources::activatable_mana_actions_for_player(state, player)
        .into_iter()
        .map(|action| candidate(action, TacticalClass::Mana, Some(player)))
        .collect()
}

fn mana_payment_actions(
    state: &GameState,
    player: PlayerId,
    convoke_mode: Option<ConvokeMode>,
) -> Vec<CandidateAction> {
    let mut actions = mana_tap_actions(state, player);
    let has_delve = state.pending_cast.as_ref().is_some_and(|pending| {
        crate::game::casting::pending_has_delve_payment(state, player, pending)
    });
    // Always include PassPriority to finalize payment
    actions.push(candidate(
        GameAction::PassPriority,
        TacticalClass::Pass,
        Some(player),
    ));
    if has_delve {
        for &obj_id in state.objects.keys() {
            if state.is_delve_selectable(player, obj_id) {
                actions.push(candidate(
                    GameAction::TapForConvoke {
                        object_id: obj_id,
                        mana_type: crate::types::mana::ManaType::Colorless,
                    },
                    TacticalClass::Mana,
                    Some(player),
                ));
            }
        }
    }
    if let Some(mode) = convoke_mode.filter(|mode| *mode != ConvokeMode::Delve) {
        // CR 702.51a + CR 302.6: Summoning sickness does not restrict tapping for convoke.
        // CR 702.51a: a Convoke tap reduces the cost by {1} (a Colorless marker) or by one
        // mana of the creature's color (a colored marker, which pays ONLY a matching colored
        // pip — see `mana_payment`). Capture the locked spell cost's shards so a colored tap
        // is offered only when the cost actually contains a pip of that color; tapping for a
        // color the cost can't use spends the creature for nothing. Unavailable cost ⇒ offer
        // every color (never prune a possibly-useful option on missing information).
        let convoke_cost_shards: Option<&[crate::types::mana::ManaCostShard]> =
            state.pending_cast.as_ref().and_then(|pc| match &pc.cost {
                crate::types::mana::ManaCost::Cost { shards, .. } => Some(shards.as_slice()),
                _ => None,
            });
        // Non-Delve convoke/improvise/waterbend taps come from the battlefield
        // only; the eligibility helpers all require `zone == Battlefield`, so
        // iterating `state.battlefield` (rather than every object in the game)
        // is behavior-preserving and avoids scanning hand/library/graveyard
        // objects on go-wide token boards.
        let waterbend_taps_remaining = match mode {
            ConvokeMode::Waterbend => crate::game::casting::waterbend_taps_remaining(state, player),
            ConvokeMode::Convoke | ConvokeMode::Improvise | ConvokeMode::Delve => 0,
        };
        for &obj_id in &state.battlefield {
            let Some(obj) = state.objects.get(&obj_id) else {
                continue;
            };
            // CR 701.26a + CR 508.1f: a "can't become tapped" creature can't be
            // tapped for convoke/improvise/waterbend (all tap the creature to
            // pay). Delve (graveyard exile above) never taps, so it's exempt.
            if crate::game::restrictions::object_cant_tap(state, obj_id) {
                continue;
            }
            match mode {
                // CR 701.67a: no tap past the waterbend cost's generic count.
                ConvokeMode::Waterbend
                    if crate::game::casting::tap_payment_eligible(
                        state,
                        obj,
                        player,
                        ConvokeMode::Waterbend,
                    ) && waterbend_taps_remaining > 0 =>
                {
                    // Waterbend: always colorless
                    actions.push(candidate(
                        GameAction::TapForConvoke {
                            object_id: obj_id,
                            mana_type: crate::types::mana::ManaType::Colorless,
                        },
                        TacticalClass::Mana,
                        Some(player),
                    ));
                }
                ConvokeMode::Improvise
                    if crate::game::casting::tap_payment_eligible(
                        state,
                        obj,
                        player,
                        ConvokeMode::Improvise,
                    ) =>
                {
                    // CR 702.126a: Improvise pays generic mana — always colorless.
                    actions.push(candidate(
                        GameAction::TapForConvoke {
                            object_id: obj_id,
                            mana_type: crate::types::mana::ManaType::Colorless,
                        },
                        TacticalClass::Mana,
                        Some(player),
                    ));
                }
                ConvokeMode::Convoke
                    if crate::game::casting::tap_payment_eligible(
                        state,
                        obj,
                        player,
                        ConvokeMode::Convoke,
                    ) =>
                {
                    // CR 702.51a: Colorless (for generic) always available
                    actions.push(candidate(
                        GameAction::TapForConvoke {
                            object_id: obj_id,
                            mana_type: crate::types::mana::ManaType::Colorless,
                        },
                        TacticalClass::Mana,
                        Some(player),
                    ));
                    // CR 702.51a: one colored tap per color the creature has — but only
                    // colors the cost can actually use. A colored convoke marker pays only a
                    // matching colored pip, so a color absent from the cost is a wasted tap.
                    // `contributes_to` covers hybrid/Phyrexian/two-brid pips. When the cost is
                    // unavailable, offer every color rather than risk pruning a useful option.
                    for color in &obj.color {
                        if let Some(shards) = convoke_cost_shards {
                            if !shards.iter().any(|shard| shard.contributes_to(*color)) {
                                continue;
                            }
                        }
                        actions.push(candidate(
                            GameAction::TapForConvoke {
                                object_id: obj_id,
                                mana_type: mana_sources::mana_color_to_type(color),
                            },
                            TacticalClass::Mana,
                            Some(player),
                        ));
                    }
                }
                ConvokeMode::Convoke
                | ConvokeMode::Improvise
                | ConvokeMode::Waterbend
                | ConvokeMode::Delve => {}
            }
        }
    }
    actions
}
/// CR 702.122a: Generate valid creature subsets whose total power >= crew_power.
///
/// Engine policy: emit only **minimal-size** subsets — the first subset size that
/// yields any valid cover. Emitting larger overcrewing options would let the AI
/// tap extra creatures unnecessarily; engine candidate generation is the right
/// place to constrain this because the rules forbid no minimum-cost crew (CR
/// 702.122a says "any number of creatures with total power >= N", not "all
/// creatures"). Within the chosen size, creatures are explored in
/// ascending-power order so the lowest-power valid cover is enumerated first;
/// downstream AI scoring breaks ties.
///
/// Capped at 20 candidates within the minimal size to keep search bounded —
/// `(subset_size, lex)` ordering is deterministic.
fn crew_vehicle_candidates(
    state: &GameState,
    player: PlayerId,
    vehicle_id: crate::types::identifiers::ObjectId,
    crew_power: u32,
    eligible_creatures: &[crate::types::identifiers::ObjectId],
) -> Vec<CandidateAction> {
    minimal_power_subset_candidates(
        state,
        player,
        eligible_creatures,
        |total| total >= crew_power as i32,
        |state, id| {
            crate::game::static_abilities::object_crew_power_contribution(
                state,
                id,
                crate::types::statics::CrewAction::Crew,
            )
        },
        |creature_ids| GameAction::CrewVehicle {
            vehicle_id,
            creature_ids,
        },
    )
}

/// CR 702.171a: Enumerate subsets of eligible creatures whose total power
/// meets the saddle threshold. Shares the minimal-cover policy with
/// `crew_vehicle_candidates`.
fn saddle_mount_candidates(
    state: &GameState,
    player: PlayerId,
    mount_id: crate::types::identifiers::ObjectId,
    saddle_power: u32,
    eligible_creatures: &[crate::types::identifiers::ObjectId],
) -> Vec<CandidateAction> {
    minimal_power_subset_candidates(
        state,
        player,
        eligible_creatures,
        |total| total >= saddle_power as i32,
        |state, id| {
            crate::game::static_abilities::object_crew_power_contribution(
                state,
                id,
                crate::types::statics::CrewAction::Saddle,
            )
        },
        |creature_ids| GameAction::SaddleMount {
            mount_id,
            creature_ids,
        },
    )
}

/// Shared engine policy for power-threshold subset selection (Crew/Saddle/
/// Teamwork). Enumerates only the **minimal-size** valid covers, with creatures
/// explored in ascending-power order so the lowest-power valid cover is yielded
/// first. Capped at 20 candidates within the minimal size for search bounding.
///
/// `power_of` is the per-creature power accessor: each cost family measures
/// contribution through its own authority (Crew/Saddle via
/// `object_crew_power_contribution`, which honors "as though its power were N
/// greater"/"uses its toughness"; Teamwork via the plain current-power sum). The
/// candidate enumerator MUST use the same authority as that family's activation
/// gate and announcement validator — measuring power any other way yields zero
/// valid covers and hangs the controller with an empty legal-action set.
///
/// `satisfies` evaluates a candidate subset's summed power against the cost's
/// constraint (Crew/Saddle: `>= N`; Teamwork: the advertised comparator via
/// `TapCreaturesAggregate::satisfied_by`). The minimal-cover early-break assumes
/// the constraint is monotone non-decreasing in the total (the only shapes
/// produced today — `>=`/`>`); a future non-monotone comparator would need a
/// different enumeration policy, but the payment validator remains the exact
/// authority regardless.
fn minimal_power_subset_candidates<S, P, F>(
    state: &GameState,
    player: PlayerId,
    eligible_creatures: &[crate::types::identifiers::ObjectId],
    satisfies: S,
    power_of: P,
    wrap: F,
) -> Vec<CandidateAction>
where
    S: Fn(i32) -> bool,
    P: Fn(&GameState, crate::types::identifiers::ObjectId) -> i32,
    F: Fn(Vec<crate::types::identifiers::ObjectId>) -> GameAction,
{
    const MAX_CANDIDATES: usize = 20;

    let mut creatures_with_power: Vec<(crate::types::identifiers::ObjectId, i32)> =
        eligible_creatures
            .iter()
            .filter(|&&id| state.objects.contains_key(&id))
            .map(|&id| (id, power_of(state, id)))
            .collect();
    // Ascending-power sort with id tie-break makes enumeration deterministic
    // and surfaces low-power covers first within each subset size.
    creatures_with_power.sort_by(|a, b| a.1.cmp(&b.1).then(a.0 .0.cmp(&b.0 .0)));

    let ids: Vec<crate::types::identifiers::ObjectId> =
        creatures_with_power.iter().map(|&(id, _)| id).collect();

    let mut actions = Vec::new();
    for size in 1..=creatures_with_power.len() {
        for combo in combinations_generic(&ids, size) {
            let total =
                crate::game::arithmetic::sum_saturating_i32(combo.iter().filter_map(|id| {
                    creatures_with_power
                        .iter()
                        .find(|(cid, _)| cid == id)
                        .map(|(_, p)| *p)
                }));
            if satisfies(total) {
                actions.push(candidate(wrap(combo), TacticalClass::Utility, Some(player)));
                if actions.len() >= MAX_CANDIDATES {
                    return actions;
                }
            }
        }
        // Once any minimal-size cover is found, stop exploring larger sizes —
        // the AI must not overcrew (CR 702.122a permits any number meeting the
        // threshold; engine policy prefers minimum to preserve attackers/blockers).
        if !actions.is_empty() {
            break;
        }
    }
    actions
}

/// CR 702.184a: Offer each eligible creature as the creature tapped to station.
/// Each creature is an independent candidate — the player picks exactly one.
fn station_target_candidates(
    player: PlayerId,
    spacecraft_id: crate::types::identifiers::ObjectId,
    eligible_creatures: &[crate::types::identifiers::ObjectId],
) -> Vec<CandidateAction> {
    eligible_creatures
        .iter()
        .map(|&creature_id| {
            candidate(
                GameAction::ActivateStation {
                    spacecraft_id,
                    creature_id: Some(creature_id),
                },
                TacticalClass::Utility,
                Some(player),
            )
        })
        .collect()
}

/// CR 608.2c: Cap a SearchChoice candidate pool to at most `cap` ids before
/// the combinatorial enumerator runs. Constraint-aware: under
/// distinct-name constraints keep the canonical id per printed name (further
/// duplicates are inert because they cannot legally appear in any chosen set
/// alongside their twin), so the cap collapses sized libraries with many
/// repeated names down to the unique-name set first. The cap exists strictly
/// to bound the AI's per-selection work (scoring every issued selection, and
/// simulating each one `structurally_valid_prompt_answer` defers, or every one
/// on phase-ai's score-only route, in each determinized sample, and when
/// phase-ai scores a decision again after an answer its planner legality gate
/// admitted without simulating it fails); without it,
/// multi-card searches against large libraries stall the AI for hours. Player
/// submissions are validated by the engine
/// submission guard, not by this enumeration, so capping here cannot make a
/// legal play unsubmittable — it only narrows the AI's *considered* set.
fn cap_search_choice_pool(
    state: &crate::types::game_state::GameState,
    cards: &[crate::types::identifiers::ObjectId],
    constraint: &crate::types::ability::SearchSelectionConstraint,
    cap: usize,
) -> Vec<crate::types::identifiers::ObjectId> {
    use crate::types::ability::{SearchSelectionConstraint, SharedQuality, SharedQualityRelation};
    // CR 201.2: Two cards "have the same name" iff their printed name strings
    // match. Under distinct-name (`DoesNotShare`) constraints, keep the first id
    // encountered per name — later duplicates can never appear in a legal chosen
    // set with their twin and only inflate the candidate count. Under `Shares`
    // duplicates are legal partners, so a name collapse would delete legal sets.
    let collapsed: Vec<crate::types::identifiers::ObjectId> = match constraint {
        SearchSelectionConstraint::SharesQualities {
            qualities,
            relation: SharedQualityRelation::DoesNotShare,
        } if matches!(qualities.as_slice(), [SharedQuality::Name]) => {
            let mut seen = std::collections::HashSet::new();
            cards
                .iter()
                .copied()
                .filter(|id| match state.objects.get(id) {
                    Some(obj) => seen.insert(obj.name.clone()),
                    None => false,
                })
                .collect()
        }
        SearchSelectionConstraint::None
        | SearchSelectionConstraint::SharesQualities { .. }
        | SearchSelectionConstraint::TotalManaValue { .. }
        | SearchSelectionConstraint::MatchEachFilter { .. } => cards.to_vec(),
    };
    if collapsed.len() <= cap {
        collapsed
    } else {
        // Keeps the first `cap` ids in library order, so under `Shares` a legal
        // set deeper in the pool can be left out of the AI's considered set.
        // That affects play quality only, never legality: the engine guard
        // validates every submission.
        collapsed.into_iter().take(cap).collect()
    }
}

fn generate_bounded_combinations(
    items: &[crate::types::identifiers::ObjectId],
    k: usize,
    prefix: &mut Vec<crate::types::identifiers::ObjectId>,
    output_cap: usize,
    seen: &mut HashSet<Vec<u64>>,
    output: &mut Vec<Vec<crate::types::identifiers::ObjectId>>,
) {
    if output.len() >= output_cap {
        return;
    }
    if k == 0 {
        push_object_combo(output, seen, prefix.iter().copied());
        return;
    }
    if items.len() < k {
        return;
    }
    if items.len() == k {
        let mut combo = prefix.clone();
        combo.extend_from_slice(items);
        push_object_combo(output, seen, combo);
        return;
    }

    prefix.push(items[0]);
    generate_bounded_combinations(&items[1..], k - 1, prefix, output_cap, seen, output);
    prefix.pop();

    if output.len() >= output_cap {
        return;
    }

    generate_bounded_combinations(&items[1..], k, prefix, output_cap, seen, output);
}

/// The `k`-element combinations of `items` in lexicographic index order, built
/// one at a time so a caller that stops early never builds the rest.
struct LazyCombinations<'a> {
    items: &'a [ObjectId],
    /// Indices of the next combination; `None` once every one has been yielded.
    indices: Option<Vec<usize>>,
}

impl<'a> LazyCombinations<'a> {
    fn new(items: &'a [ObjectId], k: usize) -> Self {
        Self {
            items,
            indices: (k <= items.len()).then(|| (0..k).collect()),
        }
    }
}

impl Iterator for LazyCombinations<'_> {
    type Item = Vec<ObjectId>;

    fn next(&mut self) -> Option<Self::Item> {
        let indices = self.indices.as_mut()?;
        let combination = indices.iter().map(|&index| self.items[index]).collect();
        #[cfg(feature = "test-support")]
        crate::game::perf_counters::record_selection_combinations(1);
        // Advance the rightmost index with room left, and set every index after
        // it to follow consecutively; none with room means this was the last.
        let slack = self.items.len() - indices.len();
        match (0..indices.len())
            .rev()
            .find(|&position| indices[position] < slack + position)
        {
            Some(position) => {
                let first = indices[position] + 1;
                for (offset, index) in indices[position..].iter_mut().enumerate() {
                    *index = first + offset;
                }
            }
            None => self.indices = None,
        }
        Some(combination)
    }
}

fn bounded_combinations_for_sizes(
    items: &[crate::types::identifiers::ObjectId],
    sizes: impl IntoIterator<Item = usize>,
    pool_cap: usize,
    output_cap: usize,
) -> Vec<Vec<crate::types::identifiers::ObjectId>> {
    let mut seen = HashSet::new();
    let mut output = Vec::new();

    for size in sizes {
        if output.len() >= output_cap || size > items.len() {
            continue;
        }
        if size > pool_cap {
            push_object_combo(&mut output, &mut seen, items.iter().take(size).copied());
            continue;
        }
        let pool_len = items.len().min(pool_cap);
        let mut prefix = Vec::with_capacity(size);
        generate_bounded_combinations(
            &items[..pool_len],
            size,
            &mut prefix,
            output_cap,
            &mut seen,
            &mut output,
        );
    }

    output
}

fn push_object_combo(
    output: &mut Vec<Vec<crate::types::identifiers::ObjectId>>,
    seen: &mut HashSet<Vec<u64>>,
    combo: impl IntoIterator<Item = crate::types::identifiers::ObjectId>,
) {
    let combo: Vec<_> = combo.into_iter().collect();
    #[cfg(feature = "test-support")]
    crate::game::perf_counters::record_selection_combinations(1);
    let key: Vec<u64> = combo.iter().map(|id| id.0).collect();
    if seen.insert(key) {
        output.push(combo);
    }
}

/// CR 401.4: Generates permutations of `items` bounded by `output_cap`.
///
/// Identity order is always emitted first. For pools up to `SELECTION_POOL_CAP`,
/// recursive backtracking yields up to `output_cap` permutations (all 24 at len 4,
/// 64 of 120 at len 5), ensuring reverse is included. For larger pools, factorial
/// blowup is avoided by providing the identity and reverse orders.
fn bounded_permutations(
    items: &[crate::types::identifiers::ObjectId],
    output_cap: usize,
) -> Vec<Vec<crate::types::identifiers::ObjectId>> {
    if items.is_empty() {
        return Vec::new();
    }
    if items.len() == 1 {
        return vec![items.to_vec()];
    }
    if items.len() > SELECTION_POOL_CAP {
        let mut reverse = items.to_vec();
        reverse.reverse();
        return vec![items.to_vec(), reverse];
    }
    let mut output = Vec::new();
    let mut current = Vec::with_capacity(items.len());
    let mut used = vec![false; items.len()];
    permute_objects_into(items, &mut current, &mut used, &mut output, output_cap);
    let reverse: Vec<_> = items.iter().rev().copied().collect();
    if !output.contains(&reverse) {
        if output.len() >= output_cap {
            output.pop();
        }
        output.push(reverse);
    }
    output
}

fn permute_objects_into(
    items: &[crate::types::identifiers::ObjectId],
    current: &mut Vec<crate::types::identifiers::ObjectId>,
    used: &mut [bool],
    out: &mut Vec<Vec<crate::types::identifiers::ObjectId>>,
    cap: usize,
) {
    if out.len() >= cap {
        return;
    }
    if current.len() == items.len() {
        out.push(current.clone());
        return;
    }
    for (i, &item) in items.iter().enumerate() {
        if used[i] {
            continue;
        }
        used[i] = true;
        current.push(item);
        permute_objects_into(items, current, used, out, cap);
        current.pop();
        used[i] = false;
        if out.len() >= cap {
            break;
        }
    }
}

/// The most candidates a keep choice over several sets of coins offers.
const MAX_COIN_KEEP_VARIANTS: usize = 16;

/// CR 705.1 + CR 614.1a: the keep choices worth searching. A choice matters only in how
/// many flips are won, apart from the order of their branches, so with several sets
/// each candidate keeps a win in the first `wins` sets that offer one and a loss in the
/// others: all wins first, then fewer, in even steps if there are too many. One set
/// offers each of its coins.
fn coin_keep_variants(sets: &[Vec<CoinFlipResult>]) -> Vec<Vec<usize>> {
    if let [coins] = sets {
        return (0..coins.len()).map(|index| vec![index]).collect();
    }
    let keep_wins = |wins: usize| {
        let mut wins_left = wins;
        sets.iter()
            .map(|coins| {
                let coin = |wanted| coins.iter().position(|result| *result == wanted);
                match (coin(CoinFlipResult::Won), coin(CoinFlipResult::Lost)) {
                    (Some(_), Some(lost)) if wins_left == 0 => lost,
                    (Some(won), Some(_)) => {
                        wins_left -= 1;
                        won
                    }
                    // Every coin of the set agrees.
                    (Some(index), None) | (None, Some(index)) => index,
                    (None, None) => 0,
                }
            })
            .collect::<Vec<_>>()
    };
    let mixed = sets
        .iter()
        .filter(|coins| {
            coins.contains(&CoinFlipResult::Won) && coins.contains(&CoinFlipResult::Lost)
        })
        .count();
    let steps = mixed.min(MAX_COIN_KEEP_VARIANTS - 1);
    (0..=steps)
        .rev()
        .map(|step| keep_wins((step * mixed).checked_div(steps).unwrap_or(0)))
        .collect()
}

/// CR 706.6: The die-roll ignore submissions to offer for a `DieKeepChoice`.
///
/// Enumerates `C(ignorable, ignore_count)` under the shared selection caps, so a
/// pathological die count cannot make candidate generation blow up. The
/// deterministic take-`ignore_count` prefix is emitted FIRST and is always
/// present, which is the invariant that matters: an empty candidate list makes
/// `AiDecisionContract::contains_action` reject every action — including
/// `phase-ai`'s own fallback — and softlocks the AI seat (#6942).
fn bounded_ignore_combinations(ignorable: &[usize], ignore_count: usize) -> Vec<Vec<usize>> {
    if ignore_count == 0 || ignorable.len() < ignore_count {
        return Vec::new();
    }
    // The forced pick: always legal, always offered, and the same submission
    // `phase-ai`'s `fallback_action` produces — so the contract accepts it.
    let forced: Vec<usize> = ignorable.iter().take(ignore_count).copied().collect();
    if ignorable.len() > SELECTION_POOL_CAP {
        return vec![forced];
    }
    let mut combos = combinations_usize(ignorable, ignore_count);
    combos.truncate(SELECTION_CANDIDATE_CAP);
    if !combos.contains(&forced) {
        combos.insert(0, forced);
    }
    combos
}

fn combinations_usize(items: &[usize], k: usize) -> Vec<Vec<usize>> {
    // Each output combination grows from exactly one base-case vector, so the
    // base cases record each combination once despite the recursion.
    if k == 0 {
        #[cfg(feature = "test-support")]
        crate::game::perf_counters::record_selection_combinations(1);
        return vec![Vec::new()];
    }
    if items.len() < k {
        return Vec::new();
    }
    if items.len() == k {
        #[cfg(feature = "test-support")]
        crate::game::perf_counters::record_selection_combinations(1);
        return vec![items.to_vec()];
    }

    let mut result = Vec::new();
    for mut combo in combinations_usize(&items[1..], k - 1) {
        combo.insert(0, items[0]);
        result.push(combo);
    }
    result.extend(combinations_usize(&items[1..], k));
    result
}

/// Generic equivalent of `bounded_combinations_usize` for selection types that
/// aren't `usize`-indexed (e.g., `OutsideGameSelection`). `T` must be `Clone +
/// Hash + Eq` so duplicates are de-duplicated.
fn bounded_combinations_generic<T>(
    items: &[T],
    sizes: impl IntoIterator<Item = usize>,
    pool_cap: usize,
    output_cap: usize,
) -> Vec<Vec<T>>
where
    T: Clone + std::hash::Hash + Eq,
{
    let mut seen: HashSet<Vec<T>> = HashSet::new();
    let mut output: Vec<Vec<T>> = Vec::new();
    for size in sizes {
        if output.len() >= output_cap || size > items.len() {
            continue;
        }
        if size > pool_cap {
            let combo: Vec<T> = items.iter().take(size).cloned().collect();
            if seen.insert(combo.clone()) {
                output.push(combo);
            }
            continue;
        }
        let pool_len = items.len().min(pool_cap);
        for combo in combinations_generic(&items[..pool_len], size) {
            if seen.insert(combo.clone()) {
                output.push(combo);
            }
            if output.len() >= output_cap {
                break;
            }
        }
    }
    output
}

fn combinations_generic<T: Clone>(items: &[T], k: usize) -> Vec<Vec<T>> {
    if items.len() < k {
        return Vec::new();
    }

    fn recurse<T: Clone>(
        items: &[T],
        k: usize,
        start: usize,
        current: &mut Vec<T>,
        result: &mut Vec<Vec<T>>,
    ) {
        if current.len() == k {
            result.push(current.clone());
            return;
        }
        let remaining_needed = k - current.len();
        let last_start = items.len() - remaining_needed;
        for index in start..=last_start {
            current.push(items[index].clone());
            recurse(items, k, index + 1, current, result);
            current.pop();
        }
    }

    let mut result = Vec::new();
    let mut current = Vec::with_capacity(k);
    recurse(items, k, 0, &mut current, &mut result);
    #[cfg(feature = "test-support")]
    crate::game::perf_counters::record_selection_combinations(result.len());
    result
}

/// CR 700.3 + CR 700.3a: a weight-balanced two-pile partition of `eligible`,
/// returned as pile A (pile B is derived by the handler as `eligible \ pile_a`,
/// and CR 700.3a puts every eligible object in exactly one pile).
///
/// The greedy longest-processing-time heuristic: walk the objects heaviest
/// first and put each into the pile that is currently lighter. Ties: equal pile
/// weight goes to the pile with FEWER objects, and a still-equal tie goes to A.
/// The count tiebreak is load-bearing, not cosmetic — an all-zero-weight pool
/// (a board of tokens) would otherwise pile everything into A.
///
/// Weight is mana value. `ai_support` lives in the engine and cannot reach
/// `phase-ai`'s card evaluation, so this is the engine-local proxy; it only has
/// to make a *balanced* vector exist in the candidate set. `PilePartitionPolicy`
/// re-prices the emitted candidates with real card values and picks between
/// them.
///
/// Pile A comes back in `eligible` order rather than in weight order, so the
/// vector is canonical: the decision contract matches
/// `GameAction::SubmitPilePartition` by exact vector equality, and a partition
/// that coincides with another heuristic's must compare equal to it.
pub fn balanced_pile_partition(state: &GameState, eligible: &[ObjectId]) -> Vec<ObjectId> {
    let weight = |id: &ObjectId| -> u32 {
        state
            .objects
            .get(id)
            .map_or(0, |obj| obj.mana_cost.mana_value())
    };

    let mut heaviest_first: Vec<ObjectId> = eligible.to_vec();
    heaviest_first.sort_by_key(|id| Reverse(weight(id)));

    let mut pile_a: HashSet<ObjectId> = HashSet::new();
    let (mut weight_a, mut weight_b) = (0u32, 0u32);
    let (mut count_a, mut count_b) = (0usize, 0usize);
    for id in heaviest_first {
        let object_weight = weight(&id);
        let to_pile_a = match weight_a.cmp(&weight_b) {
            Ordering::Less => true,
            Ordering::Greater => false,
            Ordering::Equal => count_a <= count_b,
        };
        if to_pile_a {
            pile_a.insert(id);
            weight_a += object_weight;
            count_a += 1;
        } else {
            weight_b += object_weight;
            count_b += 1;
        }
    }

    eligible
        .iter()
        .copied()
        .filter(|id| pile_a.contains(id))
        .collect()
}

fn division_creature_id(state: &GameState, target: &TargetRef) -> Option<ObjectId> {
    let TargetRef::Object(id) = target else {
        return None;
    };
    state
        .objects
        .get(id)?
        .card_types
        .core_types
        .contains(&CoreType::Creature)
        .then_some(*id)
}

/// CR 614.9: enumerate bounded shares in occurrence order, including zeros.
/// Each prefix leaves enough capacity for the remainder. Iterative backtracking
/// bounds the work even with many simultaneous recipients or a large shield.
fn redirect_distributions(total: u32, rows: &[DamageRow]) -> Vec<Vec<(TargetRef, u32)>> {
    const LIMIT: usize = 32;
    let mut suffix = vec![0u32; rows.len() + 1];
    for (index, row) in rows.iter().enumerate().rev() {
        suffix[index] = suffix[index + 1].saturating_add(row.max);
    }
    if total == 0 || total > suffix[0] {
        return Vec::new();
    }

    let mut distributions = Vec::new();
    let mut shares = Vec::with_capacity(rows.len());
    let mut remaining = total;
    loop {
        // Extend the prefix with the smallest feasible value at every row.
        for (index, row) in rows.iter().enumerate().skip(shares.len()) {
            let share = remaining.saturating_sub(suffix[index + 1]);
            shares.push((row.recipient.clone(), share));
            remaining -= share;
        }
        distributions.push(shares.clone());
        if distributions.len() == LIMIT {
            return distributions;
        }
        // Advance the rightmost row with room for one more point.
        loop {
            let Some((target, share)) = shares.pop() else {
                return distributions;
            };
            remaining += share;
            if share < remaining.min(rows[shares.len()].max) {
                shares.push((target, share + 1));
                remaining -= share + 1;
                break;
            }
        }
    }
}

/// CR 608.2d + CR 704.5g: legal alternatives for an untargeted resolution-time
/// division of `total` among ANY number of `candidates` (each chosen one gets at
/// least one). Unlike the announce-time arm, no candidate is owed a share, so
/// spreading one point onto every body (the even-split `max(1)` shape) is not
/// required — and would over-assign when there are more candidates than points.
///
/// `chooser` is the player dividing (whose opponents' bodies are worth
/// destroying). The bound dealer supplies the damage result for each share.
///
/// Emits a bounded family of legal alternatives, deduplicated:
/// (a) a lethal-greedy subset over every candidate ([`lethal_greedy_division`]);
/// (b) the same greedy over only the candidates an opponent of `chooser`
///     controls, so a mixed-controller set can destroy only what is opposed;
/// (c) a survivable fill ([`survivable_fill_division`]) that absorbs the whole
///     pool without destroying any creature recipient, when one exists;
/// (d) all of `total` on each single candidate in turn.
/// Every vector satisfies `ability_utils::validate_distribution` under
/// `DistributionCoverage::AnySubset`. Legal alternatives only, not an optimality
/// claim; the tactical layer (phase-ai `most_lethal_distribution`) picks among
/// them.
fn resolution_division_distributions(
    state: &GameState,
    total: u32,
    candidates: &[TargetRef],
    chooser: PlayerId,
    damage: &mut DivisionDamage<'_>,
) -> Vec<Vec<(TargetRef, u32)>> {
    if candidates.is_empty() || total == 0 {
        return Vec::new();
    }
    let mut thresholds = HashMap::new();
    for target in candidates {
        let Some(id) = division_creature_id(state, target) else {
            continue;
        };
        if damage.probe_budget_spent() {
            // Keep the completed lethal thresholds for both greedy offers.
            break;
        }
        thresholds.insert(id, damage.lethal_share(target, total));
    }
    let need = |target: &TargetRef| match target {
        TargetRef::Object(id) => thresholds.get(id).copied().flatten(),
        TargetRef::Player(_) => None,
    };
    let mut distributions = vec![lethal_greedy_division(total, candidates, &need)];
    let mut offer = |distribution: Vec<(TargetRef, u32)>| {
        if !distributions.contains(&distribution) {
            distributions.push(distribution);
        }
    };

    // (b) CR 608.2d: the chooser may leave any candidate unchosen, so a division
    // that destroys only the bodies its opponents control is legal.
    let opposed: Vec<TargetRef> = candidates
        .iter()
        .filter(|target| {
            recipient_controller(state, target).is_some_and(|controller| {
                crate::game::players::is_opponent(state, chooser, controller)
            })
        })
        .cloned()
        .collect();
    if !opposed.is_empty() {
        offer(lethal_greedy_division(total, &opposed, &need));
    }

    // (c) CR 704.5g: a division that destroys nothing, for a chooser dividing
    // among bodies it would rather keep. An interrupted search does not
    // establish that an unpriced recipient can safely absorb the whole pool.
    if !damage.probe_budget_spent() {
        if let Some(survivable) = survivable_fill_division(state, total, candidates, &need) {
            offer(survivable);
        }
    }

    // (d) CR 608.2d: the chooser may divide among ANY number of the candidates,
    // so the whole amount on exactly one candidate is legal for every candidate
    // — not only the first. The greedy pass spends its budget on the cheapest
    // bodies, so without these the single large body that the whole pool would
    // kill (3 damage on a 3/3 beside a 1/1) is never offered. Linear in the
    // candidate count.
    for candidate in candidates {
        offer(vec![(candidate.clone(), total)]);
    }
    distributions
}

/// The player controlling a division recipient: an object's controller, or the
/// player itself.
fn recipient_controller(state: &GameState, target: &TargetRef) -> Option<PlayerId> {
    match target {
        TargetRef::Object(id) => state.objects.get(id).map(|object| object.controller),
        TargetRef::Player(player) => Some(*player),
    }
}

/// CR 608.2d + CR 704.5g: a lethal-greedy division of `total` among a non-empty
/// `candidates` slice: candidates in ascending order of the damage they still
/// need (`need`; non-creatures — `None` — last), each given what it needs while
/// the budget allows, the leftover added to the last one chosen (or all of
/// `total` to the first in that order when none fits). Returned in `candidates`
/// order with zero shares omitted.
fn lethal_greedy_division(
    total: u32,
    candidates: &[TargetRef],
    need: &impl Fn(&TargetRef) -> Option<u32>,
) -> Vec<(TargetRef, u32)> {
    // `sort_by_key` is stable: equal needs keep `candidates` order, and
    // non-creatures (`None` → `u32::MAX`) sort last.
    let mut order: Vec<usize> = (0..candidates.len()).collect();
    order.sort_by_key(|&index| need(&candidates[index]).unwrap_or(u32::MAX));

    let mut shares = vec![0u32; candidates.len()];
    let mut budget = total;
    let mut last_chosen = None;
    for &index in &order {
        let Some(needed) = need(&candidates[index]) else {
            continue;
        };
        let share = needed.max(1);
        if share > budget {
            continue;
        }
        shares[index] = share;
        budget -= share;
        last_chosen = Some(index);
        if budget == 0 {
            break;
        }
    }
    match last_chosen {
        Some(index) => shares[index] += budget,
        None => shares[order[0]] = total,
    }
    candidates
        .iter()
        .cloned()
        .zip(shares)
        .filter(|(_, share)| *share > 0)
        .collect()
}

/// CR 704.5f + CR 704.5g + CR 704.5h: fill creatures in descending
/// order of capacity, up to one point short of each lethal share. A creature
/// with no lethal share can take the entire pool.
fn survivable_fill_division(
    state: &GameState,
    total: u32,
    candidates: &[TargetRef],
    need: &impl Fn(&TargetRef) -> Option<u32>,
) -> Option<Vec<(TargetRef, u32)>> {
    let capacity = |target: &TargetRef| -> u32 {
        if division_creature_id(state, target).is_none() {
            return 0;
        }
        need(target).map_or(total, |needed| needed.saturating_sub(1))
    };
    let mut order: Vec<(usize, u32)> = candidates
        .iter()
        .enumerate()
        .map(|(index, target)| (index, capacity(target)))
        .collect();
    order.sort_by_key(|&(_, capacity)| Reverse(capacity));

    let mut shares = vec![0u32; candidates.len()];
    let mut remaining = total;
    for (index, capacity) in order {
        if remaining == 0 {
            break;
        }
        let share = capacity.min(remaining);
        shares[index] = share;
        remaining -= share;
    }
    (remaining == 0).then(|| {
        candidates
            .iter()
            .cloned()
            .zip(shares)
            .filter(|(_, share)| *share > 0)
            .collect()
    })
}

/// Maximum announced offers the chooser can simulate in one decision.
pub const MAX_DIVISION_OFFERS: usize = 16;
/// Total share budget across published offers and their chooser simulations.
pub const MAX_DIVISION_SHARES: usize = 128;
/// A wide prompt can publish only one answer. Compare at most three whole
/// allocations internally, independently of the per-share forecast budget.
const MAX_WIDE_DIVISION_PREVIEWS: usize = 3;
/// Reserve at most two full publication budgets for optional comparisons.
/// Each share can enter both damage delivery and subsequent death processing.
const MAX_WIDE_PREVIEW_SHARES: usize = 2 * MAX_DIVISION_SHARES;

/// CR 704.5a + CR 704.5f + CR 704.5g + CR 704.5i: rank actual eliminations
/// above creature losses, planeswalker losses, then net life and loyalty lost.
/// Field order defines the tie-breaks, with friendly losses counting against us.
#[derive(Default, PartialEq, Eq, PartialOrd, Ord)]
struct AnnouncedResults {
    eliminated: i64,
    creatures: i64,
    planeswalkers: i64,
    losses: i64,
}

/// Score a complete division on its resolved board. Candidate generation
/// and the chooser must use the same ordering, including on collateral losses.
pub fn preview_announced_division_score(
    before: &GameState,
    distribution: &[(TargetRef, u32)],
    chooser: PlayerId,
) -> Option<impl Ord> {
    let after = crate::game::effects::preview_announced_damage_division(before, distribution)?;
    Some(announced_division_score(before, &after, chooser))
}

fn announced_division_score(
    before: &GameState,
    after: &GameState,
    chooser: PlayerId,
) -> AnnouncedResults {
    use crate::game::game_object::ObjectIdentityBindingExt;
    use crate::types::identifiers::ObjectIdentityBinding;

    let sign = |player| {
        if crate::game::players::is_opponent(before, chooser, player) {
            1i64
        } else {
            -1
        }
    };
    let mut results = AnnouncedResults::default();
    for (player, outcome) in before.players.iter().zip(after.players.iter()) {
        let side = sign(player.id);
        if !player.is_eliminated && outcome.is_eliminated {
            results.eliminated += side;
        }
        results.losses += side * (i64::from(player.life) - i64::from(outcome.life));
    }
    // CR 400.7: a returned permanent isn't the original. Include redirected
    // damage and collateral deaths anywhere on the battlefield.
    for id in &before.battlefield {
        let object = &before.objects[id];
        let types = &object.card_types.core_types;
        let creature = types.contains(&CoreType::Creature);
        let planeswalker = types.contains(&CoreType::Planeswalker);
        if !creature && !planeswalker {
            continue;
        }
        let side = sign(object.controller);
        let survived = ObjectIdentityBinding::from_object(object).is_current(after);
        if !survived {
            if creature {
                results.creatures += side;
            } else {
                results.planeswalkers += side;
            }
        }
        if planeswalker {
            let remaining = if survived {
                after.objects[id].loyalty(Reader::Outside).unwrap_or(0)
            } else {
                0
            };
            results.losses += side
                * (i64::from(object.loyalty(Reader::Outside).unwrap_or(0)) - i64::from(remaining));
        }
    }
    results
}

fn announced_division_limit(target_count: usize) -> usize {
    (MAX_DIVISION_SHARES / target_count).clamp(1, MAX_DIVISION_OFFERS)
}

/// CR 601.2d: every declared target needs a positive share. Budget whole
/// answers before building them. If even one answer exceeds the share budget,
/// a single complete allocation is the unavoidable linear minimum.
fn announced_division_distributions(
    state: &GameState,
    total: u32,
    targets: &[TargetRef],
) -> Vec<Vec<(TargetRef, u32)>> {
    if targets.is_empty() {
        return vec![Vec::new()];
    }
    let count = targets.len() as u32;
    let limit = announced_division_limit(targets.len());
    let even = (total / count).max(1);
    let extra = total.saturating_sub(even * count);
    let even_split = || {
        let recipient = targets.iter().min().expect("nonempty targets");
        targets
            .iter()
            .map(|target| {
                let share = if target == recipient {
                    even + extra
                } else {
                    even
                };
                (target.clone(), share)
            })
            .collect::<Vec<_>>()
    };
    if total <= count {
        return vec![even_split()];
    }
    let mut damage = match &state.waiting_for {
        WaitingFor::DistributeAmong {
            player,
            unit: crate::types::game_state::DistributionUnit::Damage,
            scope,
            ..
        } => Some((*player, DivisionDamage::pending(state, scope))),
        _ if limit == 1 => return vec![even_split()],
        _ => None,
    };
    // Give the highest-value recipients one turn at each fill before moving
    // on. Identity breaks ties independently of the order of announcement.
    let mut recipients: Vec<_> = (0..targets.len()).collect();
    recipients.sort_by_key(|&index| {
        let target = &targets[index];
        let value = match target {
            TargetRef::Object(id) => state
                .objects
                .get(id)
                .map_or(0, |object| object.effective_mana_value()),
            TargetRef::Player(_) => 0,
        };
        (Reverse(value), target)
    });
    // Player forecasts have a bounded discovery window. Reserve any winning
    // share before probing distinct creature recipients can close that window.
    let opponent_first = match (limit, &mut damage) {
        (1, Some((chooser, damage))) => lethal_first_distribution(
            state,
            total,
            targets,
            &recipients,
            Some(damage),
            Some(*chooser),
        ),
        _ => None,
    };
    // CR 615.7: a prevention share protects its target, so none is sized to kill.
    let prevention = matches!(
        &state.waiting_for,
        WaitingFor::DistributeAmong {
            unit: crate::types::game_state::DistributionUnit::Prevention,
            ..
        }
    );
    let lethal = (!prevention)
        .then(|| {
            lethal_first_distribution(
                state,
                total,
                targets,
                &recipients,
                damage.as_mut().map(|(_, damage)| damage),
                None,
            )
        })
        .flatten();
    if let (1, Some((chooser, mut damage))) = (limit, damage) {
        let complete = |(mut shares, remainder): (Vec<u32>, u32)| {
            shares[recipients[0]] += remainder;
            targets.iter().cloned().zip(shares).collect::<Vec<_>>()
        };
        // Keep the previous tie order for complete comparisons.
        let mut options = Vec::with_capacity(MAX_WIDE_DIVISION_PREVIEWS);
        if let Some(fill) = lethal.filter(|(_, rest)| *rest < total - count) {
            options.push(complete(fill));
        }
        let even = even_split();
        if !options.contains(&even) {
            options.push(even);
        }
        let fallback = if let Some(fill) = opponent_first {
            let answer = complete(fill);
            options
                .iter()
                .position(|option| option == &answer)
                .unwrap_or_else(|| {
                    options.push(answer);
                    options.len() - 1
                })
        } else {
            0
        };
        let best = best_wide_division(state, chooser, &options, &mut damage).unwrap_or(fallback);
        return vec![options.swap_remove(best)];
    }
    let mut fills = vec![(vec![even; targets.len()], extra)];
    fills.extend(lethal);
    if even > 1 {
        fills.push((vec![1; targets.len()], total - count));
    }

    let mut distributions = Vec::new();
    for &index in &recipients {
        for (shares, remainder) in &fills {
            if *remainder == 0 && index != recipients[0] {
                continue;
            }
            let mut answer: Vec<_> = targets
                .iter()
                .cloned()
                .zip(shares.iter().copied())
                .collect();
            answer[index].1 += remainder;
            if !distributions.contains(&answer) {
                distributions.push(answer);
                if distributions.len() == limit {
                    return distributions;
                }
            }
        }
    }
    distributions
}

/// A comparison requires complete previews for every distinct alternative.
/// Each attempt consumes a slot even if resolution pauses.
fn best_wide_division(
    state: &GameState,
    chooser: PlayerId,
    options: &[Vec<(TargetRef, u32)>],
    damage: &mut DivisionDamage<'_>,
) -> Option<usize> {
    if options.len() <= 1 || options.len() > MAX_WIDE_DIVISION_PREVIEWS {
        return None;
    }
    // Preflight the entire comparison. Never rank a partial set of outcomes.
    options
        .iter()
        .try_fold(MAX_WIDE_PREVIEW_SHARES, |left, answer| {
            left.checked_sub(answer.len())
        })?;
    let preview = crate::game::effects::AnnouncedDamagePreview::new(state, damage)?;
    let mut best = None;
    for (index, answer) in options.iter().enumerate() {
        let after = preview.resolve(answer)?;
        let score = announced_division_score(state, &after, chooser);
        if best.as_ref().is_none_or(|(previous, _)| score > *previous) {
            best = Some((score, index));
        }
    }
    best.map(|(_, index)| index)
}

/// CR 601.2d + CR 704.5g: start each target at one, top up creatures
/// to lethal in descending mana value, then return the unassigned pool.
///
/// Mana value orders creature top-ups. A wide division can also reserve
/// lethal shares for opponents before filling creatures in that same order.
fn lethal_first_distribution(
    state: &GameState,
    total: u32,
    targets: &[TargetRef],
    by_value: &[usize],
    mut damage: Option<&mut DivisionDamage<'_>>,
    prioritize_opponents_of: Option<PlayerId>,
) -> Option<(Vec<u32>, u32)> {
    let count = u32::try_from(targets.len()).ok()?;
    if targets.is_empty() || total < count {
        return None;
    }
    let mut shares = vec![1u32; targets.len()];
    let mut remainder = total - count;
    if let Some(chooser) = prioritize_opponents_of {
        // CR 120.3a + CR 704.5a: reserve lethal life loss before spending
        // the remaining points on creatures. Share the same forecast budget.
        let damage = damage.as_mut()?;
        for &index in by_value {
            let target = &targets[index];
            let TargetRef::Player(player) = target else {
                continue;
            };
            if remainder == 0 || damage.probe_budget_spent() {
                break;
            }
            if !crate::game::players::is_opponent(state, chooser, *player) {
                continue;
            }
            if let Some(needed) = damage.lethal_player_share(target, remainder + 1) {
                let assigned = needed.saturating_sub(1);
                shares[index] += assigned;
                remainder -= assigned;
            }
        }
        if remainder == total - count {
            return None;
        }
    }

    let single_offer = announced_division_limit(targets.len()) == 1;
    for &index in by_value {
        if remainder == 0 {
            break;
        }
        let target = &targets[index];
        let Some(id) = division_creature_id(state, target) else {
            continue;
        };
        let needed = match &mut damage {
            Some(damage) => {
                let threshold = if single_offer {
                    damage.shared_lethal_share(target, remainder + 1)
                } else {
                    damage.lethal_share(target, remainder + 1)
                };
                if !single_offer && damage.probe_budget_spent() {
                    return None;
                }
                let Some(needed) = threshold else {
                    if damage.probe_budget_spent() {
                        // Keep all completed top-ups, including the last affordable probe.
                        break;
                    }
                    continue;
                };
                needed
            }
            // Preserve the existing alternative for non-damage allocations.
            None => crate::game::combat_damage::lethal_damage_needed(state, id, false),
        };
        // CR 601.2d: every target already holds a point.
        let assigned = needed.saturating_sub(1).min(remainder);
        shares[index] += assigned;
        remainder -= assigned;
    }
    Some((shares, remainder))
}

#[cfg(test)]
mod tests {
    /// CR 705.1 + CR 614.1a: one flip offers each of its coins; several flips offer one
    /// choice per number of wins, most wins first, and at most 16 of them.
    #[test]
    fn coin_keep_variants_cover_the_reachable_win_counts() {
        use super::{coin_keep_variants, CoinFlipResult, MAX_COIN_KEEP_VARIANTS};
        use CoinFlipResult::{Lost, Won};

        assert_eq!(coin_keep_variants(&[vec![Won, Won, Lost]]), [[0], [1], [2]]);
        assert_eq!(
            coin_keep_variants(&[vec![Lost, Won], vec![Lost, Lost], vec![Won, Lost]]),
            [[1, 0, 0], [1, 0, 1], [0, 0, 1]]
        );
        assert_eq!(
            coin_keep_variants(&[vec![Won, Won], vec![Lost, Lost]]),
            [[0, 0]]
        );
        let many = vec![vec![Won, Lost]; 31];
        let wins: Vec<_> = coin_keep_variants(&many)
            .iter()
            .map(|kept| kept.iter().filter(|&&index| index == 0).count())
            .collect();
        assert_eq!(wins.len(), MAX_COIN_KEEP_VARIANTS);
        assert_eq!((wins[0], wins[15]), (31, 0));
        assert!(wins.windows(2).all(|pair| pair[0] > pair[1]));
    }

    #[test]
    fn the_largest_bid_is_found_within_a_fixed_number_of_tries() {
        let search = |lowest, most, worth_making: &dyn Fn(u32) -> bool| {
            let tries = std::cell::Cell::new(0);
            let bid = super::largest_bid(lowest, most, |bid| {
                tries.set(tries.get() + 1);
                assert!(tries.get() <= super::BIDS_PLAYED_OUT + 33);
                worth_making(bid)
            });
            (bid, tries.get())
        };
        for limit in [1, 2, 499_999, u32::MAX - 64, u32::MAX - 1, u32::MAX] {
            let (bid, _) = search(1, u32::MAX, &|bid| bid <= limit);
            assert_eq!(bid, Some(limit));
        }
        assert_eq!(search(1, u32::MAX, &|_| false).0, None);
        // A short gap doesn't hide the higher bids.
        for most in [13, u32::MAX] {
            assert_eq!(
                search(1, most, &|bid| bid <= 6 || (9..=10).contains(&bid)).0,
                Some(10)
            );
        }
        assert_eq!(search(5, 3, &|_| true), (Some(5), 1));
        assert_eq!(search(5, 3, &|_| false), (None, 1));
    }

    #[test]
    fn legal_actions_prune_total_mana_value_return_combinations() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::types::phase::Phase;
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let ids: Vec<_> = [
            ("Canoptek Tomb Sentinel", 4, 4, 3),
            ("Hexmark Destroyer", 6, 6, 6),
            ("Myr Retriever", 2, 1, 1),
        ]
        .into_iter()
        .map(|(name, value, power, toughness)| {
            let cost = if value == 6 {
                ManaCost::Cost {
                    generic: 4,
                    shards: vec![ManaCostShard::Black; 2],
                }
            } else {
                ManaCost::generic(value)
            };
            scenario
                .add_creature_to_graveyard(P0, name, power, toughness)
                .as_artifact_creature()
                .with_mana_cost(cost)
                .id()
        })
        .collect();
        // Exact Technomancer return clause isolates the choice class; the full
        // creature ETB and mill pipeline is covered by integration regressions.
        let spell = scenario.add_spell_to_hand_from_oracle(P0, "Return clause harness", false,
            "Return any number of artifact creature cards with total mana value 6 or less from your graveyard to the battlefield.")
            .with_mana_cost(ManaCost::zero()).id();
        let mut runner = scenario.build();
        let outcome = runner.cast(spell).resolve();
        assert!(
            matches!(outcome.final_waiting_for(), WaitingFor::ChooseFromZoneChoice { cards, .. }
            if ids.iter().all(|id| cards.contains(id)))
        );
        let actions = crate::ai_support::legal_actions(runner.state());
        let selections: Vec<_> = actions
            .iter()
            .filter_map(|action| match action {
                GameAction::SelectCards { cards } => Some(cards),
                _ => None,
            })
            .collect();
        assert!(selections.iter().any(|cards| cards.is_empty()));
        assert!(selections.iter().any(|cards| cards.as_slice() == [ids[1]]));
        assert!(selections
            .iter()
            .any(|cards| cards.len() == 2 && cards.contains(&ids[0]) && cards.contains(&ids[2])));
        assert!(!selections
            .iter()
            .any(|cards| cards.contains(&ids[0]) && cards.contains(&ids[1])));
    }
    #[test]
    fn legal_actions_bounded_zero_mana_value_return_count() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::types::phase::Phase;
        // Synthetic return-clause harness: verbatim Lively Dirge return mode,
        // without its separate spree payment machinery.
        for reject_three in [true, false] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let ids: Vec<_> = (0..3)
                .map(|index| {
                    scenario
                        .add_creature_to_graveyard(P0, &format!("Zero {index}"), 1, 1)
                        .as_artifact_creature()
                        .with_mana_cost(ManaCost::zero())
                        .id()
                })
                .collect();
            let spell = scenario.add_spell_to_hand_from_oracle(P0, "Bounded return clause harness", false,
                "Return up to two creature cards with total mana value 4 or less from your graveyard to the battlefield.")
                .with_mana_cost(ManaCost::zero()).id();
            let mut runner = scenario.build();
            let outcome = runner.cast(spell).resolve();
            assert!(
                matches!(outcome.final_waiting_for(), WaitingFor::ChooseFromZoneChoice { cards, .. }
                if cards.len() == 3 && ids.iter().all(|id| cards.contains(id)))
            );
            outcome.assert_zone(&ids, Zone::Graveyard);
            let actions = crate::ai_support::legal_actions(runner.state());
            let selections: Vec<_> = actions
                .iter()
                .filter_map(|action| match action {
                    GameAction::SelectCards { cards } => Some(cards),
                    _ => None,
                })
                .collect();
            // CR 608.2d: Zero mana value does not remove the independent two-card ceiling.
            for count in 0..=2 {
                assert!(selections
                    .iter()
                    .any(|cards| cards.as_slice() == &ids[..count]));
            }
            assert!(!selections.iter().any(|cards| cards.len() > 2));
            if reject_three {
                let prompt = runner.state().waiting_for.clone();
                assert!(runner
                    .act(GameAction::SelectCards { cards: ids.clone() })
                    .is_err());
                assert_eq!(runner.state().waiting_for, prompt);
                assert!(ids
                    .iter()
                    .all(|id| runner.state().objects[id].zone == Zone::Graveyard));
            } else {
                runner
                    .act(GameAction::SelectCards {
                        cards: ids[..2].to_vec(),
                    })
                    .expect("two zero-MV cards are legal");
                assert!(ids[..2]
                    .iter()
                    .all(|id| runner.state().objects[id].zone == Zone::Battlefield));
                assert_eq!(runner.state().objects[&ids[2]].zone, Zone::Graveyard);
            }
        }
    }
    use crate::game::game_object::RoomDoor;
    use crate::types::game_state::TargetEffectDetail;
    use std::sync::Arc;

    use super::*;
    use crate::game::effects::dig::constrained_dig_fixture::{
        budget_dig, budget_le_4, library_card, main_phase_state, resolve_dig, BudgetPile, P0,
    };
    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityCost, AbilityDefinition, AbilityKind, ActivationRestriction, BasicLandType,
        ChoiceType, ChosenAttribute, ChosenSubtypeKind, ContinuousModification, Effect, EffectKind,
        FilterProp, ManaContribution, ManaProduction, QuantityExpr, SacrificeCost,
        StaticDefinition, TargetFilter, TargetRef, TypedFilter,
    };
    use crate::types::format::FormatConfig;
    use crate::types::game_state::DistributionUnit;
    use crate::types::identifiers::{CardId, ObjectId};
    use crate::types::keywords::{Keyword, KeywordKind};
    use crate::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
    use crate::types::zones::Zone;

    /// A pile card whose mana value is `generic` — the weight
    /// [`balanced_pile_partition`] reads.
    fn pile_card(state: &mut GameState, index: u64, generic: u32) -> ObjectId {
        let id = create_object(
            state,
            CardId(600 + index),
            PlayerId(0),
            format!("Pile Card {index}"),
            Zone::Battlefield,
        );
        state.objects.get_mut(&id).unwrap().mana_cost = match generic {
            0 => ManaCost::NoCost,
            generic => ManaCost::Cost {
                shards: Vec::new(),
                generic,
            },
        };
        id
    }

    /// Prompt `state` with a partition over `eligible` and collect every
    /// `pile_a` vector the candidate set offers.
    fn partition_candidates(state: &mut GameState, eligible: &[ObjectId]) -> Vec<Vec<ObjectId>> {
        state.waiting_for = WaitingFor::SeparatePilesPartition {
            player: PlayerId(0),
            eligible: eligible.iter().copied().collect(),
            remaining_subjects: im::Vector::new(),
            completed: im::Vector::new(),
            chooser: crate::types::game_state::PileChooserRole::Seat(PlayerId(1)),
            chosen_pile_effect: Box::new(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Proliferate,
            )),
            unchosen_pile_effect: None,
            source_id: ObjectId(1),
            pile_source: crate::types::ability::PileSource::Battlefield,
        };
        candidate_actions(state)
            .into_iter()
            .filter_map(|candidate| match candidate.action {
                GameAction::SubmitPilePartition { pile_a } => Some(pile_a),
                _ => None,
            })
            .collect()
    }

    /// CR 700.3a: the candidate set must offer a weight-balanced partition
    /// alongside the three legacy shapes, deterministically, and never the same
    /// vector twice (the decision contract matches these by exact equality).
    /// CR 614.12a: an exact-owned opponent picker must issue each opponent
    /// once. `candidate_actions` composes the exact and broad enumerators, and
    /// the broad one used to repeat this arm, doubling every candidate.
    #[test]
    fn entry_controller_choice_issues_each_opponent_once() {
        let mut state = GameState::new(FormatConfig::standard(), 3, 42);
        state.waiting_for = WaitingFor::EntryControllerChoice {
            player: PlayerId(0),
            candidates: vec![PlayerId(1), PlayerId(2)],
        };
        let actions: Vec<GameAction> = candidate_actions(&state)
            .into_iter()
            .map(|candidate| candidate.action)
            .collect();
        assert_eq!(
            actions,
            vec![
                GameAction::ChooseEntryController {
                    opponent: PlayerId(1)
                },
                GameAction::ChooseEntryController {
                    opponent: PlayerId(2)
                },
            ]
        );
    }

    #[test]
    fn balanced_partition_candidate_present_and_deterministic() {
        let mut state = GameState::new_two_player(42);
        // MVs 5,4,3,2,1. LPT deals 5→A, 4→B, 3→B, 2→A; the last card meets a
        // 7/7 weight tie on equal counts and goes to A. A = 8, B = 7.
        let skewed: Vec<ObjectId> = [5, 4, 3, 2, 1]
            .into_iter()
            .enumerate()
            .map(|(index, mana_value)| pile_card(&mut state, index as u64, mana_value))
            .collect();
        let balanced = balanced_pile_partition(&state, &skewed);
        assert_eq!(balanced, vec![skewed[0], skewed[3], skewed[4]]);

        let vectors = partition_candidates(&mut state, &skewed);
        assert!(vectors.contains(&balanced), "balanced split emitted");
        assert!(vectors.contains(&Vec::new()), "all-in-B still emitted");
        assert!(vectors.contains(&skewed), "all-in-A still emitted");
        assert!(
            vectors.contains(&skewed[..2].to_vec()),
            "count-balanced half split still emitted"
        );
        assert!(
            vectors
                .iter()
                .enumerate()
                .all(|(index, pile_a)| !vectors[..index].contains(pile_a)),
            "no duplicate partition vectors"
        );

        // One card outweighs every other combined: it is pile A by itself.
        let mut state = GameState::new_two_player(42);
        let lopsided: Vec<ObjectId> = [6, 1, 1, 1, 1]
            .into_iter()
            .enumerate()
            .map(|(index, mana_value)| pile_card(&mut state, index as u64, mana_value))
            .collect();
        assert_eq!(
            balanced_pile_partition(&state, &lopsided),
            vec![lopsided[0]]
        );

        // Five zero-cost tokens: every weight comparison ties, so the
        // object-count tiebreak alternates strictly by list order.
        let mut state = GameState::new_two_player(42);
        let tokens: Vec<ObjectId> = (0..5)
            .map(|index| pile_card(&mut state, index, 0))
            .collect();
        assert_eq!(
            balanced_pile_partition(&state, &tokens),
            vec![tokens[0], tokens[2], tokens[4]]
        );
    }

    /// A creature target for a divided-damage prompt: `toughness` toughness and
    /// `generic` mana value (the ordering proxy `lethal_first_distribution`
    /// reads).
    fn distribution_creature(
        state: &mut GameState,
        index: u64,
        toughness: i32,
        generic: u32,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(700 + index),
            PlayerId(1),
            format!("Damage Target {index}"),
            Zone::Battlefield,
        );
        let object = state.objects.get_mut(&id).unwrap();
        object.card_types.core_types.push(CoreType::Creature);
        object.set_power(Some(1));
        object.set_toughness(Some(toughness));
        object.mana_cost = match generic {
            0 => ManaCost::NoCost,
            generic => ManaCost::Cost {
                shards: Vec::new(),
                generic,
            },
        };
        id
    }

    /// Prompt `state` with a `total`-point damage division over `targets` and
    /// collect every distribution the candidate set offers.
    fn distribution_candidates(
        state: &mut GameState,
        total: u32,
        targets: &[TargetRef],
    ) -> Vec<Vec<(TargetRef, u32)>> {
        division_candidates(state, DistributionUnit::Damage, total, targets)
    }

    fn division_candidates(
        state: &mut GameState,
        unit: DistributionUnit,
        total: u32,
        targets: &[TargetRef],
    ) -> Vec<Vec<(TargetRef, u32)>> {
        state.waiting_for = WaitingFor::DistributeAmong {
            player: PlayerId(0),
            total,
            targets: targets.to_vec(),
            unit,
            scope: crate::types::game_state::DistributionScope::AnnouncedTargets,
        };
        candidate_actions(state)
            .into_iter()
            .filter_map(|candidate| match candidate.action {
                GameAction::DistributeAmong { distribution } => Some(distribution),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn capped_divisions_prioritize_value_independently_of_target_order() {
        let mut state = GameState::new_two_player(42);
        let mut targets: Vec<_> = (0..40)
            .map(|index| TargetRef::Object(distribution_creature(&mut state, index, 3, 1)))
            .collect();
        let premium = TargetRef::Object(distribution_creature(&mut state, 40, 3, 7));
        targets.push(premium.clone());
        for _ in 0..2 {
            let offers = distribution_candidates(&mut state, 83, &targets);
            assert!(offers
                .iter()
                .any(|offer| offer.contains(&(premium.clone(), 43))));
            assert!(offers
                .iter()
                .any(|offer| offer.contains(&(premium.clone(), 3))));
            targets.reverse();
        }
    }

    fn rolling_thunder_prompt(
        count: usize,
        x: usize,
        setup: impl FnOnce(&mut crate::game::scenario::GameScenario, &[TargetRef]),
    ) -> (crate::game::scenario::GameRunner, ObjectId) {
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::types::game_state::{DistributionScope, DistributionUnit};
        use crate::types::mana::parse_mtgjson_mana_cost;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); x + 2],
        );
        let spell = scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "Rolling Thunder",
                false,
                "Rolling Thunder deals X damage divided as you choose among any number of targets.",
            )
            .with_mana_cost(parse_mtgjson_mana_cost("{X}{R}{R}"))
            .id();
        let targets: Vec<_> = (0..count)
            .map(|_| TargetRef::Object(scenario.add_creature(P1, "Watchwolf", 3, 3).id()))
            .collect();
        setup(&mut scenario, &targets);
        let mut runner = scenario.build();
        runner
            .act(GameAction::CastSpell {
                object_id: spell,
                card_id: runner.state().objects[&spell].card_id,
                targets: vec![],
                payment_mode: Default::default(),
            })
            .expect("announce Rolling Thunder");
        runner
            .act(GameAction::ChooseX { value: x as u32 })
            .expect("choose X");
        runner
            .act(GameAction::SelectTargets {
                targets: targets.clone(),
            })
            .expect("declare all creatures");
        assert!(
            matches!(&runner.state().waiting_for, WaitingFor::DistributeAmong {
            player: P0, total, targets: declared, unit: DistributionUnit::Damage,
            scope: DistributionScope::AnnouncedTargets,
        } if *total == x as u32 && declared == &targets)
        );
        (runner, spell)
    }

    #[test]
    fn rolling_thunder_bounds_torment_static_discovery() {
        use crate::ai_support::{legal_actions_full, CandidateFilter, SimulationFilter};
        use crate::game::replacement::measure_replacement_work;
        use crate::game::scenario::P0;
        use crate::types::counter::CounterType;

        let (mut runner, spell) = rolling_thunder_prompt(40, 80, |scenario, _| {
            scenario.add_enchantment_from_oracle(
                P0, "Everlasting Torment",
                "Players can't gain life.\nDamage can't be prevented.\nAll damage is dealt as though its source had wither. (A source with wither deals damage to creatures in the form of -1/-1 counters.)",
            );
        });
        let state = runner.state();
        let ((published, _, _), full) = measure_replacement_work(|| legal_actions_full(state));
        let candidates = candidate_actions(state);
        assert_eq!(published.len(), candidates.len());
        let ((), validation) = measure_replacement_work(|| {
            for candidate in &candidates {
                assert!(SimulationFilter.accept(state, candidate));
            }
        });
        assert_eq!(full.pipeline_entries, validation.pipeline_entries);
        assert_eq!(
            full.static_walks,
            validation.static_walks + 1,
            "{full:?} vs {validation:?}"
        );

        // CR 601.2d: one point per target leaves enough to kill twenty Watchwolves.
        let allocation = published
            .iter()
            .find_map(|action| match action {
                GameAction::DistributeAmong { distribution }
                    if distribution.iter().filter(|(_, share)| *share == 3).count() == 20
                        && distribution.iter().filter(|(_, share)| *share == 1).count() == 20 =>
                {
                    Some(distribution)
                }
                _ => None,
            })
            .expect("published lethal-first allocation");
        runner
            .act(GameAction::DistributeAmong {
                distribution: allocation.clone(),
            })
            .expect("divide damage");
        assert_eq!(runner.state().stack.last().unwrap().id, spell);
        runner.resolve_top();
        // CR 120.3d + CR 704.5f: wither shrinks each survivor and kills the 0/0s.
        for (target, share) in allocation {
            let TargetRef::Object(id) = target else {
                panic!("creature target")
            };
            let object = &runner.state().objects[id];
            if *share == 3 {
                assert_eq!(object.zone, Zone::Graveyard);
            } else {
                assert_eq!(object.zone, Zone::Battlefield);
                assert_eq!(object.damage_marked(Reader::Outside), 0);
                assert_eq!(
                    object
                        .counters(Reader::Outside)
                        .get(&CounterType::Minus1Minus1),
                    Some(&1)
                );
            }
        }
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }

    /// CR 122.1c: the second Watchwolf's shield prevents its hit, even
    /// though its printed toughness matches both neighbors.
    #[test]
    fn rolling_thunder_rechecks_lethal_share_for_shielded_recipient() {
        use crate::ai_support::legal_actions_full;
        use crate::types::counter::CounterType;

        let (mut runner, _) = rolling_thunder_prompt(65, 69, |scenario, targets| {
            let TargetRef::Object(id) = targets[1] else {
                panic!("creature target")
            };
            scenario.with_counter(id, CounterType::Shield, 1);
        });
        let (actions, _, _) = legal_actions_full(runner.state());
        let allocation = actions
            .into_iter()
            .find_map(|action| match action {
                GameAction::DistributeAmong { distribution } => Some(distribution),
                _ => None,
            })
            .expect("published division");
        let [first, shielded, third] = [0, 1, 2].map(|index| {
            let (TargetRef::Object(id), share) = allocation[index] else {
                panic!("creature target")
            };
            (id, share)
        });
        assert_eq!([first.1, shielded.1, third.1], [3, 1, 3]);
        runner
            .act(GameAction::DistributeAmong {
                distribution: allocation,
            })
            .expect("divide damage");
        runner.resolve_top();
        let objects = &runner.state().objects;
        assert_eq!(objects[&first.0].zone, Zone::Graveyard);
        assert_eq!(objects[&third.0].zone, Zone::Graveyard);
        assert_eq!(objects[&shielded.0].zone, Zone::Battlefield);
        assert_eq!(objects[&shielded.0].damage_marked(Reader::Outside), 0);
        assert!(!objects[&shielded.0]
            .counters(Reader::Outside)
            .contains_key(&CounterType::Shield));
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }

    /// CR 601.2d: every offer must cover all declared targets, even when
    /// the server has room to validate only one complete allocation.
    #[test]
    fn rolling_thunder_bounds_announced_divisions() {
        use crate::ai_support::legal_actions_full;

        for count in [40, 65, 8] {
            let (mut runner, spell) = rolling_thunder_prompt(count, 2 * count + 1, |_, _| {});
            let (actions, _, _) = legal_actions_full(runner.state());
            let offers: Vec<_> = actions
                .iter()
                .filter_map(|action| match action {
                    GameAction::DistributeAmong { distribution } => Some(distribution),
                    _ => None,
                })
                .collect();
            let shares: usize = offers.iter().map(|offer| offer.len()).sum();
            assert!(
                offers.len() <= 16 && shares <= 128,
                "{} offers, {shares} shares",
                offers.len()
            );
            assert_eq!(offers.len(), (128 / count).min(16));
            let survivor_share = if count == 65 { 1 } else { 2 };
            let allocation = offers
                .into_iter()
                .find(|offer| {
                    offer.len() == count
                        && offer
                            .iter()
                            .all(|(_, share)| *share == survivor_share || *share == 3)
                })
                .expect("lethal-first when only one offer fits, otherwise even");
            assert_eq!(
                allocation.iter().filter(|(_, share)| *share == 3).count(),
                if count == 65 { 33 } else { 1 }
            );
            runner
                .act(GameAction::DistributeAmong {
                    distribution: allocation.clone(),
                })
                .expect("divide damage");
            assert_eq!(runner.state().stack.last().unwrap().id, spell);
            runner.resolve_top();
            // CR 120.3e + CR 704.5g: each three-point share kills a Watchwolf.
            for (target, share) in allocation {
                let TargetRef::Object(id) = target else {
                    panic!("creature target")
                };
                let object = &runner.state().objects[id];
                if *share == 3 {
                    assert_eq!(object.zone, Zone::Graveyard);
                } else {
                    assert_eq!(object.zone, Zone::Battlefield);
                    assert_eq!(object.damage_marked(Reader::Outside), survivor_share);
                }
            }
            assert!(runner.state().stack.is_empty());
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
        }
    }

    /// CR 608.2d: even when the forecast budget runs out, the controller
    /// must still be able to divide all the return damage among the Wolves.
    #[test]
    fn resolution_division_bounds_distinct_replacement_probes() {
        use crate::ai_support::{legal_actions_full, CandidateFilter, SimulationFilter};
        use crate::game::effects::deal_damage::MAX_DIVISION_PROBES;
        use crate::game::replacement::measure_replacement_work;
        use crate::game::scenario::{GameScenario, P0, P1};
        use crate::types::game_state::{DistributionScope, DistributionUnit};

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let master = scenario.add_creature_from_oracle(
            P0, "Master of the Wild Hunt", 3, 3,
            "At the beginning of your upkeep, create a 2/2 green Wolf creature token.\n{T}: Tap all untapped Wolf creatures you control. Each Wolf tapped this way deals damage equal to its power to target creature. That creature deals damage equal to its power divided as its controller chooses among any number of those Wolves.",
        ).id();
        for _ in 0..40 {
            scenario
                .add_creature(P0, "Watchwolf", 3, 3)
                .with_subtypes(vec!["Wolf"]);
        }
        let dealer = scenario.add_creature(P1, "Kalonian Tusker", 3, 3).id();
        scenario.add_enchantment_from_oracle(
            P0, "Furnace of Rath",
            "If a source would deal damage to a permanent or player, it deals double that damage to that permanent or player instead.",
        );
        let mut runner = scenario.build();
        crate::game::layers::evaluate_layers(runner.state_mut());
        runner
            .act(GameAction::ActivateAbility {
                source_id: master,
                ability_index: 0,
                payment_mode: Default::default(),
            })
            .expect("activate Master");
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(dealer)),
            })
            .expect("target the Tusker");
        runner.resolve_top();
        let state = runner.state();
        let WaitingFor::DistributeAmong {
            player: P1,
            total: 3,
            unit: DistributionUnit::Damage,
            targets,
            scope: DistributionScope::ResolutionCandidates { .. },
        } = &state.waiting_for
        else {
            panic!("expected the Tusker's controller to divide its damage")
        };
        assert_eq!(targets.len(), 40);
        // The server validates each offered allocation on a scratch board.
        // Measure those reducer calls independently of the optional forecasts.
        let candidates = candidate_actions(state);
        let ((), validation) = measure_replacement_work(|| {
            for candidate in &candidates {
                assert!(SimulationFilter.accept(state, candidate));
            }
        });
        let ((published, _, _), full) = measure_replacement_work(|| legal_actions_full(state));
        assert!(validation.pipeline_entries >= targets.len() as u64);
        assert_eq!(
            full.pipeline_entries,
            validation.pipeline_entries + MAX_DIVISION_PROBES as u64,
            "{full:?} vs {validation:?}"
        );
        assert_eq!(full.index_rebuilds, validation.index_rebuilds + 1);
        // At most two greedy allocations and one survivable fill in addition
        // to the existing one reducer simulation per singleton.
        assert!(candidates.len() <= targets.len() + 3);
        assert_eq!(published.len(), candidates.len());
        for target in targets {
            assert!(published.contains(&GameAction::DistributeAmong {
                distribution: vec![(target.clone(), 3)],
            }));
        }
        let (action, wolf) = published
            .iter()
            .find_map(|action| {
                let GameAction::DistributeAmong { distribution } = action else {
                    return None;
                };
                let [(TargetRef::Object(wolf), 3)] = distribution.as_slice() else {
                    return None;
                };
                Some((action, *wolf))
            })
            .expect("published singleton");
        runner.act(action.clone()).expect("divide damage");
        // CR 120.4b + CR 704.5g: six damage kills the chosen Watchwolf.
        assert_eq!(runner.state().objects[&wolf].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&dealer].zone, Zone::Graveyard);
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }

    /// V5-AI: CR 608.2d — every candidate for a resolution-time division is a
    /// legal division (sum == total, every entry ≥ 1, entries are distinct
    /// candidates). Hostile row: 2 points over five 1/1 candidates, where the
    /// announce-time even split would hand every candidate `max(1)` and
    /// over-assign; each emitted division is a strict subset.
    #[test]
    fn resolution_division_candidates_are_all_legal_divisions() {
        let mut state = GameState::new_two_player(42);
        let targets: Vec<TargetRef> = (0..5)
            .map(|index| TargetRef::Object(distribution_creature(&mut state, index, 1, 1)))
            .collect();
        let pending = crate::types::ability::ResolvedAbility::new(
            crate::types::ability::Effect::DealDamage {
                amount: crate::types::ability::QuantityExpr::Fixed { value: 2 },
                target: crate::types::ability::TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        let prompt = |state: &mut GameState, total: u32, targets: &[TargetRef]| {
            state.waiting_for = WaitingFor::DistributeAmong {
                player: PlayerId(1),
                total,
                targets: targets.to_vec(),
                unit: crate::types::game_state::DistributionUnit::Damage,
                scope: crate::types::game_state::DistributionScope::ResolutionCandidates {
                    pending_effect: Box::new(pending.clone()),
                },
            };
            candidate_actions(state)
                .into_iter()
                .filter_map(|candidate| match candidate.action {
                    GameAction::DistributeAmong { distribution } => Some(distribution),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };

        let distributions = prompt(&mut state, 2, &targets);
        assert!(!distributions.is_empty(), "reach guard: candidates exist");
        for distribution in &distributions {
            assert!(
                crate::game::ability_utils::validate_distribution(
                    distribution,
                    2,
                    &targets,
                    crate::game::ability_utils::DistributionCoverage::AnySubset
                )
                .is_ok(),
                "illegal resolution-time division {distribution:?}"
            );
            assert!(distribution.len() < targets.len(), "strict subset");
        }

        let tough = distribution_creature(&mut state, 10, 3, 3);
        let frail = distribution_creature(&mut state, 11, 1, 1);
        let pair = vec![TargetRef::Object(tough), TargetRef::Object(frail)];
        let distributions = prompt(&mut state, 5, &pair);
        assert!(
            distributions.iter().any(|distribution| {
                distribution.contains(&(TargetRef::Object(tough), 4))
                    && distribution.contains(&(TargetRef::Object(frail), 1))
            }),
            "a split killing both bodies must be offered, got {distributions:?}"
        );
        for distribution in &distributions {
            assert!(crate::game::ability_utils::validate_distribution(
                distribution,
                5,
                &pair,
                crate::game::ability_utils::DistributionCoverage::AnySubset
            )
            .is_ok());
        }
    }

    /// CR 608.2d: the chooser may put the whole pool on any ONE candidate, so a
    /// later candidate must be offered the full budget. A 1/1 listed before a
    /// 3/3 with 3 damage: the lethal-greedy pass spends the pool on the 1/1
    /// (plus the leftover), and all-on-first duplicates it — only an
    /// every-recipient candidate reaches the division that kills the 3/3.
    ///
    /// REVERT-FAILING: with only greedy + all-on-first the 3/3 never gets 3.
    #[test]
    fn resolution_division_offers_full_budget_to_each_recipient() {
        let mut state = GameState::new_two_player(42);
        let frail = distribution_creature(&mut state, 0, 1, 1);
        let tough = distribution_creature(&mut state, 1, 3, 3);
        let targets = vec![TargetRef::Object(frail), TargetRef::Object(tough)];
        let pending = crate::types::ability::ResolvedAbility::new(
            crate::types::ability::Effect::DealDamage {
                amount: crate::types::ability::QuantityExpr::Fixed { value: 3 },
                target: crate::types::ability::TargetFilter::Any,
                damage_source: None,
                excess: None,
            },
            vec![],
            ObjectId(1),
            PlayerId(0),
        );
        state.waiting_for = WaitingFor::DistributeAmong {
            player: PlayerId(0),
            total: 3,
            targets: targets.clone(),
            unit: crate::types::game_state::DistributionUnit::Damage,
            scope: crate::types::game_state::DistributionScope::ResolutionCandidates {
                pending_effect: Box::new(pending),
            },
        };
        let distributions: Vec<Vec<(TargetRef, u32)>> = candidate_actions(&state)
            .into_iter()
            .filter_map(|candidate| match candidate.action {
                GameAction::DistributeAmong { distribution } => Some(distribution),
                _ => None,
            })
            .collect();

        assert!(
            distributions.contains(&vec![(TargetRef::Object(tough), 3)]),
            "the division killing the 3/3 must be offered, got {distributions:?}"
        );
        assert!(
            distributions.contains(&vec![(TargetRef::Object(frail), 3)]),
            "the first-candidate division must still be offered, got {distributions:?}"
        );
        let mut unique = distributions.clone();
        unique.dedup();
        assert_eq!(unique.len(), distributions.len(), "no duplicate candidates");
        for distribution in &distributions {
            assert!(
                crate::game::ability_utils::validate_distribution(
                    distribution,
                    3,
                    &targets,
                    crate::game::ability_utils::DistributionCoverage::AnySubset
                )
                .is_ok(),
                "illegal resolution-time division {distribution:?}"
            );
        }
    }

    /// A creature recipient for a resolution-time division, controlled by
    /// `controller`, with `toughness` toughness.
    fn division_recipient(
        state: &mut GameState,
        index: u64,
        controller: PlayerId,
        toughness: i32,
    ) -> TargetRef {
        let id = distribution_creature(state, index, toughness, 1);
        let object = state.objects.get_mut(&id).unwrap();
        object.owner = controller;
        object.controller = controller;
        TargetRef::Object(id)
    }

    /// Run the resolution-time family generator and check the building-block
    /// contract every row shares: no duplicate vectors, and every vector is a
    /// legal CR 608.2d division (`validate_distribution` under `AnySubset`).
    fn legal_resolution_divisions(
        state: &GameState,
        total: u32,
        candidates: &[TargetRef],
        chooser: PlayerId,
        source_has_deathtouch: bool,
    ) -> Vec<Vec<(TargetRef, u32)>> {
        let mut source =
            crate::game::effects::deal_damage::DamageContext::fallback(ObjectId(0), chooser);
        source.has_deathtouch = source_has_deathtouch;
        let divisions = resolution_division_distributions(
            state,
            total,
            candidates,
            chooser,
            &mut DivisionDamage::new(state, Some(source)),
        );
        assert!(!divisions.is_empty(), "reach guard: divisions are offered");
        for (index, division) in divisions.iter().enumerate() {
            assert!(
                !divisions[index + 1..].contains(division),
                "duplicate division {division:?} in {divisions:?}"
            );
            assert!(
                crate::game::ability_utils::validate_distribution(
                    division,
                    total,
                    candidates,
                    crate::game::ability_utils::DistributionCoverage::AnySubset
                )
                .is_ok(),
                "illegal resolution-time division {division:?}"
            );
        }
        divisions
    }

    /// Order-insensitive equality of two division families.
    fn assert_same_divisions(actual: &[Vec<(TargetRef, u32)>], expected: &[Vec<(TargetRef, u32)>]) {
        assert!(
            actual.len() == expected.len() && expected.iter().all(|d| actual.contains(d)),
            "expected exactly {expected:?}, got {actual:?}"
        );
    }

    /// CR 704.5g: the survivable fill (family c) absorbs the whole pool without
    /// destroying any creature recipient — each gets at most one less than its
    /// lethal need, filled in descending capacity — and is omitted when the
    /// candidates cannot absorb the pool.
    #[test]
    fn resolution_division_offers_a_survivable_fill() {
        let chooser = PlayerId(1);
        let mut state = GameState::new_two_player(42);
        let big_a = division_recipient(&mut state, 0, chooser, 5);
        let big_b = division_recipient(&mut state, 1, chooser, 5);
        let divisions =
            legal_resolution_divisions(&state, 6, &[big_a.clone(), big_b.clone()], chooser, false);
        assert!(
            divisions.contains(&vec![(big_a, 4), (big_b, 2)]),
            "5/5 + 5/5 absorb 6 as 4 + 2, got {divisions:?}"
        );

        let mut state = GameState::new_two_player(42);
        let a = division_recipient(&mut state, 0, chooser, 3);
        let b = division_recipient(&mut state, 1, chooser, 3);
        let pair = [a.clone(), b.clone()];
        let divisions = legal_resolution_divisions(&state, 4, &pair, chooser, false);
        assert!(
            divisions.contains(&vec![(a.clone(), 2), (b.clone(), 2)]),
            "3/3 + 3/3 absorb 4 as 2 + 2, got {divisions:?}"
        );
        // 2 on one 3/3 already survives: the fill duplicates all-on-one.
        assert_same_divisions(
            &legal_resolution_divisions(&state, 2, &pair, chooser, false),
            &[vec![(a.clone(), 2)], vec![(b.clone(), 2)]],
        );

        // A 1/1 absorbs nothing and a 3/3 absorbs 2: 4 cannot be absorbed.
        let mut state = GameState::new_two_player(42);
        let frail = division_recipient(&mut state, 0, chooser, 1);
        let tough = division_recipient(&mut state, 1, chooser, 3);
        assert_same_divisions(
            &legal_resolution_divisions(&state, 4, &[frail.clone(), tough.clone()], chooser, false),
            &[
                vec![(frail.clone(), 1), (tough.clone(), 3)],
                vec![(frail.clone(), 4)],
                vec![(tough.clone(), 4)],
            ],
        );

        // CR 702.12b: an indestructible creature absorbs the whole pool.
        let mut state = GameState::new_two_player(42);
        let frail = division_recipient(&mut state, 0, chooser, 1);
        let wall = division_recipient(&mut state, 1, chooser, 2);
        let TargetRef::Object(wall_id) = wall else {
            unreachable!()
        };
        state
            .objects
            .get_mut(&wall_id)
            .unwrap()
            .keywords
            .push(Keyword::Indestructible);
        let divisions =
            legal_resolution_divisions(&state, 5, &[frail.clone(), wall.clone()], chooser, false);
        assert!(
            divisions.contains(&vec![(wall, 5)]),
            "the indestructible body absorbs all 5, got {divisions:?}"
        );
    }

    /// CR 702.2b + CR 704.5h: with a deathtouch source every creature needs one
    /// point, so the greedy spread destroys as many bodies as the pool has
    /// points, and no division is survivable (family c is omitted).
    #[test]
    fn resolution_division_reads_the_sources_deathtouch() {
        let chooser = PlayerId(0);
        let mut state = GameState::new_two_player(42);
        let a = division_recipient(&mut state, 0, PlayerId(1), 3);
        let b = division_recipient(&mut state, 1, PlayerId(1), 3);
        let pair = [a.clone(), b.clone()];
        assert_same_divisions(
            &legal_resolution_divisions(&state, 2, &pair, chooser, true),
            &[
                vec![(a.clone(), 1), (b.clone(), 1)],
                vec![(a.clone(), 2)],
                vec![(b.clone(), 2)],
            ],
        );
        assert_same_divisions(
            &legal_resolution_divisions(&state, 4, &pair, chooser, true),
            &[
                vec![(a.clone(), 1), (b.clone(), 3)],
                vec![(a.clone(), 4)],
                vec![(b.clone(), 4)],
            ],
        );
        // Control: without deathtouch the 2 + 2 spread is survivable and offered.
        assert!(legal_resolution_divisions(&state, 4, &pair, chooser, false)
            .contains(&vec![(a, 2), (b, 2)]));
    }

    /// CR 608.2d: the opposed-only greedy (family b) destroys only what an
    /// opponent of the chooser controls. It is skipped when it duplicates the
    /// all-candidate greedy (every candidate opposed).
    #[test]
    fn resolution_division_offers_an_opposed_only_greedy() {
        let chooser = PlayerId(0);
        let mut state = GameState::new_two_player(42);
        let own = division_recipient(&mut state, 0, chooser, 1);
        let theirs_frail = division_recipient(&mut state, 1, PlayerId(1), 1);
        let theirs_tough = division_recipient(&mut state, 2, PlayerId(1), 2);
        let mixed = [own.clone(), theirs_frail.clone(), theirs_tough.clone()];
        assert_same_divisions(
            &legal_resolution_divisions(&state, 3, &mixed, chooser, false),
            &[
                vec![(own.clone(), 1), (theirs_frail.clone(), 2)],
                vec![(theirs_frail.clone(), 1), (theirs_tough.clone(), 2)],
                vec![(own, 3)],
                vec![(theirs_frail.clone(), 3)],
                vec![(theirs_tough.clone(), 3)],
            ],
        );

        // Every candidate opposed: the opposed greedy IS the greedy.
        let opposed = [theirs_frail.clone(), theirs_tough.clone()];
        assert_same_divisions(
            &legal_resolution_divisions(&state, 3, &opposed, chooser, false),
            &[
                vec![(theirs_frail.clone(), 1), (theirs_tough.clone(), 2)],
                vec![(theirs_frail, 3)],
                vec![(theirs_tough, 3)],
            ],
        );
    }

    /// CR 601.2d: every declared target gets a positive share, and
    /// reversing the announcement changes only the order within each answer.
    #[test]
    fn announced_remainders_cover_each_recipient_in_either_order() {
        let mut state = GameState::new_two_player(42);
        let first = TargetRef::Object(distribution_creature(&mut state, 0, 3, 2));
        let second = TargetRef::Object(distribution_creature(&mut state, 1, 3, 2));
        let mut targets = vec![first, second, TargetRef::Player(PlayerId(1))];
        let answers = distribution_candidates(&mut state, 8, &targets);
        for distribution in &answers {
            assert!(distribution.iter().map(|(target, _)| target).eq(&targets));
            assert_eq!(distribution.iter().map(|(_, share)| *share).sum::<u32>(), 8);
            assert!(distribution.iter().all(|(_, share)| *share > 0));
        }
        assert_eq!(answers.iter().collect::<HashSet<_>>().len(), answers.len());
        for recipient in &targets {
            for share in [4, 6] {
                assert!(answers
                    .iter()
                    .any(|answer| answer.contains(&(recipient.clone(), share))));
            }
        }
        targets.reverse();
        let mut reversed = distribution_candidates(&mut state, 8, &targets);
        for answer in &mut reversed {
            answer.reverse();
        }
        assert_eq!(answers, reversed);
    }

    /// CR 601.2d + CR 704.5g: 5 damage across a 3-toughness and a 1-toughness
    /// creature. The even split hands out 2 then 3 — the 3-toughness body
    /// survives on 2, so only one target dies. The lethal-first split starts
    /// both at the CR 601.2d minimum of one, tops the higher-mana-value body up
    /// to lethal, and drops the leftover on it: 4/1, and BOTH die.
    ///
    /// REVERT-FAILING: pre-fix the even split is the arm's only candidate, so
    /// no policy and no search node can reach the division that kills both.
    #[test]
    fn lethal_first_distribution_candidate_present() {
        let mut state = GameState::new_two_player(42);
        let tough = distribution_creature(&mut state, 0, 3, 3);
        let frail = distribution_creature(&mut state, 1, 1, 1);
        let targets = vec![TargetRef::Object(tough), TargetRef::Object(frail)];

        let distributions = distribution_candidates(&mut state, 5, &targets);
        assert!(
            distributions.contains(&vec![
                (TargetRef::Object(tough), 2),
                (TargetRef::Object(frail), 3),
            ]),
            "the even split must still be offered, got {distributions:?}"
        );
        assert!(
            distributions.contains(&vec![
                (TargetRef::Object(tough), 4),
                (TargetRef::Object(frail), 1),
            ]),
            "a lethal-first split killing both bodies must be offered, got {distributions:?}"
        );
        assert!(
            distributions.iter().all(
                |dist| dist.iter().map(|(_, share)| *share).sum::<u32>() == 5
                    && dist.iter().all(|(_, share)| *share >= 1)
            ),
            "CR 601.2d: every division must sum to the pool with each target at \
             one or more, got {distributions:?}"
        );

        // CR 601.2d degenerate prompt: fewer points than targets means no legal
        // division gives everyone their minimum, so the helper stands down and
        // the even split is the arm's only candidate. The engine never opens
        // this prompt — `cap_distribution_target_slots` truncates the slots to
        // the pool on the casting and the triggered path alike — so the arm is
        // not asked to answer it.
        assert!(
            lethal_first_distribution(&state, 1, &targets, &[0, 1], None, None).is_none(),
            "a pool smaller than the target count has no lethal-first split"
        );
        assert!(
            lethal_first_distribution(&state, 1, &[], &[], None, None).is_none(),
            "an empty target list has no lethal-first split"
        );
    }

    /// CR 615.7: a prevention share isn't sized to kill the creature it protects.
    #[test]
    fn a_divided_prevention_offers_no_lethal_split() {
        let mut state = GameState::new_two_player(42);
        let targets = [(0, 3, 3), (1, 5, 1)].map(|(index, toughness, mana_value)| {
            TargetRef::Object(distribution_creature(
                &mut state, index, toughness, mana_value,
            ))
        });
        let offers = division_candidates(&mut state, DistributionUnit::Prevention, 12, &targets);
        let shares: Vec<Vec<u32>> = offers
            .iter()
            .map(|offer| offer.iter().map(|(_, share)| *share).collect())
            .collect();
        assert_eq!(shares, [[6, 6], [11, 1], [1, 11]], "not 7 and a lethal 5");
    }

    #[test]
    fn choose_objects_candidates_respect_bounds_and_distinctness() {
        let mut state = GameState::new_two_player(42);
        let eligible = vec![
            TargetRef::Object(ObjectId(1)),
            TargetRef::Object(ObjectId(2)),
            TargetRef::Object(ObjectId(3)),
        ];
        state.waiting_for = WaitingFor::ChooseObjectsSelection {
            player: PlayerId(0),
            eligible,
            min: 0,
            max: Some(2),
            trigger_event: None,
        };

        let actions = candidate_actions(&state);
        let selections: Vec<&Vec<TargetRef>> = actions
            .iter()
            .filter_map(|candidate| match &candidate.action {
                GameAction::SelectTargets { targets } => Some(targets),
                _ => None,
            })
            .collect();
        assert!(selections.iter().any(|targets| targets.is_empty()));
        assert!(selections.iter().any(|targets| targets.len() == 2));
        assert!(selections.iter().any(|targets| {
            targets.as_slice()
                == [
                    TargetRef::Object(ObjectId(2)),
                    TargetRef::Object(ObjectId(3)),
                ]
        }));
        assert!(selections.iter().all(|targets| {
            targets.len() <= 2
                && targets
                    .iter()
                    .enumerate()
                    .all(|(index, target)| !targets[..index].contains(target))
        }));

        state.waiting_for = WaitingFor::ChooseObjectsSelection {
            player: PlayerId(0),
            eligible: vec![
                TargetRef::Object(ObjectId(1)),
                TargetRef::Object(ObjectId(2)),
                TargetRef::Object(ObjectId(3)),
            ],
            min: 2,
            max: Some(2),
            trigger_event: None,
        };
        let required_actions = candidate_actions(&state);
        assert!(required_actions.iter().all(|candidate| matches!(
            &candidate.action,
            GameAction::SelectTargets { targets } if targets.len() == 2
        )));
    }

    /// CR 733.2a: an AI-controlled priority holder may decline the offered shortcut.
    /// The `legal_actions` assertion reaches the simulation-filtered surface used by AI search;
    /// reverting the DeclineShortcut candidate leaves that surface without it.
    #[test]
    fn loop_shortcut_candidates_include_decline() {
        let mut state = GameState::new_two_player(42);
        state.waiting_for = WaitingFor::LoopShortcut {
            proposer: PlayerId(1),
            predicted_winner: Some(PlayerId(0)),
            certificate: crate::analysis::loop_check::LoopCertificate {
                unbounded: vec![],
                rising: vec![],
                win_kind: Some(crate::analysis::loop_check::WinKind::LethalDamage),
                win_kind_at: None,
                mandatory: false,
                residual_board_delta: crate::analysis::resource::BoardDelta::default(),
                per_cycle: None,
                period_objects: Default::default(),
            },
            schema: crate::analysis::decision_template::ShortcutDecisionSchema::default(),
            declaration: None,
            counted_take: Default::default(),
            period: Default::default(),
        };

        let candidates = candidate_actions(&state);
        assert!(
            candidates.iter().any(|candidate| {
                candidate.action == GameAction::DeclineShortcut
                    && candidate.metadata.actor == Some(PlayerId(1))
            }),
            "the priority holder's DeclineShortcut must be an AI candidate"
        );

        assert!(
            crate::ai_support::legal_actions(&state)
                .iter()
                .any(|action| matches!(action, GameAction::DeclineShortcut)),
            "the simulation-filtered AI action surface must retain DeclineShortcut"
        );
    }

    fn prepare_back_face_with_cost(mana_cost: ManaCost) -> crate::game::game_object::BackFaceData {
        let mut card_types = crate::types::card_type::CardType::default();
        card_types.core_types.push(CoreType::Sorcery);
        crate::game::game_object::BackFaceData {
            is_swap_snapshot: false,
            trigger_printed_origins: Vec::new(),
            name: "Prepared Spell Face".to_string(),
            power: None,
            toughness: None,
            loyalty: None,
            printed_loyalty: None,
            defense: None,
            card_types,
            mana_cost,
            keywords: Vec::new(),
            abilities: vec![AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            )],
            trigger_definitions: crate::types::definitions::Definitions::default(),
            replacement_definitions: crate::types::definitions::Definitions::default(),
            static_definitions: crate::types::definitions::Definitions::default(),
            color: Vec::new(),
            printed_ref: None,
            modal: None,
            additional_cost: None,
            strive_cost: None,
            casting_restrictions: Vec::new(),
            casting_options: Vec::new(),
            layout_kind: Some(LayoutKind::Prepare),
            parse_warnings: vec![],
        }
    }

    /// CR 202.3d + CR 701.59a: collect-evidence candidate generation values a
    /// graveyard split card by its COMBINED mana value. Assault // Battery is
    /// {R} (front, MV 1) + {3}{G} (MV 4) → combined MV 5. An evidence threshold
    /// of 5 must be satisfiable by this single card; a threshold of 6 must not.
    ///
    /// Revert-failing discriminator: reading the front-only MV (1) omits the card
    /// at threshold 5, so the `contains(&assault)` assertion fails on revert.
    #[test]
    fn collect_evidence_candidates_use_combined_split_mana_value() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::game::scenario_db::GameScenarioDbExt;

        let db = crate::test_support::shared_card_db();
        let mut sc = GameScenario::new();
        let assault = sc.add_real_card(P0, "Assault", Zone::Graveyard, db);
        let state = sc.state;

        // Sanity: combined MV off the stack is 5 (front-only would be 1).
        assert_eq!(
            state.objects.get(&assault).unwrap().effective_mana_value(),
            5,
            "Assault // Battery in the graveyard reports combined MV 5"
        );

        let at_five = collect_evidence_candidate_combos(&state, &[assault], 5);
        assert!(
            at_five.iter().any(|combo| combo.contains(&assault)),
            "combined MV 5 must satisfy collect-evidence threshold 5; the front-only \
             MV (1) would wrongly omit Assault // Battery"
        );

        let at_six = collect_evidence_candidate_combos(&state, &[assault], 6);
        assert!(
            at_six.is_empty(),
            "combined MV 5 cannot satisfy a collect-evidence threshold of 6"
        );
    }

    #[test]
    fn two_hg_priority_actions_offer_one_pass_per_living_teammate() {
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        // CR 805.5a + CR 805.5b: every living teammate may act on team
        // priority, and each pass is recorded individually — one PassPriority
        // candidate per member, owned by that member.
        let mut pass_candidates: Vec<_> = candidate_actions(&state)
            .into_iter()
            .filter(|candidate| matches!(candidate.action, GameAction::PassPriority))
            .collect();
        pass_candidates.sort_by_key(|candidate| candidate.metadata.semantic_owner);
        assert_eq!(pass_candidates.len(), 2);
        assert_eq!(
            pass_candidates
                .iter()
                .map(|candidate| candidate.metadata.semantic_owner)
                .collect::<Vec<_>>(),
            vec![Some(PlayerId(0)), Some(PlayerId(1))]
        );

        let pass_actions = crate::ai_support::legal_actions(&state)
            .into_iter()
            .filter(|action| matches!(action, GameAction::PassPriority))
            .count();
        assert_eq!(pass_actions, 2);
    }

    /// CR 805.10b: the combined attack declaration is team-owned — every
    /// proposal is stamped for every living member, mirroring the Priority
    /// owners above. Pre-fix every declaration carried the holder alone, so
    /// the owner filter dropped them all from a teammate's contract and an
    /// AI teammate faulted instead of declaring.
    #[test]
    fn two_hg_declare_attackers_actions_offer_every_proposal_per_living_teammate() {
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.active_player = PlayerId(0);
        state.phase = Phase::DeclareAttackers;
        let make_attacker = |state: &mut GameState, card: u64| -> ObjectId {
            let id = create_object(
                state,
                CardId(card),
                PlayerId(0),
                format!("Attacker {card}"),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(2));
            obj.set_toughness(Some(2));
            obj.summoning_sick = false;
            id
        };
        let a1 = make_attacker(&mut state, 1);
        let a2 = make_attacker(&mut state, 2);
        state.waiting_for = WaitingFor::DeclareAttackers {
            player: PlayerId(0),
            valid_attacker_ids: vec![a1, a2],
            declarer_valid_attacker_ids: vec![],
            valid_attacker_ids_by_owner: Default::default(),
            reopened_reason: None,
            valid_attack_targets: vec![AttackTarget::Player(PlayerId(2))],
            valid_attack_targets_by_attacker: None,
            attacker_constraints: Default::default(),
        };

        let mut owners: Vec<Option<PlayerId>> = candidate_actions(&state)
            .iter()
            .filter(|candidate| matches!(candidate.action, GameAction::DeclareAttackers { .. }))
            .map(|candidate| candidate.metadata.semantic_owner)
            .collect();
        assert!(
            !owners.is_empty(),
            "the window must yield declaration candidates"
        );
        owners.sort();
        owners.dedup();
        assert_eq!(owners, vec![Some(PlayerId(0)), Some(PlayerId(1))]);
    }

    fn staged_share_test_creature(state: &mut GameState, owner: PlayerId, card: u64) -> ObjectId {
        let id = create_object(
            state,
            CardId(card),
            owner,
            format!("Bear {card}"),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(2));
        obj.set_toughness(Some(2));
        obj.summoning_sick = false;
        id
    }

    /// CR 805.10b: with a teammate's share staged, the contract judges the
    /// ally's share as a share. The ally's Bears alone miss Juggernaut's
    /// must-attack requirement, so whole-declaration validation rejects
    /// them — but the share stages (the merged set satisfies it), and the
    /// contract must accept what the engine stages.
    #[test]
    fn staged_contains_action_accepts_a_share_whole_validation_rejects() {
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.active_player = PlayerId(0);
        state.phase = Phase::DeclareAttackers;
        let juggernaut = staged_share_test_creature(&mut state, PlayerId(0), 1);
        let bears = staged_share_test_creature(&mut state, PlayerId(1), 2);
        state
            .objects
            .get_mut(&juggernaut)
            .unwrap()
            .static_definitions
            .push(
                crate::types::ability::StaticDefinition::new(
                    crate::types::statics::StaticMode::MustAttack,
                )
                .affected(crate::types::ability::TargetFilter::SelfRef),
            );
        state.waiting_for =
            crate::game::combat::build_declare_attackers_waiting_for(&state, PlayerId(0));
        crate::game::combat::stage_team_attack_declaration(
            &mut state,
            PlayerId(0),
            &[(juggernaut, AttackTarget::Player(PlayerId(2)))],
            &[],
        )
        .expect("the must-attack share stages");
        let contract = crate::ai_support::context::AiDecisionContract::issue(&state, PlayerId(1));
        assert!(
            contract.contains_action(
                &state,
                &GameAction::DeclareAttackers {
                    attacks: vec![(bears, AttackTarget::Player(PlayerId(2)))],
                    bands: vec![],
                },
            ),
            "a stageable share is acceptable even when it alone misses a requirement"
        );
    }

    /// CR 805.10b: the contract refuses a share the engine would refuse. The
    /// ally re-declares the already-staged Bear beside their own: legal as a
    /// whole declaration alone, but a duplicate against the staged share.
    #[test]
    fn staged_contains_action_refuses_a_duplicate_whole_validation_accepts() {
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 42);
        state.active_player = PlayerId(0);
        state.phase = Phase::DeclareAttackers;
        let host_bear = staged_share_test_creature(&mut state, PlayerId(0), 1);
        let ally_bear = staged_share_test_creature(&mut state, PlayerId(1), 2);
        state.waiting_for =
            crate::game::combat::build_declare_attackers_waiting_for(&state, PlayerId(0));
        crate::game::combat::stage_team_attack_declaration(
            &mut state,
            PlayerId(0),
            &[(host_bear, AttackTarget::Player(PlayerId(2)))],
            &[],
        )
        .expect("the host share stages");
        let contract = crate::ai_support::context::AiDecisionContract::issue(&state, PlayerId(1));
        assert!(
            !contract.contains_action(
                &state,
                &GameAction::DeclareAttackers {
                    attacks: vec![
                        (host_bear, AttackTarget::Player(PlayerId(2))),
                        (ally_bear, AttackTarget::Player(PlayerId(2))),
                    ],
                    bands: vec![],
                },
            ),
            "re-declaring a staged creature is not an acceptable share"
        );
    }

    /// CR 805.10b + CR 508.1c + CR 508.1d: when no proposal stages (the AI
    /// holds printed Juggernaut, which must attack, over a filled Caverns of
    /// Despair cap), completion emits Juggernaut and the stageability filter
    /// rejects it — so the candidate fallback emits the empty share instead of
    /// leaving the AI with no move.
    #[test]
    fn staged_candidates_fall_back_to_the_empty_share() {
        use crate::game::scenario::GameScenario;
        use crate::game::scenario_db::GameScenarioDbExt;

        let db = crate::test_support::shared_card_db();
        let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        let bear_one = sc.add_real_card(PlayerId(0), "Grizzly Bears", Zone::Battlefield, db);
        let bear_two = sc.add_real_card(PlayerId(0), "Grizzly Bears", Zone::Battlefield, db);
        let juggernaut = sc.add_real_card(PlayerId(1), "Juggernaut", Zone::Battlefield, db);
        sc.add_real_card(PlayerId(2), "Caverns of Despair", Zone::Battlefield, db);
        let mut runner = sc.build();
        let state = runner.state_mut();
        state.turn_number = 2;
        state.active_player = PlayerId(0);
        state.phase = Phase::DeclareAttackers;
        state.waiting_for =
            crate::game::combat::build_declare_attackers_waiting_for(state, PlayerId(0));
        crate::game::combat::stage_team_attack_declaration(
            state,
            PlayerId(0),
            &[
                (bear_one, AttackTarget::Player(PlayerId(2))),
                (bear_two, AttackTarget::Player(PlayerId(2))),
            ],
            &[],
        )
        .expect("the host fills the cap");
        let declared: Vec<Vec<(ObjectId, AttackTarget)>> = attacker_actions(
            state,
            PlayerId(1),
            &[juggernaut],
            &[AttackTarget::Player(PlayerId(2))],
            None,
        )
        .into_iter()
        .filter_map(|candidate| match candidate.action {
            GameAction::DeclareAttackers { attacks, .. } => Some(attacks),
            _ => None,
        })
        .collect();
        assert_eq!(
            declared,
            vec![Vec::<(ObjectId, AttackTarget)>::new()],
            "only the empty share stages over a filled cap"
        );
    }

    // CR 702.xxx: Prepare (Strixhaven) — the AI candidate enumerator must
    // surface a `CastPreparedCopy` action for every prepared creature under
    // the acting player's control while they hold priority. Without this an
    // AI opponent will never cast Prepared copies. Assign when WotC
    // publishes SOS CR update.
    /// CR 702.122a: With creatures of power 3 and 5 and a crew-3 Vehicle, the
    /// engine must offer the 3-power creature alone — never the 5-power alone
    /// (overcrew waste) and never the {3,5} pair (overcrew waste). The minimal-
    /// cover policy keeps tap pressure off the AI's best attackers/blockers.
    #[test]
    fn crew_candidates_emit_minimal_cover_only() {
        let mut state = GameState::new_two_player(42);
        let p0 = PlayerId(0);
        let small = create_object(
            &mut state,
            CardId(1),
            p0,
            "Small".to_string(),
            Zone::Battlefield,
        );
        let big = create_object(
            &mut state,
            CardId(2),
            p0,
            "Big".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&small).unwrap().set_power(Some(3));
        state.objects.get_mut(&big).unwrap().set_power(Some(5));
        let vehicle = crate::types::identifiers::ObjectId(99);

        let actions = crew_vehicle_candidates(&state, p0, vehicle, 3, &[small, big]);

        // Exactly two minimal-size (size-1) covers: {small} and {big}.
        // No size-2 cover ({small, big}) — engine refuses to overcrew.
        assert_eq!(actions.len(), 2, "expected only minimal-size covers");
        for a in &actions {
            if let GameAction::CrewVehicle { creature_ids, .. } = &a.action {
                assert_eq!(creature_ids.len(), 1);
            } else {
                panic!("non-CrewVehicle candidate emitted");
            }
        }
        // Ascending-power ordering means {small} comes first.
        if let GameAction::CrewVehicle { creature_ids, .. } = &actions[0].action {
            assert_eq!(creature_ids[0], small, "smallest creature explored first");
        }
    }

    /// When no single creature meets the threshold, the engine must escalate
    /// to size 2 — but still refuse to add a third creature once a size-2
    /// cover exists.
    #[test]
    fn crew_candidates_escalate_to_size_two_when_needed() {
        let mut state = GameState::new_two_player(42);
        let p0 = PlayerId(0);
        let a = create_object(&mut state, CardId(1), p0, "A".into(), Zone::Battlefield);
        let b = create_object(&mut state, CardId(2), p0, "B".into(), Zone::Battlefield);
        let c = create_object(&mut state, CardId(3), p0, "C".into(), Zone::Battlefield);
        state.objects.get_mut(&a).unwrap().set_power(Some(2));
        state.objects.get_mut(&b).unwrap().set_power(Some(2));
        state.objects.get_mut(&c).unwrap().set_power(Some(2));
        let vehicle = crate::types::identifiers::ObjectId(99);

        let actions = crew_vehicle_candidates(&state, p0, vehicle, 3, &[a, b, c]);

        assert!(!actions.is_empty(), "must find covers at size 2");
        for action in &actions {
            if let GameAction::CrewVehicle { creature_ids, .. } = &action.action {
                assert_eq!(
                    creature_ids.len(),
                    2,
                    "must not overcrew with three creatures"
                );
            }
        }
    }

    // ── Item C: crew/saddle/station eligibility hoist ───────────────────────

    fn crew_priority_state() -> GameState {
        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.stack.clear();
        state
    }

    fn add_crew_vehicle(state: &mut GameState, id: u64, controller: PlayerId) -> ObjectId {
        let v = create_object(
            state,
            CardId(id),
            controller,
            "Vehicle".into(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&v).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        obj.keywords.push(Keyword::Crew {
            power: 1,
            once_per_turn: None,
        });
        v
    }

    fn add_untapped_creature(state: &mut GameState, id: u64, controller: PlayerId) -> ObjectId {
        let c = create_object(
            state,
            CardId(id),
            controller,
            "Creature".into(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&c).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.set_power(Some(2));
        c
    }

    fn has_crew(actions: &[CandidateAction]) -> bool {
        actions
            .iter()
            .any(|a| matches!(a.action, GameAction::CrewVehicle { .. }))
    }

    fn has_saddle(actions: &[CandidateAction]) -> bool {
        actions
            .iter()
            .any(|a| matches!(a.action, GameAction::SaddleMount { .. }))
    }

    /// Item C (revert-failing perf): the crew/saddle/station eligibility pass
    /// scans the battlefield ONCE per `priority_actions` call, independent of the
    /// number of Vehicles. Pre-fix each Vehicle re-scanned the whole battlefield
    /// (V scans).
    #[test]
    fn crew_eligibility_scanned_once_regardless_of_vehicle_count() {
        let mut state = crew_priority_state();
        for i in 0..4 {
            add_crew_vehicle(&mut state, 100 + i, PlayerId(0));
        }
        add_untapped_creature(&mut state, 200, PlayerId(0));
        add_untapped_creature(&mut state, 201, PlayerId(0));

        crate::game::perf_counters::reset();
        let _ = priority_actions(&state, PlayerId(0));
        let snap = crate::game::perf_counters::snapshot();

        assert_eq!(
            snap.crew_eligibility_scans, 1,
            "one eligibility scan for all Vehicles (revert-failing: pre-fix = V)"
        );
    }

    /// Item C behavior: Crew is offered iff an untapped, non-cant-crew OTHER
    /// creature exists.
    #[test]
    fn crew_offered_only_with_eligible_other_creature() {
        let mut state = crew_priority_state();
        add_crew_vehicle(&mut state, 100, PlayerId(0));
        assert!(
            !has_crew(&priority_actions(&state, PlayerId(0))),
            "no creatures → no Crew offer"
        );

        let creature = add_untapped_creature(&mut state, 200, PlayerId(0));
        assert!(
            has_crew(&priority_actions(&state, PlayerId(0))),
            "an untapped creature enables the Crew offer"
        );

        state.objects.get_mut(&creature).unwrap().tapped = true;
        assert!(
            !has_crew(&priority_actions(&state, PlayerId(0))),
            "a tapped-only board offers no Crew"
        );
    }

    /// CR 701.26a + CR 508.1f (Ood Sphere): a creature that "can't become tapped"
    /// is excluded from the crew/saddle/station eligibility hoist, so the AI/MP
    /// legal-action set never offers a Crew that would tap it.
    #[test]
    fn cant_become_tapped_creature_is_not_crew_eligible() {
        let mut state = crew_priority_state();
        add_crew_vehicle(&mut state, 100, PlayerId(0));
        let creature = add_untapped_creature(&mut state, 200, PlayerId(0));
        assert!(
            has_crew(&priority_actions(&state, PlayerId(0))),
            "baseline: an untapped creature enables the Crew offer"
        );

        // Grant CantTap (printed onto the creature's own static definitions).
        {
            let obj = state.objects.get_mut(&creature).unwrap();
            let def = StaticDefinition::new(crate::types::statics::StaticMode::CantTap)
                .affected(TargetFilter::SelfRef);
            obj.static_definitions.push(def.clone());
            std::sync::Arc::make_mut(&mut obj.base_static_definitions).push(def);
        }
        assert!(
            !has_crew(&priority_actions(&state, PlayerId(0))),
            "a can't-become-tapped creature must not be offered to crew"
        );
    }

    /// Item C behavior (set divergence): when every other untapped creature
    /// can't crew, the Crew offer is suppressed but the Saddle offer (which has
    /// no cant-crew restriction) survives — `crew_eligible` is empty while
    /// `untapped_creatures` is not. This is exactly the case where the two
    /// precomputed sets diverge.
    #[test]
    fn cant_crew_creatures_block_crew_but_not_saddle() {
        let mut state = crew_priority_state();
        add_crew_vehicle(&mut state, 100, PlayerId(0));

        // A Saddle Mount that is itself a creature but can't crew.
        let mount = create_object(
            &mut state,
            CardId(101),
            PlayerId(0),
            "Mount".into(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&mount).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.keywords.push(Keyword::Saddle(1));
            obj.static_definitions.push(StaticDefinition::new(
                crate::types::statics::StaticMode::CantCrew,
            ));
        }

        // A second untapped creature, also can't crew — so `crew_eligible` is
        // empty, but it still provides a non-self saddler for the Mount.
        let creature = add_untapped_creature(&mut state, 200, PlayerId(0));
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(
                crate::types::statics::StaticMode::CantCrew,
            ));

        let actions = priority_actions(&state, PlayerId(0));
        assert!(
            !has_crew(&actions),
            "every untapped creature can't crew → no Crew offer"
        );
        assert!(
            has_saddle(&actions),
            "Saddle has no cant-crew restriction — still offered (sets diverge)"
        );
    }

    /// Item C behavior (self-exclusion): a Vehicle that is itself the only
    /// untapped creature can't crew itself (`cid != obj_id`).
    #[test]
    fn crew_self_exclusion_when_vehicle_is_only_untapped_creature() {
        let mut state = crew_priority_state();
        let vehicle = add_crew_vehicle(&mut state, 100, PlayerId(0));
        {
            let obj = state.objects.get_mut(&vehicle).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(4));
        }

        assert!(
            !has_crew(&priority_actions(&state, PlayerId(0))),
            "a Vehicle can't crew itself (self-exclusion preserved)"
        );
    }

    /// Item E (revert-failing perf): the engine AI attacker enumeration computes
    /// the attackable-player set ONCE for the whole forced-attacker filter, not
    /// once per candidate creature. Pre-fix each creature's `creature_must_attack`
    /// recomputed it (K sweeps).
    #[test]
    fn attacker_candidates_sweep_attackable_players_once() {
        let mut state = GameState::new_two_player(42);
        state.phase = Phase::DeclareAttackers;
        state.active_player = PlayerId(0);
        let mut ids = Vec::new();
        for i in 0..3 {
            let c = create_object(
                &mut state,
                CardId(300 + i),
                PlayerId(0),
                "Goaded".into(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&c).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(2));
            obj.set_toughness(Some(2));
            obj.goaded_by.insert(PlayerId(1));
            ids.push(c);
        }
        let targets = vec![AttackTarget::Player(PlayerId(1))];

        crate::game::perf_counters::reset();
        let _ = attacker_actions(&state, PlayerId(0), &ids, &targets, None);
        let snap = crate::game::perf_counters::snapshot();

        assert_eq!(
            snap.attackable_player_sweeps, 1,
            "one attackable-player sweep for the whole enumeration (revert-failing: pre-fix = K)"
        );
    }

    #[test]
    fn priority_actions_enumerate_cast_prepared_copy_for_prepared_creatures() {
        use crate::game::game_object::PreparedState;

        let mut state = GameState::new_two_player(42);
        let p0 = PlayerId(0);
        // Create a prepared creature on battlefield.
        let prepared_id = create_object(
            &mut state,
            CardId(1),
            p0,
            "Prepared One".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&prepared_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        state.objects.get_mut(&prepared_id).unwrap().prepared = Some(PreparedState);
        state.objects.get_mut(&prepared_id).unwrap().back_face =
            // A {0} prepare spell needs no mana. `NoCost` would be an
            // unpayable cost (CR 118.6), so the copy could not be cast.
            Some(prepare_back_face_with_cost(ManaCost::zero()));

        // Create an unprepared creature on battlefield (must NOT appear).
        let plain_id = create_object(
            &mut state,
            CardId(2),
            p0,
            "Plain One".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&plain_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        state.waiting_for = WaitingFor::Priority { player: p0 };
        state.priority_player = p0;
        state.active_player = p0;
        state.phase = crate::types::Phase::PreCombatMain;

        let actions = candidate_actions(&state);
        let has_prepared_cast = actions.iter().any(|c| {
            matches!(c.action, GameAction::CastPreparedCopy { source } if source == prepared_id)
        });
        assert!(
            has_prepared_cast,
            "expected CastPreparedCopy for the prepared creature"
        );
        // Unprepared creatures must not produce an offer.
        let has_plain_cast = actions.iter().any(
            |c| matches!(c.action, GameAction::CastPreparedCopy { source } if source == plain_id),
        );
        assert!(
            !has_plain_cast,
            "must not offer CastPreparedCopy for unprepared creatures"
        );
    }

    #[test]
    fn priority_actions_skip_cast_prepared_copy_when_cost_unpayable() {
        use crate::game::game_object::PreparedState;

        let mut state = GameState::new_two_player(42);
        let p0 = PlayerId(0);
        let prepared_id = create_object(
            &mut state,
            CardId(1),
            p0,
            "Prepared Costly".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&prepared_id)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);
        state.objects.get_mut(&prepared_id).unwrap().prepared = Some(PreparedState);
        state.objects.get_mut(&prepared_id).unwrap().back_face =
            Some(prepare_back_face_with_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 1,
            }));

        state.waiting_for = WaitingFor::Priority { player: p0 };
        state.priority_player = p0;

        let actions = candidate_actions(&state);
        let has_prepared_cast = actions.iter().any(|c| {
            matches!(c.action, GameAction::CastPreparedCopy { source } if source == prepared_id)
        });
        assert!(
            !has_prepared_cast,
            "must not offer CastPreparedCopy when mana cost cannot be paid"
        );
    }

    #[test]
    fn priority_actions_include_unlock_room_door_for_locked_room() {
        let mut state = GameState::new_two_player(42);
        let p0 = PlayerId(0);
        let room = create_object(
            &mut state,
            CardId(3),
            p0,
            "Test Room".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&room).unwrap();
            obj.card_types.subtypes.push("Room".to_string());
            obj.room_unlocks = Some(Default::default());
        }
        state.phase = Phase::PreCombatMain;
        state.active_player = p0;
        state.priority_player = p0;
        state.waiting_for = WaitingFor::Priority { player: p0 };

        let actions = crate::ai_support::legal_actions(&state);

        assert!(actions.iter().any(|action| matches!(
            action,
            GameAction::UnlockRoomDoor {
                object_id,
                door: RoomDoor::Left,
            } if *object_id == room
        )));
    }

    #[test]
    fn priority_actions_offer_runtime_granted_typecycling_from_homing_sliver() {
        let mut state = GameState::new_two_player(42);
        let p0 = PlayerId(0);
        state.phase = Phase::PreCombatMain;
        state.active_player = p0;
        state.priority_player = p0;
        state.waiting_for = WaitingFor::Priority { player: p0 };

        let homing_sliver = create_object(
            &mut state,
            CardId(100),
            p0,
            "Homing Sliver".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&homing_sliver)
            .unwrap()
            .static_definitions
            .push(
                StaticDefinition::continuous()
                    .affected(TargetFilter::Typed(
                        TypedFilter::card()
                            .subtype("Sliver".to_string())
                            .properties(vec![FilterProp::InZone { zone: Zone::Hand }]),
                    ))
                    .modifications(vec![ContinuousModification::AddKeyword {
                        keyword: Keyword::Typecycling {
                            cost: ManaCost::NoCost,
                            subtype: "Sliver".to_string(),
                        },
                    }]),
            );

        let hand_sliver = create_object(
            &mut state,
            CardId(101),
            p0,
            "Striking Sliver".to_string(),
            Zone::Hand,
        );
        let printed_len = {
            let obj = state.objects.get_mut(&hand_sliver).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.card_types.subtypes.push("Sliver".to_string());
            obj.base_card_types = obj.card_types.clone();
            obj.abilities.len()
        };

        assert!(
            crate::game::off_zone_characteristics::off_zone_has_keyword_kind(
                &state,
                hand_sliver,
                KeywordKind::Typecycling,
            ),
            "Homing Sliver static should grant Typecycling to the Sliver card in hand"
        );

        let actions = priority_actions(&state, p0);
        assert!(actions.iter().any(|candidate| {
            matches!(
                candidate.action,
                GameAction::ActivateAbility {
                    source_id,
                    ability_index, ..
                } if source_id == hand_sliver && ability_index == printed_len
            )
        }));
    }

    /// Priority enumeration asks for the off-zone keywords of several cards
    /// against one unchanged state; the dispatcher's scope must make them share
    /// one gather without changing the enumerated actions.
    #[test]
    fn priority_enumeration_shares_one_keyword_gather() {
        use crate::game::off_zone_characteristics::{
            off_zone_keyword_scope_counts, off_zone_keyword_scope_depth,
            reset_off_zone_keyword_scope_counts,
        };

        let mut state = GameState::new_two_player(42);
        let p0 = PlayerId(0);
        state.phase = Phase::PreCombatMain;
        state.active_player = p0;
        state.priority_player = p0;
        state.waiting_for = WaitingFor::Priority { player: p0 };

        let granter = create_object(
            &mut state,
            CardId(100),
            p0,
            "Homing Sliver".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&granter).unwrap();
            obj.static_definitions.push(
                StaticDefinition::continuous()
                    .affected(TargetFilter::Typed(
                        TypedFilter::card()
                            .subtype("Sliver".to_string())
                            .properties(vec![FilterProp::InZone { zone: Zone::Hand }]),
                    ))
                    .modifications(vec![ContinuousModification::AddKeyword {
                        keyword: Keyword::Typecycling {
                            cost: ManaCost::NoCost,
                            subtype: "Sliver".to_string(),
                        },
                    }]),
            );
            obj.static_definitions.push(
                StaticDefinition::continuous()
                    .affected(TargetFilter::Typed(
                        TypedFilter::card()
                            .subtype("Sliver".to_string())
                            .properties(vec![FilterProp::InZone {
                                zone: Zone::Graveyard,
                            }]),
                    ))
                    .modifications(vec![ContinuousModification::AddKeyword {
                        keyword: Keyword::Flashback(crate::types::keywords::FlashbackCost::Mana(
                            ManaCost::NoCost,
                        )),
                    }]),
            );
        }
        let mut slivers = Vec::new();
        for (index, zone) in [Zone::Hand, Zone::Hand, Zone::Graveyard, Zone::Graveyard]
            .into_iter()
            .enumerate()
        {
            let id = create_object(
                &mut state,
                CardId(101 + index as u64),
                p0,
                format!("Sliver {index}"),
                zone,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.card_types.subtypes.push("Sliver".to_string());
            obj.base_card_types = obj.card_types.clone();
            slivers.push(id);
        }

        // Called directly, the enumeration runs outside any scope.
        reset_off_zone_keyword_scope_counts();
        let direct = priority_actions_with_probe(&state, p0, None);
        let unscoped = off_zone_keyword_scope_counts();
        assert_eq!(unscoped.matched, 0, "{unscoped:?}");
        assert!(
            unscoped.unmatched > 1,
            "reach-guard: enumeration issues several off-zone keyword queries: {unscoped:?}"
        );
        assert!(
            direct.iter().any(|candidate| matches!(
                candidate.action,
                GameAction::ActivateAbility { source_id, .. } if source_id == slivers[0]
            )),
            "reach-guard: a granted off-zone keyword produces an action"
        );

        reset_off_zone_keyword_scope_counts();
        let dispatched = candidate_actions_broad_with_probe(&state, None);
        let counts = off_zone_keyword_scope_counts();
        assert!(counts.matched > 1, "reach-guard: {counts:?}");
        assert_eq!(counts.fills, 1, "{counts:?}");
        assert_eq!(counts.hits, counts.matched - 1, "{counts:?}");
        assert_eq!(counts.context_fall_opens, 0, "{counts:?}");
        assert_eq!(off_zone_keyword_scope_depth(), 0);
        assert_eq!(format!("{dispatched:?}"), format!("{direct:?}"));
    }

    #[test]
    fn target_selection_does_not_revive_stale_slot_targets() {
        let mut state = GameState::new_two_player(42);
        let p0 = PlayerId(0);
        let target_a = create_object(
            &mut state,
            CardId(1),
            p0,
            "A".to_string(),
            Zone::Battlefield,
        );
        let target_b = create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "B".to_string(),
            Zone::Battlefield,
        );

        state.waiting_for = WaitingFor::TriggerTargetSelection {
            player: p0,
            trigger_controller: None,
            trigger_event: None,
            trigger_events: Vec::new(),
            target_slots: vec![TargetSelectionSlot {
                legal_targets: vec![TargetRef::Object(target_a), TargetRef::Object(target_b)],
                optional: false,
                chooser: None,
                effect_kind: EffectKind::NoOp,
                effect_detail: TargetEffectDetail::None,
            }],
            mode_labels: Vec::new(),
            target_constraints: Vec::new(),
            selection: Default::default(),
            source_id: None,
            description: None,
        };

        let actions = candidate_actions(&state);
        assert!(
            actions.is_empty(),
            "an empty current prompt must not fall back to historical slot targets"
        );
    }

    #[test]
    fn declare_attackers_includes_pass_and_all_attack() {
        // PLAN-v3 completion contract: candidate generation routes each proposal
        // through the engine completion authority (`complete_attacker_proposals`),
        // which validates against LIVE objects — so this needs REAL creatures on the
        // battlefield (the pre-completion generator built candidates blindly from the
        // payload's synthetic ids). Two unblocked attackers that can both reach P1
        // yield both a "pass" (empty) and an "all attack" (both → P1) candidate.
        let mut state = GameState::new_two_player(42);
        state.active_player = PlayerId(0);
        state.phase = Phase::DeclareAttackers;
        let make_attacker = |state: &mut GameState, card: u64| -> ObjectId {
            let id = create_object(
                state,
                CardId(card),
                PlayerId(0),
                format!("Attacker {card}"),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(2));
            obj.set_toughness(Some(2));
            obj.summoning_sick = false;
            id
        };
        let a1 = make_attacker(&mut state, 1);
        let a2 = make_attacker(&mut state, 2);
        state.waiting_for = WaitingFor::DeclareAttackers {
            player: PlayerId(0),
            valid_attacker_ids: vec![a1, a2],
            declarer_valid_attacker_ids: vec![],
            valid_attacker_ids_by_owner: Default::default(),
            reopened_reason: None,
            valid_attack_targets: vec![AttackTarget::Player(PlayerId(1))],
            valid_attack_targets_by_attacker: None,
            attacker_constraints: Default::default(),
        };

        let actions = candidate_actions(&state);
        assert!(actions.iter().any(|a| matches!(a.action, GameAction::DeclareAttackers { ref attacks, .. } if attacks.is_empty())));
        assert!(actions.iter().any(|a| matches!(a.action, GameAction::DeclareAttackers { ref attacks, .. } if attacks.len() == 2)));
    }

    /// Regression (hung game — turn 20, 4-player Commander): a goaded creature
    /// (CR 701.15b) must attack a player *other than* the goader if able. The
    /// attacker generator previously paired every attacker with only
    /// `valid_attack_targets.first()`. When that first target is the goading
    /// player, the sole non-empty candidate (attack the goader) is illegal and
    /// the empty "no attackers" candidate is illegal (a goaded creature must
    /// attack) — so the simulation filter dropped every candidate, `legal_actions`
    /// returned empty, and the AI's combat step hung. The generator must offer
    /// each attacker against *every* valid target so a legal redirect onto a
    /// non-goading opponent always survives filtering.
    #[test]
    fn declare_attackers_offers_every_target_for_each_attacker() {
        // PLAN-v3 completion contract: candidate generation now routes each proposal
        // through the engine completion authority (`complete_attacker_proposals`),
        // which validates against LIVE objects. So this uses a REAL attacker in a
        // 4-player game where all three opponents (P1/P2/P3) are existing, legal
        // targets — the pre-completion generator offered raw target pairs blindly
        // (and its first-target-only bug is what this guards); the completion
        // generator must still offer EVERY legal target for the attacker.
        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 4, 42);
        state.active_player = PlayerId(0);
        state.phase = Phase::DeclareAttackers;
        let attacker = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Attacker".into(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&attacker).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(2));
            obj.set_toughness(Some(2));
            obj.summoning_sick = false;
        }
        let first = AttackTarget::Player(PlayerId(1));
        let other_a = AttackTarget::Player(PlayerId(2));
        let other_b = AttackTarget::Player(PlayerId(3));
        state.waiting_for = WaitingFor::DeclareAttackers {
            player: PlayerId(0),
            valid_attacker_ids: vec![attacker],
            declarer_valid_attacker_ids: vec![],
            valid_attacker_ids_by_owner: Default::default(),
            reopened_reason: None,
            // First target deliberately first, to catch a first-target-only generator.
            valid_attack_targets: vec![first, other_a, other_b],
            valid_attack_targets_by_attacker: None,
            attacker_constraints: Default::default(),
        };

        let actions = candidate_actions(&state);
        let attacks_against = |t: AttackTarget| {
            actions.iter().any(|a| {
                matches!(
                    &a.action,
                    GameAction::DeclareAttackers { attacks, .. }
                        if attacks.len() == 1 && attacks[0] == (attacker, t)
                )
            })
        };
        // Every legal target must be offered for the attacker — not just the first.
        assert!(attacks_against(first), "the first target must be offered");
        assert!(
            attacks_against(other_a) && attacks_against(other_b),
            "the completion generator must offer EVERY legal target, not just the first"
        );
    }

    /// Regression (multi-goad residual): two creatures goaded by *different*
    /// players force a mixed-target declaration (CR 508.1d requires every
    /// must-attack creature be declared; CR 701.15b forbids each from attacking
    /// its own goader). Neither the per-target singles (each omits the other
    /// must-attacker) nor the shared-target alpha-strikes ever emit that mixed
    /// assignment, so without the greedy forced-legal candidate the generator
    /// again produces zero legal declarations and the game hangs. Verify the
    /// generator now offers the legal mixed assignment.
    #[test]
    fn declare_attackers_offers_legal_mixed_assignment_for_multi_goad() {
        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 3, 42);
        state.active_player = PlayerId(0);
        state.phase = Phase::DeclareAttackers;

        // Two creatures controlled by the active player, each goaded by a
        // different opponent.
        let make_goaded = |state: &mut GameState, card: u64, goader: PlayerId| -> ObjectId {
            let id = create_object(
                state,
                CardId(card),
                PlayerId(0),
                format!("Goaded {card}"),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(2));
            obj.set_toughness(Some(2));
            obj.summoning_sick = false;
            obj.goaded_by.insert(goader);
            id
        };
        let a = make_goaded(&mut state, 1, PlayerId(1));
        let b = make_goaded(&mut state, 2, PlayerId(2));

        state.waiting_for = WaitingFor::DeclareAttackers {
            player: PlayerId(0),
            valid_attacker_ids: vec![a, b],
            declarer_valid_attacker_ids: vec![],
            valid_attacker_ids_by_owner: Default::default(),
            reopened_reason: None,
            valid_attack_targets: vec![
                AttackTarget::Player(PlayerId(1)),
                AttackTarget::Player(PlayerId(2)),
            ],
            valid_attack_targets_by_attacker: None,
            attacker_constraints: Default::default(),
        };

        let actions = candidate_actions(&state);
        // The only legal declaration: A avoids its goader P1 (attacks P2), B
        // avoids its goader P2 (attacks P1). It must be offered.
        let has_legal_mixed = actions.iter().any(|act| {
            matches!(&act.action, GameAction::DeclareAttackers { attacks, .. }
                if attacks.len() == 2
                    && attacks.contains(&(a, AttackTarget::Player(PlayerId(2))))
                    && attacks.contains(&(b, AttackTarget::Player(PlayerId(1)))))
        });
        assert!(
            has_legal_mixed,
            "generator must offer the legal mixed-target assignment for multi-goad"
        );
    }

    /// Regression (multi-requirement residual): a creature directed by
    /// `MustAttackDefender` (CR 508.1b) alongside a goaded creature (CR 701.15b)
    /// also forces a mixed-target declaration. The greedy forced-legal candidate
    /// must steer the directed creature onto its *required* player regardless of
    /// `valid_attack_targets` ordering. A goad-only target pick would land the
    /// directed creature on the first non-goading target instead, making the
    /// forced candidate illegal (filtered) and re-stranding the game. Targets are
    /// ordered with the required player LAST to catch exactly that ordering bug.
    #[test]
    fn declare_attackers_forced_assignment_respects_must_attack_player() {
        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 3, 42);
        state.active_player = PlayerId(0);
        state.phase = Phase::DeclareAttackers;

        let make_creature = |state: &mut GameState, card: u64| -> ObjectId {
            let id = create_object(
                state,
                CardId(card),
                PlayerId(0),
                format!("Creature {card}"),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.set_power(Some(2));
            obj.set_toughness(Some(2));
            obj.summoning_sick = false;
            id
        };

        // A is directed to attack P1; B is goaded by P1 (must avoid P1).
        let directed = make_creature(&mut state, 1);
        state
            .objects
            .get_mut(&directed)
            .unwrap()
            .static_definitions
            .push(StaticDefinition::new(
                crate::types::statics::StaticMode::MustAttackDefender {
                    defender: PlayerId(1).into(),
                },
            ));
        let goaded = make_creature(&mut state, 2);
        state
            .objects
            .get_mut(&goaded)
            .unwrap()
            .goaded_by
            .insert(PlayerId(1));

        // Required/goading player P1 deliberately ordered LAST.
        state.waiting_for = WaitingFor::DeclareAttackers {
            player: PlayerId(0),
            valid_attacker_ids: vec![directed, goaded],
            declarer_valid_attacker_ids: vec![],
            valid_attacker_ids_by_owner: Default::default(),
            reopened_reason: None,
            valid_attack_targets: vec![
                AttackTarget::Player(PlayerId(2)),
                AttackTarget::Player(PlayerId(1)),
            ],
            valid_attack_targets_by_attacker: None,
            attacker_constraints: Default::default(),
        };

        let actions = candidate_actions(&state);
        // Legal declaration: directed -> P1 (required), goaded -> P2 (avoids goader).
        let has_legal = actions.iter().any(|act| {
            matches!(&act.action, GameAction::DeclareAttackers { attacks, .. }
                if attacks.len() == 2
                    && attacks.contains(&(directed, AttackTarget::Player(PlayerId(1))))
                    && attacks.contains(&(goaded, AttackTarget::Player(PlayerId(2)))))
        });
        assert!(
            has_legal,
            "forced assignment must direct the MustAttackDefender creature to its required player"
        );
    }

    #[test]
    fn named_card_choice_uses_bounded_in_game_names() {
        let mut state = GameState::new_two_player(42);
        let _source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Petrified Hamlet".to_string(),
            Zone::Battlefield,
        );
        create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        let mut names = vec!["Petrified Hamlet".to_string(), "Forest".to_string()];
        names.extend((0..10_000).map(|i| format!("Bulk Card {i}")));
        state.all_card_names = names.into();
        state.waiting_for = WaitingFor::NamedChoice {
            substituted_quality: None,
            purpose: None,
            prior_quality_choices: vec![],
            decision_subject_id: None,
            free_entry: None,
            player: PlayerId(0),
            choice_type: ChoiceType::card_name(),
            options: Vec::new(),
            source: None,
            persist_player: None,
        };

        let actions = candidate_actions(&state);
        assert_eq!(actions.len(), 2);
        assert!(matches!(
            actions[0].action,
            GameAction::ChooseOption { ref choice } if choice == "Petrified Hamlet"
        ));
        assert!(matches!(
            actions[1].action,
            GameAction::ChooseOption { ref choice } if choice == "Forest"
        ));
    }

    fn card_name_prompt(mut state: GameState, names: Vec<String>) -> GameState {
        state.all_card_names = names.into();
        state.waiting_for = WaitingFor::NamedChoice {
            substituted_quality: None,
            purpose: None,
            prior_quality_choices: vec![],
            decision_subject_id: None,
            free_entry: None,
            player: PlayerId(0),
            choice_type: ChoiceType::card_name(),
            options: Vec::new(),
            source: None,
            persist_player: None,
        };
        state
    }

    fn issued_names(state: &GameState) -> Vec<String> {
        candidate_actions(state)
            .into_iter()
            .filter_map(|c| match c.action {
                GameAction::ChooseOption { choice } => Some(choice),
                _ => None,
            })
            .collect()
    }

    fn register_pool(state: &mut GameState, names: &[String]) {
        state
            .deck_pools
            .push(crate::types::game_state::PlayerDeckPool {
                player: PlayerId(0),
                current_main: Arc::new(
                    names
                        .iter()
                        .map(|name| crate::game::deck_loading::DeckEntry {
                            card: crate::types::card::CardFace {
                                name: name.clone(),
                                ..Default::default()
                            },
                            count: 1,
                        })
                        .collect(),
                ),
                ..Default::default()
            });
    }

    #[test]
    fn card_name_candidates_in_a_per_seat_format_read_the_own_library() {
        let mut state = GameState::new_two_player(42);
        for (zone, name) in [
            (Zone::Battlefield, "Field"),
            (Zone::Hand, "Held"),
            (Zone::Graveyard, "Grave"),
            (Zone::Library, "Deep"),
            (Zone::Exile, "Exiled"),
        ] {
            create_object(&mut state, CardId(1), PlayerId(0), name.to_string(), zone);
        }
        create_object(
            &mut state,
            CardId(2),
            PlayerId(1),
            "Theirs".to_string(),
            Zone::Library,
        );
        let names = ["Field", "Held", "Grave", "Deep", "Exiled", "Theirs"].map(String::from);
        let state = card_name_prompt(state, names.to_vec());
        assert_eq!(
            issued_names(&state),
            ["Field", "Held", "Grave", "Deep", "Exiled"].map(String::from)
        );
    }

    #[test]
    fn shared_pile_card_name_domain_is_the_registered_pool_whatever_the_pile_holds() {
        let pool: Vec<String> = (0..30).map(|i| format!("Pool {i}")).collect();
        let build = |opp_hand: &[usize], pile: &[usize]| {
            let mut state = GameState::new(FormatConfig::dandan(), 2, 42);
            register_pool(&mut state, &pool);
            for &i in opp_hand {
                create_object(
                    &mut state,
                    CardId(100 + i as u64),
                    PlayerId(1),
                    pool[i].clone(),
                    Zone::Hand,
                );
            }
            for &i in pile {
                create_object(
                    &mut state,
                    CardId(200 + i as u64),
                    PlayerId(1),
                    pool[i].clone(),
                    Zone::Library,
                );
            }
            assert!(
                state.players[1].library.is_empty() && !state.library_of(PlayerId(1)).is_empty()
            );
            card_name_prompt(state, pool.clone())
        };
        let a = issued_names(&build(&[0, 1, 2], &[3, 4, 5, 6]));
        let b = issued_names(&build(&[3, 4, 5], &[0, 1, 2, 6]));
        assert_eq!(a, b);
        assert_eq!(a, pool[..24].to_vec(), "registered-pool order, capped");
    }

    #[test]
    fn effect_zone_choice_up_to_large_pool_is_bounded() {
        let mut state = GameState::new_two_player(42);
        let cards: Vec<ObjectId> = (1..=20).map(ObjectId).collect();
        state.waiting_for = WaitingFor::EffectZoneChoice {
            prior_choices: Default::default(),
            performed_by: None,
            player: PlayerId(0),
            cards,
            count: 20,
            min_count: 0,
            up_to: true,
            source_id: ObjectId(100),
            effect_kind: EffectKind::Sacrifice,
            zone: Zone::Battlefield,
            destination: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            enter_transformed: false,
            enters_under_player: None,
            enters_attacking: false,
            owner_library: false,
            track_exiled_by_source: false,
            face_down_in_exile: crate::types::ability::ExileConcealment::Public,
            face_down_profile: None,
            with_entry_effect: None,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            count_param: 0,
            library_position: None,
            library_shuffle: crate::types::ability::LibraryShuffleMode::PerObject,
            mass_library_order: None,
            is_cost_payment: false,
            enters_modified_if: None,
            duration: None,
            privacy_zones: None,
            entry_withheld: None,
        };

        let actions = candidate_actions_broad(&state);
        assert_eq!(actions.len(), SELECTION_CANDIDATE_CAP);
        assert!(matches!(
            actions[0].action,
            GameAction::SelectCards { ref cards } if cards.is_empty()
        ));
    }

    /// CR 608.2d: a single pick offers every card, plus the decline when it is
    /// optional. A pick of two cards stays capped.
    #[test]
    fn reveal_choice_caps_only_multi_card_picks() {
        let cards: Vec<ObjectId> = (1..=14).map(ObjectId).collect();
        let offered = |optional, count| -> Vec<Vec<ObjectId>> {
            let mut state = GameState::new_two_player(42);
            state.waiting_for = WaitingFor::RevealChoice {
                player: PlayerId(0),
                cards: cards.clone(),
                filter: TargetFilter::Any,
                optional,
                decline_runs_continuation: false,
                library_arranger: None,
                cardinality: ObjectSelectionCardinality::Exactly { count },
                purpose: crate::types::game_state::RevealChoicePurpose::PickFromRevealed,
                pending_mana_ability: None,
            };
            candidate_actions(&state)
                .into_iter()
                .map(|candidate| match candidate.action {
                    GameAction::SelectCards { cards } => cards,
                    other => panic!("expected SelectCards, got {other:?}"),
                })
                .collect()
        };

        let mut singles: Vec<Vec<ObjectId>> = cards.iter().map(|&card| vec![card]).collect();
        assert_eq!(offered(false, 1), singles);
        singles.push(vec![]);
        assert_eq!(offered(true, 1), singles);

        let pairs = offered(false, 2);
        assert_eq!(pairs.len(), SELECTION_CANDIDATE_CAP);
        assert!(pairs
            .iter()
            .flatten()
            .all(|card| cards[..SELECTION_POOL_CAP].contains(card)));
    }

    /// CR 107.3a: the AI must be able to CONSIDER every legal announced X for
    /// an X-sentinel tap-creatures cost, not just the maximum. Without the
    /// Fixed/VariableX range arm this falls through to the generic
    /// exact-`count` PayCost arm and only ever generates the single maximal
    /// selection, so a smaller X is unreachable for the AI at every seam.
    #[test]
    fn candidate_actions_broad_generates_variable_x_range() {
        let mut state = GameState::new_two_player(42);
        let choices = vec![ObjectId(1), ObjectId(2)];
        state.waiting_for = WaitingFor::PayCost {
            player: PlayerId(0),
            kind: PayCostKind::TapCreatures {
                mode: TapCreaturesSelectionMode::VariableX,
                direction: crate::types::ability::TapStateChange::Tap,
            },
            choices: choices.clone(),
            count: 2,
            min_count: 0,
            resume: CostResume::Resolution,
        };

        let sizes: std::collections::BTreeSet<usize> = candidate_actions_broad(&state)
            .iter()
            .filter_map(|candidate| match &candidate.action {
                GameAction::SelectCards { cards } => Some(cards.len()),
                _ => None,
            })
            .collect();

        assert!(
            sizes.contains(&0) && sizes.contains(&1) && sizes.contains(&2),
            "CR 107.3a: X=0, X=1 and X=2 must all be offered as candidates, got sizes {sizes:?}"
        );
    }

    /// CR 107.1c + CR 107.3a: variable-count tap costs (`AnyNumber` and `VariableX`)
    /// distribute the candidate cap across legal sizes and reserve both empty and
    /// maximal selections even when the board exceeds the candidate cap.
    #[test]
    fn candidate_actions_broad_preserves_extremes_and_all_sizes_for_variable_tap_costs() {
        for mode in [
            TapCreaturesSelectionMode::AnyNumber,
            TapCreaturesSelectionMode::VariableX,
        ] {
            for board_size in [7usize, 14, SELECTION_CANDIDATE_CAP + 6] {
                let mut state = GameState::new_two_player(42);
                let choices: Vec<ObjectId> = (1..=board_size as u64).map(ObjectId).collect();
                state.waiting_for = WaitingFor::PayCost {
                    player: PlayerId(0),
                    kind: PayCostKind::TapCreatures {
                        mode,
                        direction: crate::types::ability::TapStateChange::Tap,
                    },
                    choices,
                    count: board_size,
                    min_count: 0,
                    resume: CostResume::Resolution,
                };

                let offered: Vec<Vec<ObjectId>> = candidate_actions_broad(&state)
                    .into_iter()
                    .filter_map(|candidate| match candidate.action {
                        GameAction::SelectCards { cards } => Some(cards),
                        _ => None,
                    })
                    .collect();
                assert!(
                    offered.len() <= SELECTION_CANDIDATE_CAP,
                    "{mode:?} board={board_size}: exceeded cap ({} > {})",
                    offered.len(),
                    SELECTION_CANDIDATE_CAP
                );
                let sizes: std::collections::BTreeSet<usize> =
                    offered.iter().map(Vec::len).collect();
                assert!(
                    sizes.contains(&0) && sizes.contains(&board_size),
                    "{mode:?} board={board_size}: must reserve empty and maximal selections, got {sizes:?}"
                );
                if board_size < SELECTION_CANDIDATE_CAP {
                    for expected in 0..=board_size {
                        assert!(
                            sizes.contains(&expected),
                            "{mode:?} board={board_size}: missing size {expected} in {sizes:?}"
                        );
                    }
                }
            }
        }
    }

    /// Non-regression pin: a FIXED tap-creatures requirement has
    /// `min_count == count`, so the new range arm must still collapse to the
    /// single exact-count candidate the generic arm produced before.
    #[test]
    fn candidate_actions_broad_keeps_fixed_tap_creatures_exact() {
        let mut state = GameState::new_two_player(42);
        let choices = vec![ObjectId(1), ObjectId(2), ObjectId(3)];
        state.waiting_for = WaitingFor::PayCost {
            player: PlayerId(0),
            kind: PayCostKind::TapCreatures {
                mode: TapCreaturesSelectionMode::Fixed,
                direction: crate::types::ability::TapStateChange::Tap,
            },
            choices: choices.clone(),
            count: 3,
            min_count: 3,
            resume: CostResume::Resolution,
        };

        let sizes: Vec<usize> = candidate_actions_broad(&state)
            .iter()
            .filter_map(|candidate| match &candidate.action {
                GameAction::SelectCards { cards } => Some(cards.len()),
                _ => None,
            })
            .collect();

        assert_eq!(
            sizes,
            vec![3],
            "CR 601.2h: a fixed count: 3 cost admits exactly one selection size"
        );
    }

    /// CR 701.26b + CR 601.2h: the Untap-direction fixed-count legitimation
    /// prompt enumerates the same exact-count subsets (the AI candidate mode
    /// logic is direction-neutral and reads the engine-provided bounds).
    #[test]
    fn candidate_actions_broad_keeps_fixed_untap_creatures_exact() {
        let mut state = GameState::new_two_player(42);
        let choices = vec![ObjectId(1), ObjectId(2), ObjectId(3)];
        state.waiting_for = WaitingFor::PayCost {
            player: PlayerId(0),
            kind: PayCostKind::TapCreatures {
                mode: TapCreaturesSelectionMode::Fixed,
                direction: crate::types::ability::TapStateChange::Untap,
            },
            choices: choices.clone(),
            count: 2,
            min_count: 2,
            resume: CostResume::Resolution,
        };
        let mut selections: Vec<Vec<ObjectId>> = candidate_actions_broad(&state)
            .iter()
            .filter_map(|candidate| match &candidate.action {
                GameAction::SelectCards { cards } => Some(cards.clone()),
                _ => None,
            })
            .collect();
        selections.sort();
        assert_eq!(
            selections,
            vec![
                vec![ObjectId(1), ObjectId(2)],
                vec![ObjectId(1), ObjectId(3)],
                vec![ObjectId(2), ObjectId(3)],
            ],
            "Untap fixed-count offers every exact-count subset"
        );
    }

    #[test]
    fn choose_from_zone_choice_large_pool_is_bounded() {
        let mut state = GameState::new_two_player(42);
        let cards: Vec<ObjectId> = (1..=30).map(ObjectId).collect();
        state.waiting_for = WaitingFor::ChooseFromZoneChoice {
            prior_choices: Default::default(),
            player: PlayerId(0),
            cards,
            count: 4,
            up_to: true,
            constraint: None,
            source_id: ObjectId(100),
            reciprocal_role: None,
        };

        let actions = candidate_actions_broad(&state);
        assert_eq!(actions.len(), SELECTION_CANDIDATE_CAP);
    }

    /// CR 608.2d + CR 202.3: a dig keep under a total mana value budget offers
    /// the AI only sets within the budget; without a budget the offered list
    /// is the unfiltered bounded enumeration it always was.
    #[test]
    fn budgeted_dig_choice_candidates_are_within_the_budget() {
        let selections = |state: &GameState| -> Vec<Vec<ObjectId>> {
            candidate_actions_broad(state)
                .into_iter()
                .filter_map(|candidate| match candidate.action {
                    GameAction::SelectCards { mut cards } => {
                        cards.sort();
                        Some(cards)
                    }
                    _ => None,
                })
                .collect()
        };
        let set = |mut cards: Vec<ObjectId>| {
            cards.sort();
            cards
        };

        let BudgetPile {
            mut state,
            source,
            mv1,
            mv3,
            mv2,
            mv5,
            ..
        } = BudgetPile::new();
        resolve_dig(&mut state, source, budget_dig(Some(budget_le_4())));
        let budgeted = selections(&state);
        assert!(budgeted.iter().all(|cards| {
            cards
                .iter()
                .map(|id| state.objects[id].effective_mana_value())
                .sum::<u32>()
                <= 4
        }));
        assert!(budgeted.contains(&vec![]));
        assert!(budgeted.contains(&set(vec![mv1, mv3])));
        assert!(!budgeted.contains(&vec![mv5]));
        assert!(!budgeted.contains(&set(vec![mv3, mv2])));

        let BudgetPile {
            mut state,
            source,
            mv5,
            ..
        } = BudgetPile::new();
        resolve_dig(&mut state, source, budget_dig(None));
        assert!(selections(&state).contains(&vec![mv5]));
        let WaitingFor::DigChoice {
            selectable_cards, ..
        } = &state.waiting_for
        else {
            panic!("expected the unbudgeted DigChoice");
        };
        let actions = |candidates: Vec<CandidateAction>| {
            candidates
                .into_iter()
                .map(|candidate| candidate.action)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            actions(candidate_actions_broad(&state)),
            actions(bounded_select_card_candidates(P0, selectable_cards, 0..=5)),
            "an unbudgeted keep offers the unfiltered bounded enumeration"
        );
    }

    /// A keep of any number of the looked-at cards with total mana value 4 or
    /// less, looking at the whole library: one artifact card per entry of
    /// `mana_values`, top first. Returns the state at the `DigChoice` and the
    /// cards in library order.
    fn budgeted_keep_prompt(mana_values: &[u32]) -> (GameState, Vec<ObjectId>) {
        let (mut state, source) = main_phase_state();
        let cards: Vec<_> = mana_values
            .iter()
            .map(|&mana_value| {
                library_card(
                    &mut state,
                    ManaCost::generic(mana_value),
                    CoreType::Artifact,
                )
            })
            .collect();
        let mut dig = budget_dig(Some(budget_le_4()));
        let Effect::Dig { count, .. } = &mut dig else {
            panic!("budget_dig builds a Dig");
        };
        *count = QuantityExpr::Fixed {
            value: i32::try_from(cards.len()).expect("a small library"),
        };
        resolve_dig(&mut state, source, dig);
        (state, cards)
    }

    /// The `SelectCards` candidates offered at `state`, each sorted.
    fn offered_selections(state: &GameState) -> Vec<Vec<ObjectId>> {
        candidate_actions_broad(state)
            .into_iter()
            .filter_map(|candidate| {
                if let GameAction::SelectCards { mut cards } = candidate.action {
                    cards.sort();
                    Some(cards)
                } else {
                    None
                }
            })
            .collect()
    }

    /// CR 608.2d: every keep size that has a legal set is offered one, however
    /// many smaller legal sets there are. Seven mana value 0 cards fit the
    /// budget together, and their 64 subsets of three or fewer cards would
    /// fill the cap on their own.
    #[test]
    fn budgeted_dig_choice_offers_every_legal_keep_size() {
        let (state, cards) = budgeted_keep_prompt(&[0; 7]);
        let offered = offered_selections(&state);
        assert_eq!(offered.len(), SELECTION_CANDIDATE_CAP);
        for size in 0..=cards.len() {
            assert!(
                offered.iter().any(|selection| selection.len() == size),
                "a keep of {size} cards is offered"
            );
        }
        assert!(offered.contains(&vec![]), "keeping nothing is offered");
        assert!(offered.contains(&cards), "keeping all seven is offered");
    }

    /// CR 608.2d: the candidate cap counts legal sets only. Six mana value 5
    /// cards on top are each over the budget, so the combinations enumerated
    /// first are refused; the cap still fills with all 64 subsets of the six
    /// mana value 0 cards beneath them, including the six-card keep, which is
    /// the last six-card combination of the pool.
    #[test]
    fn budgeted_dig_choice_cap_counts_only_legal_sets() {
        let (state, cards) = budgeted_keep_prompt(&[5, 5, 5, 5, 5, 5, 0, 0, 0, 0, 0, 0]);
        let free = &cards[6..];
        let offered = offered_selections(&state);
        assert_eq!(offered.len(), SELECTION_CANDIDATE_CAP);
        assert!(
            offered
                .iter()
                .all(|selection| selection.iter().all(|id| free.contains(id))),
            "no set holding an over-budget card is offered"
        );
        assert!(offered.contains(&vec![]), "keeping nothing is offered");
        assert!(
            offered.contains(&free[..2].to_vec()),
            "a free pair is offered"
        );
        assert!(
            offered.contains(&free.to_vec()),
            "all six free cards are offered"
        );
    }

    #[test]
    fn exact_selection_count_above_pool_cap_keeps_progress_candidate() {
        let mut state = GameState::new_two_player(42);
        let conniver_id = ObjectId(100);
        state.objects.insert(
            conniver_id,
            crate::game::game_object::GameObject::new(
                conniver_id,
                crate::types::identifiers::CardId(100),
                PlayerId(0),
                "Conniver".to_string(),
                Zone::Battlefield,
            ),
        );
        state.battlefield.push_back(conniver_id);
        let cards: Vec<ObjectId> = (1..=20).map(ObjectId).collect();
        state.waiting_for = WaitingFor::ConniveDiscard {
            player: PlayerId(0),
            conniver: state
                .capture_connive_subject(conniver_id)
                .expect("fixture conniver exists"),
            source_id: ObjectId(100),
            cards,
            count: SELECTION_POOL_CAP + 1,
        };

        let actions = candidate_actions_broad(&state);
        assert_eq!(actions.len(), 1);
        assert!(matches!(
            actions[0].action,
            GameAction::SelectCards { ref cards } if cards.len() == SELECTION_POOL_CAP + 1
        ));
    }

    #[test]
    fn sideboard_context_submits_current_lists() {
        let mut state = GameState::new_two_player(42);
        state.deck_pools = vec![crate::types::game_state::PlayerDeckPool {
            player: PlayerId(0),
            ..Default::default()
        }];
        state.waiting_for = WaitingFor::BetweenGamesSideboard {
            player: PlayerId(0),
            game_number: 2,
            score: Default::default(),
            min_main_deck_size: 0,
            max_sideboard_size: None,
        };

        let actions = candidate_actions(&state);
        assert_eq!(actions.len(), 1);
        assert!(matches!(
            actions[0].action,
            GameAction::SubmitSideboard {
                ref main,
                ref sideboard,
            } if main.is_empty() && sideboard.is_empty()
        ));
    }

    #[test]
    fn priority_actions_include_spell_castable_via_gloomlake_verge_blue_mana() {
        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let verge = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Gloomlake Verge".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&verge).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Mana {
                        produced: ManaProduction::Fixed {
                            colors: vec![ManaColor::Blue],
                            contribution: ManaContribution::Base,
                        },
                        restrictions: vec![],
                        grants: vec![],
                        expiry: None,
                        target: None,
                    },
                )
                .cost(AbilityCost::Tap),
            );
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Mana {
                        produced: ManaProduction::Fixed {
                            colors: vec![ManaColor::Black],
                            contribution: ManaContribution::Base,
                        },
                        restrictions: vec![],
                        grants: vec![],
                        expiry: None,
                        target: None,
                    },
                )
                .cost(AbilityCost::Tap)
                .sub_ability(AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Unimplemented {
                        name: "activate_only_if_controls_land_subtype_any".to_string(),
                        description: Some("Island|Swamp".to_string()),
                    },
                )),
            );
        }

        create_object(
            &mut state,
            CardId(101),
            PlayerId(0),
            "Spyglass Siren".to_string(),
            Zone::Hand,
        );
        {
            let siren = state.players[0].hand[0];
            let obj = state.objects.get_mut(&siren).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.mana_cost = crate::types::mana::ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 0,
            };
        }

        let actions = candidate_actions(&state);
        assert!(actions.iter().any(|candidate| {
            matches!(
                candidate.action,
                GameAction::CastSpell {
                    card_id: CardId(101),
                    ..
                }
            )
        }));
    }

    #[test]
    fn priority_actions_include_spell_castable_via_multiversal_passage_chosen_swamp() {
        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let passage = create_object(
            &mut state,
            CardId(200),
            PlayerId(0),
            "Multiversal Passage".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&passage).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.chosen_attributes
                .push(ChosenAttribute::BasicLandType(BasicLandType::Swamp));
            obj.static_definitions.push(
                StaticDefinition::continuous()
                    .affected(TargetFilter::SelfRef)
                    .modifications(vec![ContinuousModification::AddChosenSubtype {
                        kind: ChosenSubtypeKind::BasicLandType,
                    }]),
            );
        }

        let forest = create_object(
            &mut state,
            CardId(201),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&forest).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push("Forest".to_string());
        }

        create_object(
            &mut state,
            CardId(202),
            PlayerId(0),
            "Deep-Cavern Bat".to_string(),
            Zone::Hand,
        );
        {
            let bat = state.players[0].hand[0];
            let obj = state.objects.get_mut(&bat).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.mana_cost = crate::types::mana::ManaCost::Cost {
                shards: vec![ManaCostShard::Black],
                generic: 1,
            };
        }

        state.layers_dirty.mark_full();

        let actions = candidate_actions(&state);
        assert!(actions.iter().any(|candidate| {
            matches!(
                candidate.action,
                GameAction::CastSpell {
                    card_id: CardId(202),
                    ..
                }
            )
        }));
    }

    #[test]
    fn priority_actions_exclude_activated_ability_with_unmet_restriction() {
        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let source = create_object(
            &mut state,
            CardId(300),
            PlayerId(0),
            "Relic".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&source).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::Controller,
                    },
                )
                .activation_restrictions(vec![ActivationRestriction::OnlyOnceEachTurn]),
            );
        }
        // CR 602.5c: the used-budget entry is keyed by the resolved
        // acquisition, not the index.
        let usage = crate::game::restrictions::ability_usage_key(&state, source, 0)
            .expect("the printed ability resolves");
        state.activated_abilities_this_turn.insert(usage, 1);

        let actions = candidate_actions(&state);
        assert!(!actions.iter().any(|candidate| {
            matches!(
                candidate.action,
                GameAction::ActivateAbility {
                    source_id,
                    ability_index: 0, ..
                } if source_id == source
            )
        }));
    }

    #[test]
    fn mana_payment_actions_exclude_lands_without_activatable_mana() {
        let mut state = GameState::new_two_player(42);
        state.waiting_for = WaitingFor::ManaPayment {
            player: PlayerId(0),
            convoke_mode: None,
        };

        let blank_land = create_object(
            &mut state,
            CardId(301),
            PlayerId(0),
            "Blank Land".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&blank_land).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
        }

        let island = create_object(
            &mut state,
            CardId(302),
            PlayerId(0),
            "Island".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&island).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push("Island".to_string());
        }

        let actions = candidate_actions(&state);
        assert!(actions.iter().any(|candidate| {
            matches!(
                &candidate.action,
                GameAction::TapLandForMana { selection, .. }
                    if selection.source.object_id == island
            )
        }));
        assert!(!actions.iter().any(|candidate| {
            matches!(
                &candidate.action,
                GameAction::TapLandForMana { selection, .. }
                    if selection.source.object_id == blank_land
            )
        }));
    }

    #[test]
    fn ai_does_not_pin_pool_mana_during_mana_payment() {
        // CR 118.3a: pinning a pool unit is a human-only manual-payment affordance.
        // The AI candidate generator must never emit SpendPoolMana/UnspendPoolMana
        // (they are excluded by the `!is_mana_ability` flat-list filter / by
        // `mana_payment_actions` not generating them).
        let mut state = GameState::new_two_player(42);
        state.waiting_for = WaitingFor::ManaPayment {
            player: PlayerId(0),
            convoke_mode: None,
        };
        let spell = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Some Spell".to_string(),
            Zone::Stack,
        );
        state.pending_cast = Some(Box::new(crate::types::game_state::PendingCast::new(
            spell,
            CardId(500),
            crate::types::ability::ResolvedAbility::new(
                Effect::Unimplemented {
                    name: "test".to_string(),
                    description: None,
                },
                Vec::new(),
                spell,
                PlayerId(0),
            ),
            ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 1,
            },
        )));
        // Floated mana that a pin could target — must still not surface a pin action.
        let _ = state.add_mana_to_pool(
            PlayerId(0),
            crate::types::mana::ManaUnit::new(ManaType::Red, ObjectId(0), false, Vec::new()),
        );

        let actions = candidate_actions(&state);
        assert!(
            !actions.iter().any(|c| matches!(
                c.action,
                GameAction::SpendPoolMana { .. } | GameAction::UnspendPoolMana { .. }
            )),
            "AI candidate generation must never offer pool-mana pinning"
        );
    }

    #[test]
    fn convoke_offers_only_cost_relevant_colored_taps() {
        // CR 702.51a: a Convoke tap reduces the cost by {1} (Colorless marker) or by one
        // mana of the creature's color (a colored marker that pays ONLY a matching colored
        // pip). For a {4}{W} cost, a green creature can only help via the generic {1} — a
        // green colored tap pays nothing and wastes the creature. The generator must offer
        // the Colorless tap for every eligible creature, suppress the green colored tap, and
        // still offer the white creature's white tap (the cost contains a {W} pip).
        let mut state = GameState::new_two_player(42);

        // Lock in a {4}{W} pending cast — the convoke spell being paid.
        let spell = create_object(
            &mut state,
            CardId(400),
            PlayerId(0),
            "Venerated Loxodon".to_string(),
            Zone::Stack,
        );
        state.pending_cast = Some(Box::new(crate::types::game_state::PendingCast::new(
            spell,
            CardId(400),
            crate::types::ability::ResolvedAbility::new(
                Effect::Unimplemented {
                    name: "test".to_string(),
                    description: None,
                },
                Vec::new(),
                spell,
                PlayerId(0),
            ),
            ManaCost::Cost {
                shards: vec![ManaCostShard::White],
                generic: 4,
            },
        )));

        // Mono-green creature: its color is absent from the cost.
        let green = create_object(
            &mut state,
            CardId(401),
            PlayerId(0),
            "Llanowar Elves".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&green).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.color = vec![ManaColor::Green];
        }
        // Mono-white creature: its color is present in the cost.
        let white = create_object(
            &mut state,
            CardId(402),
            PlayerId(0),
            "Soldier".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&white).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.color = vec![ManaColor::White];
        }

        let actions = mana_payment_actions(&state, PlayerId(0), Some(ConvokeMode::Convoke));
        let has = |object_id, mana_type| {
            actions.iter().any(|candidate| {
                matches!(
                    candidate.action,
                    GameAction::TapForConvoke { object_id: o, mana_type: m }
                        if o == object_id && m == mana_type
                )
            })
        };

        // Generic tap: always available for any convoke-eligible creature.
        assert!(
            has(green, ManaType::Colorless),
            "green creature must offer the generic convoke tap"
        );
        assert!(
            has(white, ManaType::Colorless),
            "white creature must offer the generic convoke tap"
        );
        // Green is absent from {4}{W} → no green colored tap (the wasted-tap bug).
        assert!(
            !has(green, ManaType::Green),
            "green convoke must NOT be offered for a cost with no green pip"
        );
        // White is present in {4}{W} → the white creature's colored tap is offered.
        assert!(
            has(white, ManaType::White),
            "white convoke must be offered when the cost contains a white pip"
        );
    }

    #[test]
    fn mana_payment_actions_include_no_tap_sacrifice_mana_abilities() {
        let mut state = GameState::new_two_player(42);
        state.waiting_for = WaitingFor::ManaPayment {
            player: PlayerId(0),
            convoke_mode: None,
        };

        let altar = create_object(
            &mut state,
            CardId(303),
            PlayerId(0),
            "Phyrexian Altar".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&altar).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.tapped = true;
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Mana {
                        produced: ManaProduction::AnyOneColor {
                            count: QuantityExpr::Fixed { value: 1 },
                            color_options: vec![
                                ManaColor::White,
                                ManaColor::Blue,
                                ManaColor::Black,
                                ManaColor::Red,
                                ManaColor::Green,
                            ],
                            contribution: ManaContribution::Base,
                        },
                        restrictions: vec![],
                        grants: vec![],
                        expiry: None,
                        target: None,
                    },
                )
                .cost(AbilityCost::Sacrifice(SacrificeCost::count(
                    TargetFilter::Typed(
                        crate::types::ability::TypedFilter::creature()
                            .controller(crate::types::ability::ControllerRef::You),
                    ),
                    1,
                ))),
            );
        }

        let creature = create_object(
            &mut state,
            CardId(304),
            PlayerId(0),
            "Sacrifice Creature".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&creature)
            .unwrap()
            .card_types
            .core_types
            .push(CoreType::Creature);

        let actions = candidate_actions(&state);

        assert!(actions.iter().any(|candidate| {
            matches!(
                candidate.action,
                GameAction::ActivateAbility {
                    source_id,
                    ability_index: 0, ..
                } if source_id == altar
            )
        }));
    }

    // Issue #562: During WaitingFor::ManaPayment, the filtered legal-actions
    // surface (legal_actions / legal_actions_full) must expose sacrifice-cost
    // mana ability activations — not just `candidate_actions`. The
    // pre-existing test above (`mana_payment_actions_include_no_tap_sacrifice_mana_abilities`)
    // proves the candidate enumerator emits the action; this test proves the
    // SimulationFilter clone-through path keeps it in the public surface.
    //
    // CR 117.1d + CR 605.3a: A player may activate a mana ability during cost
    // payment. KCI / Phyrexian Altar / Ashnod's Altar must remain activatable
    // while the engine is in ManaPayment.
    #[test]
    fn legal_actions_include_sacrifice_mana_activation_during_mana_payment() {
        use crate::types::ability::{TypeFilter, TypedFilter};

        let mut state = GameState::new_two_player(42);
        state.waiting_for = WaitingFor::ManaPayment {
            player: PlayerId(0),
            convoke_mode: None,
        };

        // KCI-shape: bare `Sacrifice { target: Typed(Artifact) }` cost, no Tap.
        let kci = create_object(
            &mut state,
            CardId(701),
            PlayerId(0),
            "Krark-Clan Ironworks".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&kci).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            Arc::make_mut(&mut obj.abilities).push(
                AbilityDefinition::new(
                    AbilityKind::Activated,
                    Effect::Mana {
                        produced: ManaProduction::Colorless {
                            count: QuantityExpr::Fixed { value: 2 },
                        },
                        restrictions: vec![],
                        grants: vec![],
                        expiry: None,
                        target: None,
                    },
                )
                .cost(AbilityCost::Sacrifice(SacrificeCost::count(
                    TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact)),
                    1,
                ))),
            );
        }

        // Two sacrificable artifacts on the battlefield.
        for (cid, name) in [
            (CardId(702), "Myr Retriever"),
            (CardId(703), "Scrap Trawler"),
        ] {
            let sac_target = create_object(
                &mut state,
                cid,
                PlayerId(0),
                name.to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&sac_target).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            obj.card_types.core_types.push(CoreType::Creature);
        }

        // candidate_actions must include the activation (already covered by
        // the sibling test, but assert here so the regression scope is clear).
        let candidates = candidate_actions(&state);
        assert!(
            candidates.iter().any(|c| matches!(
                c.action,
                GameAction::ActivateAbility { source_id, ability_index: 0, .. } if source_id == kci
            )),
            "candidate_actions must include KCI activation during ManaPayment",
        );

        // legal_actions (the filtered surface the frontend dispatches against)
        // must also include the activation.
        let actions = crate::ai_support::legal_actions(&state);
        assert!(
            actions.iter().any(|a| matches!(
                a,
                GameAction::ActivateAbility { source_id, ability_index: 0, .. } if *source_id == kci
            )),
            "legal_actions must expose KCI activation during ManaPayment (#562)",
        );

        // legal_actions_full's grouped map must place the activation under KCI.
        let (_, _, grouped) = crate::ai_support::legal_actions_full(&state);
        let kci_actions = grouped
            .get(&kci)
            .expect("KCI must appear in grouped legal_actions_full");
        assert!(
            kci_actions.iter().any(|a| matches!(
                a,
                GameAction::ActivateAbility { source_id, ability_index: 0, .. } if *source_id == kci
            )),
            "grouped legal_actions_full[KCI] must include the KCI activation (#562)",
        );
    }

    #[test]
    fn priority_actions_do_not_offer_lands_as_cast_spells() {
        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        create_object(
            &mut state,
            CardId(400),
            PlayerId(0),
            "Plains".to_string(),
            Zone::Hand,
        );
        let land = state.players[0].hand[0];
        {
            let obj = state.objects.get_mut(&land).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push("Plains".to_string());
        }

        let actions = candidate_actions(&state);
        assert!(!actions.iter().any(|candidate| {
            matches!(
                candidate.action,
                GameAction::CastSpell {
                    card_id: CardId(400),
                    ..
                }
            )
        }));
    }

    #[test]
    fn ai_land_front_adventure_generates_only_spell_face_choice() {
        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        state.phase = Phase::PreCombatMain;
        state.active_player = player;
        state.priority_player = player;
        let object_id = create_object(
            &mut state,
            CardId(70),
            player,
            "Land Adventure".to_string(),
            Zone::Hand,
        );
        {
            let obj = state.objects.get_mut(&object_id).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.mana_cost = ManaCost::NoCost;

            let mut adventure = prepare_back_face_with_cost(ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::Red],
            });
            adventure.card_types.subtypes.push("Adventure".to_string());
            adventure.layout_kind = Some(LayoutKind::Adventure);
            obj.back_face = Some(adventure);
        }
        give_player_mana(&mut state, 0, ManaType::Red);
        state.waiting_for = WaitingFor::CastOffer {
            player,
            kind: CastOfferKind::Adventure {
                object_id,
                card_id: CardId(70),
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            },
        };

        let actions = candidate_actions(&state);
        assert_eq!(
            actions.len(),
            1,
            "a land-front Adventure must offer only its castable spell face"
        );
        assert!(actions.iter().any(|a| matches!(
            a.action,
            GameAction::ChooseAdventureFace { creature: false }
        )));
    }

    /// CR 608.2c + CR 701.23: SearchChoice candidate enumeration must drop
    /// combinations that violate distinct-name search constraints.
    /// The engine pool cap is also constraint-aware: under distinct names the
    /// duplicate-named entry is collapsed to its canonical id before
    /// combinations are generated (a duplicate cannot legally appear in any
    /// chosen set with its twin), so a 5-card pool with one duplicate
    /// collapses to 4 unique-name ids. Because a stated-quality constraint
    /// permits partial finds (CR 701.23b/d — a player may find fewer than the
    /// stated number, including none), the enumeration covers every size
    /// 0..=count, i.e. C(4,0)+C(4,1)+C(4,2) = 1+4+6 = 11 combinations — each of
    /// which is still name-unique.
    #[test]
    fn search_choice_candidates_filter_distinct_names() {
        use crate::types::ability::{
            SearchSelectionConstraint, SharedQuality, SharedQualityRelation,
        };
        use crate::types::identifiers::ObjectId;

        let mut state = GameState::new_two_player(42);
        // Four uniquely-named cards plus one duplicate of the first name.
        let names = ["Alpha", "Beta", "Gamma", "Delta", "Alpha"];
        let mut ids: Vec<ObjectId> = Vec::new();
        for (i, name) in names.iter().enumerate() {
            let id = create_object(
                &mut state,
                CardId(100 + i as u64),
                PlayerId(0),
                (*name).to_string(),
                Zone::Library,
            );
            ids.push(id);
        }

        // Baseline: no constraint, pool ≤ cap → all C(5,2) = 10 combinations.
        state.waiting_for = WaitingFor::SearchChoice {
            player: PlayerId(0),
            library_owner: None,
            cards: ids.clone(),
            count: 2,
            reveal: false,
            up_to: false,
            allows_partial_find: false,
            constraint: SearchSelectionConstraint::None,
            ordering_hint: Default::default(),
            split: None,
        };
        let baseline = candidate_actions_broad(&state);
        assert_eq!(
            baseline.len(),
            10,
            "C(5,2) baseline must be 10 combinations when no constraint applies"
        );

        // With distinct names the engine pool cap collapses the duplicate
        // Alpha to a single canonical id (5 → 4 ids). The constraint permits
        // partial finds (CR 701.23b/d), so the enumeration covers sizes
        // 0..=count = C(4,0)+C(4,1)+C(4,2) = 1+4+6 = 11 combos — every one of
        // which is name-unique (no combo contains two cards sharing a name).
        state.waiting_for = WaitingFor::SearchChoice {
            player: PlayerId(0),
            library_owner: None,
            cards: ids,
            count: 2,
            reveal: false,
            up_to: false,
            allows_partial_find: false,
            constraint: SearchSelectionConstraint::SharesQualities {
                qualities: vec![SharedQuality::Name],
                relation: SharedQualityRelation::DoesNotShare,
            },
            ordering_hint: Default::default(),
            split: None,
        };
        let filtered = candidate_actions_broad(&state);
        assert_eq!(
            filtered.len(),
            11,
            "distinct names collapse duplicate-named ids (5→4) before enumeration; \
             partial finds permitted (CR 701.23b/d) so sizes 0..=2 → 1+4+6 = 11"
        );
        for action in &filtered {
            let GameAction::SelectCards { cards } = &action.action else {
                panic!("expected SelectCards");
            };
            let names: std::collections::HashSet<_> = cards
                .iter()
                .map(|id| state.objects.get(id).unwrap().name.clone())
                .collect();
            assert_eq!(
                names.len(),
                cards.len(),
                "every emitted candidate must be name-unique"
            );
        }
    }

    /// CR 608.2c + CR 701.23: Engine pool cap must keep combinatorial
    /// enumeration tractable when the AI faces a Gifts-Ungiven-style search
    /// against a large library. With 80 ids spanning 8 distinct names and
    /// `count = 4 / up_to = true`, the constraint-aware cap collapses the
    /// pool to 8 unique-name ids before `combinations()` runs, so the
    /// candidate set fits inside a few hundred entries (Σ C(8, k) for k =
    /// 0..=4 = 163) instead of ~1.6M raw combos. This is the regression that
    /// previously stalled `validate_candidates` for hours.
    #[test]
    fn search_choice_distinct_names_caps_large_pool_to_unique_names() {
        use crate::types::ability::{
            SearchSelectionConstraint, SharedQuality, SharedQualityRelation,
        };
        use crate::types::identifiers::ObjectId;

        let mut state = GameState::new_two_player(42);
        let mut ids: Vec<ObjectId> = Vec::with_capacity(80);
        for i in 0..80 {
            let name = format!("Card-{}", i % 8);
            let id = create_object(
                &mut state,
                CardId(1_000 + i as u64),
                PlayerId(0),
                name,
                Zone::Library,
            );
            ids.push(id);
        }
        state.waiting_for = WaitingFor::SearchChoice {
            player: PlayerId(0),
            library_owner: None,
            cards: ids,
            count: 4,
            reveal: false,
            up_to: true,
            allows_partial_find: false,
            constraint: SearchSelectionConstraint::SharesQualities {
                qualities: vec![SharedQuality::Name],
                relation: SharedQualityRelation::DoesNotShare,
            },
            ordering_hint: Default::default(),
            split: None,
        };
        let actions = candidate_actions_broad(&state);
        // Σ_{k=0..=4} C(8, k) = 1 + 8 + 28 + 56 + 70 = 163.
        assert_eq!(
            actions.len(),
            163,
            "cap must collapse 80 ids → 8 unique names → 163 candidates"
        );
    }

    /// CR 608.2d + CR 701.23a + CR 205.3i: Myriad Landscape's "up to two basic
    /// land cards that share a land type". The AI candidate filter must never
    /// propose a mixed-land-type pair, must still propose the legal pair, and
    /// the distinct-name pool collapse must not fire under `Shares` (same-named
    /// cards are legal partners).
    #[test]
    fn search_choice_candidates_respect_shared_land_type() {
        use crate::types::ability::{
            SearchSelectionConstraint, SharedQuality, SharedQualityRelation,
        };
        use crate::types::identifiers::ObjectId;

        let mut state = GameState::new_two_player(42);
        let mut add_land = |card_id: u64, name: &str, subtype: &str| -> ObjectId {
            let id = create_object(
                &mut state,
                CardId(card_id),
                PlayerId(0),
                name.to_string(),
                Zone::Library,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.card_types.subtypes.push(subtype.to_string());
            id
        };
        let forest_a = add_land(300, "Forest", "Forest");
        let forest_b = add_land(301, "Forest", "Forest");
        let island = add_land(302, "Island", "Island");

        let search_choice = |constraint: SearchSelectionConstraint| WaitingFor::SearchChoice {
            player: PlayerId(0),
            library_owner: None,
            cards: vec![forest_a, forest_b, island],
            count: 2,
            reveal: false,
            up_to: true,
            allows_partial_find: true,
            constraint,
            ordering_hint: Default::default(),
            split: None,
        };
        let selected = |state: &GameState| -> Vec<Vec<ObjectId>> {
            candidate_actions_broad(state)
                .into_iter()
                .map(|action| match action.action {
                    GameAction::SelectCards { cards } => cards,
                    other => panic!("expected SelectCards, got {other:?}"),
                })
                .collect()
        };

        state.waiting_for = search_choice(SearchSelectionConstraint::SharesQualities {
            qualities: vec![SharedQuality::LandType],
            relation: SharedQualityRelation::Shares,
        });
        let pairs: Vec<Vec<ObjectId>> = selected(&state)
            .into_iter()
            .filter(|cards| cards.len() == 2)
            .collect();
        assert!(
            pairs.contains(&vec![forest_a, forest_b]),
            "reach guard: the legal Forest pair must be proposed, got {pairs:?}"
        );
        assert!(
            pairs.iter().all(|pair| !pair.contains(&island)),
            "no candidate may mix Forest and Island, got {pairs:?}"
        );

        // Hostile: `Shares` over names keeps both same-named ids (the
        // distinct-name collapse must not fire), so the Forest pair survives.
        state.waiting_for = search_choice(SearchSelectionConstraint::SharesQualities {
            qualities: vec![SharedQuality::Name],
            relation: SharedQualityRelation::Shares,
        });
        assert!(
            selected(&state)
                .iter()
                .any(|cards| cards == &vec![forest_a, forest_b]),
            "Shares+Name must not collapse same-named cards out of the pool"
        );
    }

    /// CR 701.23a: A search that selects at most one card is NOT combinatorial
    /// — `C(n,0) + C(n,1) = n + 1` is linear — so the engine issues the whole
    /// pool rather than a prefix of it.
    ///
    /// This list is the domain `AiDecisionContract` gates submissions against,
    /// while the AI's tutor scorer ranks every id in `cards`. Truncating it to
    /// an arbitrary 12-card prefix made the AI's own argmax unsubmittable, so
    /// `choose_action` returned `None` — which the AI controller cannot
    /// distinguish from "no decision owed" and halts on (Praetor's Grasp
    /// against an 88-card library). The pools below are deliberately wider
    /// than the combinatorial cap, so restoring an unconditional cap turns
    /// both assertions red.
    #[test]
    fn search_choice_single_card_search_issues_the_whole_pool() {
        use crate::types::ability::SearchSelectionConstraint;
        use crate::types::identifiers::ObjectId;

        const POOL: usize = 40;
        let mut state = GameState::new_two_player(42);
        let ids: Vec<ObjectId> = (0..POOL)
            .map(|i| {
                create_object(
                    &mut state,
                    CardId(2_000 + i as u64),
                    PlayerId(0),
                    format!("Card-{i}"),
                    Zone::Library,
                )
            })
            .collect();

        let mut search = |up_to: bool| {
            state.waiting_for = WaitingFor::SearchChoice {
                player: PlayerId(0),
                library_owner: None,
                cards: ids.clone(),
                count: 1,
                reveal: false,
                up_to,
                allows_partial_find: false,
                constraint: SearchSelectionConstraint::None,
                ordering_hint: Default::default(),
                split: None,
            };
            candidate_actions_broad(&state).len()
        };

        // Exact-count: C(40,1) = 40, one candidate per card in the library.
        assert_eq!(
            search(false),
            POOL,
            "an exact one-card search must issue every card, not a prefix"
        );
        // CR 701.23d: "up to one" additionally admits the fail-to-find pick,
        // C(40,0) + C(40,1) = 41. Pairs with the row above so a cap that
        // happened to preserve the empty selection still fails.
        assert_eq!(
            search(true),
            POOL + 1,
            "an up-to-one search must issue every card plus the empty pick"
        );
    }

    /// Builds a 20-card exact-one search. Shared by the two structural-filter
    /// rows so they agree on the prompt they are reasoning about.
    fn single_card_search_state() -> (GameState, Vec<crate::types::identifiers::ObjectId>) {
        use crate::types::ability::SearchSelectionConstraint;

        let mut state = GameState::new_two_player(42);
        let ids: Vec<_> = (0..20)
            .map(|i| {
                create_object(
                    &mut state,
                    CardId(3_000 + i as u64),
                    PlayerId(0),
                    format!("Card-{i}"),
                    Zone::Library,
                )
            })
            .collect();
        state.waiting_for = WaitingFor::SearchChoice {
            player: PlayerId(0),
            library_owner: None,
            cards: ids.clone(),
            count: 1,
            reveal: false,
            up_to: false,
            allows_partial_find: false,
            constraint: SearchSelectionConstraint::None,
            ordering_hint: Default::default(),
            split: None,
        };
        (state, ids)
    }

    /// CR 701.23a + CR 608.2c: `SimulationFilter` skips its clone-and-apply probe
    /// for search selections, so the structural test replacing it must accept
    /// everything the enumerator issues. A gap would silently drop legal
    /// candidates back onto the slow path this exists to avoid.
    #[test]
    fn every_issued_search_selection_is_structurally_valid() {
        let (state, ids) = single_card_search_state();

        let issued = candidate_actions_broad(&state);
        assert_eq!(
            issued.len(),
            ids.len(),
            "premise: an exact-one search issues one candidate per card"
        );
        for candidate in &issued {
            assert!(
                crate::ai_support::structurally_valid_search_selection(&state, &candidate.action),
                "the enumerator issued {:?}, which the structural filter refuses",
                candidate.action
            );
        }
    }

    /// The dangerous direction. A structural test that drifts toward `true`
    /// admits a selection the submission guard rejects — a contract-passing,
    /// engine-rejected pick, which is a worse failure than the ~217 ms of
    /// clone-and-apply it saves. Each row here is one condition
    /// `engine_resolution_choices.rs`'s `SearchChoice` arm enforces.
    #[test]
    fn structural_search_selection_refuses_what_the_submission_guard_refuses() {
        use crate::types::ability::{
            Effect, QuantityExpr, ResolvedAbility, SearchSelectionConstraint, TargetFilter,
        };
        use crate::types::game_state::{PendingScopedLibrarySearch, ScopedLibrarySearchPhase};

        let (mut state, ids) = single_card_search_state();
        let legal = GameAction::SelectCards {
            cards: vec![ids[0]],
        };
        assert!(
            crate::ai_support::structurally_valid_search_selection(&state, &legal),
            "premise: this pick is structurally legal, so every refusal below is \
             attributable to the condition that row changes"
        );

        // Cardinality: an exact-count search admits neither fewer nor more.
        for wrong in [vec![], vec![ids[0], ids[1]]] {
            assert!(
                !crate::ai_support::structurally_valid_search_selection(
                    &state,
                    &GameAction::SelectCards {
                        cards: wrong.clone()
                    }
                ),
                "exact-count search must refuse a {}-card pick",
                wrong.len()
            );
        }

        // Membership: an id that was never in the searched pool.
        let outsider = create_object(
            &mut state,
            CardId(3_900),
            PlayerId(0),
            "Outsider".to_string(),
            Zone::Library,
        );
        assert!(
            !crate::ai_support::structurally_valid_search_selection(
                &state,
                &GameAction::SelectCards {
                    cards: vec![outsider]
                }
            ),
            "a card outside the searched pool must be refused"
        );

        // Distinctness: the same card twice passes a membership-only check.
        state.waiting_for = WaitingFor::SearchChoice {
            player: PlayerId(0),
            library_owner: None,
            cards: ids.clone(),
            count: 2,
            reveal: false,
            up_to: false,
            allows_partial_find: false,
            constraint: SearchSelectionConstraint::None,
            ordering_hint: Default::default(),
            split: None,
        };
        assert!(
            !crate::ai_support::structurally_valid_search_selection(
                &state,
                &GameAction::SelectCards {
                    cards: vec![ids[0], ids[0]]
                }
            ),
            "the same card selected twice must be refused"
        );

        // Scoped searches add a prepared exact-candidate set plus a liveness
        // check that this structural test does not model, so it must defer to
        // the simulation. Same `legal` action as the premise above — only the
        // scoped flag differs, so a green here cannot come from anything else.
        let (mut scoped, ids) = single_card_search_state();
        scoped.pending_scoped_library_search = Some(PendingScopedLibrarySearch {
            completion: Default::default(),
            ability: Box::new(ResolvedAbility::new(
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
                Vec::new(),
                ids[0],
                PlayerId(0),
            )),
            phase: ScopedLibrarySearchPhase::CollectAcceptance {
                remaining_players: Vec::new(),
                accepted_players: Vec::new(),
                acceptance_authorities: Vec::new(),
                current_player: None,
            },
            after_scope: None,
        });
        assert!(
            !crate::ai_support::structurally_valid_search_selection(&scoped, &legal),
            "a scoped search must defer to the simulation"
        );
    }

    /// CR 702.61a: While a spell with split second is on the stack, players
    /// can't cast spells or activate non-mana abilities. Only PassPriority
    /// should be offered.
    #[test]
    fn priority_actions_suppressed_by_split_second_on_stack() {
        use crate::types::game_state::{CastingVariant, StackEntry, StackEntryKind};
        use crate::types::keywords::Keyword;

        let mut state = GameState::new_two_player(42);
        let p0 = PlayerId(0);
        state.phase = Phase::PreCombatMain;
        state.active_player = p0;

        // Put a spell with split second on the stack.
        let ss_id = create_object(
            &mut state,
            CardId(3),
            PlayerId(1),
            "Krosan Grip".to_string(),
            Zone::Stack,
        );
        if let Some(obj) = state.objects.get_mut(&ss_id) {
            obj.keywords.push(Keyword::SplitSecond);
        }
        state.stack.push_back(StackEntry {
            id: ss_id,
            source_id: ss_id,
            controller: PlayerId(1),
            kind: StackEntryKind::Spell {
                card_id: CardId(3),
                ability: None,
                casting_variant: CastingVariant::Normal,
                actual_mana_spent: 3,
            },
        });

        state.waiting_for = WaitingFor::Priority { player: p0 };
        state.priority_player = p0;

        let actions = candidate_actions(&state);
        assert_eq!(
            actions.len(),
            1,
            "only PassPriority should be offered while split second is on the stack"
        );
        assert!(matches!(actions[0].action, GameAction::PassPriority));
    }

    /// CR 702.188a: Web-slinging is an alternative casting cost, not a
    /// Ninjutsu-family activated ability. Legal-action generation must expose
    /// it as a cast action sourced from the hand object.
    #[test]
    fn web_slinging_candidates_are_cast_actions_grouped_under_hand_object() {
        use crate::types::card_type::CoreType;
        use crate::types::keywords::Keyword;

        let mut state = GameState::new_two_player(42);
        let player = PlayerId(0);
        state.phase = Phase::PreCombatMain;
        state.active_player = player;
        state.priority_player = player;
        state.waiting_for = WaitingFor::Priority { player };

        let tapped_creature = create_object(
            &mut state,
            CardId(1),
            player,
            "Tapped Creature".to_string(),
            Zone::Battlefield,
        );
        {
            let obj = state.objects.get_mut(&tapped_creature).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.tapped = true;
        }

        let web_spell = create_object(
            &mut state,
            CardId(2),
            player,
            "Web-Slinger".to_string(),
            Zone::Hand,
        );
        {
            let obj = state.objects.get_mut(&web_spell).unwrap();
            obj.card_types.core_types.push(CoreType::Creature);
            obj.mana_cost = ManaCost::Cost {
                generic: 7,
                shards: vec![],
            };
            obj.keywords.push(Keyword::WebSlinging(ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::Blue],
            }));
            obj.base_keywords = obj.keywords.clone();
        }

        state.players[0].mana_pool.add(ManaUnit {
            color: ManaType::Blue,
            source_id: ObjectId(0),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: Vec::new(),
            grants: vec![],
            expiry: None,
        });

        let (actions, _, grouped) = crate::ai_support::legal_actions_full(&state);
        assert!(
            actions.iter().any(|action| matches!(
                action,
                GameAction::CastSpellAsWebSlinging {
                    hand_object,
                    card_id,
                    creature_to_return,

                    payment_mode: CastPaymentMode::Auto,} if *hand_object == web_spell
                    && *card_id == CardId(2)
                    && *creature_to_return == tapped_creature
            )),
            "Web-slinging should be offered as a cast action from hand"
        );
        assert!(
            !actions.iter().any(|action| matches!(
                action,
                GameAction::ActivateNinjutsu {
                    ninjutsu_object_id,
                    ..
                } if *ninjutsu_object_id == web_spell
            )),
            "Web-slinging must not be routed through ActivateNinjutsu"
        );
        assert!(
            grouped
                .get(&web_spell)
                .is_some_and(|actions| actions.iter().any(|action| matches!(
                    action,
                    GameAction::CastSpellAsWebSlinging {
                        hand_object,
                        creature_to_return,
                        ..
                    } if *hand_object == web_spell && *creature_to_return == tapped_creature
                ))),
            "Web-slinging should be grouped under the hand object for UI playability"
        );
    }

    /// Issue #167: A sorcery in the graveyard without any graveyard-cast keyword
    /// (flashback, escape, harmonize, aftermath) must NOT appear as a CastSpell
    /// candidate. Reproduces the Gitaxian Probe bug where the AI repeatedly cast
    /// a card from the graveyard without paying any cost.
    #[test]
    fn graveyard_sorcery_without_keywords_not_castable() {
        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        // Create a sorcery in the graveyard (simulates Gitaxian Probe post-resolution)
        let probe = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Gitaxian Probe".to_string(),
            Zone::Graveyard,
        );
        {
            let obj = state.objects.get_mut(&probe).unwrap();
            obj.card_types
                .core_types
                .push(crate::types::card_type::CoreType::Sorcery);
            obj.mana_cost = crate::types::mana::ManaCost::Cost {
                shards: vec![ManaCostShard::PhyrexianBlue],
                generic: 0,
            };
        }

        let actions = candidate_actions(&state);
        let has_cast_from_gy = actions.iter().any(|c| {
            matches!(
                c.action,
                GameAction::CastSpell {
                    object_id,
                    ..
                } if object_id == probe
            )
        });
        assert!(
            !has_cast_from_gy,
            "CR 601.2a: A sorcery in the graveyard without flashback/escape/harmonize/aftermath \
             must NOT be offered as a CastSpell candidate"
        );
    }

    /// Builds a graveyard object owning a single non-mana `Activated` ability
    /// (`{B}{G}: Return this card from your graveyard to the battlefield
    /// tapped.` — Teacher's Pest) and returns its `ObjectId`.
    fn make_teachers_pest_in_graveyard(state: &mut GameState, card_id: u64) -> ObjectId {
        let id = create_object(
            state,
            CardId(card_id),
            PlayerId(0),
            "Teacher's Pest".to_string(),
            Zone::Graveyard,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        let mut ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: Some(Zone::Graveyard),
                destination: Zone::Battlefield,
                target: TargetFilter::SelfRef,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Tapped,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
        )
        .cost(AbilityCost::Mana {
            cost: ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::Black, ManaCostShard::Green],
            },
        });
        ability.activation_zone = Some(Zone::Graveyard);
        Arc::make_mut(&mut obj.abilities).push(ability);
        id
    }

    fn give_player_mana(state: &mut GameState, player: usize, color: ManaType) {
        state.players[player].mana_pool.add(ManaUnit {
            color,
            source_id: ObjectId(0),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: Vec::new(),
            grants: vec![],
            expiry: None,
        });
    }

    /// Issue #533: Teacher's Pest has a printed `{B}{G}` graveyard-activated
    /// ability. Candidate generation must offer it when the player can pay,
    /// and must NOT offer it when the player cannot — proving the new
    /// graveyard loop is gated through `can_activate_ability_now`'s
    /// affordability check (Change 1, the non-mana graveyard loop).
    #[test]
    fn graveyard_activated_ability_offered_when_affordable() {
        // Positive arm: {B}{G} available → ability offered.
        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let pest = make_teachers_pest_in_graveyard(&mut state, 600);
        give_player_mana(&mut state, 0, ManaType::Black);
        give_player_mana(&mut state, 0, ManaType::Green);

        let offered = candidate_actions(&state).iter().any(|c| {
            matches!(
                c.action,
                GameAction::ActivateAbility {
                    source_id,
                    ability_index: 0, ..
                } if source_id == pest
            )
        });
        assert!(
            offered,
            "CR 113.6b: Teacher's Pest's graveyard-activated ability must be \
             offered as an ActivateAbility candidate when {{B}}{{G}} is payable"
        );

        // Negative (discriminating) arm: empty mana pool → not offered.
        let mut broke = GameState::new_two_player(42);
        broke.phase = Phase::PreCombatMain;
        broke.active_player = PlayerId(0);
        broke.priority_player = PlayerId(0);
        broke.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let pest2 = make_teachers_pest_in_graveyard(&mut broke, 601);

        let offered_broke = candidate_actions(&broke).iter().any(|c| {
            matches!(
                c.action,
                GameAction::ActivateAbility {
                    source_id,
                    ability_index: 0, ..
                } if source_id == pest2
            )
        });
        assert!(
            !offered_broke,
            "CR 602.2: The graveyard-activated ability must NOT be offered \
             when its {{B}}{{G}} cost is unpayable — the candidate flows \
             through the can_activate_ability_now affordability gate"
        );
    }

    /// Issue #533 — class proof for Change 2 (the graveyard MANA loop).
    /// Jack-o'-Lantern's `{1}, Exile this card from your graveyard: Add one
    /// mana of any color` is a real graveyard-activated mana ability
    /// (`is_mana_ability` classifies the `Effect::Mana` with no target as a
    /// mana ability). With {1} payable it must be offered as a Mana-class
    /// ActivateAbility candidate, exercising the mana loop placed outside the
    /// split-second-gated block.
    #[test]
    fn graveyard_mana_ability_offered_when_affordable() {
        let mut state = GameState::new_two_player(42);
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let lantern = create_object(
            &mut state,
            CardId(700),
            PlayerId(0),
            "Jack-o'-Lantern".to_string(),
            Zone::Graveyard,
        );
        {
            let obj = state.objects.get_mut(&lantern).unwrap();
            obj.card_types.core_types.push(CoreType::Artifact);
            let mut ability = AbilityDefinition::new(
                AbilityKind::Activated,
                Effect::Mana {
                    produced: ManaProduction::AnyOneColor {
                        count: QuantityExpr::Fixed { value: 1 },
                        color_options: vec![
                            ManaColor::White,
                            ManaColor::Blue,
                            ManaColor::Black,
                            ManaColor::Red,
                            ManaColor::Green,
                        ],
                        contribution: ManaContribution::Base,
                    },
                    restrictions: vec![],
                    grants: vec![],
                    expiry: None,
                    target: None,
                },
            )
            .cost(AbilityCost::Mana {
                cost: ManaCost::Cost {
                    generic: 1,
                    shards: vec![],
                },
            });
            ability.activation_zone = Some(Zone::Graveyard);
            Arc::make_mut(&mut obj.abilities).push(ability);
        }
        // Sanity: confirm this ability really classifies as a mana ability so
        // the test exercises Change 2 (the mana loop), not Change 1.
        assert!(
            crate::game::mana_abilities::is_mana_ability(&state.objects[&lantern].abilities[0]),
            "Jack-o'-Lantern's graveyard ability must classify as a mana \
             ability — otherwise this test does not cover the mana loop"
        );
        give_player_mana(&mut state, 0, ManaType::Colorless);

        let offered = candidate_actions(&state)
            .iter()
            .find_map(|c| match c.action {
                GameAction::ActivateAbility {
                    source_id,
                    ability_index: 0,
                    ..
                } if source_id == lantern => Some(c.metadata.tactical_class),
                _ => None,
            });
        assert_eq!(
            offered,
            Some(TacticalClass::Mana),
            "CR 605.1a: Jack-o'-Lantern's graveyard-activated mana ability \
             must be offered as a Mana-class ActivateAbility candidate"
        );
    }

    // ── item-4 C2b row D6-n — the declare candidate is keyed to the offer's OWN declaration ──

    const D6N_PROPOSER: PlayerId = PlayerId(1);

    /// A BOUNDED offer publishing ONE point, carrying `declaration`. Called twice — once `None`,
    /// once `Some` — so the two states differ in exactly one field and the mint spells the
    /// `WaitingFor::LoopShortcut` anchor exactly once (a counted site in
    /// `tests/integration/loop_shortcut_offer_writer_census.rs`).
    ///
    /// `ShortcutDecisionSchema::default()` measures no threshold, i.e. `is_bounded()` is FALSE —
    /// so the measured bound is set explicitly here or the row would measure the wrong conjunct.
    fn d6n_offer(
        declaration: Option<crate::analysis::decision_template::DecisionTemplate>,
    ) -> GameState {
        use crate::analysis::decision_template::{
            ChoicePoint, DecisionPoint, DecisionPointKind, DecisionSlot, IterationCount,
            ShortcutDecisionSchema,
        };
        let mut state = GameState::new_two_player(42);
        state.waiting_for = WaitingFor::LoopShortcut {
            proposer: D6N_PROPOSER,
            predicted_winner: None,
            certificate: crate::analysis::loop_check::LoopCertificate {
                unbounded: vec![],
                rising: vec![],
                win_kind: Some(crate::analysis::loop_check::WinKind::Advantage),
                win_kind_at: None,
                mandatory: false,
                residual_board_delta: crate::analysis::resource::BoardDelta::default(),
                per_cycle: None,
                period_objects: Default::default(),
            },
            schema: ShortcutDecisionSchema {
                suggested_declaration: None,
                leading_aims: Vec::new(),
                iteration_count: IterationCount::Fixed(5),
                repetition_bound: crate::analysis::decision_template::RepetitionBound::Measured,
                deliverable_capacity: 5,
                headroom: crate::analysis::decision_template::RepresentableHeadroom::Measured,
                points: vec![DecisionPoint {
                    slot: DecisionSlot::first(d6n_source(), ChoicePoint::AnnouncedTarget),
                    kind: DecisionPointKind::Targets {
                        legal_targets: vec![TargetRef::Player(PlayerId(0))],
                        min_targets: 1,
                        max_targets: 1,
                        ordered: false,
                    },
                }],
                convoke_tappable_count: 0,
            },
            declaration,
            counted_take: Default::default(),
            period: Default::default(),
        };
        state
    }

    fn d6n_source() -> crate::types::game_state::YieldTarget {
        crate::types::game_state::YieldTarget::ThisObject {
            source_id: ObjectId(555),
            incarnation: Some(1),
            trigger_description: None,
        }
    }

    /// **Row D6-n — a bounded offer with published points and NO declaration enumerates only
    /// `DeclineShortcut`.**
    ///
    /// CR 733.2a. The declare candidate carries the ENGINE's own published declaration, so an
    /// offer that has none (a point with no recorded answer) must
    /// fail closed rather than hand the search layer a fabricated pin set — which
    /// `handle_declare_shortcut` would then refuse, i.e. an action that looks legal and is not.
    ///
    /// # Non-vacuity
    ///
    /// The positive arm is the SAME state one field apart: with `declaration: Some(..)` the
    /// candidate appears AND carries that exact template. Without it, a generator that had
    /// stopped emitting the candidate for any reason — including not running — would pass the
    /// negative arm.
    ///
    /// REVERT-PROBE: replace `declaration.clone()` in the gate's `template:` with a fabricated
    /// `Some(..)` and drop the `declaration.is_some()` conjunct ⇒ the negative arm flips.
    ///
    /// *What wrong implementation would still pass this row?* One that emits the candidate with
    /// the RIGHT gate but a template it built itself — which the positive arm's equality against
    /// the offer's own declaration refuses.
    #[test]
    fn d6n_a_points_carrying_offer_without_a_declaration_enumerates_only_decline() {
        use crate::analysis::decision_template::{
            ChoicePoint, DecisionGroupKey, DecisionKind, DecisionSlot, DecisionTemplate,
            IterationCount, PinnedDecision, ReplayMode, TargetPin,
        };

        // ── the negative arm ──
        let bare = d6n_offer(None);
        let WaitingFor::LoopShortcut { schema, .. } = &bare.waiting_for else {
            unreachable!("the fixture parks on the offer")
        };
        assert!(
            schema.is_bounded(),
            "reach-guard: the offer is bounded at a `Fixed` suggestion, so the declare \
             candidate's count is that suggestion and only the pin-state conjunct withholds it"
        );
        assert!(
            !schema.points.is_empty(),
            "reach-guard: a NON-empty published pin set is the conjunct this row is about — with \
             `points` empty the candidate is emitted regardless of the declaration"
        );
        assert_eq!(
            crate::ai_support::legal_actions(&bare),
            vec![GameAction::DeclineShortcut],
            "CR 733.2a: with points published and no declaration to state, declining is the only \
             honest candidate"
        );

        // ── the paired positive: the same state one field apart ──
        let declaration = DecisionTemplate {
            owner: D6N_PROPOSER,
            decisions: vec![PinnedDecision::Targets {
                slot: DecisionSlot::first(d6n_source(), ChoicePoint::AnnouncedTarget),
                targets: vec![TargetPin::Player(PlayerId(0))],
            }],
            replay: ReplayMode::Scheduled {
                count: IterationCount::Fixed(5),
            },
            key: DecisionGroupKey::from_sources(&[d6n_source()], DecisionKind::LoopChoice),
        };
        let declared = d6n_offer(Some(declaration.clone()));
        assert!(
            crate::ai_support::legal_actions(&declared).contains(&GameAction::DeclareShortcut {
                count: IterationCount::Fixed(5),
                template: Some(declaration),
            }),
            "POSITIVE CONTROL: with the offer carrying a declaration the candidate returns, and \
             its `template` is the offer's OWN value — the AI never constructs one. got {:?}",
            crate::ai_support::legal_actions(&declared)
        );
        assert!(
            crate::ai_support::legal_actions(&declared).contains(&GameAction::DeclineShortcut),
            "the decline stays legal on both arms, which is what keeps the pair one axis apart"
        );
    }

    /// CR 401.4 + CR 608.2d: for RevealUntilBottomOrder and RippleBottomOrder, the owner
    /// may arrange cards in any order. The AI must be able to offer alternate permutations
    /// (e.g. [B, A] for [A, B]), not only the identity combination [A, B].
    #[test]
    fn reveal_until_bottom_order_ai_candidates_include_alternate_permutations() {
        let mut state = GameState::new_two_player(42);
        let a = ObjectId(10);
        let b = ObjectId(20);
        state.waiting_for = WaitingFor::RevealUntilBottomOrder {
            player: PlayerId(0),
            source_id: ObjectId(100),
            cards: vec![a, b],
            clear_markers: Vec::new(),
            emit_reveal_until_resolved: None,
            reveal_until_hit_snapshot: None,
        };

        let actions = candidate_actions_broad(&state);
        let permutations: Vec<Vec<ObjectId>> = actions
            .into_iter()
            .filter_map(|cand| match cand.action {
                GameAction::SelectCards { cards } => Some(cards),
                _ => None,
            })
            .collect();

        assert_eq!(permutations.len(), 2);
        assert_eq!(permutations[0], vec![a, b]);
        assert_eq!(permutations[1], vec![b, a]);
    }

    /// CR 401.4: an owner-ordering EffectZoneChoice prompt (mass library order)
    /// must enumerate alternate permutations, not only a single combination.
    #[test]
    fn mass_library_order_effect_zone_choice_ai_candidates_include_alternate_permutations() {
        use crate::types::game_state::{MassLibraryOrderBatch, MassLibraryOrderMember};
        use crate::types::identifiers::ObjectIncarnationRef;

        let mut state = GameState::new_two_player(42);
        let a = ObjectId(10);
        let b = ObjectId(20);
        let batch = MassLibraryOrderBatch {
            owner: PlayerId(0),
            arranger: None,
            members: vec![
                MassLibraryOrderMember {
                    identity: ObjectIncarnationRef {
                        object_id: a,
                        incarnation: 0,
                    },
                    origin: Zone::Library,
                    departing_permanent: None,
                },
                MassLibraryOrderMember {
                    identity: ObjectIncarnationRef {
                        object_id: b,
                        incarnation: 0,
                    },
                    origin: Zone::Library,
                    departing_permanent: None,
                },
            ],
        };
        state.waiting_for = WaitingFor::EffectZoneChoice {
            prior_choices: Default::default(),
            performed_by: None,
            privacy_zones: None,
            player: PlayerId(0),
            cards: vec![a, b],
            count: 2,
            min_count: 2,
            up_to: false,
            source_id: ObjectId(1),
            effect_kind: crate::types::ability::EffectKind::PutAtLibraryPosition,
            zone: Zone::Library,
            destination: None,
            enter_tapped: crate::types::zones::EtbTapState::Unspecified,
            enter_transformed: false,
            enters_under_player: None,
            enters_attacking: false,
            owner_library: false,
            track_exiled_by_source: false,
            face_down_in_exile: crate::types::ability::ExileConcealment::Public,
            face_down_profile: None,
            with_entry_effect: None,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            count_param: 0,
            library_position: Some(crate::types::ability::LibraryPosition::Bottom),
            library_shuffle: Default::default(),
            mass_library_order: Some(batch),
            is_cost_payment: false,
            enters_modified_if: None,
            duration: None,
            entry_withheld: None,
        };

        let actions = candidate_actions_broad(&state);
        let permutations: Vec<Vec<ObjectId>> = actions
            .into_iter()
            .filter_map(|cand| match cand.action {
                GameAction::SelectCards { cards } => Some(cards),
                _ => None,
            })
            .collect();

        assert_eq!(permutations.len(), 2);
        assert_eq!(permutations[0], vec![a, b]);
        assert_eq!(permutations[1], vec![b, a]);
    }

    /// Dandan mulligan prompt: P0 holds seven nonland cards, P1 three lands and four nonland.
    fn dandan_mulligan(p0_phase: MulliganDecisionPhase, p0_count: u8) -> GameState {
        use crate::types::card_type::CoreType;
        use crate::types::game_state::MulliganDecisionEntry;

        let mut state = GameState::new(FormatConfig::dandan(), 2, 7);
        for (seat, lands) in [(PlayerId(0), 0), (PlayerId(1), 3)] {
            for i in 0..7u64 {
                let id = create_object(
                    &mut state,
                    CardId(seat.0 as u64 * 100 + i),
                    seat,
                    format!("Card {i}"),
                    Zone::Hand,
                );
                if i < lands {
                    state
                        .objects
                        .get_mut(&id)
                        .unwrap()
                        .card_types
                        .core_types
                        .push(CoreType::Land);
                }
            }
        }
        state.waiting_for = WaitingFor::MulliganDecision {
            pending: vec![
                MulliganDecisionEntry {
                    free_reveals_taken: 0,
                    player: PlayerId(0),
                    mulligan_count: p0_count,
                    phase: p0_phase,
                },
                MulliganDecisionEntry {
                    free_reveals_taken: 0,
                    player: PlayerId(1),
                    mulligan_count: 0,
                    phase: MulliganDecisionPhase::Declare,
                },
            ],
            free_first_mulligan: false,
            declared: Vec::new(),
        };
        state
    }

    fn free_reveal_actors(state: &GameState) -> Vec<Option<PlayerId>> {
        [PlayerId(0), PlayerId(1)]
            .into_iter()
            .flat_map(|owner| candidate_actions_for_semantic_owner_with_probe(state, owner, None))
            .filter(|c| {
                c.action
                    == GameAction::MulliganDecision {
                        choice: MulliganChoice::FreeReveal,
                    }
            })
            .map(|c| c.metadata.actor)
            .collect()
    }

    #[test]
    fn free_reveal_is_issued_only_to_the_seat_whose_hand_the_engine_says_qualifies() {
        let state = dandan_mulligan(MulliganDecisionPhase::Declare, 0);
        assert_eq!(free_reveal_actors(&state), vec![Some(PlayerId(0))]);
        let keep_and_mulligan =
            candidate_actions_for_semantic_owner_with_probe(&state, PlayerId(1), None)
                .iter()
                .filter(|c| c.metadata.actor == Some(PlayerId(1)))
                .count();
        assert_eq!(
            keep_and_mulligan, 2,
            "reach: the other seat still has Keep and Mulligan"
        );
        assert!(
            !candidate_actions(&state).iter().any(|c| matches!(
                c.action,
                GameAction::MulliganDecision {
                    choice: MulliganChoice::FreeReveal
                }
            )),
            "the all-seat enumeration never carries it"
        );
    }

    #[test]
    fn free_reveal_is_not_issued_after_a_regular_mulligan_or_while_bottoming() {
        assert_eq!(
            free_reveal_actors(&dandan_mulligan(MulliganDecisionPhase::Declare, 0)).len(),
            1,
            "reach: the same hand is offered the free reveal before a mulligan"
        );
        let state = dandan_mulligan(MulliganDecisionPhase::Declare, 1);
        assert!(free_reveal_actors(&state).is_empty());
        let state = dandan_mulligan(
            MulliganDecisionPhase::BottomCards {
                count: 1,
                then: PendingMulliganAction::Keep,
            },
            0,
        );
        assert!(free_reveal_actors(&state).is_empty());
        assert!(
            !candidate_actions(&state).is_empty(),
            "reach: the bottoming prompt still has candidates"
        );
    }

    #[test]
    fn bounded_combinations_large_pool_and_size_stops_at_budget() {
        let items: Vec<ObjectId> = (1..=30).map(ObjectId).collect();
        // 30 choose 15 would be 155,117,520 combinations without early bounding.
        let combos = bounded_combinations_for_sizes(&items, [15], 30, 64);
        assert_eq!(combos.len(), 64);
        for combo in &combos {
            assert_eq!(combo.len(), 15);
        }
    }

    #[test]
    fn distinct_name_sampler_ranks_room_by_combined_mana_value() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::mana::ManaUnit;

        let db = crate::test_support::shared_card_db();
        let mut setup = GameScenario::new();
        let mana = [
            ManaType::White,
            ManaType::White,
            ManaType::Black,
            ManaType::Black,
            ManaType::Black,
            ManaType::Green,
            ManaType::Green,
        ]
        .into_iter()
        .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect();
        setup
            .at_phase(Phase::PreCombatMain)
            .with_mana_pool(P0, mana);
        let eerie = setup.add_real_card(P0, "Eerie Ultimatum", Zone::Hand, db);
        let lagac = setup.add_real_card(P0, "Spitfire Lagac", Zone::Graveyard, db);
        let room = setup.add_real_card(P0, "Dollmaker's Shop", Zone::Graveyard, db);
        let mut runner = setup.build();
        runner
            .act(GameAction::CastSpell {
                object_id: eerie,
                card_id: runner.state().objects[&eerie].card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap();
        runner.resolve_top();
        let state = runner.state();
        let WaitingFor::ChooseFromZoneChoice { cards, .. } = &state.waiting_for else {
            panic!("expected Eerie's resolution choice");
        };
        assert_eq!(cards.as_slice(), &[lagac, room]);
        assert_eq!(state.objects[&room].effective_mana_value(), 8);

        #[cfg(feature = "test-support")]
        let before = crate::game::perf_counters::selection_combination_snapshot();
        let singletons: Vec<_> = candidate_actions_broad(state)
            .into_iter()
            .filter_map(|candidate| match candidate.action {
                GameAction::SelectCards { cards } if cards.len() == 1 => Some(cards[0]),
                _ => None,
            })
            .collect();
        #[cfg(feature = "test-support")]
        assert_eq!(
            crate::game::perf_counters::selection_combination_snapshot().materialized
                - before.materialized,
            4,
            "the sampler materializes the empty set, two singletons, and one pair"
        );
        assert_eq!(singletons, [room, lagac]);
    }

    #[test]
    fn shared_quality_reveal_candidate_generation_bounds_large_group() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::types::ability::{SharedQuality, TurnUpCostSource};
        use crate::types::game_state::{CostResume, PayCostKind, WaitingFor};
        use crate::types::identifiers::ObjectIncarnationRef;
        use crate::types::mana::ManaColor;
        use crate::types::phase::Phase;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let cards: Vec<ObjectId> = (1..=30)
            .map(|i| {
                scenario
                    .add_creature_to_hand(P0, &format!("Blue Dude {i}"), 1, 1)
                    .with_color(vec![ManaColor::Blue])
                    .id()
            })
            .collect();
        let runner = scenario.build();
        let source = &runner.state().objects[&ObjectId(1)];
        let prompt = WaitingFor::PayCost {
            player: P0,
            kind: PayCostKind::Reveal {
                shared_quality: Some(SharedQuality::Color),
            },
            choices: cards.clone(),
            count: 15,
            min_count: 15,
            resume: CostResume::TurnFaceUp {
                source: ObjectIncarnationRef::of(source.id, source.incarnation),
                cost_source: TurnUpCostSource::Morph,
                remaining_cost: None,
            },
        };
        let mut state = runner.state().clone();
        state.waiting_for = prompt;
        let actions = crate::ai_support::legal_actions(&state);
        // Filter for SelectCards actions (CancelCast is also legal for PayCost)
        let select_cards_actions: Vec<_> = actions
            .iter()
            .filter(|a| matches!(a, GameAction::SelectCards { .. }))
            .collect();
        assert!(
            !select_cards_actions.is_empty(),
            "expected at least one SelectCards action"
        );
        assert!(select_cards_actions.len() <= SELECTION_CANDIDATE_CAP);
        for action in &select_cards_actions {
            let GameAction::SelectCards { cards } = action else {
                panic!("expected SelectCards, got {action:?}");
            };
            assert_eq!(cards.len(), 15);
        }
    }

    /// CR 202.3d + CR 709.3a + CR 716.2b: `constrained_select_card_candidates`
    /// precomputes `resolution_spell_face_mana_values` once per pool card (`O(n)`,
    /// `0` reads for a `0`-only prompt) rather than exponentially (`O(n * 2^n)`),
    /// matching live `selection_satisfies_constraint_with_mv_reading` on every
    /// subset including split and Adventure cards.
    #[test]
    fn constrained_select_card_candidates_scales_linearly_on_eight_card_uldaros_board() {
        use crate::game::casting::{
            reset_resolution_cast_projection_measurements, resolution_cast_projection_measurements,
        };
        use crate::game::effects::choose_from_zone::{
            selection_satisfies_constraint_with_mv_reading, TotalManaValueReading,
        };
        use crate::game::game_object::BackFaceData;
        use crate::game::zones::create_object;
        use crate::types::ability::Comparator;
        use crate::types::card::LayoutKind;
        use crate::types::card_type::CoreType;
        use crate::types::mana::{ManaCost, ManaCostShard};

        let mut state = GameState::new_two_player(99);
        let add_card = |state: &mut GameState,
                        cid: u64,
                        name: &str,
                        core_types: Vec<CoreType>,
                        mana_cost: ManaCost,
                        back_face: Option<BackFaceData>| {
            let id = create_object(
                state,
                CardId(cid),
                PlayerId(0),
                name.to_string(),
                Zone::Exile,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types = core_types.clone();
            obj.base_card_types.core_types = core_types;
            obj.mana_cost = mana_cost;
            obj.back_face = back_face;
            id
        };

        // Exact 8-card high-MV Uldaros board (all 8 nonland card types):
        let colossus = add_card(
            &mut state,
            1,
            "Colossus of Akros",
            vec![CoreType::Artifact, CoreType::Creature],
            ManaCost::generic(8),
            None,
        );
        let invasion_of_fiora = add_card(
            &mut state,
            2,
            "Invasion of Fiora",
            vec![CoreType::Battle],
            ManaCost::Cost {
                shards: vec![ManaCostShard::Black, ManaCostShard::Black],
                generic: 4,
            },
            Some(BackFaceData {
                name: "Marchesa, Resolute Monarch".to_string(),
                card_types: crate::types::card_type::CardType {
                    supertypes: Vec::new(),
                    core_types: vec![CoreType::Creature],
                    subtypes: vec!["Human".to_string(), "Noble".to_string()],
                },
                layout_kind: Some(LayoutKind::Transform),
                ..Default::default()
            }),
        );
        let ghalta = add_card(
            &mut state,
            3,
            "Ghalta, Primal Hunger",
            vec![CoreType::Creature],
            ManaCost::Cost {
                shards: vec![ManaCostShard::Green, ManaCostShard::Green],
                generic: 10,
            },
            None,
        );
        let one_with_multiverse = add_card(
            &mut state,
            4,
            "One with the Multiverse",
            vec![CoreType::Enchantment],
            ManaCost::Cost {
                shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
                generic: 6,
            },
            None,
        );
        let magma_opus = add_card(
            &mut state,
            5,
            "Magma Opus",
            vec![CoreType::Instant],
            ManaCost::Cost {
                shards: vec![ManaCostShard::Blue, ManaCostShard::Red],
                generic: 6,
            },
            None,
        );
        let all_is_dust = add_card(
            &mut state,
            6,
            "All Is Dust",
            vec![CoreType::Kindred, CoreType::Sorcery],
            ManaCost::generic(7),
            None,
        );
        let ugin = add_card(
            &mut state,
            7,
            "Ugin, the Spirit Dragon",
            vec![CoreType::Planeswalker],
            ManaCost::generic(8),
            None,
        );
        let enter_the_infinite = add_card(
            &mut state,
            8,
            "Enter the Infinite",
            vec![CoreType::Sorcery],
            ManaCost::Cost {
                shards: vec![
                    ManaCostShard::Blue,
                    ManaCostShard::Blue,
                    ManaCostShard::Blue,
                    ManaCostShard::Blue,
                ],
                generic: 8,
            },
            None,
        );
        let board = [
            colossus,
            invasion_of_fiora,
            ghalta,
            one_with_multiverse,
            magma_opus,
            all_is_dust,
            ugin,
            enter_the_infinite,
        ];
        let constraint = ChooseFromZoneConstraint::TotalManaValue {
            comparator: Comparator::LE,
            value: 6,
        };

        // 1. A 0-only size prompt performs 0 face MV reads.
        reset_resolution_cast_projection_measurements();
        let zero_only = constrained_select_card_candidates(
            &state,
            PlayerId(0),
            &board,
            [0usize],
            Some(&constraint),
            TotalManaValueReading::CastSpellFace,
        );
        assert_eq!(
            resolution_cast_projection_measurements().prospective_spell_face_mv_reads,
            0,
            "0-only prompt must perform 0 prospective spell-face MV reads"
        );
        assert_eq!(zero_only.len(), 1);

        // 2. 4-card subset performs exactly 4 face MV reads.
        reset_resolution_cast_projection_measurements();
        let _ = constrained_select_card_candidates(
            &state,
            PlayerId(0),
            &board[..4],
            0..=4,
            Some(&constraint),
            TotalManaValueReading::CastSpellFace,
        );
        assert_eq!(
            resolution_cast_projection_measurements().prospective_spell_face_mv_reads,
            4,
            "4-card pool must perform exactly 4 prospective spell-face MV reads"
        );

        // 3. Full 8-card Uldaros board performs exactly 8 reads (reverts to 1,024 if uncached)
        //    and returns ONLY `[]` and `[invasion_of_fiora]`.
        reset_resolution_cast_projection_measurements();
        let candidates = constrained_select_card_candidates(
            &state,
            PlayerId(0),
            &board,
            0..=board.len(),
            Some(&constraint),
            TotalManaValueReading::CastSpellFace,
        );
        assert_eq!(
            resolution_cast_projection_measurements().prospective_spell_face_mv_reads,
            8,
            "8-card pool must perform exactly 8 prospective spell-face MV reads (O(n))"
        );
        let selected_sets: Vec<Vec<ObjectId>> = candidates
            .into_iter()
            .map(|c| match c.action {
                GameAction::SelectCards { cards } => cards,
                other => panic!("expected SelectCards, got {other:?}"),
            })
            .collect();
        assert_eq!(selected_sets, vec![vec![], vec![invasion_of_fiora]]);

        // 4. Exact parity with live `selection_satisfies_constraint_with_mv_reading`
        //    on a mixed board with Fire // Ice (Split) and Beanstalk Giant // Fertile Footsteps (Adventure).
        let fire_ice = add_card(
            &mut state,
            9,
            "Fire",
            vec![CoreType::Instant],
            ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 1,
            },
            Some(BackFaceData {
                name: "Ice".to_string(),
                mana_cost: ManaCost::Cost {
                    shards: vec![ManaCostShard::Blue],
                    generic: 1,
                },
                card_types: crate::types::card_type::CardType {
                    supertypes: Vec::new(),
                    core_types: vec![CoreType::Instant],
                    subtypes: Vec::new(),
                },
                layout_kind: Some(LayoutKind::Split),
                ..Default::default()
            }),
        );
        let beanstalk = add_card(
            &mut state,
            10,
            "Beanstalk Giant",
            vec![CoreType::Creature],
            ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 6,
            },
            Some(BackFaceData {
                name: "Fertile Footsteps".to_string(),
                mana_cost: ManaCost::Cost {
                    shards: vec![ManaCostShard::Green],
                    generic: 2,
                },
                card_types: crate::types::card_type::CardType {
                    supertypes: Vec::new(),
                    core_types: vec![CoreType::Sorcery],
                    subtypes: vec!["Adventure".to_string()],
                },
                layout_kind: Some(LayoutKind::Adventure),
                ..Default::default()
            }),
        );
        let mixed = [fire_ice, beanstalk, invasion_of_fiora];
        reset_resolution_cast_projection_measurements();
        let mixed_sets: std::collections::HashSet<Vec<ObjectId>> =
            constrained_select_card_candidates(
                &state,
                PlayerId(0),
                &mixed,
                0..=mixed.len(),
                Some(&constraint),
                TotalManaValueReading::CastSpellFace,
            )
            .into_iter()
            .map(|c| match c.action {
                GameAction::SelectCards { cards } => cards,
                other => panic!("expected SelectCards, got {other:?}"),
            })
            .collect();
        assert_eq!(
            resolution_cast_projection_measurements().prospective_spell_face_mv_reads,
            3
        );
        let mut live_sets = std::collections::HashSet::new();
        for size in 0..=mixed.len() {
            for combo in LazyCombinations::new(&mixed, size) {
                if selection_satisfies_constraint_with_mv_reading(
                    &state,
                    &combo,
                    Some(&constraint),
                    TotalManaValueReading::CastSpellFace,
                ) {
                    live_sets.insert(combo);
                }
            }
        }
        assert_eq!(mixed_sets, live_sets);
        assert!(
            mixed_sets.contains(&vec![fire_ice, beanstalk]),
            "reach-guard: Fire/Ice (2) + Fertile Footsteps (3) = 5 <= 6 must be legal"
        );
        // 5. Direct live submission validator still increments prospective_spell_face_mv_reads.
        reset_resolution_cast_projection_measurements();
        assert!(selection_satisfies_constraint_with_mv_reading(
            &state,
            &[fire_ice, beanstalk],
            Some(&constraint),
            TotalManaValueReading::CastSpellFace,
        ));
        assert_eq!(
            resolution_cast_projection_measurements().prospective_spell_face_mv_reads,
            2
        );
    }

    /// CR 701.23b: Boundless Realms ("Search your library for up to X basic land
    /// cards, where X is the number of lands you control, put them onto the battlefield tapped,
    /// then shuffle.") with more lands than the search beam: its up-to search keeps the beam, so
    /// no candidate names more cards than the beam holds.
    #[test]
    fn an_up_to_search_over_the_beam_keeps_the_beam() {
        use crate::game::scenario::{GameScenario, P0};
        use crate::game::scenario_db::GameScenarioDbExt;
        use crate::types::phase::Phase;
        let db = crate::test_support::shared_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        for (zone, count) in [(Zone::Library, 14), (Zone::Battlefield, 13)] {
            for _ in 0..count {
                scenario.add_real_card(P0, "Forest", zone, db);
            }
        }
        let spell = scenario.add_real_card(P0, "Boundless Realms", Zone::Hand, db);
        scenario.with_mana_pool(
            P0,
            (0..7)
                .map(|_| ManaUnit::new(ManaType::Green, spell, false, vec![]))
                .collect(),
        );
        let mut runner = scenario.build();
        let outcome = runner.cast(spell).resolve();
        let state = outcome.state();
        assert!(
            matches!(
                state.waiting_for,
                WaitingFor::SearchChoice {
                    count: 13,
                    up_to: true,
                    ..
                }
            ),
            "reach guard: {:?}",
            state.waiting_for
        );
        let widest = crate::ai_support::legal_actions(state)
            .into_iter()
            .filter_map(|action| match action {
                GameAction::SelectCards { cards } => Some(cards.len()),
                _ => None,
            })
            .max();
        assert_eq!(widest, Some(12));
    }
}
