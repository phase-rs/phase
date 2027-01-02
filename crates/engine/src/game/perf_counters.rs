use std::cell::Cell;
#[cfg(feature = "test-support")]
use std::cell::RefCell;

#[cfg(feature = "test-support")]
thread_local! {
    static PT_PUBLICATION_SCANS: Cell<u64> = const { Cell::new(0) };
    static PASS_TURN_RESPONSE_PROBES: Cell<u64> = const { Cell::new(0) };
    static PASS_AUTHORIZATION_EVALUATIONS: Cell<u64> = const { Cell::new(0) };
    static UNTAP_WITNESS_ROOT_SCOPE_ENTRIES: Cell<u64> = const { Cell::new(0) };
    static UNTAP_WITNESS_SCOPE_WORK_REQUESTED: Cell<u64> = const { Cell::new(0) };
    static UNTAP_WITNESS_SCOPE_WORK_SPENT: Cell<u64> = const { Cell::new(0) };
}

/// CR 601.2g: count a top-level shared untap-witness budget/memo scope entry.
#[cfg(feature = "test-support")]
pub(crate) fn record_untap_witness_root_scope_entry() {
    UNTAP_WITNESS_ROOT_SCOPE_ENTRIES.with(|count| count.set(count.get() + 1));
}

/// CR 601.2g: top-level untap-witness scopes entered on this thread.
#[cfg(feature = "test-support")]
pub fn untap_witness_root_scope_entries() -> u64 {
    UNTAP_WITNESS_ROOT_SCOPE_ENTRIES.with(Cell::get)
}

#[cfg(feature = "test-support")]
pub fn reset_untap_witness_root_scope_entries() {
    UNTAP_WITNESS_ROOT_SCOPE_ENTRIES.with(|count| count.set(0));
}

/// CR 601.2g: count witness work attempted against the shared scope budget,
/// including charges rejected for exceeding the remaining allowance.
#[cfg(feature = "test-support")]
pub(crate) fn record_untap_witness_scope_work_requested(work: usize) {
    UNTAP_WITNESS_SCOPE_WORK_REQUESTED
        .with(|count| count.set(count.get().saturating_add(work as u64)));
}

/// CR 601.2g: witness work requested of shared scopes on this thread.
#[cfg(feature = "test-support")]
pub fn untap_witness_scope_work_requested() -> u64 {
    UNTAP_WITNESS_SCOPE_WORK_REQUESTED.with(Cell::get)
}

#[cfg(feature = "test-support")]
pub fn reset_untap_witness_scope_work_requested() {
    UNTAP_WITNESS_SCOPE_WORK_REQUESTED.with(|count| count.set(0));
}

/// CR 601.2g: count witness work actually charged to the shared scope budget.
#[cfg(feature = "test-support")]
pub(crate) fn record_untap_witness_scope_work(work: usize) {
    UNTAP_WITNESS_SCOPE_WORK_SPENT.with(|count| count.set(count.get().saturating_add(work as u64)));
}

/// CR 601.2g: witness work charged to shared scopes on this thread.
#[cfg(feature = "test-support")]
pub fn untap_witness_scope_work_spent() -> u64 {
    UNTAP_WITNESS_SCOPE_WORK_SPENT.with(Cell::get)
}

#[cfg(feature = "test-support")]
pub fn reset_untap_witness_scope_work_spent() {
    UNTAP_WITNESS_SCOPE_WORK_SPENT.with(|count| count.set(0));
}

#[cfg(feature = "test-support")]
pub(crate) fn record_pt_publication_scan() {
    PT_PUBLICATION_SCANS.with(|count| count.set(count.get() + 1));
}

#[cfg(feature = "test-support")]
pub fn pt_publication_scans() -> u64 {
    PT_PUBLICATION_SCANS.with(Cell::get)
}

#[cfg(feature = "test-support")]
pub fn reset_pt_publication_scans() {
    PT_PUBLICATION_SCANS.with(|count| count.set(0));
}

// CR 702.14c + CR 805.10e: attacker-vector resolutions of the landwalk defending
// player (`combat::defending_player_for_landwalk`). Kept a standalone thread-local
// rather than a `PerfCounterSnapshot` field: that struct is destructured
// one-for-one into the AI performance baseline (`phase-ai::duel_suite::perf`), and
// a combat-legality guard has no business perturbing it.
#[cfg(feature = "test-support")]
thread_local! {
    static LANDWALK_DEFENDER_RESOLUTIONS: Cell<u64> = const { Cell::new(0) };
}

/// Recorded once per landwalk defending-player resolution. The landwalk gate must
/// reach that resolution only for an attacker that still holds a Landwalk
/// qualifier, so for an ordinary block pair the landwalk gate itself does no
/// attacker-vector lookup. (Other checks, such as the submitted-block team
/// eligibility scan, are outside this count.)
#[cfg(feature = "test-support")]
pub(crate) fn record_landwalk_defender_resolution() {
    LANDWALK_DEFENDER_RESOLUTIONS.with(|count| count.set(count.get() + 1));
}

#[cfg(feature = "test-support")]
pub fn landwalk_defender_resolutions() -> u64 {
    LANDWALK_DEFENDER_RESOLUTIONS.with(Cell::get)
}

#[cfg(feature = "test-support")]
pub fn reset_landwalk_defender_resolutions() {
    LANDWALK_DEFENDER_RESOLUTIONS.with(|count| count.set(0));
}

// Standalone for the same reason as the landwalk counter: kept out of the
// `PerfCounterSnapshot` baseline.
#[cfg(feature = "test-support")]
thread_local! {
    static GROWN_MEMBER_READ_CHECKS: Cell<u64> = const { Cell::new(0) };
}

/// Recorded once per (surface, member) pair `grown_objects_read_by_another` tests.
#[cfg(feature = "test-support")]
pub(crate) fn record_grown_member_read_check() {
    GROWN_MEMBER_READ_CHECKS.with(|count| count.set(count.get() + 1));
}

#[cfg(feature = "test-support")]
pub fn grown_member_read_checks() -> u64 {
    GROWN_MEMBER_READ_CHECKS.with(Cell::get)
}

#[cfg(feature = "test-support")]
pub fn reset_grown_member_read_checks() {
    GROWN_MEMBER_READ_CHECKS.with(|count| count.set(0));
}

// Standalone for the same reason as the landwalk counter: kept out of the
// `PerfCounterSnapshot` baseline.
#[cfg(feature = "test-support")]
thread_local! {
    static MANA_TAIL_REPLACEMENT_WALKS: Cell<u64> = const { Cell::new(0) };
}

/// Recorded once per walk over the replacement effects in the game that asks whether one
/// could make a mana ability stop for a question after its mana.
#[cfg(feature = "test-support")]
pub(crate) fn record_mana_tail_replacement_walk() {
    MANA_TAIL_REPLACEMENT_WALKS.with(|count| count.set(count.get() + 1));
}

#[cfg(feature = "test-support")]
pub fn mana_tail_replacement_walks() -> u64 {
    MANA_TAIL_REPLACEMENT_WALKS.with(Cell::get)
}

#[cfg(feature = "test-support")]
pub fn reset_mana_tail_replacement_walks() {
    MANA_TAIL_REPLACEMENT_WALKS.with(|count| count.set(0));
}

#[cfg(feature = "test-support")]
thread_local! {
    static MANA_ACTION_SOURCE_SCANS: Cell<u64> = const { Cell::new(0) };
}

/// One admitted source, even when it yields no actions.
#[cfg(feature = "test-support")]
pub(crate) fn record_mana_action_source_scan() {
    MANA_ACTION_SOURCE_SCANS.with(|count| count.set(count.get() + 1));
}

#[cfg(feature = "test-support")]
pub fn mana_action_source_scans() -> u64 {
    MANA_ACTION_SOURCE_SCANS.with(Cell::get)
}

#[cfg(feature = "test-support")]
pub fn reset_mana_action_source_scans() {
    MANA_ACTION_SOURCE_SCANS.with(|count| count.set(0));
}

#[cfg(feature = "test-support")]
thread_local! {
    static BLOCKER_REQUIREMENT_SEARCH_NODES: Cell<u64> = const { Cell::new(0) };
}

#[cfg(feature = "test-support")]
pub(crate) fn record_blocker_requirement_search_node() {
    BLOCKER_REQUIREMENT_SEARCH_NODES.with(|count| count.set(count.get() + 1));
}

#[cfg(feature = "test-support")]
pub fn blocker_requirement_search_nodes() -> u64 {
    BLOCKER_REQUIREMENT_SEARCH_NODES.with(Cell::get)
}

#[cfg(feature = "test-support")]
thread_local! {
    static BLOCK_COMPLETION_MEMO_HITS: Cell<u64> = const { Cell::new(0) };
}

#[cfg(feature = "test-support")]
pub(crate) fn record_block_completion_memo_hit() {
    BLOCK_COMPLETION_MEMO_HITS.with(|count| count.set(count.get() + 1));
}

#[cfg(feature = "test-support")]
pub fn block_completion_memo_hits() -> u64 {
    BLOCK_COMPLETION_MEMO_HITS.with(Cell::get)
}

#[cfg(feature = "test-support")]
thread_local! {
    static PREFERRED_BLOCKER_SEARCH_NODES: Cell<u64> = const { Cell::new(0) };
}

#[cfg(feature = "test-support")]
pub(crate) fn record_preferred_blocker_search_node() {
    PREFERRED_BLOCKER_SEARCH_NODES.with(|count| count.set(count.get() + 1));
}

#[cfg(feature = "test-support")]
pub fn preferred_blocker_search_nodes() -> u64 {
    PREFERRED_BLOCKER_SEARCH_NODES.with(Cell::get)
}

#[cfg(feature = "test-support")]
thread_local! {
    static DEFENDER_WALK_RUNS: Cell<u64> = const { Cell::new(0) };
    static DECLARED_PERFORMANCE_REQUESTS: Cell<u64> = const { Cell::new(0) };
    static DECLARED_PERFORMANCES: Cell<u64> = const { Cell::new(0) };
    static BATCHED_JOURNAL_HIGH_WATER: Cell<usize> = const { Cell::new(0) };
}

/// One run of the defender walk an offer makes.
#[cfg(feature = "test-support")]
pub(crate) fn record_defender_run() {
    DEFENDER_WALK_RUNS.with(|count| count.set(count.get() + 1));
}

#[cfg(feature = "test-support")]
pub fn defender_walk_runs() -> u64 {
    DEFENDER_WALK_RUNS.with(Cell::get)
}

/// One declaration an offer asks to have performed from its frame, held or not.
#[cfg(feature = "test-support")]
pub(crate) fn record_declared_performance_request() {
    DECLARED_PERFORMANCE_REQUESTS.with(|count| count.set(count.get() + 1));
}

#[cfg(feature = "test-support")]
pub fn declared_performance_requests() -> u64 {
    DECLARED_PERFORMANCE_REQUESTS.with(Cell::get)
}

/// One declaration an offer performs from its frame.
#[cfg(feature = "test-support")]
pub(crate) fn record_declared_performance() {
    DECLARED_PERFORMANCES.with(|count| count.set(count.get() + 1));
}

#[cfg(feature = "test-support")]
pub fn declared_performances() -> u64 {
    DECLARED_PERFORMANCES.with(Cell::get)
}

/// The journal's entry count after a batched repetition committed; the largest is kept.
#[cfg(feature = "test-support")]
pub(crate) fn record_batched_journal_length(entries: usize) {
    BATCHED_JOURNAL_HIGH_WATER.with(|high| high.set(high.get().max(entries)));
}

