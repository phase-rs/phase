use crate::game::combat::{AttackTarget, DamageAssignment, DamageTarget, TrampleKind};
use crate::game::object_reads::Reader;
use crate::types::ability::{CostPaidObjectSnapshot, TriggerDefinitionRef};
use crate::types::events::GameEvent;
use crate::types::game_state::{
    CombatDamageAssignmentMode, CombatTaxContext, CombatTaxPending, DamageSlot, GameState,
    PendingAttackExert, WaitingFor,
};
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;
use crate::types::zones::Zone;

use super::engine::{begin_pending_trigger_target_selection, EngineError};
use super::priority;
use super::triggers;
use super::turns;

pub(super) fn handle_declare_attackers(
    state: &mut GameState,
    holder: PlayerId,
    owner: PlayerId,
    attacks: &[(ObjectId, AttackTarget)],
    bands: &[Vec<ObjectId>],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    // CR 805.10b + CR 724.5: the share is keyed to the decision owner the
    // boundary already authorized — the submitter's own seat, or the
    // controlled seat under turn-decision control. It is never re-derived
    // from the connection here: re-deriving returned WrongPlayer whenever
    // the two differed (Mindslaver), because no unstaged seat maps back to
    // the owner through the submitter mapping. Each living member stages
    // exactly once; staged members cannot resubmit (locked once confirmed).
    let unstaged = super::combat::unstaged_attacking_team_members(state);
    if !unstaged.contains(&owner) {
        return Err(EngineError::WrongPlayer);
    }
    // The prompt must still be live for an unstaged member; a stale prompt
    // (reissued past this holder) cannot stage.
    if !unstaged.contains(&holder) {
        return Err(EngineError::WrongPlayer);
    }
    stage_attack_share(state, owner, attacks, bands, events)
}

/// Stage one teammate's share, then either commit the now-complete combined
/// declaration or re-issue the prompt to the next declarer. Shared by live
/// submissions and the auto-pass loop's pre-committed empty shares.
pub(super) fn stage_attack_share(
    state: &mut GameState,
    submitter: PlayerId,
    attacks: &[(ObjectId, AttackTarget)],
    bands: &[Vec<ObjectId>],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    match super::combat::stage_team_attack_declaration(state, submitter, attacks, bands)
        .map_err(EngineError::InvalidAction)?
    {
        super::combat::StagedAttackProgress::Complete { attacks, bands } => {
            // Perf: the stage just validated this exact merged declaration on
            // this exact `state` (reusing its one constraints build), so commit
            // it without a third model rebuild. The validating
            // `commit_staged_attack_declaration` stays for paths where the board
            // may have moved since staging (auto-pass commit of older shares).
            commit_validated_staged_attack_declaration(state, &attacks, &bands, events)
        }
        super::combat::StagedAttackProgress::Incomplete {
            next,
            reopened_reason,
        } => {
            let mut waiting =
                super::combat::build_declare_attackers_waiting_for_cached(state, next);
            if let (
                crate::types::game_state::WaitingFor::DeclareAttackers {
                    reopened_reason: slot,
                    ..
                },
                Some(reason),
            ) = (&mut waiting, reopened_reason)
            {
                *slot = Some(reason);
            }
            Ok(waiting)
        }
    }
}

/// The teammate on whose behalf `actor` stages: the unstaged living member
/// the actor is the authorized submitter for (usually the actor itself).
///
/// Owner-derivation authority for the collapsed [`super::engine::apply`]
/// boundary, which authenticates only the connection: under turn-decision
/// control the controller's submission belongs to the controlled seat. Split
/// boundaries (interaction slots, [`super::engine::apply_as_current`]) carry
/// the owner already and must not re-derive it. The reducer stages for the
/// owner it is given, never through this lookup.
pub(super) fn unstaged_attacking_member_for_actor(
    state: &GameState,
    actor: PlayerId,
) -> Option<PlayerId> {
    super::combat::unstaged_attacking_team_members(state)
        .into_iter()
        .find(|member| {
            super::turn_control::authorized_submitter_for_player(state, *member) == actor
        })
}

/// Commit the staged shares as one combined declaration through the single
/// existing path: full validation (requirements bar included), then the
/// attack-tax prompt or the immediate commit, exactly as a single complete
/// submission always did. The staged data is consumed (cleared) here, so a
/// retry after a validation failure stages fresh.
pub(super) fn commit_staged_attack_declaration(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let (attacks, bands) = super::combat::merge_staged_attack_declarations(state);
    // Re-validate: the board may have changed since the shares were staged
    // (debug actions act mid-step). The per-submit checks already passed, so
    // this is the requirements bar plus a final legality confirmation.
    super::combat::validate_attack_declaration(state, &attacks, &bands)
        .map_err(EngineError::InvalidAction)?;
    commit_validated_staged_attack_declaration(state, &attacks, &bands, events)
}

/// Commit an already-validated merged declaration: skip validation and run the
/// attack-tax prompt or the immediate commit. The caller must have validated
/// `attacks`/`bands` against this exact `state` (the completing stage just
/// did, reusing its constraints build). The staged data is consumed (cleared)
/// here, mirroring the validating path.
fn commit_validated_staged_attack_declaration(
    state: &mut GameState,
    attacks: &[(ObjectId, AttackTarget)],
    bands: &[Vec<ObjectId>],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    state.staged_attack_declarations.clear();
    state.cached_attack_target_support = None;

    // CR 506.7: answered from the declaration itself, before a cost or a tap can
    // change it.
    let required_attackers = super::combat::required_attackers(state, attacks);

    // CR 508.1g + CR 508.1h: enumerate the UnlessPay statics (Ghostly Prison,
    // Propaganda, Sphere of Safety, …) and lock the aggregate total. If any tax
    // applies, pause WITHOUT tapping/committing — snapshot the (already-validated)
    // proposal as `ObjectIncarnationRef`s (CR 508.1k + CR 400.7) so a creature that
    // changes zones during the pause is dropped on accept rather than attacking
    // from a stale id. The representative pays for the combined declaration,
    // exactly as the sole submitter always did.
    if let Some((total_cost, per_creature)) = super::combat::compute_attack_tax(state, attacks) {
        let (snap_attacks, snap_bands) =
            super::combat::snapshot_attack_declaration(state, attacks, bands);
        return Ok(WaitingFor::CombatTaxPayment {
            player: state.active_player,
            context: CombatTaxContext::Attacking,
            total_cost,
            per_creature,
            pending: CombatTaxPending::Attack {
                attacks: snap_attacks,
                bands: snap_bands,
                required_attackers,
            },
        });
    }

    // CR 508.1f + CR 508.1k: no tax — commit the validated declaration now.
    let declaration_start = events.len();
    super::combat::commit_attack_declaration(state, attacks, bands, &required_attackers, events);
    continue_declare_attackers_after_commit(state, attacks, declaration_start, events)
}

/// CR 701.43d + CR 702.154: the seat that decides an optional attack cost for
/// `attacker` — its controller ("you may exert [this creature] as it
/// attacks", "as this creature attacks, you may tap ..."). On a combined team
/// attack (CR 805.10b) each attacker's own controller decides, so the prompt
/// follows the attacker across the queue instead of staying parked on the
/// declaration holder. Single-controller declarations read the same seat as
/// before. Mirrors the damage-assignment controller lookup
/// (`combat_damage::collect_damage_assignments`), including its
/// active-player fallback for an attacker that left the object map.
pub(super) fn attack_cost_decider(state: &GameState, attacker: ObjectId) -> PlayerId {
    state
        .objects
        .get(&attacker)
        .map(|object| object.controller)
        .unwrap_or(state.active_player)
}

/// CR 508.1g + CR 508.2: post-commit continuation shared by the no-tax path and
/// the tax-accept path — offer each optional "exert as it attacks" (CR 701.43d)
/// and Enlist (CR 702.154) cost one at a time, deferring declaration triggers
/// until the queue drains, then route through `finish_declare_attackers`.
/// Each prompt is addressed to its own attacker's controller
/// (`attack_cost_decider`), so a combined team attack (CR 805.10b) routes each
/// decision to the right seat instead of wedging on the holder.
/// `attacks` is the ACTUALLY-committed set (after any incarnation-mismatch drops
/// on the accept path), so exert/enlist candidates and the empty-combat check
/// reflect what really became attacking.
fn continue_declare_attackers_after_commit(
    state: &mut GameState,
    attacks: &[(ObjectId, AttackTarget)],
    declaration_start: usize,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let candidates = exert_candidates(state, attacks);
    if let Some((first, rest)) = candidates.split_first() {
        state.pending_attack_trigger_events = events[declaration_start..].to_vec();
        return Ok(WaitingFor::ExertChoice {
            player: attack_cost_decider(state, first.attacker),
            attacker: first.attacker,
            permission: first.permission.clone(),
            remaining: rest.to_vec(),
        });
    }

    if let Some(waiting_for) = next_enlist_choice(state, enlist_candidates(state, attacks)) {
        state.pending_attack_trigger_events = events[declaration_start..].to_vec();
        return Ok(waiting_for);
    }

    finish_declare_attackers(state, events, declaration_start, attacks.is_empty())
}

/// CR 508.1g–j + CR 701.43b: Snapshot each eligible ability occurrence before
/// paying any optional cost. An earlier exert does not prohibit another exert;
/// only the permission's own pre-payment condition can do that.
fn exert_candidates(
    state: &GameState,
    attacks: &[(ObjectId, AttackTarget)],
) -> Vec<PendingAttackExert> {
    attacks
        .iter()
        .flat_map(|(attacker, _)| {
            state
                .objects
                .get(attacker)
                .into_iter()
                .flat_map(move |object| {
                    super::functioning_abilities::active_trigger_definitions(state, object)
                        .filter(move |active| {
                            active.definition.is_attack_exert_permission()
                                && active.definition.attack_cost_condition.as_ref().is_none_or(
                                    |condition| {
                                        super::layers::evaluate_condition(
                                            state,
                                            condition,
                                            object.controller,
                                            *attacker,
                                        )
                                    },
                                )
                        })
                        .map(move |active| PendingAttackExert {
                            attacker: *attacker,
                            permission: active.definition_ref,
                        })
                })
        })
        .collect()
}

/// CR 400.7 + CR 508.1g: A queued cost cannot be rebound to a replacement source
/// or a different functioning occurrence. Its pre-payment gate is already latched.
pub(super) fn validate_attack_exert_permission(
    state: &GameState,
    player: PlayerId,
    attacker: ObjectId,
    permission: &TriggerDefinitionRef,
) -> Result<(), EngineError> {
    let valid = state.objects.get(&attacker).is_some_and(|object| {
        object.zone == Zone::Battlefield
            && object.controller == player
            && state.combat.as_ref().is_some_and(|combat| {
                combat
                    .attackers
                    .iter()
                    .any(|entry| entry.object_id == attacker)
            })
            && super::functioning_abilities::active_trigger_definitions(state, object).any(
                |active| {
                    active.definition_ref == *permission
                        && active.definition.is_attack_exert_permission()
                },
            )
    });
    if valid {
        Ok(())
    } else {
        Err(EngineError::InvalidAction(
            "Attack exert permission is no longer current".into(),
        ))
    }
}

/// CR 702.154b + CR 702.154d: each Enlist instance represents an independent
/// optional attack cost linked to its own "when you do" trigger. Return one
/// queue entry per active `TriggerMode::Enlisted` definition, preserving attack
/// declaration order and per-instance multiplicity.
fn enlist_candidates(state: &GameState, attacks: &[(ObjectId, AttackTarget)]) -> Vec<ObjectId> {
    attacks
        .iter()
        .flat_map(|(attacker_id, _)| {
            let count = state.objects.get(attacker_id).map_or(0, |obj| {
                super::functioning_abilities::active_trigger_definitions(state, obj)
                    .filter(|active| {
                        active.definition.mode == crate::types::triggers::TriggerMode::Enlisted
                    })
                    .count()
            });
            (0..count).map(|_| *attacker_id)
        })
        .collect()
}

