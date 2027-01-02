//! CR 608.2c + CR 405.5: which objects and players each node of a pending stack
//! entry will act on when that entry resolves.

use crate::game::object_reads::Reader;
use std::borrow::Cow;

use super::deal_damage::PendingDamage;
use crate::game::ability_utils::{
    apply_instead_swap, flatten_specified_targets_in_chain, validate_targets_in_chain,
};
use crate::game::functioning_abilities::{active_replacements, replacement_functions_in_zone};
use crate::game::replacement::{
    find_applicable_replacements, is_stack_exit_exile_replacement, live_floating_replacements,
    replacement_registry,
};
use crate::game::{stack, targeting};
use crate::types::ability::{
    AbilityCondition, AbilityTag, DamageContextSnapshot, DamageSource, Effect, EffectOutcomeSignal,
    EffectScope, FilterProp, ObjectScope, ReplacementDefinition, ResolvedAbility, TapStateChange,
    TargetFilter, TargetRef, TypedFilter,
};
use crate::types::counter::CounterType;
use crate::types::game_state::{GameState, StackEntry, StackEntryKind};
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;
use crate::types::proposed_event::{CounterCause, CounterPlacement, ProposedEvent};
use crate::types::replacements::ReplacementEvent;
use crate::types::zones::Zone;

/// One node of a stack entry's chain and the objects and players its resolver
/// acts on.
#[derive(Debug, Clone)]
pub struct NodeReach<'a> {
    /// The node as it sits on the stack.
    pub node: &'a ResolvedAbility,
    /// What the node's resolver acts on (see [`stack_entry_node_reach`]).
    pub acted_on: Vec<TargetRef>,
    /// CR 608.2h: the bound dealer’s live or last-known characteristics.
    pub damage_source: Option<DamageContextSnapshot>,
    /// Amounts bound by the performed damage instruction.
    pub damage_shares: Vec<(TargetRef, u32)>,
}

impl NodeReach<'_> {
    /// CR 601.2d: known damage before replacement and prevention, if any.
    pub fn damage_to(&self, target: &TargetRef) -> Option<u32> {
        if !self.acted_on.contains(target) {
            return None;
        }
        self.damage_shares
            .iter()
            .find_map(|(recipient, amount)| (recipient == target).then_some(*amount))
    }
}

/// CR 608.2c: each node of `entry`'s chain (the node, then its `sub_ability`
/// subtree, then its `else_ability` subtree), paired with the objects and
/// players its resolver will act on: its reach, assuming optional choices are
/// taken. A "you may", an unless cost, and an "if you do" after a "you may"
/// are answered as if the node is performed. The answer names what a node's
/// instruction is applied to; whether the instruction changes it is not
/// predicted.
///
/// Each node is answered on the copy of the board `resolution_board` builds,
/// as the entry stands before its first instruction runs. A node below an
/// instruction that may change what the node's answer reads answers nothing
/// (`reads_what_was_written`). A node below an instruction whose changes this
/// authority cannot bound (`instruction_writes`) answers nothing, and so does a
/// node that repeats, resolves once per chosen player, or waits on a condition
/// only its resolution decides; every node below such a node answers nothing
/// too.
///
/// CR 405.5: a stack object above `entry` resolves first, so it is never in the
/// answer.
///
/// `pub` so `phase-ai`'s stack readers ask the engine which objects a pending
/// node acts on instead of re-deriving the resolvers' binding.
pub fn stack_entry_node_reach<'a>(state: &GameState, entry: &'a StackEntry) -> Vec<NodeReach<'a>> {
    stack_entry_node_reach_gated(state, entry, ReplacementGate::Applies)
}

/// Whether a replacement effect that may apply to a node's proposed event makes it answer
/// nothing (CR 614.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReplacementGate {
    /// A node a replacement may apply to answers nothing.
    Applies,
    /// A node answers what its resolver acts on whatever replacement may apply.
    ReadThrough,
}

/// [`stack_entry_node_reach`] with the replacement gate `gate`.
pub(crate) fn stack_entry_node_reach_gated<'a>(
    state: &GameState,
    entry: &'a StackEntry,
    gate: ReplacementGate,
) -> Vec<NodeReach<'a>> {
    entry_reach(state, entry, gate, None)
}

impl super::deal_damage::CombatDamageForecast<'_> {
    /// The entry binds its own resolution context, but no instruction has
    /// changed the functioning objects when the replacement gate runs.
    pub fn stack_reach<'a>(&mut self, entry: &'a StackEntry) -> Vec<NodeReach<'a>> {
        entry_reach(
            self.original(),
            entry,
            ReplacementGate::Applies,
            Some(self.prepare()),
        )
    }
}

fn entry_reach<'a, 'board>(
    state: &'board GameState,
    entry: &'a StackEntry,
    gate: ReplacementGate,
    replacements: Option<&crate::game::replacement::PreparedDamageReplacements<'board>>,
) -> Vec<NodeReach<'a>> {
    let Some(root) = entry.ability() else {
        return Vec::new();
    };
    #[cfg(feature = "test-support")]
    crate::game::perf_counters::record_stack_entry_reach();
    let resolves_first: Vec<ObjectId> = state
        .stack
        .iter()
        .position(|e| e.id == entry.id)
        .map(|index| state.stack.iter().skip(index + 1).map(|e| e.id).collect())
        .unwrap_or_default();
    let (mut board, prepared) = match resolution_board(state, entry, root) {
        Some((board, prepared)) => (Some(board), Cow::Owned(prepared)),
        None => (None, Cow::Borrowed(root)),
    };
    // An independent entry shares lazy static discovery across all its damage
    // events. Only a caller with a prepared board can also seed the index.
    let local;
    let replacements = match replacements {
        Some(shared) => {
            if let Some(board) = &mut board {
                shared.seed_index(board);
            }
            shared
        }
        None => {
            local = crate::game::replacement::PreparedDamageReplacements::new(state);
            &local
        }
    };
    let walk = Walk {
        replacements,
        root: &prepared,
        resolves_first: &resolves_first,
        gate,
    };
    let mut reaches = Vec::new();
    walk.push_node(
        board.as_ref(),
        root,
        &prepared,
        Cow::Borrowed(&prepared),
        &Before::default(),
        &mut reaches,
    );
    reaches
}