#[cfg(feature = "test-support")]
pub fn batched_journal_high_water() -> usize {
    BATCHED_JOURNAL_HIGH_WATER.with(Cell::get)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PerfCounterSnapshot {
    pub state_clone_for_legality: u64,
    pub generation_state_clones: u64,
    pub strict_fast_path_state_clones: u64,
    pub strict_fast_path_mana_readiness_state_clones: u64,
    pub raw_validation_state_clones: u64,
    pub grouped_mana_readiness_state_clones: u64,
    pub post_apply_auto_payment_core_state_clones: u64,
    pub priority_cast_probe_state_clones: u64,
    pub auto_payment_borrowed_wrapper_calls: u64,
    pub auto_payment_owned_state_clones: u64,
    pub generation_auto_payment_wrapper_calls: u64,
    pub strict_fast_path_auto_payment_wrapper_calls: u64,
    pub post_apply_auto_payment_core_calls: u64,
    pub post_apply_uncached_source_collections: u64,
    pub static_full_scans: u64,
    pub spell_keyword_grant_scans: u64,
    pub layers_full_eval: u64,
    pub layers_incremental: u64,
    pub layers_escalated: u64,
    pub mana_display_sweeps: u64,
    pub mana_display_swept_objects: u64,
    /// CR 602.5 + CR 118.3: how many times the shared activation-legality core
    /// (`casting::activation_verdict`) ran, across BOTH the enforcement shim and
    /// the display read-out. Pins "one core evaluation per examined ability".
    pub activation_verdict_passes: u64,
    /// CR 118.3: activated abilities examined by
    /// `ai_support::activation_block_reasons`. Paired with the counter above so
    /// a passes-per-ability ratio is attributable rather than coincidental.
    pub activation_block_display_abilities_examined: u64,
    /// CR 613.1: whole-state flush clones taken by `casting::activation_verdict`'s
    /// target-legality tail, which now clones only when `layers_dirty` is dirty
    /// (it cloned unconditionally before, and incremented no counter at all).
    ///
    /// Deliberately its OWN field rather than `state_clone_for_legality`. That
    /// field is a per-candidate legality-clone budget consumed by shipped memo
    /// tests in `ai_support::filter`; folding a previously-uncounted clone into
    /// it would silently double their expected budgets and turn a pure
    /// instrumentation change into a behavioural-looking regression. Counting it
    /// separately keeps both numbers attributable.
    pub activation_verdict_flush_clones: u64,
    pub stack_batch_candidates: u64,
    pub stack_batch_plans: u64,
    pub stack_batch_observer_refusals: u64,
    pub stack_batched_entries: u64,
    pub stack_inert_noop_batches: u64,
    pub stack_inert_noop_entries: u64,
    pub legal_actions_spell_cost_sweeps: u64,
    pub priority_cast_probe_builds: u64,
    pub auto_tap_source_cache_builds: u64,
    pub cached_auto_tap_source_reuses: u64,
    pub cached_auto_tap_source_rejects: u64,
    pub mana_aura_trigger_scans: u64,
    pub crew_eligibility_scans: u64,
    pub attackable_player_sweeps: u64,
    pub combat_shadow_block_scans: u64,
    pub granted_ability_provider_scans: u64,
    pub restriction_static_exact_scans: u64,
    pub restriction_static_mode_gate_scans: u64,
    pub legend_rule_mode_gate_scans: u64,
    pub sba_battlefield_snapshot_builds: u64,
    pub sba_empty_battlefield_short_circuits: u64,
    /// CR 509.1a: sets of attackers generated for a blocker, one at a time, by
    /// the searches that try whole declarations. A blocker that can block any
    /// number of N attackers has 2^N, so a search must stop well before them all.
    pub block_declaration_subset_choices_built: u64,
    /// CR 805.10d (R3-F6): constraint builds by the teammate lookahead.
    /// Unlike the cumulative counter above, this fires only at the
    /// lookahead's own build site, so a probe-hit regression pins to
    /// zero exactly instead of hiding inside ambient team-maximum
    /// and prompt builds.
    pub block_lookahead_constraint_builds: u64,
    /// CR 805.10d (R3-F5): teammate-lookahead searches that exhausted
    /// the shared budget without exhibiting a completion. Lets tests
    /// observe exhaustion distinctly from a completed miss (both deny
    /// the deferral; only the latter claims no completion exists).
    /// Also fires when a requirement search (CR 509.1c) spends its step
    /// budget and when a team-maximum fresh or after search runs out of
    /// solver steps; both fail open, so every unexplored-space verdict is
    /// counted.
    pub block_completion_search_exhaustions: u64,
    /// CR 509.1c + CR 805.10d: a team-maximum check accepted a declaration it
    /// could not prove keeps the team's maximum: the fresh search ran out of
    /// solver steps, or the after-search ran out short of the fresh lower
    /// bound. A legal block is never refused on unproven value, so each such
    /// acceptance is counted instead of silent.
    pub block_team_maximum_unproven: u64,
    /// CR 509.1c + CR 805.10d: a shared-team block declaration refused by the
    /// production validator was accepted because it exactly matched the
    /// engine's recomputed last-resort offer and passed the hard-rules
    /// validator. This is the one acceptance not proven to preserve the team
    /// requirement maximum.
    pub block_last_resort_offer_accepted: u64,
    /// CR 733.2a: plays and answers the play trace recorded at an outermost action boundary.
    pub play_trace_actions_recorded: u64,
    /// CR 733.2a: replays the confirmer drove to decide a named span.
    pub period_confirm_replays: u64,
}

/// Work at the copy-entry view seam, separate from AI baseline counters.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CopyEntryWorkCounters {
    pub full_state_board_builds: u64,
    pub membership_probes: u64,
}

#[cfg(feature = "test-support")]
thread_local! {
    static COPY_ENTRY_WORK_COUNTERS: Cell<CopyEntryWorkCounters> = const {
        Cell::new(CopyEntryWorkCounters { full_state_board_builds: 0, membership_probes: 0 })
    };
}

#[cfg(feature = "test-support")]
pub fn copy_entry_work_snapshot() -> CopyEntryWorkCounters {
    COPY_ENTRY_WORK_COUNTERS.with(Cell::get)
}

#[cfg(feature = "test-support")]
pub fn reset_copy_entry_work_counters() {
    COPY_ENTRY_WORK_COUNTERS.with(|cell| cell.set(CopyEntryWorkCounters::default()));
}

#[cfg(feature = "test-support")]
pub(crate) fn record_pre_entry_board_build() {
    COPY_ENTRY_WORK_COUNTERS.with(|cell| {
        let mut value = cell.get();
        value.full_state_board_builds += 1;
        cell.set(value);
    });
}

#[cfg(feature = "test-support")]
pub(crate) fn record_copy_entrant_membership_probe() {
    COPY_ENTRY_WORK_COUNTERS.with(|cell| {
        let mut value = cell.get();
        value.membership_probes += 1;
        cell.set(value);
    });
}

// Test-only count of pre-cast Shorten admission computations (each one a boundary rebuild by prefix
// replay plus a probe), as opposed to a verdict served from a breakpoint's memo. Kept out of
// `PerfCounterSnapshot` for the same reason as `CopyEntryWorkCounters`.
#[cfg(feature = "test-support")]
thread_local! {
    static PRECAST_ADMISSION_COMPUTATIONS: Cell<u64> = const { Cell::new(0) };
}

#[cfg(feature = "test-support")]
pub fn precast_admission_computations() -> u64 {
    PRECAST_ADMISSION_COMPUTATIONS.with(Cell::get)
}

#[cfg(feature = "test-support")]
pub fn reset_precast_admission_computations() {
    PRECAST_ADMISSION_COMPUTATIONS.with(|count| count.set(0));
}

#[cfg(feature = "test-support")]
pub(crate) fn record_precast_admission_computation() {
    PRECAST_ADMISSION_COMPUTATIONS.with(|count| count.set(count.get() + 1));
}

/// Test-only cache-use counters for the homogeneous target-selection walk.
///
/// Kept separate from [`PerfCounterSnapshot`], whose serialized field set powers
/// the AI performance baseline rather than integration-test instrumentation.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HomogeneousTargetWalkCacheCounters {
    pub initializations: u64,
    pub advances: u64,
}

/// Test-only counters for the targeted-cast offer witness
/// (`ai_support::payment_continuation::witness_targeted_cast_offer`, consulted
/// by the legal-action filter). Kept out of [`PerfCounterSnapshot`] for the
/// same reason as the counter sets below: that struct's serialized field set
/// powers the AI performance baseline.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TargetedOfferWitnessCounters {
    /// Witness runs started by the offer filter.
    pub calls: u64,
    /// Runs that certified a completion.
    pub completed: u64,
    /// Reducer applications spent across all runs.
    pub reducer_attempts: u64,
    /// Phase-owned legality clones made inside the runs.
    pub phase_owned_state_clones: u64,
    /// Auto-payment wrapper calls made inside the runs (also counted in
    /// [PerfCounterSnapshot::auto_payment_borrowed_wrapper_calls]).
    pub auto_payment_wrapper_calls: u64,
}

/// Test-only counters for the prior-target-binding seams (cross-slot
/// object-relative target binding, e.g. Puca's Mischief / Spawnbroker /
/// Daring Thief). Kept out of [`PerfCounterSnapshot`] for the same reason the
/// homogeneous-walk counters are: that struct's serialized field set powers
/// the AI performance baseline.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PriorTargetBindingCounters {
    pub static_union_enumerations: u64,
    pub selection_bindings: u64,
}

/// Test-only counters for the CR 601.2g mana-ability-window work a manual
/// activation offer does (`casting::WindowWork`). Each charged unit is counted
/// under its kind once the snapshot budget accepted it; `refusals` counts the
/// charges a spent snapshot turned away, before their work ran. Together the
/// charged kinds are the work the per-snapshot budget bounds. Kept out of
/// [`PerfCounterSnapshot`] for the same reason as the counter sets above: that
/// struct's serialized field set powers the AI performance baseline.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowWitnessSearchCounters {
    /// Whole-state clones the witness built.
    pub boards: u64,
    /// Payability dry runs on reached boards.
    pub probes: u64,
    /// Pre-search capacity screens (`casting::activation_window_mana_may_suffice`),
    /// one per manual route judged, whether it then searches or is refused.
    pub prechecks: u64,
    /// Offer screens for a producer the window could activate.
    pub offer_screens: u64,
    /// Setup passes over the board before a search starts.
    pub setup_passes: u64,
    /// Readiness passes over a reached board's candidates.
    pub readiness_passes: u64,
    /// Revisit checks of reached boards.
    pub revisit_checks: u64,
    /// Prompts whose answers were prepared before the first was tried.
    pub answer_setups: u64,
    /// Times a prompt's choices were really grouped
    /// (`casting::interchangeable_choice_groups`). Not separately charged: each
    /// is covered by its prompt's answer setup.
    pub choice_groupings: u64,
    /// Reached boards normalized because a revisit check could not tell them
    /// apart by their key.
    pub normalizations: u64,
    /// Passes and producers sized for the capacity screens' shared supply.
    pub producer_sizings: u64,
    /// Candidates a readiness pass screened and refused (not separately
    /// charged: each is covered by its board's readiness pass).
    pub screens_refused: u64,
    /// Charges a spent snapshot refused.
    pub refusals: u64,
    /// Nested snapshot scopes (a candidate batch's validation) opened when
    /// the enclosing snapshot's budget was already spent.
    pub scopes_opened_spent: u64,
    /// Whole-position identity passes, counted where they are made
    /// (`casting::window_board_key`). Not charged, since the identity finds the
    /// budget: one per outermost snapshot scope, never one per offer or lookup.
    pub identity_passes: u64,
    /// The whole-state copies that window work really made and the snapshot's
    /// copy budget paid for, wherever in the engine they were made.
    pub copies: u64,
}

#[cfg(feature = "test-support")]
impl WindowWitnessSearchCounters {
    /// Every charged unit, of every kind.
    pub fn charged(&self) -> u64 {
        self.boards
            + self.probes
            + self.prechecks
            + self.offer_screens
            + self.setup_passes
            + self.readiness_passes
            + self.revisit_checks
            + self.answer_setups
            + self.normalizations
            + self.producer_sizings
    }
}

/// Test-only counter for the CR 704.5a life-crossing read in `analysis::resource::PeriodicDelta`:
/// how many repetitions' life charges were computed, by the one closure every reader of those
/// charges goes through. It pins that an offer's work does not grow with a life total. Kept out of
/// [`PerfCounterSnapshot`] for the same reason as the counter sets above: that struct's
/// serialized field set powers the AI performance baseline.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeclaredLifeChargeCounters {
    pub reads: u64,
}

/// Test-only counter for the combinations the AI candidate enumerator's
/// combination helpers (`ai_support::candidates::{combinations_generic,
/// combinations_usize}` and the bounded object enumerator) materialize, before
/// any selection constraint or dedup sees them. Kept out of [`PerfCounterSnapshot`]
/// for the same reason as the counter sets above.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SelectionCombinationCounters {
    pub materialized: u64,
}

/// Test-only counters for work a bounded reader, such as the untap priority
/// hold, must never reach: the game copies the ability-mana affordability probe
/// (`casting::can_pay_ability_mana_cost_after_auto_tap_excluding`) takes to run
/// an auto-payment, and the battlefield objects the "tap untapped creatures"
/// cost check (`cost_payability::has_enough_tap_creatures`) visits. Kept out of
/// [`PerfCounterSnapshot`] for the same reason as the counter sets above.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BoundedReaderCounters {
    pub state_clones: u64,
    pub tap_creature_cost_visits: u64,
}

/// Test-only counters for the CR 601.2f + CR 602.2b activation cost-determination
/// routes. They pin that a target-first activation's mana leg is priced at the
/// settlement write-back, and that the separate "is there mana left to pay?"
/// decision (`try_finalize_pending_activation_mana_leg`'s zero-leg skip) is a
/// distinct site. A change to one can't silently move into the other. Kept out
/// of [`PerfCounterSnapshot`] for the same reason as the counter sets above: that
/// struct's serialized field set powers the AI performance baseline.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ActivationCostRouteCounters {
    /// Times the settlement write-back chose which carrier holds the unpaid mana.
    pub settlement_writebacks: u64,
    /// Times the mana-leg finalizer found a zero leg and skipped payment.
    pub zero_mana_leg_skips: u64,
    /// Times `settle_activation_cost` ran, whatever its carrier.
    pub settlements: u64,
    /// Of those, the ones that found an `Open` carrier (a deferred lock).
    pub open_settlements: u64,
    /// Of those, the ones that found no carrier at all.
    pub carrierless_settlements: u64,
    /// Times pre-activation feasibility had to walk target assignments because
    /// the target-free bounds didn't decide it.
    pub window_searches: u64,
    /// Reaches of each unlocked-cost guard, indexed by `ActivationCostGuardSite`.
    pub guard_reaches: [u64; crate::game::casting::ActivationCostGuardSite::COUNT],
}

/// Test-only count of work the target-completion walk actually PERFORMED, per
/// [`WalkOp`](crate::game::ability_utils::WalkOp), recorded inside each
/// operation rather than at its budget charge. Comparing it with the budget's
/// own `charged` counts is what proves every unit of work was paid for.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CompletionWalkWork {
    pub per_op: [u32; crate::game::ability_utils::WalkOp::COUNT],
}

