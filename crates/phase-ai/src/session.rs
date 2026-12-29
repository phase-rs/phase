//! `AiSession` — per-game cache shared across all decisions.
//!
//! Layered architecture:
//! - Layer 1 (`features`): structural deck data, computed once.
//! - Layer 2 (`plan`): static schedule prior, derived from features.
//! - Layer 3 (policies): consume features + plan + game state per-decision.
//!
//! `AiSession` is `Arc`-wrapped on `AiContext` so cloning the context stays
//! cheap (a refcount bump).

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, RwLock};

use engine::ai_support::{CertifiedFetchFollowUp, CertifiedFetchPrompt, CertifiedPactPlan};
use engine::analysis::decision_template::PinnedDecision::{self, MayChoice};
use engine::analysis::decision_template::{IterationCount::Fixed, MayChoiceOption::Take};
use engine::analysis::resource::{PeriodObjects, ResourceAxis, ResourceVector};
use engine::game::bracket_estimate::EffectiveBracketTier;
use engine::game::DeckEntry;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{GameState, WaitingFor, YieldTarget};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::util::Deadline;

use crate::combo::{ComboLineId, ComboReachability};
use crate::deck_knowledge::{pool_holder, pool_seats};
use crate::deck_profile::DeckProfile;
use crate::features::DeckFeatures;
use crate::plan::{derive_snapshot, PlanSnapshot};
use crate::planner::cached_position_hash;
use crate::policies::registry::PolicyId;
#[cfg(test)]
use crate::policies::PolicyRegistry;
use crate::projection::{project_to, BailReason, Projection, ProjectionHorizon, ProjectionKey};
use crate::strategy_profile::StrategyProfile;
use crate::synergy::SynergyGraph;

/// Commanders are reliably castable build-around cards, so feature/profile
/// detection should treat each commander face as more informative than a
/// singleton main-deck card.
const COMMANDER_ANALYSIS_WEIGHT: u32 = 4;

/// One key is taken per distinct search node, so this deterministic bound prevents
/// the memo from growing for an entire game.
pub const REACHABLE_LINES_CACHE_MAX: usize = 512;

/// `ProjectionKey` minus the projection-specific axes. The turn/active-player
/// fields are both a cheap collision guard on the 64-bit `cached_position_hash`
/// digest and what makes staleness unreachable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReachableLinesKey {
    pub state_hash: u64,
    pub turn_number: u32,
    pub active_player: PlayerId,
    pub ai_player: PlayerId,
}

pub type ReachableLines = Arc<Vec<(ComboLineId, ComboReachability)>>;

type ProspectiveFetchProposals = HashMap<PlayerId, Vec<(GameAction, CertifiedFetchPrompt)>>;
pub(crate) type PactRouteStore = HashMap<PlayerId, CertifiedPactPlan>;
pub(crate) type PactPlanProposals = HashMap<PlayerId, Vec<(GameAction, CertifiedPactPlan)>>;

/// Per-game cache shared by all decisions.
#[derive(Clone, Default)]
pub struct AiSession {
    pub deck_profile: HashMap<PlayerId, DeckProfile>,
    pub features: HashMap<PlayerId, DeckFeatures>,
    pub plan: HashMap<PlayerId, PlanSnapshot>,
    pub strategy: HashMap<PlayerId, StrategyProfile>,
    pub synergy: HashMap<PlayerId, SynergyGraph>,
    pub memory: Arc<RwLock<PolicyMemory>>,
    /// Turn-scoped cache for opponent-turn projections. Key includes
    /// `turn_number` + `active_player`, so stale entries from prior turns
    /// never match — no explicit invalidation needed.
    pub projection_cache: Arc<RwLock<HashMap<ProjectionKey, Arc<Projection>>>>,
    /// Memo for `ComboRegistry::reachable_lines`, which `ComboLinePolicy::verdict` calls once
    /// per CANDIDATE while every candidate at a node shares one `state` (the policy registry
    /// builds one `PolicyContext` per candidate from one batch environment). The cache lives
    /// here and not on the policy because `TacticalPolicy` is `Send + Sync` with
    /// `fn verdict(&self, ..)` behind a `OnceLock`: a `RefCell` field will not compile and a
    /// `Mutex` field would be a process-global lock in the per-candidate inner loop.
    pub reachable_lines_cache: Arc<RwLock<HashMap<ReachableLinesKey, ReachableLines>>>,
    /// Test-only record of every `deadline` argument `get_or_project` has
    /// received, in call order. Lets a policy test observe the projection
    /// budget its caller hands over directly, instead of inferring it from
    /// whether a wall-clock traversal happened to finish inside that budget —
    /// an inference whose verdict depends on host speed. Shared across clones
    /// like `projection_cache`.
    #[cfg(test)]
    pub(crate) projection_deadline_log: Arc<RwLock<Vec<Deadline>>>,
    /// Reducer-certified fetch selection armed only after this session chose
    /// its corresponding root activation. The engine token contains no clone
    /// or hidden terminal state and rejects any stale prompt.
    pub(crate) prospective_fetch_prompt: Arc<RwLock<HashMap<PlayerId, CertifiedFetchPrompt>>>,
    /// One exact cast unlocked by a redeemed prospective fetch prompt. The
    /// engine validates the complete post-selection state before yielding it.
    pub(crate) prospective_fetch_follow_up:
        Arc<RwLock<HashMap<PlayerId, OwedSteps<CertifiedFetchFollowUp>>>>,
    /// Root-scoring proposals awaiting the same decision's final action. The
    /// chosen proposal is moved into `prospective_fetch_prompt`; all others
    /// are discarded immediately.
    pub(crate) prospective_fetch_proposals: Arc<RwLock<ProspectiveFetchProposals>>,
    /// Opaque Pact route retained only after this session selects the exact
    /// certified root. The engine owns delayed-trigger provenance and rejects
    /// every stale, aliased, or non-delayed redemption attempt.
    pub(crate) pact_routes: Arc<RwLock<PactRouteStore>>,
    /// Scoring drafts awaiting root selection. These are never durable routes:
    /// selection atomically transfers only the chosen root's certificate.
    pub(crate) pact_proposals: Arc<RwLock<PactPlanProposals>>,
    /// CR 733.2c: the answer a responder that shortened to its zero place plays there, one action
    /// per decision.
    pub(crate) zero_place_stop: Arc<RwLock<HashMap<PlayerId, OwedSteps<GameAction>>>>,
    /// Casts taken back this turn. An AI-pathology safeguard, not a game rule: the
    /// engine's own list clears on the next pass, and the same cast would be tried and
    /// taken back again in every later window of the turn.
    reversed_casts: Arc<RwLock<HashSet<ReversedCast>>>,
    /// Loops the AI seats declared this step: an AI-pathology safeguard, not a game rule.
    declared_loops: Arc<RwLock<Vec<DeclaredLoop>>>,
    #[cfg(test)]
    pub(crate) policy_registry_override: Option<Arc<PolicyRegistry>>,
}