/// A copy of `state` as `stack::resolve_top` leaves it just before `entry`'s
/// first instruction runs, paired with `root` as `resolve_top` rewrites it
/// (`stack::bind_resolving_ability_referents`). On the copy `entry` is the
/// resolving entry, the one `targeting::resolving_root_ability` reads a
/// `ParentTargetSlot` from, and its resolution scope is bound by
/// `stack::bind_resolution_scope`, so a trigger's "that player" or "that
/// spell" reads this entry's own trigger event and event batch.
///
/// `None` when `resolve_top` would not run the chain's instructions as they
/// stand: a CR 603.4 intervening-if that is false, a spell whose control
/// changed on the stack (CR 608.2c + CR 109.5: `resolve_top` re-stamps its
/// controller), a required target that has not been chosen
/// (`stack::has_missing_required_stack_targets`), or a CR 608.2b declared
/// target that is no longer legal.
pub(crate) fn resolution_board(
    state: &GameState,
    entry: &StackEntry,
    root: &ResolvedAbility,
) -> Option<(GameState, ResolvedAbility)> {
    if matches!(entry.kind, StackEntryKind::Spell { .. })
        && stack::stack_object_controller(state, entry) != root.controller
    {
        return None;
    }
    let mut board = state.clone();
    let batch = board.stack_trigger_event_batches.remove(&entry.id);
    // `resolve_top` clears the trigger event when a resolution completes, so
    // one in progress now is not `entry`'s.
    board.current_trigger_event = None;
    board.current_trigger_events.clear();
    // `resolve_top` clears the self-move re-latch before a resolution begins, so
    // one set now is another resolution's.
    board.resolution_source_relatch = None;
    board.resolving_stack_entry = Some(entry.clone());
    if !stack::bind_resolution_scope(&mut board, entry, batch) {
        return None;
    }
    let mut prepared = root.clone();
    stack::bind_resolving_ability_referents(&board, entry, &mut prepared);
    if stack::has_missing_required_stack_targets(&board, &prepared) {
        return None;
    }
    let declared = flatten_specified_targets_in_chain(&prepared);
    let legal = flatten_specified_targets_in_chain(&validate_targets_in_chain(&board, &prepared));
    if legal != declared {
        return None;
    }
    super::reset_top_level_resolution_state(&mut board);
    super::count_top_level_resolution(&mut board, &prepared);
    Some((board, prepared))
}

/// Where a node sits among the instructions its entry runs.
#[derive(Default)]
struct Before {
    /// Whether any instruction of the entry runs before the node.
    later: bool,
    /// The instruction the node follows is a "you may".
    after_optional: bool,
    /// What the instructions that run before the node may have changed.
    written: Written,
}

/// CR 608.2c + CR 608.2h: what the instructions an entry runs before a node
/// may have changed, for instructions whose changes `instruction_writes`
/// bounds.
#[derive(Clone, Default)]
struct Written {
    /// Some instruction changed the game.
    anything: bool,
    /// Zones an instruction may move cards out of.
    moved_from: Vec<Zone>,
    /// The events that replacement effects an instruction created replace.
    replacements: Vec<ReplacementEvent>,
}

impl Written {
    fn changed() -> Self {
        Written {
            anything: true,
            ..Written::default()
        }
    }

    fn and(mut self, other: Written) -> Self {
        self.anything |= other.anything;
        self.moved_from.extend(other.moved_from);
        self.replacements.extend(other.replacements);
        self
    }
}

struct Walk<'w, 'board> {
    replacements: &'w crate::game::replacement::PreparedDamageReplacements<'board>,
    /// The root as `resolution_board` rewrote it. The chain resolver copies its
    /// `context` to every later instruction (`apply_parent_chain_context`).
    root: &'w ResolvedAbility,
    resolves_first: &'w [ObjectId],
    gate: ReplacementGate,
}

/// Whether a node's own instruction runs.
enum Runs {
    Yes,
    /// Its effect is skipped and the nodes below it run as they would.
    NotItself,
    /// It does not run; the nodes below it are not answered.
    No,
}