fn current_enlist_candidates(state: &GameState) -> Vec<ObjectId> {
    let Some(combat) = state.combat.as_ref() else {
        return Vec::new();
    };
    let attacks: Vec<_> = combat
        .attackers
        .iter()
        .map(|attacker| (attacker.object_id, attacker.attack_target))
        .collect();
    enlist_candidates(state, &attacks)
}

/// CR 702.154 + CR 805.10b: the next Enlist prompt, addressed to the prompted
/// attacker's own controller (`attack_cost_decider`) — not the declaration
/// holder — so each seat of a combined team attack decides its own creatures.
/// Attackers with no eligible tap set are skipped before addressing.
pub(super) fn next_enlist_choice(
    state: &GameState,
    candidates: Vec<ObjectId>,
) -> Option<WaitingFor> {
    let mut remaining = candidates;
    while !remaining.is_empty() {
        let attacker = remaining.remove(0);
        let eligible = enlist_eligible_targets(state, attacker);
        if !eligible.is_empty() {
            return Some(WaitingFor::EnlistChoice {
                player: attack_cost_decider(state, attacker),
                attacker,
                eligible,
                remaining,
            });
        }
    }
    None
}

pub(super) fn next_current_enlist_choice(state: &GameState) -> Option<WaitingFor> {
    next_enlist_choice(state, current_enlist_candidates(state))
}

fn enlist_eligible_targets(state: &GameState, attacker: ObjectId) -> Vec<ObjectId> {
    let Some(attacker_obj) = state.objects.get(&attacker) else {
        return Vec::new();
    };
    // CR 115.10a + CR 702.154a: enlist chooses a creature to tap and never says
    // "target", so shroud, protection and "can't be the target of" don't apply.
    let filter = crate::database::synthesis::enlist_tap_target_filter();
    let ctx = super::filter::FilterContext::from_source_with_controller(
        attacker,
        attacker_obj.controller,
    );
    state
        .battlefield_phased_in_ids()
        .into_iter()
        .filter(|&id| super::filter::matches_target_filter(state, id, &filter, &ctx))
        // CR 508.1g + CR 702.154b + CR 701.26a: enlisting taps a non-attacking
        // creature to pay an optional attack cost, so a "can't become tapped"
        // creature (e.g. one goaded by Ood Sphere's Red-Eye) is ineligible. Unlike
        // the attacker-declaration tap (CR 508.1f), this tap IS a cost, so the
        // declaration exemption does not apply. Mirrors the convoke/crew auto-tap
        // gate — the single `object_cant_tap` authority filters at the offer layer.
        .filter(|&id| !super::restrictions::object_cant_tap(state, id))
        .collect()
}

/// CR 701.43a + CR 701.43d: Pay the optional exert cost for an attacking
/// creature - exert it through the shared `exert::exert_permanent` authority
/// (exerted status, the "doesn't untap during your next untap step" effect and
/// the `CreatureExerted` event) on behalf of its controller, then buffer the
/// event so the linked "when you do" trigger (CR 701.43d) fires with the rest
/// of the attack triggers. No-op if the creature has left the battlefield
/// since attackers were declared (CR 701.43c).
pub(super) fn apply_attack_exert(
    state: &mut GameState,
    attacker: ObjectId,
    permission: TriggerDefinitionRef,
    events: &mut Vec<GameEvent>,
) {
    let Some(obj) = state.objects.get(&attacker) else {
        return;
    };
    if obj.zone != Zone::Battlefield {
        return;
    }
    let controller = obj.controller;
    let exerted = super::exert::exert_permanent(
        state,
        attacker,
        controller,
        crate::types::events::ExertOrigin::AttackCost,
        Some(permission),
        events,
    )
    .expect("declared attacker must remain a live exact object");
    if let Some(event) = exerted {
        // Buffer for deferred trigger matching (CR 508.2); the helper already
        // surfaced the event to the per-action stream for the frontend.
        state.pending_attack_trigger_events.push(event);
    }
}

/// CR 702.154a-c: Pay one Enlist optional attack cost by tapping an eligible
/// creature. The normal tap event and the linked Enlist event are both buffered
/// for CR 508.2 trigger processing after all attack costs are chosen.
pub(super) fn apply_attack_enlist(
    state: &mut GameState,
    attacker: ObjectId,
    tapped: ObjectId,
    events: &mut Vec<GameEvent>,
) -> Result<(), EngineError> {
    if !enlist_eligible_targets(state, attacker).contains(&tapped) {
        return Err(EngineError::InvalidAction(format!(
            "{tapped:?} is not eligible to be enlisted"
        )));
    }

    let Some(obj) = state.objects.get(&tapped) else {
        return Ok(());
    };
    let snapshot = CostPaidObjectSnapshot::capture(obj, obj.snapshot_public_characteristics());
    // CR 702.154a + CR 109.5: "you may tap up to one untapped creature you control":
    // the attacking creature's controller pays.
    let payer = attack_cost_decider(state, attacker);

    // CR 508.1g + CR 702.154b + CR 701.26a: the enlisted creature is tapped to
    // pay an optional attack cost, so route it through the single tap-cost
    // authority (`tap_permanent_for_cost`) that refuses a "can't become tapped"
    // creature. This is a defensive backstop behind `enlist_eligible_targets`,
    // which already excludes such creatures at the offer layer. Unlike the
    // attacker-declaration tap (CR 508.1f), this tap IS a cost and is not exempt.
    let tap_event_start = events.len();
    crate::game::restrictions::tap_permanent_for_cost(state, payer, tapped, events)?;

    let enlisted = GameEvent::CreatureEnlisted {
        attacker,
        tapped,
        tapped_snapshot: Box::new(snapshot),
    };
    // CR 508.2: buffer the tap event(s) alongside the linked Enlist event for
    // deferred trigger matching after all attack costs are chosen.
    state
        .pending_attack_trigger_events
        .extend_from_slice(&events[tap_event_start..]);
    state.pending_attack_trigger_events.push(enlisted.clone());
    events.push(enlisted);
    Ok(())
}

fn process_declaration_triggers_with_delayed_phase(
    state: &mut GameState,
    trigger_events: &[GameEvent],
    events: &mut Vec<GameEvent>,
) -> Option<WaitingFor> {
    // CR 117.5 + CR 508.2 + CR 509.2: the declaration is over and the active player
    // would receive priority, so its prompt no longer stands while state-based
    // actions are checked and the batch is placed.
    state.set_waiting_for(WaitingFor::Priority {
        player: super::engine::living_priority_seat(state),
    });
    let waiting_before = state.waiting_for.clone();
    let mut batch_events = vec![GameEvent::PhaseChanged { phase: state.phase }];
    batch_events.extend_from_slice(trigger_events);
    // CR 603.3b: printed and delayed triggers from one declaration are ordered
    // in the same choice.
    let outcome =
        triggers::process_triggers_with_delayed_declaration_events(state, &batch_events, events);
    let prompt = outcome.prompt.filter(|prompt| {
        matches!(prompt, WaitingFor::OrderTriggers { .. }) || *prompt != waiting_before
    });
    if let Some(ref wf) = prompt {
        triggers::publish_step_entry_settlement_prompt(state, wf);
    }
    prompt
}

/// CR 508.2 + CR 509.2 + CR 603.3b + CR 603.3d: settle a combat declaration's
/// trigger batch (joined with any held step-entry triggers) and publish any
/// resulting ordering or trigger-construction prompt while recording the living
/// active priority seat. Shared by `finish_declare_attackers`,
/// `handle_empty_attackers`, and `next_blocker_or_finish_declaration`.
fn settle_declaration_triggers(
    state: &mut GameState,
    trigger_events: &[GameEvent],
    events: &mut Vec<GameEvent>,
) -> Result<Option<WaitingFor>, EngineError> {
    if let Some(prompt) =
        process_declaration_triggers_with_delayed_phase(state, trigger_events, events)
    {
        return Ok(Some(prompt));
    }
    // CR 603.3b (#531): if process_triggers paused on OrderTriggers (the active
    // player has 2+ simultaneous triggers awaiting their ordering choice),
    // surface that prompt instead of overwriting it with Priority.
    if matches!(state.waiting_for, WaitingFor::OrderTriggers { .. }) {
        let wf = state.waiting_for.clone();
        triggers::publish_step_entry_settlement_prompt(state, &wf);
        return Ok(Some(wf));
    }
    if let Some(waiting_for) = begin_pending_trigger_target_selection(state, events)? {
        triggers::publish_step_entry_settlement_prompt(state, &waiting_for);
        return Ok(Some(waiting_for));
    }
    Ok(None)
}

/// Post-declaration tail of `handle_declare_attackers`, shared with the exert
/// prompt resumption: process attack/exert triggers, then route to trigger
/// ordering, pending trigger-target selection, the no-attackers end-of-combat
/// path, or priority.
pub(super) fn finish_declare_attackers(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
    declaration_start: usize,
    attacks_empty: bool,
) -> Result<WaitingFor, EngineError> {
    // CR 508.2: process the buffered declaration events together with any
    // `CreatureExerted` events from the exert sub-step. In the common (no-exert)
    // path the buffer is empty and `events[declaration_start..]` carries the
    // declaration events. The action buffer can also contain earlier
    // micro-frame events — a taxed declaration pays its cost before committing,
    // and that payment's tap events were already settled by the payment
    // boundary — so the batch must start at `declaration_start`, not 0.
    let deferred = std::mem::take(&mut state.pending_attack_trigger_events);
    let trigger_events = if deferred.is_empty() {
        events[declaration_start.min(events.len())..].to_vec()
    } else {
        deferred
    };
    if let Some(prompt) = settle_declaration_triggers(state, &trigger_events, events)? {
        return Ok(prompt);
    }

    if attacks_empty {
        Ok(turns::advance_after_empty_attackers(state, events))
    } else {
        priority::reset_priority(state);
        // CR 800.4j: the state-based check may have removed the active player.
        Ok(WaitingFor::Priority {
            player: super::engine::living_priority_seat(state),
        })
    }
}

pub(super) fn handle_declare_blockers(
    state: &mut GameState,
    player: PlayerId,
    assignments: &[(ObjectId, ObjectId)],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    for (blocker_id, _) in assignments {
        let blocker = state.objects.get(blocker_id).ok_or_else(|| {
            EngineError::InvalidAction(format!("Blocker {:?} not found", blocker_id))
        })?;
        if blocker.controller != player {
            return Err(EngineError::WrongPlayer);
        }
    }

    // CR 509.1a-c: Validate the submitted whole declaration before quoting a
    // cost. A tax prompt must never bless an illegal or incomplete proposal.
    let acceptance = super::combat::judge_block_declaration_for_apply(state, player, assignments)
        .map_err(EngineError::InvalidAction)?;
    // CR 509.1c + CR 805.10d: `apply` takes the declaration here (it lands now
    // or once its block tax is settled), so this is where a last-resort
    // acceptance is recorded; read-only checks of the same declaration are not.
    super::combat::record_block_acceptance(player, assignments, acceptance);

    // CR 509.1c + CR 509.1d: Enumerate UnlessPay block-tax static abilities after
    // finalizing the blocker declaration. Defending player pays or declines the
    // locked-in total; on decline, taxed blockers are dropped from the assignment
    // list (CR 509.1c: "that player is not required to pay that cost").
    if let Some((total_cost, per_creature)) = super::combat::compute_block_tax(state, assignments) {
        return Ok(WaitingFor::CombatTaxPayment {
            player,
            context: CombatTaxContext::Blocking,
            total_cost,
            per_creature,
            pending: CombatTaxPending::Block {
                assignments: super::combat::snapshot_block_declaration(state, assignments),
            },
        });
    }
    super::combat::declare_blockers_for_player_validated(state, player, assignments, events)
        .map_err(EngineError::InvalidAction)?;

    next_blocker_or_finish_declaration(state, events)
}