impl std::fmt::Debug for AiSession {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AiSession")
            .field("deck_profile", &self.deck_profile)
            .field("features", &self.features)
            .field("plan", &self.plan)
            .field("strategy", &self.strategy)
            .field("synergy", &self.synergy)
            .field("memory", &self.memory)
            .field("projection_cache", &self.projection_cache)
            .field("reachable_lines_cache", &self.reachable_lines_cache)
            .field("prospective_fetch_prompt", &self.prospective_fetch_prompt)
            .field(
                "prospective_fetch_follow_up",
                &self.prospective_fetch_follow_up,
            )
            .field(
                "prospective_fetch_proposals",
                &self.prospective_fetch_proposals,
            )
            .field("pact_routes", &self.pact_routes)
            .field("pact_proposals", &self.pact_proposals)
            .field("zero_place_stop", &self.zero_place_stop)
            .field("reversed_casts", &self.reversed_casts)
            .field("declared_loops", &self.declared_loops)
            .finish()
    }
}

/// A cast `player` took back, and how many lands it had played that turn. The next
/// land it plays can make the cast payable, so the record no longer matches then.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ReversedCast {
    turn: u32,
    player: PlayerId,
    lands_played: u8,
    spell: ObjectId,
}

impl ReversedCast {
    fn now(state: &GameState, player: PlayerId, spell: ObjectId) -> Self {
        Self {
            turn: state.turn_number,
            player,
            lands_played: state.players[player.0 as usize].lands_played_this_turn,
            spell,
        }
    }
}

/// Casts this turn by seat, types and name; activations by seat and source name, with no types.
type Plays = BTreeMap<(PlayerId, Vec<CoreType>, String), u32>;

/// Two repetitions the engine may need to offer the loop again, one the play itself may add.
const REPETITIONS_AFTER_A_PLAY: i64 = 3;

/// A loop `seat` declared, and per axis it raises the level it reaches and one repetition's gain.
#[derive(Debug, Clone)]
struct DeclaredLoop {
    step: (u32, Phase),
    seat: PlayerId,
    objects: PeriodObjects,
    choices: Vec<PinnedDecision>,
    rising: Vec<ResourceAxis>,
    count: u32,
    reaches: BTreeMap<ResourceAxis, (i64, i64)>,
    plays: Plays,
}

impl DeclaredLoop {
    /// Whether the offer is this loop, again unbounded; a card it returns is new in its choices.
    fn is_offered(&self, state: &GameState) -> bool {
        matches!(
            &state.waiting_for,
            WaitingFor::LoopShortcut { certificate, .. }
                if certificate.period_objects == self.objects
                    && certificate.rising == self.rising
                    && (certificate.per_cycle.as_ref()).is_some_and(|s| s.bounding().is_none())
        )
    }

    /// The plays made since, without the loop's own, which it makes once a repetition or more.
    fn played(&self, state: &GameState) -> Plays {
        let mut played = plays(state);
        played.retain(|play, made| {
            let since = made.saturating_sub(*self.plays.get(play).unwrap_or(&0));
            (1..self.count).contains(&since)
        });
        played
    }

    /// Whether `action` asks for no more than this loop already gave: its offer at a count no
    /// higher, or, with more already held, its own "may" (CR 603.5).
    fn is_repeated_by(&self, state: &GameState, action: &GameAction) -> bool {
        let holds = |more: i64, times: i64| {
            let held = levels(state, self.seat);
            move |(axis, (level, gain)): (&ResourceAxis, &(i64, i64))| {
                held.get(axis) >= Some(&(level + more + times * gain))
            }
        };
        match (&state.waiting_for, action) {
            _ if self.step != (state.turn_number, state.phase) => false,
            (_, GameAction::DeclareShortcut { count, .. }) => {
                // The seat's own permanent joins the loop, making another one, or rarely adds to it.
                matches!(count, Fixed(count) if *count <= self.count)
                    && self.is_offered(state)
                    && self.reaches.iter().all(holds(0, 0))
                    && !self.played(state).keys().any(|(seat, types, _)| {
                        *seat != self.seat || !types.iter().any(|kind| kind.is_permanent_type())
                    })
            }
            (
                WaitingFor::OptionalEffectChoice { source_id, .. },
                GameAction::DecideOptionalEffect { accept: true },
            ) => {
                // A source that also chose a target can do something new here, and one answered no
                // does not carry the loop on. An opponent's source can make "no" cost something.
                let own = |pin: &&PinnedDecision| {
                    matches!(&pin.slot().source,
                        YieldTarget::ThisObject { source_id: id, .. } if id == source_id)
                };
                let choices: Vec<_> = self.choices.iter().filter(own).collect();
                !choices.is_empty()
                    && (choices.iter()).all(|pin| matches!(pin, MayChoice { take: Take, .. }))
                    && (state.objects.get(source_id)).is_some_and(|one| one.controller == self.seat)
                    // Each repetition raises one of the loop's resources, so one gets this far.
                    && (self.reaches.iter().any(holds(1, REPETITIONS_AFTER_A_PLAY))
                        || self.reaches.iter().all(holds(1, 0)) && self.played(state).is_empty())
            }
            _ => false,
        }
    }
}

/// The plays on record (CR 117.1): no special action, mana ability, crew, saddle or station.
fn plays(state: &GameState) -> Plays {
    let mut plays = Plays::new();
    // A spell still on the stack has changed nothing yet; its cast is the last with its id.
    let mut waiting: HashSet<_> = state.stack.iter().map(|one| Some(one.id)).collect();
    let casts = (state.spells_cast_this_turn_by_player.iter())
        .flat_map(|(seat, casts)| casts.iter().rev().map(move |cast| (*seat, cast)))
        .filter(|(_, cast)| !waiting.remove(&cast.spell_object_id))
        .map(|(seat, cast)| (seat, cast.core_types.clone(), cast.name.clone()));
    let used = (state.abilities_activated_this_turn_by_player.values()).flatten();
    for play in casts.chain(used.map(|one| (one.activator, vec![], one.source_lki.name.clone()))) {
        *plays.entry(play).or_default() += 1;
    }
    plays
}

/// What a snapshot reads, with `seat`'s tokens, which it does not count.
fn levels(state: &GameState, seat: PlayerId) -> BTreeMap<ResourceAxis, i64> {
    let mut held = ResourceVector::snapshot(state);
    let tokens = (state.battlefield.iter())
        .filter_map(|id| state.objects.get(id))
        .filter(|object| object.is_token && object.controller == seat);
    held.tokens_created.insert(seat, tokens.count() as i64);
    held.axis_components().into_iter().collect()
}

/// Steps a session owes a seat, one per decision. The front stays owed until the engine applies
/// the action it was handed out as, so a proposal whose token never applied is handed out again.
#[derive(Debug, Clone)]
pub(crate) struct OwedSteps<T> {
    steps: VecDeque<T>,
    handed: Option<GameAction>,
}

impl<T> OwedSteps<T> {
    pub(crate) fn new(steps: impl Into<VecDeque<T>>) -> Self {
        Self {
            steps: steps.into(),
            handed: None,
        }
    }

    /// Hands out the owed step as the action `issue` makes of it.
    pub(crate) fn hand_out(
        &mut self,
        issue: impl FnOnce(&T) -> Option<GameAction>,
    ) -> Option<GameAction> {
        self.handed = self.steps.front().and_then(issue);
        self.handed.clone()
    }