impl Walk<'_, '_> {
    /// `prepared` is `node` as `resolution_board` rewrote it, and `bound` is
    /// `prepared` holding the targets it resolves with: its own, or the ones its
    /// parent hands it.
    fn push_node<'a>(
        &self,
        board: Option<&GameState>,
        node: &'a ResolvedAbility,
        prepared: &ResolvedAbility,
        bound: Cow<'_, ResolvedAbility>,
        before: &Before,
        reaches: &mut Vec<NodeReach<'a>>,
    ) {
        let board = board.filter(|_| resolves_once_as_bound(&bound));
        // CR 608.2c: an "instead" node replaces this node's effect when its
        // condition holds, and is consumed either way.
        let instead = node
            .sub_ability
            .as_deref()
            .zip(prepared.sub_ability.as_deref())
            .filter(|(_, sub)| super::is_instead_override(sub));
        let swap = match (board, instead) {
            (Some(board), Some((_, sub))) => self.instead_swap(board, &bound, sub, before),
            _ => Some(false),
        };
        let swapped = swap == Some(true);
        let performed = match instead.filter(|_| swapped) {
            Some((_, sub)) => Cow::Owned(apply_instead_swap(&bound, sub)),
            None => Cow::Borrowed(bound.as_ref()),
        };
        let board = board.filter(|_| swap.is_some() && resolves_once_as_bound(&performed));
        let runs = board.map_or(Runs::No, |board| self.runs(board, &performed, before));
        let (acted_on, damage_source) = match (board, &runs) {
            (Some(board), Runs::Yes)
                if !names_resolution_product(&performed.effect)
                    && !names_unbound_referent(board, &performed) =>
            {
                let declared = if swapped {
                    performed.as_ref()
                } else {
                    prepared
                };
                let damage = PendingDamage::bind(board, &performed);
                let acted_on = self.acted_on(board, declared, &performed, damage.as_ref(), before);
                if acted_on.is_empty()
                    || reads_what_was_written(board, &performed, &acted_on, damage.as_ref(), before)
                {
                    (Vec::new(), None)
                } else {
                    (acted_on, damage.and_then(|damage| damage.dealer_snapshot))
                }
            }
            _ => (Vec::new(), None),
        };
        let written = board.and_then(|board| {
            instruction_writes(board, &performed, &acted_on, &before.written)
                .map(|own| before.written.clone().and(own))
        });
        let board = board.filter(|_| !matches!(runs, Runs::No));
        let (own, instead_answer) = if swapped {
            (Vec::new(), acted_on)
        } else {
            (acted_on, Vec::new())
        };
        reaches.push(NodeReach {
            node,
            damage_source: if swapped { None } else { damage_source },
            damage_shares: super::deal_damage::pending_damage_shares(&performed, &own),
            acted_on: own,
        });
        for (edge, child) in node.child_links() {
            let prepared_child = prepared
                .child_links()
                .find_map(|(prepared_edge, child)| (prepared_edge == edge).then_some(child));
            debug_assert!(
                prepared_child.is_some(),
                "resolution rewrites keep the chain's shape"
            );
            let Some(prepared_child) = prepared_child else {
                continue;
            };
            let sequential = match edge {
                crate::types::game_state::ChainStep::SubAbility => true,
                crate::types::game_state::ChainStep::ElseAbility
                | crate::types::game_state::ChainStep::CoinFlipBranch { .. } => false,
            };
            if sequential && instead.is_some() {
                // What runs in this node's place when the swap happened. The
                // nodes below it are not answered.
                reaches.push(NodeReach {
                    node: child,
                    damage_shares: super::deal_damage::pending_damage_shares(
                        &performed,
                        &instead_answer,
                    ),
                    acted_on: instead_answer.clone(),
                    damage_source,
                });
                push_unanswered_below(child, reaches);
                continue;
            }
            // Neither an ordinary else nor an unselected coin outcome is answered.
            let handed = board
                .filter(|_| sequential)
                .zip(written.clone())
                .zip(handed_child(&performed, prepared_child));
            let Some(((child_board, written), child_bound)) = handed else {
                reaches.push(NodeReach {
                    node: child,
                    acted_on: Vec::new(),
                    damage_source: None,
                    damage_shares: Vec::new(),
                });
                push_unanswered_below(child, reaches);
                continue;
            };
            self.push_node(
                Some(child_board),
                child,
                prepared_child,
                child_bound,
                &Before {
                    later: true,
                    after_optional: performed.optional,
                    written,
                },
                reaches,
            );
        }
    }

    /// CR 608.2c: whether `sub`, an "instead" node, replaces `bound`'s effect.
    /// `None` below the entry's first instruction, where this authority does not
    /// answer an "instead" node.
    fn instead_swap(
        &self,
        board: &GameState,
        bound: &ResolvedAbility,
        sub: &ResolvedAbility,
        before: &Before,
    ) -> Option<bool> {
        (!before.later).then(|| super::instead_swap_applies(board, bound, sub))
    }

    /// The checks the chain resolver makes before `ability`'s instruction
    /// runs, in its order.
    fn runs(&self, board: &GameState, ability: &ResolvedAbility, before: &Before) -> Runs {
        if let Some(condition) = &ability.condition {
            if self.condition_holds(board, condition, ability, before) != Some(true) {
                return Runs::No;
            }
        }
        if super::fails_shared_quality(board, ability) {
            return Runs::NotItself;
        }
        Runs::Yes
    }

    /// CR 608.2c: `condition` as the chain resolver evaluates it for `ability`,
    /// or `None` where it reads something an earlier instruction of the entry
    /// can change.
    fn condition_holds(
        &self,
        board: &GameState,
        condition: &AbilityCondition,
        ability: &ResolvedAbility,
        before: &Before,
    ) -> Option<bool> {
        if !before.later {
            return Some(super::evaluate_condition(condition, board, ability));
        }
        if before.after_optional
            && matches!(
                condition,
                AbilityCondition::EffectOutcome {
                    signal: EffectOutcomeSignal::OptionalEffectPerformed,
                }
            )
        {
            // "If you do" after a "you may": answered as if the player does.
            return Some(true);
        }
        is_fixed_before_resolution(condition)
            .then(|| super::evaluate_condition(condition, board, &self.with_root_context(ability)))
    }

    /// `ability` holding the root's context, as the chain resolver hands it to
    /// every later instruction.
    fn with_root_context(&self, ability: &ResolvedAbility) -> ResolvedAbility {
        let mut owned = ability.clone();
        owned.context = self.root.context.clone();
        owned
    }

    /// What `bound`'s resolver acts on, or nothing where a replacement effect may
    /// apply. `push_node` asks only for a node whose referents are bound before its
    /// entry resolves (`names_resolution_product`, `names_unbound_referent`), and
    /// `damage` is its `PendingDamage`, if it deals damage.
    fn acted_on(
        &self,
        board: &GameState,
        declared: &ResolvedAbility,
        bound: &ResolvedAbility,
        damage: Option<&PendingDamage>,
        before: &Before,
    ) -> Vec<TargetRef> {
        let acted_on: Vec<TargetRef> = node_acted_on(board, declared, bound, damage)
            .into_iter()
            .filter(|target| {
                !matches!(target, TargetRef::Object(id) if self.resolves_first.contains(id))
            })
            .collect();
        match self.gate {
            ReplacementGate::Applies
                if replacement_may_apply(
                    board,
                    bound,
                    &acted_on,
                    damage,
                    before,
                    self.replacements,
                ) =>
            {
                Vec::new()
            }
            ReplacementGate::Applies | ReplacementGate::ReadThrough => acted_on,
        }
    }
}

/// `node`'s subtree below it, every node answering nothing.
fn push_unanswered_below<'a>(node: &'a ResolvedAbility, reaches: &mut Vec<NodeReach<'a>>) {
    for (_, child) in node.child_links() {
        reaches.push(NodeReach {
            node: child,
            acted_on: Vec::new(),
            damage_source: None,
            damage_shares: Vec::new(),
        });
        push_unanswered_below(child, reaches);
    }
}

/// A node that acts once, on targets fixed before its entry resolves. For any
/// other node the node and every node below it answer nothing:
/// - the chain resolver repeats a `player_scope` node once for each player in
///   the scope, with that player acting;
/// - it resolves a node over "any number of target players" once per chosen
///   player;
/// - it repeats a `repeat_for` node, rebinding its referent per member where
///   the count is a population.
fn resolves_once_as_bound(bound: &ResolvedAbility) -> bool {
    bound.player_scope.is_none()
        && !super::resolves_for_each_target_player(bound)
        && bound.repeat_for.is_none()
}

/// A condition that reads only what the entry's context recorded when it was
/// cast: the costs paid, the zone and the phase it was cast from. The chain
/// resolver copies that context to every later instruction, and no
/// instruction of the entry changes it.
fn is_fixed_before_resolution(condition: &AbilityCondition) -> bool {
    match condition {
        AbilityCondition::AdditionalCostPaid { subject, .. } => matches!(
            subject,
            ObjectScope::Source | ObjectScope::Anaphoric | ObjectScope::Demonstrative
        ),
        AbilityCondition::AlternativeManaCostPaid
        | AbilityCondition::WasCast { .. }
        | AbilityCondition::CastDuringPhase { .. } => true,
        AbilityCondition::Not { condition } => is_fixed_before_resolution(condition),
        AbilityCondition::And { conditions } | AbilityCondition::Or { conditions } => {
            conditions.iter().all(is_fixed_before_resolution)
        }
        _ => false,
    }
}

