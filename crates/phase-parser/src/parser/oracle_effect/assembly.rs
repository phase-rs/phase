//! Effect-chain assembly: `EffectChainIr` → `AbilityDefinition`.
//!
//! Plan 01 §6 (Unit 6): the single source-order assembly traversal lives here.
//! This module was created by relocating `lower_effect_chain_ir`'s body from
//! `lower.rs` VERBATIM (U6-A) — a byte-identical move with zero behavior change,
//! so the arena / `AssemblyEnv` / antecedent-resolution layer can be built inside
//! this file in later increments without also moving code at the same time.
//!
//! The clause-lowering helpers this traversal calls still live in `lower.rs`
//! (widened to `pub(super)` for this move); relocating them is a later increment.

use nom::branch::alt;
use nom::bytes::complete::tag;
use nom::character::complete::multispace0;
use nom::combinator::{opt, value};
use nom::sequence::preceded;
use nom::Parser;

use crate::parser::oracle_ir::ast::*;
use crate::parser::oracle_ir::effect_chain::{
    AbsorbKind, ClauseDisposition, ClauseId, ClauseIr, ClausePlacement, EffectChainIr,
    OtherwiseKind, PlayerScopeRewrite, PriorModifier, ReplaceMeaningKind, ReplicateKind,
};
use crate::parser::oracle_ir::effect_chain::{
    TokenCreationResultRead, UNPROVED_TOKEN_CREATION_RESULT,
};
use crate::parser::oracle_nom::bridge::nom_on_lower;
use crate::parser::oracle_nom::error::OracleError;
use crate::parser::oracle_nom::primitives as nom_primitives;
use crate::parser::oracle_nom::target::chain_text_mentions_chosen_object;
use crate::types::ability::{
    effect_has_stack_target_declaration, effect_variant_name, AbilityCondition, AbilityCost,
    AbilityDefinition, AbilityKind, AggregateFunction, CastFromZoneDriver, CastingPermission,
    ChoiceType, ChosenGroupId, Comparator, ControllerRef, DamageChannel, DelayedTriggerCondition,
    DigRestOrder, DigRestRemainder, DigSource, Duration, Effect, EffectOutcomeSignal, EffectScope,
    FilterProp, InstructionJoin, LibraryPosition, MultiTargetSpec, PlayerFilter, PlayerScope,
    PreventionAmount, QuantityExpr, QuantityRef, RepeatContinuation, ReturnResultId, SharedQuality,
    SharedQualityRelation, SiblingCondition, StaticCondition, SubAbilityLink, TapStateChange,
    TargetChoiceTiming, TargetFilter, TypedFilter,
};
use crate::types::game_state_kinds::TargetSelectionConstraint;
use crate::types::zones::Zone;

use super::conditions::{ability_condition_to_static_condition, no_token_created_this_way};
use super::lower::{
    append_remember_card_to_standalone_exiled_choice, apply_where_x_ability_expression,
    apply_where_x_to_latest_def, attach_alt_ability_cost_to_previous_play_from_exile,
    attach_cast_cost_modifier_to_previous_play_from_exile,
    attach_cast_cost_modifier_to_prior_cast_from_zone,
    attach_graveyard_redirect_rider_to_previous_play_from_exile,
    attach_graveyard_redirect_rider_to_prior_cast_from_zone,
    attach_graveyard_redirect_rider_to_prior_free_cast_from_zones,
    attach_graveyard_redirect_rider_to_prior_graveyard_cast_grant,
    attach_land_enters_tapped_to_previous_play_from_exile, bind_cast_of_created_card_copy,
    bind_source_antecedent_in_delayed_payload, cast_cost_modifier_rider,
    chain_references_chosen_card, clone_would_transplant_gated_referent,
    consolidate_die_and_coin_defs, definition_targets_self_source,
    effect_publishes_revealed_subject, ensure_remember_card_after_object_choice,
    exclude_created_tokens_from_other_population, exclude_this_way_cards_from_other_linked_pile,
    extract_bounded_target_multi_target, extract_exact_target_multi_target,
    extract_verb_up_to_multi_target, fold_copy_spell_gains_haste_and_quoted_grant,
    fold_deal_damage_then_prevent_into_computed_amount, fold_enters_this_way_counter_rider,
    fold_exile_resolving_rider, fold_search_choose_type_conditional_destination,
    fold_token_it_has_grants_into_token_statics, gate_other_revealed_card_on_multiplayer_reveal,
    gate_reflexive_rider_on_declined_optional_target, inherit_this_way_cause_from_antecedent,
    is_exile_until_hit_bottom_cleanup, is_land_enters_tapped_rider,
    is_linked_exile_cast_bottom_cleanup, is_stable_branch_amount, is_won_flip_count,
    multi_target_for_distribute_among, nest_whenever_this_turn_token_cleanup_delayed_trigger,
    normalize_exile_until_hit_bottom_cleanup, normalize_linked_exile_cast_bottom_cleanup,
    order_source_damage_prevention_disabled_before_its_damage,
    parse_controlled_by_different_players_target_constraint,
    parse_controlled_by_same_player_target_constraint, parse_distinct_card_types_target_constraint,
    parse_same_zone_owner_target_constraint, parse_total_target_constraint,
    patch_choose_from_zone_counter_continuation_target, patch_population_head_tap_anaphor,
    patch_self_ref_head_tap_anaphor, rebind_revealed_card_type_pronoun_to_moved_object,
    rebind_zone_changed_this_way_pronoun_to_moved_object, relink_gated_token_referent_consumers,
    relink_gated_tracked_set_consumers, resolve_populated_token_anaphors,
    resolve_populated_unsuspect_anaphors, resolve_those_tokens_anaphors,
    rewire_result_anchored_subchain, rewrite_counter_instead_target_from_antecedent,
    rewrite_else_event_context_to_stable, rewrite_else_parent_target_to_self_ref,
    rewrite_player_anaphor_targets_in_definition, rewrite_those_tokens_from_antecedent,
    rewrite_two_target_counter_chain, target_choice_timing_for_clause,
    thread_chosen_damage_source_into_oneshot_effects, timed_clause_sub_chain,
};
use super::sequence::{
    apply_clause_continuation, clause_is_dig_lookback_transparent, def_bears_retargetable_copy,
};
use super::{
    append_to_deepest_sub_ability, apply_player_scope_rewrites,
    attach_alt_cost_to_prior_cast_from_zone, attach_mana_retention_to_prior_mana,
    attach_mana_spend_permission_to_prior_cast_grant, attach_perpetual_keyword_grants,
    attach_repeat_process_keywords, attach_same_is_true_keywords,
    bind_anaphoric_damage_subject_keep_recipient, collapse_ephemeral_color_choice_mana,
    contains_explicit_tracked_set_pronoun, contains_implicit_tracked_set_pronoun,
    def_is_bare_private_peek, def_is_damage_dealer, def_is_dig_look, def_is_dig_or_mill,
    def_is_generic_effect_head, def_is_keyword_counter_placement, def_is_perpetual_keyword_grant,
    demote_unbindable_batch_aggregate, draw_object_count_filter, fold_cast_copy_of_card_defs,
    fold_per_member_token_copy_defs, has_explicit_player_target, inject_chosen_color_choice_grant,
    inject_printed_color_choice_filter, instead_override_body_mut, intrinsic_continuation_effect,
    nearest_self_move_destination, parse_spell_graveyard_replacement_rider,
    parse_spells_cast_this_way_graveyard_replacement_rider, plural_library_shuffle_recall,
    positive_parent_quality, publishes_aggregate_set_from_resolution,
    publishes_exiled_cause_at_resolution, publishes_tracked_set_from_resolution,
    rebind_plural_recall_delayed_payload_to_tracked_set, rebind_tracked_aggregate_to_chain_set,
    release_iteration_destination, resolve_difference_anaphor_in_ability,
    retarget_counter_additional_cost_to_target, rewrite_delayed_singular_recall_to_self,
    rewrite_filter_parent_to_exiled_tracked_set, rewrite_grant_parent_to_filter,
    rewrite_parent_targets_to_tracked_set, rewrite_plural_library_recall_to_tracked_set,
    rewrite_rounding_mode, rewrite_singular_battlefield_recall_to_self,
    rewrite_that_type_mana_instead, scan_contains_phrase, singular_battlefield_recall,
    stamp_delayed_returns, starts_with_plural_recall_anaphor, starts_with_plural_subject_anaphor,
    starts_with_singular_subject_anaphor, try_fold_roll_result_repeat_into_count,
    try_fold_token_repeat_into_count, wire_optional_cast_decline_fallback, PrintedColorCarrier,
    PrintedColorCarrierScope,
};

/// CR 601.2c: True when the assembled head chose one or more players at
/// announcement, including Oracle's type-less `target opponents` lowering.
fn is_multi_target_player_subject_definition(def: &AbilityDefinition) -> bool {
    def.multi_target.is_some()
        && def
            .effect
            .target_filter()
            .is_some_and(|target| match target {
                TargetFilter::Player | TargetFilter::Opponent => true,
                TargetFilter::Typed(typed) => {
                    typed.type_filters.is_empty()
                        && typed.properties.is_empty()
                        && matches!(typed.controller, Some(ControllerRef::Opponent))
                }
                _ => false,
            })
}

/// CR 701.3a + CR 303.4f: Stamp `forward_result` on a ChangeZone→Battlefield that
/// nests Attach, including when that return sits under TargetOnly (Necrotic Plague).
fn stamp_forward_result_on_battlefield_attach_return(def: &mut AbilityDefinition) {
    let nests_attach = matches!(
        def.sub_ability.as_deref().map(|s| &*s.effect),
        Some(Effect::Attach { .. })
    );
    if nests_attach
        && matches!(
            &*def.effect,
            Effect::ChangeZone {
                destination: Zone::Battlefield,
                ..
            }
        )
    {
        def.forward_result = true;
        return;
    }
    if let Some(sub) = def.sub_ability.as_mut() {
        stamp_forward_result_on_battlefield_attach_return(sub);
    }
    if let Some(else_ability) = def.else_ability.as_mut() {
        stamp_forward_result_on_battlefield_attach_return(else_ability);
    }
}

/// CR 608.2c + CR 701.3d: "attach <attachment> to <host>. … unattach it" — the
/// unattach anaphor names the object the Attach just attached, not the host
/// the earlier instructions targeted. Stamp `forward_result` on an Attach whose
/// immediate next instruction (directly or inside its delayed payload, Unexpected
/// Request's "unattach it at the beginning of the next end step") unattaches a
/// `ParentTarget`, so the runtime hands that instruction the attached object.
fn stamp_forward_result_on_attach_for_unattach_anaphor(def: &mut AbilityDefinition) {
    fn unattaches_parent_anaphor(def: &AbilityDefinition) -> bool {
        match &*def.effect {
            Effect::UnattachAll {
                attachment: TargetFilter::ParentTarget,
                ..
            } => true,
            Effect::CreateDelayedTrigger { effect, .. } => unattaches_parent_anaphor(effect),
            _ => false,
        }
    }
    if matches!(&*def.effect, Effect::Attach { .. })
        && def
            .sub_ability
            .as_deref()
            .is_some_and(unattaches_parent_anaphor)
    {
        def.forward_result = true;
    }
    if let Some(sub) = def.sub_ability.as_mut() {
        stamp_forward_result_on_attach_for_unattach_anaphor(sub);
    }
    if let Some(else_ability) = def.else_ability.as_mut() {
        stamp_forward_result_on_attach_for_unattach_anaphor(else_ability);
    }
}

/// CR 608.2c: A bare verb after a multi-target player subject continues that
/// subject. A printed player subject (especially `you`) starts an independent
/// actor-relative instruction instead.
fn has_implicit_player_subject_continuation(source: &str) -> bool {
    let lower = source.to_ascii_lowercase();
    nom_on_lower(source, &lower, |input| {
        value(
            (),
            preceded(
                multispace0,
                alt((
                    tag::<_, _, OracleError<'_>>("you "),
                    tag("target "),
                    tag("each "),
                    tag("that "),
                    tag("those "),
                    tag("the "),
                    tag("a player "),
                    tag("an opponent "),
                    tag("players "),
                    tag("opponents "),
                    tag("it "),
                    tag("they "),
                )),
            ),
        )
        .parse(input)
    })
    .is_none()
}

// ===========================================================================
// AssemblyEnv (Plan 01 §6, U6-B1) — emit-time provenance + role registries
// ===========================================================================
//
// WRITE-ONLY THIS INCREMENT. Nothing reads these registries yet; the handlers
// still bind their antecedents positionally (`defs.last_mut()`, backward scans).
// U6-C flips the consumers over. Keeping population and consumption in separate
// commits means a bisect can never land on the bookkeeping.
//
// The shape here is dictated by the U6 `defs` audit:
//
//  * `origin` is `Option<ClauseId>`, NOT `ClauseId`. `apply_clause_continuation`
//    pushes nodes of its own (`sequence.rs` — e.g. the `SearchDestination`
//    `ChangeZone`), and those nodes belong to no clause. `FoldSearchIntoElse`
//    binds to exactly such a node, which is why a `ClauseId`-only arena key is
//    insufficient (audit §2). `origin: None` is that case, made concrete.
//
//  * Registries are recomputed against the CURRENT `defs` after every mutation
//    region, because `defs` is a `Vec` that handlers `pop()` and `mem::take()`.
//    Any index-keyed reference into it is invalidated by the next handler. That
//    fragility is not incidental — it is the argument for U6-C's stable arena
//    ids, and it is why these are recomputed rather than cached by index.
//
//  * These registries observe only TOP-LEVEL `defs` entries. Three of the real
//    consumers (`attach_alt_cost_to_prior_cast_from_zone`,
//    `attach_mana_retention_to_prior_mana`,
//    `find_prev_play_from_exile_permission_mut`) recurse INTO `sub_ability`
//    trees for the first node whose slot is still vacant (audit §6). They cannot
//    be served by a top-level registry at all — that is the node-granularity
//    decision U6-C must make first.

/// How a node in `defs` came to exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NodeRole {
    /// Emitted by a clause body on the normal (`Emit`) path.
    Primary,
    /// Built by a disposition handler out of a clause.
    HandlerProduct,
    /// Pushed by `apply_clause_continuation` — belongs to NO clause (audit §2).
    ContinuationProduct,
    /// Provenance lost because a continuation restructured `defs` in place
    /// (e.g. the Birthing Ritual `DigFromAmong` rebuild). Recorded honestly
    /// rather than guessed.
    Unknown,
}

// Written every clause, read in U6-C when the handlers bind by antecedent.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
struct NodeProvenance {
    /// `None` for continuation-pushed nodes — the audit's key finding.
    origin: Option<ClauseId>,
    role: NodeRole,
}

/// A registered antecedent: where it currently sits in `defs`, and where it came from.
// Written every clause, read in U6-C when the handlers bind by antecedent.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
struct NodeRef {
    index: usize,
    provenance: NodeProvenance,
}

// ---------------------------------------------------------------------------
// Arena (U6-C1) — DUAL-RUN, READ BY NOTHING
// ---------------------------------------------------------------------------
//
// Built and maintained alongside `defs`, which remains the sole source of truth
// for output. C1 is therefore a provable no-op: the arena cannot affect a single
// byte of the assembled `AbilityDefinition`. C2+ move the handlers over to it.
//
// What C1 exists to establish:
//  * `NodeId` is a STABLE, never-reused identity that survives `pop()` and
//    `mem::take()` — the ops that invalidate any index-keyed reference (the
//    reason U6-B1's registries had to be recomputed after every mutation).
//  * A node that leaves top-level `defs` is not deleted. It is `Absorbed { into }`
//    — nested under a known parent. Design §2.2: a node
//    can migrate OUT of the node-set (nested by a handler, or wrapped into an
//    `Effect` payload), and a registry that later binds to such a node would
//    mutate a def that is no longer in the output. That must be a typed state,
//    not an invariant we hope holds.

/// Stable identity for an assembled node. NOT a `defs` index — indices are
/// invalidated by the very next `pop()`/`mem::take()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct NodeId(u32);

/// Where a node stands relative to top-level `defs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeStatus {
    /// Present in `defs` right now.
    Live,
    /// No longer top-level: nested under `into` (as its `sub_ability`/`else_ability`)
    /// by a handler that popped it and pushed its replacement.
    Absorbed { into: NodeId },
}

#[allow(dead_code)]
#[derive(Debug)]
struct ArenaNode {
    prov: NodeProvenance,
    status: NodeStatus,
    /// Identity witness, stamped ONCE at birth — see [`def_witness`].
    witness: DefWitness,
}

/// A def's identity, as something `assert_mirrors` can actually compare against
/// `defs` — the heap address of its boxed `Effect`.
///
/// This is the only witness available that is invariant under exactly the
/// operations assembly performs on a def that SURVIVES, and variant under the one
/// that creates a new def:
///
///  * `Vec::remove` / `pop` / `push` / `mem::take` move the `AbilityDefinition`
///    struct, but never the pointee of its `Box<Effect>`.
///  * The in-place effect rewrites (`*previous.effect = Effect::ExileTop { .. }`,
///    `sequence.rs`) overwrite the pointee's CONTENTS, not its address — so a
///    witness survives them, exactly as `NodeId` claims identity does.
///  * A genuinely new def (`AbilityDefinition::new`) allocates a new `Box`, so it
///    gets a new witness — which is the correct outcome: it also gets a new id.
///
/// It is stamped when the node is created and NEVER re-stamped. Re-deriving it
/// from `defs` on every `observe` would make the mirror assert compare `defs`
/// against itself — a tautology, which is the defect this exists to remove.
///
/// The one way an address could lie is ABA: a def is dropped, its `Box` freed, and
/// a later def allocated at the same address. It cannot produce a false green here,
/// because the asserts only ever compare witnesses of defs that are still ALIVE —
/// a node in `order` (its def is in `defs`) or an `Absorbed` node (its def was
/// MOVED into a parent's `sub_ability`/`else_ability`, so its `Box` is not freed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DefWitness(usize);

fn def_witness(def: &AbilityDefinition) -> DefWitness {
    DefWitness(std::ptr::from_ref(&*def.effect) as usize)
}

/// Stable-id mirror of `defs`. `order` is the live top-level sequence; it is the
/// ONLY positional truth in the arena, and it is append-only in the sense that
/// matters (a node leaving `order` keeps its id and gains a terminal status).
#[allow(dead_code)]
#[derive(Debug, Default)]
struct Arena {
    nodes: Vec<ArenaNode>,
    order: Vec<NodeId>,
    /// Nodes popped out of `order` this clause, awaiting classification by `settle`.
    detached: Vec<NodeId>,
}

impl Arena {
    fn node(&self, id: NodeId) -> &ArenaNode {
        &self.nodes[id.0 as usize]
    }

    fn push_new(
        &mut self,
        origin: Option<ClauseId>,
        role: NodeRole,
        witness: DefWitness,
    ) -> NodeId {
        let id = NodeId(self.nodes.len() as u32);
        self.nodes.push(ArenaNode {
            prov: NodeProvenance { origin, role },
            status: NodeStatus::Live,
            witness,
        });
        self.order.push(id);
        id
    }

    /// Return a MOVED def to top-level under its ORIGINAL `NodeId`.
    ///
    /// Identity tracks the def, not its position (U6-C2 ruling). A def that
    /// survives into the output keeps its id even when re-parented or moved by
    /// `mem::take`; only a genuinely NEW def gets a fresh id. Otherwise a binding
    /// taken against that node before the move would silently resolve to nothing —
    /// or to a *different* node — which is exactly the silent-no-op class
    /// `Absorbed { into }` exists to prevent (it already means "same node, now
    /// nested"; identity churn on re-parenting would contradict that model).
    ///
    /// Used by the two handlers that pop a def and push *that same def* back:
    /// `Instead` (root = `chain_defs.remove(0)`, moved) and
    /// `ModifyPrior::EntersTappedAttacking` (`patched` IS the popped def, mutated).
    fn reinstate(&mut self, id: NodeId) {
        self.detached.retain(|d| *d != id);
        self.nodes[id.0 as usize].status = NodeStatus::Live;
        self.order.push(id);
    }

    /// The id currently at top-level position `index`, if any.
    pub(super) fn id_at(&self, index: usize) -> Option<NodeId> {
        self.order.get(index).copied()
    }

    /// Every top-level id AFTER position `index`. `Instead` nests the defs that follow
    /// its base (`defs[index]`) into that base and must name it as their parent, so
    /// it needs exactly this set.
    fn ids_after(&self, index: usize) -> Vec<NodeId> {
        self.order.iter().skip(index + 1).copied().collect()
    }

    /// Provenance of the node currently at top-level `index` — the SINGLE store.
    ///
    /// There used to be a SECOND, positional one (`AssemblyEnv::prov`), kept in step
    /// by `observe` with `truncate` + re-push. `reinstate` preserved identity in the
    /// arena's store — but `refresh`, which builds ALL role membership, read the
    /// POSITIONAL one. So the identity machinery was faithfully maintaining a store
    /// that role membership never consulted, and the two silently disagreed after
    /// any move: `Instead` re-stamped `prov[0]` with the OVERRIDE clause's id while
    /// the arena still (correctly) held clause 0's. Keying provenance to identity in
    /// one place removes the disagreement CLASS, not just its instances.
    fn prov_at(&self, index: usize) -> Option<NodeProvenance> {
        self.order.get(index).map(|id| self.node(*id).prov)
    }

    /// Mirror a MID-VECTOR removal (`defs.remove(index)`).
    ///
    /// `sync_len` can only shrink from the TAIL — it `pop()`s `order`, and `observe`
    /// documents that precondition in its own doc comment. Mirroring a mid-vector
    /// `defs.remove(i)` with a tail pop keeps `order.len()` exactly right while
    /// detaching the WRONG node and silently renaming every node from `i` onward.
    /// A removal is a different operation from a truncation, so it gets its own
    /// primitive rather than being approximated by one.
    fn remove_at(&mut self, index: usize) -> NodeId {
        let id = self.order.remove(index);
        self.detached.push(id);
        id
    }

    /// Record that `id` was nested INTO `parent` by the handler that moved it.
    ///
    /// `settle` otherwise INFERS the parent as `order.last()`. That inference holds
    /// only when the handler pushes its replacement and nothing else. A handler that
    /// ALSO runs an intrinsic continuation pushes a node after the real parent, and
    /// the inference then names the continuation's node. A site that knows its parent
    /// states it; emission order is not a parenthood oracle.
    fn absorb(&mut self, id: NodeId, parent: NodeId) {
        self.detached.retain(|d| *d != id);
        self.nodes[id.0 as usize].status = NodeStatus::Absorbed { into: parent };
    }

    /// Mirror a `defs` length change we cannot hook from inside (helper-driven
    /// pushes in `apply_clause_continuation` / `attach_repeat_process_keywords`,
    /// and every handler pop). Ids are issued, never recycled.
    fn sync_len(&mut self, defs: &[AbilityDefinition], origin: Option<ClauseId>, role: NodeRole) {
        while self.order.len() > defs.len() {
            let id = self
                .order
                .pop()
                .expect("order non-empty while longer than defs");
            self.detached.push(id);
        }
        while self.order.len() < defs.len() {
            // The node being created IS `defs[order.len()]` — stamp its witness at
            // birth, from the def it actually mirrors. Never re-stamp an existing
            // node: a witness re-derived from `defs` would make `assert_mirrors`
            // compare `defs` against itself.
            let witness = def_witness(&defs[self.order.len()]);
            self.push_new(origin, role, witness);
        }
    }

    /// End of a clause: every def this clause detached must have been RESOLVED.
    ///
    /// A handler that removes a def from `defs` has to say where it went — `absorb`
    /// when it nests the def under another, `reinstate` when it returns the def to
    /// top-level. All four Phase-1 shrink sites do: `EntersTappedAttacking` and
    /// `Instead` reinstate; `DigAlt`, `Instead` and `FoldSearchIntoElse` absorb.
    ///
    /// U6-0c marked whatever was still detached here as `Dropped`. That was a
    /// REINTRODUCED SILENT LIE, and it is the reason this asserts instead. The
    /// parenthood assert SKIPS `Dropped` nodes — nothing to check, the def left the
    /// output — so a future handler that detaches a def, nests it, and forgets to
    /// `absorb` would be recorded as "removed from the output" and quietly accepted.
    /// The arena would hold the wrong model and no assert would object: exactly the
    /// class of defect U6-0 exists to delete, reintroduced by the fix for it.
    ///
    /// So `Dropped` is gone. A node is `Live` or `Absorbed`, and "the handler never
    /// said" is a failure, not a third state.
    fn settle(&mut self) {
        debug_assert!(
            self.detached.is_empty(),
            "arena/defs divergence: a detached node was never absorbed or reinstated — \
             the handler that removed it from `defs` did not say where it went"
        );
        self.detached.clear();
    }

    /// Follow an `Absorbed` chain up to the LIVE top-level node that still holds this
    /// node in its tree, and return that node's index in `defs`.
    fn live_root_index(&self, id: NodeId) -> Option<usize> {
        let mut cursor = id;
        // Bounded by the node count: a parent is always an EXISTING node, so a chain
        // that has not terminated within `nodes.len()` hops must contain a cycle.
        for _ in 0..=self.nodes.len() {
            match self.node(cursor).status {
                NodeStatus::Live => return self.order.iter().position(|o| *o == cursor),
                NodeStatus::Absorbed { into } => cursor = into,
            }
        }
        // A cycle looks unconstructible (`absorb` is only ever called with a parent
        // that is Live at the time), but it must not FAIL QUIET: returning `None` here
        // would make the absorbed-parenthood assert pass VACUOUSLY for this node —
        // a self-inflicted false green of exactly the kind U6-0 exists to remove.
        unreachable!("arena: `Absorbed` chain contains a cycle — parenthood is corrupt")
    }

    /// The arena's LIVE nodes correspond 1:1 to `defs` — *by identity*, not merely
    /// by count.
    ///
    /// `debug_assert` so it is free in release but active in the entire test suite
    /// and the full-pool corpus sweep. A divergence here is a finding, not a nit:
    /// it means the arena does not model what assembly actually does.
    ///
    /// **Why this takes `&[AbilityDefinition]` and not `defs_len`.** The four count
    /// and status asserts below are all maintained by the same two writes that
    /// establish them (`sync_len` reconciles `order.len()` TO `defs_len`, then the
    /// assert compares them; `settle` drains `detached`, then asserts it is empty).
    /// They cannot fail by construction — they prove the assert is *wired*, never
    /// that it can *discriminate a wrong model*. Two real modelling defects shipped
    /// underneath them. The two asserts that follow compare the arena against
    /// `defs` and against the output tree, so a wrong model has something to be
    /// wrong ABOUT.
    fn assert_mirrors(&self, defs: &[AbilityDefinition]) {
        debug_assert_eq!(
            self.order.len(),
            defs.len(),
            "arena/defs divergence: live node count != defs len"
        );
        debug_assert!(
            self.detached.is_empty(),
            "arena/defs divergence: detached nodes left unclassified"
        );
        debug_assert!(
            self.order
                .iter()
                .all(|id| matches!(self.node(*id).status, NodeStatus::Live)),
            "arena/defs divergence: a non-Live node is in `order`"
        );
        // Live-by-status and live-by-`order` are the same SET. Counting is O(n) rather
        // than the O(nodes x order) `contains`-in-a-loop it replaces — and this assert
        // is LIVE in the full-pool export (`[profile.tool] inherits = "dev"`).
        //
        // Precisely: standalone, the count is INCOMPARABLE to the membership scan, not
        // stronger. It catches a duplicate id in `order` (which inflates the length)
        // that a `contains` scan waves through; it is blind to a duplicate that is
        // exactly compensated by an orphaned Live node. That blind spot is covered —
        // the identity assert below pins `order[i]` to `defs[i]` by witness, and an
        // orphan cannot survive it. The SET of asserts is what holds, not this line.
        debug_assert_eq!(
            self.nodes
                .iter()
                .filter(|n| matches!(n.status, NodeStatus::Live))
                .count(),
            self.order.len(),
            "arena/defs divergence: Live status and `order` membership disagree"
        );

        // IDENTITY, not count: `order[i]` must still name the def that is ACTUALLY
        // at `defs[i]`. A `defs` mutation mirrored by the WRONG arena op — a
        // mid-vector `Vec::remove` mirrored by `sync_len`'s tail `pop` — keeps every
        // count above perfectly balanced while silently renaming every node from the
        // removal point on. This is the assert that notices.
        debug_assert!(
            self.order
                .iter()
                .zip(defs)
                .all(|(id, def)| self.node(*id).witness == def_witness(def)),
            "arena/defs divergence: `order` names a different def than `defs` holds \
             at that index — a `defs` mutation was mirrored by the wrong arena op"
        );

        // `Absorbed { into }` is a CLAIM about the output tree, and the claim is
        // checkable: the absorbed def must actually BE somewhere inside the tree of
        // the node it names. `settle` INFERS that parent from emission order
        // (`order.last()`), which is a guess — a handler that pushes anything AFTER
        // its real parent (an intrinsic continuation, say) makes the guess wrong.
        // This is the assert that catches an inferred parent being the wrong one.
        debug_assert!(
            self.nodes.iter().all(|n| match n.status {
                NodeStatus::Absorbed { into } => self
                    .live_root_index(into)
                    .is_none_or(|i| def_tree_contains(&defs[i], n.witness)),
                NodeStatus::Live => true,
            }),
            "arena/defs divergence: an `Absorbed {{ into }}` node is not anywhere \
             inside the tree of the parent it names — the parent was inferred, wrongly"
        );
    }
}

/// Is a def with this witness anywhere in `def`'s tree? Walks the slots a
/// handler can nest an absorbed node into, including a delayed trigger payload.
///
/// `AbilityDefinition` has a THIRD nested-def slot — `mode_abilities` — and it is
/// excluded deliberately, not by oversight: assembly never writes it (verified; the
/// parser only ever reads/iterates it), so no absorbed node can land there. If a
/// future handler does nest into it, this walk will fail to find the node and the
/// absorbed-parenthood assert goes RED — the safe direction, and the signal to add
/// the slot here rather than a silent pass.
fn def_tree_contains(def: &AbilityDefinition, witness: DefWitness) -> bool {
    if def_witness(def) == witness {
        return true;
    }
    // CR 603.7: a delayed trigger's payload is a DEFINITION held inside the
    // effect, not in `sub_ability`/`else_ability`.
    // `relocate_clause_defs_into_delayed_payload` is the first handler to absorb
    // a node into that slot, so the walk must descend into it — otherwise the
    // absorbed-parenthood assert reports "wrong parent" for a node whose parent
    // is exactly right, on every relocated continuation.
    if let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect {
        if def_tree_contains(effect, witness) {
            return true;
        }
    }
    [def.sub_ability.as_deref(), def.else_ability.as_deref()]
        .into_iter()
        .flatten()
        .any(|child| def_tree_contains(child, witness))
}

/// CR 603.7: a clause whose lowered definitions must move into an earlier delayed
/// trigger payload. Recorded during the clause loop and executed afterwards.
///
/// `[base, end)` is over `defs` as the loop leaves it. Pending ranges are
/// disjoint and strictly increasing because each base is recorded before the
/// clause extends `defs`, and each end after its intrinsic continuation runs.
struct PendingRelocation {
    base: usize,
    end: usize,
}

/// CR 603.7: the delayed-trigger wrapper immediately preceding `[base, end)`,
/// or `None` when the assembled definitions do not support a safe relocation.
///
/// The shared receiver makes the refusal path structurally mutation-free: the
/// caller cannot drain `defs` until this predicate has accepted the range.
fn relocation_antecedent(defs: &[AbilityDefinition], base: usize, end: usize) -> Option<usize> {
    if base == 0 || end <= base || end > defs.len() {
        return None;
    }
    let antecedent = base - 1;
    matches!(
        &*defs[antecedent].effect,
        Effect::CreateDelayedTrigger { .. }
    )
    .then_some(antecedent)
}

/// CR 603.7 + CR 608.2c: move `[base, end)` into the delayed payload it
/// continues. On refusal, mutate nothing and retain the prior sibling layout.
///
/// Moved definitions are appended in printed order. `sub_link` is deliberately
/// not rewritten: its stamped boundary is the CR 608.2c ordering signal, and a
/// `ContinuationStep` rewrite could make an optional first continuation swallow
/// the next. `absorb_last_created_riders` stamps `sub_link` for its own distinct
/// same-chain rider operation; that idiom authorizes only this mover's `kind`
/// normalization, never a `sub_link` change here.
fn relocate_clause_defs_into_delayed_payload(
    defs: &mut Vec<AbilityDefinition>,
    base: usize,
    end: usize,
    continuation_kind: AbilityKind,
    env: &mut AssemblyEnv,
) -> bool {
    let Some(antecedent) = relocation_antecedent(defs, base, end) else {
        return false;
    };

    // Capture every identity before removal. `antecedent < base`, but that index
    // relationship is an implementation fact, not a substitute for the contract.
    let parent_id = env
        .node_id_at(antecedent)
        .expect("a valid antecedent is mirrored by the arena");
    let count = end - base;
    let mut moved_ids: Vec<NodeId> = Vec::with_capacity(count);
    let mut moved: Vec<AbilityDefinition> = Vec::with_capacity(count);
    for _ in 0..count {
        // Mid-vector removal: later clause definitions can follow this range, so
        // `sync_len` would pop the wrong arena node. Repeating at `base` preserves
        // the printed order in `moved`.
        moved_ids.push(env.arena.remove_at(base));
        moved.push(defs.remove(base));
    }

    let Effect::CreateDelayedTrigger { effect, .. } = defs[antecedent].effect.as_mut() else {
        unreachable!(
            "the accepted antecedent remains a delayed trigger because every removal is after it"
        )
    };
    for mut def in moved {
        // CR 113.3b: a relocated continuation has no activation cost and resolves
        // as part of the delayed ability. The Phase-2 fold normalizes ordinary
        // sub-abilities to `continuation_kind`, but this definition leaves `defs`
        // before that fold, so normalize it here. Do not stamp the payload head.
        def.kind = continuation_kind;
        append_to_deepest_sub_ability(effect, Some(Box::new(def)));
    }

    // Name the parent explicitly: `settle` would infer `order.last()`, which is
    // not necessarily the delayed-trigger wrapper after later clauses emitted.
    for id in moved_ids {
        env.arena.absorb(id, parent_id);
    }
    true
}

/// Emit-time facts about the chain assembled so far.
//
// Fields are populated but not yet read (U6-C consumes them); `dead_code` is
// expected and intentional for exactly one increment.
#[allow(dead_code)]
#[derive(Debug, Default)]
pub(super) struct AssemblyEnv {
    /// U6-C1 arena. Maintained in lockstep with `defs`, and the SINGLE authority for
    /// node identity and provenance — see `Arena::prov_at`.
    arena: Arena,
    player_choices: Vec<ChoiceCandidate>,
    number_ranges: Vec<ChoiceCandidate>,
    /// "Look at the top N"-class antecedent (`Dig`/`Mill`/`RevealUntil`) — the
    /// node `RestDestination` / `DigFromAmong` continuations scan backward for.
    last_dig: Option<NodeRef>,
    /// `Destroy`/`DestroyAll` — the `CantRegenerate` rider's antecedent.
    last_destroy_like: Option<NodeRef>,
    last_cast_from_zone: Option<NodeRef>,
    last_mana: Option<NodeRef>,
    last_play_from_exile: Option<NodeRef>,
    /// A node whose `condition` is ACTUALLY set — see `refresh` for why this is
    /// read off the built def and never off `ClauseIr::condition`.
    last_conditional: Option<NodeRef>,
    /// An "any player may" head (`optional_for`) — `BranchOtherwise`'s fallback antecedent.
    last_optional_for: Option<NodeRef>,
    /// The continuation-pushed search-destination `ChangeZone` that
    /// `FoldSearchIntoElse` folds into its `else_ability`.
    last_search_destination: Option<NodeRef>,

    // ---- U6-C2 binding registries -------------------------------------------
    // Lists, not single slots: a guarded selector may have to walk PAST a
    // candidate that fails its guard. `BranchOtherwise`'s fallback scan does
    // exactly that (`optional_for.is_some() && sub_ability.is_none()` — the
    // nearest optional head may already have a sub, in which case the live scan
    // keeps going). A "last only" registry cannot reproduce that, so the walk is
    // over a typed candidate list — never over the output tree.
    /// Every top-level node whose `condition` is actually set, in emission order.
    conditional_nodes: Vec<usize>,
    /// Every top-level "any player may" head, in emission order.
    optional_head_nodes: Vec<usize>,
    /// Every continuation-pushed search-destination `ChangeZone`, in emission order.
    search_destination_nodes: Vec<usize>,
    /// Every `Dig`/`RevealUntil` node (the `RestDestination` patchable set).
    dig_or_reveal_until_nodes: Vec<usize>,
    /// Every `Destroy`/`DestroyAll` node — including those nested inside a
    /// `CreateDelayedTrigger` wrapper (Merieke Ri Berit) — that forms the
    /// can't-be-regenerated antecedent set (see `effect_wraps_destroy_like`).
    destroy_like_nodes: Vec<usize>,
    /// Every node already carrying a face-down profile (CR 708.2a spec antecedent).
    face_down_profile_nodes: Vec<usize>,
}

#[derive(Debug, Clone, Copy)]
struct ChoiceCandidate {
    id: NodeId,
    aggregate: Option<AggregateFunction>,
}

#[derive(Debug, Clone, Copy)]
enum ChosenNumberUse {
    ChosenPlayer(u8),
    LoneAdjacentRange,
}

/// Which antecedent a handler is binding to. Point selectors only (U6-C2);
/// the range selector lands in C3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AntecedentSelector {
    /// The most recently emitted top-level node ("the prior def").
    LastEmitted,
    /// The FIRST emitted node. `Instead` alone binds this — CR 608.2c: the
    /// override replaces the first printed instruction. Do not unify with `Last*`.
    FirstEmitted,
    /// The most recent node registered under a role, walking back past any
    /// candidate that fails the guard.
    LastWithRole(AntecedentRole),
    /// **EVERY node registered under a role** — the one FAN-OUT binding in the
    /// assembler. Bound with [`AssemblyEnv::resolve_all`]; [`AssemblyEnv::resolve`]
    /// rejects it, because a point binding cannot express it.
    ///
    /// Grammatical class, not a card: a PLURAL quantifier ("you may choose new
    /// targets for the copIES") scopes over the SELECTOR, not merely over the
    /// mutation the selected node undergoes. When the things it quantifies over land
    /// in SIBLING defs — Banish into Fable's two conditional copies, Ulalek's
    /// spells-then-abilities pair — a `LastWithRole` binding reaches only the last of
    /// them and every earlier one silently keeps its original targets (CR 707.10c).
    ///
    /// Membership is the SAME predicate/registry split as `LastWithRole` (see
    /// `live_role_predicate`) — this selector changes only how many candidates are
    /// taken, never which nodes qualify. That is deliberate: a fan-out whose
    /// membership drifted from the point selector's would be a second, undeclared
    /// role.
    ///
    /// Note the SWALLOW trap that haunts `LastWithRole` does NOT apply here, and the
    /// direction is worth stating: `LastWithRole` STOPS the walk at the node it binds,
    /// so an over-generous role hides a real antecedent further back. A fan-out never
    /// stops, so an extra member cannot hide an earlier one. The exposure is the
    /// MIRROR risk — patching a node that should have been left alone — which is why
    /// the plural clause must only be bound to defs emitted BEFORE it. That holds by
    /// construction: continuations are applied in SOURCE ORDER as clauses stream, so
    /// `defs` at binding time contains exactly the copies already stated (a later
    /// mode's copy — Choreographed Sparks' retarget-less mode 2 — does not exist yet).
    AllWithRole(AntecedentRole),
    /// A node pushed by a continuation rather than a clause body — it has NO
    /// `ClauseId` (audit §2), so it can only be named by role + provenance.
    ContinuationProduct(ContinuationRole),
    /// **A lookback-transparent intervening clause between an anchor and its
    /// dependent** — the one RANGE binding in the assembler.
    ///
    /// Grammatical class, not a card: a dependent clause binds back to an anchor
    /// (e.g. a "look at the top N" `Dig`), but a *transparent* clause may sit
    /// BETWEEN them in written order — one the dependent looks straight through.
    /// The dependent must therefore find the first qualifying clause emitted
    /// AFTER the anchor, not simply the previous def. CR 608.2c: instructions are
    /// followed in written order, so the intervening clause is real and ordered,
    /// not noise to be skipped.
    ///
    /// Resolved over `order` (append-only EMISSION provenance) — never over the
    /// output tree, so the no-recursive-inspection rule holds. Unlike every other
    /// selector this walks FORWARD from the anchor and takes the FIRST match.
    ///
    /// Full-pool hit count: **2 of 35,034 cards** (measured, not estimated).
    /// Birthing Ritual is an instance of the class, not its name. A two-card
    /// selector is accepted KNOWINGLY: the alternative is leaving a raw positional
    /// scan in the assembler, which reintroduces exactly the coupling U6 removes.
    Between { anchor: NodeId },
    /// The node a clause body emitted, named by the parser's declared antecedent
    /// `ClauseId` (CR 608.2c). Resolved over emission provenance, never by a
    /// shape search of the output: the parser has already said which clause.
    Clause(ClauseId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AntecedentRole {
    /// `condition` actually set on the built def (never read off `ClauseIr`).
    Conditional,
    /// An "any player may" head (`optional_for`).
    OptionalHead,
    /// A `Dig` or `RevealUntil` — the set `patch_rest_destination_recursively`
    /// can patch, which a `RestDestination` ("put the rest ...") clause binds back
    /// to. Deliberately a DIFFERENT set from `DigOrMill`.
    DigOrRevealUntil,
    /// A `Destroy` or `DestroyAll` — the antecedent of a "can't be regenerated"
    /// rider, which may be non-adjacent (Kirtar's Wrath puts a Token between them)
    /// and may be nested inside a `CreateDelayedTrigger` wrapper (Merieke Ri
    /// Berit's leaves-battlefield/becomes-untapped delayed destroy).
    DestroyLike,
    /// A move/manifest/turn-face-down node that ALREADY carries a face-down
    /// profile — the antecedent a "They're N/M ... creatures." spec refines
    /// (CR 708.2a). "Already carries one" is the binding condition itself, not a
    /// guard: a node with no profile is not this antecedent at all.
    FaceDownProfileHolder,
    /// A `Dig` or `Mill` — the "look at / mill N cards" anchor a `DigFromAmong`
    /// continuation binds back to.
    ///
    /// NOTE the set is deliberately NARROWER than the `last_dig` registry, which
    /// is a `Dig|Mill|RevealUntil` union. The two consumers want DIFFERENT sets
    /// (`RestDestination` wants `Dig|RevealUntil`), so a shared union registry
    /// would mis-bind. Roles name a set, not a vibe.
    DigOrMill,

    // ---- U6-C5 LIVE roles ---------------------------------------------------
    // Membership is recomputed from `defs` on every `resolve` (see
    // `live_role_predicate`), never cached in a registry.
    /// A `GenericEffect` head — the template a "The same is true for <keywords>"
    /// continuation replicates its first `StaticDefinition` from (CR 702).
    ///
    /// Membership is the EFFECT VARIANT ALONE. It deliberately does NOT require a
    /// non-empty `static_abilities`: the pre-arena scan stopped (`return`) at the
    /// first `GenericEffect` from the back and gave up when it carried no statics —
    /// it did NOT keep walking to an earlier one. Narrowing the role to "has a
    /// static" would resume that walk and bind a DIFFERENT def. The empty case is
    /// the mutator's bail, not the role's filter.
    GenericEffectHead,
    /// A keyword-counter placement (`PutCounter { counter_type: Keyword(_) }`) —
    /// the sibling template a "Repeat this process for <keywords>" continuation
    /// clones (Kathril, Aspect Warper).
    KeywordCounterPlacement,
    /// CR 702.1c + CR 608.2c: A perpetual keyword grant
    /// (`ApplyPerpetual { GrantKeywords }`) — the sibling
    /// template a "The same is true for <keywords>" continuation clones when the
    /// antecedent is a PERPETUAL grant rather than Odric's static `GenericEffect`
    /// grant (Mutable Pupa). Membership is the EFFECT VARIANT ALONE, mirroring
    /// `def_is_perpetual_keyword_grant`; the gating condition is the mutator's
    /// business, not the role's filter. "Perpetually" is a digital-only extension
    /// outside the Comprehensive Rules.
    PerpetualKeywordGrantHead,
    /// A `DealDamage` — the antecedent an "excess damage" rider redirects from
    /// (CR 120.4a). The rider need not be adjacent to the damage clause, which is
    /// why this is a role and not `LastEmitted`.
    ///
    /// Membership is the EFFECT VARIANT ALONE. It deliberately does NOT require
    /// `excess.is_none()`: the scan this replaces stopped at the nearest
    /// `DealDamage` unconditionally and then overwrote `excess`. Narrowing the role
    /// to "has no excess yet" would make an already-written def a NON-candidate and
    /// resume the walk to an earlier `DealDamage` the old code never reached. The
    /// overwrite is the mutator's business; the role names where the walk STOPS.
    DamageDealer,
    /// A `Dig` — the "look at the top N" anchor that BOTH private-look riders bind
    /// back to: `ExileLookedAtCard` (the Gonti impulse idiom, CR 608.2c) rewrites it
    /// into an `ExileTop`, and `ExileLookedAtCardsFaceDown` (Hideaway, CR 702.75a)
    /// patches it into the choose-one-and-exile shape. One role, because the two
    /// scans it replaces had BYTE-IDENTICAL predicates — they are the same
    /// antecedent, named twice.
    ///
    /// Membership is the EFFECT VARIANT ALONE — NOT `reveal: false`. The private-look
    /// requirement (CR 701.20e) is a filter the RECOGNIZERS already applied upstream
    /// when they decided to emit these continuations at all; importing it here would
    /// make a revealed `Dig` a non-candidate and walk PAST it to an earlier one the
    /// old scans never reached. Same trap, mirrored, as narrowing `GenericEffectHead`
    /// to "has a static".
    DigLook,
    /// A `Dig` that is a bare private peek ("look at the top N cards of your library"
    /// with no destination, no keep, no reveal) — the antecedent for "put those cards
    /// on the bottom of your library" clauses (Petals of Insight, Lim-Dûl's Vault).
    /// CR 701.20e + CR 608.2c: the private look records `private_look_ids`; the
    /// subsequent placement on the bottom of the library reads that ledger via
    /// `DigSource::PriorLook`. This role is narrower than `DigLook` (which includes
    /// revealed Digs and Digs with destinations) so that the binding finds exactly
    /// the private-peek anchor the recognizers emitted the continuation for.
    DigBarePrivatePeek,
    /// A def whose effect TREE bears a `CopySpell` — the antecedent a "you may choose
    /// new targets for the copy/copies" sentence binds back to (CR 707.10c). A clause
    /// that resolves between the copy and the sentence may sit in between (Narset's
    /// Reversal's bounce, Spinerock Tyrant's wither rider), which is why this is a
    /// role and not `LastEmitted`.
    ///
    /// The FIRST TREE-RECURSIVE role. Every role above is a property of a def's own
    /// top-level effect (`DamageDealer` already peeks one level, through a `TargetOnly`
    /// head); this one is a property of the def's whole effect SUBTREE, because the
    /// `CopySpell` it names can be nested arbitrarily deep — under a
    /// `CreateDelayedTrigger` wrapper (Galvanic Iteration) or down the `sub_ability`
    /// chain (the Chain cycle nests the optional copy under the parent discard).
    ///
    /// This does NOT breach the "no recursive inspection of the output" rule. That rule
    /// forbids a handler from walking the output GRAPH — sideways across `defs`, or
    /// through parent/sibling links — to discover WHICH node is its antecedent. Here the
    /// search across `defs` is exactly the declared `LastWithRole` walk, and membership
    /// of each candidate is a property of that candidate ALONE, computed from its own
    /// subtree. Node-local, just deeper than one level.
    ///
    /// Membership mirrors the mutator's descent EXACTLY — see
    /// `sequence::def_bears_retargetable_copy`. Widening it (e.g. descending
    /// `else_ability`, which the mutator does not) would bind a def the mutator cannot
    /// patch, and because the walk STOPS at the bound node the retarget would be
    /// silently dropped instead of reaching the real copy further back. Same trap as
    /// narrowing `GenericEffectHead`, in the opposite direction.
    CopySpellBearer,
}

/// Membership predicates for the roles whose candidacy is **live** — recomputed
/// from `defs` on every `resolve` instead of read from a `refresh`-maintained
/// registry. Returns `None` for the registry-backed roles (U6-C2/C3).
///
/// Why the split is a CORRECTNESS requirement, not a style choice: `refresh` only
/// runs from `observe`, and `observe` is only called where **`defs.len()` changes**.
/// These roles are sensitive to mutations that change no length at all — a
/// `KeywordOverride` nesting a `sub_ability` in place (and, from U6-C5c, an
/// `alt_ability_cost`/`expiry` slot being filled). A cached registry for them would
/// be stale by construction; a live predicate cannot be.
///
/// Each predicate is a STRUCTURAL MIRROR of its mutator's success condition and
/// lives beside it, so the two cannot drift apart unnoticed.
fn live_role_predicate(role: AntecedentRole) -> Option<fn(&AbilityDefinition) -> bool> {
    match role {
        AntecedentRole::GenericEffectHead => Some(def_is_generic_effect_head),
        AntecedentRole::KeywordCounterPlacement => Some(def_is_keyword_counter_placement),
        // LIVE — mirrors `KeywordCounterPlacement`. The mutator
        // (`attach_perpetual_keyword_grants`) appends siblings (length-changing),
        // but staying live keeps it consistent with its sibling role and immune to
        // any future in-place effect rewrite.
        AntecedentRole::PerpetualKeywordGrantHead => Some(def_is_perpetual_keyword_grant),
        // LIVE, not cached. The scan this role replaces (`sequence.rs`, the
        // `DigFromAmong` fallthrough) re-derived its antecedent from `defs` on every
        // call, so it saw the CURRENT effect of every def. A cached registry is
        // refreshed only by `observe` — i.e. only when `defs.len()` changes — and the
        // assembler performs LENGTH-PRESERVING in-place effect rewrites
        // (`*previous.effect = Effect::ExileTop { .. }`) that turn a `Dig` into
        // something else without any length change. Cached, this role would go on
        // naming a def that is no longer a `Dig`/`Mill`. Live, it is EXACTLY the scan.
        AntecedentRole::DigOrMill => Some(def_is_dig_or_mill),
        // LIVE, for the same reason as `DigOrMill` — and it is the SAME rewrite that
        // forces it: `ExileLookedAtCard` does `*previous.effect = Effect::ExileTop`,
        // turning a `Dig` into a non-`Dig` with NO length change, so `observe` never
        // fires and a cached registry would go on naming it. `ExileLookedAtCardsFaceDown`
        // nests a `sub_ability` in place — also length-preserving. Live, the role is
        // EXACTLY the scan it replaces.
        AntecedentRole::DigLook => Some(def_is_dig_look),
        // LIVE — mirrors the recognizers' filter for the private-peek Dig that
        // anchors "put those cards on the bottom" continuations. The recognizers only
        // emit the continuation when they see a bare private peek, so the role must
        // match exactly that shape to avoid walking past a rewritten Dig (e.g. an
        // ExileLookedAtCard rewrite turns the Dig into ExileTop with no length change).
        AntecedentRole::DigBarePrivatePeek => Some(def_is_bare_private_peek),
        // LIVE. `ExcessDamageToController` writes a FIELD (`*excess = Some(..)`) — the
        // most length-preserving mutation there is. A cached registry is refreshed only
        // where `defs.len()` changes, so it could not see this at all; that it happens
        // to stay correct for THIS role today is luck, not design. Cached membership is
        // stale by construction here, so it is not offered.
        AntecedentRole::DamageDealer => Some(def_is_damage_dealer),
        // LIVE — and this role could not be cached even in principle. Its membership is
        // a property of a def's whole effect SUBTREE, and the assembler moves effects
        // INTO subtrees without touching `defs.len()`: nesting a `sub_ability` in place
        // can make a def that was NOT a copy-bearer into one (the Chain cycle hangs the
        // optional `CopySpell` under the parent discard). `observe` only refreshes where
        // the length changes, so a registry would miss that node's birth entirely — not
        // merely go stale on a rewrite, but never see it. Live, the role IS the scan.
        AntecedentRole::CopySpellBearer => Some(def_bears_retargetable_copy),
        AntecedentRole::Conditional
        | AntecedentRole::OptionalHead
        | AntecedentRole::DigOrRevealUntil
        | AntecedentRole::DestroyLike
        | AntecedentRole::FaceDownProfileHolder => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ContinuationRole {
    /// The search-destination `ChangeZone` a `SearchDestination` continuation pushes.
    SearchDestination,
}

/// Evaluated against the BOUND NODE ONLY — never by walking the output graph, so
/// the "handlers may not recursively inspect the output" rule holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BindGuard {
    /// The node must not already carry a `sub_ability` (mutable output state —
    /// an earlier handler may have filled it).
    NoSubAbility,
    /// The node is an optional, lookback-transparent cost clause
    /// (`Sacrifice`/`PayCost`) — the "intervening clause" half of `Between`.
    DigLookbackTransparentCost,
    /// The node's effect must be of this class. Encodes the shape-gated SILENT
    /// no-op in the type: if the prior def is the wrong shape the binding simply
    /// misses, and `OnMiss::Ignore` makes the handler do nothing — exactly what
    /// the pre-arena code did with an inline `matches!` + no else branch.
    EffectShape(EffectClass),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EffectClass {
    /// `CopyTokenOf` | `Token` | `ChangeZone` | `Meld` — the effects
    /// `ModifyPrior::EntersTappedAttacking` can patch.
    PermanentCreator,
    /// `ChooseDrawnThisTurnPayOrTopdeck` — the only effect
    /// `DrawnThisTurnFollowup` patches.
    DrawnThisTurnChoice,
    /// CR 116.2c: a `GenericEffect` carrying at least one `StaticDefinition` —
    /// the only shape an `EndEffectCost` continuation can name, because it is
    /// the only one that installs a continuous effect for a later special action
    /// to end. Membership is decided by
    /// `super::effect_installs_continuous_effect`, the same predicate the
    /// detector uses, so detection and binding cannot select different defs.
    InstalledContinuousEffect,
}

/// What a handler does when its antecedent does not resolve.
///
/// **Deliberately has no `Default`.** A new binding site cannot compile without
/// consciously choosing. `ModifyPrior::EntersTappedAttacking` and
/// `DrawnThisTurnFollowup` are shape-gated SILENT no-ops today — a binding layer
/// that failed loudly on a miss would itself be a behavior change, and it would
/// fire on real cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OnMiss {
    /// Do nothing. The clause contributes no def and no error.
    Ignore,
}

impl AssemblyEnv {
    /// The stable id of the node currently at top-level `index`.
    pub(super) fn node_id_at(&self, index: usize) -> Option<NodeId> {
        self.arena.id_at(index)
    }

    /// Mirror any length change `defs` has undergone since the last call into the
    /// arena, then recompute the registries against the current `defs`.
    ///
    /// Handles growth (push/extend) and TAIL shrink (`pop`, `mem::take`). A
    /// MID-VECTOR `defs.remove(i)` is NOT a length change this can mirror — the
    /// caller must announce it with `Arena::remove_at` first, which is why that is a
    /// separate primitive rather than something inferred from a length delta.
    pub(super) fn observe(
        &mut self,
        defs: &[AbilityDefinition],
        origin: Option<ClauseId>,
        role: NodeRole,
    ) {
        self.arena.sync_len(defs, origin, role);
        self.refresh(defs);
    }

    fn register_choice(&mut self, id: NodeId, def: &AbilityDefinition) {
        if let Effect::Choose { choice_type, .. } = &*def.effect {
            let aggregate = match choice_type {
                ChoiceType::Opponent {
                    restriction: Some(filter),
                    ..
                } => chosen_number_selection_extremum(filter),
                ChoiceType::Opponent {
                    restriction: None, ..
                }
                | ChoiceType::Player { .. } => None,
                ChoiceType::NumberRange { .. } => {
                    let aggregate = (def.player_scope.is_none() && def.repeat_for.is_none())
                        .then_some(AggregateFunction::Max);
                    self.number_ranges.push(ChoiceCandidate { id, aggregate });
                    return;
                }
                ChoiceType::CreatureType { .. }
                | ChoiceType::Color { .. }
                | ChoiceType::OddOrEven
                | ChoiceType::BasicLandType
                | ChoiceType::CardType { .. }
                | ChoiceType::CardName { .. }
                | ChoiceType::Labeled { .. }
                | ChoiceType::LandType
                | ChoiceType::CardPredicate { .. }
                | ChoiceType::CardPredicateGuess { .. }
                | ChoiceType::TwoColors
                | ChoiceType::Word
                | ChoiceType::Artist
                | ChoiceType::Keyword { .. }
                | ChoiceType::CounterKind { .. } => return,
            };
            self.player_choices.push(ChoiceCandidate { id, aggregate });
        }
    }

    // CR 608.2c + CR 608.2d: choices are bound in the order their instructions resolve.
    fn chosen_number(&self, usage: ChosenNumberUse) -> Option<QuantityRef> {
        let candidate = match usage {
            ChosenNumberUse::ChosenPlayer(index) => self.player_choices.get(usize::from(index))?,
            ChosenNumberUse::LoneAdjacentRange => {
                let [candidate] = self.number_ranges.as_slice() else {
                    return None;
                };
                if Some(&candidate.id) != self.arena.order.last() {
                    return None;
                }
                candidate
            }
        };
        Some(QuantityRef::PlayerChosenNumber {
            player: PlayerScope::AllPlayers {
                aggregate: candidate.aggregate?,
                exclude: None,
            },
        })
    }

    fn observe_continuation(
        &mut self,
        defs: &mut [AbilityDefinition],
        where_x: super::lower::WhereXBinding<'_>,
    ) {
        self.observe(defs, None, NodeRole::ContinuationProduct);
        apply_where_x_to_latest_def(defs, where_x);
        if let (Some(&id), Some(def)) = (self.arena.order.last(), defs.last()) {
            self.player_choices.pop_if(|candidate| candidate.id == id);
            self.number_ranges.pop_if(|candidate| candidate.id == id);
            self.register_choice(id, def);
        }
    }

    /// Recompute the role registries. Last match wins — these are "the most
    /// recent X", mirroring the backward scans they will eventually replace.
    fn refresh(&mut self, defs: &[AbilityDefinition]) {
        self.last_dig = None;
        self.last_destroy_like = None;
        self.last_cast_from_zone = None;
        self.last_mana = None;
        self.last_play_from_exile = None;
        self.last_conditional = None;
        self.last_optional_for = None;
        self.last_search_destination = None;
        self.conditional_nodes.clear();
        self.optional_head_nodes.clear();
        self.search_destination_nodes.clear();
        self.dig_or_reveal_until_nodes.clear();
        self.destroy_like_nodes.clear();
        self.face_down_profile_nodes.clear();
        self.player_choices.clear();
        self.number_ranges.clear();

        for (index, def) in defs.iter().enumerate() {
            // Provenance comes from the arena, keyed by IDENTITY — so a def that was
            // moved (`Instead`'s root, `EntersTappedAttacking`'s patched def) keeps
            // the provenance it was born with, and role membership below is computed
            // from the truth `reinstate` has been preserving all along.
            let provenance = self.arena.prov_at(index).expect(
                "`observe` syncs `order` to `defs` before `refresh`, so every index is live",
            );
            let node = NodeRef { index, provenance };
            self.register_choice(self.arena.order[index], def);

            // CRITICAL (audit §5.1): register a conditional off the BUILT def's
            // `condition`, never off `ClauseIr::condition`. The `Emit` path
            // deliberately leaves `def.condition` unset for a `GenericEffect`
            // whose condition was pushed down onto its `StaticDefinition`s (the
            // `pushed_down.is_none()` guard below), and `BranchOtherwise`'s
            // backward scan (`d.condition.is_some()`) intentionally skips those
            // nodes. Reading the def mirrors that truth exactly; reading the IR
            // would bind to a node the current scan does not.
            if def.condition.is_some() {
                self.last_conditional = Some(node);
                self.conditional_nodes.push(index);
            }
            if def.optional_for.is_some() {
                self.last_optional_for = Some(node);
                self.optional_head_nodes.push(index);
            }
            // A search-destination `ChangeZone` is only a `ContinuationProduct`
            // antecedent when a continuation actually pushed it — that is the whole
            // point of carrying provenance (audit §2). A clause that happens to
            // emit the same effect shape is NOT this antecedent.
            if matches!(
                &*def.effect,
                Effect::ChangeZone {
                    origin: Some(Zone::Library),
                    ..
                }
            ) && provenance.role == NodeRole::ContinuationProduct
            {
                self.search_destination_nodes.push(index);
            }
            if matches!(
                &*def.effect,
                Effect::Dig { .. } | Effect::RevealUntil { .. }
            ) {
                self.dig_or_reveal_until_nodes.push(index);
            }
            // CR 608.2c: include delayed-trigger-wrapped Destroy/DestroyAll
            // (Merieke Ri Berit) in the can't-be-regenerated antecedent set, not
            // just top-level ones — descends via effect_wraps_destroy_like.
            if super::sequence::effect_wraps_destroy_like(&def.effect) {
                self.destroy_like_nodes.push(index);
            }
            if matches!(
                &*def.effect,
                Effect::ChangeZoneAll {
                    face_down_profile: Some(_),
                    library_position: None,
                    library_shuffle: _,
                    random_order: false,
                    ..
                } | Effect::ChangeZone {
                    face_down_profile: Some(_),
                    ..
                } | Effect::Manifest {
                    profile: Some(_),
                    ..
                } | Effect::TurnFaceDown {
                    profile: Some(_),
                    ..
                }
            ) {
                self.face_down_profile_nodes.push(index);
            }
            match &*def.effect {
                Effect::Dig { .. } | Effect::Mill { .. } | Effect::RevealUntil { .. } => {
                    self.last_dig = Some(node);
                }
                Effect::Destroy { .. } | Effect::DestroyAll { .. } => {
                    self.last_destroy_like = Some(node);
                }
                Effect::CastFromZone { .. } => self.last_cast_from_zone = Some(node),
                Effect::Mana { .. } => self.last_mana = Some(node),
                Effect::GrantCastingPermission {
                    permission: CastingPermission::PlayFromExile { .. },
                    ..
                } => self.last_play_from_exile = Some(node),
                Effect::ChangeZone {
                    origin: Some(Zone::Library),
                    destination: Zone::Hand,
                    ..
                } => self.last_search_destination = Some(node),
                _ => {}
            }
        }
    }

    /// The single authority for antecedent binding (U6-C2). Returns the bound
    /// node's CURRENT index in `defs`, or `None` on a miss.
    ///
    /// Guards are evaluated against the bound node only. Role selectors walk back
    /// over a typed candidate LIST (not the output tree) when a candidate fails
    /// its guard — which is what `BranchOtherwise`'s fallback scan does today.
    ///
    /// `on_miss` is taken explicitly and has no default: a miss must be a
    /// conscious choice, because two handlers rely on it being SILENT.
    pub(super) fn resolve(
        &self,
        defs: &[AbilityDefinition],
        selector: AntecedentSelector,
        guard: Option<BindGuard>,
        on_miss: OnMiss,
    ) -> Option<usize> {
        let _binding = tracing::debug_span!(target: "engine::parser::binding", "binding", ?selector, ?guard, ?on_miss).entered();
        debug_assert!(
            !matches!(selector, AntecedentSelector::AllWithRole(_)),
            "`AllWithRole` is a FAN-OUT selector — bind it with `resolve_all`. Taking one \
             node from it would silently drop every other member, which is the exact \
             CR 707.10c defect the selector exists to fix."
        );
        let hit = self.point_hit(defs, selector, guard);
        if tracing::enabled!(target: "engine::parser::binding", tracing::Level::DEBUG) {
            let selected = hit.map(|index| {
                let node = self.arena.order[index];
                (
                    node,
                    self.arena.node(node).prov,
                    effect_variant_name(&defs[index].effect),
                )
            });
            tracing::debug!(target: "engine::parser::binding", hit = hit.is_some(), ?selected, "binding result");
        }
        match hit {
            Some(i) => Some(i),
            None => match on_miss {
                OnMiss::Ignore => None,
            },
        }
    }

    /// The FAN-OUT counterpart of [`Self::resolve`] — every bound node's CURRENT
    /// index in `defs`, in emission order. Empty on a miss.
    ///
    /// Only [`AntecedentSelector::AllWithRole`] can bind more than one node; every
    /// other selector is a point binding and yields 0 or 1 index here, with exactly
    /// the semantics it has in `resolve` (including `Between`'s forward-first walk).
    /// Both entry points therefore share ONE guard evaluator and ONE membership
    /// authority, so a fan-out can never disagree with the point binding about which
    /// nodes qualify.
    pub(super) fn resolve_all(
        &self,
        defs: &[AbilityDefinition],
        selector: AntecedentSelector,
        guard: Option<BindGuard>,
        on_miss: OnMiss,
    ) -> Vec<usize> {
        let _binding = tracing::debug_span!(target: "engine::parser::binding", "binding", ?selector, ?guard, ?on_miss).entered();
        let hits: Vec<usize> = match selector {
            AntecedentSelector::AllWithRole(role) => self.role_members(defs, role, guard),
            point => self.point_hit(defs, point, guard).into_iter().collect(),
        };
        if tracing::enabled!(target: "engine::parser::binding", tracing::Level::DEBUG) {
            let selected: Vec<_> = hits
                .iter()
                .map(|&index| {
                    let node = self.arena.order[index];
                    (
                        node,
                        self.arena.node(node).prov,
                        effect_variant_name(&defs[index].effect),
                    )
                })
                .collect();
            tracing::debug!(target: "engine::parser::binding", hit = !hits.is_empty(), ?selected, "binding result");
        }
        if hits.is_empty() {
            return match on_miss {
                OnMiss::Ignore => Vec::new(),
            };
        }
        hits
    }

    /// Does the node at `index` satisfy the binding guard? Guards are evaluated
    /// against the bound node ALONE — never by walking the output tree.
    fn guard_passes(
        &self,
        defs: &[AbilityDefinition],
        index: usize,
        guard: Option<BindGuard>,
    ) -> bool {
        let passed = match guard {
            None => true,
            Some(BindGuard::NoSubAbility) => defs[index].sub_ability.is_none(),
            Some(BindGuard::EffectShape(EffectClass::PermanentCreator)) => matches!(
                &*defs[index].effect,
                Effect::CopyTokenOf { .. }
                    | Effect::Token { .. }
                    | Effect::ChangeZone { .. }
                    | Effect::Meld { .. }
            ),
            Some(BindGuard::EffectShape(EffectClass::DrawnThisTurnChoice)) => matches!(
                &*defs[index].effect,
                Effect::ChooseDrawnThisTurnPayOrTopdeck { .. }
            ),
            // CR 116.2c: `role_members` applies this guard as a MEMBERSHIP
            // filter, so `LastWithRole(GenericEffectHead)` resolves to "the last
            // `GenericEffect` WITH non-empty statics" — it skips a later
            // empty-statics one instead of binding it and stamping a cost that
            // names nothing.
            Some(BindGuard::EffectShape(EffectClass::InstalledContinuousEffect)) => {
                super::effect_installs_continuous_effect(&defs[index].effect)
            }
            Some(BindGuard::DigLookbackTransparentCost) => {
                let d = &defs[index];
                d.optional
                    && super::sequence::clause_is_dig_lookback_transparent(&d.effect)
                    && matches!(
                        &*d.effect,
                        Effect::Sacrifice { .. } | Effect::PayCost { .. }
                    )
            }
        };
        if tracing::enabled!(target: "engine::parser::binding", tracing::Level::DEBUG) {
            let node = self.arena.order[index];
            tracing::debug!(target: "engine::parser::binding", ?node, provenance = ?self.arena.node(node).prov, effect_kind = ?effect_variant_name(&defs[index].effect), passed, "binding candidate");
        }
        passed
    }

    /// EVERY index carrying `role` whose guard also holds, in emission order.
    ///
    /// The single membership authority. `role_members(..).last()` is by construction
    /// what `LastWithRole` binds, so the point selector and the fan-out cannot drift:
    /// the live-predicate / cached-registry split below is the one in
    /// `live_role_predicate`, not a copy of it.
    fn role_members(
        &self,
        defs: &[AbilityDefinition],
        role: AntecedentRole,
        guard: Option<BindGuard>,
    ) -> Vec<usize> {
        let members: Vec<usize> = match live_role_predicate(role) {
            Some(is_member) => (0..defs.len()).filter(|i| is_member(&defs[*i])).collect(),
            None => match role {
                AntecedentRole::Conditional => self.conditional_nodes.clone(),
                AntecedentRole::OptionalHead => self.optional_head_nodes.clone(),
                AntecedentRole::DigOrRevealUntil => self.dig_or_reveal_until_nodes.clone(),
                AntecedentRole::DestroyLike => self.destroy_like_nodes.clone(),
                AntecedentRole::FaceDownProfileHolder => self.face_down_profile_nodes.clone(),
                // `live_role_predicate` returned `Some` for these, so this arm is
                // unreachable — but it is spelled out rather than wildcarded so a
                // NEW role cannot be added without choosing a side.
                AntecedentRole::GenericEffectHead
                | AntecedentRole::KeywordCounterPlacement
                | AntecedentRole::DigOrMill
                | AntecedentRole::DigLook
                | AntecedentRole::DigBarePrivatePeek
                | AntecedentRole::DamageDealer
                | AntecedentRole::CopySpellBearer
                | AntecedentRole::PerpetualKeywordGrantHead => Vec::new(),
            },
        };
        members
            .into_iter()
            .filter(|i| self.guard_passes(defs, *i, guard))
            .collect()
    }

    /// The single node a POINT selector binds, or `None`. Shared by `resolve` and
    /// `resolve_all`; `AllWithRole` is not a point selector and never reaches here.
    fn point_hit(
        &self,
        defs: &[AbilityDefinition],
        selector: AntecedentSelector,
        guard: Option<BindGuard>,
    ) -> Option<usize> {
        let passes = |index: usize| -> bool { self.guard_passes(defs, index, guard) };
        // The most recent candidate from a `refresh`-maintained emission-ordered list.
        let last_cached =
            |list: &[usize]| -> Option<usize> { list.iter().rev().copied().find(|i| passes(*i)) };

        match selector {
            AntecedentSelector::LastEmitted => defs.len().checked_sub(1).filter(|i| passes(*i)),
            AntecedentSelector::FirstEmitted => {
                (!defs.is_empty()).then_some(0).filter(|i| passes(*i))
            }
            AntecedentSelector::ContinuationProduct(ContinuationRole::SearchDestination) => {
                last_cached(&self.search_destination_nodes)
            }
            AntecedentSelector::Between { anchor } => {
                // Walk FORWARD over emission order from the anchor and take the
                // FIRST qualifying node. Reads `order` only — never the output tree.
                let anchor_pos = self.arena.order.iter().position(|id| *id == anchor);
                if anchor_pos.is_none() {
                    tracing::debug!(target: "engine::parser::binding", ?anchor, "binding anchor missing");
                }
                anchor_pos.and_then(|a| ((a + 1)..defs.len()).find(|i| passes(*i)))
            }
            AntecedentSelector::Clause(clause) => self
                .arena
                .order
                .iter()
                .position(|id| self.arena.node(*id).prov.origin == Some(clause))
                .filter(|i| passes(*i)),
            // "The most recent node with the role" IS the last member of the same
            // membership set the fan-out enumerates — one authority, two arities.
            AntecedentSelector::LastWithRole(role) => {
                self.role_members(defs, role, guard).last().copied()
            }
            // Unreachable: `resolve` debug_asserts it away and `resolve_all` handles
            // it before calling here. Spelled out so the match stays exhaustive.
            AntecedentSelector::AllWithRole(_) => None,
        }
    }
}

/// CR 608.2c: does `effect`'s amount expression read `EventContextAmount`
/// ("that much"/"that many")? Used when chain grammar proves that the
/// antecedent is the immediately preceding resolved instruction, so assembly
/// can bind it to `PreviousEffectAmount` rather than a triggering event.
fn damage_amount_reads_event_context(effect: &Effect) -> bool {
    let mut reads = false;
    effect.for_each_quantity_expr(&mut |quantity| {
        reads |= quantity.any_ref(&mut |qty| matches!(qty, QuantityRef::EventContextAmount));
    });
    reads
}

/// CR 615.5 + CR 609.7a + CR 609.7b: true when the chain's most recent
/// `PreventDamage` is spent by one damage event: its `lifetime` is
/// `OneOpportunity` (CR 615.8 — Reverse Damage, Bone Mask), or its
/// `damage_source_filter` has the target-source shape of
/// `crate::types::ability::is_oneshot_target_source_prevent_shape` (Awe Strike).
/// `prevent_damage::resolve` reads the same two facts. The bare "prevented this
/// way" rider folds into the shield only for these roots; a turn-long root
/// (Comeuppance) keeps its bare rider as an independent `SequentialSibling`.
fn is_one_opportunity_prevent_chain(defs: &[AbilityDefinition]) -> bool {
    defs.iter()
        .rfind(|d| matches!(&*d.effect, Effect::PreventDamage { .. }))
        .is_some_and(|d| {
            matches!(
                &*d.effect,
                Effect::PreventDamage {
                    lifetime,
                    damage_source_filter,
                    ..
                } if lifetime.is_one_opportunity()
                    || damage_source_filter.as_ref().is_some_and(
                        crate::types::ability::is_oneshot_target_source_prevent_shape
                    )
            )
        })
}

/// CR 615.5 + CR 608.2c: true when this clause is a DISTRIBUTIVE rider on a
/// preceding prevention — "For each 1 damage prevented this way, <effect>".
/// Conjunct 2 is HEAD-ANCHORED as of #8849: it parses the same leading
/// `"for each <clause>, "` phrase, in the same position, that produced
/// conjunct 1's `repeat_for` — so the quantifier is BOUND to the prevention
/// anaphor, not merely co-located with it (see conjunct 2's own paragraph
/// below). Every card this predicate RETURNS TRUE for prints the clause
/// leading — seven corpus cards print "for each 1 damage prevented this way"
/// trailing (Vigor, Stormwild Capridor, Phyrexian Hydra, Immortal Coil,
/// Hostility, Sacred Boon, Scars of the Veteran), and none of them ends up with
/// a clause-level `repeat_for`, so conjunct 1 refuses every one before conjunct
/// 2 is even consulted. Six absorb the for-each into the effect's or the
/// delayed payload's own `count`; Immortal Coil instead DROPS it — its
/// `ChangeZone` rider has no count axis at all, so it exiles exactly one card
/// per prevention event regardless of the amount (a separate pre-existing
/// defect, out of scope here).
/// Three facts must hold, each read from the representation that owns it. (A
/// fourth fact is supplied by the caller's pre-existing enclosing guard, not by
/// this predicate: some PREVIOUSLY-EMITTED def's top-level effect must be
/// `PreventDamage`. That is narrower than "the chain contains a prevention" —
/// Gatta and Luzzu's prevention and its rider are lowered as ONE clause, with
/// the rider a nested `sub_ability`, so no prior def carries the prevention and
/// this predicate is never invoked for it at all.)
///
/// 1. CAPABILITY/SHAPE — the clause's own `repeat_for` reads
///    `EventContextAmount`, i.e. the leading for-each grammar lowered a
///    clause-level distributive quantifier over an event amount onto this
///    clause. This is the encoding with the most committed runtime coverage:
///    an identical `ContinuationStep` rider carrying
///    `repeat_for: EventContextAmount` under a `PreventDamage` already resolves
///    correctly from the resolver inward (Gatta and Luzzu —
///    `parser::oracle_effect::try_parse_conditional_damage_prevention_with_followup`,
///    green in `tests/integration/gatta_and_luzzu_regression.rs`, which builds
///    its `ResolvedAbility` by hand), and this exact `repeat_for` + `Token`
///    shape already aggregates correctly through the real `prevent_damage::resolve`
///    and the real `resolve_combat_damage` batch
///    (`game/combat_damage.rs::test_inkshield_aggregates_combat_damage_into_tokens`,
///    likewise hand-built input). Neither drives it from a cast; the one
///    cast-pipeline test is
///    `tests/integration/inkshield_prevented_this_way_token_rider.rs`'s
///    `inkshield_prevents_combat_damage_and_creates_one_inkling_per_damage`
///    (combat, `Token`, `PreventionAmount::All`, untargeted floating shield). The
///    TARGETED arm this gate also reaches — an object-hosted shield,
///    `PreventionAmount::Next(N)` or `PreventionAmount::All` alike, carrying a
///    `PutCounter { target: ParentTarget }` rider (Test of Faith and Temper
///    are `Next(N)`; Brace for Impact is `All`) — now has cast-pipeline
///    coverage too (`tests/integration/inkshield_prevented_this_way_token_rider.rs`'s
///    `test_of_faith_puts_one_counter_per_damage_prevented` and
///    `brace_for_impact_puts_one_counter_per_combat_damage_prevented`, #8777):
///    `effects::bind_detached_continuation_to_parent` binds the rider's
///    `targets` to the parent's selected referent at the same instant the
///    rider is detached into `runtime_execute` (CR 608.2c + CR 615.5), so
///    `TargetFilter::ParentTarget` now resolves to the chosen creature instead
///    of an empty vector. It is deliberately NOT a scalar-vs-distributive semantic boundary: the
///    `runtime_execute` slot implements both reads, and Awe Strike's SCALAR
///    rider folds and works (`tests/integration/awe_strike_prevention.rs`,
///    +3 through a real combat step). What this conjunct leaves out is the bare
///    scalar rider, which is already owned by the adjacent
///    `is_one_opportunity_prevent_chain` arm (Awe Strike, Reverse Damage).
///    Deliberately NOT `damage_amount_reads_event_context`, which
///    walks EFFECT quantities and would therefore admit Reverse Damage.
/// 2. TEXTUAL — the quantifier is BOUND to the prevention anaphor, not merely
///    co-located with it (#8849). Conjunct 1 reads a `repeat_for` that
///    `lower::strip_for_each_prefix_with_difference` produced from a
///    HEAD-ANCHORED `for each <clause>, ` prefix; this conjunct parses that
///    SAME phrase in that SAME position
///    (`oracle_nom::prevention::parse_leading_prevented_this_way_for_each`)
///    and requires its inner clause to name the PREVENTED amount. Two
///    independent reads — "some `repeat_for` reads `EventContextAmount`" and
///    "the words `prevented this way` occur somewhere" — accepted a clause
///    whose quantifier names a DIFFERENT event ("For each card drawn this
///    way, gain life equal to the damage prevented this way":
///    `parse_for_each_card_drawn_this_way` lowers to the SAME
///    `EventContextAmount`), which would then have repeated on prevented
///    damage rather than on cards drawn. MEASURED: the corpus has ZERO
///    mixed-anaphor carriers (no card pairs a `drawn this way` quantifier with
///    a `prevented this way` tail), so this is a latent-robustness /
///    fail-closed repair, not a coverage win — pinned by the maintainer's
///    synthetic example (`crates/phase-parser/src/parser/oracle_tests.rs`'s
///    `mixed_anaphor_for_each_drawn_this_way_rider_is_not_folded_onto_a_prevention`)
///    and the predicate-level conjunct table in this module's tests.
///
///    CR 615.5: the additional effect refers to THE AMOUNT PREVENTED; the IR
///    carries no divisor, so only the printed forms the `repeat_for` producer
///    accepts may fold — a bare quantifier or `1`.
///    `oracle_quantity::parse_for_each_clause` maps exactly "1 damage
///    prevented this way" and "damage prevented this way" to
///    `EventContextAmount`, so an N != 1 clause never reaches here (conjunct 1
///    refuses it first, `repeat_for` being `None`). The `count != 1` refusal
///    in the combinator's caller below is therefore FAIL-CLOSED INSURANCE for
///    the day that producer is widened, not live coverage; it is pinned at the
///    predicate level by the conjunct table, which is the only place it is
///    reachable (CR 107.1a does NOT apply here — it is about fractional
///    damage/life, not a distributive divisor).
/// 3. CR 603.7a + CR 603.7b: a clause that carries a DELAYED trigger condition
///    is categorically disqualified. A shield rider fires once per prevented
///    damage event, but a delayed triggered ability is created exactly once
///    during resolution. Folding one would be worse than a no-op: the delayed
///    wrap below LIFTS `repeat_for` onto the `CreateDelayedTrigger` wrapper
///    (see `lifted_repeat_for`), so the result would mint N delayed triggers
///    for N prevented damage. Sacred Boon and Scars of the Veteran are that
///    shape; they correctly stay `SequentialSibling` and need a shield-scoped
///    accumulated prevented total (CR 615.7) read at the end step, which is a
///    separate capability. No card in the current corpus is REFUSED by this
///    conjunct — all four folded cards reach it and pass, and Sacred Boon and
///    Scars of the Veteran are already refused by conjunct 1 (their trailing
///    "for each" is absorbed into the delayed payload's own `count`, leaving
///    the clause-level `repeat_for` empty). It is spelled out because it is the
///    rules boundary, not an artifact of that lowering, and it is pinned by the
///    predicate-level table.
///
/// The doc above numbers the conjuncts 1/2/3 so "which conjunct refuses card X"
/// has one answer; the early-return guards below EVALUATE them 1, 3, 2 so the
/// string allocation (conjunct 2's `to_lowercase()`) happens last. The
/// conjunction is pure and order-independent, so this is a cost choice, not a
/// semantic one.
fn is_distributive_prevented_this_way_rider(clause_ir: &ClauseIr) -> bool {
    // 1. CAPABILITY/SHAPE — unchanged: a clause-level distributive quantifier
    //    over the event amount.
    let shape = clause_ir.repeat_for.as_ref().is_some_and(|qty| {
        qty.any_ref(&mut |reference| matches!(reference, QuantityRef::EventContextAmount))
    });
    if !shape {
        return false;
    }
    // 3. CR 603.7a/603.7b — unchanged: not a delayed-trigger clause.
    if clause_ir.delayed_condition.is_some() || clause_ir.prefix_delayed_condition.is_some() {
        return false;
    }
    // 2. TEXTUAL — the quantifier is BOUND to the prevention anaphor; see the
    //    doc above. Head-anchored parse of the SAME phrase conjunct 1's
    //    `repeat_for` was produced from, with the numeral gate restricted to
    //    the producer's own accepted language (`None | Some(1)`).
    let fragment = clause_ir
        .source
        .fragment()
        .unwrap_or_default()
        .to_lowercase();
    crate::parser::oracle_nom::prevention::parse_leading_prevented_this_way_for_each(
        fragment.trim_start(),
    )
    .is_ok_and(|(_, count)| count.is_none_or(|n| n == 1))
}

/// The recipient of a single-recipient scalar instruction — the position a
/// "… to them" / "… they lose" player anaphor occupies. Paired with
/// [`scalar_amount_mut`], which reads the "that much" position of the same
/// instruction; split in two because the binding below needs the recipient
/// immutably to decide, then the amount mutably to rewrite.
fn scalar_recipient(effect: &Effect) -> Option<&TargetFilter> {
    match effect {
        Effect::DealDamage { target, .. } => Some(target),
        Effect::GainLife { player, .. } => Some(player),
        Effect::LoseLife { target, .. } => target.as_ref(),
        _ => None,
    }
}

fn scalar_amount_mut(effect: &mut Effect) -> Option<&mut QuantityExpr> {
    match effect {
        Effect::DealDamage { amount, .. }
        | Effect::GainLife { amount, .. }
        | Effect::LoseLife { amount, .. } => Some(amount),
        _ => None,
    }
}

/// CR 109.4: the chain index of the `Choose(Player)` clause a recipient anaphor
/// names, if it names one. A resolution-time chosen player is carried as a
/// player-only `Typed` filter whose controller is `ChosenPlayer { index }` —
/// the shape `subject::chosen_player_anaphor_filter` is the sole producer of.
fn chosen_player_anaphor_index(filter: &TargetFilter) -> Option<u8> {
    match filter {
        TargetFilter::Typed(tf) => match tf.controller {
            Some(ControllerRef::ChosenPlayer { index }) => Some(index),
            _ => None,
        },
        _ => None,
    }
}

/// CR 101.4 + CR 107.1a: The extremum a "choose a player with the highest/lowest
/// number" restriction selected by, if that is what this player filter is.
///
/// Recognizes exactly the shape `lower::chosen_number_player_filter` emits, and
/// only under `EQ` — under `NE` ("an opponent who DIDN'T choose the highest
/// number") the extremum is provably *not* the chosen player's number, so there
/// is nothing to bind and this returns `None`.
fn chosen_number_selection_extremum(filter: &PlayerFilter) -> Option<AggregateFunction> {
    let PlayerFilter::PlayerAttribute {
        attr,
        comparator: Comparator::EQ,
        value,
        ..
    } = filter
    else {
        return None;
    };
    if !matches!(
        **attr,
        QuantityRef::PlayerChosenNumber {
            player: PlayerScope::ScopedPlayer
        }
    ) {
        return None;
    }
    match &**value {
        QuantityExpr::Ref {
            qty:
                QuantityRef::PlayerChosenNumber {
                    player:
                        PlayerScope::AllPlayers {
                            aggregate,
                            exclude: None,
                        },
                },
        } => Some(*aggregate),
        _ => None,
    }
}

/// CR 608.2c + CR 101.4: Bind the "that much" of a
/// *"Choose an opponent with the highest number. ~ deals that much damage to
/// them."* continuation (Itazura, Lingering Wick) to the number that selection
/// was made by.
///
/// `EventContextAmount` means "the amount the surrounding event supplies", and a
/// resolving spell supplies none — left alone the instruction silently deals 0.
/// The antecedent is provable from the assembled chain rather than guessable at
/// lowering time, which is why this runs here: the recipient anaphor names a
/// specific `Choose(Player)` clause by index, and that clause's own restriction
/// says which extremum it selected by. Both halves must agree, so an
/// intervening unrestricted player choice (which would shift the index) simply
/// fails to match and nothing is rebound.
///
/// The bound reference is the chain-wide extremum, not a read of the chosen
/// player's own number: the `EQ` restriction guarantees the chosen player HOLDS
/// that extremum, so the two are equal by construction, and expressing it this
/// way reuses the `PlayerChosenNumber` scalar the restriction itself is built
/// from instead of minting a resolution-scoped `PlayerScope::ChosenPlayer` whose
/// only consumer would be this binding.
fn bind_chosen_number_anaphor(def: &mut AbilityDefinition, env: &AssemblyEnv) {
    let Some(index) = scalar_recipient(&def.effect).and_then(chosen_player_anaphor_index) else {
        return;
    };
    let Some(quantity) = env.chosen_number(ChosenNumberUse::ChosenPlayer(index)) else {
        return;
    };
    if let Some(amount) = scalar_amount_mut(def.effect.as_mut()) {
        amount.rebind_event_context_amount(&quantity);
    }
}

/// CR 608.2c + CR 608.2d: Bind the "that many" / "that much" of the instruction
/// right after a lone *"choose a number between …"* to the chosen number:
/// "choose a number between 1 and 5. Flip that many coins." (Yusri, Fortune's
/// Flame), "Choose a number between 0 and 13. Each player sacrifices that many
/// creatures" (By Invitation Only).
///
/// Left alone, `EventContextAmount` reads the surrounding trigger event (for
/// Yusri the number of attackers) or, for a spell, nothing.
///
/// Refused when the choice is made by several players or several times, or when
/// an earlier clause also chose a number: "that many" then has no single
/// antecedent here. With one choice made, the maximum over all players is that
/// number, whoever made it, also inside a "each player" iteration that rebinds
/// the controller.
fn bind_lone_chosen_number(def: &mut AbilityDefinition, env: &AssemblyEnv) {
    let Some(quantity) = env.chosen_number(ChosenNumberUse::LoneAdjacentRange) else {
        return;
    };
    if let Some(count) = def.effect.count_expr_mut() {
        count.rebind_event_context_amount(&quantity);
    }
}

/// CR 608.2c: Bind the "that many" of a discard that opens its ability to the
/// trigger event: "deals combat damage to a player, that player discards that
/// many cards" (Dreamstealer), "you lose life, discard that many cards" (Marina
/// Vendrell's Grimoire).
///
/// `parse_counted_discard` reads "that many" as the earlier instruction's result
/// ("draw that many cards, then discard that many cards", Varina, Lich Queen).
/// With no earlier instruction there is no such result, and the discard would
/// read 0.
fn bind_opening_discard_to_event(def: &mut AbilityDefinition, prior: &[AbilityDefinition]) {
    if !prior.is_empty() {
        return;
    }
    if let Effect::Discard {
        count: QuantityExpr::Ref { qty },
        ..
    } = def.effect.as_mut()
    {
        if matches!(
            qty,
            QuantityRef::PreviousEffectAmount {
                channel: DamageChannel::Total,
                aggregate: AggregateFunction::Sum,
            }
        ) {
            *qty = QuantityRef::EventContextAmount;
        }
    }
}

/// CR 608.2d + CR 603.7b/d/e: WHEN a stamped announcer anaphor will be resolved.
///
/// CR 608.2c binds the clause's anaphor by the rules of English; CR 608.2d then
/// has the player so named announce the choice *while the effect is being
/// applied*. Which anaphors are still bound at that moment depends on which
/// resolution that is. This is the only axis on which the two stamp sites
/// differ, so it is spelled as a type rather than carried as a flag.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ActorBindingWindow {
    /// Announced during THIS resolution. Every event-context anaphor
    /// (`state.current_trigger_event`) and resolution-scoped anaphor is live.
    ThisResolution,
    /// CR 603.7d + CR 603.7e: announced when a delayed triggered ability later
    /// resolves, whose controller is the creating SPELL'S OR ABILITY'S controller
    /// (603.7d is the spell case — Arcane Denial, an instant, is the one printed
    /// card reaching the ADMIT arm; 603.7e the activated/triggered-ability case,
    /// which is what every printed card reaching the REFUSAL arm today is).
    /// Only anaphors carried on the ability's own target list survive the delay:
    /// per CR 603.7b the delayed ability triggers on its OWN event, so an
    /// event-context ref would read that firing event — a different event — and
    /// is refused rather than silently mis-bound.
    DeferredDelayedTrigger,
}

/// CR 608.2c + CR 608.2d (+ CR 603.7b/d/e for the deferred window): Which player
/// announces a clause-local "may", when the clause NAMES that player instead of
/// leaving the choice with the ability's controller.
///
/// The subject grammar (`oracle_effect::subject`) lowers a subject-anchored
/// modal — "that player may …", "its controller may …", "they may …" — to
/// `optional: true` plus a player anaphor in the effect's own player slot.
///
/// CAVEAT, and it is load-bearing: the effect's player slot is NOT in general
/// the announcer. `Dig { player }` holds the LIBRARY'S OWNER (Psychic Surgery:
/// "you may look at the top two cards of that library" — the LOOKER is the
/// controller); `Token { owner }`, `GainLife { player }`, `Mana { recipient }`
/// and `SearchLibrary { target_player }` are likewise patient slots, not actor
/// slots. What makes the stamp correct is the CONJUNCTION at the call site: an
/// admitted anaphor in the slot AND subject-provenance, the latter supplied by
/// `clause_shell::is_specialized_you_may_phrase` head-blocking "have " and
/// "look ". See the call site's PROVENANCE comment; the blocklist is pinned by
/// the test
/// `you_may_have_and_you_may_look_stay_head_blocked_so_the_announcer_stamp_cannot_leak`.
///
/// Returns the anaphor to stamp as `AbilityDefinition::optional_player` (the
/// engine's single authority for "who receives this may", consumed by
/// `game::effects::optional_prompt_player`), or `None` for a controller-held
/// "may" — including a payload that is not optional at all.
fn subject_anchored_optional_actor(
    def: &AbilityDefinition,
    window: ActorBindingWindow,
) -> Option<TargetFilter> {
    // CR 608.2d + CR 101.4: an any-opponent permission (`optional_for`) already
    // names its own announcing seats and fans them out in APNAP order. That
    // fan-out is gated on `ability.optional` (`effects::resolve_chain_body`), so
    // a subject stamp here would be a SECOND announcer authority on the same
    // node AND would hold `optional` down on the payload, silently skipping the
    // cascade. Refuse, so the may and its scope lift together to the wrapper and
    // the fan-out still fires. The clause-level call site carries this guard
    // explicitly; asking it here too makes BOTH sites inherit it — the same
    // call-site symmetry whose absence produced the Arcane Denial regression.
    // Measured: zero corpus nodes reach the deferred window with `optional_for`
    // set, so this is a forward guard, not a fix for a live card.
    if !def.optional || def.optional_for.is_some() {
        return None;
    }
    // CR 608.2c: the clause's anaphor, read from wherever this node already
    // records it. Both call sites live in ONE iteration of
    // `assemble_effect_chain`'s clause loop and the clause-level site runs
    // FIRST on the same node, so by the time the `CreateDelayedTrigger` wrap
    // asks, the announcer may already have moved out of the effect's player
    // slot and into `optional_player`. Both spellings denote the SAME clause
    // anaphor, so admission is asked of the VALUE, never of which field held
    // it. That makes this function idempotent — `f(stamp(x)) == f(x)` — and
    // therefore independent of call order, which is the property whose absence
    // regressed #8439's Arcane Denial when the second call site was added.
    // It is also what keeps this correct for an announcer recorded in a slot
    // `Effect::target_filter()` does not surface (`PayCost { payer }` and the
    // rest of the named residue).
    let actor = match def.optional_player.as_ref() {
        Some(actor) => actor,
        None => def.effect.target_filter()?,
    };
    match window {
        // CR 603.7b: the delayed ability triggers on its OWN event, so only
        // anaphors bound from the ability's own target list survive the delay;
        // an event-context ref would read that firing event, a different event.
        // (CR 603.7d/e fix only the delayed ability's source and controller —
        // they are what make the lift land on the right seat, not what makes an
        // event-context ref unsafe.)
        ActorBindingWindow::DeferredDelayedTrigger => match actor {
            TargetFilter::ParentTargetController | TargetFilter::ParentTargetOwner => {
                Some(actor.clone())
            }
            // CR 603.7b: event-context and resolution-scoped anaphors do not
            // survive the delay — they would resolve against the delayed
            // ability's own firing event.
            TargetFilter::TriggeringPlayer
            | TargetFilter::DefendingPlayer { .. }
            | TargetFilter::AttackedPlayerOrPlaneswalker
            | TargetFilter::TriggeringSourceController
            | TargetFilter::EventTargetController
            | TargetFilter::ScopedPlayer => None,
            // Every remaining variant is refused for the SAME reason it is
            // refused in `ThisResolution` below (CR 109.5 controller-relative,
            // CR 601.2c announced targets, populations, dead admissions, and
            // object filters). Enumerated so a new variant is a compile error
            // in BOTH windows.
            TargetFilter::None
            | TargetFilter::Any
            | TargetFilter::Player
            | TargetFilter::Controller
            | TargetFilter::SourceController
            | TargetFilter::ControllerAndControlledPermanents { .. }
            | TargetFilter::Opponent
            | TargetFilter::SelfRef
            | TargetFilter::GrantingObject { .. }
            | TargetFilter::SourceOrPaired
            | TargetFilter::Typed(_)
            | TargetFilter::Not { .. }
            | TargetFilter::Or { .. }
            | TargetFilter::And { .. }
            | TargetFilter::StackAbility { .. }
            | TargetFilter::StackSpell
            | TargetFilter::SpecificObject { .. }
            | TargetFilter::SpecificPlayer { .. }
            | TargetFilter::PlayerWhoChoseLabel { .. }
            | TargetFilter::PlayerMatching { .. }
            | TargetFilter::Neighbor { .. }
            | TargetFilter::AttachedTo
            | TargetFilter::LastCreated
            | TargetFilter::LastRevealed
            | TargetFilter::LastZoneChanged
            | TargetFilter::CostPaidObject
            | TargetFilter::AmassedArmy
            | TargetFilter::ChosenCard
            | TargetFilter::TrackedSet { .. }
            | TargetFilter::TrackedSetFiltered { .. }
            | TargetFilter::ChoiceResult
            | TargetFilter::ChoiceAssignment { .. }
            | TargetFilter::ExiledBySource
            | TargetFilter::ExiledCardByIndex { .. }
            | TargetFilter::TriggeringSpellController
            | TargetFilter::TriggeringSpellOwner
            | TargetFilter::TriggeringSource
            | TargetFilter::CastingSpell
            | TargetFilter::EventTarget
            | TargetFilter::ParentTarget
            | TargetFilter::ParentTargetSlot { .. }
            | TargetFilter::DeclaredPlayer { .. }
            | TargetFilter::SourceChosenPlayer
            | TargetFilter::OriginalController
            | TargetFilter::OriginalSource
            | TargetFilter::PostReplacementSourceController
            | TargetFilter::PostReplacementDamageSource
            | TargetFilter::PostReplacementDamageTarget
            | TargetFilter::PostReplacementDamageTargetOwner
            | TargetFilter::HasChosenName
            | TargetFilter::ChosenDamageSource { .. }
            | TargetFilter::Named { .. }
            | TargetFilter::Owner
            // CR 108.3 + CR 508.1d: per-member owner anchor — names no single
            // actor, so it cannot lift to a delayed trigger; refused like the
            // other resolution-scoped bindings above.
            | TargetFilter::AffectedObjectOwner
            | TargetFilter::AllPlayers => None,
        },
        // CR 608.2c + CR 608.2d: during THIS resolution every event-context and
        // resolution-scoped anaphor the clause named is still live.
        ActorBindingWindow::ThisResolution => resolution_optional_actor(actor),
    }
}

/// CR 608.2c + CR 608.2d: the resolution-scoped actor anaphors admitted as an
/// optional clause's announcer. Shared by the effect-slot path
/// (`subject_anchored_optional_actor`) and the subject-channel path
/// (`optional_player_actor_from_subject`) so the two can never drift.
pub(super) fn resolution_optional_actor(actor: &TargetFilter) -> Option<TargetFilter> {
    match actor {
        TargetFilter::ParentTargetController
        | TargetFilter::ParentTargetOwner
        | TargetFilter::TriggeringPlayer
        | TargetFilter::DefendingPlayer { .. }
        | TargetFilter::TriggeringSourceController
        | TargetFilter::EventTargetController
        | TargetFilter::ScopedPlayer
        // CR 608.2c + CR 115.1: "that player may ..." after a declared target player.
        | TargetFilter::DeclaredPlayer { .. } => Some(actor.clone()),

        // CR 109.5 + CR 608.2h: controller-relative refs. `Controller` IS
        // the fallback and is the value `inject_subject_target` replaces, so
        // its presence means "no player subject was named"; `SourceController`
        // ("~'s controller") is the same family one indirection out and names
        // the ability's own controller for every printed subject-anchored may.
        // Corpus: 499 optional `Controller` nodes, ZERO `SourceController`.
        TargetFilter::Controller | TargetFilter::SourceController => None,

        // CR 601.2c: an announced target chosen by the controller at cast
        // time, not an anaphor ("you may have target player mill a card" —
        // Jace's Erasure). 76 corpus nodes.
        TargetFilter::Player => None,

        // CR 102.2 + CR 102.3 + CR 601.2c: the announcing player for a TARGET
        // SLOT ("of an opponent's choice"), a `target_chooser` role — a
        // different provenance. Its resolver arm falls back to the FIRST
        // OPPONENT IN SEAT ORDER, which is not a seat a "may" may land on.
        TargetFilter::Opponent => None,

        // The announcer is NOT in this slot: an untargeted "<actor> may have
        // YOU draw a card" puts the DRAWER here (Shakedown Heavy's defending
        // player; "any opponent may have you" through `optional_for`). The
        // targeted causative ("target opponent may have you …") never reaches
        // this refusal: it declares its decider through its `TargetOnly` head.
        TargetFilter::OriginalController => None,

        // Populations and sets, never one announcer (CR 608.2d names ONE
        // player). `AllPlayers` is additionally valid only as an
        // `UnlessPayModifier.payer` per its own doc.
        TargetFilter::AllPlayers
        | TargetFilter::PlayerWhoChoseLabel { .. }
        | TargetFilter::PlayerMatching { .. }
        | TargetFilter::ControllerAndControlledPermanents { .. }
        | TargetFilter::Or { .. }
        | TargetFilter::And { .. }
        // CR 108.3 + CR 508.1d: per-member owner anchor — resolved per
        // affected member at install, never one announcer.
        | TargetFilter::AffectedObjectOwner
        | TargetFilter::Not { .. } => None,

        // An already-resolved `PlayerId`, not a reference to one. CR 109.5
        // makes the "you"/named-player distinction one that is re-resolved at
        // announcement time, and `optional_player` stores the REFERENCE that
        // resolution reads; admitting a snapshotted seat would break this
        // design's own provenance contract (parse time binds the reference,
        // resolution time binds the seat). The reference-vs-seat distinction
        // is a data-model fact about this variant's `PlayerId` payload, not a
        // CR one, so only CR 109.5 is cited.
        TargetFilter::SpecificPlayer { .. } => None,

        // CR 506.3: a damage recipient read from combat at resolution (a
        // player or a planeswalker permanent), not a player actor a "may" can
        // be attributed to.
        TargetFilter::AttackedPlayerOrPlaneswalker => None,

        // DEAD ADMISSIONS: player-denoting, but NO arm in
        // `targeting::resolve_effect_player_ref` NOR in
        // `resolve_event_context_target_for_event_or_state`, so each resolves
        // to `None` on every board and silently falls back to the controller.
        // `SourceChosenPlayer`'s authority is `effects::
        // resolve_player_for_context_ref`, `Neighbor`'s is `players::neighbor`,
        // `Owner`'s is the object's owner — none of which
        // `optional_prompt_player` calls. See the plan's Deferral 7.
        TargetFilter::SourceChosenPlayer
        | TargetFilter::Neighbor { .. }
        | TargetFilter::Owner => None,

        // CR 113.7a + CR 108.3: the triggering SPELL's controller/owner. Both
        // resolve, so this is a decision: the subject grammar never emits them
        // for a subject-anchored may, and the referent they would name is
        // already spelled `ParentTargetController`/`ParentTargetOwner` (Vex).
        // A second spelling for one referent is the sibling cluster this
        // design exists to avoid. Corpus-silent.
        TargetFilter::TriggeringSpellController | TargetFilter::TriggeringSpellOwner => None,

        // CR 615 replacement-time continuations, carried only inside
        // `Effect::ApplyPostReplacementDamage`, whose `target_filter()` is
        // `None` by an explicit arm — unreachable here by construction.
        TargetFilter::PostReplacementSourceController
        | TargetFilter::PostReplacementDamageSource
        | TargetFilter::PostReplacementDamageTarget
        | TargetFilter::PostReplacementDamageTargetOwner => None,

        // Object filters cannot denote an announcing player. The player
        // spellings of the anaphoric ones are admitted above
        // (`TriggeringSource` -> `TriggeringSourceController`, `EventTarget`
        // -> `EventTargetController`, `ParentTarget` ->
        // `ParentTargetController`/`ParentTargetOwner`).
        TargetFilter::None
        | TargetFilter::Any
        | TargetFilter::SelfRef
        | TargetFilter::GrantingObject { .. }
        | TargetFilter::SourceOrPaired
        | TargetFilter::Typed(_)
        | TargetFilter::StackAbility { .. }
        | TargetFilter::StackSpell
        | TargetFilter::SpecificObject { .. }
        | TargetFilter::AttachedTo
        | TargetFilter::LastCreated
        | TargetFilter::LastRevealed
        | TargetFilter::LastZoneChanged
        | TargetFilter::CostPaidObject
        | TargetFilter::AmassedArmy
        | TargetFilter::ChosenCard
        | TargetFilter::TrackedSet { .. }
        | TargetFilter::TrackedSetFiltered { .. }
        | TargetFilter::ChoiceResult
        | TargetFilter::ChoiceAssignment { .. }
        | TargetFilter::ExiledBySource
        | TargetFilter::ExiledCardByIndex { .. }
        | TargetFilter::TriggeringSource
        | TargetFilter::CastingSpell
        | TargetFilter::EventTarget
        | TargetFilter::ParentTarget
        | TargetFilter::ParentTargetSlot { .. }
        | TargetFilter::OriginalSource
        | TargetFilter::HasChosenName
        | TargetFilter::ChosenDamageSource { .. }
        | TargetFilter::Named { .. } => None,
    }
}

/// Every node of `defs` and of their `sub_ability` chains, in written order.
fn chain_nodes(defs: &[AbilityDefinition]) -> impl Iterator<Item = &AbilityDefinition> {
    defs.iter()
        .flat_map(|def| std::iter::successors(Some(def), |node| node.sub_ability.as_deref()))
}

/// CR 601.2c: an instruction that publishes its moved objects and declares a
/// player-chosen object target (not a context reference or the untyped `Any`).
fn declares_published_object_target(effect: &Effect) -> bool {
    publishes_tracked_set_from_resolution(effect)
        && effect
            .target_filter()
            .is_some_and(|filter| !filter.is_context_ref() && !matches!(filter, TargetFilter::Any))
}

/// CR 115.10a + CR 608.2d: an exile whose object is chosen while the effect is
/// applied, so no declared target carries the chosen object to later clauses.
fn is_resolution_exile_pick(def: &AbilityDefinition) -> bool {
    def.target_choice_timing == TargetChoiceTiming::Resolution
        && matches!(
            &*def.effect,
            Effect::ChangeZone {
                destination: Zone::Exile,
                ..
            }
        )
}

/// Whether the first "counter(s) on ..." recipient printed in the clause is a
/// bare object pronoun, as opposed to "that creature".
fn counter_recipient_is_object_pronoun(clause_lower: &str) -> bool {
    nom_primitives::scan_at_word_boundaries(clause_lower, |i| {
        preceded(
            alt((tag("counters on "), tag("counter on "))),
            opt(nom_primitives::parse_object_recipient_pronoun),
        )
        .parse(i)
    })
    .flatten()
    .is_some()
}

/// CR 207.2c + CR 608.2c: the "each other `<X>` that shares a color with it"
/// population of a Radiance fan-out — a mass effect (Untap-all, `DamageAll`)
/// whose filter is `SharesQuality { Color, ParentTarget }` and excludes "other"
/// objects, spelled `DistinctFrom { ParentTarget }` (damage fan-out) or the
/// generic `Another` (the compound-untap splitter). The chosen target itself is
/// reached by the head instruction, not by this population.
fn radiance_fanout_population(effect: &Effect) -> Option<&TypedFilter> {
    let (Effect::SetTapState {
        scope: EffectScope::All,
        target: TargetFilter::Typed(typed),
        ..
    }
    | Effect::DamageAll {
        target: TargetFilter::Typed(typed),
        ..
    }) = effect
    else {
        return None;
    };
    let shares_color_with_target = typed
        .properties
        .iter()
        .filter_map(positive_parent_quality)
        .any(|quality| quality == &SharedQuality::Color);
    let excludes_others = typed
        .properties
        .iter()
        .any(|prop| matches!(prop, FilterProp::Another | FilterProp::DistinctFrom { .. }));
    (shares_color_with_target && excludes_others).then_some(typed)
}

/// CR 701.26a/b: a mass tap/untap instruction — its affected population is a
/// filter, not the chosen target a `ParentTarget` binding would name.
fn mass_tap_state_population(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::SetTapState {
            scope: EffectScope::All,
            ..
        }
    )
}

/// CR 611.2a + CR 608.2c: the mass counterpart of a "those creatures get +N/+M"
/// rider bound to the chosen target (`Pump { ParentTarget }`) — a `PumpAll` over
/// the Radiance fan-out `population`, chained after the target's own `Pump`.
/// `Another` is "other than the source", which would not exclude the chosen
/// target (already pumped by its own `Pump`), so it is restated as
/// `DistinctFrom { ParentTarget }`.
fn radiance_fanout_rider(
    rider: &AbilityDefinition,
    population: &TypedFilter,
) -> Option<AbilityDefinition> {
    let Effect::Pump {
        power,
        toughness,
        target: TargetFilter::ParentTarget,
    } = &*rider.effect
    else {
        return None;
    };
    let mut filter = population.clone();
    filter
        .properties
        .retain(|prop| !matches!(prop, FilterProp::Another | FilterProp::DistinctFrom { .. }));
    filter.properties.push(FilterProp::DistinctFrom {
        reference: Box::new(TargetFilter::ParentTarget),
    });
    let mut fanout = rider.clone();
    fanout.sub_ability = None;
    *fanout.effect = Effect::PumpAll {
        power: power.clone(),
        toughness: toughness.clone(),
        target: TargetFilter::Typed(filter),
    };
    Some(fanout)
}

/// CR 601.2c: a `Pump` whose target is its own declared target instance
/// ("[up to one] [other] target creature gets +N/+M"), not an inherited anaphor.
fn declares_pump_target(effect: &Effect) -> bool {
    matches!(
        effect,
        Effect::Pump {
            target: TargetFilter::Typed(_),
            ..
        }
    )
}

/// CR 601.2h: whether `condition` reads only the mana spent to cast the source
/// ("if {C} was spent to cast this spell"), in either its canonical
/// `QuantityCheck { ManaSpentToCast }` form or the legacy `ManaColorSpent` form.
fn is_mana_spent_gate(condition: &AbilityCondition) -> bool {
    match condition {
        AbilityCondition::ManaColorSpent { .. } => true,
        AbilityCondition::QuantityCheck {
            lhs:
                QuantityExpr::Ref {
                    qty: QuantityRef::ManaSpentToCast { .. },
                },
            ..
        } => true,
        AbilityCondition::Not { condition } => is_mana_spent_gate(condition),
        AbilityCondition::And { conditions } | AbilityCondition::Or { conditions } => {
            !conditions.is_empty() && conditions.iter().all(is_mana_spent_gate)
        }
        _ => false,
    }
}

/// CR 608.2c + CR 601.2h: instructions are followed in the order written, each
/// with its own gate. A clause gated on the mana spent to cast the spell that
/// directly follows another such clause ("<A> if {R} was spent to cast this
/// spell, and <B> if {G} was spent to cast this spell", or the same as two
/// sentences) is an independent instruction: its gate reads the spell's payment,
/// never the previous clause's effect or gate. Stamp it with the independent
/// OR-branch marker (`SiblingCondition::ReplicatedOrBranch` on a
/// `SequentialSibling`) so it is still evaluated when the previous clause's gate
/// is false.
///
/// Only a gate that DIFFERS from the previous gated clause's (another color or
/// another threshold) is independent. A clause repeating the same gate is the
/// "then" continuation of one gated instruction ("if five or more mana was spent
/// to cast that spell, you may exile ~, then return it to the battlefield") and
/// keeps its `ContinuationStep` link so it still follows the first step.
fn mark_independent_mana_spent_gates(defs: &mut [AbilityDefinition]) {
    let mut previous_gate: Option<AbilityCondition> = None;
    for def in defs {
        let gate = def.condition.clone().filter(is_mana_spent_gate);
        if gate.is_some() && previous_gate.is_some() && gate != previous_gate {
            def.sub_link = SubAbilityLink::SequentialSibling;
            def.sibling_condition = SiblingCondition::ReplicatedOrBranch;
        }
        previous_gate = gate;
    }
}

/// CR 701.20e + CR 608.2c: In "Look at the top N cards of your library. You
/// may put those cards on the bottom of your library in any order" (Petals of
/// Insight / Lim-Dûl's Vault class), "those cards" names the set the look
/// instruction showed the player (CR 701.20e: a looked-at card is shown only to
/// the specified player). The placement lowers as an imperative
/// `PutAtLibraryPosition` over a `TrackedSet`; rebind it to a `DigSource::PriorLook`
/// Dig that routes the looked-at set to the bottom via the shared ledger.
///
/// ADMISSION: only a WHOLE-SET instruction is rebound. The rewrite routes the
/// entire private-look ledger to the rest destination, so it is faithful only
/// when the noun phrase names the whole looked-at set ("put those cards …").
/// An explicit subset — "put one of those cards …" (Preferred Selection) —
/// states its own cardinality, and erasing it would silently place every
/// looked-at card; such placements keep their declarative shape until their
/// selection semantics are implemented (CR 608.2c + CR 608.2d).
///
/// This is the SOURCE-ORDER binding authority: `defs` holds only the clauses
/// assembled before this one, so the selected producer cannot be a later
/// instruction. Every clause emitted between the producer and this consumer must
/// be lookback-transparent — otherwise "those cards" is no longer anchored to
/// that look and the placement keeps its declarative shape. The producer's
/// player authority is carried onto the consumer (a look at "target player's
/// library" places that library's cards, not the controller's), and the
/// consumer's own clause text decides the rest order. The separate optional
/// instruction and its "if you do" chain are preserved: only the effect is
/// rebound, the def's other fields are untouched.
///
/// Returns true when the placement was rebound.
fn bind_those_cards_bottom_to_prior_look(
    current: &mut AbilityDefinition,
    defs: &[AbilityDefinition],
    clause_text_lower: &str,
    env: &AssemblyEnv,
) -> bool {
    let Effect::PutAtLibraryPosition {
        position: LibraryPosition::Bottom,
        target: TargetFilter::TrackedSet { .. },
        arranger,
        ..
    } = &*current.effect
    else {
        return false;
    };
    // CR 608.2c + CR 701.20e: the rewrite places the WHOLE looked-at set, so it
    // is admitted only for whole-set grammar. See the ADMISSION note above.
    if !super::library_placement_puts_whole_noun_phrase_set(clause_text_lower) {
        return false;
    }
    // CR 401.4: "in any order" is the player's arrangement instruction, not the
    // looked-at order; "in a random order" is a distinct randomization.
    let rest_order = if scan_contains_phrase(clause_text_lower, "in a random order") {
        DigRestOrder::Random
    } else if arranger.is_some() || scan_contains_phrase(clause_text_lower, "in any order") {
        DigRestOrder::PlayerChoice
    } else {
        DigRestOrder::Preserve
    };
    let Some(bound_index) = env.resolve(
        defs,
        AntecedentSelector::LastWithRole(AntecedentRole::DigBarePrivatePeek),
        None,
        OnMiss::Ignore,
    ) else {
        return false;
    };
    // CR 608.2c: instructions are followed in the order written. A clause that
    // resolves between the look and this placement either is lookback-transparent
    // or breaks the anaphor's anchor.
    if !defs[bound_index + 1..]
        .iter()
        .all(|d| clause_is_dig_lookback_transparent(&d.effect))
    {
        return false;
    }
    let Effect::Dig {
        player: producer_player,
        source: DigSource::Library,
        ..
    } = &*defs[bound_index].effect
    else {
        return false;
    };
    *current.effect = Effect::Dig {
        player: producer_player.clone(),
        count: QuantityExpr::Fixed { value: 0 },
        keep_count: Some(0),
        keep_count_expr: None,
        up_to: false,
        filter: TargetFilter::Any,
        destination: None,
        rest_destination: Some(Zone::Library),
        rest_remainder: DigRestRemainder::Route,
        rest_split_top_count: None,
        rest_order,
        reveal: false,
        enter_tapped: false,
        enters_attacking: false,
        source: DigSource::PriorLook,
        enter_with_counters: vec![],
        second_keep: None,
        constraint: None,
    };
    if current.description.is_none() {
        current.description =
            Some("Put those cards on the bottom of your library in any order".to_string());
    }
    true
}

/// CR 608.2c: whether the clause after `prev_boundary` is a coordinated predicate
/// of the SAME printed sentence. A `Comma`/`Then` boundary continues it; a
/// `Sentence` boundary, or none at all (the chain root), starts a new one. The
/// single test for sentence-scoped duration distribution in `assemble_effect_chain`.
fn boundary_continues_sentence(prev_boundary: Option<ClauseBoundary>) -> bool {
    matches!(
        prev_boundary,
        Some(ClauseBoundary::Comma) | Some(ClauseBoundary::Then)
    )
}

/// CR 603.4 + CR 603.7c + CR 603.7e + CR 400.7: retain a delayed source-zone
/// intervening-if on the delayed payload only when every leaf in its Boolean
/// tree is the source-zone predicate. Mixed trees must remain on the ordinary
/// wrapper path, where the exhaustive condition bridge rejects unsupported
/// source-zone semantics instead of checking them at the wrong time.
fn is_delayed_source_zone_condition(condition: &StaticCondition) -> bool {
    match condition {
        StaticCondition::SourceInZone { .. } => true,
        StaticCondition::Not { condition } => is_delayed_source_zone_condition(condition),
        StaticCondition::And { conditions } | StaticCondition::Or { conditions } => {
            !conditions.is_empty() && conditions.iter().all(is_delayed_source_zone_condition)
        }
        StaticCondition::DevotionGE { .. }
        | StaticCondition::IsPresent { .. }
        | StaticCondition::ChosenColorIs { .. }
        | StaticCondition::ChosenLabelIs { .. }
        | StaticCondition::QuantityComparison { .. }
        | StaticCondition::QuantityQuality { .. }
        | StaticCondition::HasMaxSpeed
        | StaticCondition::SpeedGE { .. }
        | StaticCondition::DayNightIs { .. }
        | StaticCondition::HasCounters { .. }
        | StaticCondition::CastVariantPaid { .. }
        | StaticCondition::RecipientHasCounters { .. }
        | StaticCondition::ClassLevelGE { .. }
        | StaticCondition::DefendingPlayerControls { .. }
        | StaticCondition::IsDefendingPlayer { .. }
        | StaticCondition::SourceAttackingAlone
        | StaticCondition::SourceIsAttacking
        | StaticCondition::SourceIsBlocking
        | StaticCondition::SourceIsBlocked
        | StaticCondition::IsMonarch { .. }
        | StaticCondition::HasBoon { .. }
        | StaticCondition::IsInitiative
        | StaticCondition::NoMonarch
        | StaticCondition::HasCityBlessing
        | StaticCondition::HasEnduringStory
        | StaticCondition::CompletedADungeon
        | StaticCondition::WasStartingPlayer { .. }
        | StaticCondition::SpellCastWithVariantThisTurn { .. }
        | StaticCondition::AnyPlayerAttackedYouLastTurn { .. }
        | StaticCondition::PlayerAttackedPlayer { .. }
        | StaticCondition::OpponentPoisonAtLeast { .. }
        | StaticCondition::PlayerIsPoisoned { .. }
        | StaticCondition::UnlessPay { .. }
        | StaticCondition::Unrecognized { .. }
        | StaticCondition::DuringYourTurn
        | StaticCondition::CurrentPhaseIs { .. }
        | StaticCondition::FirstCombatPhaseOfTurn
        | StaticCondition::DuringOpponentsTurn
        | StaticCondition::SharesColorWithMostCommonColorAmongPermanents
        | StaticCondition::SourceEnteredThisTurn
        | StaticCondition::SourceHasDealtDamage { .. }
        | StaticCondition::SourceExertedThisTurn
        | StaticCondition::WasCast { .. }
        | StaticCondition::IsRingBearer
        | StaticCondition::RingLevelAtLeast { .. }
        | StaticCondition::ControlsCommander { .. }
        | StaticCondition::SourceIsTapped
        | StaticCondition::IsTapped { .. }
        | StaticCondition::SourceIsFaceUp
        | StaticCondition::SourceIsSaddled
        | StaticCondition::SourceControllerEquals { .. }
        | StaticCondition::SourceIsEquipped
        | StaticCondition::SourceIsEnchanted
        | StaticCondition::SourceIsMonstrous
        | StaticCondition::SourceIsHarnessed
        | StaticCondition::SourceIsSolved
        | StaticCondition::SourceAttachedToCreature
        | StaticCondition::SourceMatchesFilter { .. }
        | StaticCondition::TopOfLibraryMatches { .. }
        | StaticCondition::RecipientMatchesFilter { .. }
        | StaticCondition::RecipientAttackingOwnerTarget { .. }
        | StaticCondition::SourceIsPaired
        | StaticCondition::EnchantedIsFaceDown
        | StaticCondition::AdditionalCostPaid
        | StaticCondition::CastingAsVariant { .. }
        | StaticCondition::None => false,
    }
}

/// CR 608.2c: true when a later instruction names every token just created as one
/// group ("They gain haste", "Sacrifice them"), so it reads the same whether the
/// tokens came from one batch or from one batch per player.
fn collective_token_rider(def: &AbilityDefinition) -> bool {
    if def.sub_ability.is_some()
        || def.else_ability.is_some()
        || def.repeat_for.is_some()
        || def.repeat_until.is_some()
        || def.player_scope.is_some()
        || def.modal.is_some()
        || !def.mode_abilities.is_empty()
        || def.condition.is_some()
        || def.unless_pay.is_some()
        || def.optional
        || !super::lower::effect_targets_last_created(&def.effect)
    {
        return false;
    }
    match def.effect.as_ref() {
        Effect::GenericEffect {
            static_abilities,
            target,
            ..
        } => {
            target
                .as_ref()
                .is_none_or(|t| *t == TargetFilter::LastCreated)
                && !static_abilities.is_empty()
                && static_abilities.iter().all(|s| {
                    s.affected.as_ref().or(target.as_ref()) == Some(&TargetFilter::LastCreated)
                })
        }
        Effect::CreateDelayedTrigger { effect, .. } => collective_token_rider(effect),
        Effect::Sacrifice {
            count: crate::types::ability::SacrificeSelection::EntireReferent,
            ..
        } => true,
        _ => false,
    }
}

/// CR 608.2c + CR 118.12: `greater` is the difference payment gated by the exact
/// complement of `lesser`'s "less than or equal to" comparison.
fn is_greater_difference_payment_branch(
    lesser: &AbilityDefinition,
    greater: &AbilityDefinition,
) -> bool {
    let (
        None,
        None,
        Some(AbilityCondition::QuantityCheck {
            lhs,
            comparator: Comparator::LE,
            rhs,
        }),
        Some(AbilityCondition::QuantityCheck {
            lhs: greater_lhs,
            comparator: Comparator::GT,
            rhs: greater_rhs,
        }),
    ) = (
        &lesser.sub_ability,
        &lesser.else_ability,
        &lesser.condition,
        &greater.condition,
    )
    else {
        return false;
    };
    lhs == greater_lhs
        && rhs == greater_rhs
        && matches!(
            *greater.effect,
            Effect::PayCost {
                scale: Some(QuantityExpr::Difference { .. }),
                ..
            }
        )
}

/// The "Then shuffle" both branches end with.
fn find_shuffle_tail(def: &AbilityDefinition) -> Option<&AbilityDefinition> {
    if matches!(*def.effect, Effect::Shuffle { .. }) {
        return Some(def);
    }
    def.sub_ability.as_deref().and_then(find_shuffle_tail)
}

#[cfg(test)]
pub(crate) fn assemble_effect_chain(ir: &EffectChainIr) -> AbilityDefinition {
    assemble_effect_chain_with_provenance(ir).value
}

// CR 400.7j + CR 603.7c: on decline the optional move does not happen.
// The delayed return follows the public-zone arrival of the preceding exile.
fn optional_decline_exile_origin(
    defs: &[AbilityDefinition],
    arena: &Arena,
    pending: ClauseId,
    installer: &AbilityDefinition,
) -> Option<Zone> {
    let [.., exile, optional] = defs else {
        return None;
    };
    let NodeProvenance {
        origin: Some(exile_id),
        role: NodeRole::Primary,
    } = arena.prov_at(defs.len() - 2)?
    else {
        return None;
    };
    let NodeProvenance {
        origin: Some(optional_id),
        role: NodeRole::Primary,
    } = arena.prov_at(defs.len() - 1)?
    else {
        return None;
    };
    if exile_id.0.checked_add(1) != Some(optional_id.0)
        || optional_id.0.checked_add(1) != Some(pending.0)
        || optional.sub_link != SubAbilityLink::SequentialSibling
        || installer.sub_link != SubAbilityLink::SequentialSibling
        || exile.optional
        || exile.condition.is_some()
        || exile.multi_target.is_some()
        || exile.sub_ability.is_some()
        || optional.sub_ability.is_some()
        || optional.multi_target.is_some()
        || optional.condition.is_some()
    {
        return None;
    }
    match exile.effect.as_ref() {
        Effect::ChangeZone {
            destination: Zone::Exile,
            target,
            ..
        } if matches!(target, TargetFilter::Typed(_))
            && effect_has_stack_target_declaration(&exile.effect) =>
        {
            Some(Zone::Exile)
        }
        Effect::StartYourEngines { .. }
        | Effect::ChangeSpeed { .. }
        | Effect::DealDamage { .. }
        | Effect::ApplyPostReplacementDamage { .. }
        | Effect::ResumeDamageBatch { .. }
        | Effect::EachDealsDamageEqualToPower { .. }
        | Effect::EachSourceDealsDamage { .. }
        | Effect::Draw { .. }
        | Effect::Pump { .. }
        | Effect::PairWith { .. }
        | Effect::Destroy { .. }
        | Effect::Regenerate { .. }
        | Effect::RemoveAllDamage { .. }
        | Effect::Counter { .. }
        | Effect::CounterAll { .. }
        | Effect::Token { .. }
        | Effect::GainLife { .. }
        | Effect::LoseLife { .. }
        | Effect::SetTapState { .. }
        | Effect::RemoveCounter { .. }
        | Effect::Sacrifice { .. }
        | Effect::DiscardCard { .. }
        | Effect::Mill { .. }
        | Effect::Scry { .. }
        | Effect::PumpAll { .. }
        | Effect::DamageAll { .. }
        | Effect::DamageEachPlayer { .. }
        | Effect::DestroyAll { .. }
        | Effect::ChangeZone { .. }
        | Effect::ChangeZoneAll { .. }
        | Effect::Dig { .. }
        | Effect::GainControl { .. }
        | Effect::GainControlAll { .. }
        | Effect::ControlNextTurn { .. }
        | Effect::Attach { .. }
        | Effect::UnattachAll { .. }
        | Effect::Surveil { .. }
        | Effect::Fight { .. }
        | Effect::Bounce { .. }
        | Effect::BounceAll { .. }
        | Effect::Explore
        | Effect::ExploreAll { .. }
        | Effect::Investigate
        | Effect::Tribute { .. }
        | Effect::TimeTravel
        | Effect::BecomeMonarch { .. }
        | Effect::NoOp
        | Effect::Proliferate
        | Effect::ProliferateTarget { .. }
        | Effect::Populate
        | Effect::Clash
        | Effect::ExileTopCardContest { .. }
        | Effect::Behold { .. }
        | Effect::EndTheTurn
        | Effect::EndCombatPhase
        | Effect::Vote { .. }
        | Effect::SeparateIntoPiles { .. }
        | Effect::SwitchPT { .. }
        | Effect::CopySpell { .. }
        | Effect::EpicCopy { .. }
        | Effect::CastCopyOfCard { .. }
        | Effect::CopyTokenOf { .. }
        | Effect::CreateTokenCopyFromPool { .. }
        | Effect::Myriad
        | Effect::Encore
        | Effect::CombineHost { .. }
        | Effect::ChooseAugmentAndCombineWithHost { .. }
        | Effect::Meld { .. }
        | Effect::ExileHaunting { .. }
        | Effect::HideawayConceal { .. }
        | Effect::CopyTokenBlockingAttacker { .. }
        | Effect::BecomeCopy { .. }
        | Effect::ChoosePermanent { .. }
        | Effect::GainActivatedAbilitiesOfTarget { .. }
        | Effect::ChooseCard { .. }
        | Effect::PutCounter { .. }
        | Effect::ChooseCounterKind { .. }
        | Effect::PutChosenCounter { .. }
        | Effect::PutCounterAll { .. }
        | Effect::MultiplyCounter { .. }
        | Effect::ChooseCounterAdjustment { .. }
        | Effect::DoublePT { .. }
        | Effect::DoublePTAll { .. }
        | Effect::MoveCounters { .. }
        | Effect::ReproduceEventCounters { .. }
        | Effect::Animate { .. }
        | Effect::ReturnAsAura { .. }
        | Effect::RegisterBending { .. }
        | Effect::GenericEffect { .. }
        | Effect::Cleanup { .. }
        | Effect::Mana { .. }
        | Effect::Discard { .. }
        | Effect::Shuffle { .. }
        | Effect::Transform { .. }
        | Effect::FlipPermanent { .. }
        | Effect::SearchLibrary { .. }
        | Effect::SearchOutsideGame { .. }
        | Effect::OpenBoosterPack { .. }
        | Effect::RevealHand { .. }
        | Effect::RevealFromHand { .. }
        | Effect::Reveal { .. }
        | Effect::RevealChosenNumbers { .. }
        | Effect::RevealTop { .. }
        | Effect::ExileTop { .. }
        | Effect::ExileFaceDownPile { .. }
        | Effect::TargetOnly { .. }
        | Effect::Choose { .. }
        | Effect::OpponentGuess { .. }
        | Effect::SwapChosenLabels { .. }
        | Effect::ChooseDamageSource { .. }
        | Effect::Suspect { .. }
        | Effect::Unsuspect { .. }
        | Effect::Connive { .. }
        | Effect::PhaseOut { .. }
        | Effect::PhaseIn { .. }
        | Effect::ForceBlock { .. }
        | Effect::ForceAttack { .. }
        | Effect::SolveCase
        | Effect::BecomePrepared { .. }
        | Effect::BecomeUnprepared { .. }
        | Effect::BecomeSaddled { .. }
        | Effect::SetClassLevel { .. }
        | Effect::CreateDelayedTrigger { .. }
        | Effect::AddTargetReplacement { .. }
        | Effect::AddRestriction { .. }
        | Effect::ReduceNextSpellCost { .. }
        | Effect::GrantNextSpellAbility { .. }
        | Effect::AddPendingETBCounters { .. }
        | Effect::AddPendingEntersModifications { .. }
        | Effect::CreateEmblem { .. }
        | Effect::CreateBoon { .. }
        | Effect::NoteNumber { .. }
        | Effect::PayCost { .. }
        | Effect::CastFromZone { .. }
        | Effect::FreeCastFromZones { .. }
        | Effect::ExileResolvingSpellInsteadOfGraveyard { .. }
        | Effect::PreventDamage { .. }
        | Effect::CreateDamageReplacement { .. }
        | Effect::CreateDrawReplacement { .. }
        | Effect::CreatePlaneswalkReplacement { .. }
        | Effect::LoseTheGame { .. }
        | Effect::WinTheGame { .. }
        | Effect::RollDie { .. }
        | Effect::FlipCoins { .. }
        | Effect::RingTemptsYou
        | Effect::VentureIntoDungeon
        | Effect::VentureInto { .. }
        | Effect::TakeTheInitiative
        | Effect::ArrangeLibraryTop { .. }
        | Effect::ArrangePlanarDeckTop { .. }
        | Effect::Planeswalk
        | Effect::AbandonScheme
        | Effect::ChaosEnsues
        | Effect::ReverseTurnOrder
        | Effect::RedistributeLifeTotals
        | Effect::OpenAttractions { .. }
        | Effect::RollToVisitAttractions
        | Effect::AssembleContraptions { .. }
        | Effect::AssembleContraptionsFromRollDifference
        | Effect::CrankContraptions { .. }
        | Effect::ReassembleContraption { .. }
        | Effect::AssembleContraptionOnSprocket { .. }
        | Effect::ReassembleContraptionOnSprocket { .. }
        | Effect::PutSticker { .. }
        | Effect::ApplySticker { .. }
        | Effect::ProcessRadCounters
        | Effect::GrantCastingPermission { .. }
        | Effect::ChooseFromZone { .. }
        | Effect::RememberCard { .. }
        | Effect::NoteManaSpent
        | Effect::ForEachCategory { .. }
        | Effect::ChooseObjectsIntoTrackedSet { .. }
        | Effect::ChooseAndSacrificeRest { .. }
        | Effect::EachPlayerCopyChosen { .. }
        | Effect::Exploit { .. }
        | Effect::GainEnergy { .. }
        | Effect::GivePlayerCounter { .. }
        | Effect::LoseAllPlayerCounters { .. }
        | Effect::ExileFromTopUntil { .. }
        | Effect::RevealUntil { .. }
        | Effect::Discover { .. }
        | Effect::BidLife { .. }
        | Effect::PhysicalContest { .. }
        | Effect::Heist { .. }
        | Effect::HeistExile
        | Effect::Cascade
        | Effect::Ripple { .. }
        | Effect::MiracleCast { .. }
        | Effect::MadnessCast { .. }
        | Effect::PutAtLibraryPosition { .. }
        | Effect::ChooseDrawnThisTurnPayOrTopdeck { .. }
        | Effect::PutOnTopOrBottom { .. }
        | Effect::GiftDelivery { .. }
        | Effect::Goad { .. }
        | Effect::GoadAll { .. }
        | Effect::Detain { .. }
        | Effect::SetRoomDoorLock { .. }
        | Effect::ExchangeControl { .. }
        | Effect::ChangeTargets { .. }
        | Effect::Manifest { .. }
        | Effect::ManifestDread
        | Effect::Cloak { .. }
        | Effect::TurnFaceUp { .. }
        | Effect::TurnFaceDown { .. }
        | Effect::ExtraTurn { .. }
        | Effect::GrantExtraLoyaltyActivations { .. }
        | Effect::SkipNextTurn { .. }
        | Effect::SkipNextStep { .. }
        | Effect::AdditionalPhase { .. }
        | Effect::ModifyAnnouncedX { .. }
        | Effect::Double { .. }
        | Effect::RuntimeHandled { .. }
        | Effect::Incubate { .. }
        | Effect::Amass { .. }
        | Effect::EmpowerJace { .. }
        | Effect::Monstrosity { .. }
        | Effect::HordePlayCard { .. }
        | Effect::Specialize
        | Effect::Renown { .. }
        | Effect::Bolster { .. }
        | Effect::Adapt { .. }
        | Effect::Learn
        | Effect::Forage
        | Effect::CompletePlayerAction { .. }
        | Effect::Harness
        | Effect::CollectEvidence { .. }
        | Effect::Endure { .. }
        | Effect::BlightEffect { .. }
        | Effect::Seek { .. }
        | Effect::SetLifeTotal { .. }
        | Effect::ExchangeLifeWithStat { .. }
        | Effect::ExchangeLifeTotals { .. }
        | Effect::SetDayNight { .. }
        | Effect::GiveControl { .. }
        | Effect::RemoveFromCombat { .. }
        | Effect::BecomeBlocked { .. }
        | Effect::Conjure { .. }
        | Effect::CreateCardCopyByName { .. }
        | Effect::ApplyPerpetual { .. }
        | Effect::Intensify { .. }
        | Effect::DraftFromSpellbook { .. }
        | Effect::ChooseOneOf { .. }
        | Effect::SetSchemeInMotion { .. }
        | Effect::ReselectAttackTarget { .. }
        | Effect::Unimplemented { .. } => None,
    }
}

fn is_single_token_result_node(def: &AbilityDefinition) -> bool {
    def.sub_ability.is_none()
        && def.else_ability.is_none()
        && def.cost.is_none()
        && def.unless_pay.is_none()
        && def.optional_for.is_none()
        && def.optional_player.is_none()
        && def.player_scope.is_none()
        && def.repeat_for.is_none()
        && def.repeat_until.is_none()
        && def.modal.is_none()
        && def.instruction_join == InstructionJoin::Own
        && def.unlowered_guard.is_none()
}

/// CR 608.2c + CR 614.6: Read the declared creation's settled result, including
/// zero tokens when a replacement leaves none. CR 118.12: If the player does not
/// choose to pay the optional cost, the gated creation is skipped. Check that the
/// lowered clauses are still adjacent before relinking.
fn bind_token_creation_result(
    defs: &[AbilityDefinition],
    env: &AssemblyEnv,
    ir: &EffectChainIr,
    reader_clause: &ClauseIr,
    read: TokenCreationResultRead,
) -> Option<(usize, AbilityCondition)> {
    let TokenCreationResultRead::Bound { producer, payment } = read else {
        return None;
    };
    if ir.repeat_until.is_some() {
        return None;
    }

    let resolve_flat = |id| {
        let clause = ir.clauses.iter().find(|clause| clause.id == id)?;
        let index = env.resolve(defs, AntecedentSelector::Clause(id), None, OnMiss::Ignore)?;
        let primary = env.arena.prov_at(index)?;
        let emission_count = env
            .arena
            .order
            .iter()
            .filter(|&&node| env.arena.node(node).prov.origin == Some(id))
            .take(2)
            .count();
        (clause.is_flat_token_result_clause()
            && primary.role == NodeRole::Primary
            && emission_count == 1
            && is_single_token_result_node(&defs[index]))
        .then_some(index)
    };
    let reader = resolve_flat(reader_clause.id)?;
    let reader_def = &defs[reader];
    if reader_def.sub_link != SubAbilityLink::SequentialSibling
        || reader_def.optional
        || reader_def.condition.is_some()
    {
        return None;
    }

    let producer_index = resolve_flat(producer)?;
    let producer = &defs[producer_index];
    if producer_index + 1 != reader
        || producer.optional
        || !matches!(
            &*producer.effect,
            Effect::Token { .. } | Effect::CopyTokenOf { .. }
        )
        || (producer_index != 0 && producer.sub_link != SubAbilityLink::SequentialSibling)
    {
        return None;
    }

    let condition = match (payment, producer.condition.as_ref()) {
        (None, None) => no_token_created_this_way(),
        (Some(payment), Some(gate)) if gate.is_optional_effect_performed() => {
            let payment_index = resolve_flat(payment)?;
            let payment = &defs[payment_index];
            if payment_index + 1 != producer_index
                || !payment.optional
                || !matches!(
                    &*payment.effect,
                    Effect::PayCost {
                        payer: TargetFilter::Controller,
                        ..
                    }
                )
                || (payment_index != 0 && payment.sub_link != SubAbilityLink::SequentialSibling)
                || payment
                    .condition
                    .as_ref()
                    .is_some_and(AbilityCondition::has_when_you_do_marker)
            {
                return None;
            }
            AbilityCondition::Or {
                conditions: vec![
                    AbilityCondition::Not {
                        condition: Box::new(AbilityCondition::effect_performed()),
                    },
                    no_token_created_this_way(),
                ],
            }
        }
        _ => return None,
    };
    Some((reader, condition))
}

/// Whether the instruction an "if it's a [type]" gate
/// governs acts on the parent target — the object its "it" names. Reads every
/// object slot of the instruction: the slots `effect_parent_ref_slots` surfaces
/// (its `target_filter()` plus the hidden ones), and the copy recipient, which
/// that authority leaves to `become_copy::resolve`. A copy effect's recipient
/// is the object that "becomes a copy", so "If it's a creature, it
/// becomes a copy of …" gates on the recipient, not on the copy source.
fn effect_acts_on_parent_target(effect: &Effect) -> bool {
    let copy_recipient = match effect {
        Effect::BecomeCopy { recipient, .. } => recipient.filter(),
        _ => None,
    };
    crate::types::ability::effect_parent_ref_slots(effect)
        .into_iter()
        .chain(copy_recipient)
        .any(|filter| matches!(filter, TargetFilter::ParentTarget))
}

fn effect_acts_on_trigger_subject(effect: &Effect) -> bool {
    crate::types::ability::effect_parent_ref_slots(effect)
        .into_iter()
        .any(|filter| matches!(filter, TargetFilter::TriggeringSource))
}

/// CR 608.2d: "you may" plus exactly one card from outside the game is a choice
/// of zero or one card, so the card choice itself offers the decline and this
/// clause needs no yes/no question. An "up to N" count already allows zero. An
/// exact count above one keeps the question: "you may reveal exactly two cards"
/// (Extrapolate the Impossible) never allows one.
///
/// A trigger's leading "you may" is stamped again after assembly (CR 603.5), so
/// North Wind Avatar and Wizened Arbiter still ask first.
fn fold_may_into_outside_game_choice(def: &mut AbilityDefinition) {
    let Effect::SearchOutsideGame { count, .. } = &mut *def.effect else {
        return;
    };
    let one = QuantityExpr::Fixed { value: 1 };
    if !def.optional || !(count.is_up_to() || *count == one) {
        return;
    }
    if *count == one {
        *count = QuantityExpr::up_to(one);
    }
    def.optional = false;
    def.optional_for = None;
    // CR 608.2d: no gate opens, so no announcer exists.
    def.optional_player = None;
}

pub(crate) fn assemble_effect_chain_with_provenance(
    ir: &EffectChainIr,
) -> crate::parser::oracle_ir::history_provenance::Lowered<AbilityDefinition> {
    let mut history_transport =
        crate::parser::oracle_ir::history_provenance::HistoryTransport::default();
    // Declare every committed occurrence, including a clause a later fold removes.
    // An untransported producer stays explicitly dangling instead of losing its record.
    for clause in &ir.clauses {
        for pending in &clause.parsed.history {
            history_transport.capture(pending.committed(clause.id), None);
        }
    }
    let _chain = tracing::debug_span!(target: "engine::parser::binding", "chain", kind = ?ir.kind, clauses = ir.clauses.len()).entered();
    let kind = ir.kind;
    let continuation_kind = ir.continuation_kind.unwrap_or(AbilityKind::Spell);

    // ── Phase 1: ClauseIr → AbilityDefinition ──────────────────────────
    let mut defs: Vec<AbilityDefinition> = Vec::new();
    // U6-B1: emit-time provenance + role registries. Populated below, consumed by
    // nothing yet (U6-C). `observe` is called after every statement that changes
    // `defs.len()` — a pop followed by a push inside one region would otherwise
    // let the new node silently inherit the popped node's provenance.
    let mut env = AssemblyEnv::default();
    // CR 608.2c: Boundary that followed the previous normal-path clause. Used to
    // stamp each clause's `sub_link` — a `Sentence` boundary before this clause
    // makes it a `SequentialSibling` (independent following instruction); a
    // `Comma`/`Then`/no boundary makes it a within-clause `ContinuationStep`.
    let mut prev_boundary: Option<ClauseBoundary> = None;
    // CR 611.2a + CR 608.2c: the window stated by the sentence currently being
    // assembled. A duration printed at the head of a sentence scopes every
    // coordinated predicate of THAT sentence — "Until your next turn, your life total
    // can't change and you gain protection from everything" is one window over two
    // predicates — so a later clause of the same sentence that states no window of
    // its own takes this one. Reset at every `Sentence` boundary, which is the
    // printed end of the sentence (`sub_link_after_boundary`'s other side).
    //
    // This is the seam the #7923 work left open: `with_clause_chain_duration` walks
    // only a SINGLE clause's `sub_ability` chain, so a coordinated clause that the
    // clause splitter minted as its own `ClauseIr` (Dovin Baan's "and its activated
    // abilities can't be activated") was never reached, and its carrier stayed unset
    // while the head printed `UntilNextTurnOf`. Measured on the corpus at #7962: the
    // four cards in that gap (Dovin Baan, Edifice of Authority, Mythos of Vadrok,
    // Teferi's Protection) expire a full turn early without this stamp.
    //
    // Scope is `duration_governs`-shaped and sentinel-gated inside
    // `stamp_governed_chain_duration`, so one-shot instructions are never stamped and
    // a clause that printed its own window keeps it (CR 608.2c — read the whole text).
    let mut sentence_duration: Option<Duration> = None;
    // CR 603.7 + CR 608.2c: record delayed-payload relocations during the clause
    // loop and execute them only after every later clause has performed its
    // top-level binding work against today's unchanged `defs` shape.
    let mut pending_relocations: Vec<PendingRelocation> = Vec::new();
    // CR 608.2c: `defs` index where the most recent clause that emitted a def
    // begins, and where the clause being assembled begins. A plural/singular
    // subject anaphor binds against the previous clause's defs only.
    let mut previous_clause_start = 0usize;
    let mut this_clause_start = 0usize;
    // Keep the grammatical binding by clause identity while its emitted
    // definitions are relocated and their token operands are refined.
    let mut contextual_delayed_clauses = std::collections::HashSet::new();
    for (clause_index, clause_ir) in ir.clauses.iter().enumerate() {
        if matches!(
            &clause_ir.parsed.effect,
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::WhenDies { .. }
                    | DelayedTriggerCondition::WhenLeavesPlayFiltered { .. }
                    | DelayedTriggerCondition::WhenEntersBattlefield { .. },
                uses_tracked_set: true,
                ..
            }
        ) {
            contextual_delayed_clauses.insert(clause_ir.id);
        }

        let _clause = tracing::debug_span!(target: "engine::parser::binding", "clause", clause_id = ?clause_ir.id, fragment = ?clause_ir.source.fragment(), source_span = ?clause_ir.source.span()).entered();
        if defs.len() > this_clause_start {
            previous_clause_start = this_clause_start;
        }
        this_clause_start = defs.len();
        // CR 608.2c: a clause that does not continue the previous clause's sentence
        // starts a new one, so the old sentence's window ends here. Cleared at the
        // loop top rather than only on the emitting path, because special and
        // absorbed clauses advance `prev_boundary` too: a new sentence opened by
        // one of them must not hand the previous sentence's window to a following
        // comma-linked clause.
        if !boundary_continues_sentence(prev_boundary) {
            sentence_duration = None;
        }
        // "The arena mirrors `defs`" is load-bearing for every binding below, and it
        // is asserted HERE, at the one point every clause path must pass through.
        //
        // `settle` runs at the end of the normal and special paths, but the five
        // rider `continue`s below skip it. Those are safe today only because their
        // helpers fold into a PRIOR def without changing `defs.len()` — a fact
        // nothing enforced. Asserting at the top of the loop enforces it for every
        // path, including any rider added later: a clause that mutates `defs` without
        // telling the arena is caught on the NEXT clause rather than silently
        // self-healed by `sync_len` (which would push a fresh node carrying the wrong
        // provenance and hand it to role membership).
        env.arena.assert_mirrors(&defs);

        // CR 608.2c: Handle absorbed clauses and special (rider) clauses that
        // modify previous defs rather than emitting new sibling defs. Each path
        // evaluates to `true`; the boundary advance below then runs uniformly so
        // a following normal clause stamps `sub_link` from the correct boundary.
        let handled_as_special: bool = {
            if matches!(clause_ir.disposition, ClauseDisposition::Continue { .. }) {
                // Apply the Continue clause's continuation to the defs built so far
                // (formerly the absorbed `followup_continuation` path).
                if let Some(continuation) = clause_ir.disposition.followup() {
                    // CR 608.2c: thread the clause's own condition as the
                    // continuation gate (the conditional-second-keep fence).
                    apply_clause_continuation(
                        &mut defs,
                        continuation.clone(),
                        clause_ir.condition.as_ref(),
                        kind,
                        &env,
                    );
                    env.observe_continuation(&mut defs, clause_ir.where_x_binding());
                }
                true
            } else if let ClauseDisposition::Absorb { rider, kind } = &clause_ir.disposition {
                // CR 614.1a / CR 701.19c: attach the rider as the tail of the prior
                // def's sub_ability chain instead of overwriting it — multi-target
                // damage spells (Serpentine Spike) populate the chain with
                // continuation events, so the rider must attach AFTER them.
                if let Some(last_def) = defs.last_mut() {
                    append_to_deepest_sub_ability(last_def, Some(rider.clone()));
                }
                // CR 608.2c: a die-exile rider printed after an optional
                // "instead" damage clause is independent of that choice.
                // The bargained branch reaches the appended tail; the
                // unbargained branch needs the same tail in else_ability.
                // The override and its Scry continuation can still be
                // separate top-level defs at this assembly stage.
                if matches!(kind, AbsorbKind::DieExile) {
                    'find_override: for root in defs.iter_mut().rev() {
                        let mut cursor = Some(root);
                        while let Some(def) = cursor {
                            if matches!(
                                def.condition,
                                Some(AbilityCondition::AdditionalCostPaidInstead)
                            ) {
                                if let Some(base_chain) = def.else_ability.as_mut() {
                                    append_to_deepest_sub_ability(base_chain, Some(rider.clone()));
                                } else {
                                    def.else_ability = Some(rider.clone());
                                }
                                break 'find_override;
                            }
                            cursor = def.sub_ability.as_deref_mut();
                        }
                    }
                }
                true
            } else if let ClauseDisposition::BranchOtherwise {
                else_def,
                kind: otherwise_kind,
            } = &clause_ir.disposition
            {
                // CR 608.2c: `otherwise_kind` was determined at PARSE time (whether
                // a prior conditional / opponent-may head existed) — it is NOT
                // recomputed here, so parse-time and lower-time views cannot diverge.
                match otherwise_kind {
                    OtherwiseKind::Bound => {
                        // U6-C2: bind "the most recent conditional def" by ROLE.
                        // Registered where `def.condition` is ACTUALLY set, so the
                        // GenericEffect static-pushdown nodes are skipped exactly as
                        // the old backward scan skipped them.
                        let bound = env.resolve(
                            &defs,
                            AntecedentSelector::LastWithRole(AntecedentRole::Conditional),
                            None,
                            OnMiss::Ignore,
                        );
                        let mut attached = false;
                        if let Some(bound_index) = bound {
                            let d = &mut defs[bound_index];
                            {
                                let mut else_def = else_def.clone();
                                // CR 608.2c: both branches of a conditional inherit
                                // comparison-derived "the difference" from the same
                                // antecedent condition. The else chain is parsed
                                // independently, so bind its deferred placeholder
                                // before attaching it to the conditional definition.
                                let resolution = d
                                    .condition
                                    .as_ref()
                                    .and_then(super::conditions::difference_expr);
                                resolve_difference_anaphor_in_ability(
                                    &mut else_def,
                                    resolution.as_ref(),
                                );
                                // CR 608.2c: when the gated clause acts on the
                                // source (`SelfRef`), the else clause's "it" anaphor
                                // is the same source — rebind its `ParentTarget`
                                // default to `SelfRef` so a self-targeting ability's
                                // else branch is not a no-op against an empty target
                                // list (Repeat Offender's "Otherwise, suspect it").
                                if definition_targets_self_source(d) {
                                    rewrite_else_parent_target_to_self_ref(&mut else_def);
                                }
                                // CR 608.2c: bind the else branch's "that much"
                                // anaphor (`EventContextAmount`) to the if branch's
                                // stable magnitude. The if branch's amount is the
                                // same printed quantity "that much" refers to; on
                                // the else branch the antecedent instruction was
                                // skipped, so the per-instruction `EventContextAmount`
                                // channel reads 0 (Caustic Bronco: "each opponent
                                // loses that much life"). Only a stable antecedent
                                // amount (object-/fixed-bound, not itself
                                // `EventContextAmount`) is propagated.
                                if let Some(stable) = d
                                    .effect
                                    .count_expr()
                                    .filter(|e| is_stable_branch_amount(e))
                                    .cloned()
                                {
                                    rewrite_else_event_context_to_stable(&mut else_def, &stable);
                                }
                                d.else_ability = Some(else_def);
                                attached = true;
                            }
                        }
                        // CR 608.2d + CR 101.4: standalone "If no one does, X" on
                        // an "any opponent/player may" head (Browbeat, Book
                        // Burning). The head has no `condition` — it is made
                        // conditional by `optional_for`. The reward is the
                        // no-one-accepted branch. Synthesize a
                        // `Not(OptionalEffectPerformed)`-gated sub carrying the
                        // reward: on accept the head's chain skips it (signal
                        // true → negated false); on all-decline the runtime
                        // decline path fires it (see `handle_opponent_may_choice`).
                        if !attached {
                            // U6-C2: the guard is the point here — the nearest optional
                            // head may ALREADY have a sub_ability (mutable output state),
                            // in which case the old scan walked PAST it. The role list is
                            // walked back with `NoSubAbility` applied to each candidate;
                            // no output-tree inspection.
                            let bound = env.resolve(
                                &defs,
                                AntecedentSelector::LastWithRole(AntecedentRole::OptionalHead),
                                Some(BindGuard::NoSubAbility),
                                OnMiss::Ignore,
                            );
                            if let Some(bound_index) = bound {
                                let d = &mut defs[bound_index];
                                let mut reward = (**else_def).clone();
                                reward.condition = Some(AbilityCondition::Not {
                                    condition: Box::new(AbilityCondition::effect_performed()),
                                });
                                d.sub_ability = Some(Box::new(reward));
                            }
                        }
                    }
                    OtherwiseKind::Fallback => {
                        defs.push(AbilityDefinition::new(
                            kind,
                            // allow-noncombinator: pre-existing literal relocated verbatim from lower.rs (U6-A byte-identical move); conversion deferred
                            Effect::Unimplemented {
                                name: "otherwise".to_string(),
                                description: Some("Otherwise".to_string()),
                            },
                        ));
                        defs.push(*else_def.clone());
                        env.observe(&defs, Some(clause_ir.id), NodeRole::HandlerProduct);
                    }
                }
                true
            } else if let ClauseDisposition::ReplicatePerKeyword { keywords, kind } =
                &clause_ir.disposition
            {
                // CR 702 / CR 608.2c: replicate the antecedent template clause once
                // per listed keyword. `kind` selects which template shape (and thus
                // helper); the keyword-swap logic lives unchanged in the helpers.
                //
                // U6-C5: both templates are bound by ROLE. These two sites were the
                // last `defs.iter().rev()` scans that no earlier increment had even
                // noticed — they never recursed into a sub-tree, so they are plain
                // "most recent node of role X" bindings and needed no new machinery.
                match kind {
                    ReplicateKind::StaticGrant => {
                        let bound = env.resolve(
                            &defs,
                            AntecedentSelector::LastWithRole(AntecedentRole::GenericEffectHead),
                            None,
                            OnMiss::Ignore,
                        );
                        if let Some(bound_index) = bound {
                            attach_same_is_true_keywords(&mut defs[bound_index], keywords);
                        }
                    }
                    ReplicateKind::CounterPlacement => {
                        let bound = env
                            .resolve(
                                &defs,
                                AntecedentSelector::LastWithRole(
                                    AntecedentRole::KeywordCounterPlacement,
                                ),
                                None,
                                OnMiss::Ignore,
                            )
                            // CR 603.12: the clones are pushed at the TAIL of
                            // `defs` carrying the template's target VERBATIM, so
                            // a template that reads a gated publisher's
                            // `TargetFilter::LastCreated` would have that
                            // chain-context referent transplanted past whatever
                            // sits in between, where
                            // `state.last_created_token_ids`, a game-lifetime
                            // ledger, binds a token from an EARLIER resolution.
                            // Decline ONLY that shape: the predicate builds the
                            // clone and asks
                            // `lower::relink_gated_token_referent_consumers`
                            // itself whether it lands honestly. Every other
                            // binding is replicated as printed — CR 608.2c has
                            // the controller follow the instructions in the
                            // order WRITTEN, so silently dropping a printed
                            // replication is the worse error direction.
                            .filter(|i| !clone_would_transplant_gated_referent(&defs, *i));
                        if let Some(bound_index) = bound {
                            attach_repeat_process_keywords(&mut defs, bound_index, keywords);
                        }
                    }
                    ReplicateKind::PerpetualKeywordGrant => {
                        let bound = env.resolve(
                            &defs,
                            AntecedentSelector::LastWithRole(
                                AntecedentRole::PerpetualKeywordGrantHead,
                            ),
                            None,
                            OnMiss::Ignore,
                        );
                        if let Some(bound_index) = bound {
                            attach_perpetual_keyword_grants(&mut defs, bound_index, keywords);
                        }
                    }
                }
                env.observe(&defs, Some(clause_ir.id), NodeRole::HandlerProduct);
                true
            } else if let ClauseDisposition::ModifyPrior { modifier } = &clause_ir.disposition {
                // CR 608.2c: fold a field-level modification onto the prior emitted
                // def; emit no sibling. `modifier` selects which field/aspect.
                match modifier {
                    PriorModifier::AltCost(cost) => {
                        // CR 118.9 + CR 119.4: Xander's Pact / Nashi fold the
                        // rider onto a preceding `CastFromZone` (their whole
                        // grant is spell-only). Inside Information's preceding
                        // grant is a plain "you may play those cards" —
                        // `GrantCastingPermission { PlayFromExile }` — which
                        // also authorizes land plays, so when no `CastFromZone`
                        // is in scope, fall back to folding the cost onto that
                        // grant's `alt_ability_cost` instead (land plays stay
                        // unaffected — the field is spell-cast-only).
                        if !attach_alt_cost_to_prior_cast_from_zone(&mut defs, cost.clone()) {
                            attach_alt_ability_cost_to_previous_play_from_exile(
                                &mut defs,
                                cost.clone(),
                            );
                        }
                    }
                    PriorModifier::ManaRetention(expiry) => {
                        attach_mana_retention_to_prior_mana(&mut defs, *expiry);
                    }
                    PriorModifier::ManaSpendPermission(permission) => {
                        // CR 609.4b: the rider was admitted only because the
                        // clause it follows grants a cast without a concession
                        // (`prior_clause_grants_a_cast_without_mana_spend_permission`),
                        // so the stamp lands on that grant — the last def.
                        let stamped = attach_mana_spend_permission_to_prior_cast_grant(
                            &mut defs,
                            *permission,
                        );
                        debug_assert!(
                            stamped,
                            "CR 609.4b: a mana rider admitted for the prior cast grant found \
                             no grant to stamp on the last def: {:?}",
                            defs.last()
                        );
                    }
                    PriorModifier::EntersTappedAttacking => {
                        // CR 508.4 / CR 614.1: Conditional enters-tapped-attacking modifier.
                        // U6-C2: LastEmitted + an EffectShape guard. A wrong-shaped prior
                        // def is a MISS, and `OnMiss::Ignore` makes it a silent no-op —
                        // identical to the old inline `can_patch` check with no else arm.
                        let bound = env.resolve(
                            &defs,
                            AntecedentSelector::LastEmitted,
                            Some(BindGuard::EffectShape(EffectClass::PermanentCreator)),
                            OnMiss::Ignore,
                        );
                        if bound.is_some() {
                            {
                                // Identity: `patched` IS the popped def, mutated — a MOVE,
                                // not a creation. It must keep its NodeId.
                                let patched_id = env.arena.id_at(defs.len() - 1);
                                let mut patched = defs.pop().unwrap();
                                env.observe(&defs, None, NodeRole::Unknown);
                                match &mut *patched.effect {
                                    Effect::CopyTokenOf {
                                        enters_attacking,
                                        tapped,
                                        ..
                                    } => {
                                        *enters_attacking = true;
                                        *tapped = true;
                                    }
                                    Effect::Token {
                                        enters_attacking,
                                        tapped,
                                        ..
                                    } => {
                                        *enters_attacking = true;
                                        *tapped = true;
                                    }
                                    Effect::ChangeZone {
                                        enters_attacking,
                                        enter_tapped,
                                        ..
                                    } => {
                                        *enters_attacking = true;
                                        *enter_tapped = crate::types::zones::EtbTapState::Tapped;
                                    }
                                    Effect::Meld { entry, .. } => {
                                        *entry = crate::types::ability::PermanentEntryMode::TappedAndAttacking {
                                            destination: crate::types::ability::EntryAttackDestination::AnyDefender,
                                        };
                                    }
                                    _ => {}
                                }
                                let original = {
                                    let mut orig = patched.clone();
                                    match &mut *orig.effect {
                                        Effect::CopyTokenOf {
                                            enters_attacking,
                                            tapped,
                                            ..
                                        } => {
                                            *enters_attacking = false;
                                            *tapped = false;
                                        }
                                        Effect::Token {
                                            enters_attacking,
                                            tapped,
                                            ..
                                        } => {
                                            *enters_attacking = false;
                                            *tapped = false;
                                        }
                                        Effect::ChangeZone {
                                            enters_attacking,
                                            enter_tapped,
                                            ..
                                        } => {
                                            *enters_attacking = false;
                                            *enter_tapped =
                                                crate::types::zones::EtbTapState::Unspecified;
                                        }
                                        Effect::Meld { entry, .. } => {
                                            *entry =
                                                crate::types::ability::PermanentEntryMode::Normal;
                                        }
                                        _ => {}
                                    }
                                    orig
                                };
                                patched.condition = clause_ir.condition.clone();
                                patched.else_ability = Some(Box::new(original));
                                defs.push(patched);
                                if let Some(id) = patched_id {
                                    env.arena.reinstate(id);
                                }
                                env.observe(&defs, Some(clause_ir.id), NodeRole::HandlerProduct);
                            }
                        }
                    }
                }
                true
            } else if let ClauseDisposition::ReplaceMeaning { kind: replace_kind } =
                &clause_ir.disposition
            {
                // CR 608.2c / CR 614.1a: replace/override the meaning of the prior
                // emitted def(s); `kind` selects which (moved verbatim from the old
                // special-clause arms).
                match replace_kind {
                    ReplaceMeaningKind::DigAlt(alt_def) => {
                        // Identity: `new_def` genuinely IS new (it comes from the IR),
                        // so it correctly gets a fresh id — this is the one absorbing
                        // handler that does NOT `reinstate`. The popped def is nested
                        // under it as `else_ability`, so it names that parent.
                        let absorbed = defs
                            .len()
                            .checked_sub(1)
                            .and_then(|last| env.arena.id_at(last));
                        if let Some(last_def) = defs.pop() {
                            env.observe(&defs, None, NodeRole::Unknown);
                            let mut new_def = *alt_def.clone();
                            apply_where_x_ability_expression(
                                &mut new_def,
                                clause_ir.where_x_binding(),
                            );
                            new_def.else_ability = Some(Box::new(last_def));
                            defs.push(new_def);
                            env.observe(&defs, Some(clause_ir.id), NodeRole::HandlerProduct);
                            let parent = env
                                .arena
                                .id_at(defs.len() - 1)
                                .expect("the replacement def was just pushed");
                            if let Some(absorbed) = absorbed {
                                env.arena.absorb(absorbed, parent);
                            }
                        }
                        true
                    }
                    ReplaceMeaningKind::Instead {
                        def: instead_def,
                        antecedent: declared_antecedent,
                    } => {
                        // CR 614.1a + CR 608.2c: assemble a multi-clause base + an
                        // "instead" override so the runtime can produce both
                        // branches. Clause 1 becomes the root and is the Cow-swap
                        // target — when the override's `ConditionInstead` fires,
                        // `effects/mod.rs` swaps the root's effect with the
                        // override's at parent resolution, and the override branch
                        // returns terminally (see the `ConditionInstead` arm at
                        // ~line 2713 in `effects/mod.rs`). To make the tail clauses
                        // (2..N) conditional on the override NOT firing, we stash
                        // them in the override's `else_ability`: the runtime only
                        // walks `else_ability` when the swap did not happen. Net:
                        // condition true → only the override's effect runs (clause
                        // 1 swapped away, tail bypassed); condition false → clause
                        // 1 runs as printed, then the tail runs from
                        // `else_ability`. Single-clause bases collapse to the
                        // prior shape (empty tail → no `else_ability`).
                        // U6-C2: `Instead` is the ONLY handler that begins from
                        // FirstEmitted. Its one structural refinement is an optional
                        // payment: there, the override replaces the immediate
                        // `IfYouDo` continuation, not the payment instruction.
                        // Do not unify it with the `Last*` selectors. An override
                        // whose anaphor names an earlier clause ("create two of
                        // those tokens instead") begins from the clause the parser
                        // declared for it instead (`instead_antecedent_index`).
                        let bound = env.resolve(
                            &defs,
                            AntecedentSelector::FirstEmitted,
                            None,
                            OnMiss::Ignore,
                        );
                        if bound.is_some() {
                            // CR 614.15 + CR 608.2c: an override whose body restates the
                            // preceding damage ("deals double that damage instead") replaces
                            // THAT damage instruction, not the chain's first one — the
                            // instructions before it (Goblin Charbelcher's reveal) are
                            // performed regardless and supply the quantity it reads.
                            let mut instead = *instead_def.clone();
                            let base_index = instead_antecedent_index(
                                &env,
                                &defs,
                                instead_override_body_mut(&mut instead),
                                *declared_antecedent,
                            );
                            // Identity: the base is MOVED out of `defs` and back in —
                            // it keeps its NodeId (U6-C2 ruling). Capture before the take.
                            // The TAIL defs (after the base) are nested into it below, so
                            // capture their ids too and name the base as their parent —
                            // `settle` no longer infers one.
                            let root_id = env.arena.id_at(base_index);
                            let tail_ids = env.arena.ids_after(base_index);
                            let mut chain_defs = defs.split_off(base_index);
                            env.observe(&defs, None, NodeRole::Unknown);
                            let mut root = chain_defs.remove(0);
                            for next in chain_defs {
                                append_to_deepest_sub_ability(&mut root, Some(Box::new(next)));
                            }
                            if base_index > 0 {
                                rebind_damage_anaphor_to_antecedent(
                                    &mut instead_override_body_mut(&mut instead).effect,
                                    intrinsic_continuation_effect(&root),
                                );
                            }
                            if instead_replaces_optional_payment_continuation(&root) {
                                // CR 608.2c: after "you may pay ... If you do, X",
                                // a later "Y instead" modifies X, not the preceding
                                // payment instruction. Keep the payment as the root
                                // and attach the override to its paid continuation.
                                let continuation = root
                                    .sub_ability
                                    .as_deref_mut()
                                    .expect("the optional-payment continuation was checked");
                                bind_instead_body_to_antecedent(
                                    instead_override_body_mut(&mut instead),
                                    continuation,
                                );
                                if has_explicit_player_target(continuation.effect.as_ref()) {
                                    rewrite_player_anaphor_targets_in_definition(&mut instead);
                                }
                                instead.else_ability = continuation.sub_ability.take();
                                continuation.sub_ability = Some(Box::new(instead));
                            } else {
                                // CR 111.1 + CR 707.10: Resolve "create N of those
                                // tokens" anaphor against the root (the antecedent
                                // for a multi-clause base is the first printed clause).
                                bind_instead_body_to_antecedent(
                                    instead_override_body_mut(&mut instead),
                                    &root,
                                );
                                if has_explicit_player_target(root.effect.as_ref()) {
                                    rewrite_player_anaphor_targets_in_definition(&mut instead);
                                }
                                instead.else_ability = root.sub_ability.take();
                                root.sub_ability = Some(Box::new(instead));
                            }
                            defs.push(root);
                            if let Some(id) = root_id {
                                env.arena.reinstate(id);
                                // Each tail def was appended into the root's sub-spine
                                // by `append_to_deepest_sub_ability`.
                                for tail in tail_ids {
                                    env.arena.absorb(tail, id);
                                }
                            }
                            env.observe(&defs, Some(clause_ir.id), NodeRole::HandlerProduct);
                        }
                        true
                    }
                    ReplaceMeaningKind::KeywordOverride => {
                        // Build the def for this clause and attach to previous as sub_ability
                        let mut def = AbilityDefinition::new(kind, clause_ir.parsed.effect.clone());
                        carry_linked_exile_return(&mut def, clause_ir);
                        let effective_cond = clause_ir
                            .condition
                            .as_ref()
                            .or(clause_ir.parsed.condition.as_ref());
                        if let Some(cond) = effective_cond {
                            def = def.condition(cond.clone());
                        }
                        if let Some(prev) = defs.last_mut() {
                            prev.sub_ability = Some(Box::new(def));
                        }
                        true
                    }
                }
            } else if let ClauseDisposition::FoldSearchIntoElse { intrinsic } =
                &clause_ir.disposition
            {
                // CR 608.2c + CR 601.2b: later text ("if this spell was kicked, instead
                // search …") modifies the meaning of the earlier search, gated on an
                // additional cost announced at cast. Build this clause's def and fold
                // else_ability from the trailing clause. The trailing ChangeZone was
                // produced by the previous SearchLibrary's intrinsic continuation
                // (SearchDestination).
                let mut def = AbilityDefinition::new(kind, clause_ir.parsed.effect.clone());
                carry_linked_exile_return(&mut def, clause_ir);
                let effective_cond = clause_ir
                    .condition
                    .as_ref()
                    .or(clause_ir.parsed.condition.as_ref());
                if let Some(cond) = effective_cond {
                    def = def.condition(cond.clone());
                }
                // U6-C2: bind the PRIOR search's continuation-pushed destination node by
                // PROVENANCE instead of sniffing the tail's effect shape. This is the
                // binding the whole `origin: Option<ClauseId>` redesign existed for: the
                // node belongs to no clause, so only role+provenance can name it. The
                // positional `defs.len() >= 2` guard disappears — the binding either
                // resolves or it does not.
                let bound = env.resolve(
                    &defs,
                    AntecedentSelector::ContinuationProduct(ContinuationRole::SearchDestination),
                    None,
                    OnMiss::Ignore,
                );
                let absorbed = if let Some(bound_index) = bound {
                    // `bound_index` is wherever the destination node sits — the selector
                    // is `last_cached(&search_destination_nodes)`, which is under no
                    // obligation to return the tail. So this is a MID-VECTOR removal and
                    // is announced as one: `observe`/`sync_len` can only mirror a TAIL
                    // shrink, and would otherwise detach the LAST node while `defs`
                    // dropped THIS one, renaming every node from here on.
                    //
                    // Measured: on the full ~35k-face pool this fold fires twice, and
                    // both are currently tail removals — so the tail-pop mirror happened
                    // to agree, and the divergence is latent rather than live. It is
                    // fixed structurally anyway: correctness here must not rest on a
                    // coincidence about today's card pool.
                    let id = env.arena.remove_at(bound_index);
                    def.else_ability = Some(Box::new(defs.remove(bound_index)));
                    env.observe(&defs, None, NodeRole::Unknown);
                    Some(id)
                } else {
                    None
                };
                defs.push(def);
                env.observe(&defs, Some(clause_ir.id), NodeRole::HandlerProduct);
                if let Some(absorbed) = absorbed {
                    // Name the parent EXPLICITLY. `settle` would infer it as
                    // `order.last()`, but the intrinsic continuation below pushes the
                    // NEW search-destination node AFTER this def — so the inference
                    // names the continuation's node as parent of a def that is in fact
                    // nested in THIS def's `else_ability`.
                    let parent = env
                        .arena
                        .id_at(defs.len() - 1)
                        .expect("the def carrying the folded `else_ability` was just pushed");
                    env.arena.absorb(absorbed, parent);
                }
                // Apply intrinsic continuation for THIS SearchLibrary (e.g., reveal flag, ChangeZone).
                if let Some(continuation) = intrinsic {
                    // Uniform gate thread; inert — intrinsic continuations are
                    // never DigFromAmong.
                    apply_clause_continuation(
                        &mut defs,
                        continuation.clone(),
                        clause_ir.condition.as_ref(),
                        kind,
                        &env,
                    );
                    env.observe(&defs, None, NodeRole::ContinuationProduct);
                }
                true
            } else if let ClauseDisposition::DrawnThisTurnFollowup { life_payment } =
                &clause_ir.disposition
            {
                // Set the life payment on the prior drawn-this-turn choice; emits no def.
                // U6-C2: LastEmitted + EffectShape guard. A wrong-shaped prior def is a
                // MISS and `OnMiss::Ignore` keeps it a SILENT no-op — the old code did
                // the same via a nested `if let` with no else arm.
                let bound = env.resolve(
                    &defs,
                    AntecedentSelector::LastEmitted,
                    Some(BindGuard::EffectShape(EffectClass::DrawnThisTurnChoice)),
                    OnMiss::Ignore,
                );
                if let Some(bound_index) = bound {
                    if let Effect::ChooseDrawnThisTurnPayOrTopdeck {
                        life_payment: current,
                        ..
                    } = &mut *defs[bound_index].effect
                    {
                        *current = life_payment.clone();
                    }
                }
                true
            } else {
                false
            }
        };

        // CR 608.2c: A special/absorbed clause emits no sibling def, but it
        // still occupies a slot in the chunk sequence and carries its own
        // trailing `boundary` (`ClauseIr.boundary` is populated from
        // `ClauseChunk.boundary_after`). Advance `prev_boundary` so a following
        // normal clause stamps its `sub_link` from the boundary AFTER this
        // clause, not the stale boundary that preceded it.
        if handled_as_special {
            debug_assert!(
                clause_ir.placement == ClausePlacement::Sibling,
                "only emitted clauses may be nested into delayed payloads"
            );
            prev_boundary = clause_ir.boundary;
            // Classify anything this handler detached; the mirror is asserted at the
            // next loop-top, or at the Phase-1/Phase-2 boundary for the last clause.
            env.arena.settle();
            continue;
        }

        // CR 614.1a + CR 608.2g: An exact "if a spell cast this way would be
        // put into a graveyard" rider scopes each cast in the immediately prior
        // free-cast window. Absorb it before the legacy singular-spell route;
        // this avoids converting a multi-cast destination into a sequential
        // one-shot `ParentTarget` rider.
        if let Some(dest) = parse_spells_cast_this_way_graveyard_replacement_rider(
            &clause_ir
                .source
                .fragment()
                .unwrap_or_default()
                .to_lowercase(),
        ) {
            if attach_graveyard_redirect_rider_to_prior_graveyard_cast_grant(&mut defs, &dest) {
                prev_boundary = clause_ir.boundary;
                continue;
            }
            if attach_graveyard_redirect_rider_to_prior_free_cast_from_zones(
                &mut defs,
                dest.clone(),
            ) {
                prev_boundary = clause_ir.boundary;
                continue;
            }
            // Diluvian Primordial's paired target fanout remains a
            // `CastFromZone` until its resolver opens the free-cast window.
            // Preserve the canonical ParentTarget representation here; the
            // direct resolver translates it to the same window metadata.
            if attach_graveyard_redirect_rider_to_prior_cast_from_zone(&mut defs, dest) {
                prev_boundary = clause_ir.boundary;
                continue;
            }
        }

        // CR 614.1a + CR 608.2n: Bind "if that spell would be put into a
        // graveyard ... instead" to the preceding cast instruction. A timed
        // play grant carries the destination until elected. The CastFromZone
        // fallback keeps the ParentTarget form and intercepts library-bottom
        // redirects before generic assembly can mistake them for cleanup.
        if let Some(dest) = parse_spell_graveyard_replacement_rider(
            &clause_ir
                .source
                .fragment()
                .unwrap_or_default()
                .to_lowercase(),
        ) {
            if attach_graveyard_redirect_rider_to_previous_play_from_exile(&mut defs, dest.clone())
            {
                prev_boundary = clause_ir.boundary;
                continue;
            }
            if attach_graveyard_redirect_rider_to_prior_cast_from_zone(&mut defs, dest) {
                prev_boundary = clause_ir.boundary;
                continue;
            }
        }

        // CR 601.2f + CR 608.2c + CR 614.1c: "Each spell cast this way costs {1}
        // more to cast." (Lightstall Inquisitor), "Spells you cast this way cost
        // {2} less to cast." (Urianger Augurelt), and "Each land played this way
        // enters tapped." are rider sentences scoped by "this way" to the
        // immediately-preceding grant. Fold each into that grant
        // (`cast_cost_modifier` / `land_enter_tapped`) instead of emitting a
        // standalone cost-modify static or board-wide ETB-tapped replacement.
        //
        // The cost rider has two hosts. A prior `Effect::CastFromZone` is tried
        // first: it is the instruction that states the rider, and its resolver
        // decides which of the permissions it builds may carry it (CR 305.1 —
        // never the land-play companion). A prior `PlayFromExile` grant is the
        // fallback for the class whose permission is built by the parser.
        //
        // When NEITHER host can carry it — no grant precedes the rider, or the
        // one that does is on a `CastFromZone` driver with no cost-modifier slot
        // — the rider must not lower as a clause of its own. Its own grammar
        // ("[each/a] spell cast this way costs …") reads to the generic head
        // dispatch as a cast instruction, so the fall-through produced a bare
        // `Effect::CastFromZone` over every card, and at the line-classification
        // layer a board-wide `StaticMode::ModifyCost` that prices EVERY spell
        // its controller casts — both counted as supported by `cargo coverage`.
        // Refuse instead: one honest gap, priced at nothing, counted as red.
        let mut unabsorbed_rider_gap = None;
        if let Some(modifier) = cast_cost_modifier_rider(clause_ir) {
            if attach_cast_cost_modifier_to_prior_cast_from_zone(&mut defs, modifier.clone()) {
                prev_boundary = clause_ir.boundary;
                continue;
            }
            if attach_cast_cost_modifier_to_previous_play_from_exile(&mut defs, modifier.clone()) {
                prev_boundary = clause_ir.boundary;
                continue;
            }
            unabsorbed_rider_gap = Some(cast_cost_modifier_without_host_gap(&modifier));
        }
        if is_land_enters_tapped_rider(clause_ir)
            && attach_land_enters_tapped_to_previous_play_from_exile(&mut defs)
        {
            prev_boundary = clause_ir.boundary;
            continue;
        }

        // Non-absorbed, non-special followup continuation — apply it to the
        // previous defs before building this clause's def (`Emit.followup`).
        if let Some(continuation) = clause_ir.disposition.followup() {
            // Uniform gate thread; inert — DigFromAmong always absorbs, so
            // `Emit.followup` never carries it.
            apply_clause_continuation(
                &mut defs,
                continuation.clone(),
                clause_ir.condition.as_ref(),
                kind,
                &env,
            );
            env.observe_continuation(&mut defs, clause_ir.where_x_binding());
        }

        // ── Build AbilityDefinition from ClauseIr ──
        // The refused rider above substitutes its gap for this clause's lowered
        // effect, so it travels the ordinary def-construction path (boundary
        // link, condition, provenance) rather than a bespoke emit.
        let clause_effect = unabsorbed_rider_gap.unwrap_or_else(|| clause_ir.parsed.effect.clone());
        let is_target_only = matches!(clause_effect, Effect::TargetOnly { .. });
        let mut def = AbilityDefinition::new(kind, clause_effect);
        def.declares_chosen_group = clause_ir.declared_group();
        def.reads_chosen_group = clause_ir.reads_chosen_clause.map(|id| ChosenGroupId(id.0));
        def.target_reads = clause_ir.target_reads;
        use crate::types::ability::{InstructionResultDeclaration, InstructionResultRead};
        def.declares_return_result = ir.clauses.iter().find_map(|reader| {
            let (id, spec) = reader.reads_return_result.as_ref()?;
            (*id == clause_ir.id).then(|| {
                let id = ReturnResultId(id.0);
                match spec {
                    InstructionResultRead::Amount => InstructionResultDeclaration::Amount(id),
                    InstructionResultRead::ZoneChanges(_) => {
                        InstructionResultDeclaration::ZoneChanges(id)
                    }
                    InstructionResultRead::Choice { .. } => {
                        InstructionResultDeclaration::Choice { id }
                    }
                }
            })
        });
        def.reads_return_result = clause_ir
            .reads_return_result
            .as_ref()
            .filter(|(_, spec)| !matches!(spec, InstructionResultRead::Amount))
            .map(|(id, spec)| (ReturnResultId(id.0), spec.clone()));
        // CR 702.26a: Preserve clause provenance on parent-target tap riders so
        // host-bound phase-in rewrites can match the exact printed phrase without
        // falling back to whole-trigger text.
        if matches!(
            def.effect.as_ref(),
            Effect::SetTapState {
                state: TapStateChange::Tap,
                target: TargetFilter::ParentTarget,
                ..
            }
        ) {
            def.description = Some(clause_ir.source.fragment().unwrap_or_default().to_string());
        }
        // CR 608.2c: This clause's link to its parent = the boundary that
        // SEPARATED the previous clause from this one, translated by the single
        // boundary→link authority (`oracle_ir::ast::sub_link_after_boundary`),
        // which the referent walk in `oracle_effect::mod` also consults.
        def.sub_link = clause_ir.incoming_link(prev_boundary);
        def.sibling_condition = clause_ir.sibling_condition;
        // CR 608.2c: a chunk the chunk loop stamped as a further target slot
        // keeps that identity; a clause parse's own list marker (a splitter
        // product on the clause head) is never `ListSlot`, so this only adds.
        if clause_ir.instruction_join == InstructionJoin::ListSlot {
            def.instruction_join = InstructionJoin::ListSlot;
        }
        // CR 608.2c + CR 614.1a: carry the clause seam's deferred guard verdict onto the
        // def, so `parser::oracle::resolve_unlowered_guards` can settle it on the
        // assembled tree — the only place the body's final parent is visible.
        def.unlowered_guard = clause_ir.parsed.unlowered_guard.clone();
        carry_linked_exile_return(&mut def, clause_ir);
        // CR 611.2e: carry the onset the clause parser stamped from the verb form, so the
        // resolution's entry-observation boundary knows whether this instruction applies
        // with an entry of the same resolution.
        def.entry_onset = clause_ir.parsed.entry_onset;
        // CR 608.2c: A mass zone move immediately followed by "deals that much
        // damage to each ..." reads ONE scalar result from the completed move,
        // not a different per-recipient event-context amount. Bind only this
        // explicit continuation relationship; event-fed and per-player-scoped
        // `EventContextAmount` consumers retain their ordinary meaning.
        // CR 608.2c + CR 101.4: bind a "that much … to them" pair back to the
        // number the earlier player selection was made by (Itazura).
        bind_chosen_number_anaphor(&mut def, &env);
        // CR 608.2c: "choose a number …. Flip that many coins" (Yusri).
        bind_lone_chosen_number(&mut def, &env);
        // CR 608.2c: "that player discards that many cards" (Dreamstealer).
        bind_opening_discard_to_event(&mut def, &defs);
        if let Some(prev) = defs.last() {
            if def.sub_link == SubAbilityLink::ContinuationStep
                && prev.sub_ability.is_none()
                && matches!(&*prev.effect, Effect::ChangeZoneAll { .. })
                && matches!(&*def.effect, Effect::DamageEachPlayer { .. })
                && damage_amount_reads_event_context(&def.effect)
            {
                if let Effect::DamageEachPlayer { amount, .. } = def.effect.as_mut() {
                    amount.rebind_event_context_amount(&QuantityRef::PreviousEffectAmount {
                        channel: DamageChannel::Total,
                        aggregate: AggregateFunction::Sum,
                    });
                }
            }
        }
        // CR 615.5: A "(When|Whenever|If) damage [from a <type> source] is
        // prevented this way, …" rider is printed as its own sentence but is not
        // an independent instruction — its "this way" back-reference binds to the
        // prevention in the chain. Detect it (only when the chain root is that
        // prevention — `any` covers Comeuppance's TWO riders, whose second rider's
        // immediate predecessor is the first rider, not the PreventDamage) so the
        // clause is folded into the prevention rather than dropped as a sibling.
        //
        // CR 615.5: AWE STRIKE — "You gain life equal to the damage prevented
        // this way." is a BARE rider (no when/whenever/if prelude; the "this
        // way" binds to the preceding prevention sentence). It folds into the
        // shield ONLY when the chain root's prevention is spent by one damage
        // event (CR 615.8): Awe Strike, Reverse Damage, Bone Mask.
        //
        // CR 615.5: INKSHIELD / BRACE FOR IMPACT / TEMPER / TEST OF FAITH — "For
        // each 1 damage prevented this way, <effect>" is a DISTRIBUTIVE rider
        // printed as its own sentence. Its `repeat_for` already reads
        // `EventContextAmount` (the for-each grammar lowered a clause-level
        // distributive quantifier), so it folds unconditionally —
        // no source-type gate — via `is_distributive_prevented_this_way_rider`
        // (#8777).
        let has_prevention = defs
            .iter()
            .any(|d| matches!(&*d.effect, Effect::PreventDamage { .. }));
        let explicit_prevention_gate = if has_prevention {
            let fragment = clause_ir.source.fragment().unwrap_or_default();
            crate::parser::oracle_replacement::prevented_this_way_rider_source_gate(fragment)
        } else {
            None
        };
        let is_prevented_this_way_rider = has_prevention
            && (explicit_prevention_gate.is_some()
                || if is_one_opportunity_prevent_chain(&defs) {
                    crate::parser::oracle_nom::prevention::is_bare_prevented_this_way_rider(
                        clause_ir.source.fragment().unwrap_or_default(),
                    )
                } else {
                    is_distributive_prevented_this_way_rider(clause_ir)
                });
        // The Sentence boundary would mark the rider `SequentialSibling`, which the
        // prevention resolver never installs as the shield's `runtime_execute` (the
        // payoff silently does nothing — New Way Forward, Phyrexian Vindicator,
        // Outfitted Jouster). Force `ContinuationStep` so it rides the shield.
        if is_prevented_this_way_rider {
            def.sub_link = SubAbilityLink::ContinuationStep;
        }
        def.target_choice_timing = target_choice_timing_for_clause(clause_ir);
        // CR 115.1 + CR 701.9b: copy the per-clause selection mode captured by
        // `parse_target_with_ctx` during chunk parse. `Random` flips the engine
        // off the controller-choice path at target-selection time.
        def.target_selection_mode = clause_ir.target_selection_mode;
        // CR 601.2c + CR 603.3d: copy the per-clause target chooser captured by
        // `parse_target_with_ctx` during chunk parse, so a targeted "of their
        // choice" routes target selection to the scoped (upkeep) player.
        def.target_chooser = clause_ir.target_chooser.clone();
        // CR 701.3a + CR 303.4f: ChangeZone→Battlefield with an Attach sub
        // (Gift of Immortality delayed reattach) must nest Attach on the
        // ChangeZone with `forward_result` BEFORE delayed wrapping. Sibling-
        // pushing then wrapping each unit would yield CDT{ChangeZone} +
        // CDT{Attach} instead of CDT{ChangeZone[+Attach]}. TargetOnly already
        // nests before wrap; mirror that for this attach-on-return shape.
        let mut clause_sub = if is_target_only {
            def.sub_ability = timed_clause_sub_chain(clause_ir);
            // CR 701.3a + CR 303.4f: TargetOnly → ChangeZone[+Attach] (Necrotic
            // Plague) must stamp `forward_result` on the nested return so the
            // chosen host propagates into Attach (see
            // `change_zone_forwards_chosen_attach_host`).
            if let Some(sub) = def.sub_ability.as_mut() {
                stamp_forward_result_on_battlefield_attach_return(sub);
            }
            None
        } else if matches!(
            &*def.effect,
            Effect::ChangeZone {
                destination: Zone::Battlefield,
                ..
            }
        ) && matches!(
            clause_ir.parsed.sub_ability.as_deref().map(|s| &*s.effect),
            Some(Effect::Attach { .. })
        ) {
            // CR 303.4f + CR 608.2c: forward the moved Aura into Attach so
            // `resolve_forward_result_search_attach_host` stamps `attach_to`
            // and skips the CR 303.4f host-choice consult.
            def.forward_result = true;
            def.sub_ability = timed_clause_sub_chain(clause_ir);
            None
        } else {
            timed_clause_sub_chain(clause_ir)
        };

        // CR 118.9 + CR 608.2g: A *standing-duration* `CastFromZone` lingering
        // grant (no DuringResolution driver, no alternative cost, no
        // eligibility constraint, and an explicit duration — Discover/Nashi/
        // Urza-class "until end of turn, you may play that card without
        // paying its mana cost") is unconditional, like
        // `GrantCastingPermission`: the "may" describes the later cast
        // decision, not the grant itself. Gating the grant behind an
        // immediate accept/decline drops the permission entirely when
        // declined (issue #720 follow-up: Urza, Lord High Artificer).
        // `constraint`/`alt_ability_cost` are EXCLUDED from this carve-out:
        // Beseech the Mirror's "...if that spell's mana value is 4 or less"
        // (constraint) and Infamous Cruelclaw's "...by discarding a card
        // rather than paying its mana cost" (alt_ability_cost) both need the
        // immediate accept/decline because declining branches into a
        // fallback action (hand fallback) or an alternative payment the
        // engine must resolve right now, not later. A missing `duration` is
        // ALSO excluded: Memory Plunder's "you may cast target instant or
        // sorcery card... without paying its mana cost" carries no standing
        // duration at all, so its "may" is the immediate resolution-time
        // decision the existing `OptionalEffectChoice` prompt correctly
        // drives (issue #2884) — only an explicit duration marks the grant
        // as deferred to a later priority window.
        let is_lingering_cast_from_zone = matches!(
            &clause_ir.parsed.effect,
            Effect::CastFromZone {
                driver,
                constraint: None,
                alt_ability_cost: None,
                duration: Some(_),
                ..
            } if driver.is_lingering()
        );
        // CR 608.2g + CR 608.2c: the resolution-scoped BATCH window
        // (`CastFromZoneDriver::ResolutionWindow` — "you may cast any number
        // of spells … from among them without paying their mana costs")
        // becomes a `CastOfferKind::FreeCastWindow` at resolution
        // (`cast_from_zone::resolve`). That offer's own accept/decline —
        // including declining every cast — IS the printed "may", so wrapping
        // it in a generic `OptionalEffectChoice` prompts the controller twice
        // for one choice. This mirrors the chunk-level reconciliation in
        // `oracle_effect/mod.rs`; it is repeated here because a subject-phrase
        // "may" ("… then THEY MAY cast a spell from among those cards" —
        // Itazura, Lingering Wick) reaches `def.optional` through
        // `clause_ir.parsed.optional` below, not through the chunk-level flag.
        // Unlike `is_lingering_cast_from_zone` this needs no `duration`/
        // `constraint`/`alt_ability_cost` guard: a `ResolutionWindow` driver is
        // only assigned to the durationless free-cast batch grammar, and its
        // frozen CR 608.2h per-spell ceiling is carried by the window's own
        // bounds rather than by an immediate accept/decline branch.
        let is_resolution_window_cast_from_zone = matches!(
            &clause_ir.parsed.effect,
            Effect::CastFromZone {
                driver: CastFromZoneDriver::ResolutionWindow { .. },
                ..
            }
        );
        // CR 107.1b/c + CR 117.1d: Join Forces' "each player may pay any
        // amount of mana" is NOT an OptionalEffectChoice — the "may" only
        // means each player may pay zero. PayAmountChoice (min=0) handles
        // that; flagging the PayCost as optional would let a decline skip the
        // mill/draw body.
        let is_join_forces_pay_any_amount_mana_cost = clause_ir.player_scope
            == Some(PlayerFilter::All)
            && clause_ir.starting_with == Some(ControllerRef::You.into())
            && matches!(
                &clause_ir.parsed.effect,
                Effect::PayCost {
                    cost: AbilityCost::Mana { cost },
                    scale: None,
                    ..
                } if cost.has_x()
            );
        // CR 116.2c: no longer the PRIMARY path for the mana-cost shape — that
        // clause is now absorbed into `Effect::GenericEffect.end_cost` by the
        // `EndEffectCost` continuation and never reaches here. Kept as
        // defense-in-depth for the non-mana shape the narrow extractor rejects.
        let is_pay_to_end_effect_termination =
            crate::parser::clause_shell::is_you_may_pay_to_end_effect_phrase(
                &clause_ir
                    .source
                    .fragment()
                    .unwrap_or_default()
                    .to_ascii_lowercase(),
            );
        if clause_ir.is_optional
            && !matches!(
                &clause_ir.parsed.effect,
                Effect::GrantCastingPermission { .. }
            )
            && !is_lingering_cast_from_zone
            && !is_resolution_window_cast_from_zone
            && !is_join_forces_pay_any_amount_mana_cost
            && !is_pay_to_end_effect_termination
        {
            // CR 118.12: An optional from-among removal uses this flag on
            // the removal itself. Its distribution prompt also owns decline.
            def.optional = true;
            def.optional_for = clause_ir.opponent_may_scope;
            // CR 118.12 + CR 115.10a: the shell's subject is the responder, so
            // bind an offered payment's possessive to them here, where that is
            // known, rather than leaving the runtime to infer it from a target
            // slot the triggering event can also populate.
            super::super::clause_shell::bind_offered_payment_possessive(&mut def);
        }
        // CR 608.2c + CR 608.2d: Propagate a clause-local "may" modal, and the player
        // it NAMES.
        //
        // CR 608.2c ("read the whole text and apply the rules of English") binds the
        // clause's anaphor — "that player", "its controller", "they" — to someone the
        // clause names; CR 608.2d then has the player so named announce the choice
        // while the effect is applied (608.2d says "the player announces these
        // choices" — it is 608.2c that supplies WHICH player). CR 109.5 makes "you"
        // the controller, so the two differ exactly when the clause names someone
        // else. CR 608.2e covers the multi-step, multi-player chains this produces.
        //
        // (The previous `CR 117.3a` citation on this block was WRONG — 117.3a is the
        // active-player-priority rule, not a rule about optional effects.)
        //
        // PROVENANCE — read this before changing the guard. `clause_ir.parsed.optional`
        // is a UNION of two writers: the subject grammar
        // (`lower_subject_predicate_ast`) and the clause shell's `"you may "` /
        // opponent-may peel (`clause_shell::peel_clause` -> `apply_optional`). It does
        // NOT by itself mean "the subject named an actor". What separates them here is
        // the CONJUNCTION with an admitted player anaphor in the effect's own player
        // slot.
        //
        // The slot is NOT an announcer slot in general — `Dig { player }` holds the
        // LIBRARY'S OWNER (Psychic Surgery), `Token { owner }` the token's creator,
        // `GainLife { player }` the life-gainer, `Mana { recipient }` the pool's owner,
        // `SearchLibrary { target_player }` the searcher. The conjunction works because
        // a controller-held "you may" leaves `Controller` in that slot (refused), and
        // the only English constructions that put a DIFFERENT player there under a
        // controller-held may are the causative "you may have ..." and the perception
        // "you may look at ...", both head-blocked by
        // `clause_shell::is_specialized_you_may_phrase`. That dependency is load-bearing
        // and is pinned by the test
        // `you_may_have_and_you_may_look_stay_head_blocked_so_the_announcer_stamp_cannot_leak`.
        // Decisive evidence, stated at the level where it actually holds. "That
        // attacking player may discard a card" (Curse of Chaos) and "you may have that
        // player discard a card" (Slavering Nulls) lower to BYTE-IDENTICAL EFFECT NODES
        // — `{"count":{"type":"Fixed","value":1},"target":{"type":"TriggeringPlayer"},
        // "type":"Discard"}` — under `optional: true`, and need OPPOSITE announcers. So
        // no predicate over the effect node plus `optional` can tell them apart, and
        // that pair is the whole input an `optional_prompt_player` arm would get.
        //
        // Their enclosing definitions are NOT byte-identical (Curse of Chaos carries the
        // "if the player does, they draw a card" rider as a `sub_ability`), and no two
        // definitions in the 36,047-card corpus are byte-identical modulo
        // `optional_player` with opposite announcers. That is not a hole in the argument:
        // a rider's presence is not a provenance signal any sane predicate could key on —
        // it says what happens NEXT, not who announced. Only the clause's own grammar,
        // which exists solely here, records who was named.
        if clause_ir.parsed.optional
            && !matches!(
                &clause_ir.parsed.effect,
                Effect::GrantCastingPermission { .. }
            )
            && !is_lingering_cast_from_zone
            && !is_resolution_window_cast_from_zone
            && !is_join_forces_pay_any_amount_mana_cost
            && !is_pay_to_end_effect_termination
        {
            def.optional = true;
            // CR 608.2d: an any-opponent permission (`optional_for`) already names its
            // own announcing seats in APNAP order and suppresses this gate entirely
            // (`effects::upfront_optional_gate`), so never stamp a second authority.
            //
            // `optional_for` is populated by the CHUNK channel (`def.optional_for =
            // clause_ir.opponent_may_scope`, the block just above at `:2682`).
            // `peel_clause`'s own opponent-may peel DROPS its scope, so that path
            // arrives here with `optional_for: None` — it is covered instead by the
            // admitted set, which refuses `OriginalController` (the slot that path
            // leaves the DRAWER in: "defending player may have you draw a card" —
            // Shakedown Heavy; the targeted causative declares its decider through
            // its `TargetOnly` head instead).
            //
            // The `optional_player.is_none()` conjunct is the PRECEDENCE guard:
            // never overwrite an announcer another producer already recorded.
            // Vacuous today — the only writers of this field are this block, the
            // `SearchOutsideGame` fold below, the delayed wrap, and
            // `oracle_trigger::optional_player_from_effect_body`, which runs
            // AFTER assembly and is itself `is_none()`-guarded — so `def`
            // provably arrives here unstamped. Stated explicitly because the
            // helper no longer refuses a stamped node (it now READS the stamp),
            // so precedence belongs at the writer, not at the classifier.
            // CR 115.1 + CR 608.2d: a `"target opponent may draw …"` clause names
            // the ANNOUNCED target opponent as the actor — the targeted opponent
            // announces the may. Provenance is the clause's own printed grammar,
            // never the lowered shape: "you may have target opponent draw a card"
            // (the CONTROLLER decides) lowers to a byte-identical
            // `Draw{Typed{Opponent}}, optional:true` node, which is why
            // `subject_anchored_optional_actor` refuses that slot by design and the
            // clause provenance picks the actor here instead.
            //
            // The stamped ref is the clause's own DECLARED-player reference: the
            // group this node declares, whose announced player target
            // `declared_group_player_slot` reads back. `TargetFilter::DeclaredPlayer`
            // is a context ref, so it claims no target slot of its own and
            // fail-closes to nobody when that player is illegal (CR 608.2b). The
            // Draw keeps its announced `Typed{controller: Opponent}` player target,
            // so the seat that announces the may and the seat that draws are the
            // same announced opponent WITHOUT rebinding the chain's controller —
            // `player_scope` would rebind it, and every later "you" in the chain
            // would then be read from the opponent's seat.
            let fragment_lower = clause_ir
                .source
                .fragment()
                .unwrap_or_default()
                .to_lowercase();
            if super::subject::classify_targeted_opponent_may(&fragment_lower).is_some() {
                // The clause always carries an explicit player target: the
                // announced-actor Draw's `Typed { controller: Opponent }`, or, in
                // the causative form ("target opponent may have you …"), the
                // `TargetOnly` root that declares the subject's group through
                // `declared_player_group`. Either way `def.declares_chosen_group`
                // is the group. `TargetFilter::Opponent` is the fail-soft
                // spelling if that stamp is ever absent (its resolver also prefers
                // the announced player).
                def.optional_player = Some(match def.declares_chosen_group {
                    Some(group) => TargetFilter::DeclaredPlayer { group },
                    None => TargetFilter::Opponent,
                });
            } else if def.optional_for.is_none() && def.optional_player.is_none() {
                // Prefer the effect-slot inference: it reads the post-lowering
                // target vocabulary (including declarations such as
                // `DeclaredPlayer` that are not yet visible on the subject
                // channel). Fall back to the clause's own subject anaphor for
                // player-less effects ("its owner may put it on top of their
                // library") whose effect slot names no actor.
                def.optional_player =
                    subject_anchored_optional_actor(&def, ActorBindingWindow::ThisResolution)
                        .or_else(|| clause_ir.optional_player_actor.clone());
            }
        }
        fold_may_into_outside_game_choice(&mut def);
        if let Effect::Token {
            attack_requirement: Some(requirement),
            ..
        } = def.effect.as_ref()
        {
            // CR 701.7a: one creation instruction with a batch per player.
            if clause_ir.repeat_for.as_ref() != Some(&requirement.player_count())
                || clause_ir.parsed.sub_ability.is_some()
            {
                *def.effect = Effect::unimplemented(
                    "token_attack_iteration",
                    clause_ir.source.fragment().unwrap_or_default(),
                );
            }
        } else if let Some(ref qty) = clause_ir.repeat_for {
            let has_delayed_copy_cleanup =
                matches!(def.effect.as_ref(), Effect::CopyTokenOf { .. })
                    && matches!(ir.clauses.as_slice(), [_, cleanup]
                    if cleanup.prefix_delayed_condition.is_some()
                        && cleanup.source.fragment().is_some_and(|fragment| {
                            let lower = fragment.to_lowercase();
                            super::imperative::countless_plural_sacrifice_referent(
                                super::lower::strip_temporal_prefix(&lower).0,
                            ).is_ok()
                        }));
            if is_won_flip_count(qty)
                && defs
                    .last()
                    .is_some_and(|run| matches!(*run.effect, Effect::FlipCoins { .. }))
                && (clause_ir.parsed.sub_ability.is_some()
                    || !matches!(*def.effect, Effect::Draw { .. } | Effect::DealDamage { .. }))
            {
                // CR 705.2: "for each flip you win, <create a token>" (Flock of Rabid
                // Sheep) stays the flip run's per-win branch:
                // `consolidate_die_and_coin_defs` attaches it, and the run pays all
                // wins of a token or counter reward together. A repeat here would
                // apply it twice.
            } else if matches!(*def.effect, Effect::TargetOnly { .. }) {
                if let Some(sub) = def.sub_ability.as_mut() {
                    sub.repeat_for = Some(qty.clone());
                    sub.repeat_timing = clause_ir.repeat_timing;
                } else {
                    def.repeat_for = Some(qty.clone());
                    def.repeat_timing = clause_ir.repeat_timing;
                }
            } else if clause_ir.parsed.sub_ability.is_none()
                && try_fold_roll_result_repeat_into_count(def.effect.as_mut(), qty)
            {
                // CR 706.4 + CR 705.2 + CR 701.7a + CR 122.6: one batched creation,
                // placement, draw or damage for every matching result (Clown Car,
                // Attempted Murder, Yusri). Not limited to single-clause abilities: a
                // result iteration binds no per-iteration referent, and the folded
                // batch still publishes every created token to
                // `last_created_token_ids`.
            } else if (ir.clauses.len() == 1 || has_delayed_copy_cleanup)
                && clause_ir.parsed.sub_ability.is_none()
                && try_fold_token_repeat_into_count(def.effect.as_mut(), qty)
            {
                // CR 111.1 + CR 616.1: bare "for each X, create a token" folded
                // into one batched CreateToken event — no loop. Conservatively
                // restricted to a single-clause ability or a copy batch whose
                // only sibling is its delayed plural sacrifice. Other siblings may
                // reference the created tokens (a tracked set or "those tokens"
                // anaphor — e.g. Ezuri's Predation's fight pairing depends on the
                // per-iteration creation), and we do not yet distinguish such
                // token-referencing siblings from independent ones (e.g. Moogles'
                // Valor's "creatures you control gain indestructible"). The
                // chained-body guard reads `clause_ir.parsed.sub_ability` (the non-TargetOnly path
                // attaches it after this point via `clause_sub`, so
                // `def.sub_ability` is not yet populated here).
            } else {
                release_iteration_destination(def.effect.as_mut(), qty);
                def.repeat_for = Some(qty.clone());
                def.repeat_timing = clause_ir.repeat_timing;
            }
        }
        if let Some(scope) = clause_ir.player_scope.clone() {
            def.player_scope = Some(scope);
        }
        // CR 101.4 + CR 800.4: Stamp the turn-order override from the chunk's
        // "Starting with you, " prefix (Join Forces). The iteration site reads
        // this via `players::apnap_order_from(state, starting_with, controller)`
        // so the controller is prompted first regardless of the active player.
        if let Some(ref who) = clause_ir.starting_with {
            def.starting_with = Some(who.clone());
        }
        if let Some(ref duration) = clause_ir.parsed.duration {
            def = def.duration(duration.clone());
        }
        // CR 611.2a + CR 608.2c: distribute the sentence's stated window onto this
        // clause, or record this clause's window as the sentence's.
        //
        // A `Comma`/`Then` boundary after the previous clause means this clause is a
        // coordinated predicate of the SAME printed sentence; a `Sentence` boundary
        // (or no boundary at all — the chain root) starts a new one. The two cases
        // mirror `sub_link_after_boundary`, so duration scoping and link semantics
        // agree on what "the same sentence" means.
        //
        // Whether the window heads the clause is the clause parser's own reading
        // (`ClauseIr::head_window`), taken on the text it lowered after the
        // chunk loop lifted every leading guard. A sentinel (`None` = nothing
        // stated, `Some(Permanent)` = the sub-parser's "no window" marker) states
        // nothing to distribute.
        let clause_window = (clause_ir.head_window.is_some()
            && !duration_is_unset_sentinel(&def.duration))
        .then(|| def.duration.clone())
        .flatten();
        if boundary_continues_sentence(prev_boundary) && clause_window.is_some() {
            // CR 611.2a + CR 608.2c: a mid-sentence conjunct headed by its own
            // window ("all permanents you control phase out, and until your next
            // turn, your life total can't change and you gain protection from
            // everything" — Perch Protection) keeps that window and takes over as
            // the window of the predicates it heads; the earlier window of the
            // sentence, if any, stops at the conjunct boundary.
            sentence_duration = clause_window;
        } else if boundary_continues_sentence(prev_boundary) {
            if let Some(duration) = sentence_duration.clone() {
                // Both carriers travel through the one authority; a clause whose
                // recognizer stated its own window keeps it. The clause's own sub
                // chain is still detached here on the sibling path (`clause_sub`), so
                // it is stamped separately; it belongs to the same sentence.
                //
                // MEASURED during #7962 review: the second stamp is DEFENSIVE today.
                // Removing it leaves the duration-distribution parser rows and all 23
                // tests of `tests/integration/leading_duration_distribution_7923.rs`
                // green, because every probed shape that builds a recognizer-owned sub
                // chain also carries the window on its own clause — one clause absorbs
                // the whole sentence — so that clause's leading-duration walk reaches
                // the chain first. It stays for the recognizer that peels its own
                // leading window and builds a chain: the sentence is then the only
                // authority left to reach it.
                stamp_governed_chain_duration(&mut def, &duration);
                if let Some(sub) = clause_sub.as_deref_mut() {
                    stamp_governed_chain_duration(sub, &duration);
                }
            }
        } else {
            // A new sentence: only a window that HEADS it scopes its coordinated
            // predicates ("Until your next turn, X and Y"). A trailing window
            // ("X until end of turn, then Y") belongs to its own clause, so it is not
            // distributed — mirrors `compute_sentence_leading_duration`. The head
            // window is read after every leading guard was lifted — a general
            // conditional ("If {W}{U} was spent to cast this spell, until your next
            // turn, …" — Mythos of Vadrok) or a reflexive head ("If you do, until
            // your next turn, …") — so it is not re-derived from the printed
            // fragment here.
            sentence_duration = clause_window;
        }
        // CR 608.2c: Apply condition — chain-level takes priority over clause-level.
        let effective_condition = clause_ir
            .condition
            .as_ref()
            .or(clause_ir.parsed.condition.as_ref());
        // CR 608.2c + CR 109.2: When a "if it's a [type], it ..." card-type gate
        // sits on a clause whose effect acts on the parent target (the anaphoric
        // "it" resolved to the previously-targeted object — e.g. Azure Beastbinder's
        // "If it's a creature, it also has base power and toughness 2/2"), the
        // type description refers to that *permanent*, not a revealed card. The
        // chunk parser emits `RevealedHasCardType` for every "if it's a [type]"
        // head, but that variant evaluates against the last revealed/zone-changed
        // card and would be ALWAYS-FALSE here (no reveal context), silently
        // dropping the rider. Convert it to `TargetMatchesFilter` (the same
        // conversion the Disintegrate/Carbonize damage-rider path performs via
        // `card_type_condition_as_target_match`) so the gate evaluates against the
        // bound parent target.
        //
        // Two guards keep genuine reveal-context gates (Goblin Guide:
        // "defending player reveals the top card of their library. If it's a
        // land card, that player puts it into their hand."; Delver-class)
        // untouched:
        //   1. The gated effect must act on `ParentTarget` (the "it" anaphor) in
        //      one of its object slots (`effect_acts_on_parent_target`): its
        //      `target_filter()`, a hidden slot such as an `Attach` attachment,
        //      or a copy recipient (The Flood of Mars: "If it's a creature, it
        //      becomes a copy of this creature.").
        //   2. No prior clause in the chain may publish a revealed/zone-changed
        //      subject — that is exactly the source `RevealedHasCardType` reads
        //      at resolution (`last_revealed_ids` / `last_zone_changed_ids`), so
        //      when such a publisher exists the "it" really is the revealed card
        //      and the original variant is correct.
        let chain_has_revealed_subject = defs
            .iter()
            .any(|d| effect_publishes_revealed_subject(&d.effect));
        let converted_condition = effective_condition.and_then(|cond| {
            if chain_has_revealed_subject {
                None
            } else if effect_acts_on_parent_target(&def.effect) {
                super::conditions::card_type_condition_as_target_match(cond)
            } else if effect_acts_on_trigger_subject(&def.effect) {
                super::conditions::card_type_condition_as_trigger_subject_match(cond)
            } else {
                None
            }
        });
        let effective_condition = converted_condition.as_ref().or(effective_condition);
        if let Some(cond) = effective_condition {
            // CR 603.4 + CR 608.2h: An in-effect `if` on a continuous
            // keyword-grant clause (Odric, Lunarch Marshal) must gate each
            // `StaticDefinition` individually, NOT the whole ability — the
            // "the same is true for" continuation later swaps the gated
            // keyword per arm. Push the condition down onto every
            // `StaticDefinition` (as a `StaticCondition`, where `effect.rs`
            // evaluates it once at resolution) instead of onto
            // `AbilityDefinition.condition`. Falls back to the ability-level
            // condition when the effect is not a `GenericEffect` or the
            // condition is not invertible to a `StaticCondition`.
            let pushed_down = if let Effect::GenericEffect {
                static_abilities, ..
            } = &mut *def.effect
            {
                ability_condition_to_static_condition(cond).map(|static_cond| {
                    for static_def in static_abilities.iter_mut() {
                        // CR 611.3a + CR 118.12a: compose the outer/effective
                        // clause condition with any per-static condition the
                        // static parser already established, rather than dropping
                        // one. Both gates must survive to runtime (mirrors the
                        // `StaticCondition::And` composition in
                        // `oracle_static/anthem.rs`).
                        static_def.condition = Some(match static_def.condition.take() {
                            Some(existing) => StaticCondition::And {
                                conditions: vec![static_cond.clone(), existing],
                            },
                            None => static_cond.clone(),
                        });
                    }
                })
            } else {
                None
            };
            if pushed_down.is_none() {
                def = def.condition(cond.clone());
            }
        }
        // CR 115.1d: Apply multi-target spec — prefer explicit choose-count text,
        // then strip result, then clause-level propagation. An explicit
        // resolution choice owns its cardinality on the effect itself.
        if !matches!(
            &*def.effect,
            Effect::ChooseObjectsIntoTrackedSet { .. }
                | Effect::ChooseFromZone {
                    candidate_source: crate::types::ability::ZoneChoiceCandidateSource::Direct,
                    constraint: Some(
                        crate::types::ability::ChooseFromZoneConstraint::SharesQualities { .. }
                    ),
                    ..
                }
        ) {
            if let Some(spec) =
                extract_exact_target_multi_target(clause_ir.source.fragment().unwrap_or_default())
            {
                def = def.multi_target(spec);
            } else if let Some(spec) =
                extract_bounded_target_multi_target(clause_ir.source.fragment().unwrap_or_default())
            {
                def = def.multi_target(spec);
            } else if let Some(spec) =
                extract_verb_up_to_multi_target(clause_ir.source.fragment().unwrap_or_default())
            {
                def = def.multi_target(spec);
            } else if let Some(ref spec) = clause_ir.multi_target {
                def = def.multi_target(spec.clone());
            } else if let Some(ref spec) = clause_ir.parsed.multi_target {
                def = def.multi_target(spec.clone());
            }
        }
        // CR 115.1 + CR 115.6 + CR 601.2c + CR 602.2b + CR 603.3d: the Attach
        // host frame's declared zero-target authority (the only writer of this
        // clause field). OR-only: never clears a flag, and never rescans the
        // text — the clause detector owns the non-Attach class.
        if clause_ir.parsed.optional_targeting {
            def = def.optional_targeting();
        }
        // CR 601.2c + CR 608.2c: A conjugated continuation after an "any
        // number of target players/opponents each" head shares the targets
        // selected for that head. At this assembly seam, the previous definition
        // has its finalized `multi_target` shape and this clause still has its
        // source text, so bind a bare draw ("then draw seven cards") to
        // `ParentTarget`. An explicit imperative ("then you draw a card")
        // remains controller-relative.
        if def.sub_link == SubAbilityLink::ContinuationStep
            && defs
                .last()
                .is_some_and(is_multi_target_player_subject_definition)
            && has_implicit_player_subject_continuation(
                clause_ir.source.fragment().unwrap_or_default(),
            )
        {
            if let Effect::Draw { target, .. } = def.effect.as_mut() {
                if matches!(
                    target,
                    TargetFilter::Controller
                        | TargetFilter::Player
                        | TargetFilter::ParentTargetController
                ) {
                    *target = TargetFilter::ParentTarget;
                }
            }
        }
        if parse_controlled_by_different_players_target_constraint(
            clause_ir.source.fragment().unwrap_or_default(),
        ) {
            def = def.target_constraint(TargetSelectionConstraint::ObjectControllers {
                relation: SharedQualityRelation::DoesNotShare,
            });
        }
        if parse_controlled_by_same_player_target_constraint(
            clause_ir.source.fragment().unwrap_or_default(),
        ) {
            def = def.target_constraint(TargetSelectionConstraint::ObjectControllers {
                relation: SharedQualityRelation::Shares,
            });
        }
        if let Some(constraint) =
            parse_same_zone_owner_target_constraint(clause_ir.source.fragment().unwrap_or_default())
        {
            def = def.target_constraint(constraint);
        }
        if !matches!(
            &*def.effect,
            Effect::CastCopyOfCard {
                constraint: Some(_),
                ..
            }
        ) {
            if let Some(constraint) =
                parse_total_target_constraint(clause_ir.source.fragment().unwrap_or_default())
            {
                def = def.target_constraint(constraint);
            }
        }
        if let Some((categories, up_to_one_per_type)) = parse_distinct_card_types_target_constraint(
            clause_ir.source.fragment().unwrap_or_default(),
            def.effect.target_filter(),
        ) {
            let max_targets = categories.len();
            def =
                def.target_constraint(TargetSelectionConstraint::DistinctCardTypes { categories });
            if up_to_one_per_type && max_targets > 0 {
                // CR 115.1 + CR 601.2c: "up to one target [filter] of each card
                // type" permits 0..=categories.len() targets, overriding the
                // single-slot `0..=1` extracted from "up to one".
                def = def.multi_target(MultiTargetSpec::fixed(0, max_targets));
            }
        }
        // CR 601.2d: Propagate distribute flag.
        if let Some(ref unit) = clause_ir.parsed.distribute {
            def = def.distribute(unit.clone());
        }
        if let Some(ref modifier) = clause_ir.unless_pay {
            def = def.unless_pay(modifier.clone());
        }

        let mut current_defs = vec![def];
        if let Some(ref sub) = clause_sub {
            current_defs.push(*sub.clone());
        }
        for current in &mut current_defs {
            apply_where_x_ability_expression(current, clause_ir.where_x_binding());
        }
        if let Some((id, InstructionResultRead::Amount)) = clause_ir.reads_return_result {
            for current in &mut current_defs {
                bind_instruction_amount_reader(current, ReturnResultId(id.0));
            }
        }
        // Bind the declared producer before delayed wrapping and spine linking move it.
        // A compound follower may have become a separate current_defs entry.
        for pending in &clause_ir.parsed.history {
            let mut path = pending.locator.clone().unwrap_or_default();
            let index = if clause_sub.is_some()
                && path.0.first()
                    == Some(
                        &crate::parser::oracle_ir::history_provenance::InstructionStep::SubAbility,
                    ) {
                path.0.remove(0);
                1
            } else {
                0
            };
            let producer = pending
                .locator
                .as_ref()
                .and_then(|_| current_defs.get(index).and_then(|def| path.resolve(def)));
            history_transport.capture(pending.committed(clause_ir.id), producer);
        }

        // CR 615.5 + CR 609.7: In a "damage is prevented this way" rider, the
        // surface phrase "that source's controller" lowers to
        // `ParentTargetController`, but there is no parent-target slot at runtime —
        // it refers to the controller of the PREVENTED event's damage source (New
        // Way Forward: "deals that much damage to that source's controller").
        // Rewrite it to `PostReplacementSourceController` so the rider resolves
        // against the shield's event context, mirroring the static-shield
        // follow-up path in `oracle_replacement`.
        if is_prevented_this_way_rider {
            for current in &mut current_defs {
                crate::parser::oracle_replacement::rewrite_parent_target_controller_to_post_replacement_source(
                    current,
                );
            }
            // CR 615.5 + CR 615.12: an explicit "if damage [from a <type> source]
            // is prevented this way" rider runs only when its shield prevented
            // damage (unpreventable damage reaches it with zero prevented). A
            // source-type gate (Comeuppance) also rebinds "that creature" to the
            // prevented event's source. CR 608.2c: the gate is conjoined with any
            // existing rider condition through `merge_ability_condition`.
            if let Some(source_filter) = &explicit_prevention_gate {
                for current in &mut current_defs {
                    let gate = match source_filter {
                        Some(filter) => {
                            crate::parser::oracle_replacement::rewrite_triggering_source_to_post_replacement_damage_source(
                                current,
                            );
                            AbilityCondition::PostReplacementDamageSourceMatchesFilter {
                                filter: filter.clone(),
                            }
                        }
                        None => crate::parser::oracle_replacement::damage_was_prevented_condition(),
                    };
                    current.condition = Some(crate::parser::oracle::merge_ability_condition(
                        current.condition.take(),
                        gate,
                    ));
                }
            }
        }

        // CR 603.7: Wrap in CreateDelayedTrigger if temporal suffix was found.
        if let Some(ref delayed_cond) = clause_ir.delayed_condition {
            for current in &mut current_defs {
                let mut inner = std::mem::replace(
                    current,
                    AbilityDefinition::new(
                        kind,
                        // `description: None` is load-bearing: `Effect::unimplemented()` would
                        // force `Some(..)` and change serialized output, so the conversion is
                        // deferred out of this byte-identical move.
                        // allow-noncombinator: pre-existing literal relocated verbatim from lower.rs (U6-A byte-identical move); conversion deferred
                        Effect::Unimplemented {
                            name: "placeholder".to_string(),
                            description: None,
                        },
                    ),
                );
                // CR 608.2c: Lift condition/optional/repeat/player_scope to the
                // outer wrapper — move, don't clone. Leaving
                // `OptionalEffectPerformed` on the delayed payload (Next of Kin
                // #4956) would re-check that creation-time "if you do" signal when
                // the delayed trigger fires at end step and skip the return.
                let lifted_condition = std::mem::take(&mut inner.condition);
                // CR 603.7d + CR 608.2d: The lift above is correct only for a
                // "may" the DELAYED TRIGGER'S OWN CONTROLLER holds — CR 603.7d
                // makes that the player who controlled the creating spell, so
                // hoisting the flag onto the wrapper asks the right player at a
                // harmlessly earlier moment. It is wrong for a subject-anchored
                // "may" whose actor the clause NAMES as a parent-target player
                // anaphor ("Counter target spell. Its controller may draw up to
                // two cards at the beginning of the next turn's upkeep" — Arcane
                // Denial; "its owner may …" is the same shape). CR 608.2d puts
                // that announcement inside the delayed ability's own resolution,
                // and the announcing player is the named one, not the wrapper's
                // controller. Keep the flag on the payload and stamp the actor so
                // `effects::optional_prompt_player` routes the prompt there.
                //
                // CR 608.2d + CR 101.4: a delayed "any opponent/player may"
                // permission is a THIRD case, and it keeps BOTH halves on the
                // payload. Its APNAP fan-out (`effects::resolve_chain_body`) is
                // gated on `ability.optional`, so the two are one unit: lifting
                // `optional` to the wrapper would fire the cascade when the
                // CREATING clause resolves — the wrong moment, since CR 603.7
                // ("do something at a later time") plus CR 608.2d (choices are
                // announced WHILE APPLYING the effect) put the permission at the
                // delayed ability's own resolution —
                // and lifting `optional_for` without it would strand a scope on a
                // node whose gate never opens. The "harmlessly earlier moment"
                // rationale above is specific to a CONTROLLER-held may; it does
                // not extend to a permission whose eligible seats and timing are
                // both determined at the delayed resolution. Subject-actor routing
                // therefore applies only to the non-fan-out path.
                // Measured: zero corpus payloads carry `optional_for`, so this is
                // a forward guard rather than a fix for a live card.
                let carries_delayed_fanout = inner.optional_for.is_some();
                let lifted_optional = if carries_delayed_fanout {
                    false
                } else {
                    match subject_anchored_optional_actor(
                        &inner,
                        ActorBindingWindow::DeferredDelayedTrigger,
                    ) {
                        Some(actor) => {
                            inner.optional_player = Some(actor);
                            false
                        }
                        None => {
                            // CR 603.7d + CR 603.7e: the may belongs to the delayed
                            // ability's own controller — the player who controlled the
                            // creating spell or ability as it resolved — so it lifts to
                            // the wrapper. Any announcer the CLAUSE-LEVEL stamp wrote on
                            // this payload named a player the deferred window refuses (an
                            // event-context anaphor resolves against
                            // `state.current_trigger_event`, which at that later
                            // resolution is the DELAYED ability's own trigger event per
                            // CR 603.7b — a different event, and a referent CR 608.2c
                            // never licensed), and it must not outlive the gate it
                            // belonged to. Not merely a stray `card-data.json` key:
                            // `stack.rs`'s three batch-collapse proofs read
                            // `!*optional && optional_player.is_none()`, and a payload
                            // whose `optional` was just lifted to `false` now REACHES
                            // that conjunct, so a residue would silently defeat a
                            // collapse base performed. Clearing restores the base node
                            // byte for byte. Safe unconditionally: the only writer that
                            // can have run before this point is the clause-level stamp,
                            // on this same node, in this same clause iteration.
                            inner.optional_player = None;
                            std::mem::replace(&mut inner.optional, false)
                        }
                    }
                };
                // The wrapper never carries a fan-out scope: a permission keeps
                // `optional_for` on its payload (above), and every other payload
                // has none to lift. Kept as a named binding so the wrapper's
                // field assignment below still reads uniformly with its siblings.
                let lifted_optional_for = if carries_delayed_fanout {
                    None
                } else {
                    std::mem::take(&mut inner.optional_for)
                };
                let lifted_repeat_for = std::mem::take(&mut inner.repeat_for);
                let lifted_repeat_timing = std::mem::take(&mut inner.repeat_timing);
                let lifted_player_scope = std::mem::take(&mut inner.player_scope);
                // CR 603.4 + CR 603.7c + CR 603.7e + CR 400.7: a source-zone
                // intervening-if names the delayed source at fire and resolution
                // time. Keep only
                // the exact `SourceMatchesFilter { Typed([InZone]) }` bridge
                // on the delayed payload; every other condition retains the
                // established outer-wrapper lift above.
                let keep_source_zone_condition_on_payload = lifted_condition
                    .as_ref()
                    .and_then(ability_condition_to_static_condition)
                    .is_some_and(|condition| is_delayed_source_zone_condition(&condition));
                if keep_source_zone_condition_on_payload {
                    inner.condition = lifted_condition.clone();
                }
                // CR 608.2c: The `CreateDelayedTrigger` wrapper — not its payload —
                // is the node that occupies this clause's slot in the parent's
                // `sub_ability` chain, so it must carry the clause's `sub_link`
                // (the boundary that separated it from the preceding clause). A
                // separate sentence ("…investigate X times. Return the exiled
                // cards…" — Disorder in the Court) stamps `SequentialSibling`, which
                // keeps the delayed-return OUT of a preceding `repeat_for` process
                // (it is created once after the loop, not once per iteration) and
                // lets it resolve when an optional parent is declined. The inner
                // payload's link is to the delayed trigger it fires from, not to the
                // parent chain, so reset it to the default within-process step.
                let lifted_sub_link = inner.sub_link;
                inner.sub_link = SubAbilityLink::ContinuationStep;
                // The clause's own guard scope belongs to the slot, like its link.
                let lifted_sibling_condition = std::mem::take(&mut inner.sibling_condition);
                let delayed_return_reader = inner.reads_return_result.take();
                *current = AbilityDefinition::new(
                    kind,
                    Effect::create_delayed_trigger(delayed_cond.clone(), inner, None),
                );
                current.reads_return_result = delayed_return_reader;
                current.condition = (!keep_source_zone_condition_on_payload)
                    .then_some(lifted_condition)
                    .flatten();
                current.optional = lifted_optional;
                current.optional_for = lifted_optional_for;
                current.repeat_for = lifted_repeat_for;
                current.repeat_timing = lifted_repeat_timing;
                current.player_scope = lifted_player_scope;
                current.sub_link = lifted_sub_link;
                current.sibling_condition = lifted_sibling_condition;
            }
        }

        // CR 603.7: Cross-clause pronoun → mark uses_tracked_set on delayed trigger
        // and bind direct follow-up ParentTarget references to the affected set.
        if !current_defs.is_empty() {
            let source_text_lower = clause_ir
                .source
                .fragment()
                .unwrap_or_default()
                .to_lowercase();
            // CR 608.2c: a subject anaphor ("those creatures", "it") names the
            // population of the clause immediately before it — written order,
            // not a search of older history. `AntecedentSelector::LastEmitted`
            // binds that antecedent through `AssemblyEnv::resolve`. The Radiance
            // fan-out is a plural referent only; the mass tap/untap guard reads
            // both grammatical numbers.
            let plural_subject = starts_with_plural_subject_anaphor(&source_text_lower);
            if plural_subject || starts_with_singular_subject_anaphor(&source_text_lower) {
                if let Some(bound_index) =
                    env.resolve(&defs, AntecedentSelector::LastEmitted, None, OnMiss::Ignore)
                {
                    let antecedent = &defs[bound_index];
                    if let Some(population) =
                        radiance_fanout_population(&antecedent.effect).filter(|_| plural_subject)
                    {
                        // CR 207.2c: after a Radiance fan-out, "those creatures" is
                        // the target AND every other object the fan-out reached, so
                        // the rider fans out over the same population.
                        let fanout_riders: Vec<AbilityDefinition> = current_defs
                            .iter()
                            .filter_map(|current| radiance_fanout_rider(current, population))
                            .collect();
                        current_defs.extend(fanout_riders);
                    } else if mass_tap_state_population(&antecedent.effect) {
                        // CR 608.2c: the antecedent is a mass tap/untap population
                        // that no `ParentTarget` Pump binding can represent, whether
                        // the rider's subject is 'they'/'those …' or the singular
                        // 'it'/'that …' (a grant binds it through the published
                        // selection; a pump does not), so the rider fails closed.
                        for current in &mut current_defs {
                            if matches!(
                                &*current.effect,
                                Effect::Pump {
                                    target: TargetFilter::ParentTarget,
                                    ..
                                }
                            ) {
                                *current.effect = Effect::unimplemented(
                                    "plural_rider_after_mass_tap_population",
                                    clause_ir.source.fragment().unwrap_or_default(),
                                );
                            }
                        }
                    }
                }
            }
            // CR 603.7: Scan ALL prior clauses for a tracked-set publisher — an
            // intermediate non-publishing clause (e.g. Investigate) must not
            // shadow an earlier exile clause. Example: Disorder in the Court
            // (exile → investigate → return the exiled cards).
            let any_prior_publishes = defs
                .iter()
                .any(|d| publishes_tracked_set_from_resolution(&d.effect));
            // CR 608.2c + CR 603.7c: a clause whose own head is the PLURAL recall
            // anaphor ("Return them …", Golden Argosy) names the set this chain
            // published. Applied AFTER the origin stamp below, so the CR 400.7 zone
            // guard that stamp establishes rides along with the set binding;
            // changing the referent must not drop the zone the referent is in.
            let plural_recall_delayed_payload =
                any_prior_publishes && starts_with_plural_recall_anaphor(&source_text_lower);
            if any_prior_publishes {
                let has_tracked_ref = contains_explicit_tracked_set_pronoun(&source_text_lower)
                    || contains_implicit_tracked_set_pronoun(&source_text_lower);
                if has_tracked_ref {
                    // CR 608.2c + CR 607.2a: same walk, narrower predicate —
                    // does any prior clause publish members stamped `Exiled`?
                    // Only then may a cast anaphor narrow to
                    // `caused_by: Exiled`.
                    let cast_anaphor_is_exiled = defs
                        .iter()
                        .any(|d| publishes_exiled_cause_at_resolution(&d.effect));
                    // CR 608.2c + CR 400.7j: singular self-recall after a
                    // self-move antecedent binds to the source object; plural
                    // and mass-publisher recalls keep the chain tracked set.
                    let singular_self_recall = singular_battlefield_recall(&source_text_lower)
                        .then(|| nearest_self_move_destination(&defs))
                        .flatten();
                    let plural_library_recall = plural_library_shuffle_recall(&source_text_lower);
                    for current in &mut current_defs {
                        // CR 608.2c: a mover already bound to the chosen
                        // declaration keeps that referent even when an older
                        // instruction published a tracked set.
                        if current.reads_chosen_group.is_some()
                            && matches!(
                                current.effect.as_ref(),
                                Effect::ChangeZoneAll {
                                    target: TargetFilter::ParentTarget,
                                    ..
                                }
                            )
                        {
                            continue;
                        }
                        // Per-def branch: only a battlefield-recall-shaped leg
                        // enters the carve-out; sibling defs of the same clause
                        // keep today's tracked-set rewrite.
                        if singular_self_recall.is_some()
                            && matches!(
                                &*current.effect,
                                Effect::ChangeZone {
                                    target: TargetFilter::ParentTarget,
                                    destination: Zone::Battlefield,
                                    ..
                                }
                            )
                        {
                            rewrite_singular_battlefield_recall_to_self(&mut current.effect);
                        } else if let (Some(origin), Effect::CreateDelayedTrigger { .. }) =
                            (singular_self_recall, &*current.effect)
                        {
                            rewrite_delayed_singular_recall_to_self(&mut current.effect, origin);
                        } else {
                            if plural_library_recall {
                                rewrite_plural_library_recall_to_tracked_set(&mut current.effect);
                            }
                            rewrite_parent_targets_to_tracked_set(
                                &mut current.effect,
                                cast_anaphor_is_exiled,
                            );
                        }
                        if current.reads_return_result.is_none()
                            && matches!(
                                current.effect.as_ref(),
                                Effect::CreateDelayedTrigger { .. }
                            )
                        {
                            contextual_delayed_clauses.insert(clause_ir.id);
                            current.effect.refresh_delayed_creation_demand(Some(
                                crate::types::identifiers::TrackedSetId(0),
                            ));
                        }
                    }
                } else if starts_with_plural_subject_anaphor(&source_text_lower)
                    || starts_with_singular_subject_anaphor(&source_text_lower)
                {
                    // CR 608.2c + CR 601.2c: a subject anaphor after a multi-slot
                    // "return up to one target A, up to one target B, …" list. The
                    // chain tracked set is chain-wide, so "They are 5/5 Elemental
                    // creatures …" may bind it only when the previous clause's
                    // slots are the chain's sole publishers (Relive the Past);
                    // with an earlier producer it would animate that object too,
                    // and a singular "It"/"That" names one slot of several. Both
                    // have no faithful lowering and fail closed. A single mass
                    // antecedent ("put a counter on each creature you control and
                    // they gain …") keeps its binding, and only a grant binds the
                    // set: "They reveal their hand" is a player subject.
                    let previous_clause = &defs[previous_clause_start.min(defs.len())..];
                    let list_slots = chain_nodes(previous_clause)
                        .filter(|def| declares_published_object_target(&def.effect))
                        .count();
                    let list_is_sole_producer = list_slots >= 2
                        && list_slots
                            == chain_nodes(&defs)
                                .filter(|def| publishes_tracked_set_from_resolution(&def.effect))
                                .count();
                    let plural = starts_with_plural_subject_anaphor(&source_text_lower);
                    let mut unbindable = false;
                    for current in &mut current_defs {
                        let is_grant = matches!(&*current.effect, Effect::GenericEffect { .. });
                        if plural && is_grant && list_is_sole_producer {
                            rewrite_parent_targets_to_tracked_set(&mut current.effect, false);
                        } else if list_slots >= 2 && (is_grant || !plural) {
                            unbindable = true;
                        }
                    }
                    if unbindable {
                        current_defs.truncate(1);
                        let head = &mut current_defs[0];
                        *head.effect = Effect::unimplemented(
                            "multi_slot_list_back_reference",
                            clause_ir.source.fragment().unwrap_or_default(),
                        );
                        head.sub_ability = None;
                    }
                }
            } else if contains_explicit_tracked_set_pronoun(&source_text_lower) {
                // CR 608.2c + CR 601.2c + CR 115.6: a plural anaphor ("those
                // creatures") after two or more targeted P/T instructions of this
                // ability names every object those target instances declared, and a
                // declined "up to one" instance contributes none. No single parent's
                // targets carry that union, so the grant or pump binds the chain
                // tracked set the targeted `Pump`s publish
                // (`affected_objects_from_events`). A damage or fight consumer keeps
                // its `ParentTarget` binding.
                if defs
                    .iter()
                    .filter(|def| declares_pump_target(&def.effect))
                    .count()
                    >= 2
                {
                    for current in &mut current_defs {
                        if matches!(
                            &*current.effect,
                            Effect::GenericEffect { .. } | Effect::Pump { .. }
                        ) {
                            rewrite_parent_targets_to_tracked_set(&mut current.effect, false);
                        }
                    }
                }
                // CR 603.7 + issue #6065: "those creatures gain <keyword>" after a
                // "draw a card for each <creature filter>" clause (Inspiring Call).
                // Draw publishes no tracked set (its target is the drawing player),
                // so the branch above skips it and the grant's ParentTarget would
                // resolve to the controller. Bind it directly to the nearest prior
                // Draw's count filter — the counted creatures the pronoun names.
                if let Some(filter) = defs
                    .iter()
                    .rev()
                    .find_map(|d| draw_object_count_filter(&d.effect))
                    .cloned()
                {
                    for current in &mut current_defs {
                        rewrite_grant_parent_to_filter(&mut current.effect, &filter);
                    }
                }
            }

            // CR 400.7j + CR 608.2c: in "exile a card from your hand and put a counter on
            // it", "it" is the card this effect just exiled. The pick was not a target
            // (CR 115.10a), so read it from the chain's exiled set. This applies only to
            // an unconditional continuation with a bare object-pronoun counter recipient.
            if env
                .resolve(&defs, AntecedentSelector::LastEmitted, None, OnMiss::Ignore)
                .is_some_and(|index| is_resolution_exile_pick(&defs[index]))
                && counter_recipient_is_object_pronoun(&source_text_lower)
            {
                for current in &mut current_defs {
                    if current.sub_link == SubAbilityLink::ContinuationStep
                        && current.condition.is_none()
                    {
                        if let Effect::PutCounter { target, .. } = &mut *current.effect {
                            rewrite_filter_parent_to_exiled_tracked_set(target);
                        }
                    }
                }
            }

            // CR 701.20e + CR 608.2c: bind "those cards" in "you may put those
            // cards on the bottom of your library" to the look instruction that
            // showed them. This runs while the consumer's own clause is being
            // assembled, so the producer is selected from written order alone.
            if scan_contains_phrase(&source_text_lower, "those cards") {
                for current in &mut current_defs {
                    bind_those_cards_bottom_to_prior_look(current, &defs, &source_text_lower, &env);
                }
            }

            // CR 608.2c: Re-anchor this clause's set-anaphor AGGREGATE ("their
            // total power", "the greatest power among them") to the set an
            // EARLIER clause published, overriding the leaf combinator's
            // context-free triggering-batch reading.
            //
            // Strictly prior by construction: `defs` holds only the clauses
            // already emitted, so a clause does not count itself as its own
            // publisher — which is what keeps Witch-king, Sky Scourge ("exile
            // the top X cards …, where X is their total power", whose own
            // `ExileTop` IS a publisher) on the triggering-batch reading while
            // Kylox, Visionary Inventor (a preceding SACRIFICE clause) flips to
            // the chain set.
            //
            // A separate scan from `any_prior_publishes` above, on its own
            // predicate: this axis additionally counts `Effect::Sacrifice` as a
            // producer, and it must not widen the pronoun→target rewrite that
            // the gate above drives. See
            // `publishes_aggregate_set_from_resolution`.
            if defs
                .iter()
                .any(|d| publishes_aggregate_set_from_resolution(&d.effect))
            {
                for current in &mut current_defs {
                    rebind_tracked_aggregate_to_chain_set(current);
                }
            }

            // CR 603.2c: An anaphor left on the TRIGGERING-BATCH reading in a
            // chain that has NO trigger event has nothing to refer to — the
            // aggregate would reduce an empty set to a confident 0. Fail
            // honestly instead. (Angrath, Minotaur Pirate's loyalty ability:
            // "Destroy all creatures target opponent controls. Angrath deals
            // damage to that player equal to their total power.")
            if !ir.in_trigger {
                let fragment = clause_ir
                    .where_x_expression
                    .as_deref()
                    .map(|expr| format!("where X is {expr}"))
                    .unwrap_or_else(|| clause_ir.source.fragment().unwrap_or_default().to_string());
                for current in &mut current_defs {
                    demote_unbindable_batch_aggregate(current, &fragment);
                }
            }

            // Find the previous non-special, non-absorbed clause
            let prev_effect = defs.last().map(|d| &*d.effect);
            if let Some(prev_eff) = prev_effect {
                // CR 603.7c: Stamp the prior clause's zone destination as the
                // expected origin of any delayed `ParentTarget` return, so the
                // resolver's CR 400.7 `origin` guard suppresses the return when the
                // snapshotted referent has left that zone. Sibling of (not nested
                // in) the tracked-set rewrite above — this must fire for the
                // non-anaphor "that card" phrasing too.
                //
                // CR 406.1: `ExileTop` always moves cards to `Zone::Exile`. Without
                // this arm the Necropotence / Bomat Courier class's delayed return
                // ("put that card into your hand at the beginning of your next end
                // step") would not have its `origin: Exile` stamped, so the
                // resolver's referent-zone guard would erroneously suppress the
                // recall even when the card is still in exile.
                let prev_zone = super::delayed_return_origin_from_prior_effect(prev_eff);
                for current in &mut current_defs {
                    let decline_inferred_return = defs.last().is_some_and(|prev| {
                        prev.optional
                            && matches!(
                                prev.effect.as_ref(),
                                Effect::ChangeZone {
                                    destination: Zone::Battlefield,
                                    ..
                                }
                            )
                    }) && matches!(
                        current.condition.as_ref(),
                        Some(AbilityCondition::Not { condition }) if matches!(
                            condition.as_ref(),
                            AbilityCondition::EffectOutcome {
                                signal: EffectOutcomeSignal::OptionalEffectPerformed
                            }
                        )
                    ) && matches!(
                        current.effect.as_ref(),
                        Effect::CreateDelayedTrigger {
                            condition: DelayedTriggerCondition::AtNextPhase {
                                phase: crate::types::phase::Phase::End,
                            },
                            effect,
                            uses_tracked_set: false,
                        } if matches!(
                            effect.effect.as_ref(),
                            Effect::ChangeZone {
                                target: TargetFilter::ParentTarget,
                                destination: Zone::Battlefield,
                                origin: None,
                                ..
                            }
                        )
                    );
                    let zone = if decline_inferred_return {
                        if !matches!(
                            prev_eff,
                            Effect::ChangeZone {
                                target: TargetFilter::ParentTarget,
                                ..
                            }
                        ) {
                            None
                        } else {
                            optional_decline_exile_origin(&defs, &env.arena, clause_ir.id, current)
                        }
                    } else {
                        prev_zone
                    };
                    if let Some(zone) = zone {
                        stamp_delayed_returns(&mut current.effect, zone);
                    } else if decline_inferred_return {
                        *current.effect = Effect::unimplemented(
                            "unproved_optional_decline_return",
                            clause_ir.source.fragment().unwrap_or_default(),
                        );
                    }
                }
            }

            // CR 608.2c + CR 603.7c: the delayed wrapper was built above, and
            // `rewrite_parent_targets_to_tracked_set` does not descend into
            // `CreateDelayedTrigger` — a SINGULAR recall inside a payload ("Return
            // it …") names the parent's chosen object or the creating event's
            // source and must keep that binding. Bind only a payload whose own
            // clause head is the PLURAL anaphor, and only after the origin stamp.
            if plural_recall_delayed_payload {
                for current in &mut current_defs {
                    rebind_plural_recall_delayed_payload_to_tracked_set(&mut current.effect);
                }
            }
            let sacrifice_body = if clause_ir.prefix_delayed_condition.is_some() {
                super::lower::strip_temporal_prefix(&source_text_lower).0
            } else {
                &source_text_lower
            };
            if let Ok((_, referent)) =
                super::imperative::countless_plural_sacrifice_referent(sacrifice_body)
            {
                let terminal = clause_index + 1 == ir.clauses.len()
                    && current_defs.len() == 1
                    && ir.repeat_until.is_none()
                    && clause_ir.disposition.intrinsic().is_none();
                for current in &mut current_defs {
                    super::lower::bind_plural_sacrifice(
                        current,
                        &defs,
                        referent.as_ref(),
                        terminal,
                    );
                }
            }
        }

        if let Some(body) = current_defs.first_mut() {
            if let Some(antecedent) =
                env.resolve(&defs, AntecedentSelector::LastEmitted, None, OnMiss::Ignore)
            {
                restate_divided_prevention(
                    body,
                    &defs[antecedent],
                    clause_ir.source.fragment().unwrap_or_default(),
                );
            }
        }

        // CR 608.2c: this clause's definitions begin here. A nested delayed
        // payload relocation records exactly this range for the post-loop pass.
        let nest_base = defs.len();
        defs.extend(current_defs);
        env.observe(&defs, Some(clause_ir.id), NodeRole::Primary);

        // Apply intrinsic continuation after extending defs with current clause's
        // defs (`Emit.intrinsic`).
        if let Some(continuation) = clause_ir.disposition.intrinsic() {
            // Uniform gate thread; inert — intrinsic continuations are
            // never DigFromAmong.
            apply_clause_continuation(
                &mut defs,
                continuation.clone(),
                clause_ir.condition.as_ref(),
                kind,
                &env,
            );
            env.observe_continuation(&mut defs, clause_ir.where_x_binding());
        }

        // CR 603.7: a continuation of an open delayed payload resolves when the
        // payload resolves, not with the enclosing ability. Record its complete
        // emitted range now, but do not mutate `defs` until the clause loop ends.
        if clause_ir.placement == ClausePlacement::NestedInDelayedPayload {
            pending_relocations.push(PendingRelocation {
                base: nest_base,
                end: defs.len(),
            });
        }

        // CR 608.2c: Advance the separating boundary for the next normal-path
        // clause. Special/absorbed clauses also advance `prev_boundary` (via the
        // `handled_as_special` branch above) — although they emit no sibling
        // def, they occupy a chunk slot and carry their own trailing boundary,
        // so a following normal clause must stamp `sub_link` from the boundary
        // AFTER the special clause, not the stale one that preceded it.
        prev_boundary = clause_ir.boundary;
        // Classify anything this clause detached. The mirror is asserted at the top of
        // the next iteration, and — for the LAST clause, which has no next iteration —
        // at the Phase-1/Phase-2 boundary below.
        env.arena.settle();
    }

    // The terminal-clause blind spot: the loop-top assert validates each clause's
    // mutations on the NEXT iteration, so drift introduced by a card's FINAL clause
    // would never be asserted at all — a rider on the last clause (Brainstealer
    // Dragon's trailing mana rider is the witness) could desync the arena and no
    // assert would ever run again. Phase 2 does not touch `env`, so this is the last
    // moment the mirror still means anything. Assert it here, and Phase 1 is covered
    // end to end.
    // CR 603.7 + CR 608.2c: execute recorded relocations in printed order.
    // `shift` turns a recorded range into its live index after earlier ranges
    // have been removed. It advances only when the mover actually succeeded.
    // Do not add `settle` here: `assert_mirrors` immediately below checks its
    // detached-node invariant and stronger identity and parenthood invariants.
    //
    // Maximality corollary: this is the unique safe position. The locator lemma
    // permits only recorded relocations between recording and execution; later
    // Phase-2 folds remove definitions without records. Do not move this pass
    // below `env.arena.assert_mirrors(&defs)`.
    //
    // Watchlist (structural census, md5 b6310463ac18b5bd12d5560501032136): 201
    // post-CreateDelayedTrigger sibling nodes across 173 spines — every
    // AbilityDefinition-shaped node reachable in card-data, deduped to spine
    // heads, taking every node strictly after the first delayed trigger. Do not
    // re-cut this as JSON containers. Re-run if a candidate carries Dig; if the
    // Elemental-Appeal (a)∧(b) consumer probe exceeds one or T-ROW5 reds (the
    // silent-wrong-binding, highest-severity exposure); if CopySpell with
    // ParentTarget/TrackedSet(0) is nonterminal; if a bare single-flip FlipCoins/RollDie and
    // its branch share a payload; if ChooseDamageSource/ChosenDamageSource occurs
    // at any depth; or if an antecedent gains else_ability or an instead condition.
    // Record the data md5 for every re-run.
    //
    // Additional presence-direction watchlist: a DT-holder with a strictly earlier
    // token producer and affirmative reflexive gate (F1); the unmeasured
    // rewire_result_anchored_subchain upper-bound-40 exposure (F2); an F3
    // "whenever ... this turn" cleanup that would nest below a relocated
    // continuation; or any new pass in the pre-fold range / existing payload
    // recursion (S3).
    //
    // Closed at parse time — V3/V4's shield or cast-time veto remains a top-level
    // definition and breaks the fold's contiguous relocation run, so the following
    // continuation stays a sibling and never reaches the structural locator. The
    // driver's assertion remains the guard for a genuine future parse/assembly
    // divergence. Reopen only if a card establishes that a continuation must cross
    // such a veto; carry an explicit antecedent handle rather than weakening this guard.
    // Closed by plan-r17 §R17.4.1 — the leading-if body split's absorbed clauses are now
    // classified against the OUTER registry, because placement is resolved by a fold over the
    // finished clause sequence rather than at a push site. Residual: the fold cannot see a
    // non-`Emit` disposition's relationship to its absorb TARGET — an `Absorb` rider that
    // merges INTO the installer clause still CLEARS the registry rather than passing through,
    // so a continuation after such a rider stays a sibling. That is today's behaviour, chosen
    // because the alternative (pass-through) can only ADD mis-attachments. Reopen with a card
    // whose installer carries an absorbed rider AND a following continuation; the fix is to
    // resolve the absorb target before the fold, not to widen the disposition gate.
    // Deferred — coin/die consolidation is top-level only. Goblin Kites and Fickle
    // Efreet keep their flip and branch on opposite sides of the payload boundary.
    // Reopen when they share a payload, a third row appears, or a double-flip
    // report arrives for either; a payload-descending pass needs review.
    // Deferred — payload-`sub_ability`-invisible anaphor rewrite: the effect-space
    // recursion below delayed-trigger payloads cannot rewrite a continuation's
    // LastCreated binding. Reopen on T-ROW5, a wider Elemental Appeal consumer
    // probe, or a bare-pronoun misbinding; any definition-space repair is pool-wide.
    // Deferred — resolve_populated_token_anaphors cannot reach payload.sub_ability:
    // its effect-space recursion receives inner.effect, never inner. Reopen when
    // T-ROW5 reds, the consumer probe exceeds Elemental Appeal, or a bare pronoun
    // misbinds; a definition-space recursion would be a pool-wide widening.
    // Deferred — relocated Jodah cleanup normalization: relocation can put the
    // `ExileFromTopUntil` → optional `CastFromZone { ParentTarget }` → bottom
    // `PutAtLibraryPosition { TrackedSet }` triple inside a delayed payload, but
    // `normalize_linked_exile_cast_pair` examines adjacent top-level definitions
    // only. Its lower-layer gate documents that the parser-default `TrackedSet`
    // has no publisher for this exile pile, leaving the pile stranded. This
    // worktree's delayed-trigger integration test asserts Codie's three node
    // variants but has neither a Jodah fixture nor a cleanup-target assertion.
    // Reopen when a payload-descending normalization is designed; add a Jodah test
    // that asserts the cleanup target, not only its `PutAtLibraryPosition` variant.
    // Post-relocation, nine `&mut defs` passes and three pairwise-fold helpers run.
    // Beyond the named coin/die and token-anaphor passes, the block also contains
    // `resolve_those_tokens_anaphors`, `resolve_populated_unsuspect_anaphors`,
    // `fold_cast_copy_of_card_defs`, `merge_search_tail_into_additional_cost_else`,
    // `normalize_linked_exile_cast_pair`, and `rebind_condition_instead_damage_anaphor`.
    // Bind before relocation and relinking, while the written instructions and
    // their flat definition slots are both addressable.
    for clause in &ir.clauses {
        let Some(read) = clause.token_creation_result else {
            continue;
        };
        let bound = bind_token_creation_result(&defs, &env, ir, clause, read);
        let Some((reader, condition)) = bound else {
            return history_transport.finish(AbilityDefinition::new(
                kind,
                Effect::unimplemented(
                    UNPROVED_TOKEN_CREATION_RESULT,
                    clause.source.fragment().unwrap_or_default(),
                ),
            ));
        };
        defs[reader].condition = Some(condition);
    }

    let mut shift = 0usize;
    for pending in &pending_relocations {
        let base = pending.base - shift;
        let end = pending.end - shift;
        if relocate_clause_defs_into_delayed_payload(
            &mut defs,
            base,
            end,
            continuation_kind,
            &mut env,
        ) {
            shift += end - base;
        } else {
            debug_assert!(
                false,
                "delayed-payload relocation refused: the definition preceding a \
                 `NestedInDelayedPayload` clause is not an `Effect::CreateDelayedTrigger`, \
                 or the clause emitted no definition — the parse-time registry and the \
                 assembled `defs` have diverged. The definitions were left as top-level \
                 siblings, which is the pre-change behaviour."
            );
        }
    }
    env.arena.assert_mirrors(&defs);

    // ── Phase 2: Post-loop assembly (unchanged) ────────────────────────
    let kind = ir.kind;
    let chain_rounding = ir.chain_rounding;

    // CR 701.20a / CR 701.20e: Demote reveal-Dig back to RevealTop when no DigFromAmong
    // continuation patched it. An unpatched Dig { reveal: true, keep_count: None, filter: Any }
    // is a simple "reveal the top N" with no player selection — it must resolve synchronously
    // (via RevealTop) so that sub_ability chains like RevealedHasCardType evaluate inline.
    //
    // CR 107.3 + CR 701.20a: Dynamic counts (Portent of Calamity's "top X cards") cannot
    // round-trip through `RevealTop { count: u32 }` without collapsing to 1. Keep those
    // Digs as reveal-only peeks (`keep_count: 0`) so X resolves at runtime; a later
    // ForEachCategory / LastRevealed rest-move consumes the revealed pool.
    for def in &mut defs {
        if let Effect::Dig {
            count,
            keep_count: None,
            filter: TargetFilter::Any,
            reveal: true,
            destination,
            rest_destination,
            player,
            ..
        } = &*def.effect
        {
            if destination == &Some(Zone::Library) && rest_destination == &Some(Zone::Library) {
                continue;
            }
            match count {
                QuantityExpr::Fixed { value } => {
                    *def.effect = Effect::RevealTop {
                        player: player.clone(),
                        count: *value as u32,
                    };
                }
                _ => {
                    if let Effect::Dig {
                        keep_count,
                        destination,
                        rest_destination,
                        ..
                    } = &mut *def.effect
                    {
                        *keep_count = Some(0);
                        *destination = None;
                        *rest_destination = None;
                    }
                }
            }
        }
    }

    // CR 701.20e + CR 608.2c: A bare private "look at the top N cards" instruction
    // is only a look; it does not move a chosen card to hand. Continuations that
    // actually choose cards from among them patch destination/keep_count before this
    // pass. Anything still in the raw private-Dig shape is a pure peek: skip
    // DigChoice and only populate last_revealed_ids for downstream conditions.
    for def in &mut defs {
        if super::effect_is_bare_private_peek(&def.effect) {
            if let Effect::Dig { keep_count, .. } = &mut *def.effect {
                *keep_count = Some(0);
            }
        }
    }

    // CR 111.1 + CR 608.2c: Resolve "create [N] of those tokens [instead]"
    // anaphoric subs — the sub-ability parses as `Unimplemented` because the
    // noun "those tokens" refers back to the previous clause's token-creation
    // effect. Rewrite those subs by cloning the previous effect with an
    // updated count (Rite of Replication / Saproling Migration / Krothuss).
    resolve_those_tokens_anaphors(&mut defs);
    resolve_populated_unsuspect_anaphors(&mut defs);
    inherit_this_way_cause_from_antecedent(&mut defs);

    // CR 701.36a + CR 603.7c: Resolve "the token created this way …" and the
    // "sacrifice it" anaphors that follow a token-creating effect (Populate,
    // CopyTokenOf, Token). The antecedent is the populated / created token;
    // `TargetFilter::LastCreated` at runtime resolves against
    // `state.last_created_token_ids` (snapshotted at delayed-trigger
    // creation for the Sacrifice case — CR 603.7c).
    resolve_populated_token_anaphors(&mut defs);

    // The plural grant's recipient is only known after anaphor binding.
    if let Some(index) = defs.iter().position(|def| {
        matches!(
            *def.effect,
            Effect::Token {
                attack_requirement: Some(_),
                ..
            }
        )
    }) {
        if !defs[index + 1..].iter().all(collective_token_rider) {
            let def = &mut defs[index];
            *def.effect = Effect::unimplemented(
                "token_attack_continuation",
                def.description.clone().unwrap_or_default(),
            );
        }
    }

    // The arena still mirrors these slots here. A later fold can consume a
    // slot, so bind its finished operands before folding the instruction line.
    for index in 0..defs.len() {
        let (earlier, current) = defs.split_at_mut(index);
        let def = &mut current[0];
        if matches!(def.effect.as_ref(), Effect::CreateDelayedTrigger { .. }) {
            let contextual_set = env
                .arena
                .prov_at(index)
                .and_then(|node| node.origin)
                .filter(|id| {
                    def.reads_return_result.is_none() && contextual_delayed_clauses.contains(id)
                })
                .map(|_| crate::types::identifiers::TrackedSetId(0));
            let preceding = earlier.last().filter(|_| def.reads_return_result.is_none());
            def.effect.refresh_delayed_creation_demand_after(
                contextual_set,
                preceding.map(|def| def.effect.as_ref()),
            );
        }
    }

    // CR 603.12 + CR 609.3: A clause whose subject is the token published by a
    // clause under an affirmative reflexive gate ("When you do, create a token.
    // Put a +1/+1 counter on that token.") is part of that gated instruction,
    // not the next independent one — with no token created it can do nothing.
    // Must run AFTER the anaphor rewrites above, which are what bind the
    // referent it looks for.
    relink_gated_token_referent_consumers(&mut defs);

    // CR 608.2c + CR 609.3: the same rule for a gated zone choice's tracked set
    // ("If …, for each opponent, choose …. Destroy the chosen permanents.").
    relink_gated_tracked_set_consumers(&mut defs);

    // CR 707.13 + CR 608.2c: "Create a copy of the card with the chosen name.
    // You may cast the copy." — bind the cast to the copy this chain created
    // before the fold below, which looks for a `CopySpell` head and must not see
    // a rewritten one.
    bind_cast_of_created_card_copy(&mut defs);

    // CR 707.12: "Copy [a card]. You may cast the copy ..." is not a stack
    // copy (CR 707.10). It creates a card copy in the source zone, then casts
    // that copy during resolution. Fold the two parsed imperative clauses into
    // the dedicated engine primitive before generic chain assembly.
    fold_cast_copy_of_card_defs(&mut defs);

    fold_per_member_token_copy_defs(&mut defs);

    // CR 706 + CR 705: Consolidate die result table lines into their parent RollDie,
    // and coin flip conditional branches into their parent FlipCoins.
    consolidate_die_and_coin_defs(&mut defs, kind);

    // CR 609.7a + CR 608.2c: Desperate Gambit — a preceding
    // `ChooseDamageSource` makes bare "it" in the lose-branch one-shot prevention
    // refer to the chosen source, not `SelfRef` (the instant on the stack).
    thread_chosen_damage_source_into_oneshot_effects(&mut defs);

    mark_independent_mana_spent_gates(&mut defs);

    // CR 608.2c: an anaphor after a mass zone move names every object
    // that move affected.
    for index in 1..defs.len() {
        let (before, after) = defs.split_at_mut(index);
        super::lower::widen_sentinel_move_after_mass_move(
            &before[index - 1].effect,
            &mut after[0].effect,
        );
    }

    // Chain: last has no sub_ability, each earlier one chains to next.
    // When a def already has a sub_ability (e.g., TargetOnly with attached Explore),
    // append to the deepest sub rather than overwriting.
    let mut result = if defs.len() > 1 {
        let last = defs.pop().unwrap();
        let mut chain = last;
        while let Some(mut prev) = defs.pop() {
            // R1 — a SHAPE REPAIR, not materialization.
            merge_search_tail_into_additional_cost_else(&mut prev, &chain);
            // A node attached as a `sub_ability` is a resolution continuation
            // of its parent, not an independently activatable ability. Ordinary
            // chains normalize it to `Spell`; an IR producer can preserve a
            // legacy enclosing kind when that is part of its lowered shape.
            chain.kind = continuation_kind;
            // R2 — a SHAPE REPAIR, not materialization.
            normalize_linked_exile_cast_pair(&mut prev, &mut chain);
            if prev.else_ability.is_none()
                && are_complementary_revealed_card_type_conditions(
                    prev.condition.as_ref(),
                    chain.condition.as_ref(),
                )
            {
                prev.else_ability = Some(Box::new(chain));
                chain = prev;
                continue;
            }
            // CR 608.2c + CR 707.5: "If it's greater" is the other branch of
            // the preceding comparison, not a later step that compares again
            // after the card has entered (possibly as a copy).
            if is_greater_difference_payment_branch(&prev, &chain) {
                prev.sub_ability = find_shuffle_tail(&chain).map(|tail| Box::new(tail.clone()));
                prev.else_ability = Some(Box::new(chain));
                chain = prev;
                continue;
            }
            // CR 608.2c: an independent sentence after an if/otherwise choice
            // resolves after either branch (for example, Wedding Announcement's
            // three-counter transform also follows its Human-token branch).
            if chain.sub_link == SubAbilityLink::SequentialSibling {
                if let Some(else_chain) = prev.else_ability.as_mut() {
                    append_to_deepest_sub_ability(else_chain, Some(Box::new(chain.clone())));
                }
            }
            if prev.sub_ability.is_some() {
                // Walk to the deepest sub_ability and append there
                let mut cursor = &mut prev;
                while cursor.sub_ability.is_some() {
                    cursor = cursor.sub_ability.as_mut().unwrap();
                }
                // R3 — a SHAPE REPAIR, not materialization.
                rebind_condition_instead_damage_anaphor(cursor, &mut chain);
                cursor.sub_ability = Some(Box::new(chain));
            } else {
                prev.sub_ability = Some(Box::new(chain));
            }
            chain = prev;
        }
        chain
    } else {
        defs.pop().unwrap_or_else(|| {
            AbilityDefinition::new(
                kind,
                // `description: None` is load-bearing: `Effect::unimplemented()` would force
                // `Some(..)` and change serialized output, so the conversion is deferred out
                // of this byte-identical move.
                // allow-noncombinator: pre-existing literal relocated verbatim from lower.rs (U6-A byte-identical move); conversion deferred
                Effect::Unimplemented {
                    name: "empty".to_string(),
                    description: None,
                },
            )
        })
    };

    // CR 608.2 + CR 107.2: Ordinary parsed clauses rewrite target-scoped refs
    // ("their life", "their hand") to their per-iterating-player equivalents.
    // Whole-body recognizers can preserve explicitly constructed scoped fields;
    // the walk still covers a scoped clause buried under earlier non-scoped
    // clauses (Betor, Kin to All).
    if matches!(ir.player_scope_rewrite, PlayerScopeRewrite::Apply) {
        apply_player_scope_rewrites(&mut result);
    }

    // CR 107.1a: Apply the chain-level rounding annotation (captured above)
    // to every DivideRounded in the built tree. No-op when the sentence was
    // absent (chain_rounding == None).
    if let Some(mode) = chain_rounding {
        rewrite_rounding_mode(&mut result, mode);
    }

    collapse_ephemeral_color_choice_mana(&mut result);
    // CR 608.2c + CR 615.1a + CR 615.4: Fold "deal N damage … prevent X of that
    // damage" (Power Leak, Errant Minion) into one computed-amount DealDamage
    // (max(N − X, 0)). Must run after where-X binding has populated the
    // prevention node's `amount_dynamic`, which happens during IR lowering above.
    fold_deal_damage_then_prevent_into_computed_amount(&mut result);
    // CR 608.2c + CR 615.12: a source-scoped "The damage can't be prevented."
    // rider modifies the damage printed before it, so it must be in force when
    // that damage is dealt.
    order_source_damage_prevention_disabled_before_its_damage(&mut result);
    // CR 105.4 + CR 608.2c: supply a colour choice for a clause that printed its
    // own ("of the color of your choice") on an object filter. Gated on DECLARED
    // per-clause provenance, never on a shape scan. Runs BEFORE the keyword-grant
    // injector so that injector's `Effect::Choose{Color}` recursion guard
    // (`child_under_color_choice`) sees this wrap and cannot double-prompt.
    //
    // The "a clause the parser refused must not raise a prompt for semantics it
    // did not model" guard lives HERE, on the clause that DECLARED the
    // provenance, not on the chain head the wrap lands on: a head != carrier
    // chain (head refused, a LATER clause printed the qualifier) would otherwise
    // lose its chooser while still stamping `FilterProp::IsChosenColor` — a
    // fail-closed match-NOTHING filter with no `Effect::Unimplemented` and no
    // parse warning.
    //
    // CR 607.1c + CR 607.2d: EVERY surviving carrier is collected, in printed
    // order — never just the first. Each printed "of the color of your choice"
    // is its own choice linked to its own filter (CR 607.2d is the "choose a
    // [value]" / "the chosen [value]" linkage; CR 607.1c is the half that covers
    // two such occurrences inside ONE ability, which is the chain shape here),
    // so a first-wins `find_map` over a chain that printed the qualifier TWICE
    // would bind both stamped filters to one `ChosenAttribute::Color` and
    // silently discard the second answer. The arity contract — and the honest
    // `Effect::unimplemented` refusal the multi-carrier case now produces
    // instead — is the single authority on
    // `inject_printed_color_choice_filter`, so this call site deliberately does
    // NOT pre-filter: the empty and non-colour cases are decided there too,
    // never twice.
    //
    // The fragment is built from the SAME filtered clause set as the choices,
    // so a refusal's description names exactly the clauses whose printed choices
    // could not be modelled.
    //
    // CENSUS, re-measured 2026-08-29 against the pool whose tracked vintage
    // sidecar `crates/phase-ast/data/mtgjson-vintage` reads 2026-08-28: the printed
    // form appears on 4 card faces (Avacyn, Guardian Angel / Prismatic Strands /
    // Root Greevil / Wash Out) and NO ability line prints it twice — Avacyn's
    // two occurrences sit in two SEPARATE activated abilities, i.e. two chains
    // carrying one occurrence each. Nothing rests on that any more; it says only
    // that the refusal arm is not taken by today's pool. Re-measure rather than
    // trusting the constant:
    //
    //   jq -r '.data | to_entries[] | .value[]
    //          | select((.text // "") | test("of the color of your choice"))
    //          | (.faceName // .name)' data/mtgjson/AtomicCards.json | sort -u
    //
    // The full census, including why Avacyn's two printed occurrences do not
    // violate "twice in one chain", is on `inject_printed_color_choice_filter`.
    // CR 608.2c SCOPE: the wrap can only ever land on the chain HEAD, so the
    // injector also needs to know whether the head IS the carrier's own node.
    // That is decided here, where the clause list is still visible, and it is
    // deliberately NOT derived from the carrier's clause INDEX: an index rule
    // would assume "index 0 ⇒ the head node is clause 0's node", which the
    // assembly folds falsify — `collapse_ephemeral_color_choice_mana` OVERWRITES
    // `def.effect` with its sub-ability's effect, and
    // `fold_deal_damage_then_prevent_into_computed_amount` splices a node out and
    // renumbers everything behind it, so a head node whose ORIGIN clause is not
    // clause 0 is constructible. `SoleClause` needs neither assumption: with
    // exactly one surviving clause, every node in the assembled tree is that
    // clause's own subtree, so no fold can move the wrap outside the carrying
    // clause. The property is one-directional and that is what makes it safe —
    // a non-sole carrier always REFUSES, and a sole carrier always has
    // head == carrier.
    //
    // The clause count is taken over the SAME filtered set the carriers come
    // from, so the `Unimplemented` guard's subject and the provenance's subject
    // stay the same clause: a chain whose head the parser refused and whose only
    // surviving clause printed the qualifier is a sole-clause carrier, not a
    // later-clause one (pinned by `V-UNIMPL`).
    let surviving: Vec<_> = ir
        .clauses
        .iter()
        .filter(|clause| !matches!(clause.parsed.effect, Effect::Unimplemented { .. }))
        .collect();
    let sole_surviving_clause = surviving.len() == 1;
    let printed_color_carriers: Vec<(PrintedColorCarrier, &str)> = surviving
        .iter()
        .enumerate()
        .filter_map(|(index, clause)| {
            clause.printed_color_choice.clone().map(|choice| {
                let scope = if sole_surviving_clause {
                    PrintedColorCarrierScope::SoleClause
                } else if index == 0 {
                    PrintedColorCarrierScope::ChainHeadOfMany
                } else {
                    PrintedColorCarrierScope::LaterClause
                };
                (
                    PrintedColorCarrier { choice, scope },
                    clause.source.fragment().unwrap_or_default(),
                )
            })
        })
        .collect();
    let carriers: Vec<PrintedColorCarrier> = printed_color_carriers
        .iter()
        .map(|(carrier, _)| carrier.clone())
        .collect();
    let fragment = printed_color_carriers
        .iter()
        .map(|(_, source)| *source)
        .collect::<Vec<_>>()
        .join(" ");
    inject_printed_color_choice_filter(&mut result, &carriers, &fragment);
    // CR 105.4 + CR 702.16: inject a color choice ahead of a "gains
    // protection/hexproof from the color of your choice" grant so the source
    // carries a chosen color for the layer applier to bake in.
    //
    // CR 607.2d: unless a LINKED ability elsewhere on this object already makes
    // that choice, in which case the grant reads the linked answer and must not
    // make a second one. That fact is cross-item, so it cannot be seen from
    // inside one chain — it arrives as `ir.injected_color_choice`, stamped before
    // lowering from `LinkedChoiceKind::LinkedColorChoice`.
    inject_chosen_color_choice_grant(&mut result, false, ir.injected_color_choice);
    rewrite_that_type_mana_instead(&mut result);

    fold_token_it_has_grants_into_token_statics(&mut result);
    // CR 608.2c + CR 111.3: an else branch that creates "one of those tokens"
    // received the same trailing grant; the creating effect defines the token's
    // characteristics, including its ability text, so fold it into that token too.
    if let Some(else_def) = result.else_ability.as_deref_mut() {
        fold_token_it_has_grants_into_token_statics(else_def);
    }
    fold_copy_spell_gains_haste_and_quoted_grant(&mut result);
    nest_whenever_this_turn_token_cleanup_delayed_trigger(&mut result);
    // CR 303.4f + CR 301.5b + CR 603.7d: Wire `forward_result: true` on a
    // parent zone-change to Battlefield when the chained sub-ability is an
    // `Attach` gated by `ZoneChangedThisWay`. Without this, the runtime
    // resolves the sub-ability with `source_id` = the original ability source
    // (the trigger source / Saga / activated permanent), so the Attach tries
    // to equip *that* object to the chosen creature — wrong for Armored
    // Skyhunter (Skyhunter cannot equip itself), wrong for Vault 101: Birthday
    // Party (a Saga is not Equipment), wrong for Quest for the Holy Relic and
    // Stonehewer Giant (the searcher is not the moved Equipment).
    //
    // CR 608.2c: the same flag supplies a returned-object context to ParentTarget
    // anaphora and legacy embedded generic grants (Emperor of Bones' "It gains
    // haste. Sacrifice it at the beginning of the next end step"). Those operands
    // bind the moved card separately from the ability's printed source.
    //
    // The runtime retains its legacy moved-object binding for attachment roles,
    // but a primary SelfRef names the creating source and cannot be rebound by
    // this flag. Delayed triggers likewise retain their creating source.
    rewire_result_anchored_subchain(&mut result);
    stamp_forward_result_on_attach_for_unattach_anaphor(&mut result);
    fold_enters_this_way_counter_rider(&mut result);
    // CR 608.2c + CR 701.9a + CR 701.21a: a discard/sacrifice-this-way gated
    // sub-ability's bare "it" pronoun parses to the generic `ParentTarget`
    // fallback, but there is no declared parent target to fall back on
    // (unlike the battlefield-entry/into-hand "this way" siblings
    // `fold_enters_this_way_counter_rider` folds above) — rebind it to the
    // moved object instead, and do so before `oracle_trigger::lower_trigger_ir`
    // can otherwise blindly lift that same `ParentTarget` to `TriggeringSource`.
    rebind_zone_changed_this_way_pronoun_to_moved_object(&mut result);

    // CR 608.2c + CR 607.2a: "each other card exiled with ~" behind a
    // put-into-exile-this-way gate must exclude the card(s) that gated
    // instruction just exiled — spell the exclusion as a typed
    // `Not { LastZoneChanged }` leg on the linked pile's `And` (Mysterious
    // Limousine) instead of leaving it to the pile reader.
    exclude_this_way_cards_from_other_linked_pile(&mut result);
    // CR 608.2c + CR 111.1 + CR 701.7a: "each/all other <filter>" on a mass-population
    // sub-ability immediately following a token-creating instruction excludes the
    // token(s) just created (`DistinctFrom { LastCreated }`) rather than the ability
    // source (Command the Stage, Abyssal Harvester, Martial Coup, White Sun's Twilight),
    // while leaving intervening-choice chains (Brudiclad) and unmodeled creator-provenance
    // qualifiers ("created with <source>", e.g. Faerie Artisans) untouched.
    let chain_has_unmodeled_creator_qualifier = ir.clauses.iter().any(|clause| {
        clause.source.fragment().is_some_and(|frag| {
            super::scan_contains_phrase(&frag.to_ascii_lowercase(), "created with")
        })
    });
    if !chain_has_unmodeled_creator_qualifier {
        exclude_created_tokens_from_other_population(&mut result);
    }
    // CR 608.2c: a leading "If it's a [type] card" rider on a single-card
    // library-edge move names the moved card. Bare "it" lowers to `ParentTarget`,
    // which a `Mill` head cannot resolve. Rebind it before trigger lowering can
    // lift that sentinel to `TriggeringSource` (Grenzo, Dungeon Warden).
    rebind_revealed_card_type_pronoun_to_moved_object(&mut result);
    // CR 603.7a + CR 608.2c + CR 702.170c: fold the exile-instead "If you do,
    // ..." continuation (Feather's return-to-hand, Lilah's become-plotted) onto
    // the exile-resolving carrier's typed `on_exile` rider so the consequence is
    // applied when the replacement is APPLIED (spell lands in exile), not when
    // the trigger resolves.
    fold_exile_resolving_rider(&mut result);
    wire_optional_cast_decline_fallback(&mut result);
    retarget_counter_additional_cost_to_target(&mut result);
    // CR 608.2c: two-target "put a counter on the you-control creature, then those
    // creatures fight each other" (Malamet/Longstalk/Duel) — re-key the counter's
    // ParentTarget anaphor to chain slot 0 and bind its condition subject to the
    // same slot under most-recent-only propagation.
    rewrite_two_target_counter_chain(&mut result);
    // CR 608.2c + CR 608.2b: resolve a chained tap/untap anaphor against a
    // SelfRef-subject head (The Incredible Hulk's "untap him") — rewrite its
    // ParentTarget to SelfRef so it binds the source, while a real/optional
    // target head (Tyvar Kell) keeps ParentTarget and no-ops when declined.
    patch_self_ref_head_tap_anaphor(&mut result);
    // CR 608.2c + CR 603.7c: "... Sacrifice it at the beginning of the next end
    // step" after instructions that name only the source. A printed trigger's
    // event is a second possible antecedent, so those are left alone.
    if !ir.in_trigger {
        bind_source_antecedent_in_delayed_payload(&mut result);
    }
    // CR 608.2c + CR 122.1: bind a mass `PutCounterAll` head's chained "untap
    // them" to the countered set (Lulu, Loyal Hollyphant).
    patch_population_head_tap_anaphor(&mut result);
    // CR 608.2c: bind a "choose a card …, then {put|remove} counters {on|from} it"
    // continuation's "it" anaphor to the chosen card (Amy Pond). The standalone
    // counter clause lowers "it" to SelfRef; under an `Effect::ChooseFromZone`
    // head it must read the chosen object the `ChooseFromZoneChoice` handler
    // installs as the continuation target, so rewrite SelfRef → ParentTarget.
    patch_choose_from_zone_counter_continuation_target(&mut result);
    // CR 601.2c + CR 608.2c: suppress a reflexive-target rider when the optional
    // "up to one" antecedent target is declined (no object target chosen).
    gate_reflexive_rider_on_declined_optional_target(&mut result);
    // CR 607.2d + CR 608.2c: a standalone battlefield-object choice whose chain
    // reads the pick persists it (`RememberCard`) — or, when the reader text
    // belongs to a non-object axis (Gideon's Sacrifice), is restored to its
    // pre-phase-2 `TargetOnly` shape. See `reconcile_object_choice_durability`.
    reconcile_object_choice_durability(&mut result, ir);
    // CR 608.2c + CR 613.1f: persist a standalone "choose a [type] card exiled
    // with ~" pick as the host's last chosen card (Koh, the Face Stealer).
    append_remember_card_to_standalone_exiled_choice(&mut result);
    fold_search_choose_type_conditional_destination(&mut result);

    // CR 608.2c: the final tree must prove a multiplayer reveal for the
    // "card revealed by the other player" reader.
    gate_other_revealed_card_on_multiplayer_reveal(&mut result);

    // CR 608.2c + CR 611.2f: a lingering cast grant's "If you do" rider is
    // followed in printed order during the grant's own resolution (CR 608.2c),
    // before any spell exists to receive it; an effect that modifies a spell cast
    // LATER applies only once that spell is put on the stack (CR 611.2f), which
    // this grant cannot carry. Applied on the FINAL tree for the
    // same reason as the gate above: only here are the grant and its rider both
    // linked. See `refuse_cast_rider_on_lingering_grant`.
    super::lower::refuse_cast_rider_on_lingering_grant(&mut result);

    // CR 614.1c + CR 613.1d: a "cast this way" rider after a granted graveyard
    // cast permission describes the spell cast through it, so the permission
    // carries it to that cast. Applied on the FINAL tree, where the grant and
    // its rider are linked. See `fold_cast_rider_into_graveyard_grant`.
    super::lower::fold_cast_rider_into_graveyard_grant(&mut result);

    // CR 608.2c + CR 107.1c: A trailing "repeat this process" directive sets a
    // chain-level loop predicate; apply it to the assembled root ability so the
    // resolver re-follows the whole chain.
    if let Some(ref continuation) = ir.repeat_until {
        result.repeat_until = Some(continuation.clone());
    }
    // CR 608.2c: "If C, do A and repeat this process" / "you may A. If you do,
    // repeat this process" — loop the chain while the repeat directive is reached.
    if bind_repeat_directives(&mut result) && result.repeat_until.is_none() {
        result.repeat_until = Some(RepeatContinuation::WhileCondition {
            condition: Box::new(AbilityCondition::EffectOutcome {
                signal: EffectOutcomeSignal::RepeatDirectiveReached,
            }),
            max_iterations: None,
        });
    }

    // CR 607.2d: fill every committed-choice guess with the head Choose's domain.
    super::propagate_committed_choice_type_to_guesses(&mut result);
    // CR 607.2d + CR 101.4: persist a secretly-chosen number whenever a later
    // clause in the same chain reads it back ("the highest number", "each player
    // who didn't choose the lowest number").
    super::promote_chosen_number_persistence(&mut result);
    // CR 608.2d: gate the whole "if they guessed wrong/right" branch, including
    // any "and ..." continuation steps.
    super::propagate_guess_branch_condition_to_continuations(&mut result);
    // CR 110.2 + CR 608.2c: "an opponent gains control of them" — fail closed
    // where the runtime cannot hand control to the chosen player.
    super::fail_closed_chosen_recipient_gain_control(&mut result);

    // CR 608.2d + CR 202.3 + CR 115.1: the assembled tree is where both halves of
    // an aggregate-budget clause first exist together — the typed constraint the
    // parser recovered and the resolution timing it routed the pick to. A refusal,
    // not a repair: it REPLACES an effect in place, so it runs here, after every
    // other final-fold gate has read the assembled tree. See
    // `refuse_unenforced_aggregate_resolution_selection`.
    super::lower::refuse_unenforced_aggregate_resolution_selection(&mut result);

    // CR 608.2c: "... chooses a permanent they control and returns it" — "it"
    // is the chosen permanent, not the announced player.
    bind_chosen_object_return(&mut result);

    bind_arrival_controller_guards(&mut result, false);
    history_transport.finish(result)
}

/// CR 608.2c: install forwarding only once the preceding instruction and its rider
/// are adjacent in the assembled chain, including inside a relocated delayed payload.
fn bind_arrival_controller_guards(def: &mut AbilityDefinition, has_producer: bool) {
    if super::is_arrival_controller_guard(def.condition.as_ref()) && !has_producer {
        *def.effect = Effect::unimplemented(
            "entry controller condition",
            "The preceding instruction does not supply an entry result.",
        );
    }
    if let Effect::CreateDelayedTrigger { effect, .. } = def.effect.as_mut() {
        bind_arrival_controller_guards(effect, false);
    }
    if let Some(other) = def.else_ability.as_mut() {
        bind_arrival_controller_guards(other, false);
    }
    if let Some(sub) = def.sub_ability.as_mut() {
        let forwards = super::battlefield_return_subject(&def.effect).is_some()
            && super::is_arrival_controller_guard(sub.condition.as_ref());
        if forwards {
            def.forward_result = true;
        }
        bind_arrival_controller_guards(sub, forwards);
    }
}

/// CR 608.2c: rebind the return chained after an announced player's own object
/// choice (`lower_targeted_player_object_choice`) from the chain's player target
/// to the object that player chose.
fn bind_chosen_object_return(def: &mut AbilityDefinition) {
    if matches!(
        &*def.effect,
        Effect::ChooseObjectsIntoTrackedSet {
            chooser: TargetFilter::Player,
            ..
        }
    ) {
        if let Some(sub) = def.sub_ability.as_deref_mut() {
            if let Effect::Bounce {
                target: TargetFilter::ParentTarget,
                destination,
                ..
            } = *sub.effect
            {
                *sub.effect = Effect::BounceAll {
                    target: TargetFilter::TrackedSet {
                        id: crate::types::identifiers::TrackedSetId(0),
                    },
                    destination,
                    count: None,
                };
            }
        }
    }
    if let Some(sub) = def.sub_ability.as_deref_mut() {
        bind_chosen_object_return(sub);
    }
    if let Some(otherwise) = def.else_ability.as_deref_mut() {
        bind_chosen_object_return(otherwise);
    }
}

/// CR 608.2c: validate the structural "repeat this process" directives of an
/// assembled chain and report whether one survives (the root then loops on
/// `EffectOutcomeSignal::RepeatDirectiveReached`).
///
/// A directive is meaningful only as a TAIL child reached through a gate: either
/// its parent clause is GATED (a gated sub is skipped together with its
/// continuation children), or the directive itself carries the "if you do" of an
/// OPTIONAL parent ("you may <A>. If you do, repeat this process."). The gate is
/// what decides whether the process repeats. An ungated directive under an ungated
/// parent, an "if you do" directive under an ungated mandatory parent, or a directive with
/// successors cannot express that, so the directive is replaced by an
/// `Effect::unimplemented` gap (fail closed: no loop is stamped, and coverage
/// stays honest) rather than left to loop until a zone runs dry. Validation lives
/// at assembly because an outer "if" scope is applied after the nested body parse.
pub(super) fn bind_repeat_directives(root: &mut AbilityDefinition) -> bool {
    let mut survives = false;
    let mut node = root;
    loop {
        let gated = node.condition.is_some();
        let invalid = node.sub_ability.as_ref().is_some_and(|sub| {
            let self_gated = node.optional
                && sub
                    .condition
                    .as_ref()
                    .is_some_and(AbilityCondition::is_optional_effect_performed);
            sub.effect.is_repeat_directive()
                && (!(gated || self_gated) || sub.sub_ability.is_some())
        });
        if invalid {
            // Replace the invalid directive in place with an honest gap, keeping
            // its position and successors linked: the clause must not read as a
            // clean supported parse with its "repeat this process" dropped.
            if let Some(sub) = node.sub_ability.as_deref_mut() {
                *sub.effect = super::gap_diagnosis::clause_gap_unimplemented("repeat this process");
            }
            continue;
        }
        if node
            .sub_ability
            .as_ref()
            .is_some_and(|sub| sub.effect.is_repeat_directive())
        {
            survives = true;
        }
        match node.sub_ability.as_deref_mut() {
            Some(next) => node = next,
            None => return survives,
        }
    }
}

// ===========================================================================
// The three SHAPE REPAIRS hidden in the final fold (U6-C4)
// ===========================================================================
//
// The fold does two jobs: pure materialization (link each def into the next via
// `sub_ability`), and these three adjacency-sniffing semantic repairs. They were
// anonymous, interleaved with the linking, and each fires on a handful of cards
// out of 35,396 — so a materialization rewrite could drop all three and the suite
// would stay green. Naming them means C5's diff has to VISIBLY keep calling them.
//
// C4 is pure code motion: bodies are byte-identical, call order is unchanged.

/// R1 — CR 608.2c + CR 601.2b: the ELSE-SIDE half of `FoldSearchIntoElse`.
///
/// One rules concept implemented in two places. `ClauseDisposition::FoldSearchIntoElse`
/// binds the *search* side at clause time (by provenance, since U6-C2); this fold-time
/// repair binds the *else* side by SHAPE-SNIFFING the pair. When an additional cost was
/// paid (CR 601.2b) and both the stashed base chain and the incoming tail are
/// search-destination moves, the tail's continuation is appended to the base's deepest
/// sub — later text modifying the meaning of earlier text (CR 608.2c).
///
/// Note it reads `chain.sub_ability` only; `chain` itself is linked normally afterward.
/// Returns whether the repair fired.
fn merge_search_tail_into_additional_cost_else(
    prev: &mut AbilityDefinition,
    chain: &AbilityDefinition,
) -> bool {
    if prev.condition == Some(AbilityCondition::AdditionalCostPaidInstead) {
        if let Some(base_chain) = prev.else_ability.as_mut() {
            if matches!(
                (&*base_chain.effect, &*chain.effect),
                (
                    Effect::ChangeZone {
                        origin: Some(Zone::Library),
                        destination: Zone::Hand,
                        ..
                    },
                    Effect::ChangeZone {
                        origin: Some(Zone::Library),
                        destination: Zone::Hand,
                        ..
                    }
                )
            ) {
                append_to_deepest_sub_ability(base_chain, chain.sub_ability.clone());
                return true;
            }
        }
    }
    false
}

// CR 608.2c: A positive card-type rider and its matching negated rider are
// complementary branches of the same instruction, not independent siblings.
fn are_complementary_revealed_card_type_conditions(
    current: Option<&AbilityCondition>,
    next: Option<&AbilityCondition>,
) -> bool {
    match (current, next) {
        (
            Some(positive @ AbilityCondition::RevealedHasCardType { .. }),
            Some(AbilityCondition::Not { condition }),
        )
        | (
            Some(AbilityCondition::Not { condition }),
            Some(positive @ AbilityCondition::RevealedHasCardType { .. }),
        ) => same_revealed_card_type_condition(positive, condition.as_ref()),
        _ => false,
    }
}

fn same_revealed_card_type_condition(
    positive: &AbilityCondition,
    negated: &AbilityCondition,
) -> bool {
    let AbilityCondition::RevealedHasCardType {
        card_types: positive_types,
        additional_filter: positive_filter,
        subtype_filter: positive_subtype,
    } = positive
    else {
        return false;
    };
    let AbilityCondition::RevealedHasCardType {
        card_types: negated_types,
        additional_filter: negated_filter,
        subtype_filter: negated_subtype,
    } = negated
    else {
        return false;
    };

    positive_types == negated_types
        && positive_filter == negated_filter
        && positive_subtype == negated_subtype
}

/// CR 607.2d + CR 608.2c: The durability transaction for a standalone,
/// non-target battlefield-object choice head.
///
/// Gate A (in `imperative.rs`) only fires when the choose chunk leads the chain,
/// so a Gate-A-produced head is always `result.effect` — but assembly must be
/// able to recognize that provenance from the IR alone (the frozen scope rule
/// forbids adding a marker field to `ParsedEffectClause`). It reconstructs the
/// Gate-A consideration set from two facts:
///
/// * the HEAD-shape fact — the head clause fragment passes the same shared core
///   Gate A used (`is_standalone_object_choice_clause`, chain context absent);
/// * the READER-TEXT fact — some clause fragment mentions a "the chosen
///   ‹battlefield object›" reader (`chain_text_mentions_chosen_object`).
///
/// The reader-text conjunct is MANDATORY, not belt-and-braces: the base corpus
/// has nine root `ChooseObjectsIntoTrackedSet` cards, and without it the
/// choose-up-to family (Duneblast, Mount Doom, The Day of the Doctor — all
/// `supported: true`) would be downgraded by the restore arm below even though
/// their chains contain no ChosenCard reader. Measured: with the conjunct the
/// only candidates are Zenos yae Galvus and Gideon's Sacrifice.
///
/// The SEMANTIC authority is the explicit tree walk
/// (`chain_references_chosen_card`), never the text scan: a present reader
/// splices the `RememberCard` writer; a text-only reader (Gideon's
/// "the chosen permanent" belongs to a damage-redirect axis, not the
/// remembered-object reader) restores the pre-phase-2 `TargetOnly` shape so the
/// card's parse is byte-identical to base.
fn reconcile_object_choice_durability(result: &mut AbilityDefinition, ir: &EffectChainIr) {
    if !matches!(&*result.effect, Effect::ChooseObjectsIntoTrackedSet { .. }) {
        return;
    }
    let Some(head_fragment) = ir
        .clauses
        .first()
        .and_then(|clause| clause.source.fragment())
    else {
        return;
    };
    if !super::imperative::is_standalone_object_choice_clause(head_fragment) {
        return;
    }
    let chain_has_reader_text = ir
        .clauses
        .iter()
        .filter_map(|clause| clause.source.fragment())
        .any(|fragment| chain_text_mentions_chosen_object(&fragment.to_lowercase()));
    if !chain_has_reader_text {
        return;
    }
    if chain_references_chosen_card(result) {
        // CR 607.2d + CR 608.2c: the chain reads the pick — make it durable.
        ensure_remember_card_after_object_choice(result);
    } else {
        // CR 115.1 + CR 608.2d: reader TEXT but no remembered-object reader in
        // the tree (Gideon's Sacrifice: "the chosen permanent" is a redirect
        // axis). Restore the pre-phase-2 standalone non-targeting shape.
        let Effect::ChooseObjectsIntoTrackedSet { filter, .. } = &*result.effect else {
            return;
        };
        *result.effect = Effect::TargetOnly {
            target: filter.clone(),
        };
    }
}

/// R2 — CR 608.2c + CR 401.4: linked-exile-cast bottom cleanup.
///
/// After a linked-exile `CastFromZone` whose choice is made during this
/// resolution — an optional cast or a resolution-scoped free-cast window — the
/// trailing "put the rest on the bottom" cleanup is normalized in place: to the
/// current-batch random-bottom move for a current-resolution window, otherwise to
/// the `ExiledBySource` ledger form (`normalize_linked_exile_cast_bottom_cleanup`).
/// An optional cast also stashes the cleanup as `prev.else_ability`.
///
/// DELIBERATE, DO NOT "FIX" (optional path): `chain` is cloned into `else_ability`
/// here and is ALSO linked as `prev`'s sub by the caller below, so the node is
/// reachable via two paths. That duplication is the existing behavior; preserving
/// it is the point of C4.
/// Returns whether the repair fired.
fn normalize_linked_exile_cast_pair(
    prev: &mut AbilityDefinition,
    chain: &mut AbilityDefinition,
) -> bool {
    if is_linked_exile_cast_bottom_cleanup(prev, &chain.effect) {
        normalize_linked_exile_cast_bottom_cleanup(prev, &mut chain.effect);
        // CR 608.2d: only an `OptionalEffectChoice` has a decline branch; the
        // resolution window's continuation runs the cleanup on every path.
        if prev.optional {
            prev.else_ability = Some(Box::new(chain.clone()));
        }
        return true;
    }
    // CR 608.2c + CR 701.13a: Jodah, the Unifier / The Borg Queen — the
    // head-aware companion gate. `prev` is `ExileFromTopUntil { NextMatches }`;
    // `chain` is the instruction acting on its hit through `ParentTarget`, with
    // the bottom cleanup already nested beneath it. Rewrite that cleanup to the
    // linked exile set, preserving the hit in exile.
    //
    // CR 608.2c: the hit instruction's own resolution steps (`ContinuationStep`
    // subs — assimilate's retype after its move) are part of that instruction,
    // so the cleanup is the node after the instruction's LAST step.
    let cleanup_is_rest = instruction_last_step(chain)
        .sub_ability
        .as_deref()
        .is_some_and(|cleanup| {
            is_exile_until_hit_bottom_cleanup(&prev.effect, &chain.effect, &cleanup.effect)
        });
    if cleanup_is_rest {
        let chain_optional = chain.optional;
        if let Some(cleanup) = instruction_last_step_mut(chain).sub_ability.as_deref_mut() {
            // The "the rest of those exiled cards" rewrite is a property of
            // the WORDING, so it runs for a standing permission too.
            normalize_exile_until_hit_bottom_cleanup(&mut cleanup.effect);
            let cleanup = cleanup.clone();
            // CR 608.2d: only a resolution-time offer has a decline branch. A
            // lingering permission (The Day of the Doctor) is never declined as
            // the ability resolves, so an else branch there would publish a
            // second, unreachable copy of the cleanup to the chain scanners.
            if chain_optional {
                chain.else_ability = Some(Box::new(cleanup));
            }
            return true;
        }
    }
    false
}

/// CR 608.2c: the last resolution step of the instruction `def` heads — `def`
/// itself, or the deepest node reached through `ContinuationStep` subs. The
/// first `SequentialSibling` sub below it is the next printed instruction.
fn instruction_last_step(def: &AbilityDefinition) -> &AbilityDefinition {
    let mut cursor = def;
    while let Some(sub) = cursor
        .sub_ability
        .as_deref()
        .filter(|sub| sub.sub_link == SubAbilityLink::ContinuationStep)
    {
        cursor = sub;
    }
    cursor
}

/// Mutable companion of [`instruction_last_step`].
fn instruction_last_step_mut(def: &mut AbilityDefinition) -> &mut AbilityDefinition {
    let mut cursor = def;
    while cursor
        .sub_ability
        .as_deref()
        .is_some_and(|sub| sub.sub_link == SubAbilityLink::ContinuationStep)
    {
        cursor = cursor
            .sub_ability
            .as_deref_mut()
            .expect("sub_ability checked above");
    }
    cursor
}

/// R3 — CR 120.1 + CR 208.1 + CR 608.2c: a "Then it deals damage equal to
/// its power to <fresh opponent>" tail appended after a `ConditionInstead`
/// override is the same one-sided-fight anaphor as the non-nested Ambuscade
/// form ("It" = the boosted creature = Target1, the source; "its power" read
/// live). The generic fold loop appends it without the chunk-loop's anaphor
/// rebind, so it would otherwise keep the subject-stamping default
/// (`Power{Source}` + `damage_source: None` → 0 damage from the spell). Reuse
/// the one-sided-fight rebind to restore `Power{Anaphoric}` + `DamageSource::
/// Target`. No-op (returns false, mutates nothing) for non-damage /
/// non-fresh-opponent tails (Evil's Thrall's Untap, the Draw tails). Gated to
/// the override cursor + an independent `SequentialSibling` tail so non-nested
/// Ambuscade/Bite Down/Rabid Bite (rebound at the chunk-loop site) are
/// untouched.
///
/// Returns whether the rebind actually mutated the tail (the gate can pass while the
/// rebind is a no-op — see above), so a fire count measures real repairs, not gate hits.
fn rebind_condition_instead_damage_anaphor(
    cursor: &AbilityDefinition,
    chain: &mut AbilityDefinition,
) -> bool {
    if matches!(
        cursor.condition,
        Some(AbilityCondition::ConditionInstead { .. })
    ) && chain.sub_link == SubAbilityLink::SequentialSibling
    {
        return bind_anaphoric_damage_subject_keep_recipient(chain.effect.as_mut());
    }
    false
}

/// CR 111.1 + CR 608.2c: an override body's "those tokens" / counter-target
/// anaphors name the instruction it replaces.
fn bind_instead_body_to_antecedent(body: &mut AbilityDefinition, antecedent: &AbilityDefinition) {
    rewrite_those_tokens_from_antecedent(&mut body.effect, &antecedent.effect);
    if rewrite_counter_instead_target_from_antecedent(&mut body.effect, &antecedent.effect) {
        body.target_choice_timing = antecedent.target_choice_timing;
    }
}

/// CR 608.2c + CR 702.33g: "prevent the next 6 damage this way instead" (Pollen
/// Remedy) restates the divided prevention before it with a new amount, so the
/// override declares its own targets and division.
fn restate_divided_prevention(
    body: &mut AbilityDefinition,
    antecedent: &AbilityDefinition,
    source: &str,
) {
    if body.condition != Some(AbilityCondition::AdditionalCostPaidInstead)
        || antecedent.distribute.is_none()
    {
        return;
    }
    let Effect::PreventDamage {
        amount: amount @ PreventionAmount::Next(n),
        amount_dynamic: None,
        ..
    } = body.effect.as_ref()
    else {
        return;
    };
    if !scan_contains_phrase(&source.to_lowercase(), "damage this way") {
        return;
    }
    let (restated, Ok(value)) = (*amount, i32::try_from(*n)) else {
        return;
    };
    let mut effect = antecedent.effect.clone();
    let Effect::PreventDamage {
        amount,
        amount_dynamic,
        ..
    } = effect.as_mut()
    else {
        return;
    };
    *amount = restated;
    *amount_dynamic = None;
    body.effect = effect;
    body.distribute = antecedent.distribute.clone();
    body.target_choice_timing = antecedent.target_choice_timing;
    body.multi_target = Some(multi_target_for_distribute_among(&QuantityExpr::Fixed {
        value,
    }));
}

/// CR 608.2c + CR 614.15: a bounded move ("return up to two ...") and a mass move
/// ("return all ...") are the same instruction with a different count when everything
/// else about the move is equal (Haunting Voyage). The override brings its own count
/// and choice timing, so `up_to` is not compared.
fn same_zone_move_across_cardinalities(a: &Effect, b: &Effect) -> bool {
    let (bounded, mass) = if matches!(a, Effect::ChangeZoneAll { .. }) {
        (b, a)
    } else {
        (a, b)
    };
    let Effect::ChangeZone {
        actor,
        origin,
        destination,
        target,
        owner_library: false,
        library_shuffle,
        enter_transformed: false,
        enters_under,
        enter_tapped,
        enters_attacking,
        up_to: _,
        enter_with_counters,
        conditional_enter_with_counters,
        face_down_profile,
        enters_modified_if: None,
    } = bounded
    else {
        return false;
    };
    let Effect::ChangeZoneAll {
        actor: mass_actor,
        origin: mass_origin,
        destination: mass_destination,
        target: mass_target,
        enters_under: mass_under,
        enter_tapped: mass_tapped,
        enters_attacking: mass_attacking,
        enter_with_counters: mass_counters,
        conditional_enter_with_counters: mass_conditional_counters,
        face_down_profile: mass_profile,
        library_position: None,
        library_shuffle: mass_shuffle,
        random_order: false,
        host_restriction: None,
    } = mass
    else {
        return false;
    };
    actor == mass_actor
        && origin == mass_origin
        && destination == mass_destination
        && target == mass_target
        && library_shuffle == mass_shuffle
        && enters_under == mass_under
        && enter_tapped == mass_tapped
        && enters_attacking == mass_attacking
        && enter_with_counters == mass_counters
        && conditional_enter_with_counters == mass_conditional_counters
        && face_down_profile == mass_profile
}

/// The `defs` index an "instead" override binds to as the instruction it replaces.
///
/// Default is the first emitted def (`FirstEmitted` — CR 608.2c: the override
/// replaces the first printed instruction). An override whose body is the
/// "that damage" anaphor — `DealDamage` over a multiple of the event-context
/// amount ("deals double that damage instead") — names the DAMAGE instruction
/// it restates, so it binds to the nearest preceding `DamageDealer` instead.
/// An override whose anaphor names an earlier clause ("create two of those
/// tokens instead") binds to the clause the parser declared for it, and a
/// declared clause that is gone falls back to the first def. Any other override
/// binds to the first def when that def restates it (same effect, for a counter
/// the same kind, or a bounded and a mass form of one zone move), else to the last
/// def that does, else to the first.
fn instead_antecedent_index(
    env: &AssemblyEnv,
    defs: &[AbilityDefinition],
    instead_def: &AbilityDefinition,
    declared: Option<ClauseId>,
) -> usize {
    // CR 111.1 + CR 608.2c: the declared clause is the token creation the
    // override restates, never the chain's first instruction (Conquest Mission
    // puts a quest counter first).
    if let Some(clause) = declared {
        return env
            .resolve(
                defs,
                AntecedentSelector::Clause(clause),
                None,
                OnMiss::Ignore,
            )
            .unwrap_or(0);
    }
    let restates_damage = matches!(
        instead_def.effect.as_ref(),
        Effect::DealDamage {
            amount: QuantityExpr::Multiply { inner, .. },
            ..
        } if matches!(
            inner.as_ref(),
            QuantityExpr::Ref { qty: QuantityRef::EventContextAmount }
        )
    );
    if !restates_damage {
        // CR 608.2c + CR 614.15: the override replaces the instruction it restates; the
        // instructions before that one are performed regardless.
        let restates =
            |def: &AbilityDefinition| match (def.effect.as_ref(), instead_def.effect.as_ref()) {
                (
                    Effect::PutCounter {
                        counter_type: a, ..
                    },
                    Effect::PutCounter {
                        counter_type: b, ..
                    },
                ) => a == b,
                (a, b) => {
                    std::mem::discriminant(a) == std::mem::discriminant(b)
                        || same_zone_move_across_cardinalities(a, b)
                }
            };
        if defs.first().is_some_and(restates) {
            return 0;
        }
        return defs.iter().rposition(restates).unwrap_or(0);
    }
    env.resolve(
        defs,
        AntecedentSelector::LastWithRole(AntecedentRole::DamageDealer),
        None,
        OnMiss::Ignore,
    )
    .unwrap_or(0)
}

/// CR 608.2c + CR 614.6: resolve the "that damage" anaphor of an "instead"
/// override against the damage instruction it replaces. The replaced
/// instruction never runs when the override applies, so the event-context
/// amount has no value to read; the override's multiple is taken over the
/// replaced instruction's own amount expression instead.
fn rebind_damage_anaphor_to_antecedent(instead: &mut Effect, antecedent: &Effect) {
    let (
        Effect::DealDamage {
            amount: QuantityExpr::Multiply { inner, .. },
            ..
        },
        Effect::DealDamage {
            amount: antecedent_amount,
            ..
        },
    ) = (instead, antecedent)
    else {
        return;
    };
    if matches!(
        inner.as_ref(),
        QuantityExpr::Ref {
            qty: QuantityRef::EventContextAmount
        }
    ) {
        **inner = antecedent_amount.clone();
    }
}

/// CR 608.2c: identify the structural "you may pay ... If you do, X" form
/// whose immediate paid continuation, rather than the payment itself, can be
/// modified by a following "Y instead" clause.
fn instead_replaces_optional_payment_continuation(root: &AbilityDefinition) -> bool {
    matches!(root.effect.as_ref(), Effect::PayCost { .. })
        && root.sub_ability.as_ref().is_some_and(|continuation| {
            continuation
                .condition
                .as_ref()
                .is_some_and(AbilityCondition::is_optional_effect_performed)
        })
}

/// CR 607.2a: every site that builds a clause's own definition carries its "the exiled
/// card(s)" mark, so `parser::oracle::bind_linked_exile_returns` decides the return's
/// binding wherever the definition finally lands.
/// CR 406.3: the same sites carry the clause's printed face-down pile concealment onto
/// its head exile (`ClauseIr::exile_concealment`).
fn carry_linked_exile_return(def: &mut AbilityDefinition, clause_ir: &ClauseIr) {
    def.linked_exile_return = clause_ir.parsed.linked_exile_return;
    def.face_down_in_exile = clause_ir.exile_concealment;
}

// CR 608.2h: every consumer in the clause owns a read of the same occurrence.
fn bind_instruction_amount_reader(def: &mut AbilityDefinition, id: ReturnResultId) {
    let mut reads_amount = false;
    def.effect.for_each_quantity_expr_mut(&mut |expr| {
        expr.each_ref_mut(&mut |qty| {
            if let QuantityRef::InstructionResultAmount {
                producer: producer @ None,
            } = qty
            {
                *producer = Some(id);
                reads_amount = true;
            }
        });
    });
    if reads_amount {
        def.reads_return_result = Some((id, crate::types::ability::InstructionResultRead::Amount));
    }
    def.effect
        .for_each_nested_definition_mut(&mut |_, child| bind_instruction_amount_reader(child, id));
    if let Some(child) = def.sub_ability.as_deref_mut() {
        bind_instruction_amount_reader(child, id);
    }
    if let Some(child) = def.else_ability.as_deref_mut() {
        bind_instruction_amount_reader(child, id);
    }
}

#[cfg(test)]
mod arena_tests {
    use super::*;
    use crate::parser::oracle_effect::lower::WhereXBinding;
    use crate::parser::oracle_effect::parse_effect_chain_ir;
    use crate::parser::oracle_ir::ast::parsed_clause;
    use crate::parser::oracle_ir::effect_chain::{
        ClauseIr, ClauseIrBuilder, InjectedColorChoice, RepeatCount,
    };
    use crate::parser::oracle_nom::context::ParseContext;
    #[cfg(feature = "cli")]
    use crate::types::ability::OpponentMayScope;
    use crate::types::ability::{
        AttachmentReferent, CastVariantPaid, CoinFlipCall, CoinFlipRun, DelayedTriggerCondition,
        FilterProp, LibraryInstructionActor, NumberDistinctness, ObjectScope,
        PlayerChoiceDistinctness, PlayerRelation, ReplacementDefinition, TargetFilter,
        TargetSelectionMode, TypeFilter,
    };
    use crate::types::counter::CounterType;
    use crate::types::phase::Phase;
    use crate::types::replacements::ReplacementEvent;
    use crate::types::zones::EtbTapState;

    /// CR 603.4 + CR 603.7c + CR 603.7e + CR 400.7: the production assembly
    /// path keeps a pure source-zone Boolean tree on the delayed payload, while
    /// adding a static-only leaf keeps the whole tree on the strict wrapper path.
    #[test]
    fn delayed_source_zone_boolean_tree_assembly_is_payload_scoped() {
        let source_filter = TargetFilter::Typed(TypedFilter {
            properties: vec![FilterProp::InZone {
                zone: Zone::Battlefield,
            }],
            ..Default::default()
        });
        let source_condition = AbilityCondition::SourceMatchesFilter {
            filter: source_filter,
        };
        let pure_tree = AbilityCondition::And {
            conditions: vec![
                source_condition.clone(),
                AbilityCondition::Not {
                    condition: Box::new(source_condition.clone()),
                },
            ],
        };
        let mixed_tree = AbilityCondition::And {
            conditions: vec![
                source_condition,
                AbilityCondition::QuantityCheck {
                    lhs: QuantityExpr::Fixed { value: 2 },
                    comparator: Comparator::GE,
                    rhs: QuantityExpr::Fixed { value: 1 },
                },
            ],
        };

        let assemble = |condition: AbilityCondition| {
            let mut chain = EffectChainIr::single_clause(
                "synthetic delayed condition",
                AbilityKind::Spell,
                parsed_clause(shuffle_effect()),
                None,
                None,
                false,
            );
            chain.clauses[0].condition = Some(condition);
            chain.clauses[0].delayed_condition =
                Some(DelayedTriggerCondition::AtNextPhase { phase: Phase::End });
            assemble_effect_chain(&chain)
        };

        let pure = assemble(pure_tree.clone());
        let Effect::CreateDelayedTrigger { effect, .. } = pure.effect.as_ref() else {
            panic!("pure delayed condition must assemble a delayed trigger");
        };
        assert_eq!(effect.condition, Some(pure_tree));
        assert_eq!(pure.condition, None);

        let mixed = assemble(mixed_tree.clone());
        let Effect::CreateDelayedTrigger { effect, .. } = mixed.effect.as_ref() else {
            panic!("mixed delayed condition must assemble a delayed trigger");
        };
        assert_eq!(effect.condition, None);
        assert_eq!(mixed.condition, Some(mixed_tree));
    }

    #[cfg(feature = "cli")]
    #[derive(Clone)]
    struct BindingLog(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    #[cfg(feature = "cli")]
    impl std::io::Write for BindingLog {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[cfg(feature = "cli")]
    fn capture_binding<T>(f: impl FnOnce() -> T) -> (T, String) {
        let bytes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let writer = BindingLog(bytes.clone());
        let subscriber = tracing_subscriber::fmt()
            .with_env_filter("engine::parser::binding=debug")
            .with_span_events(tracing_subscriber::fmt::format::FmtSpan::ENTER)
            .without_time()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let result = tracing::subscriber::with_default(subscriber, f);
        let log = String::from_utf8(bytes.lock().unwrap().clone()).unwrap();
        (result, log)
    }

    #[cfg(feature = "cli")]
    #[test]
    fn binding_diagnostics_report_actual_candidates_and_ordered_results() {
        let mut env = AssemblyEnv::default();
        // OptionalHead membership follows optional_for, not the optional flag.
        let mut defs = vec![AbilityDefinition {
            optional_for: Some(OpponentMayScope::AnyOpponent),
            ..shuffle_def().optional()
        }];
        env.observe(&defs, Some(ClauseId(0)), NodeRole::Primary);
        defs.push(AbilityDefinition {
            optional_for: Some(OpponentMayScope::AnyOpponent),
            ..shuffle_def().optional().sub_ability(shuffle_def())
        });
        env.observe(&defs, Some(ClauseId(1)), NodeRole::Primary);
        defs.push(shuffle_def());
        env.observe(&defs, Some(ClauseId(2)), NodeRole::Primary);
        let (hit, log) = capture_binding(|| {
            env.resolve(
                &defs,
                AntecedentSelector::LastWithRole(AntecedentRole::OptionalHead),
                Some(BindGuard::NoSubAbility),
                OnMiss::Ignore,
            )
        });
        assert_eq!(hit, Some(0));
        assert!(log.contains("selector=LastWithRole(OptionalHead)"), "{log}"); // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
        assert!(log.contains("guard=Some(NoSubAbility)"), "{log}"); // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
        assert!(
            log.contains("node=NodeId(1)") && log.contains("passed=false"), // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
            "{log}"
        );
        assert!(
            log.contains("selected=Some((NodeId(0), NodeProvenance { origin: Some(ClauseId(0))"), // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
            "{log}"
        );
        assert!(log.contains("on_miss=Ignore")); // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
        let (hits, log) = capture_binding(|| {
            env.resolve_all(
                &defs,
                AntecedentSelector::AllWithRole(AntecedentRole::OptionalHead),
                None,
                OnMiss::Ignore,
            )
        });
        assert_eq!(hits, vec![0, 1]);
        let result = log
            .lines()
            .find(|line| line.contains("binding result")) // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
            .unwrap();
        assert!(result.contains("selected=[(NodeId(0)"), "{result}"); // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
        assert!(result.contains("(NodeId(1)"), "{result}"); // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
        assert!(!result.contains("NodeId(2)"), "{result}"); // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
    }

    #[cfg(feature = "cli")]
    #[test]
    fn binding_diagnostics_distinguish_empty_rejected_and_missing_anchor() {
        let mut env = AssemblyEnv::default();
        let (empty, log) = capture_binding(|| {
            env.resolve(&[], AntecedentSelector::LastEmitted, None, OnMiss::Ignore)
        });
        assert_eq!(empty, None);
        assert!(log.contains("hit=false")); // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
        assert!(!log.contains("binding candidate")); // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
        let mut defs = vec![shuffle_def()];
        env.observe(&defs, Some(ClauseId(0)), NodeRole::Primary);
        let (wrong_shape, log) = capture_binding(|| {
            env.resolve(
                &defs,
                AntecedentSelector::LastEmitted,
                Some(BindGuard::EffectShape(EffectClass::PermanentCreator)),
                OnMiss::Ignore,
            )
        });
        assert_eq!(wrong_shape, None);
        assert!(
            log.contains("binding candidate") // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
                && log.contains("passed=false") // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
                && log.contains("hit=false") // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
        );
        assert!(!log.contains("binding anchor missing")); // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
        defs.push(AbilityDefinition::new(
            AbilityKind::Spell,
            zone_change(Zone::Battlefield, TargetFilter::Controller),
        ));
        env.observe(&defs, Some(ClauseId(1)), NodeRole::Primary);
        let (positive, log) = capture_binding(|| {
            env.resolve(
                &defs,
                AntecedentSelector::LastEmitted,
                Some(BindGuard::EffectShape(EffectClass::PermanentCreator)),
                OnMiss::Ignore,
            )
        });
        assert_eq!(positive, Some(1));
        assert!(log.contains("passed=true") && log.contains("hit=true")); // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
        let (missing, log) = capture_binding(|| {
            env.resolve(
                &defs,
                AntecedentSelector::Between { anchor: NodeId(99) },
                None,
                OnMiss::Ignore,
            )
        });
        assert_eq!(missing, None);
        assert!(log.contains("binding anchor missing") && log.contains("hit=false")); // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
        assert!(!log.contains("binding candidate")); // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
    }

    #[cfg(feature = "cli")]
    #[test]
    fn binding_diagnostics_public_context_is_observational_only() {
        let text = "At the beginning of your draw step, you may draw two additional cards. If you do, choose two cards in your hand drawn this turn. For each of those cards, pay 4 life or put the card on top of your library.";
        let types = vec!["Enchantment".to_string()];
        let plain =
            tracing::subscriber::with_default(tracing::subscriber::NoSubscriber::default(), || {
                crate::parser::parse_oracle_text(text, "Sylvan Library", &[], &types, &[])
            });
        let (logged, log) = capture_binding(|| {
            crate::parser::parse_oracle_text(text, "Sylvan Library", &[], &types, &[])
        });
        assert_eq!(
            serde_json::to_value(&plain).unwrap(),
            serde_json::to_value(&logged).unwrap()
        );
        assert!(log.contains("binding result"), "{log}"); // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
        for field in [
            "card_name=\"Sylvan Library\"",
            "stage=\"ir_production\"",
            "stage=\"ir_lowering\"",
            "chain{",
            "clause_id=ClauseId(",
            "fragment=",
            "ChainRelative",
            "pass=\"unseeded\"",
            "selected_pass=\"unseeded\"",
        ] {
            assert!(log.contains(field), "missing {field}: {log}"); // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
        }
        let (traced, log) = capture_binding(|| {
            crate::parser::oracle::parse_oracle_text_traced(
                text,
                "Sylvan Library",
                &[],
                &types,
                &[],
            )
        });
        assert_eq!(
            serde_json::to_value(&plain).unwrap(),
            serde_json::to_value(&traced.production_output).unwrap()
        );
        assert!(log.contains("binding result") && log.contains("card_name=\"Sylvan Library\"")); // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
        let mut context = ParseContext::default();
        let ir = parse_effect_chain_ir("You may draw two cards. If you do, choose two cards in your hand drawn this turn. For each of those cards, pay 4 life or put the card on top of your library.", AbilityKind::Spell, &mut context);
        let (_, log) = capture_binding(|| assemble_effect_chain(&ir));
        assert!(log.contains("binding result"), "{log}"); // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
        assert!(log.contains("ChainRelative")); // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
        assert!(
            !log.contains("card_name=") // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
                && !log.contains("selected_pass=") // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
                && !log.contains("assembly_attempt") // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
        );
    }

    #[cfg(feature = "cli")]
    #[test]
    fn binding_diagnostics_label_both_existing_assembly_attempts() {
        let mut builder = ClauseIrBuilder::new("shuffle");
        emitted_clause(&mut builder, "shuffle", shuffle_effect(), None);
        let mut ir = chain_ir(builder.finish(), AbilityKind::Spell);
        ir.clauses[0].accepting_player_bindings.push(
            crate::parser::oracle_ir::effect_chain::AcceptingPlayerBinding {
                node: 0,
                unseeded: TargetFilter::Controller,
                seeded: TargetFilter::Opponent,
            },
        );
        let plain = super::super::lower::lower_effect_chain_ir(&ir);
        let (logged, log) = capture_binding(|| super::super::lower::lower_effect_chain_ir(&ir));
        assert_eq!(plain, logged);
        assert!(
            log.contains("pass=\"unseeded\"") && log.contains("pass=\"seeded\""), // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
            "{log}"
        );
        assert!(
            log.contains("selected_pass=\"unseeded\"") && log.contains("confined=false"), // allow-noncombinator: captured diagnostic assertion, not Oracle dispatch.
            "{log}"
        );
    }

    fn shuffle_def() -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Shuffle {
                target: TargetFilter::Controller,
            },
        )
    }

    /// The anaphoric grant of a two-targeted-`Pump` chain, as the stamp leaves it.
    fn p6_anaphor_grant_affected(text: &str) -> Vec<Option<TargetFilter>> {
        let parsed = crate::parser::parse_oracle_text(
            text,
            "P6 Anaphor Probe",
            &[],
            &["Sorcery".to_string()],
            &[],
        );
        let root = parsed
            .abilities
            .first()
            .unwrap_or_else(|| panic!("one spell chain expected: {text}"));
        let mut node = Some(root);
        let mut pumps = 0usize;
        while let Some(def) = node {
            match &*def.effect {
                Effect::Pump {
                    target: TargetFilter::Typed(_),
                    ..
                } => pumps += 1,
                Effect::GenericEffect {
                    static_abilities, ..
                } => {
                    assert_eq!(
                        pumps, 2,
                        "REACH GUARD: the chain must reach the grant with TWO declared \
                         targeted pumps before it, or the stamp's gate is not the thing \
                         under test: {text}"
                    );
                    return static_abilities
                        .iter()
                        .map(|static_def| static_def.affected.clone())
                        .collect();
                }
                _ => {}
            }
            node = def.sub_ability.as_deref();
        }
        panic!("no anaphoric grant in the chain: {text}");
    }

    /// CR 608.2c + CR 601.2c + CR 115.6 — H-3b.1. U6b's DISCRIMINATING
    /// building-block row, and the one no U6a row can supply: both conjuncts
    /// already split at PHASE_BASE through the pre-existing verb-only arm, so
    /// this row moves on the STAMP alone.
    ///
    /// A PLURAL anaphor after two or more targeted P/T instructions names every
    /// object those instances declared. No single parent's targets carry that
    /// union, so the grant binds the chain tracked set.
    ///
    /// PAIR: M-3 (revert the stamp).
    #[test]
    fn plural_anaphor_after_two_targeted_pumps_binds_tracked_set() {
        assert_eq!(
            p6_anaphor_grant_affected(
                "Target creature you control gets +1/+1 and target creature an opponent controls gets +1/+1. Those creatures gain trample until end of turn."
            ),
            vec![Some(TargetFilter::TrackedSet {
                id: crate::types::identifiers::TrackedSetId(0)
            })],
        );
    }

    /// CR 608.2c — H-3b.2, HOSTILE NEIGHBOUR. GREEN AT BASE. A SINGULAR
    /// anaphor over the same two-pump chain names one object, so it keeps its
    /// `ParentTarget` binding and must not be swept into the tracked set.
    ///
    /// PAIR: `plural_anaphor_after_two_targeted_pumps_binds_tracked_set`
    /// (H-3b.1, red at base on the same stamp) + M-9 (hoist the stamp above
    /// the pronoun branch so it also fires on the singular path).
    #[test]
    fn singular_anaphor_after_two_targeted_pumps_keeps_parent_target() {
        assert_eq!(
            p6_anaphor_grant_affected(
                "Target creature you control gets +1/+1 and target creature an opponent controls gets +1/+1. It gains trample until end of turn."
            ),
            vec![Some(TargetFilter::ParentTarget)],
        );
    }

    /// The mirror assert's IDENTITY check (`order[i]` names the def actually at
    /// `defs[i]`) guards the mid-vector-removal defect — and that defect is LATENT on
    /// today's card pool: both `FoldSearchIntoElse` removals happen to land on the
    /// tail, where a tail pop coincidentally mirrors them correctly. So nothing in the
    /// suite or the full-pool sweep has ever watched this assert go red, and a guard
    /// nobody has seen fail is a guard nobody should trust.
    ///
    /// This drives the defect synthetically: remove `defs[1]`, then mirror it the way
    /// the pre-fix code did — with `sync_len`'s TAIL pop. Note what stays perfectly
    /// consistent: 3 defs and 3 nodes become 2 and 2. Every count lines up. The old
    /// count-only assert accepted exactly this. Only IDENTITY diverges — `order[1]`
    /// still names the def that was removed, not the one that shifted into its place.
    #[test]
    #[should_panic(expected = "order` names a different def than `defs` holds")]
    fn tail_pop_mirroring_a_mid_vector_removal_is_caught() {
        let mut defs = vec![shuffle_def(), shuffle_def(), shuffle_def()];
        let mut arena = Arena::default();
        arena.sync_len(&defs, None, NodeRole::Primary);
        arena.assert_mirrors(&defs);

        defs.remove(1); // MID-vector removal ...
        arena.sync_len(&defs, None, NodeRole::Unknown); // ... mirrored by a TAIL pop.

        // The handler still RESOLVES its detach, exactly as every real one does — the
        // pre-fix bug was never a dangling node, it was WHICH node got detached. So
        // absorb the (wrong) one, which is what the old `settle` did by inferring a
        // parent. `settle` then has nothing to object to, and the identity assert is
        // left to catch the divergence on its own.
        //
        // The parent is `id_at(1)`, NOT `id_at(0)`, so this test does not depend on the
        // ORDER of the asserts. The stray node is the tail one, whose def is the one
        // that shifted into `defs[1]`; naming `id_at(1)` as its parent therefore makes
        // the absorbed-parenthood assert (b) genuinely TRUE (`live_root_index` lands on
        // `defs[1]`, which IS that def), leaving assert (a) — identity — as the only
        // false one. Absorbing into `id_at(0)` would ALSO trip (b), and (a) would only
        // be the observed failure because it happens to run first.
        let stray = arena.detached[0];
        let parent = arena.id_at(1).expect("defs[1] is live");
        arena.absorb(stray, parent);
        arena.settle();

        arena.assert_mirrors(&defs);
    }

    /// `settle`'s invariant, and the reason `NodeStatus::Dropped` is gone.
    ///
    /// A handler that removes a def from `defs` must say where it went — `absorb` when
    /// it nests the def, `reinstate` when it returns it to top-level. U6-0c recorded a
    /// handler that said NOTHING as `Dropped` ("the def left the output"). But the
    /// parenthood assert SKIPS `Dropped` nodes, precisely because a def that left the
    /// output has nothing left to check against — so "I forgot to name the parent" was
    /// accepted as "there is no parent", silently, with the arena holding the wrong
    /// model and no assert objecting.
    ///
    /// That is the same silent-lie class U6-0 exists to remove, reintroduced by the fix
    /// for it. This is the shape it was swallowing, and it now fails.
    #[test]
    #[should_panic(expected = "never absorbed or reinstated")]
    fn a_detached_node_the_handler_never_resolved_is_caught() {
        let mut defs = vec![shuffle_def(), shuffle_def()];
        let mut arena = Arena::default();
        arena.sync_len(&defs, None, NodeRole::Primary);

        // A handler pops a def and nests it under the survivor — but forgets to absorb.
        let popped = defs.pop().expect("two defs");
        defs[0].sub_ability = Some(Box::new(popped));
        arena.sync_len(&defs, None, NodeRole::Unknown); // detaches the node ...
        arena.settle(); // ... and never said where it went.
    }

    /// The TERMINAL-CLAUSE blind spot, and why the Phase-1/Phase-2 boundary assert
    /// exists. The loop-top assert validates a clause's mutations on the NEXT
    /// iteration — so a card's FINAL clause has no iteration after it, and drift it
    /// introduces was asserted by nothing at all. Brainstealer Dragon's trailing mana
    /// rider is the real witness: it corrupted the arena and only an output diff
    /// caught it.
    ///
    /// This is the shape the boundary assert catches — a rider that mutated `defs` and
    /// never told the arena. Note it is also the shape `sync_len` SELF-HEALS if it is
    /// allowed to run first: it would push a fresh node carrying the wrong provenance
    /// and hand it to role membership, which is why the drift must be caught, not
    /// reconciled.
    #[test]
    #[should_panic(expected = "live node count != defs len")]
    fn a_terminal_clause_that_mutates_defs_without_telling_the_arena_is_caught() {
        let mut defs = vec![shuffle_def(), shuffle_def(), shuffle_def()];
        let mut arena = Arena::default();
        arena.sync_len(&defs, None, NodeRole::Primary);

        defs.pop(); // a terminal rider mutates `defs` ...
        arena.assert_mirrors(&defs); // ... and never told the arena.
    }

    /// The green half of the pair. Without it, the `should_panic` above proves only
    /// that the assert CAN fail — not that it DISCRIMINATES. `remove_at` models the
    /// same removal correctly, and the same assert accepts it.
    #[test]
    fn remove_at_mirroring_a_mid_vector_removal_is_accepted() {
        let mut defs = vec![shuffle_def(), shuffle_def(), shuffle_def()];
        let mut arena = Arena::default();
        arena.sync_len(&defs, None, NodeRole::Primary);

        let absorbed = arena.remove_at(1); // the removal, MODELLED ...
        let removed = defs.remove(1); // ... rather than approximated.
        arena.sync_len(&defs, None, NodeRole::Unknown);

        // Nest the removed def under the survivor, exactly as a folding handler does,
        // and name that parent — then the parenthood assert has something true to find.
        defs[0].else_ability = Some(Box::new(removed));
        let parent = arena.id_at(0).expect("defs[0] is live");
        arena.absorb(absorbed, parent);

        arena.settle();
        arena.assert_mirrors(&defs);
        assert!(matches!(
            arena.node(absorbed).status,
            NodeStatus::Absorbed { into } if into == parent
        ));
    }

    fn delayed_trigger(payload: AbilityDefinition) -> AbilityDefinition {
        AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::CreateDelayedTrigger {
                condition: DelayedTriggerCondition::AtNextPhase { phase: Phase::End },
                effect: Box::new(payload),
                uses_tracked_set: false,
            },
        )
    }

    fn delayed_trigger_effect(payload: AbilityDefinition) -> Effect {
        delayed_trigger(payload).effect.as_ref().clone()
    }

    fn replacement_shield_effect() -> Effect {
        Effect::AddTargetReplacement {
            replacement: Box::new(ReplacementDefinition::new(ReplacementEvent::DamageDone)),
            target: TargetFilter::Any.into(),
        }
    }

    fn shuffle_effect() -> Effect {
        Effect::Shuffle {
            target: TargetFilter::Controller,
        }
    }

    fn zone_change(destination: Zone, target: TargetFilter) -> Effect {
        Effect::ChangeZone {
            actor: crate::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            origin: None,
            destination,
            target,
            owner_library: false,
            enter_transformed: false,
            enters_under: None,
            enter_tapped: EtbTapState::Unspecified,
            enters_attacking: false,
            up_to: false,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            face_down_profile: None,
            enters_modified_if: None,
        }
    }

    fn emitted_clause(
        builder: &mut ClauseIrBuilder,
        source: &str,
        effect: Effect,
        boundary: Option<ClauseBoundary>,
    ) {
        builder
            .clause(
                source,
                parsed_clause(effect),
                boundary,
                ClauseDisposition::Emit {
                    followup: None,
                    intrinsic: None,
                },
            )
            .push();
    }

    // Helper, sited beside the existing `emitted_clause` which cannot be
    // reused because it exposes no `repeat_for` / delayed setters.
    fn distributive_rider_clause(
        fragment: &str,
        repeat_for: Option<QuantityExpr>,
        delayed: Option<DelayedTriggerCondition>,
        prefix_delayed: Option<DelayedTriggerCondition>,
    ) -> ClauseIr {
        // Pass a chain text CONTAINING the fragment so `locate` resolves an
        // honest span. `locate` falls back to a zero-width span rather than
        // panicking when the fragment is not found, and
        // `allocate_with_span(span, Some(&self.source_text))` carries the
        // verbatim fragment either way, so this is about span honesty, not
        // safety.
        let mut builder = ClauseIrBuilder::new(fragment);
        builder
            .clause(
                fragment,
                parsed_clause(shuffle_effect()), // effect is irrelevant: the
                Some(ClauseBoundary::Sentence),  // predicate is Effect-blind
                ClauseDisposition::Emit {
                    followup: None,
                    intrinsic: None,
                },
            )
            .repeat_for(repeat_for.map(RepeatCount::sequential))
            .delayed_condition(delayed)
            .prefix_delayed_condition(prefix_delayed)
            .push();
        builder.finish().pop().expect("one clause pushed")
    }

    /// CR 615.5 + CR 603.7a: each conjunct of `is_distributive_prevented_this_way_rider`
    /// is load-bearing. Row (a) is the paired positive reach-guard for (b)-(d)
    /// and (c2)-(c5): every refusing row differs from a TRUE baseline in
    /// exactly one field, so each row discriminates its own conjunct rather
    /// than passing for any input. The DELAYED conjunct has no discriminating
    /// card in the corpus; this is the only place it is pinned. Row (b2) pins
    /// the SHAPE conjunct's specificity — that it reads `EventContextAmount`,
    /// not merely that a `repeat_for` is present. Rows (c2)-(c5) (#8849) pin
    /// the head-anchored TEXTUAL binding: (c2) MIXED ANAPHOR isolates the
    /// binding itself, (c3) POSITION isolates head-anchoring, (c4) DIVISOR
    /// isolates the numeral gate (fail-closed insurance, unreachable through
    /// the real parser today — §P8), and (c5) BARE NUMERAL pins that the
    /// accepted language equals the `repeat_for` producer's (M-9).
    #[test]
    fn distributive_prevented_this_way_rider_conjuncts_are_each_load_bearing() {
        let event_amount = || QuantityExpr::Ref {
            qty: QuantityRef::EventContextAmount,
        };
        let end_step = || DelayedTriggerCondition::AtNextPhase { phase: Phase::End };
        const WITH: &str = "for each 1 damage prevented this way, create a token";
        const WITHOUT: &str = "for each card drawn this way, discard a card";

        // (a) baseline — all three conjuncts hold.
        assert!(
            is_distributive_prevented_this_way_rider(&distributive_rider_clause(
                WITH,
                Some(event_amount()),
                None,
                None
            )),
            "baseline must fold; if this fails the negative rows below prove nothing"
        );

        // (b) not-SHAPE — no clause-level distributive quantifier (Reverse
        // Damage's shape).
        assert!(!is_distributive_prevented_this_way_rider(
            &distributive_rider_clause(WITH, None, None, None)
        ));

        // (b2) not-SHAPE, specificity — a clause-level `repeat_for` that is
        // present but does NOT read the event amount ("do this twice"). Without
        // this row, weakening conjunct 1 to `repeat_for.is_some()` would keep
        // the whole table green, so this is what pins `any_ref(…
        // EventContextAmount)` rather than mere presence.
        assert!(!is_distributive_prevented_this_way_rider(
            &distributive_rider_clause(WITH, Some(QuantityExpr::Fixed { value: 2 }), None, None)
        ));

        // (c) not-TEXTUAL — the anaphor names a DRAW, not a prevention (Read
        // the Runes' grammar). The only test that reaches this conjunct,
        // because the caller's `PreventDamage` guard short-circuits the real
        // card.
        assert!(!is_distributive_prevented_this_way_rider(
            &distributive_rider_clause(WITHOUT, Some(event_amount()), None, None)
        ));

        // (d) not-DELAYED — both carriers, CR 603.7a (Sacred Boon / Scars of
        // the Veteran).
        assert!(!is_distributive_prevented_this_way_rider(
            &distributive_rider_clause(WITH, Some(event_amount()), Some(end_step()), None)
        ));
        assert!(!is_distributive_prevented_this_way_rider(
            &distributive_rider_clause(WITH, Some(event_amount()), None, Some(end_step()))
        ));

        // (c2) MIXED ANAPHOR (#8849) — isolates conjunct 2's new BINDING (not
        // mere co-occurrence): the leading quantifier names a DRAW, but the
        // clause ALSO mentions "prevented this way" later. Green only with
        // the head-anchored binding; under the old position-agnostic scan
        // this was `true`.
        assert!(!is_distributive_prevented_this_way_rider(&distributive_rider_clause(
            "for each card drawn this way, you gain life equal to the damage prevented this way",
            Some(event_amount()),
            None,
            None
        )));

        // (c3) POSITION (#8849) — isolates conjunct 2's head-anchoring: the
        // phrase is present but not at the head of the clause (Immortal
        // Coil's printed order).
        assert!(!is_distributive_prevented_this_way_rider(
            &distributive_rider_clause(
                "exile a card from your graveyard for each 1 damage prevented this way",
                Some(event_amount()),
                None,
                None
            )
        ));

        // (c4) DIVISOR, CR 615.5 (#8849) — isolates conjunct 2's numeral gate.
        // UNREACHABLE THROUGH THE REAL PARSER TODAY (§P8 of the plan):
        // `oracle_quantity::parse_for_each_clause` lowers only "1 damage
        // prevented this way" and "damage prevented this way", so a real
        // "for each 2 …" clause gets `repeat_for: None` and conjunct 1
        // refuses it first. This row is fail-closed insurance for the day
        // that producer is widened, pinned only at the predicate level.
        assert!(!is_distributive_prevented_this_way_rider(
            &distributive_rider_clause(
                "for each 2 damage prevented this way, create a token",
                Some(event_amount()),
                None,
                None
            )
        ));

        // (c5) BARE NUMERAL (#8849, M-9) — the accepted language equals the
        // `repeat_for` producer's: a bare "damage prevented this way" (no
        // numeral) must still fold.
        assert!(is_distributive_prevented_this_way_rider(
            &distributive_rider_clause(
                "for each damage prevented this way, create a token",
                Some(event_amount()),
                None,
                None
            )
        ));
    }

    fn chain_ir(clauses: Vec<ClauseIr>, kind: AbilityKind) -> EffectChainIr {
        EffectChainIr {
            clauses,
            kind,
            continuation_kind: None,
            player_scope_rewrite: PlayerScopeRewrite::Apply,
            chain_rounding: None,
            actor: None,
            in_trigger: false,
            repeat_until: None,
            injected_color_choice: InjectedColorChoice::Permitted,
        }
    }

    fn choice_effect(choice_type: ChoiceType) -> Effect {
        Effect::Choose {
            choice_type,
            chooser: ControllerRef::You,
            persist: false,
            selection: TargetSelectionMode::Chosen,
        }
    }

    fn number_choice() -> Effect {
        choice_effect(ChoiceType::NumberRange {
            min: 1,
            max: Some(5),
            distinctness: NumberDistinctness::Repeatable,
        })
    }

    fn chosen_ref(aggregate: AggregateFunction) -> QuantityRef {
        QuantityRef::PlayerChosenNumber {
            player: PlayerScope::AllPlayers {
                aggregate,
                exclude: None,
            },
        }
    }

    fn opponent_choice(aggregate: AggregateFunction, comparator: Comparator) -> Effect {
        choice_effect(ChoiceType::Opponent {
            restriction: Some(Box::new(PlayerFilter::PlayerAttribute {
                relation: PlayerRelation::Opponent,
                attr: Box::new(QuantityRef::PlayerChosenNumber {
                    player: PlayerScope::ScopedPlayer,
                }),
                comparator,
                value: Box::new(QuantityExpr::Ref {
                    qty: chosen_ref(aggregate),
                }),
            })),
            distinctness: PlayerChoiceDistinctness::Independent,
        })
    }

    fn flip_reader() -> Effect {
        Effect::FlipCoins {
            flips: CoinFlipRun::Exactly {
                count: QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount,
                },
                call: CoinFlipCall::Called,
            },
            win_effect: None,
            lose_effect: None,
            flipper: TargetFilter::Controller,
        }
    }

    fn choice_reader(index: u8) -> Effect {
        Effect::GainLife {
            amount: QuantityExpr::Ref {
                qty: QuantityRef::EventContextAmount,
            },
            player: TargetFilter::Typed(TypedFilter {
                controller: Some(ControllerRef::ChosenPlayer { index }),
                ..Default::default()
            }),
        }
    }

    #[test]
    fn chosen_number_ordinal_precedes_adjacent_range_fallback() {
        for (index, expected) in [(0, AggregateFunction::Min), (1, AggregateFunction::Max)] {
            let mut builder = ClauseIrBuilder::new("choice");
            for effect in [
                opponent_choice(AggregateFunction::Min, Comparator::EQ),
                number_choice(),
                choice_reader(index),
            ] {
                emitted_clause(
                    &mut builder,
                    "choice",
                    effect,
                    Some(ClauseBoundary::Sentence),
                );
            }
            let root = assemble_effect_chain(&chain_ir(builder.finish(), AbilityKind::Spell));
            let nodes: Vec<_> =
                std::iter::successors(Some(&root), |node| node.sub_ability.as_deref()).collect();
            assert!(matches!(
                &*nodes[0].effect,
                Effect::Choose {
                    choice_type: ChoiceType::Opponent { .. },
                    ..
                }
            ));
            assert!(matches!(
                &*nodes[1].effect,
                Effect::Choose {
                    choice_type: ChoiceType::NumberRange { .. },
                    ..
                }
            ));
            assert_eq!(
                *nodes[2].effect,
                Effect::GainLife {
                    amount: QuantityExpr::Ref {
                        qty: chosen_ref(expected)
                    },
                    player: TargetFilter::Typed(TypedFilter {
                        controller: Some(ControllerRef::ChosenPlayer { index }),
                        ..Default::default()
                    }),
                }
            );
        }
    }

    #[test]
    fn chosen_player_ordinals_include_unrestricted_choices_in_assembly() {
        for (index, expected) in [
            (0, None),
            (1, Some(AggregateFunction::Min)),
            (2, None),
            (3, Some(AggregateFunction::Max)),
            (4, None),
        ] {
            let mut builder = ClauseIrBuilder::new("choice reader");
            for effect in [
                choice_effect(ChoiceType::Player {
                    distinctness: PlayerChoiceDistinctness::Independent,
                }),
                opponent_choice(AggregateFunction::Min, Comparator::EQ),
                shuffle_effect(),
                choice_effect(ChoiceType::Opponent {
                    restriction: None,
                    distinctness: PlayerChoiceDistinctness::Independent,
                }),
                opponent_choice(AggregateFunction::Max, Comparator::EQ),
                choice_reader(index),
            ] {
                emitted_clause(
                    &mut builder,
                    "choice",
                    effect,
                    Some(ClauseBoundary::Sentence),
                );
            }
            let root = assemble_effect_chain(&chain_ir(builder.finish(), AbilityKind::Spell));
            let nodes: Vec<_> =
                std::iter::successors(Some(&root), |node| node.sub_ability.as_deref()).collect();
            assert_eq!(nodes.len(), 6);
            assert!(matches!(
                &*nodes[1].effect,
                Effect::Choose {
                    choice_type: ChoiceType::Opponent {
                        restriction: Some(_),
                        ..
                    },
                    ..
                }
            ));
            assert!(matches!(
                &*nodes[4].effect,
                Effect::Choose {
                    choice_type: ChoiceType::Opponent {
                        restriction: Some(_),
                        ..
                    },
                    ..
                }
            ));
            let Effect::GainLife { amount, player } = &*nodes[5].effect else {
                panic!("reader must remain live")
            };
            let Effect::GainLife {
                player: expected_player,
                ..
            } = choice_reader(index)
            else {
                unreachable!()
            };
            assert_eq!(*player, expected_player);
            assert_eq!(
                *amount,
                QuantityExpr::Ref {
                    qty: expected.map_or(QuantityRef::EventContextAmount, chosen_ref)
                }
            );
        }
    }

    #[test]
    fn choice_registry_tracks_holes_and_live_identity() {
        let mut defs: Vec<_> = [
            choice_effect(ChoiceType::Player {
                distinctness: PlayerChoiceDistinctness::Independent,
            }),
            opponent_choice(AggregateFunction::Min, Comparator::EQ),
            opponent_choice(AggregateFunction::Max, Comparator::EQ),
        ]
        .into_iter()
        .map(|effect| AbilityDefinition::new(AbilityKind::Spell, effect))
        .collect();
        let mut env = AssemblyEnv::default();
        env.observe(&defs, None, NodeRole::Primary);
        assert!(env
            .chosen_number(ChosenNumberUse::ChosenPlayer(0))
            .is_none());
        assert_eq!(
            env.chosen_number(ChosenNumberUse::ChosenPlayer(1)),
            Some(chosen_ref(AggregateFunction::Min))
        );
        assert_eq!(
            env.chosen_number(ChosenNumberUse::ChosenPlayer(2)),
            Some(chosen_ref(AggregateFunction::Max))
        );
        let id = env.arena.remove_at(1);
        let removed = defs.remove(1);
        let parent = env.arena.id_at(0).unwrap();
        defs[0].sub_ability = Some(Box::new(removed));
        env.arena.absorb(id, parent);
        env.observe(&defs, None, NodeRole::Primary);
        env.arena.assert_mirrors(&defs);
        assert_eq!(
            env.chosen_number(ChosenNumberUse::ChosenPlayer(1)),
            Some(chosen_ref(AggregateFunction::Max))
        );
    }

    #[test]
    fn reinstated_choice_keeps_identity_at_its_new_ordinal() {
        let mut defs: Vec<_> = [
            opponent_choice(AggregateFunction::Min, Comparator::EQ),
            opponent_choice(AggregateFunction::Max, Comparator::EQ),
        ]
        .into_iter()
        .map(|effect| AbilityDefinition::new(AbilityKind::Spell, effect))
        .collect();
        let mut env = AssemblyEnv::default();
        env.observe(&defs, None, NodeRole::Primary);
        let id = env.arena.remove_at(0);
        let moved = defs.remove(0);
        defs.push(moved);
        env.arena.reinstate(id);
        env.observe(&defs, None, NodeRole::Primary);
        env.arena.assert_mirrors(&defs);
        assert_eq!(env.arena.id_at(1), Some(id));
        assert_eq!(
            env.chosen_number(ChosenNumberUse::ChosenPlayer(0)),
            Some(chosen_ref(AggregateFunction::Max))
        );
        assert_eq!(
            env.chosen_number(ChosenNumberUse::ChosenPlayer(1)),
            Some(chosen_ref(AggregateFunction::Min))
        );
    }

    #[test]
    fn lone_range_requires_unique_live_adjacent_eligible_choice() {
        let make_def = |effect| AbilityDefinition::new(AbilityKind::Spell, effect);
        let mut env = AssemblyEnv::default();
        let mut defs = vec![make_def(number_choice())];
        env.observe(&defs, None, NodeRole::Primary);
        assert_eq!(
            env.chosen_number(ChosenNumberUse::LoneAdjacentRange),
            Some(chosen_ref(AggregateFunction::Max))
        );
        defs.push(make_def(shuffle_effect()));
        env.observe(&defs, None, NodeRole::Primary);
        assert!(env
            .chosen_number(ChosenNumberUse::LoneAdjacentRange)
            .is_none());
        let tail = env.arena.remove_at(1);
        let removed = defs.remove(1);
        defs[0].sub_ability = Some(Box::new(removed));
        env.arena.absorb(tail, env.arena.id_at(0).unwrap());
        env.observe(&defs, None, NodeRole::Primary);
        defs.push(make_def(number_choice()));
        env.observe(&defs, None, NodeRole::Primary);
        assert!(env
            .chosen_number(ChosenNumberUse::LoneAdjacentRange)
            .is_none());
        defs[0].player_scope = Some(PlayerFilter::Controller);
        env.observe(&defs, None, NodeRole::Primary);
        assert!(env
            .chosen_number(ChosenNumberUse::LoneAdjacentRange)
            .is_none());
        let first = env.arena.remove_at(0);
        let removed = defs.remove(0);
        let survivor = env.arena.id_at(0).unwrap();
        defs[0].sub_ability = Some(Box::new(removed));
        env.arena.absorb(first, survivor);
        env.observe(&defs, None, NodeRole::Primary);
        env.arena.assert_mirrors(&defs);
        assert_eq!(
            env.chosen_number(ChosenNumberUse::LoneAdjacentRange),
            Some(chosen_ref(AggregateFunction::Max))
        );
        defs[0].repeat_for = Some(QuantityExpr::Fixed { value: 2 });
        env.observe(&defs, None, NodeRole::Primary);
        assert!(env
            .chosen_number(ChosenNumberUse::LoneAdjacentRange)
            .is_none());
    }

    #[test]
    fn continuation_where_x_refreshes_choice_proof() {
        for followup in [false, true] {
            for rewrite in [false, true] {
                let mut builder = ClauseIrBuilder::new("choice continuation reader");
                builder
                    .clause(
                        "choice",
                        parsed_clause(opponent_choice(AggregateFunction::Min, Comparator::EQ)),
                        Some(ClauseBoundary::Sentence),
                        ClauseDisposition::Emit {
                            followup: None,
                            intrinsic: None,
                        },
                    )
                    .condition(Some(AbilityCondition::QuantityCheck {
                        lhs: QuantityExpr::Ref {
                            qty: QuantityRef::Variable { name: "X".into() },
                        },
                        comparator: Comparator::GE,
                        rhs: QuantityExpr::Fixed { value: 1 },
                    }))
                    .push();
                let continuation = Some(ContinuationAst::SelfCostKeywordCostClarification);
                let expression = rewrite.then(|| "an unsupported quantity".to_string());
                if !followup {
                    builder
                        .clause(
                            "continuation",
                            parsed_clause(shuffle_effect()),
                            Some(ClauseBoundary::Sentence),
                            ClauseDisposition::Continue {
                                continuation: continuation.clone(),
                            },
                        )
                        .where_x_expression(expression.clone())
                        .push();
                }
                builder
                    .clause(
                        "reader",
                        parsed_clause(choice_reader(0)),
                        None,
                        ClauseDisposition::Emit {
                            followup: if followup { continuation } else { None },
                            intrinsic: None,
                        },
                    )
                    .where_x_expression(if followup { expression } else { None })
                    .push();
                let root = assemble_effect_chain(&chain_ir(builder.finish(), AbilityKind::Spell));
                let reader = root.sub_ability.as_deref().expect("reader remains live");
                if rewrite {
                    assert!(
                        matches!(&*root.effect, Effect::Unimplemented { name, .. } if name == "where_x_binding")
                    );
                } else {
                    assert!(matches!(
                        &*root.effect,
                        Effect::Choose {
                            choice_type: ChoiceType::Opponent { .. },
                            ..
                        }
                    ));
                }
                let Effect::GainLife { amount, player } = &*reader.effect else {
                    panic!("reader must remain GainLife")
                };
                let Effect::GainLife {
                    player: expected_player,
                    ..
                } = choice_reader(0)
                else {
                    unreachable!()
                };
                assert_eq!(*player, expected_player);
                assert_eq!(
                    *amount,
                    QuantityExpr::Ref {
                        qty: if rewrite {
                            QuantityRef::EventContextAmount
                        } else {
                            chosen_ref(AggregateFunction::Min)
                        }
                    }
                );
            }
        }
    }

    #[test]
    fn player_choice_guards_preserve_unproved_amounts() {
        let mut bad_attr = opponent_choice(AggregateFunction::Min, Comparator::EQ);
        let Effect::Choose {
            choice_type:
                ChoiceType::Opponent {
                    restriction: Some(filter),
                    ..
                },
            ..
        } = &mut bad_attr
        else {
            unreachable!()
        };
        let PlayerFilter::PlayerAttribute { attr, .. } = filter.as_mut() else {
            unreachable!()
        };
        **attr = QuantityRef::EventContextAmount;
        let mut bad_rhs = opponent_choice(AggregateFunction::Min, Comparator::EQ);
        let Effect::Choose {
            choice_type:
                ChoiceType::Opponent {
                    restriction: Some(filter),
                    ..
                },
            ..
        } = &mut bad_rhs
        else {
            unreachable!()
        };
        let PlayerFilter::PlayerAttribute { value, .. } = filter.as_mut() else {
            unreachable!()
        };
        **value = QuantityExpr::Fixed { value: 1 };
        let mut excluded = opponent_choice(AggregateFunction::Min, Comparator::EQ);
        let Effect::Choose {
            choice_type:
                ChoiceType::Opponent {
                    restriction: Some(filter),
                    ..
                },
            ..
        } = &mut excluded
        else {
            unreachable!()
        };
        let PlayerFilter::PlayerAttribute { value, .. } = filter.as_mut() else {
            unreachable!()
        };
        **value = QuantityExpr::Ref {
            qty: QuantityRef::PlayerChosenNumber {
                player: PlayerScope::AllPlayers {
                    aggregate: AggregateFunction::Min,
                    exclude: Some(Box::new(PlayerScope::Controller)),
                },
            },
        };
        for bad in [
            choice_effect(ChoiceType::Player {
                distinctness: PlayerChoiceDistinctness::Independent,
            }),
            choice_effect(ChoiceType::Opponent {
                restriction: None,
                distinctness: PlayerChoiceDistinctness::Independent,
            }),
            opponent_choice(AggregateFunction::Min, Comparator::NE),
            bad_attr,
            bad_rhs,
            excluded,
        ] {
            let defs = vec![
                AbilityDefinition::new(AbilityKind::Spell, bad),
                AbilityDefinition::new(
                    AbilityKind::Spell,
                    opponent_choice(AggregateFunction::Max, Comparator::EQ),
                ),
            ];
            let mut env = AssemblyEnv::default();
            env.observe(&defs, None, NodeRole::Primary);
            assert_eq!(
                env.chosen_number(ChosenNumberUse::ChosenPlayer(1)),
                Some(chosen_ref(AggregateFunction::Max))
            );
            for index in [0, 2] {
                let mut reader = AbilityDefinition::new(AbilityKind::Spell, choice_reader(index));
                let expected = reader.effect.clone();
                bind_chosen_number_anaphor(&mut reader, &env);
                assert_eq!(reader.effect, expected);
            }
            let mut fixed = AbilityDefinition::new(AbilityKind::Spell, choice_reader(1));
            if let Effect::GainLife { amount, .. } = fixed.effect.as_mut() {
                *amount = QuantityExpr::Fixed { value: 7 };
            }
            let expected = fixed.effect.clone();
            bind_chosen_number_anaphor(&mut fixed, &env);
            assert_eq!(fixed.effect, expected);
        }
    }

    #[test]
    fn number_range_binds_flip_count_in_assembly_only_when_adjacent_and_unique() {
        for (choices, expected) in [
            (vec![number_choice()], Some(AggregateFunction::Max)),
            (
                vec![
                    choice_effect(ChoiceType::Player {
                        distinctness: PlayerChoiceDistinctness::Independent,
                    }),
                    number_choice(),
                ],
                Some(AggregateFunction::Max),
            ),
            (vec![number_choice(), number_choice()], None),
            (vec![number_choice(), shuffle_effect()], None),
            (vec![], None),
        ] {
            let mut builder = ClauseIrBuilder::new("choice flip");
            for effect in &choices {
                emitted_clause(
                    &mut builder,
                    "choice",
                    effect.clone(),
                    Some(ClauseBoundary::Sentence),
                );
            }
            emitted_clause(&mut builder, "flip", flip_reader(), None);
            let root = assemble_effect_chain(&chain_ir(builder.finish(), AbilityKind::Spell));
            let nodes: Vec<_> =
                std::iter::successors(Some(&root), |node| node.sub_ability.as_deref()).collect();
            assert_eq!(nodes.len(), choices.len() + 1);
            for (node, mut effect) in nodes.iter().zip(choices) {
                if let Effect::Choose {
                    choice_type: ChoiceType::NumberRange { .. },
                    persist,
                    ..
                } = &mut effect
                {
                    *persist = expected.is_some();
                }
                assert_eq!(*node.effect, effect);
            }
            let Effect::FlipCoins {
                flips: CoinFlipRun::Exactly { count, .. },
                ..
            } = &*nodes.last().unwrap().effect
            else {
                panic!("flip must remain live")
            };
            assert_eq!(
                *count,
                QuantityExpr::Ref {
                    qty: expected.map_or(QuantityRef::EventContextAmount, chosen_ref)
                }
            );
        }
    }

    #[test]
    fn earlier_scoped_or_repeated_number_still_prevents_lone_range_binding() {
        for repeated in [false, true] {
            for second_choice in [false, true] {
                let mut builder = ClauseIrBuilder::new("first second flip");
                builder
                    .clause(
                        "first",
                        parsed_clause(number_choice()),
                        Some(ClauseBoundary::Sentence),
                        ClauseDisposition::Emit {
                            followup: None,
                            intrinsic: None,
                        },
                    )
                    .player_scope((!repeated).then_some(PlayerFilter::Controller))
                    .repeat_for(
                        repeated.then(|| RepeatCount::sequential(QuantityExpr::Fixed { value: 2 })),
                    )
                    .push();
                if second_choice {
                    emitted_clause(
                        &mut builder,
                        "second",
                        number_choice(),
                        Some(ClauseBoundary::Sentence),
                    );
                }
                emitted_clause(&mut builder, "flip", flip_reader(), None);
                let root = assemble_effect_chain(&chain_ir(builder.finish(), AbilityKind::Spell));
                let nodes: Vec<_> =
                    std::iter::successors(Some(&root), |node| node.sub_ability.as_deref())
                        .collect();
                assert_eq!(nodes.len(), usize::from(second_choice) + 2);
                for node in &nodes[..nodes.len() - 1] {
                    assert_eq!(*node.effect, number_choice());
                }
                assert_eq!(
                    root.player_scope,
                    (!repeated).then_some(PlayerFilter::Controller)
                );
                assert_eq!(
                    root.repeat_for,
                    repeated.then_some(QuantityExpr::Fixed { value: 2 })
                );
                if second_choice {
                    assert!(nodes[1].player_scope.is_none());
                    assert!(nodes[1].repeat_for.is_none());
                }
                assert_eq!(*nodes.last().unwrap().effect, flip_reader());
            }
        }
    }

    #[test]
    fn continuation_rebinds_repeated_choice_in_place_without_registering_proof() {
        let mut defs = vec![AbilityDefinition::new(AbilityKind::Spell, number_choice())];
        let mut env = AssemblyEnv::default();
        env.observe(&defs, None, NodeRole::Primary);
        assert_eq!(
            env.chosen_number(ChosenNumberUse::LoneAdjacentRange),
            Some(chosen_ref(AggregateFunction::Max))
        );
        defs[0].repeat_for = Some(QuantityExpr::Ref {
            qty: QuantityRef::Variable { name: "X".into() },
        });
        env.observe(&defs, None, NodeRole::Primary);
        let id = env.arena.id_at(0).unwrap();
        assert!(env
            .chosen_number(ChosenNumberUse::LoneAdjacentRange)
            .is_none());
        env.observe_continuation(&mut defs, WhereXBinding::bare(Some("the result")));
        env.arena.assert_mirrors(&defs);
        assert_eq!(env.arena.id_at(0), Some(id));
        assert!(matches!(
            &*defs[0].effect,
            Effect::Choose {
                choice_type: ChoiceType::NumberRange { .. },
                ..
            }
        ));
        assert_eq!(
            defs[0].repeat_for,
            Some(QuantityExpr::Ref {
                qty: QuantityRef::EventContextAmount
            })
        );
        assert_eq!(env.number_ranges.len(), 1);
        assert_eq!(env.number_ranges[0].id, id);
        assert!(env
            .chosen_number(ChosenNumberUse::LoneAdjacentRange)
            .is_none());
        let mut reader = AbilityDefinition::new(AbilityKind::Spell, flip_reader());
        bind_lone_chosen_number(&mut reader, &env);
        assert_eq!(*reader.effect, flip_reader());
    }

    #[test]
    fn intrinsic_where_x_rewrites_appended_counter_before_next_reader() {
        let token_ir = parse_effect_chain_ir(
            "Create a 1/1 green Insect creature token.",
            AbilityKind::Spell,
            &mut Default::default(),
        );
        let token = token_ir.clauses[0].parsed.effect.clone();
        assert!(matches!(token, Effect::Token { .. }));
        for rewrite in [false, true] {
            let mut builder = ClauseIrBuilder::new("choice token reader");
            emitted_clause(
                &mut builder,
                "choice",
                opponent_choice(AggregateFunction::Min, Comparator::EQ),
                Some(ClauseBoundary::Sentence),
            );
            builder
                .clause(
                    "token",
                    parsed_clause(token.clone()),
                    Some(ClauseBoundary::Sentence),
                    ClauseDisposition::Emit {
                        followup: None,
                        intrinsic: Some(ContinuationAst::TokenEntersWithCounters {
                            counter_type: CounterType::Plus1Plus1,
                            count: QuantityExpr::Ref {
                                qty: QuantityRef::Variable { name: "X".into() },
                            },
                        }),
                    },
                )
                .where_x_expression(rewrite.then(|| "an unsupported quantity".to_string()))
                .push();
            emitted_clause(&mut builder, "reader", choice_reader(0), None);
            let root = assemble_effect_chain(&chain_ir(builder.finish(), AbilityKind::Spell));
            assert!(matches!(
                &*root.effect,
                Effect::Choose {
                    choice_type: ChoiceType::Opponent { .. },
                    ..
                }
            ));
            let token_node = root.sub_ability.as_deref().unwrap();
            if rewrite {
                assert!(
                    matches!(&*token_node.effect, Effect::Unimplemented { name, .. } if name == "where_x_binding")
                );
            } else {
                let Effect::Token {
                    enter_with_counters,
                    ..
                } = &*token_node.effect
                else {
                    panic!("token must remain live")
                };
                assert_eq!(
                    enter_with_counters,
                    &vec![(
                        CounterType::Plus1Plus1,
                        QuantityExpr::Ref {
                            qty: QuantityRef::Variable { name: "X".into() }
                        }
                    )]
                );
            }
            let reader = token_node.sub_ability.as_deref().unwrap();
            let Effect::GainLife { amount, player } = &*reader.effect else {
                panic!("reader must remain live")
            };
            let Effect::GainLife {
                player: expected, ..
            } = choice_reader(0)
            else {
                unreachable!()
            };
            assert_eq!(*player, expected);
            assert_eq!(
                *amount,
                QuantityExpr::Ref {
                    qty: chosen_ref(AggregateFunction::Min)
                }
            );
        }
    }

    fn chain_len(def: &AbilityDefinition) -> usize {
        1 + def.sub_ability.as_deref().map_or(0, chain_len)
    }

    /// CR 608.2d + CR 101.4 + CR 603.7: a delayed "any opponent may" permission
    /// keeps `optional` AND `optional_for` TOGETHER on the payload.
    ///
    /// This drives `assemble_effect_chain` directly, which is the only way to
    /// reach the branch: `clause_shell`'s opponent-may peel drops its scope
    /// before assembly on the delayed path, so no Oracle text produces the shape
    /// (measured: zero corpus delayed payloads carry `optional_for`). The
    /// runtime half — that the payload's shape then fans out in APNAP order at
    /// the delayed trigger — is pinned by
    /// `a_delayed_any_opponent_permission_fans_out_in_apnap_order_at_the_delayed_trigger`
    /// in `tests/integration/subject_anchored_optional_announcer.rs`.
    ///
    /// Reverting the `carries_delayed_fanout` guard flips `optional` onto the
    /// wrapper and empties the payload's scope, failing both halves below.
    #[test]
    fn a_delayed_fanout_permission_keeps_optional_and_optional_for_on_the_payload() {
        use crate::types::ability::OpponentMayScope;
        let mut builder = ClauseIrBuilder::new("any opponent may shuffle at the next end step");
        builder
            .clause(
                "any opponent may shuffle at the next end step",
                parsed_clause(shuffle_effect()),
                Some(ClauseBoundary::Sentence),
                ClauseDisposition::Emit {
                    followup: None,
                    intrinsic: None,
                },
            )
            .is_optional(true)
            .opponent_may_scope(Some(OpponentMayScope::AnyOpponent))
            .delayed_condition(Some(DelayedTriggerCondition::AtNextPhase {
                phase: Phase::End,
            }))
            .push();
        let assembled = assemble_effect_chain(&chain_ir(builder.finish(), AbilityKind::Spell));

        // Reach-guard: we really are looking at the delayed wrapper.
        let Effect::CreateDelayedTrigger {
            effect: payload, ..
        } = &*assembled.effect
        else {
            panic!(
                "reach-guard: the clause must assemble to a CreateDelayedTrigger, got {:?}",
                assembled.effect
            );
        };

        assert!(
            payload.optional,
            "CR 608.2d + CR 101.4: the permission's gate stays on the payload — lifting it \
             to the wrapper fires the APNAP cascade when the CREATING clause resolves, not \
             at the delayed trigger (CR 603.7 + CR 608.2d)"
        );
        assert_eq!(
            payload.optional_for,
            Some(OpponentMayScope::AnyOpponent),
            "CR 101.4: the scope stays with the gate it belongs to"
        );
        assert!(
            !assembled.optional,
            "the wrapper must NOT carry the permission's gate"
        );
        assert_eq!(
            assembled.optional_for, None,
            "the wrapper must NOT carry the permission's scope"
        );
        assert_eq!(
            payload.optional_player, None,
            "CR 608.2d: a fan-out permission names its own seats; no subject stamp is added"
        );
    }

    fn first_delayed_after(def: &AbilityDefinition) -> &AbilityDefinition {
        let mut current = def.sub_ability.as_deref();
        while let Some(candidate) = current {
            if matches!(*candidate.effect, Effect::CreateDelayedTrigger { .. }) {
                return candidate;
            }
            current = candidate.sub_ability.as_deref();
        }
        panic!("expected a second delayed trigger in the assembled top-level chain")
    }

    fn delayed_payload_origin(def: &AbilityDefinition) -> Option<Zone> {
        let Effect::CreateDelayedTrigger { effect, .. } = &*def.effect else {
            panic!("expected delayed trigger, got {:?}", def.effect);
        };
        let Effect::ChangeZone { origin, .. } = &*effect.effect else {
            panic!(
                "expected delayed payload ChangeZone, got {:?}",
                effect.effect
            );
        };
        *origin
    }

    #[test]
    fn delayed_payload_tree_walk_finds_only_members() {
        let inner = AbilityDefinition::new(AbilityKind::Spell, shuffle_effect());
        let payload = AbilityDefinition::new(AbilityKind::Spell, replacement_shield_effect())
            .sub_ability(inner);
        let outer = delayed_trigger(payload);
        let absent = AbilityDefinition::new(AbilityKind::Spell, shuffle_effect());
        let Effect::CreateDelayedTrigger { effect, .. } = &*outer.effect else {
            unreachable!("delayed_trigger always constructs a delayed trigger");
        };
        let contained = effect
            .sub_ability
            .as_deref()
            .expect("the payload construction must retain its nested definition");

        assert!(
            def_tree_contains(&outer, def_witness(contained)),
            "T-DTC: the CreateDelayedTrigger payload is a definition-tree slot"
        );
        assert!(
            !def_tree_contains(&outer, def_witness(&absent)),
            "T-DTC negative: the widened walk must still discriminate non-members"
        );
    }

    #[test]
    fn relocation_antecedent_refuses_hostile_shapes_and_accepts_the_valid_one() {
        let delayed = delayed_trigger(AbilityDefinition::new(AbilityKind::Spell, shuffle_effect()));
        let ordinary = AbilityDefinition::new(AbilityKind::Spell, shuffle_effect());
        let shield = AbilityDefinition::new(AbilityKind::Spell, replacement_shield_effect());

        assert_eq!(
            relocation_antecedent(std::slice::from_ref(&ordinary), 0, 1),
            None
        );
        assert_eq!(
            relocation_antecedent(std::slice::from_ref(&ordinary), 1, 1),
            None
        );
        assert_eq!(
            relocation_antecedent(std::slice::from_ref(&ordinary), 1, 2),
            None
        );
        assert_eq!(
            relocation_antecedent(&[shield, ordinary.clone()], 1, 2),
            None
        );
        assert_eq!(relocation_antecedent(&[delayed, ordinary], 1, 2), Some(0));
    }

    #[test]
    fn relocation_mover_refusal_is_lossless_and_valid_move_shrinks_the_range() {
        let shield = AbilityDefinition::new(AbilityKind::Spell, replacement_shield_effect());
        let ordinary = AbilityDefinition::new(AbilityKind::Spell, shuffle_effect());
        let mut refused_defs = vec![shield, ordinary];
        let before = refused_defs
            .iter()
            .map(|def| std::mem::discriminant(def.effect.as_ref()))
            .collect::<Vec<_>>();
        let mut refused_env = AssemblyEnv::default();
        refused_env
            .arena
            .sync_len(&refused_defs, None, NodeRole::Primary);

        assert!(!relocate_clause_defs_into_delayed_payload(
            &mut refused_defs,
            1,
            2,
            AbilityKind::Spell,
            &mut refused_env,
        ));
        assert_eq!(refused_defs.len(), 2);
        assert_eq!(
            refused_defs
                .iter()
                .map(|def| std::mem::discriminant(def.effect.as_ref()))
                .collect::<Vec<_>>(),
            before,
            "T-AR2b: refusal leaves the effect sequence untouched"
        );

        let delayed = delayed_trigger(AbilityDefinition::new(AbilityKind::Spell, shuffle_effect()));
        let continuation = AbilityDefinition::new(AbilityKind::Activated, shuffle_effect());
        let mut accepted_defs = vec![delayed, continuation];
        let mut accepted_env = AssemblyEnv::default();
        accepted_env
            .arena
            .sync_len(&accepted_defs, None, NodeRole::Primary);

        assert!(relocate_clause_defs_into_delayed_payload(
            &mut accepted_defs,
            1,
            2,
            AbilityKind::Spell,
            &mut accepted_env,
        ));
        assert_eq!(accepted_defs.len(), 1);
    }

    #[test]
    #[should_panic(expected = "delayed-payload relocation refused")]
    fn relocation_driver_reports_registry_assembly_divergence() {
        let mut builder = ClauseIrBuilder::new("shield. shuffle");
        emitted_clause(
            &mut builder,
            "shield",
            replacement_shield_effect(),
            Some(ClauseBoundary::Sentence),
        );
        emitted_clause(&mut builder, "shuffle", shuffle_effect(), None);
        let mut clauses = builder.finish();
        clauses[1].placement = ClausePlacement::NestedInDelayedPayload;

        let _ = assemble_effect_chain(&chain_ir(clauses, AbilityKind::Spell));
    }

    #[test]
    fn relocation_preserves_the_boundary_stamped_sub_link() {
        for (boundary, expected) in [
            (ClauseBoundary::Comma, SubAbilityLink::ContinuationStep),
            (ClauseBoundary::Sentence, SubAbilityLink::SequentialSibling),
        ] {
            let mut builder = ClauseIrBuilder::new("delay. shuffle");
            emitted_clause(
                &mut builder,
                "delay",
                delayed_trigger_effect(AbilityDefinition::new(
                    AbilityKind::Spell,
                    shuffle_effect(),
                )),
                Some(boundary),
            );
            emitted_clause(&mut builder, "shuffle", shuffle_effect(), None);
            let mut clauses = builder.finish();
            clauses[1].placement = ClausePlacement::NestedInDelayedPayload;

            let assembled = assemble_effect_chain(&chain_ir(clauses, AbilityKind::Spell));
            let Effect::CreateDelayedTrigger { effect, .. } = &*assembled.effect else {
                panic!(
                    "expected delayed-trigger wrapper, got {:?}",
                    assembled.effect
                );
            };
            let continuation = effect
                .sub_ability
                .as_deref()
                .expect("promoted clause must be appended to the payload chain");
            assert_eq!(continuation.sub_link, expected);
        }
    }

    fn origin_after_post_loop_relocation(
        second_effect: Effect,
        second_placement: ClausePlacement,
    ) -> Option<Zone> {
        let mut builder = ClauseIrBuilder::new("delay. second. return");
        emitted_clause(
            &mut builder,
            "delay",
            delayed_trigger_effect(AbilityDefinition::new(AbilityKind::Spell, shuffle_effect())),
            Some(ClauseBoundary::Sentence),
        );
        emitted_clause(
            &mut builder,
            "second",
            second_effect,
            Some(ClauseBoundary::Sentence),
        );
        builder
            .clause(
                "return",
                parsed_clause(zone_change(Zone::Battlefield, TargetFilter::ParentTarget)),
                None,
                ClauseDisposition::Emit {
                    followup: None,
                    intrinsic: None,
                },
            )
            .delayed_condition(Some(DelayedTriggerCondition::AtNextPhase {
                phase: Phase::End,
            }))
            .push();
        let mut clauses = builder.finish();
        clauses[1].placement = second_placement;

        let assembled = assemble_effect_chain(&chain_ir(clauses, AbilityKind::Spell));
        delayed_payload_origin(first_delayed_after(&assembled))
    }

    #[test]
    fn later_clause_binding_sees_the_unrelocated_definition() {
        let battlefield_move = zone_change(Zone::Battlefield, TargetFilter::ParentTarget);
        assert_eq!(
            origin_after_post_loop_relocation(
                battlefield_move.clone(),
                ClausePlacement::NestedInDelayedPayload,
            ),
            Some(Zone::Battlefield),
            "T-PLoc: post-loop relocation leaves the preceding zone move visible"
        );
        assert_eq!(
            origin_after_post_loop_relocation(battlefield_move, ClausePlacement::Sibling),
            Some(Zone::Battlefield),
            "T-PLoc control: the stamp depends on the prior zone move, not placement"
        );
        assert_eq!(
            origin_after_post_loop_relocation(
                shuffle_effect(),
                ClausePlacement::NestedInDelayedPayload
            ),
            None,
            "T-PLoc control: a non-zone predecessor must not receive a hard-coded origin"
        );
    }

    #[test]
    fn optional_decline_origin_requires_the_contiguous_same_referent_edges() {
        const BODY: &str = "Exile another target creature you control. You may return that card to the battlefield under its owner's control. If you don't, at the beginning of the next end step, return that card to the battlefield under its owner's control with a vigilance counter and a lifelink counter on it.";
        let parse = |text: &str| {
            parse_effect_chain_ir(text, AbilityKind::Activated, &mut ParseContext::default())
        };
        let ir = parse(BODY);
        assert_eq!(ir.clauses.len(), 3);
        let assembled = assemble_effect_chain(&ir);
        let optional = assembled.sub_ability.as_deref().expect("optional return");
        let installer = optional.sub_ability.as_deref().expect("decline installer");
        assert!(optional.optional && optional.forward_result);
        assert_eq!(installer.sub_link, SubAbilityLink::SequentialSibling);
        assert!(matches!(
            installer.condition.as_ref(),
            Some(AbilityCondition::Not { condition }) if matches!(
                condition.as_ref(), AbilityCondition::EffectOutcome {
                    signal: EffectOutcomeSignal::OptionalEffectPerformed
                }
            )
        ));
        assert_eq!(delayed_payload_origin(installer), Some(Zone::Exile));

        for changed in [
            BODY.replace(
                "Exile another target creature you control.",
                "Exile another target creature you control. Exile the top card of your library.",
            ),
            BODY.replacen(
                "return that card",
                "return target creature card from your graveyard",
                1,
            ),
        ] {
            let result = assemble_effect_chain(&parse(&changed));
            let mut node = Some(&result);
            let mut refused = false;
            while let Some(def) = node {
                refused |= matches!(
                    def.effect.as_ref(),
                    // allow-noncombinator: test assertion on the emitted diagnostic id.
                    Effect::Unimplemented { name, .. } if name == "unproved_optional_decline_return"
                );
                node = def.sub_ability.as_deref();
            }
            assert!(refused, "{changed}");
        }

        let mut explicit = ir;
        let changed = crate::types::ability_visit::effects_mut::visit_effect(
            &mut explicit.clauses[2].parsed.effect,
            &mut |effect: &mut Effect| {
                if let Effect::ChangeZone {
                    origin,
                    destination: Zone::Battlefield,
                    ..
                } = effect
                {
                    *origin = Some(Zone::Graveyard);
                    std::ops::ControlFlow::Break(())
                } else {
                    std::ops::ControlFlow::Continue(())
                }
            },
        );
        assert!(changed.is_break(), "expected delayed return operand");
        let result = assemble_effect_chain(&explicit);
        assert_eq!(
            delayed_payload_origin(
                result
                    .sub_ability
                    .as_deref()
                    .unwrap()
                    .sub_ability
                    .as_deref()
                    .unwrap()
            ),
            Some(Zone::Graveyard),
        );
    }

    #[test]
    fn codie_ranges_relocate_in_printed_order_and_shrink_by_two() {
        let text = "Add {W}{U}{B}{R}{G}. When you next cast a spell this turn, exile cards from the \
                    top of your library until you exile an instant or sorcery card with lesser mana \
                    value. Until end of turn, you may cast that card without paying its mana cost. Put \
                    each other card exiled this way on the bottom of your library in a random order.";
        let mut context = ParseContext::default();
        let ir = parse_effect_chain_ir(text, AbilityKind::Activated, &mut context);
        let sibling_count = chain_len(&assemble_effect_chain(&{
            let mut sibling = ir.clone();
            for clause in &mut sibling.clauses {
                clause.placement = ClausePlacement::Sibling;
            }
            sibling
        }));
        let assembled = assemble_effect_chain(&ir);
        let Effect::CreateDelayedTrigger { effect, .. } = &*assembled
            .sub_ability
            .as_deref()
            .expect("Codie's mana definition must lead to its delayed trigger")
            .effect
        else {
            panic!("Codie must install a delayed trigger");
        };

        assert_eq!(chain_len(&assembled), sibling_count - 2);
        assert_eq!(chain_len(effect), 3);
        assert!(matches!(*effect.effect, Effect::ExileFromTopUntil { .. }));
        assert!(matches!(
            effect.sub_ability.as_deref().map(|def| &*def.effect),
            Some(Effect::CastFromZone { .. })
        ));
        assert!(matches!(
            effect
                .sub_ability
                .as_deref()
                .and_then(|def| def.sub_ability.as_deref())
                .map(|def| &*def.effect),
            Some(Effect::PutAtLibraryPosition { .. })
        ));
    }

    /// The `(sub_link, sibling_condition)` stamp of every mana-spent-gated node
    /// in the first chain `text` parses to (a spell chain, else a trigger body).
    fn mana_spent_gated_stamps(
        text: &str,
        card_types: &[&str],
    ) -> Vec<(SubAbilityLink, SiblingCondition)> {
        let card_types: Vec<String> = card_types.iter().map(|t| t.to_string()).collect();
        let parsed = crate::parser::parse_oracle_text(text, "Gate Probe", &[], &card_types, &[]);
        let root = parsed
            .abilities
            .first()
            .or_else(|| {
                parsed
                    .triggers
                    .first()
                    .and_then(|trigger| trigger.execute.as_deref())
            })
            .unwrap_or_else(|| panic!("one chain expected: {text}"));
        let mut stamps = Vec::new();
        let mut node = Some(root);
        while let Some(def) = node {
            if def.condition.as_ref().is_some_and(is_mana_spent_gate) {
                stamps.push((def.sub_link, def.sibling_condition));
            }
            node = def.sub_ability.as_deref();
        }
        stamps
    }

    /// CR 608.2c + CR 601.2h: two clauses gated on DIFFERENT spent mana (another
    /// color) are independent instructions, and the later one is stamped so it
    /// still runs when the earlier gate is false.
    #[test]
    fn distinct_mana_spent_gates_are_stamped_independent() {
        for (text, name) in [
            (
                "You gain X life if {G} was spent to cast this spell and X life if {W} was spent to cast this spell. (Do both if {G}{W} was spent.)",
                "Dawnglow Infusion shape",
            ),
            (
                "Prevent all combat damage that would be dealt this turn if {W} was spent to cast this spell. Each player loses 1 life for each attacking creature they control if {B} was spent to cast this spell.",
                "Batwing Brume shape",
            ),
        ] {
            let stamps = mana_spent_gated_stamps(text, &["Instant"]);
            assert_eq!(stamps.len(), 2, "{name}: two gated nodes expected");
            assert_eq!(
                stamps[1],
                (
                    SubAbilityLink::SequentialSibling,
                    SiblingCondition::ReplicatedOrBranch
                ),
                "{name}: the second color's gate is independent"
            );
        }
    }

    /// CR 608.2c: a clause repeating the SAME gate is the "then" continuation of
    /// one gated instruction (Phoenix of Iteration's exile-then-return; River's
    /// Grasp's reveal-then-discard). It keeps its continuation link and is never
    /// stamped as an independent OR-branch. The paired positive is the
    /// distinct-gate test above; the reach guard here is that the gate does land
    /// on a second node.
    #[test]
    fn same_mana_spent_gate_then_continuation_is_not_stamped() {
        for (text, card_types, name) in [
            (
                "Whenever you cast an instant or sorcery spell, ~ perpetually gets +1/+1. If five or more mana was spent to cast that spell, you may exile ~, then return it to the battlefield tapped under its owner's control.",
                &["Creature"][..],
                "Phoenix of Iteration",
            ),
            (
                "If {B} was spent to cast this spell, target player reveals their hand, you choose a nonland card from it, then that player discards that card.",
                &["Instant"][..],
                "River's Grasp discard step",
            ),
        ] {
            let stamps = mana_spent_gated_stamps(text, card_types);
            assert!(
                stamps.len() >= 2,
                "{name}: reach guard, the gate must land on the continuation too: {stamps:?}"
            );
            assert!(
                stamps
                    .iter()
                    .all(|(_, sibling)| *sibling != SiblingCondition::ReplicatedOrBranch),
                "{name}: a same-gate continuation must not be an independent branch: {stamps:?}"
            );
            assert!(
                stamps[1..]
                    .iter()
                    .all(|(link, _)| *link != SubAbilityLink::SequentialSibling),
                "{name}: the continuation keeps its ContinuationStep link: {stamps:?}"
            );
        }
    }

    /// CR 608.2c + CR 608.2d: "If N mana was spent to cast that spell, you may A,
    /// then B" gates both steps on the same payment. Declining A must not run B,
    /// so B stays a dependent `ContinuationStep` of A (skipped with a declined
    /// optional parent), never an independent OR-branch that resolves anyway.
    #[test]
    fn declined_optional_head_keeps_same_gate_then_step_dependent() {
        let text = "Whenever you cast an instant or sorcery spell, ~ perpetually gets +1/+1. If five or more mana was spent to cast that spell, you may exile ~, then return it to the battlefield tapped under its owner's control.";
        let parsed = crate::parser::parse_oracle_text(
            text,
            "Gate Probe",
            &[],
            &["Creature".to_string()],
            &[],
        );
        let root = parsed
            .triggers
            .first()
            .and_then(|trigger| trigger.execute.as_deref())
            .expect("Phoenix-shaped trigger chain");
        let mut gated = Vec::new();
        let mut node = Some(root);
        while let Some(def) = node {
            if def.condition.as_ref().is_some_and(is_mana_spent_gate) {
                gated.push(def);
            }
            node = def.sub_ability.as_deref();
        }
        assert!(
            gated.len() >= 2,
            "reach guard: the gate must land on both the optional head and the step: {gated:?}"
        );
        assert!(
            gated[0].optional,
            "the head is the optional \"you may\" step"
        );
        assert_eq!(gated[1].sub_link, SubAbilityLink::ContinuationStep);
        assert_eq!(gated[1].sibling_condition, SiblingCondition::Dependent);
    }

    /// Whether the first spell chain `text` parses to contains an
    /// `Effect::Unimplemented` node.
    fn spell_chain_has_unimplemented(text: &str) -> bool {
        let parsed = crate::parser::parse_oracle_text(
            text,
            "List Probe",
            &[],
            &["Sorcery".to_string()],
            &[],
        );
        let root = parsed
            .abilities
            .first()
            .unwrap_or_else(|| panic!("one spell chain expected: {text}"));
        let mut node = Some(root);
        while let Some(def) = node {
            if def.effect.unimplemented_description().is_some() {
                return true;
            }
            node = def.sub_ability.as_deref();
        }
        false
    }

    /// CR 207.2c + CR 608.2c: "those creatures" binds the clause immediately
    /// before it. Positive reach guard: Rally's own sentence pair gains the
    /// fan-out `PumpAll`.
    #[test]
    fn plural_rider_after_radiance_fanout_gains_pump_all() {
        let parsed = crate::parser::parse_oracle_text(
            RALLY_TEXT,
            "Rally Probe",
            &[],
            &["Instant".to_string()],
            &[],
        );
        assert!(
            chain_effects(&parsed.abilities[0])
                .iter()
                .any(|effect| matches!(effect, Effect::PumpAll { .. })),
            "reach guard: the Radiance rider must fan out"
        );
    }

    /// CR 608.2c: an intervening mass untap clause is the antecedent of "those
    /// creatures", not the older Radiance population — so the rider must not be
    /// bound to Rally's color fan-out, and (the referent being a mass population
    /// `ParentTarget` cannot name) fails closed.
    #[test]
    fn plural_rider_after_intervening_population_ignores_older_radiance() {
        let text = "Untap target creature and each other creature that shares a color with it. Untap all creatures you control. Those creatures get +2/+0 until end of turn.";
        let parsed = crate::parser::parse_oracle_text(
            text,
            "Intervening Probe",
            &[],
            &["Instant".to_string()],
            &[],
        );
        let effects = chain_effects(&parsed.abilities[0]);
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::PumpAll { .. })),
            "the older color fan-out must not be the antecedent: {effects:?}"
        );
        assert!(
            effects
                .iter()
                .any(|effect| effect.unimplemented_description().is_some()),
            "the unrepresentable referent must fail honestly: {effects:?}"
        );
    }

    /// CR 608.2c: a singular "it gets +N/+M" rider whose nearest antecedent is a
    /// mass tap names the tapped population, which no `ParentTarget` Pump can
    /// represent, so it fails closed exactly like its plural twin. Synthetic
    /// text: no printed card has the shape; Triton Tactics' delayed payload (a
    /// "doesn't untap" grant, which binds) is the nearest printed card.
    #[test]
    fn singular_rider_after_mass_tap_population_fails_closed() {
        let text = "Tap each creature your opponents control and it gets -1/-0 until end of turn.";
        let parsed = crate::parser::parse_oracle_text(
            text,
            "Singular Probe",
            &[],
            &["Instant".to_string()],
            &[],
        );
        let effects = chain_effects(&parsed.abilities[0]);
        assert!(
            matches!(
                effects.first(),
                Some(Effect::SetTapState {
                    scope: EffectScope::All,
                    ..
                })
            ),
            "reach guard: the head is the mass tap: {effects:?}"
        );
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::Pump { .. })),
            "no pump may name the wrong creatures: {effects:?}"
        );
        assert!(
            effects.iter().any(|effect| matches!(
                effect,
                // allow-noncombinator: test assertion over a parsed result, not parsing dispatch
                Effect::Unimplemented { name, .. } if name == "plural_rider_after_mass_tap_population"
            )),
            "the unrepresentable referent must fail honestly: {effects:?}"
        );
    }

    const RALLY_TEXT: &str = "Radiance \u{2014} Untap target creature and each other creature that shares a color with it. Those creatures get +2/+0 until end of turn.";

    fn chain_effects(root: &AbilityDefinition) -> Vec<Effect> {
        let mut out = Vec::new();
        let mut node = Some(root);
        while let Some(def) = node {
            out.push((*def.effect).clone());
            node = def.sub_ability.as_deref();
        }
        out
    }

    /// CR 608.2c: the chain tracked set also holds an earlier producer's object,
    /// so a plural "They are ..." grant after a multi-slot list that is NOT the
    /// chain's sole producer fails closed instead of animating the unrelated
    /// earlier object too. Paired positive: the same list as sole producer binds.
    #[test]
    fn plural_grant_after_list_with_an_earlier_producer_is_an_honest_gap() {
        let list = "Return up to one target artifact card and up to one target land card from your graveyard to the battlefield.";
        let grant = "They are 5/5 Elemental creatures in addition to their other types.";
        assert!(
            !spell_chain_has_unimplemented(&format!("{list} {grant}")),
            "reach guard: a sole-producer list must still bind the grant"
        );
        assert!(
            spell_chain_has_unimplemented(&format!(
                "Return target creature card from your graveyard to the battlefield. {list} {grant}"
            )),
            "the grant must not bind to the chain-wide tracked set"
        );
    }

    /// CR 608.2c: a singular "Its controller ..." after a multi-slot list names
    /// one of several slots, so it fails closed instead of binding the last slot
    /// silently. Paired positive: a following sentence naming nothing earlier
    /// leaves the list intact.
    #[test]
    fn singular_back_reference_after_list_is_an_honest_gap() {
        let list = "Return up to one target artifact card and up to one target creature card from your graveyard to the battlefield.";
        assert!(
            !spell_chain_has_unimplemented(&format!("{list} Draw a card.")),
            "reach guard: the list itself must lower cleanly"
        );
        assert!(
            spell_chain_has_unimplemented(&format!("{list} Its controller gains 2 life.")),
            "an anaphor that cannot bind to every slot must not lower silently"
        );
    }

    /// CR 608.2c + CR 301.5: "Destroy target creature with flying and all Equipment
    /// attached to that creature" must not lose the Equipment leg to the keyword
    /// suffix. The relation is the filter form `FilterProp::AttachedTo`, so the
    /// leg lowers as an announced head plus one mass destroy whose population
    /// unions the host and its attachments. Paired positive: a determiner-led
    /// second leg without the relation lowers to a second destroy.
    #[test]
    fn keyword_suffix_determiner_leg_keeps_the_attached_set() {
        let destroys = |text: &str| -> (usize, bool) {
            let parsed = crate::parser::parse_oracle_text(
                text,
                "Leg Probe",
                &[],
                &["Sorcery".to_string()],
                &[],
            );
            let root = parsed.abilities.first().expect("one spell chain");
            let effects: Vec<&Effect> =
                std::iter::successors(Some(root), |node| node.sub_ability.as_deref())
                    .map(|node| &*node.effect)
                    .collect();
            (
                effects
                    .iter()
                    .filter(|e| matches!(e, Effect::Destroy { .. } | Effect::DestroyAll { .. }))
                    .count(),
                effects
                    .iter()
                    .any(|e| e.unimplemented_description().is_some()),
            )
        };
        assert_eq!(
            destroys("Destroy target creature with flying and target artifact."),
            (2, false),
            "reach guard: the determiner-led leg survives the keyword suffix"
        );
        // CR 115.1 + CR 701.3a: the attached-set compound class parses as a
        // head that announces the creature plus ONE mass destroy whose
        // population unions the announced host with the Equipment attached to
        // it — asserted structurally below, so a regression that dropped the
        // announcing head (destroying every flyer) cannot pass.
        let attached_set =
            "Destroy target creature with flying and all Equipment attached to that creature.";
        let parsed = crate::parser::parse_oracle_text(
            attached_set,
            "Leg Probe",
            &[],
            &["Sorcery".to_string()],
            &[],
        );
        let chain: Vec<&Effect> =
            std::iter::successors(parsed.abilities.first(), |node| node.sub_ability.as_deref())
                .map(|node| &*node.effect)
                .collect();
        assert!(
            matches!(chain.first(), Some(Effect::TargetOnly { .. })),
            "the announced head is a TargetOnly slot: {chain:?}"
        );
        let Some(Effect::DestroyAll { target, .. }) = chain.get(1) else {
            panic!("one mass destroy follows the head: {chain:?}");
        };
        assert_eq!(
            chain
                .iter()
                .filter(|effect| matches!(effect, Effect::DestroyAll { .. }))
                .count(),
            1,
            "exactly one mass destroy in the chain: {chain:?}"
        );
        let TargetFilter::Or { filters } = target else {
            panic!("the population unions host and attachments: {target:?}");
        };
        assert!(
            filters
                .iter()
                .any(|leg| matches!(leg, TargetFilter::ParentTarget)),
            "the announced host is in the population: {target:?}"
        );
        assert!(
            filters.iter().any(|leg| {
                matches!(
                    leg,
                    TargetFilter::Typed(tf)
                        if tf.properties.iter().any(|prop| matches!(
                            prop,
                            FilterProp::AttachedTo {
                                to: AttachmentReferent::Host { filter }
                            } if matches!(**filter, TargetFilter::ParentTarget)
                        ))
                )
            }),
            "the attached set carries the Host relation: {target:?}"
        );
    }

    /// Every def reachable down `sub_ability` / `else_ability`, root first.
    fn chain_nodes(def: &AbilityDefinition) -> Vec<&AbilityDefinition> {
        let mut nodes = vec![def];
        for child in [def.sub_ability.as_deref(), def.else_ability.as_deref()]
            .into_iter()
            .flatten()
        {
            nodes.extend(chain_nodes(child));
        }
        nodes
    }

    /// The printed name of a `Token` instruction, if it is one.
    fn token_name(def: &AbilityDefinition) -> Option<&str> {
        if let Effect::Token { name, .. } = def.effect.as_ref() {
            Some(name.as_str())
        } else {
            None
        }
    }

    /// The def an "instead" override was attached to: the node whose
    /// `sub_ability` carries the `ConditionInstead` override.
    fn instead_antecedent(def: &AbilityDefinition) -> (&AbilityDefinition, &AbilityDefinition) {
        chain_nodes(def)
            .into_iter()
            .find_map(|node| {
                let sub = node.sub_ability.as_deref()?;
                matches!(
                    sub.condition,
                    Some(AbilityCondition::ConditionInstead { .. })
                )
                .then_some((node, sub))
            })
            .expect("the chain carries an instead override")
    }

    #[test]
    fn token_creation_result_binds_only_an_adjacent_guaranteed_publication() {
        use crate::parser::oracle::parse_oracle_text;

        // SHAPE controls. Springheart Nantuko supplies the printed result clause;
        // no printed card combines it with these candidate antecedents.
        let parse = |text: &str| {
            let parsed = parse_oracle_text(text, "Token result", &[], &["Sorcery".into()], &[]);
            parsed
                .abilities
                .into_iter()
                .next()
                .expect("the sorcery has an effect")
        };
        const TOKEN: &str = "Create a 1/1 green Insect creature token.";
        const COPY: &str = "Create a token that's a copy of target creature.";
        const RESULT: &str = "If you didn't create a token this way, draw a card.";

        for producer in [
            TOKEN,
            COPY,
            "You gain 1 life. Create a 1/1 green Insect creature token.",
        ] {
            let def = parse(&format!("{producer} {RESULT}"));
            let nodes = chain_nodes(&def);
            assert!(
                matches!(
                    nodes[nodes.len() - 2].effect.as_ref(),
                    Effect::Token { .. } | Effect::CopyTokenOf { .. }
                ),
                "{def:?}"
            );
            let reader = nodes.last().unwrap();
            assert_eq!(reader.condition, Some(no_token_created_this_way()));
            assert_eq!(reader.sub_link, SubAbilityLink::SequentialSibling);
        }

        let gated = parse(&format!(
            "You may pay {{1}}. If you do, create a 1/1 green Insect creature token. {RESULT}"
        ));
        let nodes = chain_nodes(&gated);
        assert!(
            gated.optional && matches!(gated.effect.as_ref(), Effect::PayCost { .. }),
            "{gated:?}"
        );
        assert_eq!(
            nodes[1].condition,
            Some(AbilityCondition::effect_performed())
        );
        assert!(matches!(nodes[1].effect.as_ref(), Effect::Token { .. }));
        let Some(AbilityCondition::Or { conditions }) = nodes[2].condition.as_ref() else {
            panic!("expected a payment skip or creation result: {gated:?}");
        };
        assert_eq!(conditions.len(), 2);
        assert!(conditions[0].is_not_optional_effect_performed());
        assert_eq!(conditions[1], no_token_created_this_way());
        assert_eq!(nodes[2].sub_link, SubAbilityLink::SequentialSibling);

        for prefix in [
            "",
            "Populate.",
            "You may create a 1/1 green Insect creature token.",
            "You may create a token that's a copy of target creature.",
            "Create a 1/1 green Insect creature token. You gain 1 life.",
            "You may pay {1}. You gain 1 life. If you do, create a 1/1 green Insect creature token.",
            "You may discard a card. If you do, create a 1/1 green Insect creature token.",
            "You may pay {1}. If you discard a card this way, create a 1/1 green Insect creature token.",
            "If you control an Island, create a 1/1 green Insect creature token.",
            "You may pay {1}. If you do or if you control an Island, create a 1/1 green Insect creature token.",
            "You may pay {1}. When you do, create a 1/1 green Insect creature token.",
            "You may pay {1}. If you do, draw a card. Otherwise, create a 1/1 green Insect creature token.",
        ] {
            let text = format!("{prefix} {RESULT}");
            let def = parse(text.trim());
            assert!(matches!(def.effect.as_ref(), Effect::Unimplemented { name, .. } if name == UNPROVED_TOKEN_CREATION_RESULT), "{text}: {def:?}");
        }

        let composite = parse("Create a 1/1 green Insect creature token. If you didn't create a token this way or if you control an Island, draw a card.");
        assert!(
            matches!(composite.effect.as_ref(), Effect::Unimplemented { name, .. } if name == UNPROVED_TOKEN_CREATION_RESULT),
            "{composite:?}"
        );
    }

    fn token_result_ir(text: &str) -> EffectChainIr {
        super::super::parse_effect_chain_ir(text, AbilityKind::Spell, &mut Default::default())
    }

    fn has_unproved_token_result(def: &AbilityDefinition) -> bool {
        matches!(&*def.effect, Effect::Unimplemented { name, .. } if name == UNPROVED_TOKEN_CREATION_RESULT)
    }

    fn assert_payment_or_creation_result(reader: &AbilityDefinition) {
        assert_eq!(
            reader.condition,
            Some(AbilityCondition::Or {
                conditions: vec![
                    AbilityCondition::Not {
                        condition: Box::new(AbilityCondition::effect_performed())
                    },
                    no_token_created_this_way(),
                ],
            })
        );
    }

    #[test]
    fn token_creation_result_requires_the_bare_controller_connector() {
        use crate::parser::oracle_nom::condition::AffirmativeReflexiveConnector::{
            BareControllerIf, ControllerWhen, EchoedActionIf, OtherSubjectIf,
        };

        // No printed card uses Lightning Runner's “If you pay” in Springheart Nantuko's
        // token sequence. Swap only the connector to isolate payment binding.
        let parse = |connector| {
            token_result_ir(&format!(
            "You may pay {{1}}. {connector}, create a 1/1 green Insect creature token. If you didn't create a token this way, draw a card."
        ))
        };
        let control = parse("If you do");
        let [payment, producer, reader] = control.clauses.as_slice() else {
            panic!("expected a payment, creation and result reader: {control:#?}");
        };
        assert!(payment.is_flat_token_result_clause() && producer.is_flat_token_result_clause());
        assert!(payment.is_optional || payment.parsed.optional);
        assert!(matches!(
            payment.parsed.effect,
            Effect::PayCost {
                payer: TargetFilter::Controller,
                ..
            }
        ));
        assert!(!producer.is_optional && !producer.parsed.optional);
        assert!(matches!(producer.parsed.effect, Effect::Token { .. }));
        assert_eq!(
            producer
                .condition
                .as_ref()
                .or(producer.parsed.condition.as_ref()),
            Some(&AbilityCondition::effect_performed())
        );
        assert_eq!(producer.affirmative_connector, Some(BareControllerIf));
        assert_eq!(
            reader.token_creation_result,
            Some(TokenCreationResultRead::Bound {
                producer: producer.id,
                payment: Some(payment.id)
            })
        );
        let assembled = assemble_effect_chain_with_provenance(&control).value;
        assert_payment_or_creation_result(chain_nodes(&assembled).last().unwrap());

        for (connector, form) in [
            ("If a player does", OtherSubjectIf),
            ("If they do", OtherSubjectIf),
            ("If that player does", OtherSubjectIf),
            ("If the player does", OtherSubjectIf),
            ("If you pay", EchoedActionIf),
            ("If you discard a card this way", EchoedActionIf),
            ("If the player discards a card this way", EchoedActionIf),
        ] {
            let ir = parse(connector);
            let [same_payment, other_producer, other_reader] = ir.clauses.as_slice() else {
                panic!("expected the three clauses for {connector:?}: {ir:#?}");
            };
            assert_eq!(same_payment, payment);
            assert_eq!(
                other_producer.affirmative_connector,
                Some(form),
                "{connector}"
            );
            // The subject can seed a where-X player antecedent, but neither
            // instruction reads one. Compare the same flat mandatory producer,
            // generic performed gate and standalone reader after removing only
            // that unused context and the expected source/declaration differences.
            assert!(producer.where_x_expression.is_none());
            assert!(reader.where_x_expression.is_none());
            assert!(other_producer.where_x_expression.is_none());
            assert!(other_reader.where_x_expression.is_none());
            let mut same_shape = other_producer.clone();
            same_shape.source = producer.source.clone();
            same_shape.affirmative_connector = producer.affirmative_connector;
            same_shape.where_x_player_antecedents = producer.where_x_player_antecedents.clone();
            assert_eq!(&same_shape, producer, "{connector}");
            assert_eq!(
                other_reader.token_creation_result,
                Some(TokenCreationResultRead::Unproved),
                "{connector}"
            );
            let mut same_reader = other_reader.clone();
            same_reader.source = reader.source.clone();
            same_reader.token_creation_result = reader.token_creation_result;
            same_reader.where_x_player_antecedents = reader.where_x_player_antecedents.clone();
            assert_eq!(&same_reader, reader, "{connector}");
            assert!(
                has_unproved_token_result(&assemble_effect_chain_with_provenance(&ir).value),
                "{connector}"
            );
        }

        let ir = parse("When you do");
        let [same_payment, reflexive, reader] = ir.clauses.as_slice() else {
            panic!("expected a payment, reflexive creation and result reader: {ir:#?}");
        };
        assert_eq!(same_payment, payment);
        assert_eq!(reflexive.parsed.effect, producer.parsed.effect);
        assert_eq!(reflexive.affirmative_connector, Some(ControllerWhen));
        assert_eq!(
            reflexive
                .condition
                .as_ref()
                .or(reflexive.parsed.condition.as_ref()),
            Some(&AbilityCondition::WhenYouDo)
        );
        assert_eq!(
            reader.token_creation_result,
            Some(TokenCreationResultRead::Unproved)
        );
        assert!(has_unproved_token_result(
            &assemble_effect_chain_with_provenance(&ir).value
        ));
    }

    #[test]
    fn token_creation_result_assembly_uses_the_declared_ids() {
        // Two pairs with identical lowered shapes. Only their ClauseIds differ.
        let ir = token_result_ir("You may pay {1}. If you do, create a 1/1 green Insect creature token. You may pay {1}. If you do, create a 1/1 green Insect creature token. If you didn't create a token this way, draw a card.");
        let [first_payment, first_producer, payment, producer, reader] = ir.clauses.as_slice()
        else {
            panic!("expected two payment/creation pairs and one reader: {ir:#?}");
        };
        assert_eq!(
            reader.token_creation_result,
            Some(TokenCreationResultRead::Bound {
                producer: producer.id,
                payment: Some(payment.id),
            })
        );
        assert!(reader.condition.is_none() && reader.parsed.condition.is_none());
        let def = assemble_effect_chain_with_provenance(&ir).value;
        assert_payment_or_creation_result(chain_nodes(&def).last().unwrap());

        assert_eq!(
            [
                TokenCreationResultRead::Bound {
                    producer: first_producer.id,
                    payment: Some(payment.id)
                },
                TokenCreationResultRead::Bound {
                    producer: producer.id,
                    payment: Some(first_payment.id)
                },
            ]
            .map(|read| {
                let mut mutated = ir.clone();
                mutated.clauses[4].token_creation_result = Some(read);
                has_unproved_token_result(&assemble_effect_chain_with_provenance(&mutated).value)
            }),
            [true, true],
            "each earlier ID must be rejected independently"
        );

        let unconditional = token_result_ir(
            "Create a Treasure token. If you didn't create a token this way, draw a card.",
        );
        let [producer, reader] = unconditional.clauses.as_slice() else {
            panic!("expected a creation and reader: {unconditional:#?}");
        };
        assert_eq!(
            reader.token_creation_result,
            Some(TokenCreationResultRead::Bound {
                producer: producer.id,
                payment: None,
            })
        );
        let def = assemble_effect_chain_with_provenance(&unconditional).value;
        assert_eq!(
            def.sub_ability.as_deref().unwrap().condition,
            Some(no_token_created_this_way())
        );
    }

    #[test]
    fn token_creation_result_cannot_cross_a_consumed_bare_repeat() {
        let payment = "You may pay {1}.";
        let creation = "If you do, create a 1/1 green Insect creature token.";
        let reader = "If you didn't create a token this way, draw a card.";
        let control = token_result_ir(&format!("{payment} {creation} {reader}"));
        let [pay, producer, result] = control.clauses.as_slice() else {
            panic!("expected payment, creation, and reader: {control:#?}");
        };
        assert_eq!(
            result.token_creation_result,
            Some(TokenCreationResultRead::Bound {
                producer: producer.id,
                payment: Some(pay.id),
            })
        );
        let def = assemble_effect_chain_with_provenance(&control).value;
        assert_payment_or_creation_result(chain_nodes(&def).last().unwrap());

        for text in [
            format!("{payment} {creation} Repeat this process. {reader}"),
            format!("{payment} Repeat this process. {creation} {reader}"),
        ] {
            let repeated = token_result_ir(&text);
            assert!(repeated.repeat_until.is_none(), "{repeated:#?}");
            assert_eq!(
                repeated.clauses.len(),
                control.clauses.len(),
                "{repeated:#?}"
            );
            for (actual, expected) in repeated.clauses.iter().zip(&control.clauses) {
                assert_eq!(actual.parsed.effect, expected.parsed.effect, "{text}");
                assert_eq!(actual.condition, expected.condition, "{text}");
                assert_eq!(actual.boundary, expected.boundary, "{text}");
            }
            assert_eq!(
                repeated.clauses[2].token_creation_result,
                Some(TokenCreationResultRead::Unproved),
                "{text}"
            );
            let def = assemble_effect_chain_with_provenance(&repeated).value;
            assert!(has_unproved_token_result(&def), "{text}: {def:#?}");
        }
    }

    #[test]
    fn token_creation_result_survives_a_competing_threshold_route() {
        use crate::parser::oracle::parse_oracle_text;

        const RECRUITER: &str = "Trample\nWhen this creature enters, choose target creature. If that creature's power is 2 or less or if you control another Lizard, gain control of that creature until end of turn, untap it, and it gains haste until end of turn.";
        let parse = |text| {
            parse_oracle_text(
                text,
                "Reptilian Recruiter",
                &[],
                &["Creature".into()],
                &["Lizard".into()],
            )
            .triggers
            .into_iter()
            .next()
            .and_then(|trigger| trigger.execute)
            .expect("the trigger has an effect")
        };
        let control = parse(RECRUITER);
        let nodes = chain_nodes(&control);
        let gain = nodes
            .iter()
            .find(|node| matches!(&*node.effect, Effect::GainControl { .. }))
            .expect("the printed guard reaches the gain-control body");
        assert!(
            matches!(gain.condition.as_ref(), Some(AbilityCondition::Or { conditions })
            if matches!(conditions.as_slice(), [AbilityCondition::TargetMatchesFilter { .. }, AbilityCondition::QuantityCheck { .. }])),
            "{gain:#?}"
        );

        let changed = RECRUITER.replace(
            "you control another Lizard",
            "you didn't create a token this way",
        );
        let unproved = parse(&changed);
        let nodes = chain_nodes(&unproved);
        assert!(
            nodes.iter().any(|node| has_unproved_token_result(node)),
            "{unproved:#?}"
        );
        assert!(
            !nodes
                .iter()
                .any(|node| matches!(&*node.effect, Effect::GainControl { .. })),
            "{unproved:#?}"
        );
    }

    #[test]
    fn token_creation_result_refuses_the_early_entry_modifier() {
        let text = "Create a 1/1 green Insect creature token. If you control an Island, they enter tapped and attacking.";
        let control = token_result_ir(text);
        assert!(
            matches!(control.clauses.as_slice(), [_, modifier] if matches!(modifier.disposition,
            ClauseDisposition::ModifyPrior { modifier: PriorModifier::EntersTappedAttacking }))
        );
        let text = text.replace(
            "you control an Island",
            "you didn't create a token this way",
        );
        let unproved = token_result_ir(&text);
        let [_, reader] = unproved.clauses.as_slice() else {
            panic!("expected the creation and a refused modifier: {unproved:#?}");
        };
        assert_eq!(
            reader.token_creation_result,
            Some(TokenCreationResultRead::Unproved)
        );
        assert!(!matches!(
            reader.disposition,
            ClauseDisposition::ModifyPrior { .. }
        ));
        let def = assemble_effect_chain_with_provenance(&unproved).value;
        assert!(has_unproved_token_result(&def), "{def:#?}");
    }

    #[test]
    fn token_creation_result_rejects_an_optional_reader_after_gated_copy() {
        use crate::parser::oracle::parse_oracle_text;

        // Springheart Nantuko supplies the adjacent payment and copy clauses.
        // These synthetic readers vary only whether drawing is optional.
        let parse = |reader: &str| {
            let text = format!(
                "Bestow {{1}}{{G}}\n\
                 Enchanted creature gets +1/+1.\n\
                 Landfall — Whenever a land you control enters, you may pay {{1}}{{G}} if this \
                 permanent is attached to a creature you control. If you do, create a token \
                 that's a copy of that creature. If you didn't create a token this way, {reader}."
            );
            parse_oracle_text(
                &text,
                "Token result",
                &["Bestow".into()],
                &["Enchantment".into(), "Creature".into()],
                &["Insect".into(), "Monk".into()],
            )
            .triggers
            .into_iter()
            .next()
            .expect("the landfall trigger parses")
            .execute
            .expect("the landfall trigger has an effect")
        };

        let mandatory = parse("draw a card");
        assert!(mandatory.optional && matches!(mandatory.effect.as_ref(), Effect::PayCost { .. }));
        assert_eq!(
            mandatory.condition,
            Some(AbilityCondition::SourceAttachedToCreature)
        );
        let copy = mandatory.sub_ability.as_deref().expect("copy instruction");
        assert!(matches!(
            copy.effect.as_ref(),
            Effect::CopyTokenOf {
                target: TargetFilter::AttachedTo,
                ..
            }
        ));
        assert_eq!(copy.condition, Some(AbilityCondition::effect_performed()));
        let reader = copy.sub_ability.as_deref().expect("draw instruction");
        assert!(!reader.optional && matches!(reader.effect.as_ref(), Effect::Draw { .. }));
        let Some(AbilityCondition::Or { conditions }) = reader.condition.as_ref() else {
            panic!("expected a payment skip or creation result: {reader:?}");
        };
        assert_eq!(conditions.len(), 2);
        assert!(conditions[0].is_not_optional_effect_performed());
        assert_eq!(conditions[1], no_token_created_this_way());

        let optional = parse("you may draw a card");
        assert!(
            matches!(optional.effect.as_ref(), Effect::Unimplemented { name, .. } if name == UNPROVED_TOKEN_CREATION_RESULT),
            "{optional:?}"
        );
    }

    fn assert_no_token_creation_reader(def: &AbilityDefinition) {
        use crate::types::ability::RepeatContinuation;
        use crate::types::ability_visit::{nodes, DefinitionNode};
        use std::ops::ControlFlow;

        let AbilityCondition::QuantityCheck { lhs, .. } = no_token_created_this_way() else {
            unreachable!("token creation result must be a quantity check");
        };
        let reads_creation_result = |condition: &AbilityCondition| {
            condition.any_quantity_expr(&|quantity| quantity == &lhs)
        };
        assert_eq!(
            nodes::visit_ability_def(def, &mut |node| {
                let DefinitionNode::Ability(node) = node else {
                    return ControlFlow::Continue(());
                };
                if node.condition.as_ref().is_some_and(reads_creation_result)
                    || matches!(
                        &node.repeat_until,
                        Some(RepeatContinuation::WhileCondition { condition, .. })
                            if reads_creation_result(condition)
                    )
                {
                    return ControlFlow::Break(());
                }
                ControlFlow::Continue(())
            }),
            ControlFlow::Continue(()),
            "{def:?}"
        );
    }

    #[test]
    fn token_creation_result_does_not_escape_into_a_repeat_directive() {
        use crate::parser::oracle::{has_unimplemented, parse_oracle_text};
        use crate::types::ability::RepeatContinuation;

        // Claim Jumper supplies the printed repeat condition. These synthetic
        // sorceries differ only in which condition guards that directive.
        let parse = |condition| {
            let text = format!("You gain 1 life. Then if {condition}, repeat this process once.");
            parse_oracle_text(&text, "Repeat probe", &[], &["Sorcery".into()], &[])
                .abilities
                .into_iter()
                .next()
                .expect("the spell has an effect")
        };
        let control = parse("an opponent controls more lands than you");
        assert!(matches!(control.effect.as_ref(), Effect::GainLife { .. }));
        assert!(matches!(
            control.repeat_until,
            Some(RepeatContinuation::WhileCondition {
                max_iterations: Some(1),
                ..
            })
        ));
        assert!(!has_unimplemented(&control));

        let unbound = parse("you didn't create a token this way");
        assert_no_token_creation_reader(&unbound);
        assert!(unbound.repeat_until.is_none(), "{unbound:?}");
        assert!(has_unimplemented(&unbound), "{unbound:?}");
    }

    #[test]
    fn token_creation_result_does_not_escape_into_a_reflexive_modal_guard() {
        use crate::parser::oracle::parse_oracle_text;

        // The Cobra King supplies the printed text and the control guard.
        let parse = |condition| {
            let text = format!(
                "At the beginning of each player's upkeep, create a 1/1 blue Serpent creature token named Cobra Coil. When you do, if {condition}, choose one —\n\
                 • Strike first — Target Snake or Serpent you control fights target creature an opponent controls.\n\
                 • Strike hard — Put a +1/+1 counter on each Snake and Serpent you control."
            );
            parse_oracle_text(
                &text,
                "The Cobra King",
                &[],
                &["Legendary".into(), "Creature".into()],
                &["Snake".into()],
            )
            .triggers
            .into_iter()
            .next()
            .and_then(|trigger| trigger.execute)
            .expect("the trigger has an effect")
        };
        let control = parse("you control five or more Snakes and/or Serpents");
        assert!(matches!(control.effect.as_ref(), Effect::Token { .. }));
        let modal = control.sub_ability.as_deref().expect("the reflexive modal");
        assert!(modal
            .condition
            .as_ref()
            .is_some_and(AbilityCondition::has_when_you_do_marker));
        assert_eq!(modal.mode_abilities.len(), 2);

        let unbound = parse("you didn't create a token this way");
        assert_no_token_creation_reader(&unbound);
        const UNMODELED_GUARD: &str = "modal_reflexive_condition";
        assert!(
            matches!(unbound.effect.as_ref(), Effect::Unimplemented { name, .. } if name == UNMODELED_GUARD),
            "{unbound:?}"
        );
    }

    #[test]
    fn token_creation_result_does_not_escape_into_a_cross_line_instead_selector() {
        use crate::parser::oracle::parse_oracle_text;

        // The control is Bring the Ending's printed cross-line override. The
        // synthetic override changes only the condition after "instead if".
        let parse = |condition| {
            let text = format!(
                "Counter target spell unless its controller pays {{2}}.\n\
                 Corrupted — Counter that spell instead if {condition}."
            );
            parse_oracle_text(
                &text,
                "Instead selector probe",
                &[],
                &["Instant".into()],
                &[],
            )
            .abilities
        };
        let control = parse("its controller has three or more poison counters");
        let (base, _) = instead_antecedent(control.first().expect("the counterspell"));
        assert!(matches!(base.effect.as_ref(), Effect::Counter { .. }));

        let unbound = parse("you didn't create a token this way");
        let base = unbound.first().expect("the base counterspell");
        assert!(matches!(base.effect.as_ref(), Effect::Counter { .. }));
        for def in &unbound {
            assert_no_token_creation_reader(def);
        }
        instead_antecedent(base);
    }

    /// CR 111.1 + CR 608.2c: Conquest Mission, verbatim. "Create two of those
    /// tokens instead" restates the Borg creation, which the parser declares by
    /// `ClauseId`; the quest-counter instruction, printed first, stays the
    /// unconditional head.
    #[test]
    fn conquest_mission_instead_binds_its_declared_token_clause() {
        use crate::parser::oracle::parse_oracle_text;
        let parsed = parse_oracle_text(
            "Whenever a nontoken artifact you control enters, put a quest counter on this enchantment. Create a 1/1 colorless Borg artifact creature token. If this enchantment has six or more quest counters on it, create two of those tokens instead.",
            "Conquest Mission",
            &[],
            &["Enchantment".to_string()],
            &[],
        );
        let def = parsed.triggers[0]
            .execute
            .as_deref()
            .expect("the trigger has an effect");
        assert!(
            matches!(def.effect.as_ref(), Effect::PutCounter { .. }),
            "the counter stays the unconditional head: {def:?}"
        );
        let (antecedent, override_def) = instead_antecedent(def);
        assert_eq!(
            token_name(antecedent),
            Some("Borg"),
            "the override replaces the token creation, got {antecedent:?}"
        );
        assert_eq!(
            token_name(override_def),
            Some("Borg"),
            "the override restates the Borg token: {override_def:?}"
        );
    }

    fn haunting_voyage() -> AbilityDefinition {
        crate::parser::oracle::parse_oracle_text(
            "Choose a creature type. Return up to two creature cards of that type from your graveyard to the battlefield. If this spell was foretold, return all creature cards of that type from your graveyard to the battlefield instead.\nForetell {5}{B}{B} (During your turn, you may pay {2} and exile this card from your hand face down. Cast it on a later turn for its foretell cost.)",
            "Haunting Voyage",
            &[],
            &["Sorcery".into()],
            &[],
        )
        .abilities
        .remove(0)
    }

    #[test]
    fn haunting_voyage_replaces_only_the_return() {
        // SHAPE — CR 608.2c + CR 614.15: Both paths choose a type first.
        let choice = haunting_voyage();
        assert!(matches!(
            choice.effect.as_ref(),
            Effect::Choose {
                choice_type: ChoiceType::CreatureType { .. },
                ..
            }
        ));
        assert!(choice.condition.is_none());
        let (base, mass) = instead_antecedent(&choice);
        assert_eq!(choice.sub_ability.as_deref(), Some(base));
        assert!(matches!(base.effect.as_ref(), Effect::ChangeZone { .. }));
        assert_eq!(base.multi_target, Some(MultiTargetSpec::fixed(0, 2)));
        assert_eq!(base.target_choice_timing, TargetChoiceTiming::Resolution);
        assert!(matches!(mass.effect.as_ref(), Effect::ChangeZoneAll { .. }));
        assert!(matches!(
            &mass.condition,
            Some(AbilityCondition::ConditionInstead { inner })
                if matches!(inner.as_ref(), AbilityCondition::CastVariantPaid {
                    variant: CastVariantPaid::Foretell,
                    subject: ObjectScope::Source,
                })
        ));
        assert!(mass.multi_target.is_none());
        assert_eq!(mass.target_choice_timing, TargetChoiceTiming::Stack);
        assert!(mass.else_ability.is_none() && mass.sub_ability.is_none());
    }

    #[test]
    fn instead_skips_incompatible_zone_moves() {
        // SHAPE — No printed card has competing Voyage moves or the reverse order.
        let choice = haunting_voyage();
        let nodes = chain_nodes(&choice);
        let bounded = nodes
            .iter()
            .copied()
            .find(|d| matches!(d.effect.as_ref(), Effect::ChangeZone { .. }))
            .unwrap();
        let mass = nodes
            .iter()
            .copied()
            .find(|d| matches!(d.effect.as_ref(), Effect::ChangeZoneAll { .. }))
            .unwrap();
        let check = |candidate: &AbilityDefinition,
                     correct: &AbilityDefinition,
                     body: &AbilityDefinition| {
            let defs = [candidate.clone(), correct.clone()];
            assert_eq!(
                instead_antecedent_index(&AssemblyEnv::default(), &defs, body, None),
                1,
                "wrong antecedent for {:?}",
                candidate.effect
            );
        };
        for (first, body) in [(bounded, mass), (mass, bounded)] {
            check(&choice, first, body);
        }

        let mut earlier = bounded.clone();
        let Effect::ChangeZone { actor, .. } = earlier.effect.as_mut() else {
            unreachable!()
        };
        *actor = LibraryInstructionActor::LibraryPlayer;
        check(&earlier, bounded, mass);

        let mut earlier = bounded.clone();
        let Effect::ChangeZone { enter_tapped, .. } = earlier.effect.as_mut() else {
            unreachable!()
        };
        *enter_tapped = EtbTapState::Untapped;
        check(&earlier, bounded, mass);

        let mut earlier = bounded.clone();
        let Effect::ChangeZone { owner_library, .. } = earlier.effect.as_mut() else {
            unreachable!()
        };
        *owner_library = true;
        check(&earlier, bounded, mass);

        let mut earlier = bounded.clone();
        let Effect::ChangeZone {
            target: TargetFilter::Typed(filter),
            ..
        } = earlier.effect.as_mut()
        else {
            unreachable!()
        };
        filter.controller = None;
        check(&earlier, bounded, mass);

        let mut earlier = mass.clone();
        let Effect::ChangeZoneAll {
            host_restriction, ..
        } = earlier.effect.as_mut()
        else {
            unreachable!()
        };
        *host_restriction = Some(TargetFilter::SelfRef);
        check(&earlier, mass, bounded);
    }

    #[test]
    fn faiths_shield_replaces_the_color_choice_and_keeps_one_target() {
        // SHAPE — CR 614.6: Only one of the two color choices resolves.
        let parsed = crate::parser::oracle::parse_oracle_text(
            "Target permanent you control gains protection from the color of your choice until end of turn.\nFateful hour — If you have 5 or less life, instead you and each permanent you control gain protection from the color of your choice until end of turn.",
            "Faith's Shield",
            &[],
            &["Instant".into()],
            &[],
        );
        let (base, replacement) = instead_antecedent(&parsed.abilities[0]);
        for node in [base, replacement] {
            assert!(matches!(
                node.effect.as_ref(),
                Effect::Choose {
                    choice_type: ChoiceType::Color { .. },
                    ..
                }
            ));
        }
        let normal = replacement.else_ability.as_deref().unwrap();
        let fateful = replacement.sub_ability.as_deref().unwrap();
        let Effect::GenericEffect {
            target: Some(TargetFilter::Typed(filter)),
            ..
        } = normal.effect.as_ref()
        else {
            panic!("expected the declared permanent target");
        };
        assert_eq!(filter.type_filters, [TypeFilter::Permanent]);
        assert_eq!(filter.controller, Some(ControllerRef::You));
        assert!(normal.multi_target.is_none());
        assert!(matches!(
            fateful.effect.as_ref(),
            Effect::GenericEffect { target: None, .. }
        ));
        assert_eq!(chain_nodes(base).len(), 4);
    }

    #[test]
    fn paid_instead_restates_only_a_divided_prevention() {
        let instant = |name: &str, text: &str| {
            crate::parser::oracle::parse_oracle_text(text, name, &[], &["Instant".into()], &[])
        };
        let pollen = instant(
            "Pollen Remedy",
            "Kicker—Sacrifice a land. (You may sacrifice a land in addition to any other costs as you cast this spell.)\nPrevent the next 3 damage that would be dealt this turn to any number of targets, divided as you choose. If this spell was kicked, prevent the next 6 damage this way instead.",
        );
        let base = &pollen.abilities[0];
        let kicked = base.sub_ability.as_deref().unwrap();
        assert_eq!(
            kicked.condition,
            Some(AbilityCondition::AdditionalCostPaidInstead)
        );
        let mut restated = base.effect.clone();
        let Effect::PreventDamage { amount, .. } = restated.as_mut() else {
            panic!("expected a prevention, got {:?}", base.effect);
        };
        assert_eq!(*amount, PreventionAmount::Next(3));
        *amount = PreventionAmount::Next(6);
        assert_eq!(kicked.effect, restated);
        assert_eq!(base.multi_target, Some(MultiTargetSpec::fixed(0, 3)));
        assert_eq!(kicked.multi_target, Some(MultiTargetSpec::fixed(0, 6)));
        assert!(base.distribute.is_some());
        assert_eq!(kicked.distribute, base.distribute);

        let orim = instant(
            "Orim's Touch",
            "Kicker {1} (You may pay an additional {1} as you cast this spell.)\nPrevent the next 2 damage that would be dealt to any target this turn. If this spell was kicked, prevent the next 4 damage that would be dealt to that permanent or player this turn instead.",
        );
        let kicked = orim.abilities[0].sub_ability.as_deref().unwrap();
        assert_eq!(
            kicked.condition,
            Some(AbilityCondition::AdditionalCostPaidInstead)
        );
        assert!(matches!(
            kicked.effect.as_ref(),
            Effect::PreventDamage {
                amount: PreventionAmount::Next(4),
                target: TargetFilter::ParentTarget,
                ..
            }
        ));
        assert_eq!(kicked.distribute, None);
    }

    #[test]
    fn waste_management_keeps_one_shared_rogue_instruction() {
        // SHAPE — CR 614.15: Kicker replaces only the exile instruction.
        let parsed = crate::parser::oracle::parse_oracle_text(
            "Kicker {3}{B} (You may pay an additional {3}{B} as you cast this spell.)\nExile up to two target cards from a single graveyard. If this spell was kicked, instead exile target player's graveyard. Create a 2/2 black Rogue creature token for each creature card exiled this way.",
            "Waste Management",
            &[],
            &["Instant".into()],
            &[],
        );
        let base = &parsed.abilities[0];
        let kicked = base.sub_ability.as_deref().unwrap();
        assert!(matches!(
            base.effect.as_ref(),
            Effect::ChangeZone {
                target: TargetFilter::Typed(_),
                ..
            }
        ));
        assert!(matches!(
            kicked.condition,
            Some(AbilityCondition::AdditionalCostPaidInstead)
        ));
        assert!(matches!(
            kicked.effect.as_ref(),
            Effect::ChangeZoneAll {
                target: TargetFilter::Player,
                ..
            }
        ));
        let rogue = kicked.sub_ability.as_deref().unwrap();
        assert_eq!(rogue.sub_link, SubAbilityLink::SequentialSibling);
        let Effect::Token { name, count, .. } = rogue.effect.as_ref() else {
            panic!("expected the shared Rogue token instruction");
        };
        assert_eq!(name, "Rogue");
        assert_eq!(
            count,
            &QuantityExpr::Ref {
                qty: QuantityRef::FilteredTrackedSetSize {
                    filter: Box::new(TargetFilter::Typed(TypedFilter::creature())),
                    caused_by: Some(crate::types::ability::ThisWayCause::Exiled),
                    destination: None,
                }
            }
        );
        assert_eq!(chain_nodes(base).len(), 3);
    }

    #[test]
    fn graveyard_shuffle_instead_replaces_draw_and_leaves_self_exile_separate() {
        // SHAPE — CR 614.15: The replacement starts with the graveyard shuffle.
        let finale = "Draw X cards. If X is 10 or more, instead shuffle your graveyard into your library, draw X cards, untap up to five lands, and you have no maximum hand size for the rest of the game.\nExile Finale of Revelation.";
        let revival = "As an additional cost to cast this spell, you may waterbend {6}. (While paying a waterbend cost, you can tap your artifacts and creatures to help. Each one pays for {1}.)\nDraw two cards. If this spell's additional cost was paid, instead shuffle your graveyard into your library, draw seven cards, and you have no maximum hand size for the rest of the game.\nExile Spirit Water Revival.";
        for (name, text, count) in [
            (
                "Finale of Revelation",
                finale,
                QuantityExpr::Ref {
                    qty: QuantityRef::Variable { name: "X".into() },
                },
            ),
            (
                "Spirit Water Revival",
                revival,
                QuantityExpr::Fixed { value: 7 },
            ),
        ] {
            let parsed =
                crate::parser::oracle::parse_oracle_text(text, name, &[], &["Sorcery".into()], &[]);
            let [draw, exile] = parsed.abilities.as_slice() else {
                panic!("{name}")
            };
            assert!(matches!(draw.effect.as_ref(), Effect::Draw { .. }));
            let replacement = draw.sub_ability.as_deref().unwrap();
            let redrawn = replacement.sub_ability.as_deref().unwrap();
            assert!(matches!(redrawn.effect.as_ref(), Effect::Shuffle { .. }));
            let next = redrawn.sub_ability.as_deref().unwrap();
            assert!(matches!(next.effect.as_ref(), Effect::Draw { count: n, .. } if *n == count));
            assert!(matches!(
                (&replacement.condition, count),
                (
                    Some(AbilityCondition::ConditionInstead { .. }),
                    QuantityExpr::Ref { .. }
                ) | (
                    Some(AbilityCondition::AdditionalCostPaidInstead),
                    QuantityExpr::Fixed { .. }
                )
            ));
            assert!(matches!(
                replacement.effect.as_ref(),
                Effect::ChangeZoneAll {
                    origin: Some(Zone::Graveyard),
                    destination: Zone::Library,
                    ..
                }
            ));
            assert!(matches!(
                exile.effect.as_ref(),
                Effect::ChangeZone {
                    target: TargetFilter::SelfRef,
                    destination: Zone::Exile,
                    ..
                }
            ));
        }
    }

    #[test]
    fn throne_of_empires_terminal_override_keeps_its_activated_kind() {
        let parsed = crate::parser::oracle::parse_oracle_text(
            "{1}, {T}: Create a 1/1 white Soldier creature token. Create five of those tokens instead if you control artifacts named Crown of Empires and Scepter of Empires.",
            "Throne of Empires",
            &[],
            &["Artifact".to_string()],
            &[],
        );
        let (base, replacement) = instead_antecedent(&parsed.abilities[0]);
        assert_eq!(base.kind, AbilityKind::Activated);
        assert_eq!(replacement.kind, base.kind);
        assert!(matches!(
            replacement.effect.as_ref(),
            Effect::Token { name, count: QuantityExpr::Fixed { value: 5 }, .. } if name == "Soldier"
        ));
        assert!(replacement.sub_ability.is_none());
    }

    /// The declaration itself, read off the parsed IR: the override clause names
    /// the Borg clause's `ClauseId`, not the counter clause's.
    #[test]
    fn those_tokens_instead_declares_the_token_clause_id() {
        let ir = parse_effect_chain_ir(
            "Put a quest counter on ~. Create a 1/1 colorless Borg artifact creature token. If ~ has six or more quest counters on it, create two of those tokens instead.",
            AbilityKind::Spell,
            &mut ParseContext::default(),
        );
        let token_clause = ir
            .clauses
            .iter()
            .find(|clause| matches!(clause.parsed.effect, Effect::Token { .. }))
            .expect("the Borg clause")
            .id;
        let declared = ir.clauses.iter().find_map(|clause| {
            if let ClauseDisposition::ReplaceMeaning {
                kind: ReplaceMeaningKind::Instead { antecedent, .. },
            } = &clause.disposition
            {
                Some(*antecedent)
            } else {
                None
            }
        });
        assert_eq!(declared, Some(Some(token_clause)));
    }
}