/// CR 509.1c + CR 734.1 + CR 805.10d: why a staged block split is voided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BlockSplitVoidCause {
    /// A defender declined a block tax no tax-free declaration can advance.
    /// The split reopens: the backup rewinds pre-split commits (when every
    /// seat it covers is still alive), the decline publishes exactly once,
    /// and the first defender is re-prompted.
    TaxDecline { decliner: PlayerId },
    /// A seat departed mid-split. The backup is dropped, never restored —
    /// departed combat state stays gone — and the survivors re-declare from
    /// the swept base.
    Departure,
}

/// Rewind combat, the turn block ledgers, mana pools, life totals, tapped
/// flags, and counters from the pre-first-declaration backup. The caller
/// owns the take/restore decision; this owns only the field list, shared by
/// the no-transaction reopen and the staged-split decline void so the two
/// can never restore different slices of the snapshot.
fn restore_block_declaration_backup(
    state: &mut GameState,
    backup: crate::types::game_state::BlockDeclarationBackup,
) {
    state.combat = Some(backup.combat);
    // Restoring combat un-blocks creatures; the landing path marks layers
    // dirty only for nonempty declarations, so mark here or blocking-gated
    // characteristics go stale past the next action boundary.
    state.layers_dirty.mark_full();
    state.creature_blocked_attackers_this_turn = backup.blocked_attackers_this_turn;
    state.creatures_blocked_this_turn = backup.blocked_this_turn;
    for (player_state, pool) in state.players.iter_mut().zip(backup.pools) {
        player_state.mana_pool = pool;
    }
    for (player_state, life) in state.players.iter_mut().zip(backup.life_totals) {
        player_state.life = life;
    }
    for (id, was_tapped) in backup.tapped {
        if let Some(object) = state.objects.get_mut(&id) {
            object.tapped = was_tapped;
        }
    }
    for (id, was_counters) in backup.counters {
        if let Some(object) = state.objects.get_mut(&id) {
            *object.counters_mut(Reader::Bookkeeping) = was_counters.into_iter().collect();
        }
    }
}

/// CR 509.1c + CR 734.1 + CR 805.10d: void a staged block split. The
/// descriptor (every provisional declaration and payment) is dropped, so
/// nothing staged is retained for the abandoned split; the survivors then
/// re-declare from the authoritative base via the ordinary drive.
pub(crate) fn void_shared_block_split(
    state: &mut GameState,
    cause: BlockSplitVoidCause,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    state.payment_transaction = None;
    state.payment_transaction_replay = false;
    state.payment_transaction_just_handled = false;
    match cause {
        BlockSplitVoidCause::TaxDecline { decliner } => {
            let dropped = match &state.waiting_for {
                WaitingFor::CombatTaxPayment {
                    pending: CombatTaxPending::Block { assignments },
                    ..
                } => assignments
                    .iter()
                    .map(|(blocker, _)| blocker.object_id)
                    .collect(),
                _ => Vec::new(),
            };
            events.push(GameEvent::CombatTaxDeclined {
                player: decliner,
                dropped,
            });
            // Restore the pre-split backup only when it covers living seats:
            // a backup naming a departed seat would resurrect them.
            let restorable = state
                .block_declaration_backup
                .as_ref()
                .is_some_and(|backup| {
                    super::players::is_alive(state, backup.by_seat)
                        && backup
                            .combat
                            .blockers_declared_by
                            .iter()
                            .all(|seat| super::players::is_alive(state, *seat))
                });
            if restorable {
                let backup = state
                    .block_declaration_backup
                    .take()
                    .expect("a restorable backup is present");
                restore_block_declaration_backup(state, *backup);
            }
        }
        BlockSplitVoidCause::Departure => {
            state.block_declaration_backup = None;
        }
    }
    // A decided game stays decided: the survivors of a continuing game
    // re-declare below, but nothing re-prompts past terminal.
    if state.game_end.is_some() || matches!(state.waiting_for, WaitingFor::GameOver { .. }) {
        return Ok(state.waiting_for.clone());
    }
    let waiting_for = next_blocker_or_finish_declaration(state, events)?;
    state.set_waiting_for(waiting_for.clone());
    Ok(waiting_for)
}

/// CR 509.1c + CR 805.10d (R3-F1): rewind a teammate-committed split
/// the decliner cannot advance tax-free. The decliner is not required
/// to pay (509.1c), and the defending team has one combined block that
/// must be legal as a whole (805.10d) — retaining a committed split no
/// one can advance strands the step, so the engine reopens instead.
/// (Paper has no take-back rule; this reverses only engine-paused state.)
/// Returns true (the caller re-prompts the first defender) after
/// restoring the pre-first-declaration backup — combat, turn block
/// ledgers, mana pools, life totals, tapped flags, and counters — so
/// no payment is retained for the abandoned split. Permanents moved by
/// payment itself (sacrifice-for-mana, a last-resort source) stay moved:
/// resurrecting them would rewrite zone changes, so the take-back covers
/// paid resources, never zone membership. Returns false, leaving state
/// untouched for a plain prompt rebuild, when a tax-free declaration
/// advances, nobody else committed, or no backup exists for a
/// pre-backup save (those saves predate deferral, so their commits are
/// always standalone-complete).
/// Declines against a LIVE staged split never reach here: the transaction
/// intercept (`apply_pending_action`) peeks first and voids stranded splits
/// through `void_shared_block_split`. The defensive descriptor drop below is
/// for the unreachable remainder (a decline the admission probe rejected):
/// restoring a backup over a live descriptor would corrupt the split's base.
fn maybe_reopen_block_declaration_on_tax_decline(
    state: &mut GameState,
    player: PlayerId,
) -> Result<bool, EngineError> {
    // Defensive: a live split descriptor owns this state's base, and the
    // intercept voids through it instead of reopening over it. Only a split
    // descriptor is dropped — any other live transaction is none of this
    // path's business.
    if matches!(
        state
            .payment_transaction
            .as_deref()
            .map(|transaction| &transaction.root),
        Some(crate::types::game_state::PaymentTransactionRoot::BlockSplit(_))
    ) {
        state.payment_transaction = None;
        state.payment_transaction_replay = false;
        state.payment_transaction_just_handled = false;
    }
    let committed_by_teammate = state.combat.as_ref().is_some_and(|combat| {
        combat
            .blockers_declared_by
            .iter()
            .any(|seat| *seat != player)
    });
    if !committed_by_teammate || state.block_declaration_backup.is_none() {
        return Ok(false);
    }
    // A tax-free way forward means the decline was a choice, not a
    // strand: the helper checks the empty declaration first, else searches
    // for a tax-free declaration, and full validation confirms it.
    let can_advance = super::combat::block_tax_decline_can_advance(state, player);
    // B6 soft landing: inside a staged-split replay the intercept's peek
    // already decided advance (peek/replay disagreement is deterministically
    // impossible: same base, same transcript prefix, fixed RNG), so never
    // rewind a replay shadow. Never fail closed here either: `owns_action`
    // admits split declines by probing them with the replay guard set, and a
    // probe legitimately strands exactly when the intercept must void — an
    // error (or an assert) would route those declines away from the void path
    // and re-strand the step. The peek is the sole strand authority; this arm
    // always declines to reopen under replay, in both probe and replay.
    if state.payment_transaction_replay && super::topology::side_takes_shared_turn(state, player) {
        return Ok(false);
    }
    if can_advance {
        return Ok(false);
    }
    let Some(backup) = state.block_declaration_backup.take() else {
        return Ok(false);
    };
    restore_block_declaration_backup(state, *backup);
    Ok(true)
}

/// CR 508.1d + CR 508.1h + CR 509.1c + CR 509.1d: Resume a combat declaration after
/// the combat-tax choice is made.
///
/// - `accept = true`: deduct the locked-in total via the shared mana-payment pipeline,
///   then run the pending declaration with every creature intact (CR 508.1i–k:
///   mana-abilities chance → pay costs → become attacking).
/// - `accept = false`: discard the proposal and rebuild the appropriate declaration
///   prompt. The player may make a different legal declaration with a newly computed
///   tax quote.
pub(super) fn handle_pay_combat_tax(
    state: &mut GameState,
    waiting_for: WaitingFor,
    accept: bool,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    let WaitingFor::CombatTaxPayment {
        player,
        context,
        total_cost,
        per_creature,
        pending,
    } = waiting_for
    else {
        return Err(EngineError::InvalidAction(
            "Not waiting for combat tax payment".to_string(),
        ));
    };

    if accept {
        return accept_combat_tax(
            state,
            player,
            context,
            total_cost,
            per_creature,
            pending,
            events,
        );
    }

    match pending {
        // CR 508.1d: declining the attack tax discards the WHOLE proposal (a player
        // is never required to pay). No tap, no partial commit, no
        // `declined_taxed_attackers` filter — rebuild a fresh `DeclareAttackers`
        // prompt so the active player re-declares.
        CombatTaxPending::Attack {
            attacks,
            bands: _,
            required_attackers: _,
        } => {
            let dropped: Vec<ObjectId> = attacks.iter().map(|(r, _)| r.object_id).collect();
            events.push(GameEvent::CombatTaxDeclined { player, dropped });
            let _ = context;
            // Declining discards the whole staged declaration with the tax:
            // every teammate re-stages from scratch, starting with the
            // active player.
            state.staged_attack_declarations.clear();
            state.cached_attack_target_support = None;
            Ok(super::combat::build_declare_attackers_waiting_for_cached(
                state,
                state.active_player,
            ))
        }
        // CR 509.1d: declining discards the whole block proposal. Rebuild the
        // live prompt; do not commit a stale filtered subset or reuse its price.
        //
        // R3-F1: but when a teammate already committed and no tax-free
        // declaration can advance, rebuilding strands the decliner (an
        // empty declaration fails the engaged floor; re-proposing re-quotes
        // the declined tax). Reopen the combined declaration instead: void
        // every committed seat back to the pre-first-declaration backup
        // (refunding through the snapshotted pools, so no payment is
        // retained for the abandoned split) and re-prompt the first
        // defender, who may decline or declare differently.
        CombatTaxPending::Block { assignments } => {
            events.push(GameEvent::CombatTaxDeclined {
                player,
                dropped: assignments
                    .iter()
                    .map(|(blocker, _)| blocker.object_id)
                    .collect(),
            });
            let _ = (context, per_creature);
            // A payment suspended and then declined held its board for a
            // proposal that is now gone; a paid teammate's board stays.
            if state
                .combat
                .as_ref()
                .is_some_and(|combat| combat.chosen_block_pairs.is_none())
            {
                super::combat::release_pre_payment_board(state);
            }
            // A snapshot owned by the decliner predates an abandoned tax
            // attempt (e.g. suspend, then decline instead of paying): it
            // can never back a reopen, so drop it rather than letting a
            // later untaxed commit inherit stale pools.
            if state
                .block_declaration_backup
                .as_ref()
                .is_some_and(|backup| backup.by_seat == player)
            {
                state.block_declaration_backup = None;
            }
            if maybe_reopen_block_declaration_on_tax_decline(state, player)? {
                return next_blocker_or_finish_declaration(state, events);
            }
            Ok(super::combat::build_declare_blockers_waiting_for(
                state, player,
            ))
        }
    }
}