/// CR 608.2c + CR 608.2h: a later instruction reads the game as the earlier
/// ones left it. What `ability`'s resolution may change, or `None` where this
/// authority cannot bound it, and then no node below it is answered.
/// `acted_on` is its answer and `before` what the instructions before it
/// changed.
///
/// NOTE: the `_` arm answers `None`. An instruction given an arm here must
/// change nothing `names_only_what_it_holds` says its resolvers read, beyond
/// what the returned `Written` records.
fn instruction_writes(
    board: &GameState,
    ability: &ResolvedAbility,
    acted_on: &[TargetRef],
    before: &Written,
) -> Option<Written> {
    match &ability.effect {
        // The chain resolver's `NoOp` arm only reports that it resolved.
        Effect::NoOp => Some(Written::default()),
        // Its `TargetOnly` arm only holds the targets chosen for it, unless it
        // holds an object under a scoped player, which it publishes to the
        // chain's tracked set.
        Effect::TargetOnly { .. } => (ability.scoped_player.is_none()
            || !ability
                .targets
                .iter()
                .any(|target| matches!(target, TargetRef::Object(_))))
        .then(Written::default),
        // CR 613.4c: a pump changes the power and toughness of what it acts
        // on.
        Effect::Pump { .. } => Some(Written::changed()),
        // CR 120.3: damage marks damage, adds or removes counters and changes
        // life totals. A damage node is answered only where
        // `replacement_may_apply` finds no replacement effect for its damage.
        Effect::DealDamage { .. } if !acted_on.is_empty() => Some(Written::changed()),
        // CR 701.19a: regeneration creates a replacement effect for its
        // permanent's next destruction.
        Effect::Regenerate { .. } => Some(Written {
            replacements: vec![ReplacementEvent::Destroy],
            ..Written::changed()
        }),
        // CR 701.25a: surveil moves cards from its player's library to their
        // graveyard, where no replacement effect may apply to that move.
        // CR 400.2 + CR 401.2: which cards those are is hidden, so the move is
        // judged on public facts alone.
        Effect::Surveil { target, .. } => {
            // CR 608.2b: a declared player whose target was illegal is not affected.
            let Some(player) = super::resolve_player_for_context_ref(board, ability, target) else {
                return Some(Written::default());
            };
            let moves: Vec<ProposedEvent> = (!board.library_of(player).is_empty())
                .then(|| hidden_library_move(Zone::Graveyard))
                .into_iter()
                .collect();
            let replaced = hidden_library_move_may_be_replaced(board, player, Zone::Graveyard)
                || replacement_may_come_to_apply(board, &moves, before);
            (!replaced).then(|| Written {
                moved_from: vec![Zone::Library],
                ..Written::changed()
            })
        }
        _ => None,
    }
}

/// CR 608.2c + CR 608.2h: whether an instruction before `bound` may have
/// changed what its answer `acted_on` reads. Any change may, unless
/// `names_only_what_it_holds` accepts `bound`; then only a move of an object it
/// names, or a replacement effect that may come to apply to an event its
/// resolver proposes.
fn reads_what_was_written(
    board: &GameState,
    bound: &ResolvedAbility,
    acted_on: &[TargetRef],
    damage: Option<&PendingDamage>,
    before: &Before,
) -> bool {
    let written = &before.written;
    if !written.anything {
        return false;
    }
    if !names_only_what_it_holds(bound) {
        return true;
    }
    let moved = acted_on
        .iter()
        .chain(&bound.targets)
        .any(|target| match target {
            TargetRef::Object(id) => board
                .objects
                .get(id)
                .is_none_or(|object| written.moved_from.contains(&object.zone)),
            TargetRef::Player(_) => false,
        });
    moved
        || replacement_may_come_to_apply(
            board,
            &proposed_events(board, bound, acted_on, damage, before),
            written,
        )
}

/// A node whose resolver chooses what it acts on from referents fixed before
/// its entry resolves, such as its entry's targets and root slots, its source,
/// its trigger event and its controller. A node whose targets must share a
/// quality (`fails_shared_quality`) reads their characteristics.
fn names_only_what_it_holds(bound: &ResolvedAbility) -> bool {
    super::effect_target_filter(&bound.effect)
        .is_none_or(|filter| super::extract_shares_quality_props(filter).is_empty())
        && matches!(
            bound.effect,
            Effect::Counter { .. }
                | Effect::Fight { .. }
                | Effect::DealDamage { .. }
                | Effect::Destroy { .. }
                | Effect::LoseLife { .. }
        )
}

/// CR 614.1: whether a replacement effect may come to apply to one of
/// `events` once the instructions `written` records have run: one they
/// created, or any replacement effect for that kind of event that an object
/// carries or the game holds, whatever its condition reads now.
fn replacement_may_come_to_apply(
    board: &GameState,
    events: &[ProposedEvent],
    written: &Written,
) -> bool {
    if !written.anything {
        return false;
    }
    let registry = replacement_registry();
    let replaces_kind = |kind: &ReplacementEvent, host: ObjectId, event: &ProposedEvent| {
        registry
            .get(kind)
            .is_some_and(|handler| (handler.matcher)(event, host, board))
    };
    let replaces = |definition: &ReplacementDefinition, host: ObjectId, event: &ProposedEvent| {
        if !replaces_kind(&definition.event, host, event) {
            return false;
        }
        // Destination zone gate (CR 614.6)
        if let (Some(dest), ProposedEvent::ZoneChange { to, .. }) =
            (definition.destination_zone, event)
        {
            if *to != dest {
                return false;
            }
        }
        // Ownership gate on known objects (CR 108.3: card ownership is immutable)
        if let Some(object_id) = event.affected_object_id() {
            if let Some(object) = board.objects.get(&object_id) {
                if let Some(valid_card) = &definition.valid_card {
                    if !evaluate_ownership_filter(valid_card, host, object.owner, board, definition)
                    {
                        return false;
                    }
                }
            }
        }
        true
    };
    events.iter().any(|event| {
        // `instruction_writes` records only regeneration shields, each of
        // which replaces an event on the permanent it protects.
        written.replacements.iter().any(|kind| {
            event
                .affected_object_id()
                .is_some_and(|host| replaces_kind(kind, host, event))
        }) || active_replacements(board)
            .any(|(_, object, definition)| replaces(definition, object.id, event))
            || live_floating_replacements(board)
                .any(|(host, definition)| replaces(definition, host, event))
    })
}