    /// Whether anything is still owed after the engine applied `action`.
    fn applied(&mut self, action: &GameAction) -> bool {
        if self.handed.as_ref() == Some(action) {
            self.handed = None;
            self.steps.pop_front();
        }
        !self.steps.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn owed(&self) -> &VecDeque<T> {
        &self.steps
    }
}

/// The engine's answer to an action an AI seat submitted.
#[derive(Debug, Clone, Copy)]
pub enum SubmissionOutcome<'a> {
    Applied(&'a GameAction),
    Rejected,
}

fn settle<T>(
    owed: &RwLock<HashMap<PlayerId, OwedSteps<T>>>,
    seat: PlayerId,
    outcome: SubmissionOutcome<'_>,
) {
    let Ok(mut owed) = owed.write() else {
        return;
    };
    let still_owed = match outcome {
        SubmissionOutcome::Applied(action) => {
            (owed.get_mut(&seat)).is_some_and(|steps| steps.applied(action))
        }
        SubmissionOutcome::Rejected => false,
    };
    if !still_owed {
        owed.remove(&seat);
    }
}

impl AiSession {
    /// Construct a neutral session with no per-player data.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Settles what `seat` owes once the engine answered its submitted action: the step handed
    /// out as an applied action is done, and a rejected action drops what the seat owes.
    pub fn settle_owed_steps(&self, seat: PlayerId, outcome: SubmissionOutcome<'_>) {
        settle(&self.zero_place_stop, seat, outcome);
        settle(&self.prospective_fetch_follow_up, seat, outcome);
    }

    /// Records the casts `player` took back since its last pass. Called at every
    /// decision, because the engine's list clears on a pass and on a land play.
    pub(crate) fn note_reversed_casts(&self, state: &GameState, player: PlayerId) {
        if state.cancelled_casts.is_empty() {
            return;
        }
        if let Ok(mut reversed) = self.reversed_casts.write() {
            reversed.retain(|cast| cast.turn == state.turn_number);
            reversed.extend(
                state
                    .cancelled_casts
                    .iter()
                    .map(|&spell| ReversedCast::now(state, player, spell)),
            );
        }
    }

    /// Whether `action` casts a spell `player` took back this turn, with no land played since.
    pub(crate) fn repeats_reversed_cast(
        &self,
        state: &GameState,
        player: PlayerId,
        action: &GameAction,
    ) -> bool {
        let GameAction::CastSpell { object_id, .. } = action else {
            return false;
        };
        self.reversed_casts
            .read()
            .is_ok_and(|reversed| reversed.contains(&ReversedCast::now(state, player, *object_id)))
    }

    /// Records an unbounded take; any offer to a seat moves its levels up and uses up the plays.
    pub(crate) fn note_declared_loop(&self, state: &GameState, action: &GameAction) {
        let WaitingFor::LoopShortcut {
            proposer,
            certificate,
            period,
            ..
        } = &state.waiting_for
        else {
            return;
        };
        let Ok(mut loops) = self.declared_loops.write() else {
            return;
        };
        let signature = certificate.per_cycle.as_ref();
        let count = match action {
            GameAction::DeclareShortcut {
                count: Fixed(n), ..
            } => *n,
            _ => 0,
        };
        let mut gains = signature.map_or_else(Default::default, |s| s.period.total_over(count));
        gains.tokens_created.retain(|maker, _| maker == proposer);
        gains.mana.retain(|(owner, _), _| owner == proposer);
        gains.life.retain(|gainer, _| gainer == proposer);
        gains.energy.retain(|owner, _| owner == proposer);
        let gains = BTreeMap::from_iter(gains.axis_components());
        let held = levels(state, *proposer);
        let after = |axis: &_| held.get(axis).unwrap_or(&0) + gains.get(axis).unwrap_or(&0);
        for known in loops.iter_mut().filter(|one| one.seat == *proposer) {
            known.plays.extend(known.played(state));
            (known.reaches.iter_mut())
                .for_each(|(axis, (level, _))| *level = (*level).max(after(axis) - 1));
        }
        if count == 0 || signature.is_none_or(|s| s.bounding().is_some()) {
            return;
        }
        loops.retain(|one| one.step == (state.turn_number, state.phase) && !one.is_offered(state));
        loops.push(DeclaredLoop {
            step: (state.turn_number, state.phase),
            seat: *proposer,
            objects: certificate.period_objects.clone(),
            choices: period.choices().to_vec(),
            rising: certificate.rising.clone(),
            count,
            reaches: (gains.iter())
                .filter(|(axis, gain)| **gain > 0 && certificate.rising.contains(axis))
                .map(|(axis, gain)| (*axis, (after(axis), gain / i64::from(count))))
                .collect(),
            plays: plays(state),
        });
    }

    /// Whether `action` only repeats a declared loop that still pays its seat in full.
    pub(crate) fn repeats_declared_loop(&self, state: &GameState, action: &GameAction) -> bool {
        (self.declared_loops.read())
            .is_ok_and(|loops| loops.iter().any(|one| one.is_repeated_by(state, action)))
    }

    /// Build a session from the current game state — populates per-player
    /// `synergy`, `features`, and `plan` maps from each player's deck pool.
    /// Decks not present in `state.deck_pools` get default (empty) entries; every seat that
    /// shares a pool's library shares its entries.
    pub fn from_game(state: &GameState) -> Self {
        let mut features = HashMap::new();
        let mut deck_profile = HashMap::new();
        let mut plan = HashMap::new();
        let mut strategy = HashMap::new();
        let mut synergy = HashMap::new();

        for pool in &state.deck_pools {
            let deck = analysis_deck(&pool.current_main, &pool.current_commander);
            let player_profile = DeckProfile::analyze(&deck);
            let player_features = DeckFeatures::analyze(&deck, pool.effective_bracket_tier());
            let snapshot = derive_snapshot(&player_features);
            let player_strategy = StrategyProfile::for_profile(&player_profile);
            let graph = SynergyGraph::build(&deck);
            for seat in std::iter::once(pool.player).chain(pool_seats(state, pool.player)) {
                deck_profile.insert(seat, player_profile.clone());
                features.insert(seat, player_features.clone());
                plan.insert(seat, snapshot.clone());
                strategy.insert(seat, player_strategy.clone());
                synergy.insert(seat, graph.clone());
            }
        }

        Self {
            deck_profile,
            features,
            plan,
            strategy,
            synergy,
            memory: Arc::default(),
            projection_cache: Arc::default(),
            reachable_lines_cache: Arc::default(),
            prospective_fetch_prompt: Arc::default(),
            prospective_fetch_follow_up: Arc::default(),
            prospective_fetch_proposals: Arc::default(),
            pact_routes: Arc::default(),
            pact_proposals: Arc::default(),
            zero_place_stop: Arc::default(),
            reversed_casts: Arc::default(),
            declared_loops: Arc::default(),
            #[cfg(test)]
            policy_registry_override: None,
            #[cfg(test)]
            projection_deadline_log: Arc::default(),
        }
    }