/// Test-only signed bound pool entries inspected during construction and lookup.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SignedPoolVisits {
    pub build: u64,
    pub merge: u64,
}

/// Test-only work counter for the CR 610.3b latch pass in
/// `engine::check_exile_returns`. Kept out of [`PerfCounterSnapshot`] for the
/// same reason as the counter sets above: that struct's serialized field set
/// powers the AI performance baseline.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExileReturnLatchCounters {
    /// Searches of the pass's event buffer for a holder's trigger event.
    pub trigger_origin_lookups: u64,
}

/// Test-only work counters for the CR 603.10a co-departure arm of trigger
/// collection (`triggers::CoDepartureObserverIndex`). Kept out of
/// [`PerfCounterSnapshot`] for the same reason as the counter sets above: that
/// struct's serialized field set powers the AI performance baseline.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CoDepartureObserverCounters {
    /// Per-pass index builds (one per pass that sees a co-departure group).
    pub index_builds: u64,
    /// (departure, co-departed observer) pairs whose observer source context
    /// was resolved because the observer left with a trigger.
    pub observer_resolutions: u64,
}

/// Test-only work counters for the CR 603.10 departure-window arm of trigger
/// collection (`triggers::ActionDepartures`). Kept out of
/// [`PerfCounterSnapshot`] for the same reason as the counter sets above.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DepartureWindowCounters {
    /// (earlier event, departed observer) pairs admitted past the departure
    /// row and event-key gates, so the observer's latched context was matched.
    pub context_resolutions: u64,
    /// CR 608.2c + CR 603.10: (event, departed observer) pairs skipped because
    /// the event belongs to the observer's own departing instruction and does
    /// not look back in time, so the observer no longer existed after it.
    pub in_instruction_cuts: u64,
    /// Battlefield departures with no instruction lead: emitted outside any
    /// instruction scope, or read by the departure-window arm without one.
    /// The departure-window arm does not observe them (fail-closed). Counts
    /// observations, not departures: one departure is counted once at emission
    /// and again by every collection pass that reads it unstamped.
    pub unstamped_departures: u64,
}

/// Test-only counters for the stack's bulk token executor
/// (`stack::resolve_bulk_token_run`) and the post-action pipeline it elides.
/// Kept out of [`PerfCounterSnapshot`] for the same reason as the counter sets
/// above: that struct's serialized field set powers the AI performance baseline.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StackBulkCounters {
    /// Stack entries consumed by a committed bulk token run.
    pub bulk_entries: u64,
    /// Entries into `engine_priority::run_post_action_pipeline_from_with_policy`.
    pub post_action_pipeline_passes: u64,
}

/// Test-only count of full `TriggerIndex` rebuilds, whatever the caller. Kept
/// out of [`PerfCounterSnapshot`], whose fields `phase-ai`'s
/// `PerfCounters::from_snapshot` maps one-for-one into the AI performance
/// baseline.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TriggerIndexCounters {
    /// Calls to `TriggerIndex::rebuild_from_battlefield`.
    pub full_rebuilds: u64,
}

/// Test-only counters for the CR 613.8a-c Layer 2 control selector
/// (`layers::apply_control_effects_in_dependency_order`). Kept out of
/// [`PerfCounterSnapshot`] for the same reason as the counter sets above: that
/// struct's serialized field set powers the AI performance baseline.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ControlDependencyCounters {
    /// Effect pairs the cheap rejection could not rule out, each of which
    /// cloned the state to preview the provider.
    pub previews: u64,
}

/// Test-only count of `casting::effect_mana_funding_probe` runs: each simulates
/// one funding of a resolution-time effect mana payment for the conjunction
/// verdict of "you may pay {N} and <B>". Kept out of [`PerfCounterSnapshot`]
/// for the same reason as the counter sets above: that struct's serialized
/// field set powers the AI performance baseline.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EffectManaFundingProbeCounters {
    /// Funding probes run, each a state clone and an auto-tap planner pass.
    pub probes: u64,
}

/// Test-only count of `stack_reach::stack_entry_node_reach` calls for an entry with
/// an ability: the calls that reach `resolution_board`, which copies the board
/// unless it refuses the entry first. Kept out of [`PerfCounterSnapshot`] for the
/// same reason as the counter sets above: that struct's serialized field set
/// powers the AI performance baseline.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StackReachCounters {
    /// Calls to `stack_entry_node_reach` past its no-ability return.
    pub entry_reaches: u64,
}

/// Test-only counters for the CR 508.1d attack-declaration solver
/// (`combat::selectable_targets_by_attacker` and the strict validator it
/// drives). Kept out of [`PerfCounterSnapshot`] for the same reason the two
/// counter sets above are: that struct's serialized field set powers the AI
/// performance baseline (`phase-ai::duel_suite::perf`), which these
/// declare-attackers-prompt guards have no business perturbing.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AttackDeclarationSolverCounters {
    /// Times the solver built its per-candidate target table
    /// (`SolverTargetTable::build`). The table depends only on the constraints
    /// model + target universe, never on the forced pair, so the prompt builder
    /// must build ONE per universe rather than one per (attacker, target) pair.
    pub target_table_builds: u64,
    /// Whole-battlefield static sweeps taken to derive an attacker cap
    /// (`max_attackers_each_combat` / `per_defender_caps` /
    /// `per_permanent_defender_caps`). The constraints model caches all three at
    /// build time, so a validation run against a prebuilt model must add none.
    pub cap_static_sweeps: u64,
    /// CR 508.1b: per-(attacker, defender) pairability evaluations
    /// (`combat::attacker_can_attack_target`), the single predicate behind both
    /// views of `combat::legal_attack_targets_iter`.
    ///
    /// Pins that the EXISTENTIAL view (CR 508.1d "if able", asked once per
    /// must-attack creature by `AttackDeclarationConstraints::build` and by the
    /// AI mandatory-attacker filter) short-circuits on the first legal pairing
    /// instead of evaluating — and sorting — the whole defender universe. Only
    /// the LIST view may spend one evaluation per defender.
    pub pairability_evaluations: u64,
    /// CR 702.3b: full-body executions of
    /// `combat::creature_can_attack_despite_defender` — i.e. defender-permission
    /// lookups that got PAST the `!Defender` guard.
    ///
    /// The attack-side twin of [`record_combat_shadow_block_scan`], which counts
    /// the same thing for `CanBlockShadow`. Placement differs deliberately: the
    /// block-side helper has no early return, so "first statement" and "first
    /// statement past the keyword gate" coincide there; here they do not, and
    /// only the post-gate placement counts BODY work. That is what makes
    /// "`!Defender` is the FIRST conjunct" revert-failing: move the guard below
    /// the two arms and every vanilla creature registers, once per pairing.
    pub defender_permission_lookups: u64,
}

/// Test-only counters for the work a replay take does on the turn's growing history: history
/// records deep-copied, map-backed history entries a state copy does not share, state copies,
/// keyed journal reads and the records they examine, the replay drive's whole-state
/// snapshots, the mana-pool entries and units walked, and the layout items a closed-form take's
/// laid-before tables sum and the sums it reads. Kept out of [`PerfCounterSnapshot`] for the
/// same reason as the counter sets above.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TakeCostCounters {
    pub history_entries_copied: u64,
    /// Runs of history entries copied at consecutive addresses; an `im` vector copies a chunk as
    /// one run.
    pub history_copy_runs: u64,
    pub history_map_entries_unshared: u64,
    pub state_copies: u64,
    pub journal_keyed_reads: u64,
    pub journal_records_examined: u64,
    pub drive_snapshots: u64,
    pub pool_entries_walked: u64,
    pub laid_items_summed: u64,
    pub laid_sums_read: u64,
}

#[cfg(feature = "test-support")]
impl TakeCostCounters {
    /// The counts accrued since `earlier`, a snapshot taken on the same thread.
    pub fn since(self, earlier: Self) -> Self {
        Self {
            history_entries_copied: self.history_entries_copied - earlier.history_entries_copied,
            history_copy_runs: self.history_copy_runs - earlier.history_copy_runs,
            history_map_entries_unshared: self.history_map_entries_unshared
                - earlier.history_map_entries_unshared,
            state_copies: self.state_copies - earlier.state_copies,
            journal_keyed_reads: self.journal_keyed_reads - earlier.journal_keyed_reads,
            journal_records_examined: self.journal_records_examined
                - earlier.journal_records_examined,
            drive_snapshots: self.drive_snapshots - earlier.drive_snapshots,
            pool_entries_walked: self.pool_entries_walked - earlier.pool_entries_walked,
            laid_items_summed: self.laid_items_summed - earlier.laid_items_summed,
            laid_sums_read: self.laid_sums_read - earlier.laid_sums_read,
        }
    }
}

/// Test-only counters for the play trace's work: action boundaries entered (outermost, nested,
/// inside a probe), entries recorded, the trace's node-map and node-key work, whole-state copies
/// its own code makes, the windows and legality reads its naming makes, and the spans the
/// producer asks the confirmer and the replays it drives for them.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlayTraceCounters {
    pub boundary_entries: u64,
    pub nested_applies: u64,
    pub probe_entries: u64,
    pub actions_recorded: u64,
    pub resolutions_recorded: u64,
    pub resolution_hooks_in_probe: u64,
    pub node_map_reads: u64,
    pub node_map_writes: u64,
    pub node_key_compares: u64,
    pub trace_state_copies: u64,
    pub windows: u64,
    pub legality_reads: u64,
    pub legality_read_copies: u64,
    pub confirm_asks: u64,
    pub confirm_drives: u64,
    /// Replays `mandatory_period_holds` ran.
    pub mandatory_replays: u64,
    /// Entries appended to carried spans.
    pub carry_appends: u64,
    /// Old-window nodes looked up in the carrying index at a step's end.
    pub step_end_lookups: u64,
    /// Engine B runs that rebuilt a seat's carrying index.
    pub engine_b_rebuilds: u64,
    /// Objects visited by the face-set scans that fingerprint a seat's printed faces.
    pub face_set_scans: u64,
}

#[cfg(feature = "test-support")]
impl PlayTraceCounters {
    /// The counts accrued since `earlier`, a snapshot taken on the same thread.
    pub fn since(self, earlier: Self) -> Self {
        Self {
            boundary_entries: self.boundary_entries - earlier.boundary_entries,
            nested_applies: self.nested_applies - earlier.nested_applies,
            probe_entries: self.probe_entries - earlier.probe_entries,
            actions_recorded: self.actions_recorded - earlier.actions_recorded,
            resolutions_recorded: self.resolutions_recorded - earlier.resolutions_recorded,
            resolution_hooks_in_probe: self.resolution_hooks_in_probe
                - earlier.resolution_hooks_in_probe,
            node_map_reads: self.node_map_reads - earlier.node_map_reads,
            node_map_writes: self.node_map_writes - earlier.node_map_writes,
            node_key_compares: self.node_key_compares - earlier.node_key_compares,
            trace_state_copies: self.trace_state_copies - earlier.trace_state_copies,
            windows: self.windows - earlier.windows,
            legality_reads: self.legality_reads - earlier.legality_reads,
            legality_read_copies: self.legality_read_copies - earlier.legality_read_copies,
            confirm_asks: self.confirm_asks - earlier.confirm_asks,
            confirm_drives: self.confirm_drives - earlier.confirm_drives,
            mandatory_replays: self.mandatory_replays - earlier.mandatory_replays,
            carry_appends: self.carry_appends - earlier.carry_appends,
            step_end_lookups: self.step_end_lookups - earlier.step_end_lookups,
            engine_b_rebuilds: self.engine_b_rebuilds - earlier.engine_b_rebuilds,
            face_set_scans: self.face_set_scans - earlier.face_set_scans,
        }
    }
}

/// Test-only counters for the CR 734.1 cast-undo record
/// (`engine_casting::record_spell_cast_undo`): the changed-member values it
/// builds and what they serialize. Kept out of [`PerfCounterSnapshot`], whose
/// serialized field set powers the AI performance baseline.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CastUndoRecordCounters {
    /// CR 734.1: changed-member cast-undo values built by `record_spell_cast_undo` (two per recorded step).
    pub values: u64,
    /// Game objects serialized into those values.
    pub objects: u64,
    /// Deck-pool entries serialized into those values.
    pub deck_pool_entries: u64,
    /// Resolved-rules journal entries serialized into those values.
    pub journal_entries: u64,
    /// Recorded steps also computed over the complete states and compared (`CastUndoReferenceCheck`).
    pub reference_checks: u64,
    /// Of those, steps that folded a cast-start boundary rather than the prior reversal.
    pub cast_start_reference_checks: u64,
    /// CR 601.2a: cast-start boundaries `remember_cast_start` built.
    pub cast_start_boundaries: u64,
    /// JSON bytes of the values those boundaries were diffed from.
    pub cast_start_bytes: u64,
    /// Cast-start boundaries also built from the complete states and compared (`CastUndoReferenceCheck`).
    pub cast_start_boundary_checks: u64,
}

#[cfg(feature = "test-support")]
impl CastUndoRecordCounters {
    /// The counts accrued since `earlier`, a snapshot taken on the same thread.
    pub fn since(self, earlier: Self) -> Self {
        Self {
            values: self.values - earlier.values,
            objects: self.objects - earlier.objects,
            deck_pool_entries: self.deck_pool_entries - earlier.deck_pool_entries,
            journal_entries: self.journal_entries - earlier.journal_entries,
            reference_checks: self.reference_checks - earlier.reference_checks,
            cast_start_reference_checks: self.cast_start_reference_checks
                - earlier.cast_start_reference_checks,
            cast_start_boundaries: self.cast_start_boundaries - earlier.cast_start_boundaries,
            cast_start_bytes: self.cast_start_bytes - earlier.cast_start_bytes,
            cast_start_boundary_checks: self.cast_start_boundary_checks
                - earlier.cast_start_boundary_checks,
        }
    }
}