/// CR 508.1i–j + CR 509.1e–f + CR 605.4a: the single accept path for a locked
/// combat-tax quote.
///
/// It pays the quote through the effect-time mana authority with this
/// declaration as the typed continuation, so a pre-spend mana choice suspends
/// here with nothing spent and nothing committed. `Ok` is either the commit
/// continuation or the pause prompt; the resume root re-enters this exact
/// function once the bonus is in the pool.
fn accept_combat_tax(
    state: &mut GameState,
    player: PlayerId,
    context: CombatTaxContext,
    total_cost: crate::types::mana::ManaCost,
    per_creature: Vec<(ObjectId, crate::types::mana::ManaCost)>,
    pending: CombatTaxPending,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    // CR 509.1d + CR 734.1 + CR 805.10d: a taxed block accept on a shared
    // team turn stages the whole split through the payment-transaction
    // authority instead of committing seat by seat, so a later decline that
    // strands the split reopens with every provisional payment canceled —
    // including payments that sacrificed their source. Duels, attacks, and
    // untaxed declarations keep the byte-identical path below, as does every
    // replayed accept (the shadow pays and commits directly).
    if matches!(pending, CombatTaxPending::Block { .. })
        && matches!(context, CombatTaxContext::Blocking)
        && super::topology::side_takes_shared_turn(state, player)
        && state.payment_transaction.is_none()
        && !state.payment_transaction_replay
    {
        return super::payment_transaction::begin_block_split(state, player, events);
    }
    // R3-F1: snapshot for tax-decline reopen before anything is spent or
    // committed. Attack taxes need none (a decline discards the whole
    // single declaration). A resume re-enters here with the bonus in the
    // pool, refreshing only its own seat's snapshot.
    if matches!(pending, CombatTaxPending::Block { .. }) {
        super::combat::refresh_block_declaration_backup_for_reopen(state, player);
        if super::topology::side_takes_shared_turn(state, player) {
            super::combat::hold_pre_payment_board(state);
        }
    }
    // CR 605.4a: the declaration's own tax payment carries this exact
    // continuation, so a pre-spend mana choice suspends the payment before any
    // mana of the cost is spent and before the declaration commits.
    let resume = crate::types::game_state::ManaAbilityResume::CombatTaxPayment {
        player,
        context,
        total_cost: total_cost.clone(),
        per_creature,
        pending: pending.clone(),
    };
    match &pending {
        CombatTaxPending::Block { assignments } => {
            let restored = super::combat::block_declaration_from_snapshot(state, assignments);
            if restored.len() != assignments.len() {
                return Err(EngineError::InvalidAction(
                    "Block declaration changed while its tax payment was pending".to_string(),
                ));
            }
            // CR 509.1d: the declaration and its cost were fixed before
            // the mana-ability/payment window. Do not rescore, revalidate,
            // or reprice this exact snapshot here; only reject a stale
            // incarnation atomically before any payment is taken. The commit
            // arm below re-resolves these same refs after payment (CR 509.1g
            // + CR 400.7), so a blocker the payment itself moved drops there
            // with the settled payment standing.
        }
        CombatTaxPending::Attack { .. } => {}
    }

    // CR 508.1i–j / CR 509.1e–f + CR 605.4a: pay the locked-in total through
    // the effect-time mana authority, naming this declaration as the typed
    // continuation. A pre-spend mana choice suspends before the spend.
    let payment = super::casting::pay_effect_mana_cost_with_resume(
        state,
        player,
        ObjectId(0),
        &total_cost,
        Some(&resume),
        events,
    );
    // CR 605.4a + CR 605.3b + CR 616.1: the choice (or an auto-tapped source's
    // own paused cost move) owns the live prompt; the declaration stays
    // uncommitted and the frozen snapshot above travels in the resume root.
    if state.pending_triggered_mana_resume.is_some()
        || super::casting::mana_ability_cost_payment_is_paused(state)
    {
        return Ok(state.waiting_for.clone());
    }
    payment?;

    events.push(GameEvent::CombatTaxPaid {
        player,
        total_mana_value: total_cost.mana_value(),
    });
    match pending {
        CombatTaxPending::Attack {
            attacks,
            bands,
            required_attackers,
        } => {
            // CR 508.1k + CR 400.7: commit the already-validated snapshot,
            // keeping only current-incarnation, still-team-controlled refs.
            // Requirements/restrictions/taxes are NOT re-evaluated.
            let declaration_start = events.len();
            let committed = super::combat::commit_attack_declaration_from_snapshot(
                state,
                &attacks,
                &bands,
                &required_attackers,
                events,
            );
            continue_declare_attackers_after_commit(state, &committed, declaration_start, events)
        }
        CombatTaxPending::Block {
            assignments: snapshot,
        } => {
            // CR 509.1b + CR 509.1d: lock this seat's CHOSEN pairs for
            // combined legality BEFORE survivors are resolved below — ALL
            // snapshot ids, including blockers the settled payment moved
            // (CR 509.1e-f window, CR 400.7). Merged onto the team's
            // locked set (deduped, declaration order); survivors still
            // land alone via the existing path and nothing revalidates
            // post-payment (the 509.1d lock). Only a shared team turn has a
            // combined declaration to complete (CR 805.10d); other
            // defenders are judged on their own blocks (CR 802.4b).
            let combined = super::topology::side_takes_shared_turn(state, player);
            if let Some(combat) = state.combat.as_mut().filter(|_| combined) {
                let mut merged: Vec<(ObjectId, ObjectId)> =
                    super::combat::block_legality_pairs(combat).to_vec();
                for (blocker, attacker) in &snapshot {
                    let pair = (blocker.object_id, attacker.object_id);
                    if !merged.contains(&pair) {
                        merged.push(pair);
                    }
                }
                combat.chosen_block_pairs = Some(merged);
            }
            // CR 509.1b-f + CR 509.1g + CR 400.7: the mana-ability window
            // (CR 509.1e) can move a chosen blocker — a sacrifice-for-mana
            // payment leaves a new graveyard object behind — but restrictions
            // were already checked BEFORE costs were paid, so the paid
            // declaration commits from the validated snapshot without
            // revalidation (mirroring the attack arm above): surviving pairs
            // land, vanished ones establish nothing, and the paid tax commits
            // with the declaration (CR 509.1f forbids partial payments). In a
            // shared-turn combined declaration a teammate's payment stays
            // provisional until the combined declaration completes; voiding
            // the split cancels it (CR 734.1). An empty survivor list lands
            // as an empty declaration — never back through validation, where
            // a live floor (e.g. menace gained mid-payment) would see the
            // frozen pair and strand the paid tax.
            resume_declare_blockers(state, player, &snapshot, events)
        }
    }
}

/// CR 508.1d + CR 509.1c + CR 605.4a: resume a combat declaration whose tax
/// payment suspended for a pre-spend mana choice. The frozen proposal and its
/// price are the authority; the payment is retried in full with the bonus now
/// in the pool, and only then does the declaration commit.
pub(super) fn resume_combat_tax_payment(
    state: &mut GameState,
    player: PlayerId,
    context: CombatTaxContext,
    total_cost: crate::types::mana::ManaCost,
    per_creature: Vec<(ObjectId, crate::types::mana::ManaCost)>,
    pending: CombatTaxPending,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    accept_combat_tax(
        state,
        player,
        context,
        total_cost,
        per_creature,
        pending,
        events,
    )
}