    /// Build a session for a single player from an explicit deck list.
    /// Used by `AiContext::analyze_with` when only one player's deck is known.
    /// Callers without pool access pass `EffectiveBracketTier::default()` and
    /// are thereby stating that no deck was reconciled.
    pub fn from_single_deck(
        player: PlayerId,
        deck: &[DeckEntry],
        tier: EffectiveBracketTier,
    ) -> Self {
        let mut session = Self::default();
        let player_profile = DeckProfile::analyze(deck);
        let player_features = DeckFeatures::analyze(deck, tier);
        let snapshot = derive_snapshot(&player_features);
        let player_strategy = StrategyProfile::for_profile(&player_profile);
        let graph = SynergyGraph::build(deck);
        session.deck_profile.insert(player, player_profile);
        session.features.insert(player, player_features);
        session.plan.insert(player, snapshot);
        session.strategy.insert(player, player_strategy);
        session.synergy.insert(player, graph);
        session
    }

    /// Convenience constructor returning an `Arc<AiSession>` directly.
    pub fn arc_from_game(state: &GameState) -> Arc<Self> {
        Arc::new(Self::from_game(state))
    }

    /// This session's deck analysis and state-keyed memos, without what it learned or owes in
    /// the game it played.
    pub fn without_game_state(&self) -> Self {
        Self {
            deck_profile: self.deck_profile.clone(),
            features: self.features.clone(),
            plan: self.plan.clone(),
            strategy: self.strategy.clone(),
            synergy: self.synergy.clone(),
            memory: Arc::default(),
            projection_cache: Arc::clone(&self.projection_cache),
            reachable_lines_cache: Arc::clone(&self.reachable_lines_cache),
            prospective_fetch_prompt: Arc::default(),
            prospective_fetch_follow_up: Arc::default(),
            prospective_fetch_proposals: Arc::default(),
            pact_routes: Arc::default(),
            pact_proposals: Arc::default(),
            zero_place_stop: Arc::default(),
            reversed_casts: Arc::default(),
            declared_loops: Arc::default(),
            #[cfg(test)]
            policy_registry_override: self.policy_registry_override.clone(),
            #[cfg(test)]
            projection_deadline_log: Arc::clone(&self.projection_deadline_log),
        }
    }

    /// Populate per-player features on demand. No-op if already populated.
    /// Used by callers that build a session incrementally (e.g., via
    /// `AiContext::analyze_with`, which only seeds the AI's own deck).
    ///
    /// Callers without pool access pass `EffectiveBracketTier::default()` and
    /// are thereby stating that no deck was reconciled.
    ///
    /// **Staleness note**: this no-ops on re-calls for an already-populated
    /// player. The production auto-play path builds one `AiSession` at game
    /// start and threads it through decisions, so callers that mutate
    /// `state.deck_pools` must call `invalidate_player_features(player)`
    /// before repopulating.
    pub fn ensure_player_features(
        &mut self,
        player: PlayerId,
        deck: &[DeckEntry],
        tier: EffectiveBracketTier,
    ) {
        if self.features.contains_key(&player) || deck.is_empty() {
            return;
        }
        let profile = DeckProfile::analyze(deck);
        let features = DeckFeatures::analyze(deck, tier);
        let snapshot = derive_snapshot(&features);
        let strategy = StrategyProfile::for_profile(&profile);
        self.deck_profile.insert(player, profile);
        self.features.insert(player, features);
        self.plan.insert(player, snapshot);
        self.strategy.insert(player, strategy);
        self.synergy.insert(player, SynergyGraph::build(deck));
    }

    /// Drop cached per-player features so a subsequent `ensure_player_features`
    /// call repopulates from fresh deck data.
    pub fn invalidate_player_features(&mut self, player: PlayerId) {
        self.deck_profile.remove(&player);
        self.features.remove(&player);
        self.plan.remove(&player);
        self.strategy.remove(&player);
        self.synergy.remove(&player);
    }

    /// Return a player's cached archetype, if present. Typed accessor that
    /// hides the internal `features` HashMap layout — callers should prefer
    /// this over direct field access.
    pub fn archetype(&self, player: PlayerId) -> Option<crate::deck_profile::DeckArchetype> {
        self.features.get(&player).map(|f| f.archetype)
    }

    /// Retrieve a cached projection, computing it on miss. Turn-scoped
    /// key means stale entries never match. Read-path is lock-free;
    /// write-path briefly acquires a write lock.
    ///
    /// `deadline` bounds only the cache-miss computation; a cache HIT is
    /// returned regardless of expiry. Callers holding an `AiConfig` must pass
    /// `projection::projection_deadline(config.execution_mode)` — evaluated
    /// inline at the call, never hoisted into a `let` that spans multiple
    /// projections.
    ///
    /// Under `cfg(test)` every `deadline` argument is appended to
    /// `projection_deadline_log`.
    pub fn get_or_project(
        &self,
        base: &GameState,
        ai_player: PlayerId,
        target_opponent: PlayerId,
        horizon: ProjectionHorizon,
        deadline: Deadline,
    ) -> Result<Arc<Projection>, BailReason> {
        #[cfg(test)]
        if let Ok(mut log) = self.projection_deadline_log.write() {
            log.push(deadline);
        }

        let key = ProjectionKey {
            state_hash: cached_position_hash(base),
            turn_number: base.turn_number,
            active_player: base.active_player,
            ai_player,
            target_opponent,
            horizon,
        };

        if let Ok(cache) = self.projection_cache.read() {
            if let Some(hit) = cache.get(&key) {
                return Ok(Arc::clone(hit));
            }
        }

        let projection = Arc::new(project_to(
            base,
            ai_player,
            target_opponent,
            horizon,
            deadline,
        )?);

        if let Ok(mut cache) = self.projection_cache.write() {
            cache.insert(key, Arc::clone(&projection));
        }

        Ok(projection)
    }

    /// Read-through memo; poisoned locks degrade to recomputation. On overflow it drops
    /// earlier turns first, then clears if the current turn still fills the bound.
    pub fn get_or_reachable_lines(
        &self,
        state: &GameState,
        ai_player: PlayerId,
        compute: impl FnOnce() -> Vec<(ComboLineId, ComboReachability)>,
    ) -> ReachableLines {
        let key = ReachableLinesKey {
            state_hash: cached_position_hash(state),
            turn_number: state.turn_number,
            active_player: state.active_player,
            ai_player,
        };

        if let Ok(cache) = self.reachable_lines_cache.read() {
            if let Some(hit) = cache.get(&key) {
                return Arc::clone(hit);
            }
        }

        let reachable: ReachableLines = Arc::new(compute());

        if let Ok(mut cache) = self.reachable_lines_cache.write() {
            if cache.len() >= REACHABLE_LINES_CACHE_MAX {
                cache.retain(|existing, _| existing.turn_number == state.turn_number);
                if cache.len() >= REACHABLE_LINES_CACHE_MAX {
                    cache.clear();
                }
            }
            // Both eviction branches are deterministic functions of deterministic
            // insertion order. An LRU buys no correctness; a dropped entry costs
            // at most one recompute.
            cache.insert(key, Arc::clone(&reachable));
        }

        reachable
    }