/// `child` holding the targets it resolves with when the chain resolver reaches
/// it after `parent`, or `None` where they are set during the resolution.
pub(super) fn handed_child<'c>(
    parent: &ResolvedAbility,
    child: &'c ResolvedAbility,
) -> Option<Cow<'c, ResolvedAbility>> {
    let produced_during_resolution = parent.forward_result
        || super::is_each_target_damage_sub(&child.effect)
        || (child.targets.is_empty()
            && parent.targets.is_empty()
            && super::effect_refs_parent_target(&child.effect));
    if produced_during_resolution {
        return None;
    }
    match super::one_sided_fight_subject_binding(parent, child) {
        // CR 120.1: the parent's object deals the damage, bound as the chain
        // resolver binds it.
        Some(subject @ super::OneSidedFightSubject::Prepend(_)) => {
            let mut handed = child.clone();
            super::bind_one_sided_fight_subject(&mut handed, subject);
            return Some(Cow::Owned(handed));
        }
        Some(super::OneSidedFightSubject::Illegal) => return None,
        None => {}
    }
    if !child.targets.is_empty() || parent.targets.is_empty() {
        return Some(Cow::Borrowed(child));
    }
    // CR 608.2c: the ordinary descent hands an undeclared child
    // `inherited_parent_occurrences`; a descent that waits on a player's choice
    // first hands it the parent's targets where `should_propagate_parent_targets`
    // holds. Answer only where the two agree.
    let inherited = super::inherited_parent_occurrences(parent, child);
    let after_a_choice = if super::should_propagate_parent_targets(parent, child) {
        parent.target_occurrences()
    } else {
        Vec::new()
    };
    (inherited == after_a_choice).then(|| {
        let mut handed = child.clone();
        handed.replace_target_occurrences(inherited);
        Cow::Owned(handed)
    })
}

/// A node that reads its trigger event or its parent's target when the copy
/// binds neither. It answers nothing, not what its resolver binds without a
/// referent: for a spell's unhanded `Counter { target: ParentTarget }`, the
/// spell itself.
fn names_unbound_referent(board: &GameState, bound: &ResolvedAbility) -> bool {
    bound.targets.is_empty()
        && board.current_trigger_event.is_none()
        && super::effect_parent_ref_slots(&bound.effect)
            .into_iter()
            .any(super::hydratable_event_context_filter)
}

/// CR 608.2c: a referent an earlier instruction of this entry's own resolution
/// produces (a tracked set, the token created, the card revealed or moved "this
/// way"). Before the entry resolves, that state belongs to other resolutions; a
/// tracked set read now is an earlier resolution's.
fn names_resolution_product(effect: &Effect) -> bool {
    super::effect_parent_ref_slots(effect)
        .into_iter()
        .any(|filter| {
            super::filter_references_tracked_set(filter)
                || crate::game::filter::filter_contains_last_created(filter)
                || crate::game::filter::filter_contains_last_zone_changed(filter)
                || crate::types::ability::filter_contains(filter, &|inner| {
                    matches!(inner, TargetFilter::LastRevealed)
                })
        })
}

/// CR 614.1 + CR 616.1: a replacement effect on the board may apply to an event
/// `bound`'s resolver proposes for something in `acted_on`. A replacement can
/// move the event to another object or player, or add an instruction that acts
/// on one; this authority does not apply replacements. The exile of a spell as it
/// leaves the stack does neither: it changes only where that spell goes.
fn replacement_may_apply(
    board: &GameState,
    bound: &ResolvedAbility,
    acted_on: &[TargetRef],
    damage: Option<&PendingDamage>,
    before: &Before,
    replacements: &crate::game::replacement::PreparedDamageReplacements<'_>,
) -> bool {
    let hidden_move_replaced =
        non_mill_library_edge_destination(&bound.effect).is_some_and(|destination| {
            acted_on.iter().any(|target| {
                matches!(target, TargetRef::Player(player)
                    if hidden_library_move_may_be_replaced(board, *player, destination))
            })
        });
    hidden_move_replaced
        || proposed_events(board, bound, acted_on, damage, before)
            .iter()
            .any(|event| {
                if matches!(event, ProposedEvent::Damage { .. }) {
                    replacements.resolution_has_replacement(board, event)
                } else {
                    find_applicable_replacements(board, event, replacement_registry())
                        .into_iter()
                        .any(|rid| !is_stack_exit_exile_replacement(rid))
                }
            })
}

/// CR 701.17a: where a `Mill` node moves cards off its player's library edge
/// without milling them (a bottom-edge move, Cellar Door; Grenzo, Dungeon
/// Warden; or a top-edge move to a zone other than the graveyard), the zone
/// they go to.
fn non_mill_library_edge_destination(effect: &Effect) -> Option<Zone> {
    match effect {
        Effect::Mill {
            destination,
            position,
            ..
        } if !super::mill::is_mill_move(*destination, position) => Some(*destination),
        _ => None,
    }
}

/// A move of an unnamed card from a library to `destination`. `ObjectId(0)`
/// names no object: it stands for a card in a hidden zone, which no answer may
/// tell apart (see `hidden_library_move_may_be_replaced`).
fn hidden_library_move(destination: Zone) -> ProposedEvent {
    ProposedEvent::zone_change(ObjectId(0), Zone::Library, destination, None)
}