fn resume_declare_blockers(
    state: &mut GameState,
    player: PlayerId,
    snapshot: &[(
        crate::types::identifiers::ObjectIncarnationRef,
        crate::types::identifiers::ObjectIncarnationRef,
    )],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    // Commit the validated snapshot with NO revalidation: the declaration was
    // already judged before the tax pause (CR 509.1b-f), and payment may only
    // have tapped mana sources, spent counters, or moved blockers between
    // zones — none of which re-opens block legality. Vanished pairs resolve
    // to nothing and establish nothing (CR 509.1g); a blocker that left the
    // declaring player's control during payment (CR 509.1g "still
    // controlled") is dropped by the land filter below, never an Err against
    // the settled payment. An empty survivor list lands as an empty
    // declaration — never back through validation, where a live floor (e.g.
    // menace gained mid-payment) would see the frozen pair and strand the
    // paid tax. Mirrors the attack arm's snapshot commit above.
    super::combat::commit_block_declaration_from_snapshot(state, snapshot, player, events)
        .map_err(EngineError::InvalidAction)?;

    next_blocker_or_finish_declaration(state, events)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_assign_combat_damage(
    state: &mut GameState,
    player: PlayerId,
    attacker_id: ObjectId,
    total_damage: u32,
    blockers: &[DamageSlot],
    assignment_modes: &[CombatDamageAssignmentMode],
    trample: Option<TrampleKind>,
    _defending_player: PlayerId,
    _attack_target: &AttackTarget,
    _pw_loyalty: Option<u32>,
    _pw_controller: Option<PlayerId>,
    mode: CombatDamageAssignmentMode,
    assignments: &[(ObjectId, u32)],
    trample_damage: u32,
    controller_damage: u32,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    if !assignment_modes.contains(&mode) {
        return Err(EngineError::InvalidAction(format!(
            "Combat damage assignment mode {:?} is not allowed for attacker {:?}",
            mode, attacker_id
        )));
    }

    if mode == CombatDamageAssignmentMode::AsThoughUnblocked {
        if !assignments.is_empty() || trample_damage > 0 || controller_damage > 0 {
            return Err(EngineError::InvalidAction(
                "As-though-unblocked assignment does not use blocker or trample splits".to_string(),
            ));
        }
        let attacker_info = state
            .combat
            .as_ref()
            .and_then(|combat| {
                combat
                    .attackers
                    .iter()
                    .find(|info| info.object_id == attacker_id)
                    .cloned()
            })
            .ok_or_else(|| {
                EngineError::InvalidAction(format!(
                    "Attacker {:?} not found in combat state",
                    attacker_id
                ))
            })?;
        let damage_assignments = super::combat_damage::assign_damage_as_though_unblocked(
            state,
            &attacker_info,
            total_damage,
            trample,
        );
        if let Some(combat) = &mut state.combat {
            combat.pending_damage.extend(
                damage_assignments
                    .into_iter()
                    .map(|assignment| (attacker_id, assignment)),
            );
            combat.damage_step_index = Some(combat.damage_step_index.unwrap_or(0) + 1);
        }

        if let Some(waiting_for) = super::combat_damage::resolve_combat_damage(state, events) {
            return Ok(waiting_for);
        }
        priority::reset_priority(state);
        return Ok(WaitingFor::Priority { player });
    }

    let attacker_info = state
        .combat
        .as_ref()
        .and_then(|combat| {
            combat
                .attackers
                .iter()
                .find(|info| info.object_id == attacker_id)
        })
        .ok_or_else(|| EngineError::InvalidAction("Attacker no longer in combat".to_string()))?;
    let attack_target = attacker_info.attack_target;
    let excess_target =
        attacker_info.resolve_damage_target(state, trample == Some(TrampleKind::OverPlaneswalkers));
    let (pw_loyalty, pw_controller) =
        super::combat_damage::compute_pw_loyalty_threshold(state, attacker_info);
    // CR 506.4c + CR 510.1b: ordinary trample cannot assign excess when the
    // permanent relation has ended. Reject before any pending assignment writes.
    if (trample_damage > 0 || controller_damage > 0) && excess_target.is_none() {
        return Err(EngineError::InvalidAction(
            "No current recipient for combat damage excess".to_string(),
        ));
    }
    let expected_total =
        super::combat_damage::normal_assignment_total(total_damage, blockers, trample);
    // CR 702.19b + CR 702.19c + CR 702.19e: each nonzero excess field is a portion
    // for the recipient it resolves to now: the attacked player, planeswalker or
    // battle (or the defending player, once the attacked planeswalker has left
    // combat under trample over planeswalkers), and that planeswalker's
    // controller. A zero field assigns nothing and is no portion.
    let excess_portions = [
        (excess_target, trample_damage),
        (pw_controller.map(DamageTarget::Player), controller_damage),
    ]
    .into_iter()
    .filter(|(_, amount)| *amount > 0)
    .map(|(target, amount)| {
        target
            .map(|target| DamageAssignment { target, amount })
            .ok_or_else(|| {
                EngineError::InvalidAction(
                    "No current recipient for combat damage excess".to_string(),
                )
            })
    })
    .collect::<Result<Vec<_>, _>>()?;
    let blocker_ids: Vec<ObjectId> = blockers.iter().map(|slot| slot.blocker_id).collect();
    let division = validate_combat_damage_division(
        attacker_id,
        assignments,
        &blocker_ids,
        excess_portions,
        expected_total,
    )?;

    if (trample_damage > 0 || controller_damage > 0) && trample.is_none() {
        return Err(EngineError::InvalidAction(
            "Cannot assign trample damage without trample".to_string(),
        ));
    }

    if controller_damage > 0 {
        let is_valid = trample == Some(TrampleKind::OverPlaneswalkers)
            && pw_controller.is_some()
            && matches!(attack_target, AttackTarget::Planeswalker(_));
        if !is_valid {
            return Err(EngineError::InvalidAction(
                "Controller damage only allowed with trample over planeswalkers attacking a planeswalker".to_string(),
            ));
        }

        let loyalty_threshold = pw_loyalty.unwrap_or(0);
        if trample_damage < loyalty_threshold {
            return Err(EngineError::InvalidAction(format!(
                "Trample over planeswalkers: must assign at least {} to PW before {} to controller",
                loyalty_threshold, controller_damage
            )));
        }
    }

    // CR 702.19b: lethal-to-all-blockers is a *precondition for assigning excess
    // to the player/planeswalker/battle* — not an unconditional constraint on a
    // trampling attacker. "The attacking creature's controller need not assign
    // lethal damage to all those blocking creatures but in that case can't assign
    // any damage to the player or planeswalker it's attacking." When no excess is
    // assigned (trample_damage == 0 && controller_damage == 0), the controller may
    // divide damage freely among blockers (CR 510.1c), so the per-blocker lethal
    // minimum does not apply. Gating on actual excess is also what keeps states
    // legal where the attacker's power is less than the summed lethal of all its
    // blockers (e.g. 11 power vs six 2-toughness blockers = 12 lethal): assigning
    // lethal to every blocker is impossible, but assigning all 11 among them with
    // no trample-through is perfectly legal — and without this gate that attacker
    // would have NO legal damage assignment, deadlocking combat.
    if trample.is_some() && (trample_damage > 0 || controller_damage > 0) {
        for slot in blockers {
            // CR 510.1c + CR 702.19b: recipients are distinct (validated above),
            // so the first entry is this blocker's whole portion.
            let assigned = assignments
                .iter()
                .find(|(id, _)| *id == slot.blocker_id)
                .map(|(_, amount)| *amount)
                .unwrap_or(0);
            if assigned < slot.lethal_minimum {
                return Err(EngineError::InvalidAction(format!(
                    "Trample: blocker {:?} must receive at least {} lethal damage before excess to player",
                    slot.blocker_id, slot.lethal_minimum
                )));
            }
        }
    }

    if let Some(combat) = &mut state.combat {
        // Record exactly the validated division; a zero blocker portion deals nothing.
        combat.pending_damage.extend(
            division
                .into_iter()
                .filter(|portion| portion.amount > 0)
                .map(|portion| (attacker_id, portion)),
        );

        combat.damage_step_index = Some(combat.damage_step_index.unwrap_or(0) + 1);
    }

    if let Some(waiting_for) = super::combat_damage::resolve_combat_damage(state, events) {
        return Ok(waiting_for);
    }
    priority::reset_priority(state);
    Ok(WaitingFor::Priority { player })
}

/// CR 510.1c + CR 510.1d + CR 510.1e: validate one creature's submitted
/// combat-damage division as a whole, before anything is recorded, and return
/// it as resolved portions: the exact list the caller records, so validation
/// and recording cannot diverge. The division is the submitted `assignments`
/// (each `DamageTarget::Object` of one of `recipients`, the creatures it is
/// blocked by or blocking, none named twice) followed by `excess_portions`,
/// already keyed by the recipient each resolves to (CR 702.19b trample excess,
/// CR 702.19c planeswalker-controller excess), no two resolving to the same
/// recipient. All portions must sum, without wrapping, to `expected_total`.
/// Zero portions are legal — unlike CR 601.2d / CR 608.2d, a combat division
/// is "divided as its controller chooses" with no at-least-one rule.
fn validate_combat_damage_division(
    source: ObjectId,
    assignments: &[(ObjectId, u32)],
    recipients: &[ObjectId],
    excess_portions: Vec<DamageAssignment>,
    expected_total: u32,
) -> Result<Vec<DamageAssignment>, EngineError> {
    let assigned_total = super::ability_utils::checked_division_total(
        assignments
            .iter()
            .map(|(_, amount)| *amount)
            .chain(excess_portions.iter().map(|portion| portion.amount)),
    )
    .ok_or_else(|| {
        EngineError::InvalidAction(format!(
            "Combat damage assignment total for {source:?} overflows"
        ))
    })?;
    if assigned_total != expected_total {
        return Err(EngineError::InvalidAction(format!(
            "Combat damage assignment total {assigned_total} != expected {expected_total} for {source:?}"
        )));
    }

    let mut seen = std::collections::HashSet::with_capacity(assignments.len());
    for (recipient, _) in assignments {
        if !recipients.contains(recipient) {
            return Err(EngineError::InvalidAction(format!(
                "{recipient:?} is not a recipient of {source:?}'s combat damage"
            )));
        }
        // CR 510.1c / CR 510.1d: each recipient's portion is assigned once.
        if !seen.insert(*recipient) {
            return Err(EngineError::InvalidAction(format!(
                "Combat damage assignment from {source:?} names {recipient:?} more than once"
            )));
        }
    }
    // CR 702.19b + CR 702.19e: once the attacked planeswalker has left combat,
    // the trample excess and the controller excess both resolve to the defending
    // player, who receives one portion of the division, not one per field.
    for (index, portion) in excess_portions.iter().enumerate() {
        if excess_portions[..index]
            .iter()
            .any(|earlier| earlier.target == portion.target)
        {
            return Err(EngineError::InvalidAction(format!(
                "Combat damage assignment from {source:?} gives {:?} more than one excess portion",
                portion.target
            )));
        }
    }

    Ok(assignments
        .iter()
        .map(|&(recipient, amount)| DamageAssignment {
            target: DamageTarget::Object(recipient),
            amount,
        })
        .chain(excess_portions)
        .collect())
}

/// CR 510.1d + CR 702.22k: Record the active player's division of a banded
/// blocker's combat damage among the attackers it's blocking, then re-enter the
/// combat-damage resolver.
///
/// Validation (CR 510.1e — the total assignment is checked, not individual
/// assignments): the submitted amounts must sum, without wrapping, to the
/// blocker's combat power, every target must be an attacker the blocker is
/// actually blocking, and no attacker may be named twice. There is NO lethal
/// requirement — a blocker divides its damage freely (CR 510.1d).
///
/// This handler is the validation boundary for submitted assignments.
pub(super) fn handle_assign_blocker_damage(
    state: &mut GameState,
    _player: PlayerId,
    blocker_id: ObjectId,
    total_damage: u32,
    attackers: &[ObjectId],
    assignments: &[(ObjectId, u32)],
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    // CR 510.1d + CR 510.1e: the division must total the blocker's combat
    // power, among the attackers it blocks, each named once.
    let division = validate_combat_damage_division(
        blocker_id,
        assignments,
        attackers,
        Vec::new(),
        total_damage,
    )?;

    if let Some(combat) = &mut state.combat {
        // Record into the per-sub-step resume-skip key so the re-entered blocker
        // loop in `collect_damage_assignments` skips this blocker. A non-empty
        // entry is what the skip check keys on; mirror the auto-split bookkeeping.
        let recorded: Vec<DamageAssignment> = division
            .into_iter()
            .filter(|portion| portion.amount > 0)
            .collect();
        combat.pending_damage.extend(
            recorded
                .iter()
                .cloned()
                .map(|portion| (blocker_id, portion)),
        );
        // Guard against an all-zero division (would otherwise leave the skip key
        // empty and re-prompt forever); total_damage > 0 is guaranteed by the
        // power==0 skip in `collect_damage_assignments`, and the total-equality
        // check above ensures `recorded` is non-empty here.
        combat.damage_assignments.insert(blocker_id, recorded);
    }

    if let Some(waiting_for) = super::combat_damage::resolve_combat_damage(state, events) {
        return Ok(waiting_for);
    }
    priority::reset_priority(state);
    Ok(WaitingFor::Priority {
        player: state.active_player,
    })
}

/// CR 508.8: If no creatures are declared as attackers, skip declare blockers and combat damage steps; when the declaration triggered, the skip is decided as this step ends (CR 508.2).
///
/// This helper is intentionally asymmetric with `handle_empty_blockers`:
/// - CR 508.8 *explicitly* skips declare blockers and combat damage when there
///   are no attackers — no priority window is owed during skipped steps.
/// - CR 509.1 (handled by `handle_empty_blockers`) says the declare blockers
///   step still runs even if no blockers are declared, and CR 117.1c requires
///   AP priority during it (required for instants and CR 702.49 Ninjutsu-family
///   activations — notably Sneak, which is restricted to this step).
///
/// Do not "harmonize" the two paths: collapsing them reintroduces the Sneak bug.
pub(super) fn handle_empty_attackers(
    state: &mut GameState,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    // Nobody attacks: any staged shares are moot (the step ends with no
    // attackers — reachable only when nothing was staged, or when an
    // elimination emptied the step mid-declaration).
    state.staged_attack_declarations.clear();
    state.cached_attack_target_support = None;
    super::combat::declare_attackers(state, &[], events).map_err(EngineError::InvalidAction)?;

    let trigger_events = events.clone();
    if let Some(prompt) = settle_declaration_triggers(state, &trigger_events, events)? {
        return Ok(prompt);
    }

    Ok(turns::advance_after_empty_attackers(state, events))
}

pub(super) fn handle_empty_blockers(
    state: &mut GameState,
    player: PlayerId,
    events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    super::combat::declare_blockers_for_player(state, player, &[], events)
        .map_err(EngineError::InvalidAction)?;

    next_blocker_or_finish_declaration(state, events)
}

/// Merge per-defender `BlockersDeclared` events into a single trigger input
/// carrying every pair in declaration order (incarnations aligned). A lone
/// event passes through untouched, so single-defender games are unaffected.
fn merge_blocker_declaration_events(events: Vec<GameEvent>) -> Vec<GameEvent> {
    let declared_count = events
        .iter()
        .filter(|event| matches!(event, GameEvent::BlockersDeclared { .. }))
        .count();
    if declared_count < 2 {
        return events;
    }
    let mut assignments: Vec<(ObjectId, ObjectId)> = Vec::new();
    let mut blocker_incarnations: Vec<Option<u64>> = Vec::new();
    let mut others: Vec<GameEvent> = Vec::new();
    for event in events {
        match event {
            GameEvent::BlockersDeclared {
                assignments: pairs,
                blocker_incarnations: incarnations,
            } => {
                assignments.extend(pairs);
                blocker_incarnations.extend(incarnations);
            }
            other => others.push(other),
        }
    }
    let mut merged = vec![GameEvent::BlockersDeclared {
        assignments,
        blocker_incarnations,
    }];
    merged.extend(others);
    merged
}

/// CR 702.22h + CR 509.3: band members blocked only via propagation
/// still became blocked, so their pairs join the merged trigger input
/// alongside the explicit declaration. The union runs over the SURVIVOR
/// maps (`blocker_to_attacker`), sorted for determinism — the chosen
/// legality set (which keeps vanished blockers, CR 509.1b/509.1d) never
/// enters trigger inputs — while membership stays on the explicit
/// declared survivor pairs (placed blockers, which enter maps but never
/// declared pairs, cannot exist yet when this runs: declarations finish
/// before any post-declaration placement); per-attacker (509.3c) and
/// per-blocker (509.3a) dedup in the matchers keeps counts exact.
/// Boards without bands are untouched.
fn append_banding_propagated_trigger_pairs(state: &GameState, events: &mut [GameEvent]) {
    let Some(combat) = state.combat.as_ref() else {
        return;
    };
    if !combat.attackers.iter().any(|a| a.band_id.is_some()) {
        return;
    }
    let mut band_ids: Vec<u32> = Vec::new();
    for attacker in &combat.attackers {
        if let Some(band_id) = attacker.band_id {
            if !band_ids.contains(&band_id) {
                band_ids.push(band_id);
            }
        }
    }
    let mut propagated: Vec<(ObjectId, ObjectId)> = Vec::new();
    for band_id in band_ids {
        let members: Vec<ObjectId> = super::combat::band_members(combat, band_id)
            .into_iter()
            .map(|a| a.object_id)
            .collect();
        let mut union: Vec<ObjectId> = Vec::new();
        for (blocker, attackers) in &combat.blocker_to_attacker {
            if attackers.iter().any(|attacker| members.contains(attacker))
                && !union.contains(blocker)
            {
                union.push(*blocker);
            }
        }
        union.sort_unstable();
        if union.is_empty() {
            continue;
        }
        for &blocker in &union {
            for &member in &members {
                if !combat.declared_block_pairs.contains(&(blocker, member))
                    && !propagated.contains(&(blocker, member))
                {
                    propagated.push((blocker, member));
                }
            }
        }
    }
    if propagated.is_empty() {
        return;
    }
    propagated.sort_unstable();
    // Join the (single) merged declaration event so per-attacker and
    // per-blocker dedup see explicit and propagated pairs together.
    // Explicit pairs stay first, preserving first-assignment order.
    for event in events.iter_mut() {
        if let GameEvent::BlockersDeclared {
            assignments,
            blocker_incarnations,
        } = event
        {
            for &(blocker, attacker) in &propagated {
                assignments.push((blocker, attacker));
                blocker_incarnations
                    .push(state.objects.get(&blocker).map(|object| object.incarnation));
            }
            return;
        }
    }
}

pub(super) fn next_blocker_or_finish_declaration(
    state: &mut GameState,
    _events: &mut Vec<GameEvent>,
) -> Result<WaitingFor, EngineError> {
    if let Some(player) = super::combat::next_defending_player_to_declare_blockers(state) {
        return Ok(super::combat::build_declare_blockers_waiting_for(
            state, player,
        ));
    }

    // R3-F1: declarations are over — drop the reopen backup so no later
    // decline can rewind a finished split.
    state.block_declaration_backup = None;
    super::combat::release_pre_payment_board(state);

    // CR 509.2a + CR 802.4: After each defending player has declared blockers
    // in APNAP order, put blocker-declaration triggers on the stack before the
    // active player receives priority.
    let blocker_events = state
        .combat
        .as_mut()
        .map(|combat| std::mem::take(&mut combat.pending_blocker_declaration_events))
        .unwrap_or_default();
    // CR 509.3c + CR 805.10d: settle trigger inputs from the complete
    // declaration. Each defender's declaration is recorded (and logged) as
    // its own event, but the bare "becomes blocked" form triggers once per
    // attacker however many teammates blocked it — so the matcher sees one
    // event carrying every pair, in declaration order, with incarnations
    // aligned. Per-blocker abilities (CR 509.3d) still fire once per pair
    // from the same input.
    let mut blocker_events = merge_blocker_declaration_events(blocker_events);
    append_banding_propagated_trigger_pairs(state, &mut blocker_events);
    if let Some(prompt) = settle_declaration_triggers(state, &blocker_events, _events)? {
        return Ok(prompt);
    }

    // CR 117.1c: The active player receives priority during the declare blockers step,
    // even when no blockers were declared. Required for instants and Ninjutsu-family
    // activations (CR 702.49) — notably Sneak, which is restricted to this step.
    // CR 800.4j: the next player in turn order does when the active player has left.
    priority::reset_priority(state);
    Ok(WaitingFor::Priority {
        player: super::engine::living_priority_seat(state),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::combat::{AttackerInfo, CombatState};
    use crate::game::game_object::ObjectIncarnationRefExt;
    use crate::game::zones::create_object;
    use crate::types::ability::{StaticDefinition, TargetFilter};
    use crate::types::game_state::CombatDamageAssignmentMode;
    use crate::types::identifiers::CardId;
    use crate::types::mana::ManaCost;
    use crate::types::statics::StaticMode;

    fn setup() -> GameState {
        let mut state = GameState::new_two_player(42);
        state.turn_number = 2;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state
    }

    fn create_creature(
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
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Creature);
        obj.set_power(Some(power));
        obj.set_toughness(Some(toughness));
        obj.entered_battlefield_turn = Some(1);
        id
    }

    fn create_planeswalker(
        state: &mut GameState,
        owner: PlayerId,
        name: &str,
        loyalty: u32,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            owner,
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Planeswalker);
        // CR 306.5b: loyalty field and counter map mirror each other.
        obj.set_loyalty(Some(loyalty));
        obj.counters_mut(Reader::Outside)
            .insert(crate::types::counter::CounterType::Loyalty, loyalty);
        id
    }

    fn add_enlist_trigger(state: &mut GameState, attacker: ObjectId) {
        use crate::types::ability::{
            AbilityDefinition, AbilityKind, ObjectScope, PtValue, QuantityExpr, QuantityRef,
            TargetFilter,
        };
        use crate::types::triggers::TriggerMode;

        let pump = AbilityDefinition::new(
            AbilityKind::Spell,
            crate::types::ability::Effect::Pump {
                power: PtValue::Quantity(QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::Anaphoric,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                }),
                toughness: PtValue::Fixed(0),
                target: TargetFilter::SelfRef,
            },
        );
        let trigger = crate::types::ability::TriggerDefinition::new(TriggerMode::Enlisted)
            .valid_card(TargetFilter::SelfRef)
            .execute(pump);
        state
            .objects
            .get_mut(&attacker)
            .unwrap()
            .trigger_definitions
            .push(trigger);
        crate::types::game_state::TriggerIndex::rebuild_from_battlefield(state);
    }

    fn declare_single_enlist_attacker(state: &mut GameState, attacker: ObjectId) -> WaitingFor {
        let attacks = vec![(attacker, AttackTarget::Player(PlayerId(1)))];
        let mut events = Vec::new();
        handle_declare_attackers(state, PlayerId(0), PlayerId(0), &attacks, &[], &mut events)
            .expect("declare attackers")
    }

    /// Revert-failing perf: one complete staged submission (stage + commit)
    /// builds the attack-declaration constraints ONCE — the completion check
    /// reuses the stage's build and the commit takes the already-validated
    /// declaration through without rebuilding. Pre-fix the same submission
    /// swept the defender universe 3 times, which failed the Decision-cost
    /// perf gate (`attackable_player_sweeps` 2327 vs 1606).
    #[test]
    fn complete_staged_declaration_sweeps_defenders_once() {
        let mut state = setup();
        let attacker = create_creature(&mut state, PlayerId(0), "Attacker", 2, 2);
        let attacks = vec![(attacker, AttackTarget::Player(PlayerId(1)))];

        crate::game::perf_counters::reset();
        let mut events = Vec::new();
        handle_declare_attackers(
            &mut state,
            PlayerId(0),
            PlayerId(0),
            &attacks,
            &[],
            &mut events,
        )
        .expect("declare attackers");
        let snap = crate::game::perf_counters::snapshot();

        assert_eq!(
            snap.attackable_player_sweeps, 1,
            "one defender-universe sweep per complete submission (revert-failing: pre-fix = 3)"
        );
    }

    #[test]
    fn enlist_prompts_before_priority_and_stack() {
        let mut state = setup();
        let attacker = create_creature(&mut state, PlayerId(0), "Enlister", 2, 2);
        let helper = create_creature(&mut state, PlayerId(0), "Helper", 3, 3);
        add_enlist_trigger(&mut state, attacker);

        let waiting = declare_single_enlist_attacker(&mut state, attacker);

        assert!(
            matches!(
                waiting,
                WaitingFor::EnlistChoice {
                    attacker: id,
                    ref eligible,
                    ..
                } if id == attacker && eligible.contains(&helper)
            ),
            "declare attackers must pause for Enlist before priority, got {waiting:?}"
        );
        assert!(
            state.stack.is_empty(),
            "no Enlist trigger is stacked before the cost choice"
        );
        assert!(
            !state.objects[&helper].tapped,
            "the enlisted creature is not tapped until the Enlist choice is paid"
        );
    }

    /// CR 508.1g + CR 701.26a: a "can't become tapped" creature (e.g. one goaded
    /// by Ood Sphere's Red-Eye) can't pay the Enlist tap cost, so it must be
    /// excluded at the offer layer. Unlike attacker declaration (CR 508.1f), the
    /// enlist tap IS a cost, so the declaration exemption does not apply.
    #[test]
    fn enlist_excludes_cant_tap_creature() {
        use crate::types::statics::StaticMode;
        let mut state = setup();
        let attacker = create_creature(&mut state, PlayerId(0), "Enlister", 2, 2);
        let helper = create_creature(&mut state, PlayerId(0), "Goaded Helper", 3, 3);
        add_enlist_trigger(&mut state, attacker);

        // Reach-guard: without the restriction the helper IS an eligible target,
        // proving the exclusion below is not vacuous.
        assert!(
            enlist_eligible_targets(&state, attacker).contains(&helper),
            "plain helper must be enlist-eligible before the CantTap grant"
        );

        // Grant a printed CantTap static and re-run layers so it is active.
        {
            let obj = state.objects.get_mut(&helper).unwrap();
            let def = crate::types::ability::StaticDefinition::new(StaticMode::CantTap)
                .affected(crate::types::ability::TargetFilter::SelfRef);
            obj.static_definitions.push(def.clone());
            std::sync::Arc::make_mut(&mut obj.base_static_definitions).push(def);
        }
        crate::game::layers::evaluate_layers(&mut state);

        assert!(
            !enlist_eligible_targets(&state, attacker).contains(&helper),
            "a can't-become-tapped creature must not be offered as an Enlist target"
        );

        // The declare-attackers flow must not pause on an EnlistChoice when the
        // only helper can't become tapped, and the helper stays untapped.
        let waiting = declare_single_enlist_attacker(&mut state, attacker);
        assert!(
            !matches!(waiting, WaitingFor::EnlistChoice { .. }),
            "no Enlist prompt when the only helper can't become tapped, got {waiting:?}"
        );
        assert!(
            !state.objects[&helper].tapped,
            "the can't-become-tapped helper must remain untapped"
        );
    }

    #[test]
    fn decline_enlist_taps_nothing_and_stacks_no_linked_trigger() {
        let mut state = setup();
        let attacker = create_creature(&mut state, PlayerId(0), "Enlister", 2, 2);
        let helper = create_creature(&mut state, PlayerId(0), "Helper", 3, 3);
        add_enlist_trigger(&mut state, attacker);
        state.waiting_for = declare_single_enlist_attacker(&mut state, attacker);

        let result = crate::game::engine::apply(
            &mut state,
            PlayerId(0),
            crate::types::actions::GameAction::ChooseEnlist { target: None },
        )
        .expect("decline enlist");

        assert!(matches!(result.waiting_for, WaitingFor::Priority { .. }));
        assert!(!state.objects[&helper].tapped);
        assert!(state.stack.is_empty());
        assert!(
            !result
                .events
                .iter()
                .any(|event| matches!(event, GameEvent::CreatureEnlisted { .. })),
            "declining Enlist must not fire the linked trigger"
        );
    }

    #[test]
    fn paid_enlist_seeds_tapped_creature_lki_on_linked_trigger() {
        let mut state = setup();
        let attacker = create_creature(&mut state, PlayerId(0), "Enlister", 2, 2);
        let helper = create_creature(&mut state, PlayerId(0), "Helper", 3, 3);
        add_enlist_trigger(&mut state, attacker);
        state.waiting_for = declare_single_enlist_attacker(&mut state, attacker);

        crate::game::engine::apply(
            &mut state,
            PlayerId(0),
            crate::types::actions::GameAction::ChooseEnlist {
                target: Some(helper),
            },
        )
        .expect("pay enlist");

        let ability = match &state.stack.back().expect("Enlist trigger on stack").kind {
            crate::types::game_state::StackEntryKind::TriggeredAbility { ability, .. } => ability,
            other => panic!("expected triggered ability, got {other:?}"),
        };
        let snapshot = ability
            .effect_context_object
            .as_ref()
            .expect("Enlist trigger must carry tapped creature LKI");
        assert_eq!(snapshot.object_id, helper);
        assert_eq!(snapshot.lki.power.read(Reader::Outside), Some(3));
    }

    #[test]
    fn multiple_enlist_instances_offer_independent_choices() {
        let mut state = setup();
        let attacker = create_creature(&mut state, PlayerId(0), "Enlister", 2, 2);
        let first = create_creature(&mut state, PlayerId(0), "First Helper", 3, 3);
        let second = create_creature(&mut state, PlayerId(0), "Second Helper", 4, 4);
        add_enlist_trigger(&mut state, attacker);
        add_enlist_trigger(&mut state, attacker);
        state.waiting_for = declare_single_enlist_attacker(&mut state, attacker);

        let result = crate::game::engine::apply(
            &mut state,
            PlayerId(0),
            crate::types::actions::GameAction::ChooseEnlist {
                target: Some(first),
            },
        )
        .expect("pay first enlist");

        assert!(state.objects[&first].tapped);
        assert!(
            matches!(
                result.waiting_for,
                WaitingFor::EnlistChoice {
                    attacker: id,
                    ref eligible,
                    ..
                } if id == attacker && eligible.contains(&second) && !eligible.contains(&first)
            ),
            "second Enlist instance must offer a fresh eligible set, got {:?}",
            result.waiting_for
        );
    }

    #[test]
    fn as_though_unblocked_mode_applies_only_when_chosen() {
        let mut state = setup();
        let attacker = create_creature(&mut state, PlayerId(0), "Thorn Elemental", 5, 5);
        let blocker = create_creature(&mut state, PlayerId(1), "Wall", 0, 4);
        state.combat = Some(CombatState {
            attackers: vec![AttackerInfo::attacking_player(attacker, PlayerId(1))],
            blocker_assignments: std::iter::once((attacker, vec![blocker])).collect(),
            blocker_to_attacker: std::iter::once((blocker, vec![attacker])).collect(),
            ..Default::default()
        });
        if let Some(combat) = &mut state.combat {
            combat.attackers[0].blocked = true;
        }

        let mut events = Vec::new();
        let waiting = handle_assign_combat_damage(
            &mut state,
            PlayerId(0),
            attacker,
            5,
            &[DamageSlot {
                blocker_id: blocker,
                lethal_minimum: 4,
            }],
            &[
                CombatDamageAssignmentMode::Normal,
                CombatDamageAssignmentMode::AsThoughUnblocked,
            ],
            None,
            PlayerId(1),
            &AttackTarget::Player(PlayerId(1)),
            None,
            None,
            CombatDamageAssignmentMode::AsThoughUnblocked,
            &[],
            0,
            0,
            &mut events,
        )
        .unwrap();

        assert!(matches!(waiting, WaitingFor::Priority { .. }));
        assert_eq!(state.players[1].life, 15);
        assert_eq!(state.objects[&blocker].damage_marked(Reader::Outside), 0);
    }

    #[test]
    fn as_though_unblocked_mode_can_hit_planeswalker() {
        let mut state = setup();
        let attacker = create_creature(&mut state, PlayerId(0), "Thorn Elemental", 4, 4);
        let blocker = create_creature(&mut state, PlayerId(1), "Wall", 0, 4);
        let pw = create_planeswalker(&mut state, PlayerId(1), "Test Planeswalker", 6);
        state.combat = Some(CombatState {
            attacked_permanents: std::iter::once((
                attacker,
                crate::types::identifiers::ObjectIncarnationRef::from_object(&state.objects[&pw]),
            ))
            .collect(),
            attackers: vec![AttackerInfo::new(
                attacker,
                AttackTarget::Planeswalker(pw),
                PlayerId(1),
            )],
            blocker_assignments: std::iter::once((attacker, vec![blocker])).collect(),
            blocker_to_attacker: std::iter::once((blocker, vec![attacker])).collect(),
            ..Default::default()
        });
        if let Some(combat) = &mut state.combat {
            combat.attackers[0].blocked = true;
        }

        let mut events = Vec::new();
        let waiting = handle_assign_combat_damage(
            &mut state,
            PlayerId(0),
            attacker,
            4,
            &[DamageSlot {
                blocker_id: blocker,
                lethal_minimum: 4,
            }],
            &[
                CombatDamageAssignmentMode::Normal,
                CombatDamageAssignmentMode::AsThoughUnblocked,
            ],
            None,
            PlayerId(1),
            &AttackTarget::Planeswalker(pw),
            None,
            None,
            CombatDamageAssignmentMode::AsThoughUnblocked,
            &[],
            0,
            0,
            &mut events,
        )
        .unwrap();

        assert!(matches!(waiting, WaitingFor::Priority { .. }));
        assert_eq!(state.objects[&pw].loyalty(Reader::Outside), Some(2));
        assert_eq!(state.players[1].life, 20);
        assert_eq!(state.objects[&blocker].damage_marked(Reader::Outside), 0);
    }

    /// CR 702.19b regression: a trample attacker whose power is less than the
    /// summed lethal of all its blockers can legally assign all its damage among
    /// the blockers with zero trample-through. Reproduces the reported deadlock:
    /// an 11-power Lotleth Troll blocked by six 2-toughness Soldiers (12 lethal
    /// total). Pre-fix, the validator demanded lethal to every blocker whenever
    /// the attacker merely *had* trample, rejecting every possible assignment and
    /// leaving the combat-damage step with no legal action.
    #[test]
    fn trample_attacker_below_total_lethal_can_split_among_blockers() {
        let mut state = setup();
        let attacker = create_creature(&mut state, PlayerId(0), "Lotleth Troll", 11, 1);
        let blockers: Vec<ObjectId> = (0..6)
            .map(|_| create_creature(&mut state, PlayerId(1), "Soldier", 1, 2))
            .collect();
        state.combat = Some(CombatState {
            attackers: vec![AttackerInfo::attacking_player(attacker, PlayerId(1))],
            blocker_assignments: std::iter::once((attacker, blockers.clone())).collect(),
            blocker_to_attacker: blockers.iter().map(|&b| (b, vec![attacker])).collect(),
            ..Default::default()
        });
        if let Some(combat) = &mut state.combat {
            combat.attackers[0].blocked = true;
        }

        let damage_slots: Vec<DamageSlot> = blockers
            .iter()
            .map(|&b| DamageSlot {
                blocker_id: b,
                lethal_minimum: 2,
            })
            .collect();
        // Lethal to five blockers (10), remainder (1) to the sixth, none to player.
        let assignments: Vec<(ObjectId, u32)> = blockers
            .iter()
            .enumerate()
            .map(|(i, &b)| (b, if i < 5 { 2 } else { 1 }))
            .collect();

        let mut events = Vec::new();
        let result = handle_assign_combat_damage(
            &mut state,
            PlayerId(0),
            attacker,
            11,
            &damage_slots,
            &[CombatDamageAssignmentMode::Normal],
            Some(TrampleKind::Standard),
            PlayerId(1),
            &AttackTarget::Player(PlayerId(1)),
            None,
            None,
            CombatDamageAssignmentMode::Normal,
            &assignments,
            0,
            0,
            &mut events,
        );

        assert!(
            result.is_ok(),
            "trample attacker below total blocker lethal must have a legal \
             all-to-blockers assignment (CR 702.19b), got: {:?}",
            result
        );
        // No excess reached the defending player (trample_damage was 0).
        assert_eq!(state.players[1].life, 20);
        // The 1-damage remainder actually resolved onto the sixth blocker —
        // proving the assignment was applied, not silently dropped. It survives
        // (1 < toughness 2) while the five lethally-damaged blockers are removed
        // by SBAs (CR 704.5g), so it's the one observable post-resolution.
        assert_eq!(
            state.objects[&blockers[5]].damage_marked(Reader::Outside),
            1
        );
    }

    /// CR 702.19b guard: the lethal-to-all precondition still bites when excess
    /// *is* assigned to the player. Assigning trample-through while a blocker is
    /// under its lethal minimum must be rejected.
    #[test]
    fn trample_through_with_under_lethal_blocker_is_rejected() {
        let mut state = setup();
        let attacker = create_creature(&mut state, PlayerId(0), "Trampler", 5, 5);
        let blocker = create_creature(&mut state, PlayerId(1), "Bear", 2, 2);
        state.combat = Some(CombatState {
            attackers: vec![AttackerInfo::attacking_player(attacker, PlayerId(1))],
            blocker_assignments: std::iter::once((attacker, vec![blocker])).collect(),
            blocker_to_attacker: std::iter::once((blocker, vec![attacker])).collect(),
            ..Default::default()
        });
        if let Some(combat) = &mut state.combat {
            combat.attackers[0].blocked = true;
        }

        let mut events = Vec::new();
        let result = handle_assign_combat_damage(
            &mut state,
            PlayerId(0),
            attacker,
            5,
            &[DamageSlot {
                blocker_id: blocker,
                lethal_minimum: 2,
            }],
            &[CombatDamageAssignmentMode::Normal],
            Some(TrampleKind::Standard),
            PlayerId(1),
            &AttackTarget::Player(PlayerId(1)),
            None,
            None,
            CombatDamageAssignmentMode::Normal,
            // Only 1 to the blocker (under lethal 2), 4 tramples to player — illegal.
            &[(blocker, 1)],
            4,
            0,
            &mut events,
        );

        assert!(
            result.is_err(),
            "trample-through while a blocker is under its lethal minimum must be \
             rejected (CR 702.19b)"
        );
    }

    /// Install a Norn's-Annex-style attack-tax static on a fresh battlefield
    /// object controlled by `controller`. Mirrors the constructor used in
    /// `combat::tests::compute_attack_tax_norns_annex_phyrexian_cost` but lives
    /// here so this test module can exercise the full
    /// declare-attackers → CombatTaxPayment → handle_pay_combat_tax cycle.
    fn install_attack_tax_static(
        state: &mut GameState,
        controller: PlayerId,
        name: &str,
        cost: crate::types::mana::ManaCost,
    ) -> ObjectId {
        use crate::types::ability::{
            ControllerRef, StaticCondition, StaticDefinition, TargetFilter, TypeFilter,
            TypedFilter, UnlessPayScaling,
        };
        use crate::types::card_type::CoreType;
        use crate::types::statics::StaticMode;

        let id = create_object(
            state,
            CardId(state.next_object_id),
            controller,
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        let mut def = StaticDefinition::new(StaticMode::CantAttack)
            .affected(TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Creature],
                controller: Some(ControllerRef::Opponent),
                properties: vec![],
            }))
            .description(name.to_string());
        def.condition = Some(StaticCondition::UnlessPay {
            cost,
            scaling: UnlessPayScaling::PerAffectedCreature,
            // CR 506.3: Defender scope — these test fixtures simulate
            // Ghostly-Prison-class statics that defend the controller. Match
            // the Oracle text "Creatures can't attack you...".
            defended: Some(crate::types::triggers::AttackTargetFilter::Player),
        });
        obj.static_definitions.push(def);
        id
    }

    fn install_static_goad(
        state: &mut GameState,
        controller: PlayerId,
        target: ObjectId,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(state.next_object_id),
            controller,
            "Parasitic Impetus".to_string(),
            Zone::Battlefield,
        );
        state
            .objects
            .get_mut(&id)
            .expect("goad source exists")
            .static_definitions
            .push(
                StaticDefinition::new(StaticMode::Goaded)
                    .affected(TargetFilter::SpecificObject { id: target }),
            );
        id
    }

    /// L9-52 regression: with Norn's Annex on the battlefield, declaring
    /// attackers must yield `WaitingFor::CombatTaxPayment` (not deadlock or
    /// panic), and accepting the tax must resolve cleanly to
    /// `WaitingFor::Priority` with the attackers in combat.
    ///
    /// CR 508.1d + CR 508.1h: combat tax pause/resume.
    /// CR 202.3g + CR 107.4f: each `{W/P}` shard auto-resolves to mana when
    /// available, otherwise 2 life.
    #[test]
    fn norns_annex_attack_tax_resolves_without_deadlock_paying_mana() {
        use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};

        let mut state = setup();
        // Defender (PlayerId(1)) controls Norn's Annex.
        install_attack_tax_static(
            &mut state,
            PlayerId(1),
            "Norn's Annex",
            ManaCost::Cost {
                shards: vec![ManaCostShard::PhyrexianWhite],
                generic: 0,
            },
        );
        // Attacker has two creatures and one White mana floating.
        let a1 = create_creature(&mut state, PlayerId(0), "A1", 2, 2);
        let a2 = create_creature(&mut state, PlayerId(0), "A2", 2, 2);
        state
            .players
            .iter_mut()
            .find(|p| p.id == PlayerId(0))
            .unwrap()
            .mana_pool
            .add(ManaUnit {
                color: ManaType::White,
                source_id: ObjectId(0),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: Vec::new(),
                grants: vec![],
                expiry: None,
            });
        let life_before = state.players[0].life;

        let attacks = vec![
            (a1, AttackTarget::Player(PlayerId(1))),
            (a2, AttackTarget::Player(PlayerId(1))),
        ];

        // Step 1: declare-attackers must pause for the tax (no deadlock).
        let mut events = Vec::new();
        let waiting = handle_declare_attackers(
            &mut state,
            PlayerId(0),
            PlayerId(0),
            &attacks,
            &[],
            &mut events,
        )
        .expect("declare-attackers must yield WaitingFor::CombatTaxPayment, not error");
        let WaitingFor::CombatTaxPayment {
            player,
            total_cost,
            per_creature,
            ..
        } = waiting.clone()
        else {
            panic!("expected CombatTaxPayment, got {waiting:?}");
        };
        assert_eq!(player, PlayerId(0));
        assert_eq!(total_cost.mana_value(), 2);
        assert_eq!(per_creature.len(), 2);

        // Step 2: accepting the tax must complete the declaration.
        // Auto-decide consumes the one White mana for shard 0 and 2 life for shard 1.
        let mut events = Vec::new();
        let resumed = handle_pay_combat_tax(&mut state, waiting, true, &mut events)
            .expect("pay-combat-tax must resolve, not deadlock or error");
        assert!(
            matches!(resumed, WaitingFor::Priority { .. }),
            "post-payment WaitingFor must be Priority, got {resumed:?}"
        );
        // CR 107.4f: one shard paid with mana, one with 2 life.
        assert_eq!(
            state.players[0].life,
            life_before - 2,
            "second {{W/P}} shard auto-pays 2 life when mana exhausted"
        );
        // CR 508.1f: combat state must contain both attackers post-resume.
        let combat = state.combat.as_ref().expect("combat state present");
        assert_eq!(combat.attackers.len(), 2);
    }

    /// Class regression: same flow with a Ghostly-Prison-style `{2}` cost
    /// must remain unaffected by the Phyrexian-handling change.
    /// CR 508.1d + CR 508.1h: generic-mana attack tax.
    #[test]
    fn ghostly_prison_attack_tax_resolves_without_deadlock() {
        use crate::types::mana::{ManaCost, ManaType, ManaUnit};

        let mut state = setup();
        install_attack_tax_static(
            &mut state,
            PlayerId(1),
            "Ghostly Prison",
            ManaCost::generic(2),
        );
        let a1 = create_creature(&mut state, PlayerId(0), "A1", 2, 2);
        // Give attacker enough generic mana to pay {2}.
        for _ in 0..2 {
            state
                .players
                .iter_mut()
                .find(|p| p.id == PlayerId(0))
                .unwrap()
                .mana_pool
                .add(ManaUnit {
                    color: ManaType::Colorless,
                    source_id: ObjectId(0),
                    pip_id: crate::types::mana::ManaPipId(0),
                    supertype: None,
                    source_could_produce_two_or_more_colors: false,
                    restrictions: Vec::new(),
                    grants: vec![],
                    expiry: None,
                });
        }
        let life_before = state.players[0].life;

        let attacks = vec![(a1, AttackTarget::Player(PlayerId(1)))];
        let mut events = Vec::new();
        let waiting = handle_declare_attackers(
            &mut state,
            PlayerId(0),
            PlayerId(0),
            &attacks,
            &[],
            &mut events,
        )
        .expect("declare-attackers must yield CombatTaxPayment");
        assert!(matches!(waiting, WaitingFor::CombatTaxPayment { .. }));

        let mut events = Vec::new();
        let resumed = handle_pay_combat_tax(&mut state, waiting, true, &mut events)
            .expect("pay-combat-tax must resolve cleanly for generic-mana tax");
        assert!(matches!(resumed, WaitingFor::Priority { .. }));
        assert_eq!(
            state.players[0].life, life_before,
            "generic-mana tax must not change life total"
        );
    }

    /// CR 508.1d + CR 701.15b: A player need not pay an attack cost solely to
    /// satisfy a goad requirement. Declining Ghostly Prison's tax must therefore
    /// let the taxed goaded attacker remain undeclared and finish combat normally.
    #[test]
    fn declining_combat_tax_allows_static_goaded_attacker_to_remain_undeclared() {
        let mut state = setup();
        install_attack_tax_static(
            &mut state,
            PlayerId(1),
            "Ghostly Prison",
            ManaCost::generic(2),
        );
        let attacker = create_creature(&mut state, PlayerId(0), "Goaded Bear", 2, 2);
        install_static_goad(&mut state, PlayerId(1), attacker);

        let attacks = vec![(attacker, AttackTarget::Player(PlayerId(1)))];
        let mut events = Vec::new();
        let waiting = handle_declare_attackers(
            &mut state,
            PlayerId(0),
            PlayerId(0),
            &attacks,
            &[],
            &mut events,
        )
        .expect("attack declaration reaches the combat-tax choice");
        assert!(matches!(waiting, WaitingFor::CombatTaxPayment { .. }));

        let mut events = Vec::new();
        let resumed = handle_pay_combat_tax(&mut state, waiting, false, &mut events)
            .expect("declining a tax must not force payment to satisfy goad");

        assert!(
            !matches!(resumed, WaitingFor::CombatTaxPayment { .. }),
            "declining the tax must advance the game, got {resumed:?}"
        );
        assert!(
            state.combat.is_none(),
            "no attackers should remain in combat"
        );
        assert!(
            !state.objects[&attacker].tapped,
            "a declined attacker must remain untapped"
        );
    }

    /// CR 508.1d + Decision 2: Declining an attack tax discards the WHOLE proposal —
    /// including any untaxed attacker declared alongside the taxed one — and rebuilds
    /// a fresh `DeclareAttackers` prompt. A player is never required to pay, and the
    /// engine never silently keeps a subset of the abandoned declaration.
    ///
    /// Revert guard: the old decline path filtered only the taxed creature and
    /// committed the untaxed remainder (resuming to `Priority` with one attacker).
    /// Restoring that flips `resumed` back to `Priority` and re-commits `untaxed`.
    #[test]
    fn declining_combat_tax_discards_whole_proposal_including_untaxed() {
        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 3, 42);
        state.turn_number = 2;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        install_attack_tax_static(
            &mut state,
            PlayerId(1),
            "Ghostly Prison",
            ManaCost::generic(2),
        );
        let taxed_goaded = create_creature(&mut state, PlayerId(0), "Goaded Bear", 2, 2);
        let untaxed = create_creature(&mut state, PlayerId(0), "Untaxed Bear", 2, 2);
        install_static_goad(&mut state, PlayerId(2), taxed_goaded);

        let attacks = vec![
            (taxed_goaded, AttackTarget::Player(PlayerId(1))),
            (untaxed, AttackTarget::Player(PlayerId(2))),
        ];
        let mut events = Vec::new();
        let waiting = handle_declare_attackers(
            &mut state,
            PlayerId(0),
            PlayerId(0),
            &attacks,
            &[],
            &mut events,
        )
        .expect("attack declaration reaches the combat-tax choice");
        // Reach-guard: only the goaded creature is taxed (proves the proposal really
        // mixes a taxed and an untaxed attacker before the decline).
        let WaitingFor::CombatTaxPayment { per_creature, .. } = &waiting else {
            panic!("expected CombatTaxPayment, got {waiting:?}");
        };
        assert_eq!(per_creature.len(), 1);
        assert_eq!(per_creature[0].0, taxed_goaded);

        let mut events = Vec::new();
        let resumed = handle_pay_combat_tax(&mut state, waiting, false, &mut events)
            .expect("declining a tax must succeed without forcing payment");

        // New contract: fresh DeclareAttackers prompt, nothing committed, nothing tapped.
        assert!(
            matches!(resumed, WaitingFor::DeclareAttackers { .. }),
            "declining must rebuild a fresh DeclareAttackers prompt, got {resumed:?}"
        );
        assert!(
            state.combat.as_ref().is_none_or(|c| c.attackers.is_empty()),
            "no attacker — taxed OR untaxed — may remain committed after decline"
        );
        assert!(
            !state.objects[&taxed_goaded].tapped,
            "the taxed attacker stays untapped"
        );
        assert!(
            !state.objects[&untaxed].tapped,
            "the untaxed attacker is also discarded and stays untapped"
        );
    }
}