    /// Cache-only projection lookup — returns `None` on miss without doing
    /// the expensive multi-turn simulation. Policies that want projection
    /// data but can't afford the miss cost (e.g., under a tight wall-clock
    /// budget) should use this and fall back to a cheaper heuristic when
    /// no cached projection exists. On `Ok(None)` the caller knows
    /// definitively "not cached" and does not run the simulator.
    pub fn cached_projection(
        &self,
        base: &GameState,
        ai_player: PlayerId,
        target_opponent: PlayerId,
        horizon: ProjectionHorizon,
    ) -> Option<Arc<Projection>> {
        let key = ProjectionKey {
            state_hash: cached_position_hash(base),
            turn_number: base.turn_number,
            active_player: base.active_player,
            ai_player,
            target_opponent,
            horizon,
        };
        self.projection_cache
            .read()
            .ok()
            .and_then(|cache| cache.get(&key).map(Arc::clone))
    }
}

/// Digest of exactly the inputs `AiSession::from_game` reads: each pool's
/// player id, effective and estimated bracket tiers, and (name, count) of every main-deck and
/// commander entry, plus which pool backs each seat. Sideboard/planar/scheme/signature and all board/hand
/// state are deliberately excluded — equal fingerprint ⇒ byte-identical
/// session analysis, so a session keyed on this value is safe to reuse.
/// Stable across serde round-trips (hashes content, not Arc identity).
pub fn deck_pools_fingerprint(state: &GameState) -> u64 {
    let mut h = DefaultHasher::new();
    for pool in &state.deck_pools {
        pool.player.0.hash(&mut h);
        pool.effective_bracket_tier().hash(&mut h);
        pool.estimated_bracket_tier.hash(&mut h);
        pool.current_main.len().hash(&mut h);
        for entry in pool.current_main.iter() {
            entry.card.name.hash(&mut h);
            entry.count.hash(&mut h);
        }
        pool.current_commander.len().hash(&mut h);
        for entry in pool.current_commander.iter() {
            entry.card.name.hash(&mut h);
            entry.count.hash(&mut h);
        }
    }
    for seat in &state.players {
        pool_holder(state, seat.id)
            .map(|holder| holder.0)
            .hash(&mut h);
    }
    h.finish()
}

/// Per-thread cache of the last-built session, keyed by deck-composition
/// fingerprint. Mirrors the projection cache's self-invalidation: a changed
/// fingerprint rebuilds; an unchanged one reuses. Used by the WASM bridge,
/// which (unlike native `run_ai_actions`) cannot hold the session on the stack.
#[derive(Debug, Default)]
pub struct SessionCache {
    entry: Option<(u64, Arc<AiSession>)>,
}

impl SessionCache {
    pub const fn new_empty() -> Self {
        Self { entry: None }
    }

    pub fn get_or_build(&mut self, state: &GameState) -> Arc<AiSession> {
        let fp = deck_pools_fingerprint(state);
        if let Some((cached_fp, session)) = &self.entry {
            if *cached_fp == fp {
                return Arc::clone(session);
            }
        }
        let session = AiSession::arc_from_game(state);
        self.entry = Some((fp, Arc::clone(&session)));
        session
    }

    pub fn clear(&mut self) {
        self.entry = None;
    }

    /// Keeps the cached deck analysis for another game state installed over the same decks.
    pub fn forget_game_state(&mut self) {
        if let Some((_, session)) = &mut self.entry {
            *session = Arc::new(session.without_game_state());
        }
    }
}

fn analysis_deck(main: &[DeckEntry], commander: &[DeckEntry]) -> Vec<DeckEntry> {
    let mut deck = Vec::with_capacity(main.len() + commander.len());
    deck.extend_from_slice(main);
    deck.extend(commander.iter().cloned().map(|mut entry| {
        entry.count = entry.count.saturating_mul(COMMANDER_ANALYSIS_WEIGHT);
        entry
    }));
    deck
}

/// Typed cross-decision policy memory. Adding new memory-carrying policies
/// requires adding a `PolicyState` variant — intentional friction that keeps
/// memory shapes auditable and `AiSession: Clone + Debug`.
#[derive(Debug, Clone, Default)]
pub struct PolicyMemory {
    pub by_policy: HashMap<PolicyId, PolicyState>,
}

/// Typed per-policy memory — no `Box<dyn Any>` and no runtime downcasting.
#[derive(Debug, Clone)]
pub enum PolicyState {
    None,
    LandfallTiming {
        held_fetch_count: u8,
        last_held_turn: u32,
    },
}

#[cfg(test)]
mod tests {
    use engine::game::bracket_estimate::CommanderBracketTier;
    use engine::game::DeckEntry;
    use engine::types::ability::{
        ContinuousModification, ControllerRef, StaticDefinition, TargetFilter, TypeFilter,
        TypedFilter,
    };
    use engine::types::card::CardFace;
    use engine::types::card_type::{CardType, CoreType};
    use engine::types::game_state::{GameState, PersistedGameState, PlayerDeckPool, WaitingFor};
    use engine::types::identifiers::ObjectId;
    use engine::util::Deadline;

    use crate::projection::BailReason;
    use engine::types::player::PlayerId;
    use engine::types::statics::StaticMode;
    use std::sync::Arc;

    use crate::projection::ProjectionHorizon;

    use super::{deck_pools_fingerprint, AiSession, SessionCache, REACHABLE_LINES_CACHE_MAX};

    fn make_pool_with_tier(
        player: PlayerId,
        tier: CommanderBracketTier,
    ) -> engine::types::game_state::PlayerDeckPool {
        engine::types::game_state::PlayerDeckPool {
            player,
            bracket_tier: Some(tier),
            ..Default::default()
        }
    }