/// Test-only counters for the token catalog's rules-text parse
/// (`effects::token::catalog_rules_text_abilities`) and its memo. Kept out of
/// [`PerfCounterSnapshot`] for the same reason as the counter sets above.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TokenCatalogCounters {
    /// Catalog rules texts run through the Oracle parser.
    pub parses: u64,
    /// Catalog parses served from the memo.
    pub memo_hits: u64,
}

#[cfg(feature = "test-support")]
impl TokenCatalogCounters {
    /// The counts accrued since `earlier`, a snapshot taken on the same thread.
    pub fn since(self, earlier: Self) -> Self {
        Self {
            parses: self.parses - earlier.parses,
            memo_hits: self.memo_hits - earlier.memo_hits,
        }
    }
}

/// Test-only count of v1 sidecar reads (`resolution::read_legacy_sidecar`). Kept
/// out of [`PerfCounterSnapshot`] for the same reason as the counter sets above.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LegacySidecarCounters {
    /// Legacy sidecar structs read from a v1 resolution wire.
    pub reads: u64,
}

#[cfg(feature = "test-support")]
impl LegacySidecarCounters {
    /// The counts accrued since `earlier`, a snapshot taken on the same thread.
    pub fn since(self, earlier: Self) -> Self {
        Self {
            reads: self.reads - earlier.reads,
        }
    }
}

/// One replay take: the count it was driven at, the cycles it delivered, the whole take's counts,
/// and its performed and applied repetitions.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TakeCostRecord {
    pub count: u32,
    pub delivered: u32,
    pub whole_take: TakeCostCounters,
    /// Each performed repetition's counts in order.
    pub cycles: Vec<TakeCostCounters>,
    /// The repetitions applied in closed form, which no entry of `cycles` counts.
    pub applied: u32,
}

/// Entries of a map-backed history field that a state copy does not share with its original.
#[cfg(feature = "test-support")]
pub(crate) trait Unshared {
    fn unshared(&self, copy: &Self) -> u64;
}

// An `im` copy shares every entry while it is `ptr_eq` to its original, and none after a write.
#[cfg(feature = "test-support")]
impl<K, V, S> Unshared for im::HashMap<K, V, S>
where
    K: std::hash::Hash + Eq + Clone,
    V: Clone,
    S: std::hash::BuildHasher,
{
    fn unshared(&self, copy: &Self) -> u64 {
        if self.ptr_eq(copy) {
            0
        } else {
            self.len() as u64
        }
    }
}

#[cfg(feature = "test-support")]
impl<K, V> Unshared for im::OrdMap<K, V>
where
    K: Ord + Clone,
    V: Clone,
{
    fn unshared(&self, copy: &Self) -> u64 {
        if self.ptr_eq(copy) {
            0
        } else {
            self.len() as u64
        }
    }
}

#[cfg(feature = "test-support")]
impl<T, S> Unshared for im::HashSet<T, S>
where
    T: std::hash::Hash + Eq + Clone,
    S: std::hash::BuildHasher,
{
    fn unshared(&self, copy: &Self) -> u64 {
        if self.ptr_eq(copy) {
            0
        } else {
            self.len() as u64
        }
    }
}

thread_local! {
    /// Per-thread (NOT process-global) so parallel `cargo test` runs do not
    /// cross-pollute counters between a test's `reset()` and `snapshot()`.
    ///
    /// The counted legality / delve / cost paths all run entirely on the
    /// calling thread (no rayon or spawned threads), so a thread-local sees
    /// exactly the clones its own code performs — preserving the #3663
    /// per-candidate-clone regression guards. The only consumers are these
    /// engine unit tests plus the single-threaded `legal_actions_bench` and
    /// `resolve_bench` dev binaries; there is NO production or CI telemetry
    /// that needs a cross-thread aggregate. Do not "fix" this back to a global
    /// `AtomicU64`: that reintroduces the parallel-test flakiness this replaces.
    static COUNTERS: Cell<PerfCounterSnapshot> = const { Cell::new(PerfCounterSnapshot {
        state_clone_for_legality: 0,
        generation_state_clones: 0,
        strict_fast_path_state_clones: 0,
        strict_fast_path_mana_readiness_state_clones: 0,
        raw_validation_state_clones: 0,
        grouped_mana_readiness_state_clones: 0,
        post_apply_auto_payment_core_state_clones: 0,
        priority_cast_probe_state_clones: 0,
        auto_payment_borrowed_wrapper_calls: 0,
        auto_payment_owned_state_clones: 0,
        generation_auto_payment_wrapper_calls: 0,
        strict_fast_path_auto_payment_wrapper_calls: 0,
        post_apply_auto_payment_core_calls: 0,
        post_apply_uncached_source_collections: 0,
        static_full_scans: 0,
        spell_keyword_grant_scans: 0,
        layers_full_eval: 0,
        layers_incremental: 0,
        layers_escalated: 0,
        mana_display_sweeps: 0,
        mana_display_swept_objects: 0,
        activation_verdict_passes: 0,
        activation_block_display_abilities_examined: 0,
        activation_verdict_flush_clones: 0,
        stack_batch_candidates: 0,
        stack_batch_plans: 0,
        stack_batch_observer_refusals: 0,
        stack_batched_entries: 0,
        stack_inert_noop_batches: 0,
        stack_inert_noop_entries: 0,
        legal_actions_spell_cost_sweeps: 0,
        priority_cast_probe_builds: 0,
        auto_tap_source_cache_builds: 0,
        cached_auto_tap_source_reuses: 0,
        cached_auto_tap_source_rejects: 0,
        mana_aura_trigger_scans: 0,
        crew_eligibility_scans: 0,
        attackable_player_sweeps: 0,
        combat_shadow_block_scans: 0,
        granted_ability_provider_scans: 0,
        restriction_static_exact_scans: 0,
        restriction_static_mode_gate_scans: 0,
        legend_rule_mode_gate_scans: 0,
        sba_battlefield_snapshot_builds: 0,
        sba_empty_battlefield_short_circuits: 0,
        block_declaration_subset_choices_built: 0,
        block_lookahead_constraint_builds: 0,
        block_completion_search_exhaustions: 0,
        block_team_maximum_unproven: 0,
        block_last_resort_offer_accepted: 0,
        play_trace_actions_recorded: 0,
        period_confirm_replays: 0,
    }) };
    #[cfg(feature = "test-support")]
    static HOMOGENEOUS_TARGET_WALK_CACHE_COUNTERS: Cell<HomogeneousTargetWalkCacheCounters> = const {
        Cell::new(HomogeneousTargetWalkCacheCounters {
            initializations: 0,
            advances: 0,
        })
    };
    #[cfg(feature = "test-support")]
    static TARGETED_OFFER_WITNESS_COUNTERS: Cell<TargetedOfferWitnessCounters> = const {
        Cell::new(TargetedOfferWitnessCounters {
            calls: 0,
            completed: 0,
            reducer_attempts: 0,
            phase_owned_state_clones: 0,
            auto_payment_wrapper_calls: 0,
        })
    };
    #[cfg(feature = "test-support")]
    static PRIOR_TARGET_BINDING_COUNTERS: Cell<PriorTargetBindingCounters> = const {
        Cell::new(PriorTargetBindingCounters {
            static_union_enumerations: 0,
            selection_bindings: 0,
        })
    };
    #[cfg(feature = "test-support")]
    static WINDOW_WITNESS_SEARCH_COUNTERS: Cell<WindowWitnessSearchCounters> = const {
        Cell::new(WindowWitnessSearchCounters {
            boards: 0,
            probes: 0,
            prechecks: 0,
            offer_screens: 0,
            setup_passes: 0,
            readiness_passes: 0,
            revisit_checks: 0,
            answer_setups: 0,
            choice_groupings: 0,
            normalizations: 0,
            producer_sizings: 0,
            screens_refused: 0,
            refusals: 0,
            scopes_opened_spent: 0,
            identity_passes: 0,
            copies: 0,
        })
    };
    #[cfg(feature = "test-support")]
    static DECLARED_LIFE_CHARGE_COUNTERS: Cell<DeclaredLifeChargeCounters> = const {
        Cell::new(DeclaredLifeChargeCounters { reads: 0 })
    };
    #[cfg(feature = "test-support")]
    static ZONE_SELECTION_SIMULATIONS: Cell<u64> = const { Cell::new(0) };
    #[cfg(feature = "test-support")]
    static SELECTION_COMBINATION_COUNTERS: Cell<SelectionCombinationCounters> = const {
        Cell::new(SelectionCombinationCounters { materialized: 0 })
    };
    #[cfg(feature = "test-support")]
    static BOUNDED_READER_COUNTERS: Cell<BoundedReaderCounters> = const {
        Cell::new(BoundedReaderCounters {
            state_clones: 0,
            tap_creature_cost_visits: 0,
        })
    };
    #[cfg(feature = "test-support")]
    static ATTACK_DECLARATION_SOLVER_COUNTERS: Cell<AttackDeclarationSolverCounters> = const {
        Cell::new(AttackDeclarationSolverCounters {
            target_table_builds: 0,
            cap_static_sweeps: 0,
            pairability_evaluations: 0,
            defender_permission_lookups: 0,
        })
    };
    #[cfg(feature = "test-support")]
    static ACTIVATION_COST_ROUTE_COUNTERS: Cell<ActivationCostRouteCounters> = const {
        Cell::new(ActivationCostRouteCounters {
            settlement_writebacks: 0,
            zero_mana_leg_skips: 0,
            settlements: 0,
            open_settlements: 0,
            carrierless_settlements: 0,
            window_searches: 0,
            guard_reaches: [0; crate::game::casting::ActivationCostGuardSite::COUNT],
        })
    };
    #[cfg(feature = "test-support")]
    static COMPLETION_WALK_WORK: Cell<CompletionWalkWork> = const {
        Cell::new(CompletionWalkWork {
            per_op: [0; crate::game::ability_utils::WalkOp::COUNT],
        })
    };
    #[cfg(feature = "test-support")]
    static SIGNED_POOL_VISITS: Cell<SignedPoolVisits> = const {
        Cell::new(SignedPoolVisits { build: 0, merge: 0 })
    };
    #[cfg(feature = "test-support")]
    static TAKE_COST_COUNTERS: Cell<TakeCostCounters> = const {
        Cell::new(TakeCostCounters {
            history_entries_copied: 0,
            history_copy_runs: 0,
            history_map_entries_unshared: 0,
            state_copies: 0,
            journal_keyed_reads: 0,
            journal_records_examined: 0,
            drive_snapshots: 0,
            pool_entries_walked: 0,
            laid_items_summed: 0,
            laid_sums_read: 0,
        })
    };
    #[cfg(feature = "test-support")]
    static TAKE_COST_RECORDS: RefCell<Vec<TakeCostRecord>> = const { RefCell::new(Vec::new()) };
    #[cfg(feature = "test-support")]
    static HISTORY_COPY_END: Cell<usize> = const { Cell::new(0) };
    #[cfg(feature = "test-support")]
    static ACTIVE_TAKES: RefCell<Vec<TakeCostRecorder>> = const { RefCell::new(Vec::new()) };
    #[cfg(feature = "test-support")]
    static PERIOD_BATCH_COUNTERS: Cell<PeriodBatchCounters> = const {
        Cell::new(PeriodBatchCounters {
            performed: 0,
            applied: 0,
            settled: 0,
            recorded: 0,
            slice_commands: 0,
            reappended: 0,
            folded: 0,
            margins_read: 0,
            crossings_read: 0,
            pairs_tested: 0,
            ledger_compares: 0,
            balance_lookups: 0,
        })
    };
    #[cfg(feature = "test-support")]
    static REPETITION_CAPTURE_ARMED: Cell<bool> = const { Cell::new(false) };
    #[cfg(feature = "test-support")]
    static REPETITION_CAPTURES: RefCell<Vec<RepetitionCapture>> = const { RefCell::new(Vec::new()) };
    #[cfg(feature = "test-support")]
    static PLAY_TRACE_COUNTERS: Cell<PlayTraceCounters> = const {
        Cell::new(PlayTraceCounters {
            boundary_entries: 0,
            nested_applies: 0,
            probe_entries: 0,
            actions_recorded: 0,
            resolutions_recorded: 0,
            resolution_hooks_in_probe: 0,
            node_map_reads: 0,
            node_map_writes: 0,
            node_key_compares: 0,
            trace_state_copies: 0,
            windows: 0,
            legality_reads: 0,
            legality_read_copies: 0,
            confirm_asks: 0,
            confirm_drives: 0,
            mandatory_replays: 0,
            carry_appends: 0,
            step_end_lookups: 0,
            engine_b_rebuilds: 0,
            face_set_scans: 0,
        })
    };
    #[cfg(feature = "test-support")]
    static TRIGGER_STAGE_RESUMES: Cell<u64> = const { Cell::new(0) };
    #[cfg(feature = "test-support")]
    static EXILE_RETURN_LATCH_COUNTERS: Cell<ExileReturnLatchCounters> = const {
        Cell::new(ExileReturnLatchCounters {
            trigger_origin_lookups: 0,
        })
    };
    #[cfg(feature = "test-support")]
    static CO_DEPARTURE_OBSERVER_COUNTERS: Cell<CoDepartureObserverCounters> = const {
        Cell::new(CoDepartureObserverCounters {
            index_builds: 0,
            observer_resolutions: 0,
        })
    };
    #[cfg(feature = "test-support")]
    static DEPARTURE_WINDOW_COUNTERS: Cell<DepartureWindowCounters> = const {
        Cell::new(DepartureWindowCounters {
            context_resolutions: 0,
            in_instruction_cuts: 0,
            unstamped_departures: 0,
        })
    };
    #[cfg(feature = "test-support")]
    static STACK_BULK_COUNTERS: Cell<StackBulkCounters> = const {
        Cell::new(StackBulkCounters {
            bulk_entries: 0,
            post_action_pipeline_passes: 0,
        })
    };
    #[cfg(feature = "test-support")]
    static TRIGGER_INDEX_COUNTERS: Cell<TriggerIndexCounters> = const {
        Cell::new(TriggerIndexCounters { full_rebuilds: 0 })
    };
    #[cfg(feature = "test-support")]
    static STACK_REACH_COUNTERS: Cell<StackReachCounters> = const {
        Cell::new(StackReachCounters { entry_reaches: 0 })
    };
    #[cfg(feature = "test-support")]
    static EFFECT_MANA_FUNDING_PROBE_COUNTERS: Cell<EffectManaFundingProbeCounters> = const {
        Cell::new(EffectManaFundingProbeCounters { probes: 0 })
    };
    #[cfg(feature = "test-support")]
    static CONTROL_DEPENDENCY_COUNTERS: Cell<ControlDependencyCounters> = const {
        Cell::new(ControlDependencyCounters { previews: 0 })
    };
    #[cfg(feature = "test-support")]
    static CAST_UNDO_RECORD_COUNTERS: Cell<CastUndoRecordCounters> = const {
        Cell::new(CastUndoRecordCounters {
            values: 0,
            objects: 0,
            deck_pool_entries: 0,
            journal_entries: 0,
            reference_checks: 0,
            cast_start_reference_checks: 0,
            cast_start_boundaries: 0,
            cast_start_bytes: 0,
            cast_start_boundary_checks: 0,
        })
    };
    #[cfg(feature = "test-support")]
    static TOKEN_CATALOG_COUNTERS: Cell<TokenCatalogCounters> = const {
        Cell::new(TokenCatalogCounters {
            parses: 0,
            memo_hits: 0,
        })
    };
    #[cfg(feature = "test-support")]
    static LEGACY_SIDECAR_COUNTERS: Cell<LegacySidecarCounters> = const {
        Cell::new(LegacySidecarCounters { reads: 0 })
    };
    static LEGALITY_CLONE_PHASE: Cell<Option<LegalityClonePhase>> = const { Cell::new(None) };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LegalityClonePhase {
    Generation,
    StrictFastPath,
    RawValidation,
    GroupedManaReadiness,
    PostApplyCore,
    /// Inside a targeted-cast offer witness run (counted by
    /// [`TargetedOfferWitnessCounters`], not by [`PerfCounterSnapshot`]).
    TargetedOfferWitness,
}

pub(crate) struct LegalityClonePhaseGuard {
    previous: Option<LegalityClonePhase>,
}

impl LegalityClonePhaseGuard {
    pub(crate) fn enter(phase: LegalityClonePhase) -> Self {
        let previous = LEGALITY_CLONE_PHASE.with(|current| current.replace(Some(phase)));
        Self { previous }
    }
}

impl Drop for LegalityClonePhaseGuard {
    fn drop(&mut self) {
        LEGALITY_CLONE_PHASE.with(|current| current.set(self.previous));
    }
}

fn with_mut(f: impl FnOnce(&mut PerfCounterSnapshot)) {
    COUNTERS.with(|c| {
        let mut s = c.get();
        f(&mut s);
        c.set(s);
    });
}

pub fn record_state_clone_for_legality() {
    with_mut(|s| s.state_clone_for_legality += 1);
}

#[cfg(feature = "test-support")]
pub fn record_block_declaration_subset_choices_built(count: u64) {
    with_mut(|s| s.block_declaration_subset_choices_built += count);
}

#[cfg(feature = "test-support")]
pub(crate) fn record_block_lookahead_constraint_build() {
    with_mut(|s| s.block_lookahead_constraint_builds += 1);
}

#[cfg(feature = "test-support")]
pub(crate) fn record_block_completion_search_exhaustion() {
    with_mut(|s| s.block_completion_search_exhaustions += 1);
}

/// CR 509.1c + CR 805.10d: one declaration was accepted without proof that it
/// keeps the team's requirement maximum. See the `block_team_maximum_unproven`
/// snapshot field.
#[cfg(feature = "test-support")]
pub(crate) fn record_block_team_maximum_unproven() {
    with_mut(|s| s.block_team_maximum_unproven += 1);
}

/// CR 509.1c + CR 805.10d: one declaration was accepted as the engine's own
/// recomputed last-resort offer. See the `block_last_resort_offer_accepted`
/// snapshot field.
#[cfg(feature = "test-support")]
pub(crate) fn record_block_last_resort_offer_accepted() {
    with_mut(|s| s.block_last_resort_offer_accepted += 1);
}

#[cfg(feature = "test-support")]
pub fn record_homogeneous_target_walk_cache_initialization() {
    HOMOGENEOUS_TARGET_WALK_CACHE_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.initializations += 1;
        cell.set(counters);
    });
}