/// CR 400.2 + CR 401.2 + CR 614.1: whether a replacement effect may apply to
/// moving a card from `player`'s library to `destination`, where the library
/// is a face-down pile in a hidden zone and so which card moves is not public.
/// The answer reads only public facts (the library's size, the game's format,
/// and the replacement effects of objects in public zones), so neither the
/// order nor the membership of the pile can change it.
///
/// The moved card's characteristics are unknown, so any replacement that could
/// apply to some card may apply. A definition is set aside only on facts that
/// need no knowledge of that card: its event kind, its destination zone, and
/// a `valid_card` that names its own host, which sits in a public zone and so
/// is not the hidden card. The definitions read are those the live candidate
/// scan reads: those of objects in public zones, and the floating ones a
/// resolved spell or ability left standing (CR 611.2a; Magus of the Will's "If
/// a card would be put into your graveyard from anywhere this turn, exile that
/// card instead"). The replacements of objects in hidden zones are not
/// public. The resolver currently does not admit the hidden card's own
/// from-anywhere redirect when it declares no active zones. It does admit
/// the card's own entry replacement (CR 614.12), so a move onto the
/// battlefield is always answered as possibly replaced.
fn hidden_library_move_may_be_replaced(
    board: &GameState,
    player: PlayerId,
    destination: Zone,
) -> bool {
    if board.library_of(player).is_empty() {
        return false;
    }
    match destination {
        // CR 614.12: the moved card's own entry replacements apply as it
        // enters, and those are hidden.
        Zone::Battlefield => return true,
        // CR 903.9b: a commander put into a hand or library may be put into
        // the command zone instead; whether one is in the pile is not read.
        Zone::Hand | Zone::Library if board.format_config.command_zone => return true,
        _ => {}
    }
    let event = hidden_library_move(destination);
    let registry = replacement_registry();
    let may_apply = |host: ObjectId, definition: &ReplacementDefinition| {
        definition
            .destination_zone
            .is_none_or(|zone| zone == destination)
            && !matches!(definition.valid_card, Some(TargetFilter::SelfRef))
            && registry
                .get(&definition.event)
                .is_some_and(|handler| (handler.matcher)(&event, host, board))
            && replacement_valid_card_admits_library_owner(definition, host, player, board)
    };
    active_replacements(board).any(|(_, host, definition)| {
        host.zone.is_public()
            && replacement_functions_in_zone(host, definition)
            && may_apply(host.id, definition)
    }) || live_floating_replacements(board).any(|(host, definition)| may_apply(host, definition))
}

/// Evaluates the ownership component of a replacement's `valid_card` filter
/// against the known owner of a hidden library card (the library's owner).
/// Evaluates the ownership component of a replacement's `valid_card` filter
/// against the known owner of a hidden library card (the library's owner).
/// CR 400.3 + CR 109.5: cards go to their owner's graveyard, so a replacement
/// for "your graveyard" (Owned { You }) only applies to cards owned by the
/// replacement's controller.
fn replacement_valid_card_admits_library_owner(
    definition: &ReplacementDefinition,
    host: ObjectId,
    library_owner: PlayerId,
    board: &GameState,
) -> bool {
    let Some(valid_card) = &definition.valid_card else {
        return true; // No filter = admits all
    };

    // Extract ownership filter from valid_card and evaluate it
    evaluate_ownership_filter(valid_card, host, library_owner, board, definition)
}

fn evaluate_ownership_filter(
    filter: &TargetFilter,
    host: ObjectId,
    card_owner: PlayerId,
    board: &GameState,
    definition: &ReplacementDefinition,
) -> bool {
    let source_controller = board
        .objects
        .get(&host)
        .map(|obj| obj.controller)
        .or(definition.source_controller);
    let source_ctx = crate::game::filter::SourceContext::for_controller(host, source_controller);
    evaluate_ownership_filter_inner(filter, &source_ctx, card_owner, board)
}

fn evaluate_ownership_filter_inner(
    filter: &TargetFilter,
    source_ctx: &crate::game::filter::SourceContext<'_>,
    card_owner: PlayerId,
    board: &GameState,
) -> bool {
    match filter {
        TargetFilter::Typed(TypedFilter { properties, .. }) => {
            // Check if any Owned property admits the card owner.
            // If there are no Owned properties, there is no ownership constraint.
            let mut has_owned = false;
            for prop in properties {
                if let FilterProp::Owned { controller } = prop {
                    has_owned = true;
                    if crate::game::filter::owned_axis_admits(
                        board, source_ctx, controller, card_owner,
                    ) {
                        return true;
                    }
                }
                // Non-ownership properties don't constrain ownership
            }
            // If no Owned properties, no ownership constraint = admits all
            !has_owned
        }
        TargetFilter::And { filters } => {
            // All sub-filters must admit
            filters
                .iter()
                .all(|f| evaluate_ownership_filter_inner(f, source_ctx, card_owner, board))
        }
        TargetFilter::Or { filters } => {
            // At least one sub-filter must admit
            filters
                .iter()
                .any(|f| evaluate_ownership_filter_inner(f, source_ctx, card_owner, board))
        }
        TargetFilter::Not { filter } => {
            !evaluate_ownership_filter_inner(filter, source_ctx, card_owner, board)
        }
        TargetFilter::SelfRef => false, // Already excluded by caller
        _ => true, // Other filters don't constrain ownership for hidden library cards
    }
}