    fn face(name: &str, core_types: Vec<CoreType>, subtypes: Vec<&str>) -> CardFace {
        CardFace {
            name: name.to_string(),
            card_type: CardType {
                core_types,
                subtypes: subtypes.into_iter().map(str::to_string).collect(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn deck_entry(card: CardFace, count: u32) -> DeckEntry {
        DeckEntry { card, count }
    }

    fn elf_lord_commander() -> DeckEntry {
        let mut card = face("Elf Lord Commander", vec![CoreType::Creature], vec!["Elf"]);
        card.static_abilities.push(
            StaticDefinition::new(StaticMode::Continuous)
                .affected(TargetFilter::Typed(
                    TypedFilter::new(TypeFilter::Subtype("Elf".to_string()))
                        .controller(ControllerRef::You),
                ))
                .modifications(vec![ContinuousModification::AddPower { value: 1 }]),
        );
        deck_entry(card, 1)
    }

    #[test]
    fn cedh_tier_pool_records_cedh_bracket() {
        let mut state = GameState::new_two_player(42);
        state.deck_pools.clear();
        state
            .deck_pools
            .push(make_pool_with_tier(PlayerId(0), CommanderBracketTier::Cedh));
        state
            .deck_pools
            .push(make_pool_with_tier(PlayerId(1), CommanderBracketTier::Core));

        let session = AiSession::from_game(&state);

        let p0_features = session
            .features
            .get(&PlayerId(0))
            .expect("player 0 features should be populated");
        assert_eq!(
            p0_features.effective_bracket_tier.tier(),
            CommanderBracketTier::Cedh,
            "PlayerDeckPool with CommanderBracketTier::Cedh must record the Cedh tier"
        );

        let p1_features = session
            .features
            .get(&PlayerId(1))
            .expect("player 1 features should be populated");
        assert_ne!(
            p1_features.effective_bracket_tier.tier(),
            CommanderBracketTier::Cedh,
            "PlayerDeckPool with CommanderBracketTier::Core must not record Cedh"
        );
    }

    #[test]
    fn optimized_tier_pool_records_non_cedh_bracket() {
        let mut state = GameState::new_two_player(42);
        state.deck_pools.clear();
        state.deck_pools.push(make_pool_with_tier(
            PlayerId(0),
            CommanderBracketTier::Optimized,
        ));
        state
            .deck_pools
            .push(make_pool_with_tier(PlayerId(1), CommanderBracketTier::Core));

        let session = AiSession::from_game(&state);

        let p0_features = session
            .features
            .get(&PlayerId(0))
            .expect("player 0 features should be populated");
        assert_eq!(
            p0_features.effective_bracket_tier.tier(),
            CommanderBracketTier::Optimized,
            "CommanderBracketTier::Optimized (highest non-cEDH tier) must be recorded as-is"
        );
        assert_ne!(
            p0_features.effective_bracket_tier.tier(),
            CommanderBracketTier::Cedh
        );
    }

    #[test]
    fn commander_counts_toward_feature_detection_with_buildaround_weight() {
        let mut state = GameState::new_two_player(42);
        state.deck_pools.clear();
        state.deck_pools.push(PlayerDeckPool {
            player: PlayerId(0),
            current_main: std::sync::Arc::new(vec![deck_entry(
                face("Neutral Spell", vec![CoreType::Sorcery], Vec::new()),
                99,
            )]),
            current_commander: std::sync::Arc::new(vec![elf_lord_commander()]),
            bracket_tier: Some(CommanderBracketTier::Core),
            ..Default::default()
        });

        let session = AiSession::from_game(&state);
        let tribal = &session
            .features
            .get(&PlayerId(0))
            .expect("player features should be populated")
            .tribal;
        let elf = tribal
            .tribes
            .iter()
            .find(|tribe| tribe.subtype == "Elf")
            .expect("commander tribe should be detected");

        assert_eq!(tribal.dominant_tribe.as_deref(), Some("Elf"));
        assert!(
            tribal.commitment >= crate::features::tribal::LORD_PRIORITY_FLOOR,
            "weighted commander lord should clear tribal feature floors"
        );
        assert_eq!(elf.member_count, 4);
        assert_eq!(elf.lord_count, 4);
    }

    /// Test C — cache-hit primitive: two identical `get_or_project` calls
    /// return the same cached `Arc` (pointer equality) and populate exactly one
    /// cache entry. The already-at-horizon fixture makes `project_to`
    /// short-circuit to `Confidence::Exact` deterministically. A third call
    /// differing only in `ai_player` is a distinct key, so it neither collides
    /// with the cached entry nor reuses its `Arc` — proving key sensitivity.
    #[test]
    fn get_or_project_caches_and_reuses_arc_on_identical_key() {
        let mut s = GameState::new_two_player(42);
        s.turn_number = 2;
        s.active_player = PlayerId(1);
        // reached_horizon only checks non-emptiness of this HashSet.
        s.creatures_attacked_this_turn.insert(ObjectId(1));
        s.stack.clear();
        s.waiting_for = WaitingFor::Priority {
            player: PlayerId(1),
        };

        let session = AiSession::empty();
        let a = session
            .get_or_project(
                &s,
                PlayerId(0),
                PlayerId(1),
                ProjectionHorizon::OpponentAttackersDeclared,
                Deadline::none(),
            )
            .unwrap();
        let b = session
            .get_or_project(
                &s,
                PlayerId(0),
                PlayerId(1),
                ProjectionHorizon::OpponentAttackersDeclared,
                Deadline::none(),
            )
            .unwrap();
        assert!(
            Arc::ptr_eq(&a, &b),
            "second identical get_or_project must return the cached Arc, not recompute"
        );
        assert_eq!(
            session.projection_cache.read().unwrap().len(),
            1,
            "identical keys must collapse to a single cache entry"
        );

        // Key sensitivity: same short-circuiting state but a different
        // `ai_player` is a distinct ProjectionKey (reached_horizon is
        // ai_player-independent, so this still resolves to Exact deterministically).
        let c = session
            .get_or_project(
                &s,
                PlayerId(1),
                PlayerId(1),
                ProjectionHorizon::OpponentAttackersDeclared,
                Deadline::none(),
            )
            .unwrap();
        assert!(
            !Arc::ptr_eq(&a, &c),
            "a different ai_player is a different key and must not reuse the cached Arc"
        );
        assert_eq!(
            session.projection_cache.read().unwrap().len(),
            2,
            "a distinct key must add a second cache entry"
        );
    }

    #[test]
    fn reachable_lines_cache_is_bounded() {
        use std::cell::Cell;

        let session = AiSession::empty();
        let mut state = GameState::new_two_player(42);
        state.turn_number = 1;
        let compute_count = Cell::new(0usize);

        for index in 0..REACHABLE_LINES_CACHE_MAX {
            state.next_object_id = index as u64 + 1;
            session.get_or_reachable_lines(&state, PlayerId(0), || {
                compute_count.set(compute_count.get() + 1);
                Vec::new()
            });
        }

        state.turn_number = 2;
        state.next_object_id = REACHABLE_LINES_CACHE_MAX as u64 + 1;
        session.get_or_reachable_lines(&state, PlayerId(0), || {
            compute_count.set(compute_count.get() + 1);
            Vec::new()
        });

        assert_eq!(
            session.reachable_lines_cache.read().unwrap().len(),
            1,
            "cross-turn overflow must evict every earlier-turn entry"
        );
        assert_eq!(compute_count.get(), REACHABLE_LINES_CACHE_MAX + 1);
    }

    /// T3 — the deadline reaches `project_to` THROUGH the cache wrapper, and a
    /// bail is not cached.
    ///
    /// Two arms on the same full-loop fixture. Arm 1 is not optional garnish:
    /// without it, arm 2's `len() == 0` cannot distinguish "a bail is not
    /// cached" from "nothing ever caches on this fixture."
    #[test]
    fn get_or_project_forwards_deadline_and_does_not_cache_a_bail() {
        let state = crate::projection::projection_fixtures::opponent_turn_precombat_fixture();
        crate::projection::projection_fixtures::assert_traverses_to(
            &state,
            PlayerId(0),
            PlayerId(1),
            ProjectionHorizon::OpponentAttackersDeclared,
        );

        // Arm 1 — a non-expiring deadline forwards through the wrapper, the
        // projection completes, and the result is cached.
        let session = AiSession::empty();
        let ok = session.get_or_project(
            &state,
            PlayerId(0),
            PlayerId(1),
            ProjectionHorizon::OpponentAttackersDeclared,
            Deadline::none(),
        );
        assert!(
            ok.is_ok(),
            "arm 1: a non-expiring deadline must let the wrapped projection complete; got {:?}",
            ok.err()
        );
        assert_eq!(
            session.projection_cache.read().unwrap().len(),
            1,
            "arm 1: a successful projection must be cached"
        );

        // Arm 2 — a fresh session with a pre-expired deadline: the wrapper must
        // forward it (so the bail is the wall-clock one) and must not cache it.
        let bailing = AiSession::empty();
        let err = bailing.get_or_project(
            &state,
            PlayerId(0),
            PlayerId(1),
            ProjectionHorizon::OpponentAttackersDeclared,
            Deadline::after(0),
        );
        assert!(
            matches!(err, Err(BailReason::TimeCapExceeded { .. })),
            "arm 2: get_or_project must FORWARD its deadline to project_to — ignoring the \
             parameter leaves the projection to complete; got {err:?}"
        );
        assert_eq!(
            bailing.projection_cache.read().unwrap().len(),
            0,
            "arm 2: a bail must not be cached"
        );
    }

    /// T4 — multi-authority hostile fixture: the cache and the deadline both
    /// govern "should this call do work", and on a HIT the cache wins.
    ///
    /// Fails only for one specific wrong implementation — adding an
    /// `if deadline.expired() { return Err(..) }` check ahead of the cache read
    /// in `get_or_project` — which passes every other test in this change.
    /// Deliberately uses the already-at-horizon fixture class, the opposite of
    /// T3's, so the first call is deterministic and free.
    #[test]
    fn get_or_project_serves_cache_hit_under_expired_deadline() {
        let mut s = GameState::new_two_player(42);
        s.turn_number = 2;
        s.active_player = PlayerId(1);
        s.creatures_attacked_this_turn.insert(ObjectId(1));
        s.stack.clear();
        s.waiting_for = WaitingFor::Priority {
            player: PlayerId(1),
        };
        crate::projection::projection_fixtures::assert_already_at_horizon(
            &s,
            PlayerId(0),
            PlayerId(1),
            ProjectionHorizon::OpponentAttackersDeclared,
        );

        let session = AiSession::empty();
        let first = session
            .get_or_project(
                &s,
                PlayerId(0),
                PlayerId(1),
                ProjectionHorizon::OpponentAttackersDeclared,
                Deadline::none(),
            )
            .expect("the already-at-horizon fixture must project");
        assert_eq!(
            session.projection_cache.read().unwrap().len(),
            1,
            "the first call must populate the cache"
        );

        let second = session
            .get_or_project(
                &s,
                PlayerId(0),
                PlayerId(1),
                ProjectionHorizon::OpponentAttackersDeclared,
                Deadline::after(0),
            )
            .expect(
                "a cache HIT must be served regardless of expiry — the deadline gates \
                 computation, never lookup",
            );
        assert!(
            Arc::ptr_eq(&first, &second),
            "the expired-deadline call must return the cached Arc, not recompute"
        );
    }

    #[test]
    fn bracket_tier_propagates_through_load_deck_into_state() {
        use engine::game::bracket_estimate::CommanderBracketTier;
        use engine::game::deck_loading::{load_deck_into_state, DeckPayload, PlayerDeckPayload};

        let mut state = GameState::new_two_player(42);
        let payload = DeckPayload {
            player: PlayerDeckPayload {
                bracket_tier: Some(CommanderBracketTier::Cedh),
                ..Default::default()
            },
            opponent: PlayerDeckPayload {
                bracket_tier: Some(CommanderBracketTier::Optimized),
                ..Default::default()
            },
            ..Default::default()
        };
        load_deck_into_state(&mut state, &payload);

        let p0_pool = state
            .deck_pools
            .iter()
            .find(|p| p.player == PlayerId(0))
            .expect("player 0 pool must exist after load");
        assert_eq!(
            p0_pool.bracket_tier,
            Some(CommanderBracketTier::Cedh),
            "bracket_tier must round-trip through load_deck_into_state for player 0"
        );

        let p1_pool = state
            .deck_pools
            .iter()
            .find(|p| p.player == PlayerId(1))
            .expect("player 1 pool must exist after load");
        assert_eq!(
            p1_pool.bracket_tier,
            Some(CommanderBracketTier::Optimized),
            "bracket_tier must round-trip through load_deck_into_state for player 1"
        );
    }

    /// Cache hit: an unchanged `deck_pools` must reuse the same `Arc<AiSession>`.
    #[test]
    fn session_cache_reuses_when_deck_pools_unchanged() {
        let mut state = GameState::new_two_player(42);
        state.deck_pools.clear();
        state
            .deck_pools
            .push(make_pool_with_tier(PlayerId(0), CommanderBracketTier::Core));

        // Reach-guard: pool presence means `from_game` populates features, so
        // the cached session is non-trivial — otherwise `ptr_eq` could pass
        // vacuously on two identical empty sessions.
        assert!(
            AiSession::from_game(&state)
                .archetype(PlayerId(0))
                .is_some(),
            "pool present ⇒ session must populate player features"
        );

        let mut cache = SessionCache::new_empty();
        let first = cache.get_or_build(&state);
        let second = cache.get_or_build(&state);
        assert!(
            Arc::ptr_eq(&first, &second),
            "unchanged deck_pools must reuse the same Arc<AiSession>"
        );
    }

    /// Deck-composition change: replacing `current_main` must change the
    /// fingerprint and force a rebuild (distinct Arc).
    #[test]
    fn session_cache_rebuilds_when_deck_composition_changes() {
        let mut state = GameState::new_two_player(42);
        state.deck_pools.clear();
        state
            .deck_pools
            .push(make_pool_with_tier(PlayerId(0), CommanderBracketTier::Core));

        let mut cache = SessionCache::new_empty();
        let before_fp = deck_pools_fingerprint(&state);
        let first = cache.get_or_build(&state);

        state.deck_pools[0].current_main = Arc::new(vec![deck_entry(
            face("Fresh Card", vec![CoreType::Creature], vec!["Elf"]),
            3,
        )]);
        let after_fp = deck_pools_fingerprint(&state);
        let second = cache.get_or_build(&state);

        assert_ne!(
            before_fp, after_fp,
            "changing current_main must change the fingerprint"
        );
        assert!(
            !Arc::ptr_eq(&first, &second),
            "changed deck composition must rebuild the session"
        );
    }

    /// Serde stability: the fingerprint hashes deck content, not Arc identity,
    /// so it must survive the production persistence round-trip.
    #[test]
    fn fingerprint_is_stable_across_serde_round_trip() {
        let mut state = GameState::new_two_player(42);
        state.deck_pools.clear();
        state.deck_pools.push(PlayerDeckPool {
            player: PlayerId(0),
            current_main: Arc::new(vec![deck_entry(
                face("Serde Card", vec![CoreType::Creature], vec!["Elf"]),
                2,
            )]),
            current_commander: Arc::new(vec![elf_lord_commander()]),
            bracket_tier: Some(CommanderBracketTier::Core),
            ..Default::default()
        });

        let before = deck_pools_fingerprint(&state);
        let json = serde_json::to_string(&PersistedGameState::capture(state))
            .expect("persisted game state serializes");
        let restored = serde_json::from_str::<PersistedGameState>(&json)
            .expect("persisted game state deserializes")
            .into_game_state()
            .expect("persisted game state satisfies the checked restore contract");
        let after = deck_pools_fingerprint(&restored);

        assert_eq!(
            before, after,
            "fingerprint must survive a serde round-trip (content hash, not Arc identity)"
        );
    }

    /// Bracket-tier axis: two otherwise-identical pools differing only in
    /// `bracket_tier` must produce different fingerprints, because tier is a
    /// `from_game` input.
    #[test]
    fn fingerprint_distinguishes_bracket_tier() {
        let mut core = GameState::new_two_player(42);
        core.deck_pools.clear();
        core.deck_pools
            .push(make_pool_with_tier(PlayerId(0), CommanderBracketTier::Core));

        let mut cedh = GameState::new_two_player(42);
        cedh.deck_pools.clear();
        cedh.deck_pools
            .push(make_pool_with_tier(PlayerId(0), CommanderBracketTier::Cedh));

        assert_ne!(
            deck_pools_fingerprint(&core),
            deck_pools_fingerprint(&cedh),
            "bracket_tier is a session input, so it must be part of the fingerprint"
        );
    }

    /// Estimated-tier axis: two otherwise-identical pools differing only in
    /// `estimated_bracket_tier` must produce different fingerprints because
    /// reconciliation is a `from_game` input.
    #[test]
    fn fingerprint_distinguishes_estimated_bracket_tier() {
        let mut core = GameState::new_two_player(42);
        core.deck_pools.clear();
        core.deck_pools.push(PlayerDeckPool {
            player: PlayerId(0),
            bracket_tier: Some(CommanderBracketTier::Exhibition),
            estimated_bracket_tier: Some(CommanderBracketTier::Core),
            ..Default::default()
        });

        let mut optimized = core.clone();
        optimized.deck_pools[0].estimated_bracket_tier = Some(CommanderBracketTier::Optimized);

        assert_ne!(
            deck_pools_fingerprint(&core),
            deck_pools_fingerprint(&optimized),
            "estimated_bracket_tier is a session input, so it must be part of the fingerprint"
        );
    }

    /// Hostile: empty `deck_pools` must fingerprint without panic, be
    /// deterministic across calls, and still reuse the cached session.
    #[test]
    fn empty_deck_pools_fingerprint_is_safe_and_deterministic() {
        let mut state = GameState::new_two_player(42);
        state.deck_pools.clear();

        let a = deck_pools_fingerprint(&state);
        let b = deck_pools_fingerprint(&state);
        assert_eq!(a, b, "empty deck_pools must fingerprint deterministically");

        let mut cache = SessionCache::new_empty();
        let first = cache.get_or_build(&state);
        let second = cache.get_or_build(&state);
        assert!(
            Arc::ptr_eq(&first, &second),
            "empty deck_pools must still reuse the cached session"
        );
    }

    fn payload_with(
        main: Vec<DeckEntry>,
        opponent: Vec<DeckEntry>,
    ) -> engine::game::deck_loading::DeckPayload {
        engine::game::deck_loading::DeckPayload {
            player: engine::game::deck_loading::PlayerDeckPayload {
                main_deck: main,
                ..Default::default()
            },
            opponent: engine::game::deck_loading::PlayerDeckPayload {
                main_deck: opponent,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn aggro_list() -> Vec<DeckEntry> {
        let mut bear = face("Raging Bear", vec![CoreType::Creature], vec!["Bear"]);
        bear.mana_cost = engine::types::mana::ManaCost::generic(2);
        vec![
            deck_entry(bear, 24),
            deck_entry(face("Mountain", vec![CoreType::Land], vec![]), 16),
        ]
    }

    fn control_list() -> Vec<DeckEntry> {
        let mut counter = face("Counterspell", vec![CoreType::Instant], vec![]);
        counter.mana_cost = engine::types::mana::ManaCost::generic(2);
        vec![
            deck_entry(counter, 24),
            deck_entry(face("Island", vec![CoreType::Land], vec![]), 16),
        ]
    }

    fn dandan_loaded(main: Vec<DeckEntry>, opponent: Vec<DeckEntry>) -> GameState {
        let mut state = GameState::new(engine::types::format::FormatConfig::dandan(), 2, 7);
        engine::game::deck_loading::load_deck_into_state(&mut state, &payload_with(main, opponent));
        assert_eq!(
            state.deck_pools.len(),
            1,
            "reach: one pool for the one pile"
        );
        assert_eq!(state.deck_pools[0].player, PlayerId(0));
        assert!(state.players[1].library.is_empty());
        assert_eq!(state.library_of(PlayerId(1)), state.library_of(PlayerId(0)));
        state
    }

    #[test]
    fn shared_pile_session_analyses_the_pile_for_both_seats() {
        let state = dandan_loaded(aggro_list(), control_list());
        let session = AiSession::from_game(&state);
        let (p0, p1) = (PlayerId(0), PlayerId(1));
        let expected = crate::deck_profile::DeckProfile::analyze(&super::analysis_deck(
            &state.deck_pools[0].current_main,
            &state.deck_pools[0].current_commander,
        ));
        assert_eq!(
            format!("{:?}", session.deck_profile[&p0]),
            format!("{expected:?}")
        );
        assert_eq!(
            format!("{:?}", session.deck_profile[&p1]),
            format!("{:?}", session.deck_profile[&p0])
        );
        assert_eq!(
            format!("{:?}", session.features[&p1]),
            format!("{:?}", session.features[&p0])
        );
        assert_eq!(
            format!("{:?}", session.plan[&p1]),
            format!("{:?}", session.plan[&p0])
        );
        assert_eq!(
            format!("{:?}", session.strategy[&p1]),
            format!("{:?}", session.strategy[&p0])
        );
        assert_eq!(
            format!("{:?}", session.synergy[&p1]),
            format!("{:?}", session.synergy[&p0])
        );
    }

    #[test]
    fn separate_libraries_keep_each_seats_own_analysis() {
        let mut state = GameState::new_two_player(7);
        engine::game::deck_loading::load_deck_into_state(
            &mut state,
            &payload_with(aggro_list(), control_list()),
        );
        let session = AiSession::from_game(&state);
        assert_eq!(state.deck_pools.len(), 2, "reach: two pools");
        assert_ne!(
            format!("{:?}", session.deck_profile[&PlayerId(0)]),
            format!("{:?}", session.deck_profile[&PlayerId(1)]),
        );

        let mut lone = GameState::new_two_player(7);
        lone.deck_pools.clear();
        lone.deck_pools
            .push(make_pool_with_tier(PlayerId(0), CommanderBracketTier::Core));
        assert!(!AiSession::from_game(&lone)
            .features
            .contains_key(&PlayerId(1)));
    }

    #[test]
    fn fingerprint_covers_which_pool_backs_each_seat() {
        let shared = dandan_loaded(aggro_list(), control_list());
        let mut unshared = shared.clone();
        unshared.format_config = engine::types::format::FormatConfig::standard();
        assert_ne!(
            deck_pools_fingerprint(&shared),
            deck_pools_fingerprint(&unshared),
            "the seat-to-pool resolution is a from_game input"
        );
    }
}