#[cfg(feature = "test-support")]
pub fn record_homogeneous_target_walk_cache_advance() {
    HOMOGENEOUS_TARGET_WALK_CACHE_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.advances += 1;
        cell.set(counters);
    });
}

/// CR 601.2c + CR 603.3d: recorded once per candidate of the prior object slot
/// unioned at static slot-build time (`union_over_prior_object_candidates`).
#[cfg(feature = "test-support")]
pub fn record_prior_target_binding_static_union_enumeration() {
    PRIOR_TARGET_BINDING_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.static_union_enumerations += 1;
        cell.set(counters);
    });
}

/// CR 601.2c + CR 603.3d: recorded once per selection-time bind
/// (`bind_prior_object_targets` returning `Some`) inside
/// `legal_targets_for_selected_slot`.
#[cfg(feature = "test-support")]
pub fn record_prior_target_binding_selection() {
    PRIOR_TARGET_BINDING_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.selection_bindings += 1;
        cell.set(counters);
    });
}

/// CR 704.5a: recorded once per repetition's life charge that `analysis::resource::PeriodicDelta`
/// computes, in the closure every reader of those charges calls.
#[cfg(feature = "test-support")]
pub fn record_declared_life_charge_read() {
    DECLARED_LIFE_CHARGE_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.reads += 1;
        cell.set(counters);
    });
}

#[cfg(feature = "test-support")]
pub(crate) fn record_zone_selection_simulation() {
    ZONE_SELECTION_SIMULATIONS.with(|count| count.set(count.get() + 1));
}

/// Simulated SelectCards reducer attempts at ChooseFromZoneChoice prompts on this thread.
#[cfg(feature = "test-support")]
pub fn zone_selection_simulations() -> u64 {
    ZONE_SELECTION_SIMULATIONS.with(Cell::get)
}

/// Recorded with every batch of combinations the AI candidate enumerator builds.
#[cfg(feature = "test-support")]
pub fn record_selection_combinations(count: usize) {
    SELECTION_COMBINATION_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.materialized += count as u64;
        cell.set(counters);
    });
}

/// Recorded once per game copy the ability-mana affordability probe takes.
#[cfg(feature = "test-support")]
pub fn record_ability_mana_auto_tap_probe_clone() {
    BOUNDED_READER_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.state_clones += 1;
        cell.set(counters);
    });
}

/// Recorded once per battlefield object the "tap untapped creatures" cost check
/// visits.
#[cfg(feature = "test-support")]
pub fn record_tap_creature_cost_visit() {
    BOUNDED_READER_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.tap_creature_cost_visits += 1;
        cell.set(counters);
    });
}

fn record_phase_owned_state_clone_for(
    snapshot: &mut PerfCounterSnapshot,
    phase: Option<LegalityClonePhase>,
) {
    match phase {
        Some(LegalityClonePhase::Generation) => snapshot.generation_state_clones += 1,
        Some(LegalityClonePhase::StrictFastPath) => snapshot.strict_fast_path_state_clones += 1,
        Some(LegalityClonePhase::RawValidation) => snapshot.raw_validation_state_clones += 1,
        Some(LegalityClonePhase::GroupedManaReadiness) => {
            snapshot.grouped_mana_readiness_state_clones += 1;
        }
        Some(LegalityClonePhase::PostApplyCore) => {
            snapshot.post_apply_auto_payment_core_state_clones += 1;
        }
        Some(LegalityClonePhase::TargetedOfferWitness) => {
            #[cfg(feature = "test-support")]
            TARGETED_OFFER_WITNESS_COUNTERS.with(|cell| {
                let mut counters = cell.get();
                counters.phase_owned_state_clones += 1;
                cell.set(counters);
            });
        }
        None => {}
    }
}

pub(crate) fn record_phase_owned_state_clone() {
    let phase = LEGALITY_CLONE_PHASE.with(Cell::get);
    with_mut(|snapshot| record_phase_owned_state_clone_for(snapshot, phase));
}

pub(crate) fn record_mana_readiness_state_clone() {
    let phase = LEGALITY_CLONE_PHASE.with(Cell::get);
    with_mut(|snapshot| {
        record_phase_owned_state_clone_for(snapshot, phase);
        if phase == Some(LegalityClonePhase::StrictFastPath) {
            snapshot.strict_fast_path_mana_readiness_state_clones += 1;
        }
    });
}

pub(crate) fn record_auto_payment_borrowed_wrapper() {
    let phase = LEGALITY_CLONE_PHASE.with(Cell::get);
    with_mut(|s| {
        s.auto_payment_borrowed_wrapper_calls += 1;
        s.auto_payment_owned_state_clones += 1;
        match phase {
            Some(LegalityClonePhase::Generation) => {
                s.generation_auto_payment_wrapper_calls += 1;
            }
            Some(LegalityClonePhase::StrictFastPath) => {
                s.strict_fast_path_auto_payment_wrapper_calls += 1;
            }
            Some(
                LegalityClonePhase::RawValidation
                | LegalityClonePhase::GroupedManaReadiness
                | LegalityClonePhase::PostApplyCore,
            )
            | None => {}
            Some(LegalityClonePhase::TargetedOfferWitness) => {
                #[cfg(feature = "test-support")]
                TARGETED_OFFER_WITNESS_COUNTERS.with(|cell| {
                    let mut counters = cell.get();
                    counters.auto_payment_wrapper_calls += 1;
                    cell.set(counters);
                });
            }
        }
    });
    record_phase_owned_state_clone();
}

/// Scratch-state response probes a reaction-aware Pass turn ran
/// (`ai_support::priority_response_available`): one per undecided top examined,
/// none unless a seat holds an armed reaction-aware request. Kept out of
/// [`PerfCounterSnapshot`] so the benchmark reports that destructure it are
/// untouched; counted only with `test-support`, like the publication scans.
#[cfg(feature = "test-support")]
pub(crate) fn record_pass_turn_response_probe() {
    PASS_TURN_RESPONSE_PROBES.with(|count| count.set(count.get() + 1));
}

#[cfg(not(feature = "test-support"))]
pub(crate) fn record_pass_turn_response_probe() {}

/// Evaluations of `engine::pass_authorization`, the single decision behind a
/// viewer's pass recommendation and its held-for-response reason. A viewer who
/// answers for several seats evaluates one per seat it cannot skip; counted
/// only with `test-support`, like the response probes.
#[cfg(feature = "test-support")]
pub(crate) fn record_pass_authorization_evaluation() {
    PASS_AUTHORIZATION_EVALUATIONS.with(|count| count.set(count.get() + 1));
}

#[cfg(not(feature = "test-support"))]
pub(crate) fn record_pass_authorization_evaluation() {}

#[cfg(feature = "test-support")]
pub fn pass_authorization_evaluations() -> u64 {
    PASS_AUTHORIZATION_EVALUATIONS.with(Cell::get)
}

#[cfg(feature = "test-support")]
pub fn reset_pass_authorization_evaluations() {
    PASS_AUTHORIZATION_EVALUATIONS.with(|count| count.set(0));
}

#[cfg(feature = "test-support")]
pub fn pass_turn_response_probes() -> u64 {
    PASS_TURN_RESPONSE_PROBES.with(Cell::get)
}

#[cfg(feature = "test-support")]
pub fn reset_pass_turn_response_probes() {
    PASS_TURN_RESPONSE_PROBES.with(|count| count.set(0));
}

pub(crate) fn record_priority_cast_probe_state_clone() {
    with_mut(|s| s.priority_cast_probe_state_clones += 1);
}

pub(crate) fn record_post_apply_auto_payment_core_call() {
    if LEGALITY_CLONE_PHASE.with(Cell::get) == Some(LegalityClonePhase::PostApplyCore) {
        with_mut(|s| s.post_apply_auto_payment_core_calls += 1);
    }
}

pub(crate) fn record_post_apply_uncached_source_collection() {
    if LEGALITY_CLONE_PHASE.with(Cell::get) == Some(LegalityClonePhase::PostApplyCore) {
        with_mut(|s| s.post_apply_uncached_source_collections += 1);
    }
}