/// The events `bound`'s resolver proposes to the replacement pipeline for what
/// is in `acted_on`. Damage carries the amount its resolver would deal, and
/// nothing is proposed for 0 (CR 120.8). Every other count is 1.
fn proposed_events(
    board: &GameState,
    bound: &ResolvedAbility,
    acted_on: &[TargetRef],
    pending_damage: Option<&PendingDamage>,
    before: &Before,
) -> Vec<ProposedEvent> {
    let objects: Vec<ObjectId> = acted_on
        .iter()
        .filter_map(|target| match target {
            TargetRef::Object(id) => Some(*id),
            TargetRef::Player(_) => None,
        })
        .collect();
    let players = acted_on.iter().filter_map(|target| match target {
        TargetRef::Player(id) => Some(*id),
        TargetRef::Object(_) => None,
    });
    let source = Some(bound.source_id);
    // CR 400.7 + CR 609.7a: a shield for a chosen source matches the object the dealer was
    // bound as, so the event carries that incarnation, as the resolver's does.
    // CR 608.2c + CR 608.2h: the amount is determined as the damage is dealt, so after an
    // instruction that changed the game the board's amount is out of date, and a 0 may no
    // longer be one (Ambuscade: "gets +1/+0", then "damage equal to its power").
    let damage = |(source_id, source_incarnation): (ObjectId, Option<u64>),
                  target: TargetRef,
                  amount: u32| {
        let amount = if before.written.anything {
            amount.max(1)
        } else {
            amount
        };
        (amount > 0).then(|| ProposedEvent::Damage {
            source_id,
            target,
            amount,
            is_combat: false,
            source_name: None,
            source_incarnation,
            applied: Default::default(),
        })
    };
    let add_counters = |counter_type: &CounterType, ability_tag: Option<AbilityTag>| {
        objects
            .iter()
            .map(|id| ProposedEvent::AddCounter {
                placement: CounterPlacement::Object {
                    actor: bound.controller,
                    object_id: *id,
                    counter_type: counter_type.clone(),
                    // CR 614.16: `PutCounter` / `MultiplyCounter` are
                    // resolving-effect instructions (`Other` would
                    // misclassify this reach candidate as cost/TBA).
                    cause: CounterCause::ResolvingEffect,
                    ability_tag,
                },
                count: 1,
                applied: Default::default(),
            })
            .collect::<Vec<_>>()
    };
    let moves = |destinations: &[Zone]| -> Vec<ProposedEvent> {
        objects
            .iter()
            .filter_map(|id| board.objects.get(id).map(|object| (*id, object.zone)))
            .flat_map(|(id, from)| {
                destinations
                    .iter()
                    .map(move |to| ProposedEvent::zone_change(id, from, *to, source))
            })
            .collect()
    };
    match &bound.effect {
        // Damage from each object the resolver deals it from to each
        // recipient, the object itself among them ("and X damage to itself").
        // `EachTarget` dealers each deal their own amount, which is not read here.
        Effect::DealDamage { damage_source, .. } => {
            let shares = if matches!(damage_source, Some(DamageSource::EachTarget)) {
                acted_on.iter().map(|target| (target.clone(), 1)).collect()
            } else {
                super::deal_damage::proposed_damage_shares(board, bound, acted_on)
            };
            pending_damage
                .into_iter()
                .flat_map(|pending| pending.dealers.iter().copied())
                .flat_map(|dealer| {
                    shares
                        .iter()
                        .filter_map(move |(target, amount)| damage(dealer, target.clone(), *amount))
                })
                .collect()
        }
        // CR 701.14a + CR 701.14c: each fighter deals damage to the other, and
        // a creature that fights itself deals damage to itself.
        Effect::Fight { .. } => super::fight::resolve_fight_fighters(board, bound)
            .ok()
            .flatten()
            .into_iter()
            .flat_map(|(subject, fought)| super::fight::fight_portions(board, subject, fought))
            .filter_map(|(dealer, target, amount)| {
                damage(
                    (dealer.source_id, dealer.source_incarnation),
                    target,
                    amount,
                )
            })
            .collect(),
        Effect::Destroy {
            cant_regenerate, ..
        } => objects
            .iter()
            .map(|id| ProposedEvent::Destroy {
                object_id: *id,
                source,
                cant_regenerate: *cant_regenerate,
                applied: Default::default(),
            })
            .chain(moves(&[Zone::Graveyard]))
            .collect(),
        Effect::Sacrifice { .. } => objects
            .iter()
            .map(|id| ProposedEvent::Sacrifice {
                object_id: *id,
                player_id: bound.controller,
                applied: Default::default(),
            })
            .chain(moves(&[Zone::Graveyard]))
            .collect(),
        // CR 608.2c: a scalar move and the selected-object library move are
        // classified by the one authority the AI's removal readers share.
        Effect::ChangeZone { .. } | Effect::ChangeZoneAll { .. } => {
            super::bound_object_move_destination(&bound.effect)
                .map(|destination| moves(&[destination]))
                .unwrap_or_default()
        }
        Effect::Bounce { destination, .. } => moves(&[destination.unwrap_or(Zone::Hand)]),
        Effect::Counter { .. } => moves(&[Zone::Graveyard, Zone::Exile, Zone::Hand, Zone::Library]),
        Effect::DiscardCard { .. } => objects
            .iter()
            .filter_map(|id| board.objects.get(id))
            .map(|object| ProposedEvent::Discard {
                player_id: object.owner,
                object_id: object.id,
                source_id: source,
                source_controller: None,
                caused_by_effect: true,
                discard_frame: None,
                applied: Default::default(),
            })
            .chain(moves(&[Zone::Graveyard]))
            .collect(),
        Effect::LoseLife { .. } => players
            .map(|player_id| ProposedEvent::LifeLoss {
                player_id,
                amount: 1,
                applied: Default::default(),
                damage_source: Default::default(),
            })
            .collect(),
        // CR 614.1a: "instead" effects may replace the gain (Boon Reflection,
        // Tainted Remedy).
        Effect::GainLife { .. } => players
            .map(|player_id| ProposedEvent::LifeGain {
                player_id,
                amount: 1,
                applied: Default::default(),
                damage_source: Default::default(),
            })
            .collect(),
        // CR 614.1a: the energy placement `energy::add_energy_core` proposes,
        // which counter "instead" effects may replace (Lae'zel, Vlaakith's
        // Champion; Vorinclex, Monstrous Raider).
        Effect::GainEnergy { .. } => players
            .map(|player_id| ProposedEvent::AddCounter {
                placement: CounterPlacement::Energy {
                    actor: bound.controller,
                    player_id,
                    cause: CounterCause::ResolvingEffect,
                },
                count: 1,
                applied: Default::default(),
            })
            .collect(),
        // CR 701.17a: only a top-edge move into a graveyard is a mill, so only it
        // proposes `Mill`. Any other edge (Cellar Door; Grenzo, Dungeon Warden)
        // is an ordinary library→zone move of a hidden card, which
        // `replacement_may_apply` judges through
        // `hidden_library_move_may_be_replaced` rather than by naming a card.
        Effect::Mill {
            destination,
            position,
            ..
        } if super::mill::is_mill_move(*destination, position) => players
            .map(|player_id| ProposedEvent::Mill {
                player_id,
                count: 1,
                destination: *destination,
                applied: Default::default(),
            })
            .collect(),
        // CR 702.43a: mirror the PutCounter resolver's origin stamp (counters.rs::resolved_counter_additions) so an origin-gated replacement (Zabaz) is seen as possibly applying.
        Effect::PutCounter { counter_type, .. } => {
            add_counters(counter_type, bound.context.ability_tag)
        }
        // its resolver is not the PutCounter producer; no origin.
        Effect::MultiplyCounter { counter_type, .. } => add_counters(counter_type, None),
        Effect::RemoveCounter { counter_type, .. } => objects
            .iter()
            .filter_map(|id| board.objects.get(id))
            .flat_map(|object| {
                let kinds: Vec<_> = match counter_type {
                    Some(kind) => vec![kind.clone()],
                    None => object.counters(Reader::Ability).keys().cloned().collect(),
                };
                kinds
                    .into_iter()
                    .map(|counter_type| ProposedEvent::RemoveCounter {
                        object_id: object.id,
                        counter_type,
                        count: 1,
                        loyalty_cost_root: None,
                        applied: Default::default(),
                    })
            })
            .collect(),
        Effect::SetTapState { state, .. } => objects
            .iter()
            .map(|id| match state {
                TapStateChange::Tap => ProposedEvent::Tap {
                    object_id: *id,
                    applied: Default::default(),
                },
                TapStateChange::Untap => ProposedEvent::Untap {
                    object_id: *id,
                    applied: Default::default(),
                },
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn objects(ids: Vec<ObjectId>) -> Vec<TargetRef> {
    ids.into_iter().map(TargetRef::Object).collect()
}

/// What `bound`'s resolver acts on. An arm calls the functions that resolver
/// binds with unless its comment says otherwise. `declared` is the same node
/// before any targets are handed to it.
///
/// NOTE: the `_` arm answers nothing. It covers every effect without an arm
/// here, the mass-population family among them. An effect a stack reader
/// inspects must be given an arm that calls its resolver's binding.
fn node_acted_on(
    state: &GameState,
    declared: &ResolvedAbility,
    bound: &ResolvedAbility,
    damage: Option<&PendingDamage>,
) -> Vec<TargetRef> {
    match &bound.effect {
        Effect::Fight { .. } => super::fight::resolve_fight_fighters(state, bound)
            .ok()
            .flatten()
            .map(|(subject, fought)| vec![TargetRef::Object(subject), TargetRef::Object(fought)])
            .unwrap_or_default(),
        // CR 120.1 + CR 120.3: bound with its dealer (`PendingDamage::bind`).
        Effect::DealDamage { .. } => damage
            .map(|damage| damage.recipients.clone())
            .unwrap_or_default(),
        Effect::Counter { .. } => super::counter::countered_targets(state, bound),
        Effect::Destroy { .. } => super::destroy::destroyed_targets(state, bound),
        Effect::Bounce { target, .. } => targeting::resolved_targets(bound, target, state)
            .into_iter()
            .filter(|target| matches!(target, TargetRef::Object(_)))
            .collect(),
        Effect::Pump { target, .. } => {
            let filter = super::resolved_object_filter(state, bound, target);
            objects(super::resolved_effect_object_ids(state, bound, &filter))
        }
        Effect::DoublePT { target, .. } => {
            objects(super::resolved_effect_object_ids(state, bound, target))
        }
        // The resolver exiles a `ParentTarget` found in a hand through the
        // chain's tracked set when that set holds a library card.
        Effect::ChangeZone {
            destination: Zone::Exile,
            target: TargetFilter::ParentTarget,
            ..
        } if bound.targets.iter().any(|target| {
            matches!(target, TargetRef::Object(id)
                if state.objects.get(id).is_some_and(|object| object.zone == Zone::Hand))
        }) =>
        {
            Vec::new()
        }
        // CR 610.3a / CR 610.3b: an object whose "until" event already happened does not
        // move.
        Effect::ChangeZone { .. }
            if bound
                .bounded_zone_change_event()
                .is_some_and(|event| bound.context.duration_events.contains(&event)) =>
        {
            Vec::new()
        }
        Effect::ChangeZone { target, .. } => {
            let filter = targeting::resolve_tracked_set_sentinel(state, target.clone());
            objects(super::change_zone::bound_move_members(
                state, bound, &filter,
            ))
        }
        // CR 608.2b + CR 608.2c: "the owner of target permanent shuffles it into
        // their library" (Chaos Warp) moves the declared selection its resolver
        // binds; an illegal or stale target is not part of it.
        Effect::ChangeZoneAll { .. } => {
            super::change_zone::selected_owner_move_objects(state, bound)
                .ok()
                .flatten()
                .map(objects)
                .unwrap_or_default()
        }
        Effect::SetTapState {
            scope: EffectScope::Single,
            target,
            ..
        } => objects(super::tap_untap::tap_untap_target_ids(state, bound, target)),
        Effect::PutCounter { .. } | Effect::MultiplyCounter { .. } => {
            objects(super::counters::resolve_defined_or_targets(state, bound))
        }
        Effect::RemoveCounter { .. } => {
            objects(super::counters::counter_removal_targets(state, bound))
        }
        Effect::Goad { .. } => objects(super::goad::goad_targets(state, bound)),
        Effect::ForceBlock { target, .. } => objects(targeting::resolved_object_ids_for_filter(
            state, bound, target,
        )),
        Effect::PhaseOut { target, .. } => {
            crate::game::ability_utils::collect_player_targets(state, bound, target)
                .into_iter()
                .map(TargetRef::Player)
                .chain(objects(super::phase_out::collect_object_targets(
                    state, bound, target,
                )))
                .collect()
        }
        Effect::LoseLife { target, .. } => {
            super::life::resolve_life_loss_target(state, bound, target.as_ref())
                .into_iter()
                .map(TargetRef::Player)
                .collect()
        }
        // CR 119.3: the player whose life total the gain adjusts.
        Effect::GainLife { player, .. } => {
            super::life::resolve_life_loss_target(state, bound, Some(player))
                .into_iter()
                .map(TargetRef::Player)
                .collect()
        }
        // CR 107.14 + CR 122.1: `energy::resolve_gain` puts the energy counters
        // on the controller.
        Effect::GainEnergy { .. } => vec![TargetRef::Player(bound.controller)],
        Effect::Mill { target, .. } => super::resolve_player_for_context_ref(state, bound, target)
            .into_iter()
            .map(TargetRef::Player)
            .collect(),
        // These resolvers bind inline rather than through a function shared
        // here: a node that declared targets is answered with them, and one
        // that would inherit its parent's is answered with nothing.
        Effect::Sacrifice { .. } | Effect::GenericEffect { .. } | Effect::DiscardCard { .. } => {
            declared.live_object_targets(state)
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod dandan_read_sweep_tests {
    use super::*;
    use crate::game::zones::create_object;
    use crate::types::format::FormatConfig;
    use crate::types::identifiers::CardId;
    use crate::types::player::PlayerId;

    /// CR 701.25a + CR 400.1: a surveil by the non-canonical seat moves the
    /// shared pile, so a replacement that applies to a pile card's move counts.
    #[test]
    fn surveil_moves_come_from_the_shared_pile() {
        let mut state = GameState::new(FormatConfig::dandan(), 2, 42);
        let p1 = PlayerId(1);
        create_object(&mut state, CardId(1), p1, "Island".into(), Zone::Library);
        let rest = create_object(&mut state, CardId(2), p1, "Rest".into(), Zone::Battlefield);
        let def = crate::parser::oracle_replacement::parse_replacement_line(
            "If a card would be put into a graveyard from anywhere, exile it instead.",
            "Rest",
        )
        .expect("a graveyard-entry replacement parses");
        state
            .objects
            .get_mut(&rest)
            .unwrap()
            .replacement_definitions
            .push(def);
        let surveil = ResolvedAbility::new(
            Effect::Surveil {
                count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            p1,
        );

        let written = instruction_writes(&state, &surveil, &[], &Written::default());

        assert!(
            written.is_none(),
            "the replacement applies to the pile card's move"
        );
    }
}