/// Counts every whole-battlefield / command-zone static sweep done for legality
/// (each `check_static_ability` call). Combat/untap legality loops hoist a
/// once-computed existence gate to drive this toward zero, collapsing O(N^2)
/// per-loop scans to O(N).
///
/// Also incremented at the two hexproof scan gates in `static_abilities`
/// (`player_ignores_hexproof`, `target_ignores_hexproof`), which each guard their
/// O(battlefield) `.any()` behind the O(1) `static_kind_present(IgnoreHexproof)`
/// presence index — so on a board with zero functioning `IgnoreHexproof` statics this
/// counter stays at 0 across an entire target enumeration.
///
/// Also incremented by `combat::compute_combat_tax` once per admitted call — i.e.
/// once per real `battlefield ∪ command_zone` tax sweep, AFTER its O(1)
/// `static_kind_present(CantAttack / CantBlock / CantAttackOrBlock)` gate. Attack
/// candidate enumeration asks for a tax verdict once per proposed (attacker,
/// target) pairing, so on a board with no combat-tax static this counter stays at
/// 0 across the whole enumeration instead of reaching 2N.
pub fn record_static_full_scan() {
    with_mut(|s| s.static_full_scans += 1);
}

/// Counts full `game_active_statics` scans for `CastWithKeyword` and `CastWithFlash` spell grants.
/// The O(1) `static_kind_present` gates should keep this at zero during candidate
/// generation when no functioning spell grant exists.
pub fn record_spell_keyword_grant_scan() {
    with_mut(|s| s.spell_keyword_grant_scans += 1);
}

/// Counts every full-body execution of `blocker_can_block_shadow` (each a
/// whole-battlefield `check_static_ability(CanBlockShadow)` sweep). The combat
/// block-legality loops hoist a once-computed `CanBlockShadow` existence gate to
/// drive this toward zero, collapsing the O(attackers×blockers×N) per-blocker
/// scan to O(N) when no such static exists.
pub fn record_combat_shadow_block_scan() {
    with_mut(|s| s.combat_shadow_block_scans += 1);
}

/// Counts every per-provider `matches_target_filter` evaluation done while
/// populating the per-controller provider cache in the referenced-grant
/// expanders. Memoizing the matching-provider set by recipient controller
/// collapses the O(recipients×objects) filter sweep to O(controllers×objects).
pub fn record_granted_ability_provider_scan() {
    with_mut(|s| s.granted_ability_provider_scans += 1);
}

/// Counts the two exact restriction scans that walk
/// `battlefield_active_statics`: activation-limit modifiers and
/// activate-as-instant permissions. Their callers gate by mode first, so absent
/// modes should leave this at zero.
pub fn record_restriction_static_exact_scan() {
    with_mut(|s| s.restriction_static_exact_scans += 1);
}

/// Counts once-computed activation-restriction mode gates. Board-wide legal
/// action production should compute this once and thread it through every
/// candidate; direct activation legality computes it locally for the one call.
pub fn record_restriction_static_mode_gate_scan() {
    with_mut(|s| s.restriction_static_mode_gate_scans += 1);
}

/// Counts legend-rule mode gate computations. The SBA legend-rule pass should
/// compute this once before testing every legendary permanent.
pub fn record_legend_rule_mode_gate_scan() {
    with_mut(|s| s.legend_rule_mode_gate_scans += 1);
}

/// Counts one shared battlefield snapshot built for each SBA fixpoint iteration.
pub fn record_sba_battlefield_snapshot_build() {
    with_mut(|s| s.sba_battlefield_snapshot_builds += 1);
}

/// Counts SBA fixpoint iterations where an empty battlefield lets battlefield-only
/// SBAs short-circuit while nonbattlefield SBAs still run.
pub fn record_sba_empty_battlefield_short_circuit() {
    with_mut(|s| s.sba_empty_battlefield_short_circuits += 1);
}

pub fn record_layers_full_eval() {
    with_mut(|s| s.layers_full_eval += 1);
}

pub fn record_layers_incremental() {
    with_mut(|s| s.layers_incremental += 1);
}

pub fn record_layers_escalated() {
    with_mut(|s| s.layers_escalated += 1);
}

pub fn record_activation_verdict_pass() {
    with_mut(|s| s.activation_verdict_passes += 1);
}

pub fn record_activation_block_display_abilities_examined(examined: usize) {
    with_mut(|s| s.activation_block_display_abilities_examined += examined as u64);
}

pub fn record_activation_verdict_flush_clone() {
    with_mut(|s| s.activation_verdict_flush_clones += 1);
}

pub fn record_mana_display_sweep(swept_objects: usize) {
    with_mut(|s| {
        s.mana_display_sweeps += 1;
        s.mana_display_swept_objects += swept_objects as u64;
    });
}

pub fn record_stack_batch_candidate() {
    with_mut(|s| s.stack_batch_candidates += 1);
}

pub fn record_stack_batch_plan() {
    with_mut(|s| s.stack_batch_plans += 1);
}

pub fn record_stack_batch_observer_refusal() {
    with_mut(|s| s.stack_batch_observer_refusals += 1);
}

pub fn record_stack_batched_entries(entries: u32) {
    with_mut(|s| s.stack_batched_entries += u64::from(entries));
}

pub fn record_stack_inert_noop_batch(entries: u32) {
    with_mut(|s| {
        s.stack_inert_noop_batches += 1;
        s.stack_inert_noop_entries += u64::from(entries);
    });
}

pub fn record_legal_actions_spell_cost_sweep() {
    with_mut(|s| s.legal_actions_spell_cost_sweeps += 1);
}

pub fn record_priority_cast_probe_build() {
    with_mut(|s| s.priority_cast_probe_builds += 1);
}

pub fn record_auto_tap_source_cache_build() {
    with_mut(|s| s.auto_tap_source_cache_builds += 1);
}

pub fn record_cached_auto_tap_source_reuse() {
    with_mut(|s| s.cached_auto_tap_source_reuses += 1);
}

pub fn record_cached_auto_tap_source_reject() {
    with_mut(|s| s.cached_auto_tap_source_rejects += 1);
}

pub fn record_mana_aura_trigger_scan() {
    with_mut(|s| s.mana_aura_trigger_scans += 1);
}

pub fn record_crew_eligibility_scan() {
    with_mut(|s| s.crew_eligibility_scans += 1);
}

pub fn record_attackable_player_sweep() {
    with_mut(|s| s.attackable_player_sweeps += 1);
}

pub fn snapshot() -> PerfCounterSnapshot {
    COUNTERS.with(|c| c.get())
}

pub(crate) fn record_play_trace_action() {
    with_mut(|s| s.play_trace_actions_recorded += 1);
}

pub(crate) fn record_period_confirm_replay() {
    with_mut(|s| s.period_confirm_replays += 1);
}

#[cfg(feature = "test-support")]
pub fn homogeneous_target_walk_cache_snapshot() -> HomogeneousTargetWalkCacheCounters {
    HOMOGENEOUS_TARGET_WALK_CACHE_COUNTERS.with(Cell::get)
}

#[cfg(feature = "test-support")]
pub fn prior_target_binding_snapshot() -> PriorTargetBindingCounters {
    PRIOR_TARGET_BINDING_COUNTERS.with(Cell::get)
}

#[cfg(feature = "test-support")]
pub fn declared_life_charge_snapshot() -> DeclaredLifeChargeCounters {
    DECLARED_LIFE_CHARGE_COUNTERS.with(Cell::get)
}

#[cfg(feature = "test-support")]
pub fn selection_combination_snapshot() -> SelectionCombinationCounters {
    SELECTION_COMBINATION_COUNTERS.with(Cell::get)
}

#[cfg(feature = "test-support")]
pub fn bounded_reader_snapshot() -> BoundedReaderCounters {
    BOUNDED_READER_COUNTERS.with(Cell::get)
}

/// One targeted-cast offer witness run: its spend, and whether it certified.
#[cfg(feature = "test-support")]
pub fn record_targeted_offer_witness(witness: &crate::ai_support::TargetedCastWitness) {
    TARGETED_OFFER_WITNESS_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.calls += 1;
        match witness.verdict {
            crate::ai_support::TargetedCastVerdict::Completed => counters.completed += 1,
            crate::ai_support::TargetedCastVerdict::NotFound
            | crate::ai_support::TargetedCastVerdict::Indeterminate => {}
        }
        counters.reducer_attempts += witness.reducer_attempts as u64;
        cell.set(counters);
    });
}

#[cfg(feature = "test-support")]
pub fn targeted_offer_witness_snapshot() -> TargetedOfferWitnessCounters {
    TARGETED_OFFER_WITNESS_COUNTERS.with(Cell::get)
}

#[cfg(feature = "test-support")]
pub fn reset_targeted_offer_witness_counters() {
    TARGETED_OFFER_WITNESS_COUNTERS
        .with(|counters| counters.set(TargetedOfferWitnessCounters::default()));
}

#[cfg(feature = "test-support")]
fn with_window_witness(f: impl FnOnce(&mut WindowWitnessSearchCounters)) {
    WINDOW_WITNESS_SEARCH_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        f(&mut counters);
        cell.set(counters);
    });
}

/// CR 601.2g: one charge of mana-window work: counted under its kind when the
/// snapshot accepted it, as a refusal when a spent snapshot turned it away.
#[cfg(feature = "test-support")]
pub(crate) fn record_window_witness_work(work: crate::game::casting::WindowWork, charged: bool) {
    use crate::game::casting::WindowWork;
    with_window_witness(|c| {
        if !charged {
            c.refusals += 1;
            return;
        }
        let kind = match work {
            WindowWork::OfferScreen => &mut c.offer_screens,
            WindowWork::CapacityScreen => &mut c.prechecks,
            WindowWork::SetupPass => &mut c.setup_passes,
            WindowWork::ReadinessPass => &mut c.readiness_passes,
            WindowWork::RevisitCheck => &mut c.revisit_checks,
            WindowWork::AnswerSetup => &mut c.answer_setups,
            WindowWork::Normalization => &mut c.normalizations,
            WindowWork::ProducerSizing => &mut c.producer_sizings,
            WindowWork::Board => &mut c.boards,
            WindowWork::Probe => &mut c.probes,
        };
        *kind += 1;
    });
}

/// CR 601.2g: one candidate a readiness pass refused.
#[cfg(feature = "test-support")]
pub(crate) fn record_window_witness_screen_refused() {
    with_window_witness(|c| c.screens_refused += 1);
}

/// CR 601.2g: one prompt's choices grouped.
#[cfg(feature = "test-support")]
pub(crate) fn record_window_witness_choice_grouping() {
    with_window_witness(|c| c.choice_groupings += 1);
}

/// CR 601.2g: one nested snapshot scope opened on a spent budget.
#[cfg(feature = "test-support")]
pub(crate) fn record_window_witness_scope_opened_spent() {
    with_window_witness(|c| c.scopes_opened_spent += 1);
}

/// CR 601.2g: `copies` whole-state copies settled against the copy budget.
#[cfg(feature = "test-support")]
pub(crate) fn record_window_witness_copies(copies: u64) {
    with_window_witness(|c| c.copies += copies);
}

/// CR 601.2g: one pass over the whole position to identify it.
#[cfg(feature = "test-support")]
pub(crate) fn record_window_witness_identity_pass() {
    with_window_witness(|c| c.identity_passes += 1);
}

#[cfg(feature = "test-support")]
pub fn window_witness_search_snapshot() -> WindowWitnessSearchCounters {
    WINDOW_WITNESS_SEARCH_COUNTERS.with(Cell::get)
}

/// CR 508.1d: one solver target-table build.
#[cfg(feature = "test-support")]
pub fn record_attack_solver_target_table_build() {
    ATTACK_DECLARATION_SOLVER_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.target_table_builds += 1;
        cell.set(counters);
    });
}

/// CR 508.1c: one whole-battlefield sweep taken to derive an attacker cap.
#[cfg(feature = "test-support")]
pub fn record_attack_cap_static_sweep() {
    ATTACK_DECLARATION_SOLVER_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.cap_static_sweeps += 1;
        cell.set(counters);
    });
}

/// CR 508.1b: one per-pairing `attacker_can_attack_target` evaluation.
#[cfg(feature = "test-support")]
pub fn record_attack_pairability_evaluation() {
    ATTACK_DECLARATION_SOLVER_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.pairability_evaluations += 1;
        cell.set(counters);
    });
}

/// CR 702.3b: one full-body `combat::creature_can_attack_despite_defender`
/// execution — a defender-permission lookup that got PAST the `!Defender` guard.
#[cfg(feature = "test-support")]
pub fn record_defender_permission_lookup() {
    ATTACK_DECLARATION_SOLVER_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.defender_permission_lookups += 1;
        cell.set(counters);
    });
}

#[cfg(feature = "test-support")]
pub fn attack_declaration_solver_snapshot() -> AttackDeclarationSolverCounters {
    ATTACK_DECLARATION_SOLVER_COUNTERS.with(Cell::get)
}

/// CR 601.2f + CR 602.2b: one settlement write-back choosing the mana carrier.
#[cfg(feature = "test-support")]
pub fn record_activation_settlement_writeback() {
    ACTIVATION_COST_ROUTE_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.settlement_writebacks += 1;
        cell.set(counters);
    });
}

/// CR 601.2h: one mana-leg finalization that found nothing left to pay.
#[cfg(feature = "test-support")]
pub fn record_activation_zero_mana_leg_skip() {
    ACTIVATION_COST_ROUTE_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.zero_mana_leg_skips += 1;
        cell.set(counters);
    });
}

/// CR 601.2c + CR 602.2b: one run of the target-settlement cost lock.
#[cfg(feature = "test-support")]
pub fn record_activation_settlement(
    snapshot: Option<&crate::types::casting_costs::ActivationCostSnapshot>,
) {
    ACTIVATION_COST_ROUTE_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.settlements += 1;
        match snapshot.map(|snapshot| &snapshot.lock) {
            Some(crate::types::casting_costs::ActivationCostLock::Open { .. }) => {
                counters.open_settlements += 1;
            }
            Some(crate::types::casting_costs::ActivationCostLock::Locked { .. }) => {}
            None => counters.carrierless_settlements += 1,
        }
        cell.set(counters);
    });
}

/// CR 601.2f: one reach of an unlocked-cost guard.
#[cfg(feature = "test-support")]
pub fn record_activation_cost_guard(site: crate::game::casting::ActivationCostGuardSite) {
    ACTIVATION_COST_ROUTE_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.guard_reaches[site as usize] += 1;
        cell.set(counters);
    });
}

/// CR 118.3 + CR 601.2c: one pre-activation feasibility walk over target
/// assignments.
#[cfg(feature = "test-support")]
pub fn record_activation_cost_window_search() {
    ACTIVATION_COST_ROUTE_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.window_searches += 1;
        cell.set(counters);
    });
}

#[cfg(feature = "test-support")]
pub fn activation_cost_route_snapshot() -> ActivationCostRouteCounters {
    ACTIVATION_COST_ROUTE_COUNTERS.with(Cell::get)
}

/// One unit of target-completion walk work, performed after its charge succeeded.
#[cfg(feature = "test-support")]
pub fn record_completion_walk_work(op: crate::game::ability_utils::WalkOp) {
    COMPLETION_WALK_WORK.with(|cell| {
        let mut work = cell.get();
        work.per_op[op as usize] += 1;
        cell.set(work);
    });
}

#[cfg(feature = "test-support")]
pub fn completion_walk_work_snapshot() -> CompletionWalkWork {
    COMPLETION_WALK_WORK.with(Cell::get)
}

#[cfg(feature = "test-support")]
pub(crate) fn record_signed_pool_visits(build: usize, merge: usize) {
    SIGNED_POOL_VISITS.with(|cell| {
        let mut visits = cell.get();
        visits.build += build as u64;
        visits.merge += merge as u64;
        cell.set(visits);
    });
}

#[cfg(feature = "test-support")]
pub fn signed_pool_visits_snapshot() -> SignedPoolVisits {
    SIGNED_POOL_VISITS.with(Cell::get)
}

/// CR 610.3b: one search of the latch pass's event buffer for a holder's trigger event.
#[cfg(feature = "test-support")]
pub fn record_exile_return_trigger_origin_lookup() {
    EXILE_RETURN_LATCH_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.trigger_origin_lookups += 1;
        cell.set(counters);
    });
}

#[cfg(feature = "test-support")]
pub fn exile_return_latch_snapshot() -> ExileReturnLatchCounters {
    EXILE_RETURN_LATCH_COUNTERS.with(Cell::get)
}

/// CR 603.10a: one co-departure observer index build.
#[cfg(feature = "test-support")]
pub fn record_co_departure_index_build() {
    CO_DEPARTURE_OBSERVER_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.index_builds += 1;
        cell.set(counters);
    });
}

/// CR 603.10a: one co-departed observer whose source context was resolved.
#[cfg(feature = "test-support")]
pub fn record_co_departure_observer_resolution() {
    CO_DEPARTURE_OBSERVER_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.observer_resolutions += 1;
        cell.set(counters);
    });
}

#[cfg(feature = "test-support")]
pub fn co_departure_observer_snapshot() -> CoDepartureObserverCounters {
    CO_DEPARTURE_OBSERVER_COUNTERS.with(Cell::get)
}

/// CR 603.10: one departed observer matched against an earlier event of its
/// resolution's departure window.
#[cfg(feature = "test-support")]
pub fn record_departure_window_context_resolution() {
    DEPARTURE_WINDOW_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.context_resolutions += 1;
        cell.set(counters);
    });
}

/// CR 608.2c + CR 603.10: one event of a departed observer's own instruction
/// cut from its departure window.
#[cfg(feature = "test-support")]
pub fn record_departure_window_in_instruction_cut() {
    DEPARTURE_WINDOW_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.in_instruction_cuts += 1;
        cell.set(counters);
    });
}

/// One battlefield departure without an instruction lead.
#[cfg(feature = "test-support")]
pub fn record_unstamped_departure() {
    DEPARTURE_WINDOW_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.unstamped_departures += 1;
        cell.set(counters);
    });
}

#[cfg(feature = "test-support")]
pub fn departure_window_snapshot() -> DepartureWindowCounters {
    DEPARTURE_WINDOW_COUNTERS.with(Cell::get)
}

/// CR 603.3b: one drain that resumed a paused stage in the order it was taken.
#[cfg(feature = "test-support")]
pub fn record_trigger_stage_resume() {
    TRIGGER_STAGE_RESUMES.with(|count| count.set(count.get() + 1));
}

#[cfg(feature = "test-support")]
pub fn trigger_stage_resumes() -> u64 {
    TRIGGER_STAGE_RESUMES.with(Cell::get)
}

#[cfg(feature = "test-support")]
pub fn reset_prior_target_binding_counters() {
    PRIOR_TARGET_BINDING_COUNTERS
        .with(|counters| counters.set(PriorTargetBindingCounters::default()));
}

#[cfg(feature = "test-support")]
pub fn reset_declared_life_charge_counters() {
    DECLARED_LIFE_CHARGE_COUNTERS
        .with(|counters| counters.set(DeclaredLifeChargeCounters::default()));
}

#[cfg(feature = "test-support")]
fn with_take_cost(f: impl FnOnce(&mut TakeCostCounters)) {
    TAKE_COST_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        f(&mut counters);
        cell.set(counters);
    });
}

/// Counts `entry` deep-copied, starting a copy run unless it sits right after the last entry
/// copied.
#[cfg(feature = "test-support")]
pub fn record_history_entry_copied<T>(entry: &T) {
    let start = std::ptr::from_ref(entry).addr();
    let contiguous =
        HISTORY_COPY_END.with(|end| end.replace(start + std::mem::size_of::<T>()) == start);
    with_take_cost(|c| {
        c.history_entries_copied += 1;
        c.history_copy_runs += u64::from(!contiguous);
    });
}

#[cfg(feature = "test-support")]
pub fn record_history_map_entries_unshared(entries: u64) {
    with_take_cost(|c| c.history_map_entries_unshared += entries);
}

#[cfg(feature = "test-support")]
pub fn record_state_copy() {
    with_take_cost(|c| c.state_copies += 1);
}

#[cfg(feature = "test-support")]
pub fn record_journal_keyed_read() {
    with_take_cost(|c| c.journal_keyed_reads += 1);
}

#[cfg(feature = "test-support")]
pub fn record_journal_record_examined() {
    with_take_cost(|c| c.journal_records_examined += 1);
}

#[cfg(feature = "test-support")]
pub fn record_drive_snapshot() {
    with_take_cost(|c| c.drive_snapshots += 1);
}

/// Runs a debug-build check without charging its work to the take-cost counters.
#[cfg(debug_assertions)]
pub(crate) fn outside_take_cost(check: impl FnOnce()) {
    #[cfg(feature = "test-support")]
    let counted = TAKE_COST_COUNTERS.with(Cell::get);
    check();
    #[cfg(feature = "test-support")]
    TAKE_COST_COUNTERS.with(|cell| cell.set(counted));
}

#[cfg(feature = "test-support")]
pub fn record_pool_entries_walked(entries: u64) {
    with_take_cost(|c| c.pool_entries_walked += entries);
}

#[cfg(feature = "test-support")]
pub fn record_laid_items_summed(items: u64) {
    with_take_cost(|c| c.laid_items_summed += items);
}

#[cfg(feature = "test-support")]
pub fn record_laid_sum_read() {
    with_take_cost(|c| c.laid_sums_read += 1);
}

#[cfg(feature = "test-support")]
pub fn take_cost_snapshot() -> TakeCostCounters {
    TAKE_COST_COUNTERS.with(Cell::get)
}

#[cfg(feature = "test-support")]
pub(crate) fn record_play_trace(f: impl FnOnce(&mut PlayTraceCounters)) {
    PLAY_TRACE_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        f(&mut counters);
        cell.set(counters);
    });
}

#[cfg(feature = "test-support")]
pub fn play_trace_counters() -> PlayTraceCounters {
    PLAY_TRACE_COUNTERS.with(Cell::get)
}

/// Every take recorded on this thread since the last [`reset`], in order.
#[cfg(feature = "test-support")]
pub fn take_cost_records() -> Vec<TakeCostRecord> {
    TAKE_COST_RECORDS.with(|records| records.borrow().clone())
}

#[cfg(feature = "test-support")]
pub fn reset_take_cost() {
    TAKE_COST_COUNTERS.with(|counters| counters.set(TakeCostCounters::default()));
    TAKE_COST_RECORDS.with(|records| records.borrow_mut().clear());
    REPETITION_CAPTURES.with(|captures| captures.borrow_mut().clear());
}

/// One performed repetition of a take: the state its cycle started from and the state it
/// came round to.
#[cfg(feature = "test-support")]
pub struct RepetitionCapture {
    pub start: crate::types::game_state::GameState,
    pub end: crate::types::game_state::GameState,
}

/// Makes every later real take on this thread capture each performed repetition.
#[cfg(feature = "test-support")]
pub fn arm_repetition_capture() {
    REPETITION_CAPTURE_ARMED.with(|armed| armed.set(true));
}

/// The repetitions captured on this thread since the last call, in order.
#[cfg(feature = "test-support")]
pub fn take_repetition_captures() -> Vec<RepetitionCapture> {
    REPETITION_CAPTURES.with(|captures| std::mem::take(&mut *captures.borrow_mut()))
}

/// Builds one take's [`TakeCostRecord`] as the replay drive performs it.
#[cfg(feature = "test-support")]
struct TakeCostRecorder {
    count: u32,
    // A take begun inside a simulation probe is a scratch take, not a real one.
    in_probe: bool,
    take_start: TakeCostCounters,
    cycle_start: TakeCostCounters,
    cycles: Vec<TakeCostCounters>,
    applied: u32,
    repetition_start: Option<crate::types::game_state::GameState>,
}

#[cfg(feature = "test-support")]
impl TakeCostRecorder {
    fn begin(count: u32) -> Self {
        let now = take_cost_snapshot();
        Self {
            count,
            in_probe: crate::game::engine::in_simulation_probe(),
            take_start: now,
            cycle_start: now,
            cycles: Vec::new(),
            applied: 0,
            repetition_start: None,
        }
    }

    fn begin_cycle(&mut self, state: &crate::types::game_state::GameState) {
        self.cycle_start = take_cost_snapshot();
        self.repetition_start =
            (!self.in_probe && REPETITION_CAPTURE_ARMED.with(Cell::get)).then(|| state.clone());
    }

    fn end_cycle(&mut self, state: &crate::types::game_state::GameState) {
        self.cycles
            .push(take_cost_snapshot().since(self.cycle_start));
        if let Some(start) = self.repetition_start.take() {
            let end = state.clone();
            REPETITION_CAPTURES
                .with(|captures| captures.borrow_mut().push(RepetitionCapture { start, end }));
        }
    }

    fn finish(self, delivered: u32) {
        if self.in_probe {
            return;
        }
        let record = TakeCostRecord {
            count: self.count,
            delivered,
            whole_take: take_cost_snapshot().since(self.take_start),
            cycles: self.cycles,
            applied: self.applied,
        };
        TAKE_COST_RECORDS.with(|records| records.borrow_mut().push(record));
    }
}

/// The replay take whose [`TakeCostRecord`] the take hooks build, from `begin` until it is
/// finished or dropped; a dropped take records nothing.
#[cfg(feature = "test-support")]
pub(crate) struct ActiveTake {
    delivered: Option<u32>,
}

#[cfg(feature = "test-support")]
impl ActiveTake {
    pub(crate) fn begin(count: u32) -> Self {
        ACTIVE_TAKES.with(|takes| takes.borrow_mut().push(TakeCostRecorder::begin(count)));
        Self { delivered: None }
    }

    pub(crate) fn finish(mut self, delivered: u32) {
        self.delivered = Some(delivered);
    }
}

#[cfg(feature = "test-support")]
impl Drop for ActiveTake {
    fn drop(&mut self) {
        let recorder = ACTIVE_TAKES.with(|takes| takes.borrow_mut().pop());
        if let (Some(recorder), Some(delivered)) = (recorder, self.delivered) {
            recorder.finish(delivered);
        }
    }
}

#[cfg(feature = "test-support")]
fn with_active_take(f: impl FnOnce(&mut TakeCostRecorder)) {
    ACTIVE_TAKES.with(|takes| {
        if let Some(take) = takes.borrow_mut().last_mut() {
            f(take);
        }
    });
}

/// Opens the active take's record of the repetition performed from `state`.
#[cfg(feature = "test-support")]
pub(crate) fn take_cycle_begin(state: &crate::types::game_state::GameState) {
    with_active_take(|take| take.begin_cycle(state));
}

/// Closes the active take's record of the repetition that came round at `state`.
#[cfg(feature = "test-support")]
pub(crate) fn take_cycle_end(state: &crate::types::game_state::GameState) {
    with_active_take(|take| take.end_cycle(state));
}

/// Counts `k` repetitions the active take applied in closed form.
#[cfg(feature = "test-support")]
pub(crate) fn take_applied(k: u32) {
    with_active_take(|take| take.applied += k);
}

/// Test-only counts of the repetitions every performance performed and applied in closed form.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PeriodBatchCounters {
    pub performed: u64,
    pub applied: u64,
    /// Settle points a slice application settled.
    pub settled: u64,
    /// Settle points a slice application recorded without settling.
    pub recorded: u64,
    /// Commands a slice application applied, and summed commands a fold applied.
    pub slice_commands: u64,
    /// Kept entries a fold re-appended, the fold check's included.
    pub reappended: u64,
    /// Repetitions a take's commit folded.
    pub folded: u64,
    /// Watch margins a certification's sampler read, each start included.
    pub margins_read: u64,
    /// Watches a breakpoint read asked for their crossing.
    pub crossings_read: u64,
    /// Offset pairs those crossings were tested over, one count per pair a read iterates.
    pub pairs_tested: u64,
    /// Counter-added ledger entries an insertion compared its record with.
    pub ledger_compares: u64,
    /// Growth balances a certification's accumulation or lookup examined; a keyed access counts one.
    pub balance_lookups: u64,
}

#[cfg(feature = "test-support")]
impl PeriodBatchCounters {
    /// The counts accrued since `earlier`, a snapshot taken on the same thread.
    pub fn since(self, earlier: Self) -> Self {
        Self {
            performed: self.performed - earlier.performed,
            applied: self.applied - earlier.applied,
            settled: self.settled - earlier.settled,
            recorded: self.recorded - earlier.recorded,
            slice_commands: self.slice_commands - earlier.slice_commands,
            reappended: self.reappended - earlier.reappended,
            folded: self.folded - earlier.folded,
            margins_read: self.margins_read - earlier.margins_read,
            crossings_read: self.crossings_read - earlier.crossings_read,
            pairs_tested: self.pairs_tested - earlier.pairs_tested,
            ledger_compares: self.ledger_compares - earlier.ledger_compares,
            balance_lookups: self.balance_lookups - earlier.balance_lookups,
        }
    }
}

#[cfg(feature = "test-support")]
pub fn period_batch_counters() -> PeriodBatchCounters {
    PERIOD_BATCH_COUNTERS.with(Cell::get)
}

#[cfg(feature = "test-support")]
pub(crate) fn record_period_batch(f: impl FnOnce(&mut PeriodBatchCounters)) {
    PERIOD_BATCH_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        f(&mut counters);
        cell.set(counters);
    });
}

pub fn reset() {
    COUNTERS.with(|c| c.set(PerfCounterSnapshot::default()));
    #[cfg(feature = "test-support")]
    reset_pt_publication_scans();
    #[cfg(feature = "test-support")]
    BLOCKER_REQUIREMENT_SEARCH_NODES.with(|count| count.set(0));
    #[cfg(feature = "test-support")]
    PREFERRED_BLOCKER_SEARCH_NODES.with(|count| count.set(0));
    #[cfg(feature = "test-support")]
    DEFENDER_WALK_RUNS.with(|count| count.set(0));
    #[cfg(feature = "test-support")]
    DECLARED_PERFORMANCE_REQUESTS.with(|count| count.set(0));
    #[cfg(feature = "test-support")]
    DECLARED_PERFORMANCES.with(|count| count.set(0));
    #[cfg(feature = "test-support")]
    BATCHED_JOURNAL_HIGH_WATER.with(|high| high.set(0));
    #[cfg(feature = "test-support")]
    HOMOGENEOUS_TARGET_WALK_CACHE_COUNTERS
        .with(|counters| counters.set(HomogeneousTargetWalkCacheCounters::default()));
    #[cfg(feature = "test-support")]
    reset_prior_target_binding_counters();
    #[cfg(feature = "test-support")]
    WINDOW_WITNESS_SEARCH_COUNTERS
        .with(|counters| counters.set(WindowWitnessSearchCounters::default()));
    #[cfg(feature = "test-support")]
    reset_declared_life_charge_counters();
    #[cfg(feature = "test-support")]
    reset_untap_witness_root_scope_entries();
    #[cfg(feature = "test-support")]
    reset_untap_witness_scope_work_requested();
    #[cfg(feature = "test-support")]
    reset_untap_witness_scope_work_spent();
    #[cfg(feature = "test-support")]
    SELECTION_COMBINATION_COUNTERS
        .with(|counters| counters.set(SelectionCombinationCounters::default()));
    #[cfg(feature = "test-support")]
    BOUNDED_READER_COUNTERS.with(|counters| counters.set(BoundedReaderCounters::default()));
    #[cfg(feature = "test-support")]
    ATTACK_DECLARATION_SOLVER_COUNTERS
        .with(|counters| counters.set(AttackDeclarationSolverCounters::default()));
    #[cfg(feature = "test-support")]
    ACTIVATION_COST_ROUTE_COUNTERS
        .with(|counters| counters.set(ActivationCostRouteCounters::default()));
    #[cfg(feature = "test-support")]
    COMPLETION_WALK_WORK.with(|counters| counters.set(CompletionWalkWork::default()));
    #[cfg(feature = "test-support")]
    SIGNED_POOL_VISITS.with(|counters| counters.set(SignedPoolVisits::default()));
    #[cfg(feature = "test-support")]
    reset_take_cost();
    #[cfg(feature = "test-support")]
    PLAY_TRACE_COUNTERS.with(|counters| counters.set(PlayTraceCounters::default()));
    #[cfg(feature = "test-support")]
    EXILE_RETURN_LATCH_COUNTERS.with(|counters| counters.set(ExileReturnLatchCounters::default()));
    #[cfg(feature = "test-support")]
    CO_DEPARTURE_OBSERVER_COUNTERS
        .with(|counters| counters.set(CoDepartureObserverCounters::default()));
    #[cfg(feature = "test-support")]
    DEPARTURE_WINDOW_COUNTERS.with(|counters| counters.set(DepartureWindowCounters::default()));
    #[cfg(feature = "test-support")]
    TRIGGER_STAGE_RESUMES.with(|count| count.set(0));
    #[cfg(feature = "test-support")]
    STACK_BULK_COUNTERS.with(|counters| counters.set(StackBulkCounters::default()));
    #[cfg(feature = "test-support")]
    TRIGGER_INDEX_COUNTERS.with(|counters| counters.set(TriggerIndexCounters::default()));
    #[cfg(feature = "test-support")]
    STACK_REACH_COUNTERS.with(|counters| counters.set(StackReachCounters::default()));
    #[cfg(feature = "test-support")]
    EFFECT_MANA_FUNDING_PROBE_COUNTERS
        .with(|counters| counters.set(EffectManaFundingProbeCounters::default()));
    #[cfg(feature = "test-support")]
    CONTROL_DEPENDENCY_COUNTERS.with(|counters| counters.set(ControlDependencyCounters::default()));
    #[cfg(feature = "test-support")]
    CAST_UNDO_RECORD_COUNTERS.with(|counters| counters.set(CastUndoRecordCounters::default()));
    #[cfg(feature = "test-support")]
    TOKEN_CATALOG_COUNTERS.with(|counters| counters.set(TokenCatalogCounters::default()));
    #[cfg(feature = "test-support")]
    LEGACY_SIDECAR_COUNTERS.with(|counters| counters.set(LegacySidecarCounters::default()));
}

/// One committed bulk token run resolved `n` stack entries.
#[cfg(feature = "test-support")]
pub fn record_stack_bulk_entries(n: u32) {
    STACK_BULK_COUNTERS.with(|cell| {
        let mut c = cell.get();
        c.bulk_entries += u64::from(n);
        cell.set(c);
    });
}

/// One post-action pipeline pass (one priority checkpoint).
#[cfg(feature = "test-support")]
pub fn record_post_action_pipeline_pass() {
    STACK_BULK_COUNTERS.with(|cell| {
        let mut c = cell.get();
        c.post_action_pipeline_passes += 1;
        cell.set(c);
    });
}

#[cfg(feature = "test-support")]
pub fn stack_bulk_snapshot() -> StackBulkCounters {
    STACK_BULK_COUNTERS.with(Cell::get)
}

/// One full `TriggerIndex::rebuild_from_battlefield`.
#[cfg(feature = "test-support")]
pub fn record_trigger_index_rebuild() {
    TRIGGER_INDEX_COUNTERS.with(|cell| {
        let mut c = cell.get();
        c.full_rebuilds += 1;
        cell.set(c);
    });
}

#[cfg(feature = "test-support")]
pub fn trigger_index_snapshot() -> TriggerIndexCounters {
    TRIGGER_INDEX_COUNTERS.with(Cell::get)
}

/// One `stack_reach::stack_entry_node_reach` call for an entry with an ability.
#[cfg(feature = "test-support")]
pub fn record_stack_entry_reach() {
    STACK_REACH_COUNTERS.with(|cell| {
        let mut c = cell.get();
        c.entry_reaches += 1;
        cell.set(c);
    });
}

#[cfg(feature = "test-support")]
pub fn stack_reach_snapshot() -> StackReachCounters {
    STACK_REACH_COUNTERS.with(Cell::get)
}

/// One funding probe of a resolution-time effect mana payment.
#[cfg(feature = "test-support")]
pub fn record_effect_mana_funding_probe() {
    EFFECT_MANA_FUNDING_PROBE_COUNTERS.with(|cell| {
        let mut c = cell.get();
        c.probes += 1;
        cell.set(c);
    });
}

#[cfg(feature = "test-support")]
pub fn effect_mana_funding_probe_snapshot() -> EffectManaFundingProbeCounters {
    EFFECT_MANA_FUNDING_PROBE_COUNTERS.with(Cell::get)
}

/// One Layer 2 control-dependency preview (a state clone).
#[cfg(feature = "test-support")]
pub fn record_control_dependency_preview() {
    CONTROL_DEPENDENCY_COUNTERS.with(|cell| {
        let mut c = cell.get();
        c.previews += 1;
        cell.set(c);
    });
}

#[cfg(feature = "test-support")]
pub fn control_dependency_snapshot() -> ControlDependencyCounters {
    CONTROL_DEPENDENCY_COUNTERS.with(Cell::get)
}

#[cfg(feature = "test-support")]
fn with_cast_undo_record(f: impl FnOnce(&mut CastUndoRecordCounters)) {
    CAST_UNDO_RECORD_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        f(&mut counters);
        cell.set(counters);
    });
}

/// CR 734.1: one changed-member cast-undo value holding `objects` game objects,
/// `deck_pool_entries` deck pools and `journal_entries` journal entries.
#[cfg(feature = "test-support")]
pub fn record_cast_undo_value(objects: usize, deck_pool_entries: usize, journal_entries: usize) {
    with_cast_undo_record(|c| {
        c.values += 1;
        c.objects += objects as u64;
        c.deck_pool_entries += deck_pool_entries as u64;
        c.journal_entries += journal_entries as u64;
    });
}

/// CR 734.1: one recorded step also computed over the complete states.
#[cfg(feature = "test-support")]
pub fn record_cast_undo_reference_check() {
    with_cast_undo_record(|c| c.reference_checks += 1);
}

/// CR 734.1: one reference-checked step that folded a cast-start boundary.
#[cfg(feature = "test-support")]
pub fn record_cast_undo_cast_start_reference_check() {
    with_cast_undo_record(|c| c.cast_start_reference_checks += 1);
}

/// CR 601.2a: one cast-start boundary built.
#[cfg(feature = "test-support")]
pub fn record_cast_start_boundary() {
    with_cast_undo_record(|c| c.cast_start_boundaries += 1);
}

/// One value a cast-start boundary was diffed from, `bytes` long as JSON.
#[cfg(feature = "test-support")]
pub fn record_cast_start_bytes(bytes: usize) {
    with_cast_undo_record(|c| c.cast_start_bytes += bytes as u64);
}

/// CR 734.1: one cast-start boundary also built from the complete states.
#[cfg(feature = "test-support")]
pub fn record_cast_start_boundary_check() {
    with_cast_undo_record(|c| c.cast_start_boundary_checks += 1);
}

#[cfg(feature = "test-support")]
pub fn cast_undo_record_snapshot() -> CastUndoRecordCounters {
    CAST_UNDO_RECORD_COUNTERS.with(Cell::get)
}

#[cfg(feature = "test-support")]
fn with_token_catalog(f: impl FnOnce(&mut TokenCatalogCounters)) {
    TOKEN_CATALOG_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        f(&mut counters);
        cell.set(counters);
    });
}

/// One catalog rules text run through the Oracle parser.
#[cfg(feature = "test-support")]
pub fn record_catalog_rules_text_parse() {
    with_token_catalog(|c| c.parses += 1);
}

/// One catalog parse served from the memo.
#[cfg(feature = "test-support")]
pub fn record_catalog_rules_text_memo_hit() {
    with_token_catalog(|c| c.memo_hits += 1);
}

#[cfg(feature = "test-support")]
pub fn token_catalog_snapshot() -> TokenCatalogCounters {
    TOKEN_CATALOG_COUNTERS.with(Cell::get)
}

/// One v1 sidecar struct read.
#[cfg(feature = "test-support")]
pub fn record_legacy_sidecar_read() {
    LEGACY_SIDECAR_COUNTERS.with(|cell| {
        let mut counters = cell.get();
        counters.reads += 1;
        cell.set(counters);
    });
}

#[cfg(feature = "test-support")]
pub fn legacy_sidecar_snapshot() -> LegacySidecarCounters {
    LEGACY_SIDECAR_COUNTERS.with(Cell::get)
}
