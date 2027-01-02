//! CR 733.2a loop-shortcut proposal gate — decide whether the priority holder should
//! propose the auto-detected loop shortcut, or return to ordinary priority.
//!
//! ## The defect this closes
//!
//! At `WaitingFor::LoopShortcut` the candidate generator (`engine::ai_support::candidates`)
//! emits BOTH `GameAction::DeclareShortcut` (`TacticalClass::Utility`) and
//! `GameAction::DeclineShortcut` (`TacticalClass::Pass`) and explicitly defers the choice
//! "to the policy/search layer" — but no policy scored either action. `should_play_now_with_facts`
//! (`card_hints.rs`, terminal arm `_ => 0.5`) gives both 0.5, and the class-bonus table
//! (`planner/mod.rs`) then subtracts 0.1 (or 0.25) from `Pass` and nothing from `Utility`.
//! Result: the TACTICAL score preferred `Declare` (0.5) over `Decline` (0.4) in every game state.
//! On every path where the tactical score IS the whole score — the heuristic-only branch
//! (VeryEasy/Easy, `SearchConfig::default()`, ≥5p pods at `<= Medium`) and the deadline-expired
//! tactical floor (`search.rs:1956`) — that is the ENTIRE decision, so an AI holding priority on a
//! loop that a DIFFERENT player wins proposed the shortcut and handed that player the game. Under
//! search the final score is `cont + score * tactical_weight` (`search.rs:1990`), and there the
//! beam's continuation value could already prefer `Decline` on its own (measured control at Hard,
//! policy unregistered: Declare = -9999.925) — but nothing GUARANTEED it. The `Reject` makes the
//! refusal total on every path.
//!
//! ## Why a `TacticalPolicy` and not a picker special-case
//!
//! `PlannerServices::tactical_score` is the single scoring authority consulted by BOTH branches
//! of `score_candidates_core` — the search-ON ranked path and the heuristic-only path — plus the
//! beam interior node and the rollout leaf's priors. A `TacticalPolicy` is therefore
//! difficulty-independent BY CONSTRUCTION: it fires for VeryEasy / Easy (which force
//! `search.enabled = false`), for large pods at `<= Medium`, for the `SearchConfig::default()`
//! `enabled: false`, and for a pre-expired deadline — every path a picker special-case would
//! have to be duplicated into.
//!
//! The proposer's answer to its own offer is the best admitted score, taken directly by
//! `search.rs`'s `proposer_loop_answer` ahead of both branches, so neither search's
//! `tactical_weight` nor the heuristic branch's sampling decides it on any difficulty. Where the
//! scorer still folds this policy (beam interior nodes, rollout priors), the REJECT is immune to
//! the weight AND the temperature: `-inf * 0.1 == -inf * 0.35 == -inf`, and `exp(-inf / T) == 0`
//! at every temperature, so no difficulty ever throws the game away.
//!
//! ## Why the `IterationCount` gate is load-bearing for the CLASS
//!
//! `materialize_fixed_shortcut` drives `n` whole cycles and COMMITS each atomically. It reads
//! `predicted_winner` at ONE point only — its cross-lethal arm refuses to crown a verdict that
//! name contradicts — so a count crossing nothing crowns nobody, and a `Fixed(n)` declare is real,
//! committed board progress needing no crown whoever is latched. A reject that ignored the count
//! would therefore be wrong for the class. The AI candidate generator itself proposes
//! `Fixed` at `ai_support::proposer_count`'s count — the published SUGGESTION, or fewer for a
//! period that draws from the proposer's library — which is at or below the published capacity,
//! and `reach::loop_price` lowers a mana loop's to what the proposer's cards take; `Fixed(n)` is
//! additionally reachable through the public `GameAction` surface.
//! `handle_declare_shortcut` checks the declared count against the
//! global cap and against the offer's own `deliverable_capacity`; what it
//! never checks is the declared shape against the schema's *suggested* `iteration_count` (the
//! fail-closed pin firewall validates only `template` pins, and it runs against the RESOLVED
//! template rather than the payload's: the handler shadows it with
//! `template.or_else(|| offer.schema.suggestion(offer.declaration).cloned())` before the
//! `match`, so a payload carrying `None` against an offer that PUBLISHED a declaration reaches
//! the `Some` arm and IS
//! pin-validated by `declaration_conforms`. The firewall is skipped only when the payload carried
//! none AND the offer published none — the arm that still refuses unless the proposer controls
//! the recorded loop period).
//!
//! ## Why the verdict reads `proposer` from the state, never `ctx.ai_player`
//!
//! `WaitingFor::acting_player()` returns `Some(proposer)` for `LoopShortcut`, and the beam/rollout
//! paths bind `PolicyContext::ai_player` to exactly that, so the two coincide wherever both are
//! defined. Reading `proposer` is fail-safe: the candidate is the proposer's action by
//! construction (`metadata.actor == Some(proposer)`), so the veto stays correct even if a caller
//! ever scores this state under a different seat's value lens — whereas gating on
//! `ctx.ai_player == proposer` would silently DROP the veto in that case.

use engine::analysis::decision_template::{DecisionPoint, DecisionTemplate, IterationCount};
use engine::analysis::loop_check::LoopCertificate;
use engine::analysis::resource::{AnnouncedLead, ChargeBound, ResourceAxis};
use engine::game::period_confirm::{ConfirmedPeriod, PeriodPerformance};
use engine::types::actions::GameAction;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::player::PlayerId;

use crate::features::DeckFeatures;

use super::context::PolicyContext;
use super::registry::{DecisionKind, PolicyId, PolicyReason, PolicyVerdict, TacticalPolicy};

pub struct LoopShortcutPolicy;

const DRAW_PROPOSAL_PREFERENCE: f64 = 1.0;

impl TacticalPolicy for LoopShortcutPolicy {
    fn id(&self) -> PolicyId {
        PolicyId::LoopShortcut
    }

    /// `classify_decision` maps `WaitingFor::LoopShortcut` to `ActivateAbility` BEFORE inspecting
    /// the action, so this single kind reaches both the `DeclareShortcut` and the
    /// `DeclineShortcut` candidate.
    fn decision_kinds(&self) -> &'static [DecisionKind] {
        &[DecisionKind::ActivateAbility]
    }

    fn activation(
        &self,
        _features: &DeckFeatures,
        _state: &GameState,
        _player: PlayerId,
    ) -> Option<f32> {
        // A hard-veto backstop for the CR 733.2a shortcut protocol: a pure state-machine policy
        // with no deck signal (mirrors `XCastGatePolicy` / `SelfCostValuePolicy`). `verdict`
        // leaves every non-shortcut candidate after the session's check for a taken loop and one
        // enum-discriminant compare, so the unconditional activation costs little in the search
        // inner loop.
        // activation-constant: unconditional Reject backstop; all gating lives in `verdict`.
        Some(1.0)
    }

    fn verdict(&self, ctx: &PolicyContext<'_>) -> PolicyVerdict {
        let na = || PolicyVerdict::neutral(PolicyReason::new("loop_shortcut_na"));
        // (see `cycles_to_proposer_elimination` below for the CR 704 self-cost predicate)

        // The seat still holds what the loop it took gave it, so more is worth nothing now.
        if (ctx.context.session).repeats_declared_loop(ctx.state, &ctx.candidate.action) {
            return PolicyVerdict::reject(PolicyReason::new("loop_shortcut_repeats_a_taken_loop"));
        }

        // Cheap gate before the offer arms (one enum-discriminant compare): every `ActivateAbility`
        // candidate in the game runs this. It is also this policy's contribution to NaN safety —
        // `DeclineShortcut` exits here, so the policy can never reject BOTH candidates.
        // (`softmax_select_pairs` also self-heals on an all-`-inf` vector via its
        // `!total.is_finite()` argmax fallback — belt and braces.)
        let GameAction::DeclareShortcut { count, template } = &ctx.candidate.action else {
            return na();
        };
        let WaitingFor::LoopShortcut {
            proposer,
            predicted_winner,
            schema,
            certificate,
            declaration,
            counted_take: _,
            period,
        } = &ctx.state.waiting_for
        else {
            return na();
        };

        match (predicted_winner, count) {
            // CR 733.2b: an offer naming no winner is proposed as a draw, which every
            // other player may still shorten.
            (None, IterationCount::WithoutEnd) => PolicyVerdict::preference(
                DRAW_PROPOSAL_PREFERENCE,
                PolicyReason::new("loop_shortcut_declare_draw_without_end"),
            ),

            // A proposal without end names no winner, so an offer naming one is not a draw offer.
            (Some(_), IterationCount::WithoutEnd) => PolicyVerdict::reject(PolicyReason::new(
                "loop_shortcut_without_end_names_a_winner",
            )),

            // CR 733.2a: a ZERO-repetition declaration is representable, and the engine treats
            // it as legal — `a_zero_count_declaration_validates_over_an_empty_range_but_still_
            // checks_cardinality` in `crates/engine/tests/integration/loop_shortcut.rs` pins
            // exactly that — but it commits NO cycles while still spending the CR 733.2b
            // response window. That is the same weak-domination shape the over-bound arm below
            // rejects: the outcome set is {no-op, minus a response window}, so declining weakly
            // dominates it.
            //
            // ⚠ ORDER IS LOAD-BEARING: this arm MUST precede the arms below, which `Fixed(0)`
            // also matches — and the domination argument above does not depend on boundedness
            // at all. A declaration that commits nothing spends the CR 733.2b window whether or
            // not the offer carries a bound, so the two schema shapes must reach the same
            // verdict. `loop_shortcut_unbounded_declare_rejects_zero_count` is the regression
            // for the unbounded half specifically, and it goes RED if this arm is moved below.
            //
            // No engine producer publishes `Fixed(0)`, so the generator's own candidate never
            // reaches this arm. The arm states the scoring arm's OWN precondition rather than
            // leaving it to an invariant maintained a crate away.
            (_, IterationCount::Fixed(0)) => PolicyVerdict::reject(PolicyReason::new(
                "loop_shortcut_bounded_declare_zero_count",
            )),

            // CR 733.2a + CR 104.2a: a take of an offer naming another seat as its winner crowns
            // that seat, so declining weakly dominates it, bounded or not.
            (Some(winner), IterationCount::Fixed(_)) if winner != proposer => {
                PolicyVerdict::reject(PolicyReason::new(
                    "loop_shortcut_declare_crowns_another_seat",
                ))
            }

            // CR 733.2a: over the offered bound. The AI-side mirror of the engine's own
            // declare-time guard — such a declare names a count at which some living player
            // crosses a CR 704.5a / CR 704.5c / CR 104.3c threshold inside the proposal, which
            // is a conditional action, so the engine hands it back fail-closed with ZERO
            // committed cycles while the CR 733.2b response window is spent. Weakly dominated
            // by declining: the outcome set is {no-op minus a response window}.
            (_, IterationCount::Fixed(n)) if *n > schema.deliverable_capacity => {
                PolicyVerdict::reject(
                    PolicyReason::new("loop_shortcut_bounded_declare_over_bound")
                        .with_fact("declared", i64::from(*n))
                        .with_fact(
                            "deliverable_capacity",
                            i64::from(schema.deliverable_capacity),
                        ),
                )
            }

            // CR 733.2a: within the offered bound on a bounded offer ⇒ committed board
            // progress whose eliminations the cascade predicted. Never the proposer — the
            // `Some(fatal)` branch below is what refuses that. Game-deciding ⇒ critical band, via the
            // auto-banding `PolicyVerdict::score` (NEVER `preference`, whose `debug_assert!`
            // band domain panics on this field's default).
            // CR 704.5a / CR 704.5c / CR 104.3c: the offered bound is derived from EVERY living
            // seat, and `PeriodicDelta::elimination_cascade` deliberately lets the PROPOSER's
            // crossing bound it — CR 733.2a's shortcut proposer "need not be the player proposing
            // the shortcut" who benefits, so the producer is right not to gate on proposer
            // benefit. That makes it the
            // DECIDING side's job, and nothing was doing it: the AI's only bounded candidate is `Fixed` at
            // most the published SUGGESTION — a count the offer's suggestion drives, at or below
            // the published capacity, which the producer carries all the way to the binding
            // seat's own crossing. A self-mill period whose binding seat is the proposer
            // therefore scored CRITICAL for running the proposer's own library to exactly 0.
            //
            // This arm asks the question the producer declines to ask, on the proposer's behalf
            // only, and REJECTS rather than dropping to `na()`: neutral would still leave the
            // declare competing on other policies' scores, and the domination argument here is
            // the same shape as the zero-count arm's — a declare that eliminates the declarer is
            // weakly dominated by declining, which rolls back to exactly where a decline lands.
            //
            // IT IS THE WHOLE DISCHARGE ON A BOUNDED OFFER. It charges the proposer's life
            // through the DECLARATION this candidate would propose: a `template: None` declare
            // resolves to the offer's suggestion, exactly as `handle_declare_shortcut` resolves
            // it, so the pins charged here are the pins the drive replays. The offer's own declaration is also the OBSERVATION the charge is
            // measured against: the engine derives it from what the proposer answered in the
            // window the period was certified over. A slot the declaration moves onto the
            // proposer is charged to the proposer even when the observed period drained
            // someone else (CR 119.3). One limit is named rather than hidden: the predicate is
            // proposer-only by construction.
            (_, IterationCount::Fixed(n)) => {
                let declared = template
                    .as_ref()
                    .or(schema.suggestion(declaration.as_ref()));
                match cycles_to_proposer_elimination(
                    ctx.state,
                    certificate,
                    &schema.points,
                    declared,
                    declaration.as_ref(),
                    *proposer,
                    *n,
                ) {
                    Some(fatal) => PolicyVerdict::reject(
                        PolicyReason::new("loop_shortcut_declare_eliminates_proposer")
                            .with_fact("declared", i64::from(*n))
                            .with_fact("eliminates_at", fatal),
                    ),
                    // CR 704.5a / CR 704.5c: an offer with no per-period signature — the lethal
                    // drain stated at a fixed count — gives the elimination walk nothing to charge,
                    // so ask its certificate whether the drain runs against the proposer. A count
                    // that drains the declarer toward a loss is never progress for them, whoever
                    // the drain crowns at its crossing.
                    None if certificate.per_cycle.is_none()
                        && certificate.drives_toward_a_loss(*proposer) =>
                    {
                        PolicyVerdict::reject(
                            PolicyReason::new("loop_shortcut_declare_drains_proposer")
                                .with_fact("declared", i64::from(*n)),
                        )
                    }
                    // CR 106.4 + CR 500.5 + CR 500.8 + CR 601.2g + CR 605.3a: a count whose
                    // period buys nothing but the mana its mana abilities add and the combats it
                    // adds is weakly dominated by declining.
                    None if buys_only_mana_and_combats(certificate, period, *proposer) => {
                        PolicyVerdict::reject(
                            PolicyReason::new("loop_shortcut_declare_buys_only_mana_and_combats")
                                .with_fact("declared", i64::from(*n)),
                        )
                    }
                    // CR 733.2a: a take that states no rules threshold and crowns nobody commits
                    // `n` repetitions of board progress, worth the draw offer's preference.
                    None if predicted_winner.is_none()
                        && engine::analysis::loop_check::offered_fixed_count(
                            schema,
                            *predicted_winner,
                            certificate,
                        )
                        .is_none() =>
                    {
                        PolicyVerdict::preference(
                            DRAW_PROPOSAL_PREFERENCE,
                            PolicyReason::new("loop_shortcut_unstated_take_progress")
                                .with_fact("declared", i64::from(*n)),
                        )
                    }
                    None => PolicyVerdict::score(
                        ctx.penalties().loop_shortcut_winning_declare_bonus,
                        PolicyReason::new("loop_shortcut_bounded_declare_progress")
                            .with_fact("declared", i64::from(*n)),
                    ),
                }
            }
        }
    }
}

/// Whether the offer's published per-period signature, with the extra combat phases it adds set
/// aside, and its mana too when the period is made of mana abilities alone, names no axis the
/// period advances for `proposer`. Such mana the proposer can make while paying a cost
/// (CR 601.2g, CR 605.3a, CR 605.3b), and mana left unspent empties as the step ends (CR 106.4,
/// CR 500.5), so a count buys none of it; a period that uses the stack (CR 603.3), or whose plays
/// were not read, keeps its mana. An added combat phase (CR 500.8) buys only what its combat
/// moves on another axis. An offer with no signature is never read this way.
fn buys_only_mana_and_combats(
    certificate: &LoopCertificate,
    period: &ConfirmedPeriod,
    proposer: PlayerId,
) -> bool {
    let mana_set_aside = match period.performance() {
        Some(PeriodPerformance::ManaAbilitiesOnly) => true,
        Some(PeriodPerformance::UsesTheStack) | None => false,
    };
    certificate.per_cycle.as_ref().is_some_and(|signature| {
        // Which axes one repetition moves, whichever repetitions the signature states.
        signature
            .period
            .delta
            .unbounded_axes_for(proposer)
            .iter()
            .all(|axis| match axis {
                ResourceAxis::Mana(..) => mana_set_aside,
                ResourceAxis::CombatPhases => true,
                ResourceAxis::Life(_)
                | ResourceAxis::DamageDealt(_)
                | ResourceAxis::LibraryDelta(_)
                | ResourceAxis::Counter(..)
                | ResourceAxis::Trigger(_)
                | ResourceAxis::TokensCreated
                | ResourceAxis::CardsDrawn
                | ResourceAxis::Casts
                | ResourceAxis::LandfallTriggers
                | ResourceAxis::ExtraTurns
                | ResourceAxis::DeathTriggers
                | ResourceAxis::EtbTriggers
                | ResourceAxis::LtbTriggers
                | ResourceAxis::SacTriggers
                | ResourceAxis::Poison(_)
                // CR 107.14: energy stays after the step ends, unlike mana, so a count buys it.
                | ResourceAxis::Energy(_) => false,
            })
    })
}

/// The fewest whole cycles of this offer's certified period, at most `declared`, that drive
/// `proposer` to a CR 704 elimination threshold under `declaration`, or `None` if the proposer
/// survives all `declared` of them. `observed` is the declaration the offer published, the
/// allocation the period was measured under.
///
/// This is the inverse of `PeriodicDelta::elimination_cascade` (engine `analysis/resource.rs`),
/// asked of ONE seat instead of walked over every living seat:
///
/// - **life**, CR 704.5a — reaching **0 or less** is the threshold, and CR 704.3 checks it at
///   every priority beat, inside a repetition as well as between two. Repetition `k` is fatal
///   when what the earlier repetitions NETTED plus the deepest DIP inside `k` reaches the life
///   total. A period that pays 1 and gains 1 therefore never kills a proposer above 1 life,
///   and one that pays 4 and gains 3 kills a 5-life proposer in its second repetition, after
///   netting only 1. The crossing is `PeriodicDelta::declared_seat_life_crossing`'s, the engine's
///   own authority over both numbers and the reader the engine's bound asks for every living
///   seat, so this policy's survival question and the engine's bound are one reduction by
///   construction rather than by comment. Measured against the net-only rate this replaced, the
///   check only tightens: each repetition's net and dip are both at least what the period itself
///   nets off the proposer, so every declare that rate refused is still refused.
/// - **poison**, CR 704.5c / CR 704.6b — reaching the configured poison-loss threshold.
///
/// **LIBRARY IS DELIBERATELY EXCLUDED, and that is the non-obvious part of this function.**
/// CR 121.4: "A player who attempts to draw a card from a library with no cards in it loses the
/// game the next time a player would receive priority." The loss attaches to the DRAW ATTEMPT,
/// not to the library reaching zero — a player with an empty library and no draw ahead of them
/// has not lost and may still win. Milling yourself to exactly zero is a legal, sometimes
/// winning line (self-mill payoffs; `loop_check` classifies such a period as `Advantage`, and
/// `elimination_cascade` intentionally permits the exactly-zero terminal value), so vetoing it
/// would refuse a real strategy class. A certified period records per-cycle resource deltas; it
/// cannot express "and then the proposer is forced to draw", so on today's evidence no
/// library-based veto is sound. **Extension point:** if a future certificate can prove a forced
/// post-zero draw, that is what would license adding the axis back — reconcile it against
/// `loop_shortcut_declare_that_mills_the_proposer_to_exactly_zero_still_scores`.
///
/// **The principle is accumulation ≠ realization, and the engine already tests it.** The One Ring
/// under the Kilo/Freed/Relic proliferate engine certifies an infinite burden-GROWTH loop as
/// `WinKind::Advantage` — not a win — naming the unbounded burden counter axis
/// (`analysis/corpus_tests.rs`, `one_ring_burden_growth_certificate`, with the 0-burden dead-loop
/// control beside it and the driver doc at `analysis/corpus.rs`). The burden's lethality realizes
/// only DOWNSTREAM, at the upkeep trigger, which is where CR 704.5a finally applies:
/// `tests/integration/one_ring_burden_upkeep_lethal.rs` pairs
/// `one_ring_burden_upkeep_kills_owner_p0_wins` with the sub-lethal control
/// `one_ring_sublethal_burden_owner_survives_no_gameover`. The engine therefore refuses to treat
/// in-loop accumulation of a doom resource as realized elimination. An emptying library is the
/// same shape with mill in place of burden and the draw attempt in place of the upkeep trigger,
/// so excluding it makes this policy consistent with the engine's own tested doctrine rather than
/// stricter than it.
///
/// **That is also why life STAYS, and the line is principled rather than an ad-hoc keep/drop.**
/// A certified period's life loss is IN-CYCLE realization: the drain happens inside the certified
/// period and is state-based-checkable at its priority beats, so the certificate does prove the
/// death it implies. The One Ring's life loss would only enter a certificate the same way if the
/// upkeep trigger were inside the loop span. Both surviving axes are immediate state-based losses
/// on state alone (CR 704), requiring no intervening action — which is exactly the property an
/// empty library lacks.
///
/// Only movement TOWARD death counts: a life gain or a poison decrease yields no bound on that
/// axis. The engine's life charge is a non-negative magnitude by construction, and the poison
/// rate is tested `> 0` before it is allowed to divide.
///
/// Returns the MINIMUM across axes, so the caller asks one question: `Some` refuses the declare.
/// `None` means "no axis kills the proposer within `declared` cycles" — including the case where
/// this offer carries no certified period at all. That last branch is unreachable for the bounded
/// class (`bounded_offer_tail` mints `per_cycle: Some(periodic)`), and it is written
/// as a plain `?` rather than an `expect` because a policy must never panic on a state shape;
/// the reach-guards in `loop_shortcut_declare_that_kills_the_proposer_on_life_is_refused` and
/// `loop_shortcut_declare_that_mills_the_proposer_to_exactly_zero_still_scores` are what prove
/// the `Some` path is the one actually exercised.
fn cycles_to_proposer_elimination(
    state: &GameState,
    certificate: &LoopCertificate,
    points: &[DecisionPoint],
    declaration: Option<&DecisionTemplate>,
    observed: Option<&DecisionTemplate>,
    proposer: PlayerId,
    declared: u32,
) -> Option<i64> {
    // A counted offer's suggestion stops short of its proposer's own departing repetition, and
    // no count this seat declares exceeds the suggestion, so this estimate of one repetition
    // times the count can only make it decline, never declare a fatal count.
    let period = &certificate.per_cycle.as_ref()?.period;

    // CR 704.3 + CR 704.5a: the first repetition inside which the proposer can reach 0 or less
    // life, off the engine's own authority. A scheduled pin may name the proposer at some
    // repetitions and another seat at the rest, so `declared_seat_life_crossing` carries the life
    // netted so far across each switch point and divides only inside a stretch whose charge does
    // not change (a round robin of two or more is still stepped one repetition at a time). The
    // horizon is `declared`: the question is whether the proposer dies inside the count they
    // would declare.
    //
    // `ChargeBound::Ceiling`: this policy's refusal is a VETO, so its error must land on
    // refusing a declare the proposer could have survived rather than scoring one that kills
    // them, and the ceiling is the direction that over-charges. The engine's declare seam asks
    // the same producer the attributable question instead, because a refusal THERE denies
    // CR 733.2a's licence outright; the two directions are the two questions and not a
    // disagreement.
    //
    // No announced lead: stating one would move which declarations this veto refuses.
    let life_fatal = period
        .declared_seat_life_crossing(
            proposer,
            declaration,
            observed,
            points,
            state,
            ChargeBound::Ceiling,
            AnnouncedLead::None,
            declared,
        )
        .map(i64::from);

    // CR 704.5c / CR 704.6b: the first repetition inside the declared count after which the
    // proposer's poison pool reaches its threshold, off the engine's own per-repetition authority.
    let poison_fatal = period
        .first_poison_crossing(state, proposer, declared)
        .map(i64::from);

    // No library term — see the CR 121.4 exclusion in this function's doc comment.
    life_fatal.into_iter().chain(poison_fatal).min()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{create_config, AiConfig, AiDifficulty, Platform};
    use crate::policies::context::SearchDepth;
    use crate::policies::registry::{NUDGE_MAX, PREFERENCE_MAX, STRONG_MAX};
    use crate::search::{choose_action, score_candidates_for_parallel_worker};
    use crate::session::AiSession;
    use engine::ai_support::{ActionMetadata, AiDecisionContext, CandidateAction, TacticalClass};
    use engine::analysis::decision_template::{
        AnnouncementSubject, ChoicePoint, DecisionGroupKey, DecisionPointKind, DecisionSlot,
        PinnedDecision, Ranking, ReplayMode, ShortcutDecisionSchema, TargetPin, TargetSchedule,
    };
    use engine::analysis::loop_check::{LoopCertificate, WinKind};
    use engine::analysis::resource::{
        BoardDelta, PeriodSignature, PeriodicDelta, ResourceVector, SignatureScope,
    };
    use engine::game::zones::create_object;
    use engine::types::ability::TargetRef;
    use engine::types::game_state::YieldTarget;
    use engine::types::identifiers::{CardId, ObjectId};
    use engine::types::zones::Zone;
    use rand::rngs::SmallRng;
    use rand::SeedableRng;

    const P0: PlayerId = PlayerId(0);
    const P1: PlayerId = PlayerId(1);

    /// A synthetic optional-lethal certificate with NO certified period.
    ///
    /// The policy reads exactly one field of this: `per_cycle`, via
    /// `cycles_to_proposer_elimination`. `None` here means "no self-elimination bound is
    /// derivable", so every row built on this helper exercises the pre-existing arms only —
    /// which is why the self-cost rows below use [`bounded_offer_with_period`] instead.
    fn cert() -> LoopCertificate {
        LoopCertificate {
            unbounded: vec![],
            rising: vec![],
            win_kind: Some(WinKind::LethalDamage),
            win_kind_at: None,
            mandatory: false,
            residual_board_delta: BoardDelta::default(),
            per_cycle: None,
            period_objects: Default::default(),
        }
    }

    fn offer_state(predicted_winner: Option<PlayerId>) -> GameState {
        offer_state_with(predicted_winner, ShortcutDecisionSchema::default())
    }

    /// The unbounded offers whose `Fixed` suggestion states no take of its own: an ADVANTAGE
    /// offer naming no winner, and the lethal offer naming either seat. The lethal offer naming
    /// NO winner is a drain stated at a fixed count, which `offered_fixed_count` reads as a take —
    /// see `a_lethal_drain_offered_at_a_fixed_count_scores_its_offered_count`.
    fn unbounded_offer_states() -> [(Option<PlayerId>, GameState); 3] {
        let advantage = LoopCertificate {
            win_kind: Some(WinKind::Advantage),
            ..cert()
        };
        [
            (
                None,
                offer_state_from(P0, None, advantage, ShortcutDecisionSchema::default()),
            ),
            (Some(P0), offer_state(Some(P0))),
            (Some(P1), offer_state(Some(P1))),
        ]
    }

    fn offer_state_with(
        predicted_winner: Option<PlayerId>,
        schema: ShortcutDecisionSchema,
    ) -> GameState {
        offer_state_from(P0, predicted_winner, cert(), schema)
    }

    fn offer_state_from(
        proposer: PlayerId,
        predicted_winner: Option<PlayerId>,
        certificate: LoopCertificate,
        schema: ShortcutDecisionSchema,
    ) -> GameState {
        let mut state = GameState::new_two_player(0);
        state.waiting_for = WaitingFor::LoopShortcut {
            proposer,
            predicted_winner,
            certificate,
            schema,
            declaration: None,
            counted_take: Default::default(),
            period: Default::default(),
        };
        state
    }

    fn declare(count: IterationCount) -> CandidateAction {
        CandidateAction {
            action: GameAction::DeclareShortcut {
                count,
                template: None,
            },
            metadata: ActionMetadata::for_actor(Some(P0), TacticalClass::Utility),
        }
    }

    fn decline() -> CandidateAction {
        CandidateAction {
            action: GameAction::DeclineShortcut,
            metadata: ActionMetadata::for_actor(Some(P0), TacticalClass::Pass),
        }
    }

    fn verdict_for(state: &GameState, candidate: &CandidateAction) -> PolicyVerdict {
        verdict_in(&AiSession::empty().into(), state, candidate)
    }

    fn verdict_in(
        session: &std::sync::Arc<AiSession>,
        state: &GameState,
        candidate: &CandidateAction,
    ) -> PolicyVerdict {
        let config = create_config(AiDifficulty::Medium, Platform::Native);
        let decision = AiDecisionContext {
            waiting_for: state.waiting_for.clone(),
            candidates: vec![declare(IterationCount::Fixed(1)), decline()],
        };
        let mut context = crate::context::AiContext::empty(&config.weights);
        context.session = session.clone();
        LoopShortcutPolicy.verdict(&PolicyContext {
            state,
            decision: &decision,
            candidate,
            ai_player: P0,
            config: &config,
            context: &context,
            cast_facts: None,
            search_depth: SearchDepth::Root,
        })
    }

    fn delta_of(v: &PolicyVerdict) -> f64 {
        match v {
            PolicyVerdict::Score { delta, .. } => *delta,
            PolicyVerdict::Reject { reason } => {
                panic!("expected Score, got Reject {}", reason.kind)
            }
        }
    }

    fn kind_of(v: &PolicyVerdict) -> &'static str {
        match v {
            PolicyVerdict::Score { reason, .. } | PolicyVerdict::Reject { reason } => reason.kind,
        }
    }

    /// Reach-guard: the engine issues the proposer both answers, so the choice between them is
    /// the policy's and not a one-element domain's.
    fn assert_both_candidates_are_issued(state: &GameState) {
        let issued = issued(state);
        assert_eq!(issued.len(), 2, "{issued:?}");
        assert!(
            issued
                .iter()
                .any(|a| matches!(a, GameAction::DeclareShortcut { .. })),
            "{issued:?}"
        );
        assert!(issued.contains(&GameAction::DeclineShortcut), "{issued:?}");
    }

    /// Every AI difficulty, each named by `every_difficulty_is_listed`'s wildcard-free match.
    const EVERY_DIFFICULTY: [AiDifficulty; 6] = [
        AiDifficulty::VeryEasy,
        AiDifficulty::Easy,
        AiDifficulty::Medium,
        AiDifficulty::Hard,
        AiDifficulty::VeryHard,
        AiDifficulty::CEDH,
    ];

    #[test]
    fn every_difficulty_is_listed() {
        for (at, difficulty) in EVERY_DIFFICULTY.into_iter().enumerate() {
            let rank = match difficulty {
                AiDifficulty::VeryEasy => 0,
                AiDifficulty::Easy => 1,
                AiDifficulty::Medium => 2,
                AiDifficulty::Hard => 3,
                AiDifficulty::VeryHard => 4,
                AiDifficulty::CEDH => 5,
            };
            assert_eq!(at, rank, "{difficulty:?}");
        }
    }

    /// The answers the engine issues the proposer at `state`.
    fn issued(state: &GameState) -> Vec<GameAction> {
        engine::ai_support::candidate_actions(state)
            .into_iter()
            .map(|candidate| candidate.action)
            .collect()
    }

    /// The proposer's answer at `state` on every difficulty and seeds 0, 1 and 2.
    fn every_answer(state: &GameState) -> Vec<(AiDifficulty, u64, Option<GameAction>)> {
        EVERY_DIFFICULTY
            .into_iter()
            .flat_map(|difficulty| {
                let config = create_config(difficulty, Platform::Native);
                (0..3u64).map(move |seed| {
                    let action =
                        choose_action(state, P0, &config, &mut SmallRng::seed_from_u64(seed));
                    (difficulty, seed, action)
                })
            })
            .collect()
    }

    /// The policy has NO `DeckFeatures` axis (it is a pure state-machine veto), so
    /// `/add-ai-feature-policy`'s `activation_opts_out_below_floor` convention does not apply.
    /// Non-vacuous: returning `None` silently disables the whole policy, and this fails on `None`.
    #[test]
    fn activation_is_an_unconditional_backstop() {
        assert_eq!(
            LoopShortcutPolicy.activation(&DeckFeatures::default(), &offer_state(Some(P1)), P0),
            Some(1.0)
        );
    }

    /// Rows 0/1 — the NaN-safety lock: `DeclineShortcut` is NEVER rejected, so the softmax always
    /// sees at least one finite weight.
    #[test]
    fn decline_shortcut_is_never_rejected() {
        let state = offer_state(Some(P1));
        let v = verdict_for(&state, &decline());
        assert_eq!(delta_of(&v), 0.0);
        assert_eq!(kind_of(&v), "loop_shortcut_na");
    }

    /// Row 0 — a `DeclareShortcut` candidate scored at a NON-`LoopShortcut` state is neutral.
    #[test]
    fn declare_outside_loop_shortcut_returns_zero() {
        let mut state = GameState::new_two_player(0);
        state.waiting_for = WaitingFor::Priority { player: P0 };
        let v = verdict_for(&state, &declare(IterationCount::Fixed(1)));
        assert_eq!(delta_of(&v), 0.0);
        assert_eq!(kind_of(&v), "loop_shortcut_na");
    }

    fn without_end_offer(predicted_winner: Option<PlayerId>) -> GameState {
        offer_state_with(
            predicted_winner,
            ShortcutDecisionSchema {
                iteration_count: IterationCount::WithoutEnd,
                ..Default::default()
            },
        )
    }

    /// CR 733.2a: an offer naming no winner is worth proposing as a draw; declining it is neutral.
    #[test]
    fn a_without_end_offer_naming_no_winner_prefers_the_draw() {
        let state = without_end_offer(None);
        let v = verdict_for(&state, &declare(IterationCount::WithoutEnd));
        let delta = delta_of(&v);
        assert!(delta > NUDGE_MAX && delta <= PREFERENCE_MAX, "{v:?}");
        assert_eq!(kind_of(&v), "loop_shortcut_declare_draw_without_end");
        assert_eq!(delta_of(&verdict_for(&state, &decline())), 0.0);
    }

    /// A without-end declaration on an offer naming a winner is not proposed as a draw.
    #[test]
    fn a_without_end_declare_against_a_named_winner_is_rejected() {
        let state = without_end_offer(Some(P1));
        let v = verdict_for(&state, &declare(IterationCount::WithoutEnd));
        assert!(matches!(v, PolicyVerdict::Reject { .. }), "{v:?}");
        assert_eq!(kind_of(&v), "loop_shortcut_without_end_names_a_winner");
    }

    /// CR 733.2a + CR 104.2a: a `Fixed` declare on an offer that states no take of its own is
    /// scored by whom its take crowns: the proposer's crown is progress, another seat's is
    /// refused, and a take crowning nobody keeps the draw offer's preference.
    /// The offer states are built by hand: no printed board found reaches an offer naming a seat other than its proposer as winner.
    #[test]
    fn a_fixed_declare_on_an_unstated_offer_is_scored_by_whom_it_crowns() {
        for (predicted_winner, state) in unbounded_offer_states() {
            assert_eq!(
                engine::analysis::loop_check::offered_fixed_count(
                    schema_of(&state),
                    predicted_winner,
                    certificate_of(&state)
                ),
                None,
                "REACH-GUARD: the offer states no take of its own (winner {predicted_winner:?})"
            );
            let v = verdict_for(&state, &declare(IterationCount::Fixed(3)));
            let expected = match predicted_winner {
                None => "loop_shortcut_unstated_take_progress",
                Some(P0) => "loop_shortcut_bounded_declare_progress",
                Some(_) => "loop_shortcut_declare_crowns_another_seat",
            };
            assert_eq!(kind_of(&v), expected, "winner {predicted_winner:?}: {v:?}");
            assert_eq!(
                matches!(v, PolicyVerdict::Reject { .. }),
                predicted_winner == Some(P1),
                "winner {predicted_winner:?}: {v:?}"
            );
        }
    }

    /// CR 733.2a + CR 704.5a: a lethal drain whose crossing lies past what one take can drive is
    /// offered at the repetitions that fit, naming no winner and measuring no rules threshold.
    /// That offered count is the take it states, so a declaration of it is scored as committed
    /// progress for the seat the drain feeds — not left neutral for want of a threshold — while a
    /// count past it is refused, and a proposer the drain runs AGAINST is refused at any count.
    ///
    /// REVERT-PROBE: guard the neutral arm on `!schema.is_bounded()` again ⇒ the progress row
    /// reads `loop_shortcut_na` ⇒ FAILS. Drop the `drives_toward_a_loss` arm ⇒ the drained
    /// proposer's row scores progress ⇒ FAILS.
    #[test]
    fn a_lethal_drain_offered_at_a_fixed_count_scores_its_offered_count() {
        const OFFERED: u32 = 1_000;
        let fallback = |proposer: PlayerId| {
            offer_state_from(
                proposer,
                None,
                // The drain feeds P0 and runs against P1.
                LoopCertificate {
                    unbounded: vec![ResourceAxis::Life(P0), ResourceAxis::Life(P1)],
                    rising: vec![ResourceAxis::Life(P0)],
                    ..cert()
                },
                ShortcutDecisionSchema {
                    iteration_count: IterationCount::Fixed(OFFERED),
                    deliverable_capacity: OFFERED,
                    ..ShortcutDecisionSchema::default()
                },
            )
        };
        let fed = fallback(P0);
        assert!(
            !schema_of(&fed).is_bounded(),
            "REACH-GUARD: the fallback measured no rules threshold"
        );
        let progress = verdict_for(&fed, &declare(IterationCount::Fixed(OFFERED)));
        assert_eq!(kind_of(&progress), "loop_shortcut_bounded_declare_progress");
        assert!(delta_of(&progress) > 0.0, "{progress:?}");
        assert_eq!(
            kind_of(&verdict_for(
                &fed,
                &declare(IterationCount::Fixed(OFFERED + 1))
            )),
            "loop_shortcut_bounded_declare_over_bound"
        );

        let drained = verdict_for(&fallback(P1), &declare(IterationCount::Fixed(OFFERED)));
        assert!(
            matches!(drained, PolicyVerdict::Reject { .. }),
            "{drained:?}"
        );
        assert_eq!(kind_of(&drained), "loop_shortcut_declare_drains_proposer");

        // CR 704.5a: an unbounded signature states every repetition's movement, so the walk
        // charges the proposer the drain it carries.
        let unbounded_drain = with_per_cycle(&fallback(P1), |per_cycle| {
            *per_cycle = Some(PeriodSignature {
                period: periodic(&[], &[(P0, 1), (P1, -1)]),
                scope: SignatureScope::Unbounded,
            });
        });
        assert_eq!(
            kind_of(&verdict_for(
                &unbounded_drain,
                &declare(IterationCount::Fixed(OFFERED))
            )),
            "loop_shortcut_declare_eliminates_proposer"
        );
        assert_ne!(
            kind_of(&verdict_for(
                &rescoped(&fallback(P1), SignatureScope::EveryRepetition),
                &declare(IterationCount::Fixed(OFFERED)),
            )),
            "loop_shortcut_declare_drains_proposer"
        );
    }

    /// A BOUNDED offer. `points` stays empty because the engine's `Fixed` candidate generator is
    /// gated on that too.
    fn bounded_offer_state(bound: u32) -> GameState {
        let mut state = GameState::new_two_player(0);
        state.waiting_for = WaitingFor::LoopShortcut {
            proposer: P0,
            predicted_winner: None,
            certificate: cert(),
            schema: ShortcutDecisionSchema {
                // BOTH halves: a fixture setting only the capacity measures nothing, so
                // `is_bounded()` would be FALSE and every bounded row below would silently take
                // the unbounded branch instead of its own subject.
                repetition_bound: engine::analysis::decision_template::RepetitionBound::Measured,
                deliverable_capacity: bound,
                ..Default::default()
            },
            declaration: None,
            counted_take: Default::default(),
            period: Default::default(),
        };
        state
    }

    /// A BOUNDED offer carrying a real certified period — the shape
    /// `bounded_offer_tail` actually mints (`per_cycle: Some(periodic)`), as opposed
    /// to [`cert`]'s `None`.
    fn bounded_offer_with_period(bound: u32, period: PeriodicDelta) -> GameState {
        bounded_offer_declaring(
            GameState::new_two_player(0),
            bound,
            period,
            Vec::new(),
            None,
        )
    }

    /// The same bounded offer on a caller-built board, publishing `points` and the engine's
    /// own `declaration` for them. The single offer literal the self-cost rows share, so the
    /// CR 733.2a offer-writer census counts one fixture site however many shapes they stage.
    fn bounded_offer_declaring(
        mut state: GameState,
        bound: u32,
        period: PeriodicDelta,
        points: Vec<DecisionPoint>,
        declaration: Option<DecisionTemplate>,
    ) -> GameState {
        state.waiting_for = WaitingFor::LoopShortcut {
            proposer: P0,
            predicted_winner: None,
            certificate: LoopCertificate {
                per_cycle: Some(PeriodSignature {
                    period,
                    scope: SignatureScope::EveryRepetition,
                }),
                ..cert()
            },
            schema: ShortcutDecisionSchema {
                repetition_bound: engine::analysis::decision_template::RepetitionBound::Measured,
                deliverable_capacity: bound,
                points,
                ..Default::default()
            },
            declaration,
            counted_take: Default::default(),
            period: Default::default(),
        };
        state
    }

    /// One repetition's whole-game delta, given only the axes a test cares about.
    fn periodic(library_delta: &[(PlayerId, i64)], life: &[(PlayerId, i64)]) -> PeriodicDelta {
        PeriodicDelta {
            delta: ResourceVector {
                library_delta: library_delta.iter().copied().collect(),
                life: life.iter().copied().collect(),
                ..Default::default()
            },
            victim_slot: vec![],
            declarable_victims: vec![],
            forced_aims: Vec::new(),
            seat_life_charge: vec![],
            cleanup: None,
            instructed_mills: None,
            growth: Default::default(),
            seat_life_charge_growth: Vec::new(),
            seat_takes: Vec::new(),
            zero_lifetimes: Vec::new(),
            ..Default::default()
        }
    }

    /// One repetition's whole-game delta on the POISON axis (CR 704.5c). Kept separate from
    /// [`periodic`] so the common life/library rows stay two-argument, and so a poison row needs
    /// no post-construction mutation of `waiting_for` — reaching into the offer to patch the
    /// certificate would add an in-test hit to the CR 733.2a offer-writer census for no gain.
    fn periodic_poison(poison: &[(PlayerId, i64)]) -> PeriodicDelta {
        PeriodicDelta {
            delta: ResourceVector {
                poison: poison.iter().copied().collect(),
                ..Default::default()
            },
            victim_slot: vec![],
            declarable_victims: vec![],
            forced_aims: Vec::new(),
            seat_life_charge: vec![],
            cleanup: None,
            instructed_mills: None,
            growth: Default::default(),
            seat_life_charge_growth: Vec::new(),
            seat_takes: Vec::new(),
            zero_lifetimes: Vec::new(),
            ..Default::default()
        }
    }

    fn stock_library(state: &mut GameState, player: PlayerId, cards: u64) {
        state.players[player.0 as usize].library = (0..cards).map(ObjectId).collect();
    }

    fn certificate_of(state: &GameState) -> &LoopCertificate {
        match &state.waiting_for {
            WaitingFor::LoopShortcut { certificate, .. } => certificate,
            other => panic!("expected a LoopShortcut offer, got {other:?}"),
        }
    }

    fn schema_of(state: &GameState) -> &ShortcutDecisionSchema {
        match &state.waiting_for {
            WaitingFor::LoopShortcut { schema, .. } => schema,
            other => panic!("expected a LoopShortcut offer, got {other:?}"),
        }
    }

    /// CR 121.4 — running your OWN library to exactly zero is NOT a loss, and a bounded loop that
    /// does it must still score. "A player who attempts to draw a card from a library with no
    /// cards in it loses the game the next time a player would receive priority" — the loss
    /// attaches to the DRAW ATTEMPT, not to the library reaching zero. A self-mill line that ends
    /// at exactly zero with no draw in the cycle is legal, is a real strategy class (self-mill
    /// payoffs, `loop_check` classifies it as `Advantage`), and can be the winning line.
    ///
    /// WRITTEN BEFORE THE FIX AND OBSERVED FAILING, which is this row's revert-probe: against the
    /// library-axis veto it read `loop_shortcut_declare_eliminates_proposer` and the `assert_eq!`
    /// below reported that kind. Re-adding a library term to `cycles_to_proposer_elimination`
    /// flips it back, so the row cannot silently lose its grip on the regression.
    ///
    /// The certificate cannot represent a forced post-zero draw, so no library-based veto is
    /// sound on today's evidence; if a future certificate proves a forced draw, that is the
    /// extension point and this row is what it must be reconciled against.
    ///
    /// Same shape as the tested One Ring case (`one_ring_burden_upkeep_lethal.rs`): burden
    /// accumulating in-loop is not the loss — the upkeep trigger that realizes it is. Here the
    /// draw attempt plays the upkeep's role, per CR 121.4. Accumulation ≠ realization.
    #[test]
    fn loop_shortcut_declare_that_mills_the_proposer_to_exactly_zero_still_scores() {
        // 30 cards, 3 of the proposer's own milled per cycle ⇒ EXACTLY zero at the 10th cycle.
        let mut state = bounded_offer_with_period(10, periodic(&[(P0, -3), (P1, -1)], &[]));
        stock_library(&mut state, P0, 30);

        assert!(
            schema_of(&state).is_bounded(),
            "REACH-GUARD: the arm under test is bounded-only; measured bound = {:?}",
            schema_of(&state).repetition_bound
        );
        assert!(
            certificate_of(&state).per_cycle.is_some(),
            "REACH-GUARD: a certificate with no period makes every assertion below vacuous"
        );
        assert_eq!(state.players[P0.0 as usize].library.len(), 30);
        assert_eq!(
            state.players[P0.0 as usize].life, 20,
            "REACH-GUARD: the proposer must be alive on the axes that DO kill (CR 704.5a life, \
             CR 704.5c poison), or this row would pass for the wrong reason"
        );

        let v = verdict_for(&state, &declare(IterationCount::Fixed(10)));
        assert_eq!(
            kind_of(&v),
            "loop_shortcut_bounded_declare_progress",
            "10 cycles put the proposer's library at exactly 0 with no draw — legal under \
             CR 121.4, so the scoring arm owns it; got {v:?}"
        );
        assert!(delta_of(&v) > STRONG_MAX);
    }

    /// The CONTRAST that proves the guard reads the PROPOSER's seat and not merely "some seat is
    /// being drained": identical schema, identical bound, identical declared count — the only
    /// change is which player the life loss names. Re-based from the library axis onto life when
    /// CR 121.4 removed library as an elimination axis; a library-drain contrast would now pass
    /// for BOTH seats and discriminate nothing.
    #[test]
    fn loop_shortcut_declare_that_kills_only_an_opponent_still_scores() {
        let state = bounded_offer_with_period(10, periodic(&[], &[(P1, -2)]));
        assert_eq!(
            state.players[P1.0 as usize].life, 20,
            "REACH-GUARD: 10 cycles at -2 must actually reach 0 on the OPPONENT, or the contrast \
             is vacuous"
        );

        let v = verdict_for(&state, &declare(IterationCount::Fixed(10)));
        assert_eq!(
            kind_of(&v),
            "loop_shortcut_bounded_declare_progress",
            "draining an OPPONENT to zero life is the loop working as intended; got {v:?}"
        );
        assert!(delta_of(&v) > STRONG_MAX);
    }

    /// CR 704.5a — the AI must not declare a bounded loop that runs its OWN life to 0 or less.
    /// The reduction deliberately lets the proposer be the binding seat, and the engine's only
    /// bounded candidate is `Fixed` at the published suggestion, so before this guard the
    /// heuristic path declared a self-killing loop at the CRITICAL band.
    ///
    /// THIS IS THE THRESHOLD DISCRIMINATOR, moved here from the library axis when CR 121.4 struck
    /// library from `cycles_to_proposer_elimination`. Life is a true elimination axis: 0 or less
    /// life is an immediate state-based loss on state alone, with no intervening action required
    /// — unlike an empty library, which kills only at the next DRAW ATTEMPT.
    ///
    /// THE `Fixed(9)` ROW IS WHAT MAKES THIS A THRESHOLD TEST rather than a test that a
    /// proposer-negative axis exists at all. A "fix" that rejected any period charging the
    /// proposer's life would satisfy the `Fixed(10)` assertion and still be wrong — it would
    /// refuse profitable loops the proposer survives. One cycle short leaves 2 life, and that
    /// must still score.
    ///
    /// REVERT-PROBE: delete the `Some(fatal)` reject branch ⇒ `Fixed(10)` falls
    /// through to the scoring branch and reads `loop_shortcut_bounded_declare_progress`, so the
    /// first assertion FAILS while the `Fixed(9)` row stays green — the two rows fail
    /// independently, which is what makes the pair discriminating rather than redundant.
    #[test]
    fn loop_shortcut_declare_that_kills_the_proposer_on_life_is_refused() {
        let state = bounded_offer_with_period(10, periodic(&[], &[(P0, -2), (P1, -1)]));
        assert_eq!(state.players[P0.0 as usize].life, 20);
        assert!(
            schema_of(&state).is_bounded(),
            "REACH-GUARD: the arm under test is bounded-only; measured bound = {:?}",
            schema_of(&state).repetition_bound
        );
        assert!(
            certificate_of(&state).per_cycle.is_some(),
            "REACH-GUARD: a certificate with no period makes every assertion below vacuous"
        );

        assert_eq!(
            kind_of(&verdict_for(&state, &declare(IterationCount::Fixed(10)))),
            "loop_shortcut_declare_eliminates_proposer"
        );
        assert_eq!(
            kind_of(&verdict_for(&state, &declare(IterationCount::Fixed(9)))),
            "loop_shortcut_bounded_declare_progress",
            "9 cycles leave the proposer at 2 life — alive, so the scoring arm still owns it"
        );
    }

    /// CR 704.5a: **the multi-authority pair — the same declared count, on two boards that
    /// differ only in WHICH seat the period drains.**
    ///
    /// The engine publishes a legal bound either way; the AI must refuse only the board where
    /// the seat the bound's arithmetic names is the PROPOSER. That refusal is now load-bearing
    /// rather than redundant: the published bound reaches the binding seat's own crossing, so
    /// the published suggestion can EQUAL `cycles_to_proposer_elimination`, and the AI's only
    /// bounded candidate is `Fixed` at that suggestion. Both boards assert that equality (or its
    /// absence)
    /// off the predicate itself, so the row states the re-attribution instead of assuming it.
    ///
    /// REVERT-PROBE: delete the `Some(fatal)` reject branch ⇒ the proposer-as-faller board falls
    /// through to `loop_shortcut_bounded_declare_progress` and SCORES ⇒ the first assertion
    /// FAILS while the opponent sibling stays green.
    #[test]
    fn loop_shortcut_declare_at_the_bound_is_refused_only_when_the_proposer_is_the_faller() {
        // 20 life at 2 per cycle: the strict headroom is 9 and the crossing is 10, which is
        // the count the producer now publishes for a board with one binding seat.
        const BOUND: u32 = 10;

        let proposer_falls = bounded_offer_with_period(BOUND, periodic(&[], &[(P0, -2)]));
        let opponent_falls = bounded_offer_with_period(BOUND, periodic(&[], &[(P1, -2)]));

        assert_eq!(
            cycles_to_proposer_elimination(
                &proposer_falls,
                certificate_of(&proposer_falls),
                &[],
                None,
                None,
                P0,
                BOUND
            ),
            Some(i64::from(BOUND)),
            "REACH-GUARD: the declared MAXIMUM must be exactly the proposer's fatal count, or \
             this row is the over-bound case and not the at-the-bound one"
        );
        assert_eq!(
            cycles_to_proposer_elimination(
                &opponent_falls,
                certificate_of(&opponent_falls),
                &[],
                None,
                None,
                P0,
                BOUND
            ),
            None,
            "REACH-GUARD: the sibling board must charge the proposer NOTHING, so the two arms \
             differ in the faller's identity and in nothing else"
        );

        assert_eq!(
            kind_of(&verdict_for(
                &proposer_falls,
                &declare(IterationCount::Fixed(BOUND))
            )),
            "loop_shortcut_declare_eliminates_proposer",
            "the engine may legally publish a count whose final iteration removes the \
             proposer; declining is the AI's own job"
        );
        assert_eq!(
            kind_of(&verdict_for(
                &opponent_falls,
                &declare(IterationCount::Fixed(BOUND))
            )),
            "loop_shortcut_bounded_declare_progress",
            "PAIRED POSITIVE: the same declare at the same count on a board whose faller is an \
             opponent still scores — without it the refusal above could be a blanket one"
        );
    }

    /// The offered bound of [`slot_charged_offer`]: P0 at 18 life charged 2 per repetition
    /// crosses on the 9th, and P1 at 20 does not until the 10th, so P0 is the sole binding seat.
    const SLOT_BOUND: u32 = 9;

    /// A CR 601.2c target schedule pinning each slot onto its seat at every repetition — the
    /// TARGET-class spelling `announced_target_pins` emits.
    fn seat_declaration(pins: &[(&DecisionSlot, PlayerId)]) -> DecisionTemplate {
        let sources: Vec<_> = pins.iter().map(|(slot, _)| slot.source.clone()).collect();
        DecisionTemplate {
            owner: P0,
            decisions: pins
                .iter()
                .map(|(slot, seat)| PinnedDecision::Targets {
                    slot: (*slot).clone(),
                    targets: vec![TargetPin::Scheduled(TargetSchedule::Constant(
                        Ranking::one(AnnouncementSubject::Seat(*seat)),
                    ))],
                })
                .collect(),
            replay: ReplayMode::Scheduled {
                count: IterationCount::Fixed(SLOT_BOUND),
            },
            key: DecisionGroupKey::from_sources(
                &sources,
                engine::analysis::decision_template::DecisionKind::LoopChoice,
            ),
        }
    }

    /// A trigger source P0 controls, announcing one player-target slot.
    fn announced_slot(state: &mut GameState, card: CardId) -> DecisionSlot {
        let source_id = create_object(
            state,
            card,
            P0,
            "Drain Engine".to_string(),
            Zone::Battlefield,
        );
        DecisionSlot::first(
            YieldTarget::ThisObject {
                source_id,
                incarnation: None,
                trigger_description: None,
            },
            ChoicePoint::AnnouncedTarget,
        )
    }

    /// The published CR 115.2 legal set of a slot that may name either seat.
    fn either_seat_point(slot: &DecisionSlot) -> DecisionPoint {
        DecisionPoint {
            slot: slot.clone(),
            kind: DecisionPointKind::Targets {
                legal_targets: vec![TargetRef::Player(P0), TargetRef::Player(P1)],
                min_targets: 1,
                max_targets: 1,
                ordered: false,
            },
        }
    }

    /// CR 119.3: a board whose loop source P0 controls announces a player-target slot that may
    /// name either seat, and whose certified period saw that slot drain P1 by 2. The period
    /// carries what the engine mint publishes for that window — the slot charged to BOTH
    /// reached seats, because the bound is reserved against every legal declaration — and the
    /// offer publishes the engine's own declaration, pinned where the window saw the slot aim:
    /// on P1.
    fn slot_charged_offer() -> (GameState, DecisionSlot) {
        let mut state = GameState::new_two_player(0);
        state.players[P0.0 as usize].life = 18;
        let slot = announced_slot(&mut state, CardId(1));
        let period = PeriodicDelta {
            delta: ResourceVector {
                life: [(P1, -2)].into_iter().collect(),
                ..Default::default()
            },
            victim_slot: vec![(slot.clone(), 2)],
            declarable_victims: vec![P0, P1],
            forced_aims: Vec::new(),
            seat_life_charge: vec![(P0, 2), (P1, 2)],
            cleanup: None,
            instructed_mills: None,
            growth: Default::default(),
            seat_life_charge_growth: Vec::new(),
            seat_takes: Vec::new(),
            zero_lifetimes: Vec::new(),
            ..Default::default()
        };
        let point = either_seat_point(&slot);
        let published = seat_declaration(&[(&slot, P1)]);
        let state =
            bounded_offer_declaring(state, SLOT_BOUND, period, vec![point], Some(published));
        (state, slot)
    }

    /// CR 704.5a + CR 119.3 + CR 733.2a — **a declaration that aims a charged target slot at the
    /// proposer is refused, even though the observed period drained somebody else.**
    ///
    /// The certified period's NET delta charges the proposer nothing: the window saw the slot
    /// drain P1. A declaration may still pin that slot onto P0 (it is one of the slot's
    /// published legal targets), and CR 119.3 then takes 2 life off P0 every repetition. At the
    /// offered bound that is 18 life to 0, a CR 704.5a loss the declarer handed itself.
    ///
    /// THREE LEGS, one offer, differing only in the declaration or the count:
    /// * ⓐ pinned onto P0 at the bound ⇒ refused.
    /// * ⓑ PAIRED CONTROL: the offer's own published declaration (a `template: None` declare,
    ///   which the declare handler resolves against it), pinned on P1 ⇒ P0 is charged nothing
    ///   and the declare still scores.
    /// * ⓒ THRESHOLD: pinned onto P0 one repetition short of the bound ⇒ P0 ends at 2 life and
    ///   the declare still scores, so the refusal is a threshold and not a blanket veto on any
    ///   declaration charging the proposer.
    ///
    /// REVERT-PROBES, each failing a different leg:
    /// * charge the proposer only by the period's net `delta.life` (the pre-fix predicate) ⇒ ⓐ
    ///   reads `loop_shortcut_bounded_declare_progress` ⇒ FAILS.
    /// * accumulate the published per-seat charge, blind to the declaration ⇒ ⓑ is refused ⇒
    ///   FAILS.
    /// * pass no `observed` declaration ⇒ the slot may have been on P0, so ⓑ is refused ⇒
    ///   FAILS.
    /// * drop the fallback to the offer's `declaration` ⇒ ⓑ's unpinned slot may land on P0 and
    ///   is refused ⇒ FAILS.
    #[test]
    fn loop_shortcut_declare_that_aims_a_charged_slot_at_the_proposer_is_refused() {
        let (state, slot) = slot_charged_offer();
        assert!(
            schema_of(&state).is_bounded(),
            "REACH-GUARD: the arm under test is bounded-only; measured bound = {:?}",
            schema_of(&state).repetition_bound
        );
        let period = certificate_of(&state)
            .per_cycle
            .as_ref()
            .and_then(engine::analysis::resource::PeriodSignature::every_repetition)
            .expect("REACH-GUARD: a certificate with no period makes every assertion vacuous");
        assert_eq!(
            period.delta.life.get(&P0),
            None,
            "REACH-GUARD: the observed period charges the proposer NOTHING, so a refusal below \
             can only come from the declared slot"
        );
        let declare_onto_proposer = |count: u32| CandidateAction {
            action: GameAction::DeclareShortcut {
                count: IterationCount::Fixed(count),
                template: Some(seat_declaration(&[(&slot, P0)])),
            },
            metadata: ActionMetadata::for_actor(Some(P0), TacticalClass::Utility),
        };

        // ⓐ
        assert_eq!(
            kind_of(&verdict_for(&state, &declare_onto_proposer(SLOT_BOUND))),
            "loop_shortcut_declare_eliminates_proposer",
            "9 repetitions of a slot pinned onto the proposer take 18 life to 0"
        );

        // ⓑ
        let as_published = verdict_for(&state, &declare(IterationCount::Fixed(SLOT_BOUND)));
        assert_eq!(
            kind_of(&as_published),
            "loop_shortcut_bounded_declare_progress",
            "PAIRED CONTROL: the published declaration pins the slot on P1, so the proposer \
             loses nothing and the same count still scores; got {as_published:?}"
        );
        assert!(delta_of(&as_published) > STRONG_MAX);

        // ⓒ
        assert_eq!(
            kind_of(&verdict_for(&state, &declare_onto_proposer(SLOT_BOUND - 1))),
            "loop_shortcut_bounded_declare_progress",
            "8 repetitions leave the proposer at 2 life — alive, so the scoring branch owns it"
        );
    }

    /// CR 119.3 + CR 704.3 + CR 704.5a — **the swap board, declared both ways at the offered
    /// bound.** P0 at 7 life pays 2 a repetition. S1 ("target player loses 1 life") was seen on
    /// P0 and S2 ("target player loses 2 life") on P1, so the period nets P0 −3 and P1 −2, both
    /// slots carry the worst loss, 3, and each seat is reserved 6. P0 binds at 2 repetitions.
    ///
    /// * ⓐ AS PUBLISHED: S2 stays off P0 in both templates, and P0 loses 3 a repetition,
    ///   7 → 4 → 1, so the declare scores.
    /// * ⓑ SWAPPED: P0 loses 2 + 2 = 4 a repetition and is removed inside the second, so the
    ///   same count is refused.
    ///
    /// REVERT-PROBES, each failing a different leg:
    /// * charge every dip the full reserved charge, blind to the declaration ⇒ ⓐ's second
    ///   repetition reads 3 + 6 against 7 and is refused ⇒ FAILS.
    /// * charge the proposer only by the period's net `delta.life` (the pre-fix predicate) ⇒
    ///   ⓑ reads 3 + 3 against 7 and scores ⇒ FAILS.
    #[test]
    fn loop_shortcut_declare_on_the_swap_board_scores_as_published_and_is_refused_swapped() {
        const SWAP_BOUND: u32 = 2;
        let mut state = GameState::new_two_player(0);
        state.players[P0.0 as usize].life = 7;
        let s1 = announced_slot(&mut state, CardId(1));
        let s2 = announced_slot(&mut state, CardId(2));
        let period = PeriodicDelta {
            victim_slot: vec![(s1.clone(), 3), (s2.clone(), 3)],
            declarable_victims: vec![P0, P1],
            seat_life_charge: vec![(P0, 6), (P1, 6)],
            ..periodic(&[], &[(P0, -3), (P1, -2)])
        };
        let points = vec![either_seat_point(&s1), either_seat_point(&s2)];
        let published = seat_declaration(&[(&s1, P0), (&s2, P1)]);
        let state = bounded_offer_declaring(state, SWAP_BOUND, period, points, Some(published));
        assert!(
            schema_of(&state).is_bounded(),
            "REACH-GUARD: the arm under test is bounded-only"
        );

        // ⓐ
        let as_published = verdict_for(&state, &declare(IterationCount::Fixed(SWAP_BOUND)));
        assert_eq!(
            kind_of(&as_published),
            "loop_shortcut_bounded_declare_progress",
            "as published P0 ends the second repetition at 1 life; got {as_published:?}"
        );

        // ⓑ
        let swapped = CandidateAction {
            action: GameAction::DeclareShortcut {
                count: IterationCount::Fixed(SWAP_BOUND),
                template: Some(seat_declaration(&[(&s1, P1), (&s2, P0)])),
            },
            metadata: ActionMetadata::for_actor(Some(P0), TacticalClass::Utility),
        };
        assert_eq!(
            kind_of(&verdict_for(&state, &swapped)),
            "loop_shortcut_declare_eliminates_proposer",
            "swapped, P0 loses 4 a repetition and the second takes it from 3 to 0 or less"
        );
    }

    /// CR 704.3 + CR 704.5a — **the proposer is checked at every priority beat, and charged
    /// only what a repetition nets between two.** Two boards, each offered at the proposer's
    /// own crossing, where the engine's frame-wise charge exceeds what the period nets:
    ///
    /// * PAY 1, GAIN 1 at 10 life: frame-wise charge 1, net 0. The total dips to 9 and comes
    ///   back every repetition, so the offered 10 repetitions kill nobody and the declare
    ///   scores.
    /// * PAY 4, GAIN 3 at 5 life: frame-wise charge 4, net 1. The first repetition dips to 1
    ///   and ends at 4; the second pays 4 from 4, and CR 704.5a removes the proposer before
    ///   the gain resolves. The declare is refused although 2 repetitions net only 2.
    ///
    /// REVERT-PROBES, one per board:
    /// * accumulate the frame-wise charge (the dip) as if every repetition netted it ⇒ the
    ///   first board reads 10 lost at the 10th repetition and is refused ⇒ FAILS.
    /// * accumulate only the net and never read the dip ⇒ the second board reads 2 lost of 5
    ///   and scores ⇒ FAILS.
    #[test]
    fn loop_shortcut_declare_checks_the_proposer_inside_a_repetition_not_only_between_two() {
        let at_life = |life: i32, bound: u32, net_loss: i64, frame_wise: i64| {
            let mut state = GameState::new_two_player(0);
            state.players[P0.0 as usize].life = life;
            let period = PeriodicDelta {
                seat_life_charge: vec![(P0, frame_wise)],
                ..periodic(&[], &[(P0, -net_loss), (P1, -1)])
            };
            bounded_offer_declaring(state, bound, period, Vec::new(), None)
        };

        let even = at_life(10, 10, 0, 1);
        assert!(
            schema_of(&even).is_bounded(),
            "REACH-GUARD: the arm under test is bounded-only"
        );
        let even_verdict = verdict_for(&even, &declare(IterationCount::Fixed(10)));
        assert_eq!(
            kind_of(&even_verdict),
            "loop_shortcut_bounded_declare_progress",
            "a repetition that pays 1 and gains 1 never takes a 10-life proposer below 9; got \
             {even_verdict:?}"
        );

        let dipping = at_life(5, 2, 1, 4);
        assert_eq!(
            kind_of(&verdict_for(&dipping, &declare(IterationCount::Fixed(2)))),
            "loop_shortcut_declare_eliminates_proposer",
            "the second repetition pays 4 from 4 life before its gain resolves"
        );
    }

    /// The predicate is a MINIMUM across the surviving axes, and poison is one of them
    /// (CR 704.5c: ten or more poison counters is a loss). Life is left untouched here, so the
    /// ONLY binding axis is poison — a min that silently dropped it would score this offer.
    #[test]
    fn loop_shortcut_declare_that_poisons_the_proposer_out_is_refused() {
        let state = bounded_offer_with_period(10, periodic_poison(&[(P0, 1)]));
        assert_eq!(
            state.players[P0.0 as usize].poison_counters, 0,
            "REACH-GUARD: 10 cycles at +1 poison must actually reach the CR 704.5c threshold"
        );
        assert_eq!(
            state.players[P0.0 as usize].life, 20,
            "REACH-GUARD: life must be untouched so poison is the ONLY binding axis"
        );

        assert_eq!(
            kind_of(&verdict_for(&state, &declare(IterationCount::Fixed(10)))),
            "loop_shortcut_declare_eliminates_proposer",
            "10 cycles put the proposer at 10 poison — a CR 704.5c loss on state alone"
        );
        assert_eq!(
            kind_of(&verdict_for(&state, &declare(IterationCount::Fixed(9)))),
            "loop_shortcut_bounded_declare_progress",
            "9 cycles leave the proposer at 9 poison — one short of lethal, so it still scores"
        );
    }

    /// CR 704.5a + CR 704.5c + CR 733.2a: the veto reads a growing period repetition by
    /// repetition — losing 2, 3, 4, 5, 6 life takes a 20-life proposer out at the fifth, and
    /// poison rising 1, 2, 3, 4 reaches ten at the fourth — where the first repetition alone
    /// would last to the tenth.
    #[test]
    fn loop_shortcut_declare_refuses_a_growing_period_at_its_own_crossing() {
        let grown = |mut period: PeriodicDelta, growth: ResourceVector| {
            period.growth = growth;
            period
        };
        let life = bounded_offer_with_period(
            10,
            grown(
                periodic(&[], &[(P0, -2)]),
                ResourceVector {
                    life: [(P0, -1)].into_iter().collect(),
                    ..Default::default()
                },
            ),
        );
        let poison = bounded_offer_with_period(
            10,
            grown(
                periodic_poison(&[(P0, 1)]),
                ResourceVector {
                    poison: [(P0, 1)].into_iter().collect(),
                    ..Default::default()
                },
            ),
        );
        for (state, fatal) in [(&life, 5), (&poison, 4)] {
            assert_eq!(
                kind_of(&verdict_for(state, &declare(IterationCount::Fixed(fatal)))),
                "loop_shortcut_declare_eliminates_proposer"
            );
            assert_ne!(
                kind_of(&verdict_for(
                    state,
                    &declare(IterationCount::Fixed(fatal - 1))
                )),
                "loop_shortcut_declare_eliminates_proposer"
            );
        }
    }

    /// CR 733.2a — the BOUNDED branch, both halves, on ONE schema differing only in `n`.
    ///
    /// (i) `Fixed(4)` against a published capacity of 10 ⇒ committed progress well inside every
    /// seat's headroom, so the critical band `PolicyVerdict::score` routes `8.0` to. (ii) `Fixed(11)` ⇒ the engine hands it back fail-closed with ZERO committed
    /// cycles and the CR 733.2b window spent, i.e. weakly dominated by declining.
    ///
    /// REVERT-PROBES, each flipping a DIFFERENT subset so neither dominates the other:
    /// * ⓟ1 restore `(_, IterationCount::Fixed(_)) => na()` ⇒ BOTH arms collapse to
    ///   `delta == 0.0` / `"loop_shortcut_na"` ⇒ FAILS.
    /// * ⓟ2 delete the `n > schema.deliverable_capacity` conjunct ⇒ arm (ii) SCORES instead of
    ///   rejecting ⇒ FAILS while arm (i) still passes, which is what proves the reject half is
    ///   not carried by ⓟ1.
    #[test]
    fn loop_shortcut_bounded_declare_scores_and_rejects_over_bound() {
        let state = bounded_offer_state(10);
        assert!(
            schema_of(&state).is_bounded(),
            "REACH-GUARD: every assertion below is vacuous unless the in-test schema really is \
             bounded; measured bound = {:?}",
            schema_of(&state).repetition_bound
        );

        // (i) within the bound.
        let inside = verdict_for(&state, &declare(IterationCount::Fixed(4)));
        assert!(
            matches!(inside, PolicyVerdict::Score { .. }),
            "a declare within the offered bound must SCORE, got {inside:?}"
        );
        assert_eq!(kind_of(&inside), "loop_shortcut_bounded_declare_progress");
        assert!(
            delta_of(&inside) > STRONG_MAX,
            "a bounded declare is board-deciding ⇒ the critical band; got {} (STRONG_MAX = \
             {STRONG_MAX})",
            delta_of(&inside)
        );

        // (ii) above the bound — the OPPOSITE verdict variant on the SAME schema.
        let outside = verdict_for(&state, &declare(IterationCount::Fixed(11)));
        assert!(
            matches!(outside, PolicyVerdict::Reject { .. }),
            "a declare above the offered bound contains a conditional action and is handed \
             back with zero committed cycles ⇒ weakly dominated, got {outside:?}"
        );
        assert_eq!(
            kind_of(&outside),
            "loop_shortcut_bounded_declare_over_bound"
        );
    }

    /// CR 733.2a — the ZERO-count arm asserted directly. A `Fixed(0)` declaration commits no
    /// cycles while still spending the CR 733.2b response window, so declining weakly
    /// dominates it and it must be rejected rather than scored.
    ///
    /// The arm previously carried no row at all: the suite covered `Fixed(4)` and `Fixed(11)`
    /// bounded and `Fixed(4)` unbounded, so deleting the `Fixed(0)` arm left every test green
    /// and it carried zero regression protection.
    ///
    /// REVERT-PROBE: delete the `(_, IterationCount::Fixed(0))` arm ⇒ `Fixed(0)` falls through
    /// to the in-bound progress arm ⇒ this row reads `Score` /
    /// `"loop_shortcut_bounded_declare_progress"` and FAILS on both assertions.
    #[test]
    fn loop_shortcut_bounded_declare_rejects_zero_count() {
        let state = bounded_offer_state(10);
        // REACH-GUARD: the zero arm sits BELOW the `!is_bounded() => na()` branch, so on an
        // unbounded schema this row would measure the neutral branch instead and pass for the
        // wrong reason.
        assert!(
            schema_of(&state).is_bounded(),
            "reach-guard: the zero arm is only reachable on a BOUNDED schema"
        );
        let v = verdict_for(&state, &declare(IterationCount::Fixed(0)));
        assert!(
            matches!(v, PolicyVerdict::Reject { .. }),
            "a zero-cycle declare commits nothing while spending the response window ⇒ weakly \
             dominated by declining, got {v:?}"
        );
        assert_eq!(kind_of(&v), "loop_shortcut_bounded_declare_zero_count");
    }

    /// CR 733.2a — the UNBOUNDED half of the same arm, which the row above structurally cannot
    /// see because it asserts a bounded schema as its reach-guard.
    ///
    /// The domination argument does not depend on boundedness — a declaration committing no cycles spends the CR 733.2b
    /// response window either way — so the two schema shapes must reach the same verdict.
    ///
    /// Driven across every `predicted_winner` because the arm binds `_` on that axis; if the
    /// reorder had accidentally been written as a winner-specific arm, only one of these three
    /// would pass.
    ///
    /// The `Fixed(4)` contrast on the same state shows the zero arm refuses only a zero count.
    ///
    /// On the reason string: it still reads `..._bounded_declare_zero_count` although the arm
    /// now covers both schema shapes. Left as-is deliberately — a `PolicyReason` kind is a
    /// stable identifier that AI-gate baselines key on, so renaming it is a separate change
    /// with its own blast radius, not a drive-by.
    #[test]
    fn loop_shortcut_unbounded_declare_rejects_zero_count() {
        for (predicted_winner, state) in unbounded_offer_states() {
            assert!(
                !schema_of(&state).is_bounded(),
                "REACH-GUARD: this row is about the UNBOUNDED schema — the bounded row above \
                 already covers the other half; measured bound {:?}",
                schema_of(&state).repetition_bound
            );
            let zero = verdict_for(&state, &declare(IterationCount::Fixed(0)));
            assert!(
                matches!(zero, PolicyVerdict::Reject { .. }),
                "a zero-cycle declare commits nothing while spending the CR 733.2b window \
                 whether or not the offer is bounded (winner {predicted_winner:?}), got {zero:?}"
            );
            assert_eq!(kind_of(&zero), "loop_shortcut_bounded_declare_zero_count");

            let nonzero = verdict_for(&state, &declare(IterationCount::Fixed(4)));
            assert_ne!(
                kind_of(&nonzero),
                "loop_shortcut_bounded_declare_zero_count",
                "only ZERO is refused by the zero arm (winner {predicted_winner:?})"
            );
        }
    }

    #[test]
    fn a_draw_offer_is_declared_as_one() {
        let state = without_end_offer(None);
        assert_both_candidates_are_issued(&state);
        for (difficulty, seed, action) in every_answer(&state) {
            assert_eq!(
                action,
                Some(GameAction::DeclareShortcut {
                    count: IterationCount::WithoutEnd,
                    template: None,
                }),
                "{difficulty:?} seed {seed}"
            );
        }
    }

    /// CR 733.2a: a draw offer whose repetitions show its proposer a card names a count, and the
    /// AI declares that count: the generator emits it beside the decline and the policy prefers it.
    #[test]
    fn a_draw_offer_naming_a_count_is_declared() {
        const OFFERED: u32 = 1_000;
        let state = offer_state_from(
            P0,
            None,
            LoopCertificate {
                win_kind: None,
                ..cert()
            },
            ShortcutDecisionSchema {
                iteration_count: IterationCount::Fixed(OFFERED),
                deliverable_capacity: OFFERED,
                headroom: engine::analysis::decision_template::RepresentableHeadroom::Measured,
                ..Default::default()
            },
        );
        assert!(
            !schema_of(&state).is_bounded(),
            "REACH-GUARD: no threshold measured"
        );
        assert_both_candidates_are_issued(&state);
        for (difficulty, seed, action) in every_answer(&state) {
            assert_eq!(
                action,
                Some(GameAction::DeclareShortcut {
                    count: IterationCount::Fixed(OFFERED),
                    template: None,
                }),
                "{difficulty:?} seed {seed}"
            );
        }
    }

    /// An offer whose period's plays were not read keeps its mana: a count adding red mana for 3
    /// of the proposer's life scores while the proposer survives it, as does the same period
    /// draining P1, and the count that kills the proposer is refused as an elimination.
    #[test]
    fn a_count_with_no_read_period_does_not_set_its_mana_aside() {
        let ogre = |life: &[(PlayerId, i64)]| {
            let mut period = periodic(&[], life);
            period
                .delta
                .mana
                .insert((P0, engine::types::mana::ManaType::Red), 1);
            bounded_offer_with_period(7, period)
        };
        let mana_only = ogre(&[(P0, -3)]);
        let drains = ogre(&[(P0, -3), (P1, -1)]);
        assert_eq!(
            kind_of(&verdict_for(&mana_only, &declare(IterationCount::Fixed(5)))),
            "loop_shortcut_bounded_declare_progress"
        );
        assert_eq!(
            kind_of(&verdict_for(&mana_only, &declare(IterationCount::Fixed(7)))),
            "loop_shortcut_declare_eliminates_proposer"
        );
        assert_eq!(
            kind_of(&verdict_for(&drains, &declare(IterationCount::Fixed(5)))),
            "loop_shortcut_bounded_declare_progress"
        );
    }

    fn integration_card_db() -> engine::database::card_db::CardDatabase {
        engine::database::card_db::CardDatabase::from_integration_fixture()
            .expect("integration fixture should load")
    }

    /// Aggravated Assault ("{3}{R}{R}: Untap all creatures you control. After this main phase,
    /// there is an additional combat phase followed by an additional main phase.") with Spined
    /// Wurm under Bear Umbra (enchanted creature has "Whenever this creature attacks, untap all
    /// lands you control."), four Mountains and Mana Confluence ("{T}, Pay 1 life: Add one mana
    /// of any color."); P1 at 200 with `p1`. Played by hand, engine-paid, to the first offer.
    fn assault_confluence_offer(
        db: &engine::database::card_db::CardDatabase,
        mode: engine::types::game_state::LoopDetectionMode,
        p1: &[&str],
    ) -> GameState {
        use engine::game::combat::AttackTarget;
        use engine::game::scenario::GameScenario;
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::types::ability::AbilityKind;
        use engine::types::game_state::ManaChoice;
        use engine::types::mana::ManaType;
        use engine::types::phase::Phase;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P1, 200);
        scenario.with_library_top(P0, &["Island"; 25]);
        scenario.with_library_top(P1, &["Island"; 25]);
        let assault = scenario.add_real_card(P0, "Aggravated Assault", Zone::Battlefield, db);
        let wurm = scenario.add_real_card(P0, "Spined Wurm", Zone::Battlefield, db);
        let umbra = scenario.add_real_card(P0, "Bear Umbra", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Mana Confluence", Zone::Battlefield, db);
        for _ in 0..4 {
            scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
        }
        for name in p1 {
            scenario.add_real_card(P1, name, Zone::Battlefield, db);
        }
        let mut runner = scenario.build();
        let state = runner.state_mut();
        let wurm_object = state.objects.get_mut(&wurm).expect("placed");
        wurm_object.summoning_sick = false;
        engine::game::effects::attach::attach_to(state, umbra, wurm);
        state.loop_detection = mode;
        let index = state.objects[&assault]
            .abilities
            .iter()
            .position(|a| a.kind == AbilityKind::Activated)
            .expect("Aggravated Assault's ability");

        let mut activated_at = None;
        for _ in 0..2000 {
            let state = runner.state();
            let combats = state.steps_started_this_turn.count(Phase::BeginCombat);
            let main = state.active_player == P0
                && matches!(state.phase, Phase::PreCombatMain | Phase::PostCombatMain)
                && state.stack.is_empty();
            let action = match &state.waiting_for {
                WaitingFor::Priority { player }
                    if *player == P0 && main && activated_at != Some(combats) =>
                {
                    activated_at = Some(combats);
                    GameAction::ActivateAbility {
                        source_id: assault,
                        ability_index: index,
                        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
                    }
                }
                WaitingFor::Priority { .. } | WaitingFor::ManaPayment { .. } => {
                    GameAction::PassPriority
                }
                WaitingFor::ChooseManaColor { .. } => GameAction::ChooseManaColor {
                    choice: ManaChoice::SingleColor(ManaType::Red),
                    count: 1,
                },
                WaitingFor::DeclareAttackers { player, .. }
                    if *player == P0 && !state.objects[&wurm].tapped =>
                {
                    GameAction::DeclareAttackers {
                        attacks: vec![(wurm, AttackTarget::Player(P1))],
                        bands: vec![],
                    }
                }
                WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                },
                WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                    assignments: vec![],
                },
                WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                    order: (0..triggers.len()).collect(),
                },
                // The offer, which the caller asserts through `certificate_of`.
                _ => return state.clone(),
            };
            runner.act(action).expect("the Assault drive's action");
        }
        panic!("the Assault board was not offered");
    }

    /// CR 500.8 + CR 615.1a: with Energy Field ("Prevent all damage that would be dealt to you
    /// by sources you don't control.") under P1, each counted period pays 1 of P0's life for an
    /// extra combat whose damage is prevented, so every difficulty declines it; the same board
    /// without Energy Field drains P1 and every difficulty declares the offered count.
    #[test]
    fn a_count_whose_combats_move_nothing_is_declined_on_every_difficulty() {
        use engine::types::game_state::LoopDetectionMode;

        let db = integration_card_db();
        let mode = LoopDetectionMode::Interactive;
        for (p1, axes, declares) in [
            (
                &["Energy Field"][..],
                vec![ResourceAxis::CombatPhases],
                false,
            ),
            (
                &[][..],
                vec![ResourceAxis::CombatPhases, ResourceAxis::Life(P1)],
                true,
            ),
        ] {
            let state = assault_confluence_offer(&db, mode, p1);
            let certificate = certificate_of(&state);
            assert_eq!(
                certificate
                    .per_cycle
                    .as_ref()
                    .map(|signature| signature.period.delta.unbounded_axes_for(P0)),
                Some(axes),
                "{mode:?} {p1:?}: the published signature"
            );
            // The drain moves no library, so the count shown is the suggestion.
            let count = schema_of(&state).iteration_count.clone();
            assert_eq!(count, IterationCount::Fixed(17), "{mode:?} {p1:?}");
            let declare = GameAction::DeclareShortcut {
                count,
                template: schema_of(&state)
                    .suggestion(offer_period(&state).1)
                    .cloned(),
            };
            assert_eq!(
                issued(&state),
                vec![declare.clone(), GameAction::DeclineShortcut],
                "{mode:?} {p1:?}"
            );
            let expected = if declares {
                declare
            } else {
                GameAction::DeclineShortcut
            };
            for (difficulty, seed, action) in every_answer(&state) {
                assert_eq!(
                    action,
                    Some(expected.clone()),
                    "{mode:?} {p1:?} {difficulty:?} seed {seed}"
                );
            }
        }
    }

    /// The index of `source`'s activated ability that is (or is not) a mana ability.
    fn activated_ability(state: &GameState, source: ObjectId, mana: bool) -> usize {
        state.objects[&source]
            .abilities
            .iter()
            .position(|a| {
                a.kind == engine::types::ability::AbilityKind::Activated
                    && engine::game::mana_abilities::is_mana_ability(a) == mana
            })
            .expect("the activated ability")
    }

    /// Activates `abilities` of `source` in turn, passing priority until the stack is empty after
    /// each, and returns the state at the engine's first shortcut offer.
    fn activate_to_offer(
        runner: engine::game::scenario::GameRunner,
        source: ObjectId,
        abilities: &[usize],
    ) -> GameState {
        activate_over_to_offer(runner, source, abilities, 0)
    }

    /// [`activate_to_offer`], passing priority after each activation only until P0 has it over the
    /// `floor` entries below.
    fn activate_over_to_offer(
        mut runner: engine::game::scenario::GameRunner,
        source: ObjectId,
        abilities: &[usize],
        floor: usize,
    ) -> GameState {
        for &ability_index in abilities.iter().cycle().take(24) {
            runner
                .act(GameAction::ActivateAbility {
                    source_id: source,
                    ability_index,
                    payment_mode: engine::types::game_state::CastPaymentMode::Auto,
                })
                .expect("the activation");
            loop {
                let state = runner.state();
                match &state.waiting_for {
                    WaitingFor::Priority { player }
                        if *player == P0 && state.stack.len() <= floor =>
                    {
                        break
                    }
                    WaitingFor::Priority { .. } | WaitingFor::ManaPayment { .. } => {
                        runner
                            .act(GameAction::PassPriority)
                            .expect("passing priority");
                    }
                    // The offer, which the caller asserts through `offer_period`.
                    _ => return state.clone(),
                }
            }
        }
        panic!("no shortcut was offered");
    }

    /// `state`'s offer with its certificate's signature edited by `edit`.
    fn with_per_cycle(
        state: &GameState,
        edit: impl FnOnce(&mut Option<PeriodSignature>),
    ) -> GameState {
        let mut edited = state.clone();
        let WaitingFor::LoopShortcut { certificate, .. } = &mut edited.waiting_for else {
            unreachable!("the state stands at the offer")
        };
        edit(&mut certificate.per_cycle);
        edited
    }

    /// `state`'s offer with its signature, or a default one, scoped `scope`.
    fn rescoped(state: &GameState, scope: SignatureScope) -> GameState {
        with_per_cycle(state, |per_cycle| {
            per_cycle
                .get_or_insert_with(|| PeriodSignature {
                    period: PeriodicDelta::default(),
                    scope,
                })
                .scope = scope;
        })
    }

    fn proposer_axes(state: &GameState) -> Option<Vec<ResourceAxis>> {
        certificate_of(state)
            .per_cycle
            .as_ref()
            .map(|signature| signature.period.delta.unbounded_axes_for(P0))
    }

    /// The offer's confirmed period and the declaration it publishes.
    fn offer_period(state: &GameState) -> (&ConfirmedPeriod, Option<&DecisionTemplate>) {
        match &state.waiting_for {
            WaitingFor::LoopShortcut {
                period,
                declaration,
                ..
            } => (period, declaration.as_ref()),
            other => panic!("expected a LoopShortcut offer, got {other:?}"),
        }
    }

    /// The declaration the engine offers at `count`, with the offer's own template.
    fn offered_declare(state: &GameState, count: IterationCount) -> CandidateAction {
        CandidateAction {
            action: GameAction::DeclareShortcut {
                count,
                template: offer_period(state).1.cloned(),
            },
            metadata: ActionMetadata::for_actor(Some(P0), TacticalClass::Utility),
        }
    }

    /// The action VeryEasy and Easy choose at the offer.
    fn non_searching_choices(state: &GameState) -> Vec<Option<GameAction>> {
        assert_both_candidates_are_issued(state);
        [AiDifficulty::VeryEasy, AiDifficulty::Easy]
            .into_iter()
            .map(|difficulty| {
                let config = create_config(difficulty, Platform::Native);
                choose_action(state, P0, &config, &mut SmallRng::seed_from_u64(0))
            })
            .collect()
    }

    /// CR 605.3a + CR 603.3: Basalt Monolith ("{T}: Add {C}{C}{C}." and "{3}: Untap this
    /// artifact.") under Power Artifact, with P1's Burning-Tree Shaman dealing 1 damage for each
    /// non-mana ability, banks two mana a repetition through an untap no payment can activate,
    /// so a count is declared and the count that kills the proposer is still refused. The count
    /// is the one Darksteel Colossus ({11}) needs: the offer frame holds 6 mana and each
    /// repetition nets {C}{C}, so 3.
    #[test]
    fn a_count_of_mana_is_declared_at_what_the_next_play_needs() {
        use engine::game::period_confirm::PeriodPerformance;
        use engine::game::scenario::GameScenario;
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::types::game_state::LoopDetectionMode;
        use engine::types::mana::ManaType;
        use engine::types::phase::Phase;

        let db = integration_card_db();
        let mode = LoopDetectionMode::Interactive;
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P0, 20);
        let monolith = scenario.add_real_card(P0, "Basalt Monolith", Zone::Battlefield, &db);
        let artifact = scenario.add_real_card(P0, "Power Artifact", Zone::Battlefield, &db);
        scenario.add_real_card(P0, "Plains", Zone::Battlefield, &db);
        let colossus = scenario.add_real_card(P0, "Darksteel Colossus", Zone::Hand, &db);
        scenario.add_real_card(P1, "Burning-Tree Shaman", Zone::Battlefield, &db);
        scenario.with_library_top(P0, &["Wastes"; 10]);
        scenario.with_library_top(P1, &["Wastes"; 10]);
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = mode;
        engine::game::effects::attach::attach_to(runner.state_mut(), artifact, monolith);
        let abilities = [
            activated_ability(runner.state(), monolith, true),
            activated_ability(runner.state(), monolith, false),
        ];
        let state = activate_to_offer(runner, monolith, &abilities);

        assert_eq!(
            offer_period(&state).0.performance(),
            Some(PeriodPerformance::UsesTheStack),
            "{mode:?}"
        );
        assert_eq!(
            proposer_axes(&state),
            Some(vec![ResourceAxis::Mana(P0, ManaType::Colorless)]),
            "{mode:?}"
        );
        let schema = schema_of(&state).clone();
        assert_eq!(
            kind_of(&verdict_for(
                &state,
                &offered_declare(&state, schema.iteration_count.clone())
            )),
            "loop_shortcut_bounded_declare_progress",
            "{mode:?}"
        );
        assert_eq!(
            kind_of(&verdict_for(
                &state,
                &offered_declare(&state, IterationCount::Fixed(schema.deliverable_capacity))
            )),
            "loop_shortcut_declare_eliminates_proposer",
            "{mode:?}"
        );
        let unbounded = rescoped(&state, SignatureScope::Unbounded);
        assert_eq!(
            kind_of(&verdict_for(
                &unbounded,
                &offered_declare(
                    &unbounded,
                    IterationCount::Fixed(schema.deliverable_capacity)
                )
            )),
            "loop_shortcut_declare_eliminates_proposer",
            "{mode:?}: an unbounded signature still states every repetition's movement"
        );
        // CR 704.5a: each repetition nets {C}{C} for 1 life, so 18 leaves P0 at 1 life.
        assert_eq!(
            schema.iteration_count,
            IterationCount::Fixed(18),
            "{mode:?}"
        );
        let declare = |count| GameAction::DeclareShortcut {
            count: IterationCount::Fixed(count),
            template: schema.suggestion(offer_period(&state).1).cloned(),
        };
        assert_eq!(
            issued(&state),
            vec![declare(18), GameAction::DeclineShortcut],
            "{mode:?}"
        );
        let declare = declare(3);
        for (difficulty, seed, action) in every_answer(&state) {
            assert_eq!(action, Some(declare.clone()), "{difficulty:?} seed {seed}");
        }
        // The scored worker path answers the proposer's offer as `choose_action` does.
        let config = create_config(AiDifficulty::Medium, Platform::Native);
        let worker: Vec<GameAction> =
            score_candidates_for_parallel_worker(&state, P0, &config, None)
                .into_iter()
                .map(|(action, _)| action)
                .collect();
        assert_eq!(worker, vec![declare.clone()]);
        // CR 120.3a: Burning-Tree Shaman's 1 damage a repetition costs P0 3 of its 19 life, and
        // the three repetitions leave it enough mana for Darksteel Colossus's {11}.
        let mut after = state.clone();
        engine::game::engine::apply(&mut after, P0, declare).expect("the declare");
        while let WaitingFor::RespondToShortcut { player, .. } = after.waiting_for {
            engine::game::engine::apply(
                &mut after,
                player,
                GameAction::RespondToShortcut {
                    response: engine::analysis::loop_check::ShortcutResponse::Accept,
                },
            )
            .expect("the accept");
        }
        assert_eq!(after.players[0].life, 16);
        let next = choose_action(&after, P0, &config, &mut SmallRng::seed_from_u64(0));
        assert!(
            matches!(next, Some(GameAction::CastSpell { object_id, .. }) if object_id == colossus),
            "{next:?}"
        );
    }

    /// CR 605.3a + CR 106.4: Treasonous Ogre ("Pay 3 life: Add {R}.") makes its mana with a mana
    /// ability its controller can activate while paying, so the offered count is declined.
    #[test]
    fn a_count_of_mana_its_mana_abilities_make_is_declined() {
        use engine::game::period_confirm::PeriodPerformance;
        use engine::game::scenario::GameScenario;
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::types::game_state::LoopDetectionMode;
        use engine::types::mana::ManaType;
        use engine::types::phase::Phase;

        let db = integration_card_db();
        let mode = LoopDetectionMode::Interactive;
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P0, 80);
        let ogre = scenario.add_real_card(P0, "Treasonous Ogre", Zone::Battlefield, &db);
        scenario.with_library_top(P0, &["Wastes"; 10]);
        scenario.with_library_top(P1, &["Wastes"; 10]);
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = mode;
        let ability = activated_ability(runner.state(), ogre, true);
        let state = activate_to_offer(runner, ogre, &[ability]);

        assert_eq!(
            offer_period(&state).0.performance(),
            Some(PeriodPerformance::ManaAbilitiesOnly),
            "{mode:?}"
        );
        assert_eq!(
            proposer_axes(&state),
            Some(vec![ResourceAxis::Mana(P0, ManaType::Red)]),
            "{mode:?}"
        );
        let count = schema_of(&state).iteration_count.clone();
        assert_eq!(
            kind_of(&verdict_for(
                &state,
                &offered_declare(&state, count.clone())
            )),
            "loop_shortcut_declare_buys_only_mana_and_combats",
            "{mode:?}"
        );
        let unbounded = rescoped(&state, SignatureScope::Unbounded);
        assert_eq!(
            kind_of(&verdict_for(
                &unbounded,
                &offered_declare(&unbounded, count)
            )),
            "loop_shortcut_declare_buys_only_mana_and_combats",
            "{mode:?}: an unbounded signature still states every repetition's movement"
        );
        for action in non_searching_choices(&state) {
            assert_eq!(action, Some(GameAction::DeclineShortcut), "{mode:?}");
        }
    }

    /// CR 107.14: a period that also gains its proposer energy buys something a count keeps.
    #[test]
    fn a_count_that_also_gains_energy_is_not_declined_as_mana_only() {
        use engine::game::scenario::GameScenario;
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::types::game_state::LoopDetectionMode;
        use engine::types::phase::Phase;

        let db = integration_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P0, 80);
        let ogre = scenario.add_real_card(P0, "Treasonous Ogre", Zone::Battlefield, &db);
        scenario.with_library_top(P0, &["Wastes"; 10]);
        scenario.with_library_top(P1, &["Wastes"; 10]);
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
        let ability = activated_ability(runner.state(), ogre, true);
        let state = activate_to_offer(runner, ogre, &[ability]);
        let count = schema_of(&state).iteration_count.clone();
        assert_eq!(
            kind_of(&verdict_for(
                &state,
                &offered_declare(&state, count.clone())
            )),
            "loop_shortcut_declare_buys_only_mana_and_combats"
        );

        let gained = with_per_cycle(&state, |per_cycle| {
            per_cycle
                .as_mut()
                .expect("the offer carries its period")
                .period
                .delta
                .energy
                .insert(P0, 1);
        });
        assert_ne!(
            kind_of(&verdict_for(&gained, &offered_declare(&gained, count))),
            "loop_shortcut_declare_buys_only_mana_and_combats"
        );
    }

    /// CR 733.5 + CR 104.4b: Worldgorger Dragon under Animate Dead loops with P1's Lightning Bolt
    /// outside it. Driven to the engine's offer of a draw without end, two AI seats play it out:
    /// whichever way the seats answer it, the game is a draw.
    #[test]
    fn ai_seats_play_an_out_only_loop_offer_to_a_draw() {
        use crate::auto_play::{run_ai_actions_bounded, AiActionsStop};
        use engine::game::scenario::GameScenario;
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::types::game_state::LoopDetectionMode;
        use engine::types::mana::{ManaType, ManaUnit};
        use engine::types::phase::Phase;
        use std::collections::{HashMap, HashSet};

        let db = integration_card_db();
        for seed in [0, 1] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let dragon = scenario.add_real_card(P0, "Worldgorger Dragon", Zone::Graveyard, &db);
            let animate = scenario.add_real_card(P0, "Animate Dead", Zone::Hand, &db);
            scenario.with_mana_pool(
                P0,
                (0..2)
                    .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
                    .collect(),
            );
            scenario.add_real_card(P1, "Mountain", Zone::Battlefield, &db);
            scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, &db);
            for seat in [P0, P1] {
                for _ in 0..10 {
                    scenario.add_real_card(seat, "Swamp", Zone::Library, &db);
                }
            }
            let mut runner = scenario.build();
            runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
            drop(runner.cast(animate).target_object(dragon).commit());
            for _ in 0..60 {
                let action = match &runner.state().waiting_for {
                    WaitingFor::Priority { .. } => GameAction::PassPriority,
                    WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    },
                    _ => break,
                };
                runner.act(action).expect("a legal drive action");
            }
            assert_eq!(
                runner.state().waiting_for.variant_name(),
                "LoopShortcut",
                "seed {seed}: reach"
            );

            let mut state = runner.state().clone();
            let session = AiSession::arc_from_game(&state);
            let run = run_ai_actions_bounded(
                &mut state,
                &HashSet::from([P0, P1]),
                &HashMap::from([(P0, AiConfig::default()), (P1, AiConfig::default())]),
                &mut SmallRng::seed_from_u64(seed),
                &session,
                300,
            );
            assert_eq!(
                state.waiting_for,
                WaitingFor::GameOver { winner: None },
                "seed {seed}"
            );
            assert!(
                matches!(run.stop, AiActionsStop::NoEligibleAiActor),
                "seed {seed}: {:?}",
                run.stop
            );
        }
    }

    /// CR 704.6b: the proposer's team shares one poison pool, so the teammate's 12 plus one a
    /// repetition reaches fifteen at the third and that count is refused; two still scores.
    #[test]
    fn loop_shortcut_declare_reads_the_proposers_team_poison() {
        let mut team = GameState::new(
            engine::types::format::FormatConfig::two_headed_giant(),
            4,
            0,
        );
        team.players[P1.0 as usize].poison_counters = 12;
        let state =
            bounded_offer_declaring(team, 10, periodic_poison(&[(P1, 1)]), Vec::new(), None);
        assert_eq!(
            kind_of(&verdict_for(&state, &declare(IterationCount::Fixed(3)))),
            "loop_shortcut_declare_eliminates_proposer"
        );
        assert_eq!(
            kind_of(&verdict_for(&state, &declare(IterationCount::Fixed(2)))),
            "loop_shortcut_bounded_declare_progress"
        );
    }

    /// CR 111.2 + CR 120.3a: Forbidden Orchard ("{T}: Add one mana of any color. / Whenever you
    /// tap this land for mana, target opponent creates a 1/1 colorless Spirit creature token."),
    /// untapped by Voyaging Satyr ("{T}: Untap target land.") under Freed from the Real ("{U}:
    /// Untap enchanted creature."), beside Manabarbs ("Whenever a player taps a land for mana,
    /// this enchantment deals 1 damage to that player."), all P0's: each repetition costs P0 1
    /// life and makes P1 a Spirit, so the counted offer buys P0 nothing and its declare is refused.
    #[test]
    fn a_count_whose_tokens_are_an_opponents_buys_the_proposer_nothing() {
        use engine::game::scenario::GameScenario;
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::types::ability::AbilityKind;
        use engine::types::game_state::{CastPaymentMode, LoopDetectionMode, ManaChoice};
        use engine::types::mana::ManaType;
        use engine::types::phase::Phase;

        let db = integration_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let orchard = scenario.add_real_card(P0, "Forbidden Orchard", Zone::Battlefield, &db);
        let satyr = scenario.add_real_card(P0, "Voyaging Satyr", Zone::Battlefield, &db);
        let freed = scenario.add_real_card(P0, "Freed from the Real", Zone::Battlefield, &db);
        scenario.add_real_card(P0, "Manabarbs", Zone::Battlefield, &db);
        scenario.with_library_top(P0, &["Swamp"; 10]);
        scenario.with_library_top(P1, &["Swamp"; 10]);
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
        engine::game::effects::attach::attach_to(runner.state_mut(), freed, satyr);
        let untaps = runner.state().objects[&freed]
            .abilities
            .iter()
            .rposition(|ability| ability.kind == AbilityKind::Activated)
            .expect("Freed from the Real's untap ability");
        let plays = [
            (orchard, activated_ability(runner.state(), orchard, true)),
            (satyr, activated_ability(runner.state(), satyr, false)),
            (freed, untaps),
        ];
        let score = |action: &GameAction| match action {
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(id)),
            } if *id == orchard => 2,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            } => 2,
            GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Blue),
                ..
            } => 1,
            _ => 0,
        };
        'drive: for &(source_id, ability_index) in plays.iter().cycle().take(12) {
            runner
                .act(GameAction::ActivateAbility {
                    source_id,
                    ability_index,
                    payment_mode: CastPaymentMode::Auto,
                })
                .expect("the activation");
            loop {
                let state = runner.state();
                let action = match &state.waiting_for {
                    WaitingFor::Priority { .. } if state.stack.is_empty() => break,
                    WaitingFor::Priority { .. } => GameAction::PassPriority,
                    _ if engine::ai_support::legal_actions(state)
                        .iter()
                        .any(|action| matches!(action, GameAction::DeclareShortcut { .. })) =>
                    {
                        break 'drive
                    }
                    _ => engine::ai_support::legal_actions(state)
                        .into_iter()
                        .filter(|action| {
                            !matches!(
                                action,
                                GameAction::PassPriority
                                    | GameAction::CancelCast
                                    | GameAction::UntapLandForMana { .. }
                                    | GameAction::UnspendPoolMana { .. }
                                    | GameAction::BackToManaPayment
                                    | GameAction::Concede { .. }
                            )
                        })
                        .enumerate()
                        .max_by_key(|(at, action)| (score(action), std::cmp::Reverse(*at)))
                        .map_or(GameAction::PassPriority, |(_, action)| action),
                };
                runner.act(action).expect("the drive's answer");
            }
        }
        let state = runner.state().clone();
        let tokens = |seat: PlayerId| {
            state
                .battlefield
                .iter()
                .filter(|id| state.objects[id].is_token && state.objects[id].controller == seat)
                .count()
        };
        assert!(tokens(P1) > 0, "reach: the period made P1 a Spirit");
        assert_eq!(tokens(P0), 0);
        assert!(
            certificate_of(&state).per_cycle.is_some(),
            "reach: a counted offer"
        );
        let suggested = schema_of(&state).iteration_count.clone();
        assert_eq!(
            kind_of(&verdict_for(&state, &offered_declare(&state, suggested))),
            "loop_shortcut_declare_buys_only_mana_and_combats"
        );
    }

    /// CR 508.1b + CR 733.2a: Hellkite Charger ("Whenever this creature attacks, you may pay
    /// {5}{R}{R}. If you do, untap all attacking creatures and after this phase, there is an
    /// additional combat phase.") wearing Bear Umbra beside Moraug, Fury of Akoum on four seats is
    /// offered with a defender point, and the seats that do not search declare the offer's own
    /// defender schedule: P1, then P2 from repetition 13, then P3 from repetition 21.
    #[test]
    fn a_charger_offer_is_declared_with_the_defenders_it_publishes() {
        use engine::game::combat::AttackTarget;
        use engine::game::scenario::GameScenario;
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::types::game_state::LoopDetectionMode;
        use engine::types::phase::Phase;

        let db = integration_card_db();
        let mut scenario = GameScenario::new_n_player(4, 42);
        scenario.at_phase(Phase::PreCombatMain);
        for seat in (0..4).map(PlayerId) {
            if seat != P0 {
                scenario.with_life(seat, 200);
            }
            scenario.with_library_top(seat, &["Island"; 25]);
        }
        let charger = scenario.add_real_card(P0, "Hellkite Charger", Zone::Battlefield, &db);
        for _ in 0..7 {
            scenario.add_real_card(P0, "Mountain", Zone::Battlefield, &db);
        }
        scenario.add_real_card(P0, "Moraug, Fury of Akoum", Zone::Battlefield, &db);
        let umbra = scenario.add_real_card(P0, "Bear Umbra", Zone::Exile, &db);
        let mut runner = scenario.build();
        let state = runner.state_mut();
        engine::game::zones::remove_from_zone(state, umbra, Zone::Exile, P0);
        engine::game::zones::add_to_zone(state, umbra, Zone::Battlefield, P0);
        state.objects.get_mut(&umbra).expect("umbra").zone = Zone::Battlefield;
        engine::game::effects::attach::attach_to(state, umbra, charger);
        engine::game::layers::mark_layers_full(state);
        runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
        for _ in 0..4000 {
            let state = runner.state();
            let action = match &state.waiting_for {
                WaitingFor::OrderTriggers { triggers, .. } => {
                    let mut order: Vec<usize> = (0..triggers.len()).collect();
                    order.sort_by_key(|&at| !triggers[at].description.contains("pay"));
                    GameAction::OrderTriggers { order }
                }
                WaitingFor::OptionalEffectChoice { .. } => {
                    GameAction::DecideOptionalEffect { accept: true }
                }
                WaitingFor::DeclareAttackers { player, .. } if *player == P0 => {
                    GameAction::DeclareAttackers {
                        attacks: vec![(charger, AttackTarget::Player(P1))],
                        bands: vec![],
                    }
                }
                WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                },
                WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                    assignments: vec![],
                },
                WaitingFor::ManaPayment { .. } | WaitingFor::Priority { .. } => {
                    GameAction::PassPriority
                }
                _ => break,
            };
            runner.act(action).expect("the Charger drive's action");
        }
        let state = runner.state().clone();
        assert_eq!(
            schema_of(&state).iteration_count,
            IterationCount::Fixed(28),
            "reach: the four-seat offer"
        );
        let attacked = |seat: PlayerId| AnnouncementSubject::Seat(seat);
        for action in non_searching_choices(&state) {
            let Some(GameAction::DeclareShortcut {
                count: IterationCount::Fixed(28),
                template: Some(template),
            }) = action
            else {
                panic!("a declaration of 28, got {action:?}");
            };
            let defender = template
                .decisions
                .iter()
                .find_map(|decision| match decision {
                    PinnedDecision::Targets { slot, targets }
                        if slot.point == ChoicePoint::AttackTarget =>
                    {
                        Some(targets.clone())
                    }
                    _ => None,
                });
            assert_eq!(
                defender,
                Some(vec![TargetPin::Scheduled(TargetSchedule::Piecewise(vec![
                    (0, Ranking::one(attacked(P1))),
                    (12, Ranking::one(attacked(PlayerId(2)))),
                    (20, Ranking::one(attacked(PlayerId(3)))),
                ]))])
            );
        }
    }

    /// The Monolith board of [`a_count_of_mana_is_declared_at_what_the_next_play_needs`]: Basalt
    /// Monolith under Power Artifact, a Plains and Darksteel Colossus for `monolith_side`, and
    /// Burning-Tree Shaman for the other seat, on P0's turn under Tournament.
    fn tournament_monolith_board(
        monolith_side: PlayerId,
    ) -> (engine::game::scenario::GameRunner, ObjectId) {
        use engine::game::scenario::GameScenario;
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::types::game_state::LoopDetectionMode;
        use engine::types::phase::Phase;

        let shaman_side = if monolith_side == P0 { P1 } else { P0 };
        let db = integration_card_db();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(monolith_side, 20);
        let monolith =
            scenario.add_real_card(monolith_side, "Basalt Monolith", Zone::Battlefield, &db);
        let artifact =
            scenario.add_real_card(monolith_side, "Power Artifact", Zone::Battlefield, &db);
        scenario.add_real_card(monolith_side, "Plains", Zone::Battlefield, &db);
        scenario.add_real_card(monolith_side, "Darksteel Colossus", Zone::Hand, &db);
        scenario.add_real_card(shaman_side, "Burning-Tree Shaman", Zone::Battlefield, &db);
        scenario.with_library_top(P0, &["Wastes"; 10]);
        scenario.with_library_top(P1, &["Wastes"; 10]);
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Tournament;
        engine::game::effects::attach::attach_to(runner.state_mut(), artifact, monolith);
        (runner, monolith)
    }

    /// CR 733.2a: an AI seat holds its key for its own turns, so its Monolith loop is offered to
    /// it, and it declares a count whose life cost (Burning-Tree Shaman) the take pays exactly.
    #[test]
    fn an_ai_seat_holds_its_key_on_its_own_turn_and_combos() {
        use crate::auto_play::{due_loop_recording_key, run_ai_actions_bounded};
        use engine::types::game_state::LoopRecordingKey;
        use engine::types::phase::PhaseStopScope;
        use std::collections::{HashMap, HashSet};

        let (runner, monolith) = tournament_monolith_board(P0);
        let mut state = runner.state().clone();
        let ai_players = HashSet::from([P0]);
        let ai_configs = HashMap::from([(P0, create_config(AiDifficulty::Easy, Platform::Native))]);
        let session = AiSession::arc_from_game(&state);
        let mut rng = SmallRng::seed_from_u64(0);

        let press =
            run_ai_actions_bounded(&mut state, &ai_players, &ai_configs, &mut rng, &session, 1);
        assert_eq!(
            press.results[0].action,
            GameAction::SetLoopRecordingKey {
                key: LoopRecordingKey::Held {
                    scope: PhaseStopScope::OwnTurn
                }
            }
        );
        assert_eq!(state.loop_keys_held, [(P0, PhaseStopScope::OwnTurn)].into());
        assert_eq!(due_loop_recording_key(&state, &ai_players), None);

        let abilities = [
            activated_ability(&state, monolith, true),
            activated_ability(&state, monolith, false),
        ];
        let mut state = activate_to_offer(
            engine::game::scenario::GameRunner::from_state(state),
            monolith,
            &abilities,
        );
        assert!(matches!(
            state.waiting_for,
            WaitingFor::LoopShortcut { proposer: P0, .. }
        ));
        let life = state.players[0].life;
        assert!(life < 20, "reach: the activations ran");

        let declared =
            run_ai_actions_bounded(&mut state, &ai_players, &ai_configs, &mut rng, &session, 1);
        let Some(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(count),
            ..
        }) = declared.results.first().map(|result| result.action.clone())
        else {
            panic!("the AI declares a fixed count");
        };
        assert!(count >= 1);
        while matches!(state.waiting_for, WaitingFor::RespondToShortcut { .. }) {
            engine::game::engine::apply(
                &mut state,
                P1,
                GameAction::RespondToShortcut {
                    response: engine::analysis::loop_check::ShortcutResponse::Accept,
                },
            )
            .expect("P1 accepts");
        }
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(state.players[0].life, life - count as i32);
        assert_eq!(due_loop_recording_key(&state, &ai_players), None);
    }

    /// CR 102.1 + CR 733.2a: an AI seat's hold covers only its own turns, so on another player's
    /// turn, where it owns no decision, its loop is offered to nobody.
    #[test]
    fn an_ai_seat_holds_only_its_own_turns_and_is_offered_nothing_off_them() {
        use crate::auto_play::{
            due_loop_recording_key, eligible_ai_decision, run_ai_actions_bounded,
        };
        use engine::types::game_state::{CastPaymentMode, LoopRecordingKey};
        use engine::types::phase::PhaseStopScope;
        use std::collections::{HashMap, HashSet};

        let (mut runner, monolith) = tournament_monolith_board(P1);
        runner.state_mut().loop_keys_held = [(P1, PhaseStopScope::AllTurns)].into();
        let ai_players = HashSet::from([P1]);
        let ai_configs = HashMap::from([(P1, create_config(AiDifficulty::Easy, Platform::Native))]);
        let session = AiSession::arc_from_game(runner.state());
        let mut rng = SmallRng::seed_from_u64(0);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert_eq!(eligible_ai_decision(runner.state(), &ai_players), None);

        let press = run_ai_actions_bounded(
            runner.state_mut(),
            &ai_players,
            &ai_configs,
            &mut rng,
            &session,
            1,
        );
        assert_eq!(
            press.results[0].action,
            GameAction::SetLoopRecordingKey {
                key: LoopRecordingKey::Held {
                    scope: PhaseStopScope::OwnTurn
                }
            }
        );
        assert_eq!(due_loop_recording_key(runner.state(), &ai_players), None);
        assert!(!runner.state().records_loops());

        let (tap, untap) = (
            activated_ability(runner.state(), monolith, true),
            activated_ability(runner.state(), monolith, false),
        );
        let life = runner.state().players[1].life;
        let mut untaps = 0;
        for _ in 0..200 {
            let state = runner.state();
            assert!(
                !matches!(state.waiting_for, WaitingFor::LoopShortcut { .. }),
                "nothing is offered off the AI's turn"
            );
            if untaps == 4 {
                break;
            }
            let action = match state.waiting_for {
                WaitingFor::Priority { player: P1 } if state.stack.is_empty() => {
                    let tapped = state.objects[&monolith].tapped;
                    if !tapped {
                        GameAction::ActivateAbility {
                            source_id: monolith,
                            ability_index: tap,
                            payment_mode: CastPaymentMode::Auto,
                        }
                    } else {
                        untaps += 1;
                        GameAction::ActivateAbility {
                            source_id: monolith,
                            ability_index: untap,
                            payment_mode: CastPaymentMode::Auto,
                        }
                    }
                }
                _ => GameAction::PassPriority,
            };
            runner.act(action).expect("the drive's action applies");
        }
        assert_eq!(untaps, 4);
        while !runner.state().stack.is_empty() {
            runner.act(GameAction::PassPriority).expect("passing");
        }
        assert_eq!(
            runner.state().players[1].life,
            life - 4,
            "reach: four untaps"
        );
    }

    /// CR 605.4a + CR 104.4b: with Toph, the First Metalbender, Caged Sun's chosen-green mana
    /// triggers on its own production, a mandatory loop drawn only inside an open window. An AI
    /// seat's window closes as its turn ends, with no driver run between, so the next player's tap
    /// plays on; the same tap during the AI's turn draws.
    #[test]
    fn an_ai_seats_window_closes_when_its_turn_ends() {
        use crate::auto_play::run_ai_actions_bounded;
        use engine::game::scenario::GameScenario;
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::types::ability::ChosenAttribute;
        use engine::types::game_state::LoopDetectionMode;
        use engine::types::mana::{ManaColor, ManaType};
        use engine::types::phase::Phase;
        use std::collections::{HashMap, HashSet};

        let db = integration_card_db();
        for on_ai_turn in [true, false] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            scenario.add_real_card(P0, "Toph, the First Metalbender", Zone::Battlefield, &db);
            let sun = scenario.add_real_card(P0, "Caged Sun", Zone::Battlefield, &db);
            let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, &db);
            scenario.with_library_top(P0, &["Wastes"; 10]);
            scenario.with_library_top(P1, &["Wastes"; 10]);
            let mut runner = scenario.build();
            let state = runner.state_mut();
            state.loop_detection = LoopDetectionMode::Tournament;
            state
                .objects
                .get_mut(&sun)
                .expect("the Sun")
                .chosen_attributes
                .push(ChosenAttribute::Color(ManaColor::Green));
            state.layers_dirty.mark_full();
            state.active_player = P1;
            state.priority_player = P1;
            state.waiting_for = WaitingFor::Priority { player: P1 };
            let ai_players = HashSet::from([P1]);
            let ai_configs =
                HashMap::from([(P1, create_config(AiDifficulty::Easy, Platform::Native))]);
            let session = AiSession::arc_from_game(runner.state());
            let mut rng = SmallRng::seed_from_u64(0);
            let press = run_ai_actions_bounded(
                runner.state_mut(),
                &ai_players,
                &ai_configs,
                &mut rng,
                &session,
                1,
            );
            assert!(matches!(
                press.results[0].action,
                GameAction::SetLoopRecordingKey { .. }
            ));

            if on_ai_turn {
                runner.act(GameAction::PassPriority).expect("P1 passes");
            } else {
                for _ in 0..64 {
                    let state = runner.state();
                    if state.active_player == P0
                        && state.phase == Phase::PreCombatMain
                        && matches!(state.waiting_for, WaitingFor::Priority { player: P0 })
                    {
                        break;
                    }
                    runner.pass_holding_team().expect("the seats pass");
                }
            }
            let state = runner.state();
            assert!(
                matches!(state.waiting_for, WaitingFor::Priority { player: P0 })
                    && (state.active_player == P1) == on_ai_turn,
                "on_ai_turn={on_ai_turn}: reach: P0 has priority on the intended turn"
            );

            let (_, _, grouped) = engine::ai_support::legal_actions_full(state);
            let tap = grouped
                .get(&forest)
                .and_then(|actions| {
                    actions
                        .iter()
                        .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
                })
                .cloned()
                .expect("the Forest can tap for mana");
            runner.act(tap).expect("the Forest taps");
            let state = runner.state();
            assert!(
                state.players[0].mana_pool.count_color(ManaType::Green) >= 1,
                "on_ai_turn={on_ai_turn}: reach: the Forest produced"
            );
            assert_eq!(
                matches!(state.waiting_for, WaitingFor::GameOver { winner: None }),
                on_ai_turn,
                "on_ai_turn={on_ai_turn}: {:?}",
                state.waiting_for
            );
            if !on_ai_turn {
                assert!(matches!(
                    state.waiting_for,
                    WaitingFor::Priority { player: P0 }
                ));
            }
        }
    }

    /// The Magda turn-21 dump driven to its offer: at P0's empty-stack priority P0 activates Clock
    /// of Omens ("Tap two untapped artifacts you control: Untap target artifact."), tapping
    /// Battered Golem and Universal Automaton to untap Universal Automaton; every other priority
    /// passes.
    fn magda_offer() -> GameState {
        use std::io::Read;

        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../engine/tests/fixtures/magda_treasure_turn21_4p.json.gz");
        let mut json = String::new();
        flate2::read::GzDecoder::new(std::fs::File::open(&path).expect("the Magda dump"))
            .read_to_string(&mut json)
            .expect("the Magda dump inflates");
        let mut document: serde_json::Value = serde_json::from_str(&json).expect("JSON");
        engine::types::game_state::record_captured_onsets(&mut document);
        let board = document.get("gameState").cloned().unwrap_or(document);
        let mut state =
            serde_json::from_value::<engine::types::game_state::PersistedGameState>(board)
                .expect("the persisted shape")
                .into_game_state()
                .expect("the Magda dump restores");
        state.loop_detection = engine::types::game_state::LoopDetectionMode::Interactive;

        let name_of = |state: &GameState, id: &ObjectId| {
            state
                .objects
                .get(id)
                .map_or(String::new(), |object| object.name.clone())
        };
        for _ in 0..80 {
            if matches!(
                state.waiting_for,
                WaitingFor::LoopShortcut { .. } | WaitingFor::GameOver { .. }
            ) {
                return state;
            }
            let who = state.waiting_for.acting_player().expect("an acting player");
            let actions = engine::ai_support::legal_actions_for_viewer(&state, who).0;
            let find = |wanted: &dyn Fn(&GameAction) -> bool| actions.iter().find(|a| wanted(a));
            let chosen = if let WaitingFor::Priority { player } = state.waiting_for {
                (player == P0 && state.stack.is_empty())
                    .then(|| {
                        find(&|a| {
                            matches!(a, GameAction::ActivateAbility { source_id, .. }
                                if name_of(&state, source_id) == "Clock of Omens")
                        })
                    })
                    .flatten()
                    .or_else(|| find(&|a| matches!(a, GameAction::PassPriority)))
            } else {
                find(&|a| {
                    matches!(a, GameAction::ChooseTarget { target: Some(TargetRef::Player(seat)) }
                        if *seat == P1)
                })
                .or_else(|| {
                    find(&|a| {
                        matches!(a, GameAction::ChooseTarget { target: Some(TargetRef::Object(id)) }
                            if name_of(&state, id) == "Universal Automaton")
                    })
                })
                .or_else(|| {
                    find(&|a| match a {
                        GameAction::SelectCards { cards } => {
                            let mut names: Vec<String> =
                                cards.iter().map(|id| name_of(&state, id)).collect();
                            names.sort_unstable();
                            names == ["Battered Golem", "Universal Automaton"]
                        }
                        _ => false,
                    })
                })
                .or_else(|| {
                    find(&|a| matches!(a, GameAction::DecideOptionalEffect { accept: true }))
                })
                .or_else(|| actions.first())
            }
            .cloned()
            .expect("an action at the beat");
            let actor = engine::game::turn_control::authorized_submitter_for_player(&state, who);
            engine::game::engine::apply(&mut state, actor, chosen).expect("the beat applies");
        }
        state
    }

    /// CR 733.2a: Magda, Brazen Outlaw ("Whenever a Dwarf you control becomes tapped, create a
    /// Treasure token.") with Xorn ("If you would create one or more Treasure tokens, instead
    /// create those tokens plus an additional Treasure token.") and Universal Automaton
    /// ("Changeling") under Clock of Omens makes Treasures that persist while nothing falls, so the
    /// unbounded offer naming no winner is declared at its offered count on every difficulty.
    #[test]
    fn magda_declares_its_offered_count_on_every_difficulty() {
        let state = magda_offer();
        let schema = schema_of(&state);
        assert_eq!(state.waiting_for.acting_player(), Some(P0));
        assert!(!schema.is_bounded(), "REACH-GUARD: the offer is unbounded");
        assert_eq!(
            engine::analysis::loop_check::offered_fixed_count(schema, None, certificate_of(&state)),
            None,
            "REACH-GUARD: the suggestion states no take of its own"
        );
        let declare = GameAction::DeclareShortcut {
            count: IterationCount::Fixed(1000),
            template: schema.suggestion(offer_period(&state).1).cloned(),
        };
        assert_eq!(
            issued(&state),
            vec![declare.clone(), GameAction::DeclineShortcut]
        );
        assert_eq!(
            kind_of(&verdict_for(
                &state,
                &CandidateAction {
                    action: declare.clone(),
                    metadata: ActionMetadata::for_actor(Some(P0), TacticalClass::Utility),
                }
            )),
            "loop_shortcut_unstated_take_progress"
        );
        for (difficulty, seed, action) in every_answer(&state) {
            assert_eq!(action, Some(declare.clone()), "{difficulty:?} seed {seed}");
        }
    }

    /// How often the AI declares the Monolith loop, by the cards it has a use for the mana for.
    mod mana_loop_counts {
        use super::*;
        use crate::reach::loop_price::priced_within;
        use crate::reach::work::Work;
        use crate::test_support::shared_integration_card_db;
        use engine::game::deck_loading::create_object_from_card_face;
        use engine::game::effects::attach::attach_to;
        use engine::game::layers::flush_layers;
        use engine::game::perf_counters;
        use engine::game::scenario::{GameRunner, GameScenario};
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::game::zones::{move_to_library_position, move_to_zone};
        use engine::types::game_state::{CastPaymentMode, LoopDetectionMode};
        use engine::types::phase::Phase;
        use engine::types::player::CompanionInfo;

        type Cards = &'static [&'static str];

        const COLOSSUS: &str = "Darksteel Colossus";
        /// Its rows check the count, not that the engine counters the spell.
        const TITAN: Cards = &["Frost Titan"];
        const SCOUR: &str = "Scour from Existence";
        /// P1 can't be aimed at, only its creature.
        const WALL: Cards = &["Leyline of Sanctity", "Eldrazi Devastator"];

        /// When P0 runs the loop.
        #[derive(Clone, Copy, Debug)]
        enum Moment {
            Upkeep,
            Main,
            /// Main, over P0's own Lightning Bolt at P1 (CR 117.3c).
            OverBolt,
            /// P1's end step, before P0's turn.
            OpposingEnd,
        }

        /// A board beside P0's loop and P1's Burning-Tree Shaman, and the count P0 declares there;
        /// `None` when it declines.
        #[derive(Clone, Copy, Debug)]
        struct MonolithRow {
            count: Option<u32>,
            moment: Moment,
            life: i32,
            /// The life of each other player, P1's first.
            foes: &'static [i32],
            mine: Cards,
            hand: Cards,
            yard: Cards,
            theirs: Cards,
            /// What happens before the loop is run.
            prepare: Option<fn(&mut GameRunner)>,
        }

        const fn declines(mine: Cards, hand: Cards) -> MonolithRow {
            MonolithRow {
                count: None,
                moment: Moment::Main,
                life: 20,
                foes: &[20],
                mine,
                hand,
                yard: &[],
                theirs: &[],
                prepare: None,
            }
        }

        const fn takes(count: u32, mine: Cards, hand: Cards) -> MonolithRow {
            MonolithRow {
                count: Some(count),
                ..declines(mine, hand)
            }
        }

        impl MonolithRow {
            const fn against(self, theirs: Cards) -> Self {
                Self { theirs, ..self }
            }

            const fn yard(self, yard: Cards) -> Self {
                Self { yard, ..self }
            }

            const fn life(self, life: i32) -> Self {
                Self { life, ..self }
            }

            const fn foes(self, foes: &'static [i32]) -> Self {
                Self { foes, ..self }
            }

            const fn at(self, moment: Moment) -> Self {
                Self { moment, ..self }
            }

            const fn prepare(self, prepare: fn(&mut GameRunner)) -> Self {
                Self {
                    prepare: Some(prepare),
                    ..self
                }
            }

            /// The loop of [`a_count_of_mana_is_declared_at_what_the_next_play_needs`], played by
            /// hand to its offer on this board.
            fn offer(&self) -> GameState {
                let db = shared_integration_card_db();
                let mut scenario = GameScenario::new_n_player(self.foes.len() as u8 + 1, 42);
                scenario.at_phase(match self.moment {
                    Moment::Upkeep => Phase::Upkeep,
                    _ => Phase::PreCombatMain,
                });
                for (seat, life) in (0..).map(PlayerId).zip([&[self.life], self.foes].concat()) {
                    scenario.with_life(seat, life);
                    scenario.with_library_top(seat, &["Wastes"; 10]);
                }
                let monolith = scenario.add_real_card(P0, "Basalt Monolith", Zone::Battlefield, db);
                let artifact = scenario.add_real_card(P0, "Power Artifact", Zone::Battlefield, db);
                let bolt = matches!(self.moment, Moment::OverBolt)
                    .then(|| scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db));
                for (seat, cards, zone) in [
                    (P0, self.mine, Zone::Battlefield),
                    (P0, self.hand, Zone::Hand),
                    (P0, self.yard, Zone::Graveyard),
                    (P1, &["Burning-Tree Shaman"], Zone::Battlefield),
                    (P1, self.theirs, Zone::Battlefield),
                ] {
                    for card in cards {
                        scenario.add_real_card(seat, card, zone, db);
                    }
                }
                let mut run = scenario.build();
                let state = run.state_mut();
                state.all_creature_types = (engine::types::text_grammar::creature_subtypes())
                    .map(str::to_string)
                    .collect();
                state.loop_detection = LoopDetectionMode::Interactive;
                attach_to(state, artifact, monolith);
                if matches!(self.moment, Moment::OpposingEnd) {
                    state.active_player = P1;
                    state.phase = Phase::End;
                }
                if let Some(bolt) = bolt {
                    run.cast(bolt).target_player(P1).commit();
                }
                if let Some(prepare) = self.prepare {
                    prepare(&mut run);
                }
                let floor = run.state().stack.len();
                let abilities =
                    [true, false].map(|mana| activated_ability(run.state(), monolith, mana));
                activate_over_to_offer(run, monolith, &abilities, floor)
            }
        }

        fn named(state: &GameState, name: &str) -> ObjectId {
            (state.objects.values().find(|object| object.name == name))
                .expect("a card of that name")
                .id
        }

        fn equip(run: &mut GameRunner) {
            let [scimitar, bears] =
                ["Leonin Scimitar", "Grizzly Bears"].map(|name| named(run.state(), name));
            attach_to(run.state_mut(), scimitar, bears);
            flush_layers(run.state_mut());
        }

        fn twincast_to_library(run: &mut GameRunner) {
            let twincast = named(run.state(), "Twincast");
            move_to_library_position(run.state_mut(), twincast, true, &mut Vec::new());
        }

        fn p1_draws_twincast(run: &mut GameRunner) {
            let face = shared_integration_card_db().get_face_by_name("Twincast");
            let state = run.state_mut();
            let twincast = create_object_from_card_face(state, face.expect("the card"), P1);
            move_to_zone(state, twincast, Zone::Hand, &mut Vec::new());
        }

        fn tap_workshop(run: &mut GameRunner) {
            let workshop = named(run.state(), "Mishra's Workshop");
            tap_for_mana(run, workshop);
        }

        fn tap_for_mana(run: &mut GameRunner, source: ObjectId) {
            run.act(GameAction::ActivateAbility {
                source_id: source,
                ability_index: activated_ability(run.state(), source, true),
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("the mana ability");
        }

        /// P0 resolves the card of its hand named `name`, and is asked again.
        fn resolve_from_hand(run: &mut GameRunner, name: &str) {
            let lands: Vec<ObjectId> = (run.state().objects.values())
                .filter(|object| object.name == "Island")
                .map(|object| object.id)
                .collect();
            for land in lands {
                tap_for_mana(run, land);
            }
            let card = named(run.state(), name);
            run.cast(card).resolve();
            while run.state().waiting_for != (WaitingFor::Priority { player: P0 }) {
                run.act(GameAction::PassPriority).expect("a pass");
            }
            assert!(run.state().stack.is_empty());
        }

        fn companion(run: &mut GameRunner, name: &str) {
            let face = shared_integration_card_db().get_face_by_name(name);
            run.state_mut().players[0].companion = Some(CompanionInfo {
                card: engine::game::deck_loading::DeckEntry {
                    card: face.expect("the companion").clone(),
                    count: 1,
                },
                used: false,
                printing: Default::default(),
            });
        }

        /// The most copies of the game and rounds of state-based actions one offer may take.
        const MOST_WORK: u64 = 5_000;

        /// Every row is played before the assertion, so that a failure names each row it reaches.
        fn assert_counts(rows: &[MonolithRow]) {
            let config = create_config(AiDifficulty::Medium, Platform::Native);
            let mut failures = Vec::new();
            for row in rows {
                let offer = row.offer();
                // CR 704.5a: the engine offers all the repetitions that leave P0 at 1 life.
                let most = IterationCount::Fixed(row.life as u32 - 2);
                assert_eq!(schema_of(&offer).iteration_count, most, "{row:?}");
                perf_counters::reset();
                let answer = choose_action(&offer, P0, &config, &mut SmallRng::seed_from_u64(0));
                let made = perf_counters::snapshot();
                let work = made.state_clone_for_legality
                    + made.generation_state_clones
                    + made.sba_battlefield_snapshot_builds;
                let count = match answer {
                    Some(GameAction::DeclareShortcut {
                        count: IterationCount::Fixed(count),
                        ..
                    }) => Some(count),
                    Some(GameAction::DeclineShortcut) => None,
                    other => panic!("{row:?}: {other:?}"),
                };
                if work > MOST_WORK {
                    failures.push(format!("{work} of work on {row:?}"));
                }
                if count != row.count {
                    failures.push(format!("{count:?} on {row:?}"));
                }
            }
            assert!(failures.is_empty(), "{failures:#?}");
        }

        #[test]
        fn a_loop_with_no_use_for_its_mana_is_declined() {
            assert_counts(&[
                declines(&["Plains"], &[]),
                declines(&["Plains", "Leonin Scimitar", "Grizzly Bears"], &[]).prepare(equip),
                declines(&["Plains", "Llanowar Elves"], &["Selesnya Guildgate"]),
                declines(
                    &["Plains", "Grizzly Bears"],
                    &[
                        "Serra Angel",
                        "Grizzly Bears",
                        "Glory Seeker",
                        "Siege Mastodon",
                    ],
                )
                .at(Moment::OpposingEnd),
                declines(&["Plains", "Mirror Universe"], &[]),
                declines(&["Plains"], &["Hewed Stone Retainers", COLOSSUS]).at(Moment::OpposingEnd),
                declines(&[], &["Port Town", "Venerable Lammasu"]),
                declines(&["Plains"], &[COLOSSUS]).life(4),
            ]);
        }

        #[test]
        fn the_dearest_use_of_a_card_is_paid_once() {
            assert_counts(&[
                takes(4, &["Plains"], &[COLOSSUS, "Lightning Greaves"]),
                takes(3, &["Plains"], &["Ornithopter", COLOSSUS]),
                takes(6, &["Plains", "Scrap Compactor"], &[COLOSSUS]),
                takes(5, &["Mountain"], &["Ghost-Lit Raider", COLOSSUS]),
                takes(
                    5,
                    &["Mountain", "Mountain"],
                    &["Volcanic Villain", COLOSSUS],
                ),
                takes(4, &["Swamp"], &["Battlefield Butcher", COLOSSUS]),
                takes(7, &["Swamp", "Fervor"], &["Battlefield Butcher", COLOSSUS]),
                takes(18, &["Plains", "Staff of Domination"], &[COLOSSUS]),
            ]);
        }

        #[test]
        fn a_use_that_many_targets_share_is_paid_once() {
            assert_counts(&[
                takes(
                    8,
                    &["Mountain", "Mountain", "Mountain"],
                    &[
                        "Ghost-Lit Raider",
                        "Ghost-Lit Raider",
                        "Ghost-Lit Raider",
                        COLOSSUS,
                    ],
                )
                .against(&["Grizzly Bears", "Grizzly Bears"]),
                takes(6, &["Plains", "Predator, Flagship"], &[]).against(&[
                    "Grizzly Bears",
                    "Grizzly Bears",
                    "Grizzly Bears",
                    "Grizzly Bears",
                    "Grizzly Bears",
                ]),
            ]);
        }

        #[test]
        fn a_play_that_shuts_another_out_is_priced_before_it() {
            assert_counts(&[
                takes(1, &["Plains", "Rule of Law"], &["Bonesplitter", SCOUR]),
                takes(1, &["Plains", "Scrap Compactor"], &["Stony Silence"]),
                takes(2, &["Plains"], &["Rule of Law", SCOUR]),
                takes(1, &["Plains", "Helvault", "Isamaru, Hound of Konda"], &[]),
                takes(
                    10,
                    &["Plains", "Plains"],
                    &["Savannah Lions", "Venerable Lammasu", SCOUR, COLOSSUS],
                ),
                takes(
                    2,
                    &["Plains", "Plains"],
                    &[
                        "Siege Mastodon",
                        "Savannah Lions",
                        "Zetalpa, Primal Dawn",
                        "Siege Mastodon",
                    ],
                ),
                takes(6, &["Mountain"], &["Akoum Warrior", COLOSSUS]),
                takes(
                    1,
                    &["Plains"],
                    &["Swamp", "Forest", "Sovereign's Bite", "Scaled Wurm"],
                ),
                takes(
                    9,
                    &["Plains", "Plains"],
                    &[COLOSSUS, "Sphere of Resistance", "Colossus of Sardia"],
                ),
                takes(4, &["Plains"], &["Hewed Stone Retainers", COLOSSUS]),
                takes(18, &["Plains"], &["Blood Servitor", COLOSSUS]),
            ]);
        }

        #[test]
        fn the_order_cards_are_held_in_changes_no_price() {
            assert_counts(&[
                takes(
                    3,
                    &["Plains", "Plains"],
                    &["Venerable Lammasu", "Savannah Lions", "Siege Mastodon"],
                ),
                takes(
                    3,
                    &["Plains", "Plains"],
                    &["Venerable Lammasu", "Siege Mastodon", "Savannah Lions"],
                ),
                takes(
                    3,
                    &["Plains", "Plains"],
                    &["Savannah Lions", "Venerable Lammasu", "Siege Mastodon"],
                ),
                takes(
                    3,
                    &["Plains", "Plains"],
                    &["Savannah Lions", "Siege Mastodon", "Venerable Lammasu"],
                ),
                takes(
                    3,
                    &["Plains", "Plains"],
                    &["Siege Mastodon", "Venerable Lammasu", "Savannah Lions"],
                ),
                takes(
                    3,
                    &["Plains", "Plains"],
                    &["Siege Mastodon", "Savannah Lions", "Venerable Lammasu"],
                ),
                takes(
                    4,
                    &["Plains", "Plains"],
                    &["Siege Mastodon", "Pearl Medallion", "Venerable Lammasu"],
                ),
                takes(
                    4,
                    &["Plains", "Plains"],
                    &["Venerable Lammasu", "Pearl Medallion", "Siege Mastodon"],
                ),
                takes(
                    2,
                    &["Mountain", "Island"],
                    &["Akoum Warrior", "Umara Wizard"],
                ),
                takes(
                    2,
                    &["Mountain", "Island"],
                    &["Umara Wizard", "Akoum Warrior"],
                ),
            ]);
        }

        #[test]
        fn a_life_total_that_wins_or_gives_a_turn_is_met() {
            assert_counts(&[
                takes(18, &["Plains", "Near-Death Experience"], &[]).at(Moment::OpposingEnd),
                takes(3, &["Plains", "Near-Death Experience"], &[COLOSSUS]),
                takes(98, &["Plains", "Near-Death Experience"], &[])
                    .life(100)
                    .at(Moment::OpposingEnd),
                takes(14, &["Plains", "Second Chance"], &[]).at(Moment::OpposingEnd),
                // 5 life comes at 94, past the last repetition performed, where only life is known.
                takes(98, &["Plains", "Second Chance"], &[])
                    .life(100)
                    .at(Moment::OpposingEnd),
                takes(
                    86,
                    &[
                        "Swamp",
                        "Swamp",
                        "Swamp",
                        "Swamp",
                        "Swamp",
                        "Swamp",
                        "Jerren, Corrupted Bishop",
                    ],
                    &[],
                )
                .life(100),
                takes(
                    6,
                    &[
                        "Swamp",
                        "Swamp",
                        "Swamp",
                        "Swamp",
                        "Swamp",
                        "Swamp",
                        "Swamp",
                        "Jerren, Corrupted Bishop",
                    ],
                    &["Demonic Tutor"],
                ),
                takes(4, &["Plains", "Jerren, Corrupted Bishop"], &[COLOSSUS]),
                takes(18, &["Island", "Near-Death Experience"], &["Opt"]).at(Moment::OpposingEnd),
                takes(8, &["Mountain"], &["Blaze", COLOSSUS]),
                takes(7, &["Plains"], &["Mountain", "Blaze", COLOSSUS]),
                // The Sovereign can't win until the Angel is gone.
                takes(1, &["Plains", "Felidar Sovereign"], &[SCOUR])
                    .against(&["Platinum Angel"])
                    .life(60)
                    .at(Moment::OpposingEnd),
                // At 40 life the Sovereign could win, but no repetition leaves that much.
                takes(39, &["Plains", "Felidar Sovereign"], &[SCOUR])
                    .against(&["Platinum Angel"])
                    .life(41)
                    .at(Moment::OpposingEnd),
                // At 1 life it wins once the Angel is gone.
                takes(18, &["Plains", "Near-Death Experience"], &[SCOUR])
                    .against(&["Platinum Angel"])
                    .at(Moment::OpposingEnd),
                // The Sovereign wins without a repetition.
                declines(&["Plains", "Felidar Sovereign"], &[SCOUR])
                    .life(60)
                    .at(Moment::OpposingEnd),
            ]);
        }

        /// CR 614.10a: a step or turn that is skipped earns nothing, unless a play ends the skip.
        #[test]
        fn a_life_total_asked_for_at_a_skipped_step_earns_nothing() {
            const SOVEREIGN: Cards = &["Plains", "Felidar Sovereign"];
            const NEAR_DEATH: Cards = &["Plains", "Near-Death Experience"];
            const HUB: Cards = &["Eon Hub"];
            let ending = |row: MonolithRow| row.at(Moment::OpposingEnd);
            assert_counts(&[
                ending(takes(1, SOVEREIGN, &[SCOUR])).against(HUB).life(60),
                ending(declines(SOVEREIGN, &[])).against(HUB).life(60),
                ending(declines(NEAR_DEATH, &[])).against(HUB),
                ending(declines(NEAR_DEATH, &[])).against(&["Platinum Angel"]),
                // At 1 life it wins once the Hub is gone.
                ending(takes(18, NEAR_DEATH, &[SCOUR])).against(HUB),
                ending(declines(&["Plains", "Axis of Mortality"], &[])).against(HUB),
                ending(declines(&["Plains", "Mirror Universe"], &[])).against(HUB),
                // Meditate skips P0's next turn.
                ending(takes(
                    1,
                    &["Plains", "Island", "Island", "Island", "Felidar Sovereign"],
                    &["Meditate", SCOUR],
                ))
                .life(60)
                .prepare(|run| resolve_from_hand(run, "Meditate")),
            ]);
        }

        /// CR 500.7: an extra turn's upkeep comes before an opponent's turn.
        #[test]
        fn a_life_total_asked_for_in_an_extra_turn_is_met() {
            let walked = |row: MonolithRow| {
                row.life(60)
                    .prepare(|run| resolve_from_hand(run, "Time Walk"))
            };
            assert_counts(&[
                // The Sovereign wins at that upkeep without a repetition.
                walked(declines(
                    &["Island", "Island", "Felidar Sovereign"],
                    &["Time Walk", SCOUR],
                )),
                walked(takes(
                    1,
                    &["Island", "Island", "Plains", "Felidar Sovereign"],
                    &["Time Walk", SCOUR],
                ))
                .against(&["Stranglehold"]),
                takes(18, &["Island", "Near-Death Experience"], &["Time Walk"]),
                // 5 pay for both, and leave the Sovereign more than the 40 life it asks for.
                takes(
                    5,
                    &["Island", "Island", "Felidar Sovereign"],
                    &["Time Warp", COLOSSUS],
                )
                .life(60),
            ]);
        }

        #[test]
        fn a_play_that_does_more_at_little_life_waits_for_it() {
            assert_counts(&[
                takes(17, &["Plains", "Soul Conduit"], &[]),
                takes(18, &["Swamp"], &["Death's Shadow"]),
                takes(10, &["Swamp", "Death's Shadow"], &[]).life(12),
                takes(18, &["Swamp", "Swamp"], &["Repay in Kind"]),
                takes(14, &["Plains"], &["Gather the Townsfolk"]),
                // 5 life comes at 94, past the last repetition performed, where only life is known.
                takes(98, &["Plains"], &["Gather the Townsfolk"]).life(100),
                takes(98, &["Swamp"], &["Death's Shadow"]).life(100),
                takes(
                    17,
                    &["Plains", "Willowdusk, Essence Seer", "Grizzly Bears"],
                    &[],
                ),
            ]);
        }

        #[test]
        fn what_a_later_step_does_by_a_life_total_is_not_missed() {
            assert_counts(&[
                // 7 pay for all either board can use, but it reads the life lost only at the end step.
                takes(18, &["Plains", "Betor, Ancestor's Voice"], &[]).yard(&["Scaled Wurm"]),
                takes(18, &["Plains", "Betor, Ancestor's Voice"], &[COLOSSUS])
                    .yard(&["Scaled Wurm"]),
                takes(18, &["Plains", "Axis of Mortality"], &[]).at(Moment::OpposingEnd),
                takes(1, &["Plains", "The Book of Vile Darkness"], &[]),
                takes(3, &["Plains", "Knight of the Ebon Legion"], &[]),
                takes(18, &["Plains", "Scourge of the Throne"], &[]).foes(&[12]),
                // P1 has the most life at every count, but that is only read in combat.
                takes(18, &["Plains", "Scourge of the Throne"], &[]),
                takes(18, &["Plains", "Enraged Revolutionary"], &[]).foes(&[12]),
                takes(18, &["Plains", "Cecil, Dark Knight"], &[]),
                takes(18, &["Plains", "Mirror Universe"], &[]).at(Moment::OpposingEnd),
                takes(
                    18,
                    &[
                        "Swamp",
                        "Swamp",
                        "Swamp",
                        "Swamp",
                        "Swamp",
                        "Swamp",
                        "Swamp",
                        "Swamp",
                        "The Darkhold",
                    ],
                    &[],
                )
                .at(Moment::OpposingEnd),
                takes(18, &["Swamp"], &["Death's Shadow"]).at(Moment::OpposingEnd),
                takes(
                    18,
                    &[
                        "Swamp", "Swamp", "Swamp", "Swamp", "Swamp", "Swamp", "Swamp",
                    ],
                    &["Repay in Kind"],
                )
                .at(Moment::OpposingEnd),
                takes(18, &["Plains", "Plains"], &["Avatar of Hope"]).at(Moment::OpposingEnd),
                // CR 119.5: what becomes of a life total they set is the same at any life.
                takes(5, &["Swamp", "Swamp", "Swamp"], &["Sorin Markov", COLOSSUS]),
                takes(3, &["Plains", "Eternity Vessel"], &[COLOSSUS]),
                // 6 leave the 13 life he asks for, but he is not in play yet when the loop starts.
                takes(
                    18,
                    &[
                        "Swamp", "Swamp", "Swamp", "Swamp", "Swamp", "Swamp", "Swamp", "Swamp",
                    ],
                    &["Jerren, Corrupted Bishop"],
                ),
            ]);
        }

        #[test]
        fn a_land_is_left_out_only_when_nothing_acts_on_it() {
            assert_counts(&[
                takes(
                    18,
                    &["Plains", "Lotus Cobra"],
                    &["Jungle Hollow", "Scaled Wurm"],
                ),
                takes(
                    18,
                    &["Plains", "Lotus Cobra"],
                    &["Port Town", "Scaled Wurm"],
                ),
                takes(
                    18,
                    &["Forest", "Murasa Ranger"],
                    &["Jungle Hollow", COLOSSUS],
                ),
                takes(18, &["Forest", "Murasa Ranger"], &["Forest", COLOSSUS]),
                takes(
                    18,
                    &["Plains", "Nissa, Resurgent Animist"],
                    &["Selesnya Guildgate", "Scaled Wurm"],
                ),
                takes(
                    2,
                    &["Plains", "Llanowar Elves"],
                    &["Selesnya Guildgate", COLOSSUS],
                ),
                takes(3, &["Plains"], &["Temple of Triumph", COLOSSUS]),
                takes(1, &[], &["Sacred Foundry", "Venerable Lammasu"]),
                // 1 pays for the Lammasu, but the land may be shown a Plains, a choice not made here.
                takes(18, &[], &["Port Town", "Plains", "Venerable Lammasu"]),
                // 6 pay for all, but the land comes in untapped only at 13 life, and what it pays for
                // then is not tried.
                takes(18, &["Plains"], &["Abandoned Campground", "Serra Angel"]),
                takes(
                    13,
                    &[],
                    &["Abandoned Campground", "Venerable Lammasu", COLOSSUS],
                )
                .life(15),
            ]);
        }

        #[test]
        fn an_ability_is_priced_at_the_targets_it_can_have() {
            assert_counts(&[
                takes(
                    6,
                    &[
                        "Plains",
                        "Fractal Harness",
                        "Grizzly Bears",
                        "Runeclaw Bear",
                    ],
                    &[COLOSSUS],
                ),
                takes(
                    5,
                    &["Plains", "Fractal Harness", "Grizzly Bears"],
                    &[COLOSSUS],
                ),
                takes(
                    6,
                    &["Plains", "Pin Collection", "Grizzly Bears", "Runeclaw Bear"],
                    &[COLOSSUS],
                ),
                takes(
                    5,
                    &["Plains", "Heartstone", "Battlefield Butcher"],
                    &[COLOSSUS],
                ),
                takes(
                    6,
                    &["Plains", "Battlefield Butcher"],
                    &["Heartstone", COLOSSUS],
                ),
                takes(6, &["Forest", "Rage Weaver"], &["Grizzly Bears", COLOSSUS]),
                takes(4, &["Plains", "Plains"], &["Ajani's Presence", COLOSSUS]),
                takes(5, &["Forest", "Grizzly Bears"], &["Rabid Bite", COLOSSUS]).against(TITAN),
                takes(
                    5,
                    &["Forest", "Grizzly Bears", "Runeclaw Bear"],
                    &["Rabid Bite", COLOSSUS],
                )
                .against(TITAN),
                takes(5, &["Forest", "Grizzly Bears"], &["Rabid Bite", COLOSSUS])
                    .against(&["Icefall Regent"]),
                takes(
                    5,
                    &["Forest", "Grizzly Bears", "Runeclaw Bear"],
                    &["Rabid Bite", COLOSSUS],
                )
                .against(&["Icefall Regent"]),
            ]);
        }

        #[test]
        fn what_an_opponent_asks_for_is_paid() {
            assert_counts(&[
                takes(4, &["Plains", "Plains"], &[COLOSSUS, "Lightning Greaves"])
                    .against(&["Damping Sphere"]),
                takes(4, &["Swamp", "Swamp", "Swamp"], &["Murder", COLOSSUS])
                    .against(&["Waterfall Aerialist"]),
                takes(5, &["Swamp", "Swamp"], &["Murder", COLOSSUS]).against(&["Icefall Regent"]),
                takes(2, &[], &["Meteor Golem"])
                    .against(&["Tolarian Terror"])
                    .life(5),
                takes(3, &["Plains"], &[COLOSSUS]).against(&["Rhystic Study"]),
                takes(4, &[], &[COLOSSUS]).against(&["Rhystic Study"]),
                takes(1, &["Plains", "Scrap Compactor"], &[]).against(TITAN),
                declines(&["Mountain", "Shivan Hellkite"], &[]).against(TITAN),
                takes(5, &["Mountain", "Shivan Hellkite"], &[COLOSSUS]).against(TITAN),
                // 3 pay for it, but the Hatchling can counter it.
                takes(18, &["Plains", "Plains"], &[COLOSSUS]).against(&["Spiketail Hatchling"]),
                // All of the mana pays for the spell but not for the tax, and P1 only draws.
                takes(2, &["Plains", "Plains"], &[COLOSSUS])
                    .against(&["Rhystic Study"])
                    .life(4),
                // 1 pays for the spell alone, but a tax that can't be paid gives the maximum.
                takes(2, &[], &[SCOUR]).against(&["Mystic Remora"]).life(4),
                takes(2, &["Mountain"], &["Heat Ray"])
                    .against(&["Rhystic Study", "Eldrazi Devastator"])
                    .life(4),
                // Here an X that can't pay the tax is no option.
                declines(&["Mountain"], &["Heat Ray"])
                    .against(TITAN)
                    .life(3),
            ]);
        }

        #[test]
        fn a_use_is_paid_once_unless_it_changes_something_again() {
            assert_counts(&[
                takes(4, &["Mountain", "Shivan Hellkite"], &[COLOSSUS]),
                takes(3, &["Plains", "Shivan Hellkite"], &[COLOSSUS]),
                takes(3, &["Swamp", "Dread Shade"], &[COLOSSUS]),
                takes(18, &["Plains", "Shield of the Ages"], &[COLOSSUS]),
                takes(18, &["Plains", "Soulbright Flamekin"], &[COLOSSUS]),
                // 3 pay for all, but a use that changes something a second time is taken to have no end.
                takes(
                    18,
                    &["Plains", "Soulbright Flamekin"],
                    &["Volcanic Hammer", "Lava Axe", "Inferno"],
                )
                .against(&["Asceticism"]),
                // Its cost never falls, but each repetition changes the Avatar.
                takes(
                    18,
                    &["Forest", "Forest", "Serra Avatar"],
                    &["Ghalta, Primal Hunger"],
                ),
            ]);
        }

        #[test]
        fn a_play_the_board_does_not_show_is_still_a_use() {
            assert_counts(&[
                takes(5, &["Plains", "Al-abara's Carpet"], &[COLOSSUS]),
                takes(4, &["Forest"], &["Summer Bloom", COLOSSUS]),
                takes(5, &["Plains", "Nog, Ambitious Cadet"], &[COLOSSUS]),
                takes(
                    1,
                    &[
                        "Island",
                        "Island",
                        "Dauntless River Marshal",
                        "Throne of the God-Pharaoh",
                    ],
                    &[],
                ),
                takes(5, &["Mountain", "Chainwhip Cyclops"], &[COLOSSUS]),
                takes(4, &["Mountain"], &["Drillworks Mole", COLOSSUS]).yard(&["Anger"]),
            ]);
        }

        #[test]
        fn what_a_card_makes_is_priced_with_it() {
            assert_counts(&[
                takes(5, &["Forest"], &["Galactic Wayfarer", COLOSSUS]),
                takes(4, &["Plains", "Necrotic Sliver"], &[COLOSSUS]),
                takes(3, &["Plains"], &["Murder", COLOSSUS]),
                takes(
                    4,
                    &["Plains"],
                    &["Doom Blade", "Talisman of Hierarchy", COLOSSUS],
                ),
                takes(3, &["Island"], &["Delver of Secrets", COLOSSUS]),
                takes(18, &["Plains"], &["Sculpting Steel"]).against(&["Staff of Domination"]),
                takes(2, &["Plains", "Yurlok of Scorch Thrash"], &[COLOSSUS]),
                takes(5, &["Plains", "Plains"], &[COLOSSUS])
                    .prepare(|run| companion(run, "Zirda, the Dawnwaker")),
                declines(&["Plains", "Plains"], &[])
                    .prepare(|run| companion(run, "Lurrus of the Dream-Den")),
            ]);
        }

        #[test]
        fn what_is_not_tried_in_full_takes_the_maximum() {
            assert_counts(&[
                takes(18, &["Swamp"], &[COLOSSUS, "Demonic Tutor"]),
                // 4 pay for both, but a kicker is a choice not made here.
                takes(18, &["Plains", "Plains"], &["Prison Barricade", COLOSSUS])
                    .against(&["Grizzly Bears"]),
                // 4 pay for both, but the Stormtamer can counter the Murder.
                takes(18, &["Swamp", "Swamp"], &["Murder", COLOSSUS])
                    .against(&["Siren Stormtamer"]),
                // 3 pay for it, but the Altar makes mana only when its controller chooses to.
                takes(
                    18,
                    &["Plains", "Ashnod's Altar", "Grizzly Bears"],
                    &[COLOSSUS],
                ),
                // 4 pay for both, but the parser reads no effect in the Horn.
                takes(18, &["Plains", "Horn of Deafening"], &[COLOSSUS]),
                takes(18, &["Mishra's Workshop"], &[COLOSSUS]).prepare(tap_workshop),
                // 1, 3, 2 and 3 pay for a spell and a copy of it, but a response to it isn't tried
                // here.
                takes(18, &["Island", "Island"], &[SCOUR, "Twincast"])
                    .against(&["Serra Angel", "Wurmcoil Engine"]),
                takes(18, &["Lithoform Engine"], &["Wurmcoil Engine"]),
                takes(18, &["Plains", "Strionic Resonator"], &["Meteor Golem"])
                    .against(&["Serra Angel", "Wurmcoil Engine"]),
                takes(18, &["Mountain", "Mountain"], &[SCOUR, "Radiate"])
                    .against(&["Serra Angel", "Wurmcoil Engine"]),
                // 1 pays for the Angel and the Signet, which the Bears are then exchanged for.
                takes(
                    18,
                    &["Plains", "Plains", "Island", "Island"],
                    &["Baneslayer Angel", "Rakdos Signet", "Sudden Substitution"],
                )
                .against(&["Grizzly Bears", "Sol Ring", "Glorious Anthem"]),
                // The Wall comes first and takes the Mountains that could pay for the flashback.
                takes(18, &["Mountain", "Mountain"], &["Wall of Stone", SCOUR])
                    .yard(&["Increasing Vengeance"])
                    .against(&["Serra Angel", "Wurmcoil Engine"]),
                // The same as with Twincast in hand.
                takes(
                    18,
                    &["Island", "Island", "Future Sight"],
                    &[SCOUR, "Twincast"],
                )
                .against(&["Serra Angel", "Wurmcoil Engine"])
                .prepare(twincast_to_library),
                // It has a target from 8 life on.
                takes(18, &["Plains"], &["Blazing Hope"]).against(&["Eldrazi Devastator"]),
                // It can exile P0's Colossus at once, and the Devastator after 2.
                takes(9, &["Plains", COLOSSUS], &["Blazing Hope"])
                    .against(&["Eldrazi Devastator"])
                    .life(11),
                takes(6, &["Plains"], &["Blazing Hope", COLOSSUS])
                    .against(&["Eldrazi Devastator"])
                    .life(8),
                // 8 pay for all, but trying them takes more than the work one offer may cost.
                takes(
                    18,
                    &["Mountain", "Mountain", "Mountain"],
                    &[
                        "Mountain",
                        "Mountain",
                        "Shivan Dragon",
                        "Hill Giant",
                        "Lightning Bolt",
                        "Flame Slash",
                        "Volcanic Hammer",
                        "Ghost-Lit Raider",
                        COLOSSUS,
                    ],
                )
                .against(&["Grizzly Bears", "Grizzly Bears"]),
            ]);
        }

        #[test]
        fn a_response_of_no_use_or_without_mana_changes_no_price() {
            assert_counts(&[
                declines(&["Island", "Island"], &[SCOUR, "Counterspell"])
                    .against(&["Serra Angel", "Wurmcoil Engine"]),
                declines(&["Island", "Island"], &[SCOUR, "Redirect"])
                    .against(&["Serra Angel", "Wurmcoil Engine"]),
                // It returns the Shaman with an empty stack, and that is all it is used for.
                takes(1, &["Island", "Island"], &[SCOUR, "Unsubstantiate"])
                    .against(&["Serra Angel", "Wurmcoil Engine"]),
                declines(&["Plains", "Lithoform Engine"], &[]),
                takes(2, &["Island", "Island"], &["Twincast", COLOSSUS]),
                // No count pays for the copy as well.
                takes(1, &["Lithoform Engine"], &["Wurmcoil Engine"]).life(4),
                takes(1, &["Island"], &[SCOUR, "Twincast"])
                    .against(&["Serra Angel", "Wurmcoil Engine"]),
                declines(&["Island", "Island"], &[SCOUR, "Commandeer"])
                    .against(&["Serra Angel", "Wurmcoil Engine"]),
                // It needs none. The Trap is priced without a target; the row is for its effect.
                takes(2, &["Island", "Island"], &[SCOUR, "Mindbreak Trap"])
                    .against(&["Serra Angel", "Wurmcoil Engine"]),
                takes(1, &["Plains"], &[SCOUR, "Twincast"])
                    .against(&["Serra Angel", "Wurmcoil Engine"]),
                // P1 could copy it.
                takes(1, &["Plains"], &[SCOUR, "Twincast"])
                    .against(&["Serra Angel", "Wurmcoil Engine", "Island", "Island"])
                    .prepare(p1_draws_twincast),
            ]);
        }

        /// The search looks at each repetition, and again after each land.
        #[test]
        fn the_search_for_a_win_is_part_of_the_work() {
            assert_counts(&[
                takes(60, &["Mountain"], &["Blaze", "Plains"])
                    .life(130)
                    .foes(&[126]),
                // 60 win here too, but looking for them costs more than one offer may.
                takes(
                    128,
                    &["Mountain"],
                    &[
                        "Plains",
                        "Island",
                        "Swamp",
                        "Forest",
                        "Wastes",
                        "Temple of Triumph",
                        "Blaze",
                        "Fireball",
                        "Banefire",
                        "Devil's Play",
                        "Lightning Bolt",
                        "Lava Axe",
                        "Volcanic Hammer",
                    ],
                )
                .life(130)
                .foes(&[126]),
            ]);
        }

        /// Wherever the work runs out, the search for a win included, the engine lists and plays
        /// nothing more, and the offer gets its maximum.
        #[test]
        fn nothing_is_listed_or_played_once_the_work_is_out() {
            // Gisela halves P0's damage, so what seems to win is played out at many counts, and
            // doubles the Shaman's.
            let hand = &["Blaze", "Fireball", "Devil's Play"];
            let row = takes(8, &["Mountain"], hand).life(40).foes(&[10]);
            let offer = row.against(&["Gisela, Blade of Goldnight"]).offer();
            let mut ran_out = 0;
            let found = (0..).step_by(300).find_map(|most| {
                let work = Work::new(most);
                perf_counters::reset();
                let count = priced_within(&work, &offer, P0, 18);
                match work.made_when_out() {
                    Some(made) => {
                        assert_eq!(perf_counters::snapshot(), made, "with {most} of work");
                        assert_eq!(count, Some(18), "with {most} of work");
                        ran_out += 1;
                        None
                    }
                    None => count,
                }
            });
            assert_eq!(found, Some(8));
            // Without the plays of the search for a win, it would be half as often.
            assert!(ran_out > 15, "{ran_out}");
        }

        /// Whether a fight is a bad one is found by playing it out on copies for each pair of
        /// creatures, and the work can run out between any two of them.
        #[test]
        fn the_work_can_run_out_while_a_fight_is_judged() {
            // The Shaman and the Wurm survive a fight with each of P0's, and kill it.
            let row = takes(
                4,
                &["Forest", "Grizzly Bears", "Glory Seeker"],
                &["Prey Upon"],
            );
            let offer = row.life(6).against(&["Craw Wurm"]).offer();
            let copies = |most: u64| {
                let work = Work::new(most);
                perf_counters::reset();
                assert_eq!(priced_within(&work, &offer, P0, 4), Some(4), "{most}");
                let made = work.made_when_out()?;
                assert_eq!(perf_counters::snapshot(), made, "with {most} of work");
                Some(made.state_clone_for_legality)
            };
            let made: Vec<_> = (0..1500).step_by(30).map_while(copies).collect();
            let most_at_once = made.windows(2).map(|two| two[1] - two[0]).max();
            assert!(made.last() > Some(&20), "{made:?}");
            assert!(most_at_once < Some(8), "{made:?}");
        }

        #[test]
        fn a_loop_of_many_repetitions_is_priced() {
            assert_counts(&[
                takes(
                    1,
                    &["Plains"],
                    &[
                        "Savannah Lions",
                        "Venerable Lammasu",
                        "Siege Mastodon",
                        "Elite Vanguard",
                        "Glory Seeker",
                        "Serra Angel",
                        "Angelic Wall",
                    ],
                )
                .life(1000),
                takes(6, &["Plains", "Scrap Compactor"], &[COLOSSUS]).life(100),
                // 248 make X 499, but it comes past the last repetition performed.
                takes(998, &["Mountain"], &["Devil's Play", SCOUR])
                    .life(1000)
                    .foes(&[500]),
            ]);
        }

        #[test]
        fn a_loop_in_a_game_of_four_is_priced() {
            assert_counts(&[
                declines(
                    &["Mountain", "Mountain", "Mountain", "Scrap Compactor"],
                    &[],
                )
                .against(&["Grizzly Bears", "Grizzly Bears"])
                .life(40)
                .foes(&[40, 40, 40]),
                takes(
                    5,
                    &["Mountain", "Mountain", "Mountain", "Scrap Compactor"],
                    &[COLOSSUS],
                )
                .against(&["Grizzly Bears", "Grizzly Bears"])
                .life(40)
                .foes(&[40, 40, 40]),
                // 17 leave the least life, but which two of four players exchange can't be told.
                takes(18, &["Plains", "Soul Conduit"], &[]).foes(&[17, 20, 20]),
            ]);
        }

        /// CR 500.5: Upwelling keeps the mana for a later use, and what is below the offer on the
        /// stack may be what the mana is for.
        #[test]
        fn a_mana_loop_offer_outside_the_rule_keeps_its_count() {
            assert_counts(&[
                takes(18, &["Mountain", "Mountain"], &["Blaze"]).at(Moment::OverBolt),
                takes(18, &["Mountain", "Upwelling"], &["Blaze"]).at(Moment::Upkeep),
                declines(&["Mountain"], &["Blaze"]).at(Moment::Upkeep),
            ]);
        }

        #[test]
        fn x_is_the_least_that_does_what_the_greatest_does() {
            const TWO: Cards = &["Mountain", "Mountain"];
            assert_counts(&[
                takes(2, &["Plains", "Mountain"], &["Blaze"]).against(WALL),
                takes(7, &["Plains", "Mountain"], &["Blaze", COLOSSUS]).against(WALL),
                takes(1, &["Mountain"], &["Torch Breath"]).against(&["Ugin, the Spirit Dragon"]),
                takes(4, TWO, &["Rolling Thunder"]).against(WALL),
                // 4 kill the Shaman, but P1 can take them all.
                takes(7, &["Mountain"], &["Blaze"]).life(9),
                // The same, where the target is chosen after X.
                takes(7, &["Mountain", "Forest"], &["Worldsoul's Rage"]).life(9),
                // 8 would win but for the Angel.
                takes(18, &["Mountain"], &["Blaze"]).against(&["Platinum Angel"]),
                takes(8, &["Mountain", "Forest"], &["Worldsoul's Rage"])
                    .against(&["Platinum Angel"]),
                // 18 kill P1, which leaves its permanents as they were.
                takes(18, &["Mountain"], &["Fall of the Titans"]).life(40),
                // 5 kill the Shaman, but 9 the Devastator.
                takes(2, TWO, &["Rolling Thunder"]).against(WALL).life(4),
                // All the mana kills P1 as 20 of it do, and leaves nothing for the Study.
                takes(8, &["Mountain"], &["Blaze"]).against(&["Rhystic Study"]),
                // The same, where 7 would pay for the 20 but not for the Study.
                takes(8, TWO, &["Blaze"]).against(&["Rhystic Study"]),
                // X = 8 takes the Devastator, but leaves too little for the Remora.
                takes(2, &["Island", "Island"], &["Entrancing Melody"])
                    .against(&["Mystic Remora", "Eldrazi Devastator"])
                    .life(4),
                // Its trigger takes the Shaman, for which the mana of one round is enough.
                declines(&["Island", "Island"], &["Extraordinary Journey"]),
            ]);
        }

        #[test]
        fn x_is_the_least_for_a_spell_that_does_more_from_ten_on() {
            assert_counts(&[
                // It takes three of the four, the Devastator only from 9 on.
                takes(2, &["Swamp", "Swamp"], &["Finale of Eternity"])
                    .against(&["Llanowar Elves", "Llanowar Elves", "Eldrazi Devastator"])
                    .life(4),
                // From X = 10 on creature cards would come back, but there are none.
                takes(2, &["Swamp", "Swamp"], &["Finale of Eternity"])
                    .against(&["Eldrazi Devastator"])
                    .life(6),
                takes(3, &["Swamp", "Swamp"], &["Finale of Eternity"])
                    .against(&["Rhystic Study", "Eldrazi Devastator"])
                    .life(6),
                takes(3, &["Swamp", "Swamp"], &["Finale of Eternity"])
                    .against(&["Eldrazi Devastator"])
                    .yard(&["Grizzly Bears"])
                    .life(6),
                // X = 9 takes the Devastator too, but leaves nothing for the Study.
                takes(2, &["Swamp", "Swamp"], &["Finale of Eternity"])
                    .against(&["Rhystic Study", "Eldrazi Devastator"])
                    .life(4),
                // X = 10 returns the Wurm too, but leaves nothing for the Study.
                takes(2, &["Swamp", "Swamp", "Swamp"], &["Finale of Eternity"])
                    .against(&["Rhystic Study"])
                    .yard(&["Scaled Wurm"])
                    .life(4),
                // Here an X that leaves nothing for the tax is no option.
                takes(2, &["Swamp", "Swamp"], &["Finale of Eternity"])
                    .against(TITAN)
                    .life(5),
            ]);
        }

        #[test]
        fn x_is_priced_by_what_it_makes_and_whom_it_takes_out() {
            assert_counts(&[
                // Every further X makes a Goblin.
                takes(18, &["Mountain", "Mountain"], &["Goblin Negotiation"]).against(WALL),
                takes(2, &["Mountain"], &["Subterranean Tremors"]),
                // CR 800.4a: the player it takes out takes its library along.
                takes(11, &["Mountain"], &["Blaze", SCOUR])
                    .life(1000)
                    .foes(&[20; 3]),
            ]);
        }

        #[test]
        fn an_x_that_has_to_match_or_be_paid_for_is_the_greatest_that_can() {
            assert_counts(&[
                takes(4, &["Plains", "Droning Bureaucrats"], &[COLOSSUS]),
                takes(7, &["Plains", "Droning Bureaucrats"], &[COLOSSUS])
                    .against(&["Eldrazi Devastator"]),
                takes(5, &["Swamp"], &["Disembowel", COLOSSUS]),
                declines(&["Mountain"], &["Heat Ray"]),
                takes(2, &["Mountain"], &["Heat Ray"]).against(TITAN),
                takes(18, &["Mountain"], &["Heat Ray"]).against(&["Sedgemoor Witch"]),
            ]);
        }
    }

    /// Boards of real cards on which the AI takes a loop and is asked about it again. One session
    /// per game; the AI answers every offer, and each "may" is checked against the policy.
    mod taken_loops {
        use super::*;
        use crate::search::choose_action_with_session;
        use crate::test_support::shared_integration_card_db;
        use engine::ai_support::legal_actions;
        use engine::analysis::loop_check::ShortcutResponse;
        use engine::game::effects::attach::attach_to;
        use engine::game::scenario::{GameRunner, GameScenario};
        use engine::game::scenario_db::GameScenarioDbExt;
        use engine::types::ability::{AbilityKind, Effect};
        use engine::types::game_state::{CastPaymentMode, LoopDetectionMode, ManaChoice};
        use engine::types::mana::ManaType;
        use engine::types::phase::Phase;
        use std::collections::HashMap;
        use std::sync::Arc;
        use Zone::{Battlefield, Hand};

        type Cards<'a> = &'a [(&'static str, Zone, usize)];
        /// How much the hand-played seats want an action; the first of the best is played.
        type Wish<'a> = &'a dyn Fn(&GameState, &GameAction) -> i32;

        const TAKEN_ONCE: [&str; 4] = ["take", "yes", "decline", "no"];
        const TAKEN_AGAIN: [&str; 5] = ["yes", "take", "yes", "decline", "no"];
        const LEFT_ALONE: [&str; 3] = ["yes", "decline", "no"];

        struct Game {
            run: GameRunner,
            ai: Arc<AiSession>,
            ids: HashMap<(PlayerId, &'static str), Vec<ObjectId>>,
            /// What an unbounded offer's count is cut to, so that a take is short.
            count: Option<u32>,
        }

        impl Game {
            /// P0's main phase with `seats[n]`'s cards for player `n`.
            fn new(seats: &[Cards]) -> Self {
                let db = shared_integration_card_db();
                let mut scenario = GameScenario::new_n_player(seats.len() as u8, 7);
                scenario.at_phase(Phase::PreCombatMain);
                let mut ids = HashMap::<_, Vec<_>>::new();
                for (seat, cards) in (0..).map(PlayerId).zip(seats) {
                    scenario.with_library_top(seat, &["Swamp"; 12]);
                    for &(name, zone, copies) in *cards {
                        let mut add = || scenario.add_real_card(seat, name, zone, db);
                        ids.entry((seat, name))
                            .or_default()
                            .extend((0..copies).map(|_| add()));
                    }
                }
                let mut run = scenario.build();
                run.state_mut().loop_detection = LoopDetectionMode::Interactive;
                Self {
                    ai: AiSession::arc_from_game(run.state()),
                    run,
                    ids,
                    count: Some(3),
                }
            }

            fn id(&self, name: &'static str) -> ObjectId {
                self.ids[&(P0, name)][0]
            }

            fn foe(&self, name: &'static str) -> ObjectId {
                self.ids[&(P1, name)][0]
            }

            fn state(&self) -> &GameState {
                self.run.state()
            }

            fn named(&self, name: &str) -> Vec<ObjectId> {
                let state = self.state();
                (state.battlefield.iter().copied())
                    .filter(|id| state.objects[id].name == name)
                    .collect()
            }

            fn attach(&mut self, attachment: ObjectId, host: ObjectId) {
                attach_to(self.run.state_mut(), attachment, host);
            }

            fn act(&mut self, action: GameAction) {
                self.run.act(action).expect("a legal action");
            }

            fn cast(&mut self, id: ObjectId) {
                self.act(GameAction::CastSpell {
                    object_id: id,
                    card_id: self.state().objects[&id].card_id,
                    targets: vec![],
                    payment_mode: CastPaymentMode::Auto,
                });
            }

            fn activate(&mut self, id: ObjectId, ability_index: usize) {
                self.act(GameAction::ActivateAbility {
                    source_id: id,
                    ability_index,
                    payment_mode: CastPaymentMode::Auto,
                });
            }

            fn answer(&mut self, wish: Wish) {
                let state = self.state();
                let best = (legal_actions(state).into_iter())
                    .filter(|action| {
                        use GameAction::{CancelCast, Concede, PassPriority};
                        !matches!(action, PassPriority | CancelCast | Concede { .. })
                    })
                    .rev()
                    .max_by_key(|action| wish(state, action));
                self.act(best.unwrap_or(GameAction::PassPriority));
            }

            /// Plays by hand until `stop`, an empty stack or the end of the game.
            fn until(&mut self, wish: Wish, stop: impl Fn(&GameState) -> bool) {
                for _ in 0..300 {
                    match &self.state().waiting_for {
                        _ if stop(self.state()) => return,
                        WaitingFor::GameOver { .. } => return,
                        WaitingFor::Priority { .. } if self.state().stack.is_empty() => return,
                        WaitingFor::Priority { .. } => {
                            self.run.pass_holding_team().expect("passing priority");
                        }
                        _ => self.answer(wish),
                    }
                }
                panic!("the play does not stop");
            }

            fn reach_offer(&mut self, wish: Wish) {
                self.until(wish, is_offer);
                assert!(is_offer(self.state()));
            }

            /// Passes until P0 may act above something on the stack.
            fn reach_response(&mut self, wish: Wish) {
                let ours = WaitingFor::Priority { player: P0 };
                self.until(wish, |state| state.waiting_for == ours);
                assert!(!self.state().stack.is_empty());
            }

            /// P1 casts `spell` with the next priority it gets, choosing by `choose`.
            fn foe_casts(&mut self, spell: &'static str, wish: Wish, choose: Wish) {
                loop {
                    match &self.state().waiting_for {
                        WaitingFor::Priority { player } if *player == P1 => break,
                        WaitingFor::Priority { .. } => self.act(GameAction::PassPriority),
                        _ => self.answer(wish),
                    }
                }
                self.cast(self.foe(spell));
                while !matches!(self.state().waiting_for, WaitingFor::Priority { .. }) {
                    self.answer(choose);
                }
            }

            /// Passes and attacks with nothing until `stop` or the end of the game.
            fn pass_until(&mut self, stop: impl Fn(&GameState) -> bool) {
                for _ in 0..200 {
                    match &self.state().waiting_for {
                        _ if stop(self.state()) => return,
                        WaitingFor::GameOver { .. } => return,
                        WaitingFor::Priority { .. } => self.act(GameAction::PassPriority),
                        WaitingFor::DeclareAttackers { .. } => {
                            self.run.declare_attackers(&[]).expect("no attackers");
                        }
                        _ => self.answer(&no),
                    }
                }
                panic!("the turn does not come");
            }

            /// Casts `id` from hand or activates its first ability, giving up `victim` for its cost.
            fn spend(&mut self, id: ObjectId, victim: ObjectId, target: Option<ObjectId>) {
                let index = (self.state().objects[&id].abilities.iter())
                    .position(|ability| ability.kind == AbilityKind::Activated);
                match index {
                    Some(index) => self.activate(id, index),
                    None => self.cast(id),
                }
                while !matches!(
                    self.state().waiting_for,
                    WaitingFor::Priority { .. } | WaitingFor::LoopShortcut { .. }
                ) {
                    self.answer(&|_, action| match action {
                        GameAction::SelectCards { cards } => i32::from(*cards == [victim]),
                        action => i32::from(aims_at(action).is_some() && aims_at(action) == target),
                    });
                }
            }

            /// Whether the policy rejects `action` as a repetition of a loop the AI took.
            fn rejects(&self, action: GameAction) -> bool {
                let candidate = CandidateAction {
                    action,
                    ..declare(IterationCount::Fixed(1))
                };
                let verdict = verdict_in(&self.ai, self.state(), &candidate);
                kind_of(&verdict) == "loop_shortcut_repeats_a_taken_loop"
            }

            /// Plays by hand to the next offer or "may" of `asked`, and applies the AI's answer: at
            /// an offer its own, at a "may" its "no", or a "yes" when the policy lets it say yes.
            fn ask(&mut self, wish: Wish, asked: &[ObjectId]) -> Option<&'static str> {
                self.until(wish, |state| match &state.waiting_for {
                    WaitingFor::LoopShortcut { .. } => true,
                    WaitingFor::OptionalEffectChoice { source_id, .. } => asked.contains(source_id),
                    _ => false,
                });
                let unbounded = is_unbounded(self.state());
                let count = match &mut self.run.state_mut().waiting_for {
                    WaitingFor::LoopShortcut { schema, .. } => {
                        if let (true, Some(count)) = (unbounded, self.count) {
                            schema.iteration_count = IterationCount::Fixed(count);
                        }
                        Some(schema.iteration_count.clone())
                    }
                    WaitingFor::OptionalEffectChoice { .. } => None,
                    _ => return None,
                };
                assert_eq!(self.state().waiting_for.acting_player(), Some(P0));
                let yes = GameAction::DecideOptionalEffect { accept: true };
                let rejected = self.rejects(match &count {
                    Some(count) => declare(count.clone()).action,
                    None => yes.clone(),
                });
                if count.is_none() && !rejected {
                    self.act(yes);
                    return Some("yes");
                }
                let answer = choose_action_with_session(
                    self.state(),
                    P0,
                    &create_config(AiDifficulty::VeryEasy, Platform::Native),
                    &mut SmallRng::seed_from_u64(1),
                    &self.ai,
                )
                .expect("an answer");
                let said = match &answer {
                    GameAction::DeclareShortcut { count: taken, .. } => {
                        assert!(!unbounded || Some(taken) == count.as_ref(), "{taken:?}");
                        "take"
                    }
                    GameAction::DeclineShortcut => "decline",
                    GameAction::DecideOptionalEffect { accept: false } => "no",
                    other => panic!("{other:?}"),
                };
                assert_eq!(rejected, said != "take", "{said} is the policy's answer");
                self.act(answer);
                while let WaitingFor::RespondToShortcut { .. } = self.state().waiting_for {
                    let response = ShortcutResponse::Accept;
                    self.act(GameAction::RespondToShortcut { response });
                }
                Some(said)
            }

            /// The answers until the stack is empty or the game is over; more than eight is a loop
            /// that does not stop.
            fn play_on(&mut self, wish: Wish, asked: &[ObjectId]) -> Vec<&'static str> {
                (std::iter::from_fn(|| self.ask(wish, asked)).take(9)).collect()
            }

            fn offer_has_source(&self, name: &'static str) -> bool {
                certificate_of(self.state())
                    .period_objects
                    .sources
                    .contains(&self.id(name))
            }

            fn won(&self) -> bool {
                self.state().waiting_for == WaitingFor::GameOver { winner: Some(P0) }
            }
        }

        fn is_offer(state: &GameState) -> bool {
            matches!(state.waiting_for, WaitingFor::LoopShortcut { .. })
        }

        fn is_unbounded(state: &GameState) -> bool {
            is_offer(state)
                && (certificate_of(state).per_cycle.as_ref())
                    .is_some_and(|signature| signature.bounding().is_none())
        }

        fn aims_at(action: &GameAction) -> Option<ObjectId> {
            match action {
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(id)),
                } => Some(*id),
                _ => None,
            }
        }

        fn no(_: &GameState, action: &GameAction) -> i32 {
            i32::from(*action == GameAction::DecideOptionalEffect { accept: false })
        }

        /// Yes to every "may", and every target from `aim`.
        fn yes(aim: &[ObjectId]) -> impl Fn(&GameState, &GameAction) -> i32 {
            let aim = aim.to_vec();
            move |_, action| match action {
                GameAction::DecideOptionalEffect { accept: true } => 1,
                action => i32::from(aims_at(action).is_some_and(|id| aim.contains(&id))),
            }
        }

        /// Yes to every "may", and each source's trigger at its own target.
        fn aimed(aims: &[(ObjectId, ObjectId)]) -> impl Fn(&GameState, &GameAction) -> i32 {
            let aims = aims.to_vec();
            move |state, action| match (&state.waiting_for, aims_at(action)) {
                (
                    WaitingFor::TriggerTargetSelection {
                        source_id: Some(from),
                        ..
                    },
                    Some(id),
                ) => i32::from(aims.contains(&(*from, id))),
                _ => yes(&[])(state, action),
            }
        }

        /// `wish`, with `source`'s trigger on top of those that trigger with it, and `accept` for
        /// its "may".
        fn on_top(
            source: ObjectId,
            accept: bool,
            wish: impl Fn(&GameState, &GameAction) -> i32,
        ) -> impl Fn(&GameState, &GameAction) -> i32 {
            move |state, action| match (&state.waiting_for, action) {
                (
                    WaitingFor::OrderTriggers { triggers, .. },
                    GameAction::OrderTriggers { order },
                ) => i32::from(order.last().map(|at| triggers[*at].source_id) == Some(source)),
                (
                    WaitingFor::OptionalEffectChoice { source_id, .. },
                    GameAction::DecideOptionalEffect { accept: said },
                ) if *source_id == source => i32::from(*said == accept),
                _ => wish(state, action),
            }
        }

        /// Every counter goes on `fed`, and only `oak` makes Squirrels.
        fn feeding(oak: ObjectId, fed: ObjectId) -> impl Fn(&GameState, &GameAction) -> i32 {
            on_top(oak, true, move |state: &GameState, action: &GameAction| {
                i32::from(aims_at(action) == Some(fed)) + no(state, action)
            })
        }

        /// Scurry Oak + Ivy Lane Denizen at their first offer, a second Oak beside them, with
        /// `p0` and `p1` in play or in hand; and the Oak the loop feeds.
        fn oaks(p0: Cards, p1: Cards) -> (Game, ObjectId) {
            let cards = [
                &[
                    ("Ivy Lane Denizen", Battlefield, 1),
                    ("Scurry Oak", Hand, 2),
                    ("Forest", Battlefield, 14),
                ][..],
                p0,
            ];
            let mut game = Game::new(&[&cards.concat(), p1]);
            let [fed, other, ..] = game.ids[&(P0, "Scurry Oak")][..] else {
                unreachable!()
            };
            game.cast(fed);
            game.until(&no, is_offer);
            game.cast(other);
            game.reach_offer(&yes(&[fed]));
            (game, fed)
        }

        /// P1's Essence Warden gains life for each Squirrel; that life is not P0's to hold.
        #[test]
        fn a_loop_taken_in_full_is_declined_until_its_count_is_higher() {
            let (mut game, oak) = oaks(&[], &[("Essence Warden", Battlefield, 1)]);
            let wish = yes(&[oak]);
            assert_eq!(game.ask(&wish, &[oak]), Some("take"));
            game.run.state_mut().players[1].life = 10;
            for expected in ["yes", "decline"] {
                assert_eq!(game.ask(&wish, &[oak]), Some(expected));
            }
            game.count = Some(4);
            game.reach_offer(&wish);
            assert_eq!(game.ask(&wish, &[oak]), Some("take"));
        }

        /// Basalt Monolith + Power Artifact, at the count the engine offers.
        #[test]
        fn a_mana_loop_is_taken_again_only_once_its_mana_is_spent() {
            let mut game = Game::new(&[
                &[
                    ("Basalt Monolith", Battlefield, 1),
                    ("Power Artifact", Battlefield, 1),
                    ("Darksteel Colossus", Hand, 1),
                ],
                &[],
            ]);
            game.count = None;
            let monolith = game.id("Basalt Monolith");
            game.attach(game.id("Power Artifact"), monolith);
            let marks = [ResourceAxis::Mana(P0, ManaType::Colorless)];
            game.run.state_mut().mark_unbounded_loop(P0, &marks, &[]);
            for expected in ["take", "decline", "decline"] {
                run_monolith_to_offer(&mut game);
                assert_eq!(game.ask(&no, &[]), Some(expected));
            }
            game.cast(game.id("Darksteel Colossus"));
            game.until(&no, is_offer);
            run_monolith_to_offer(&mut game);
            assert_eq!(game.ask(&no, &[]), Some("take"));
        }

        /// Taps and untaps P0's Basalt Monolith in turn until the loop is offered.
        fn run_monolith_to_offer(game: &mut Game) {
            let monolith = game.id("Basalt Monolith");
            while !is_offer(game.state()) {
                let makes_mana = !game.state().objects[&monolith].tapped;
                let ability = activated_ability(game.state(), monolith, makes_mana);
                game.activate(monolith, ability);
                game.until(&no, is_offer);
                if game.state().waiting_for == (WaitingFor::Priority { player: P1 }) {
                    game.act(GameAction::PassPriority);
                }
            }
        }

        /// CR 733.2a: Burning-Tree Shaman's damage bounds each take, and each is priced at the
        /// cards P0 holds: {11}, then {11} and {7}, with the Monolith and the Plains paying {4}.
        #[test]
        fn a_mana_loop_taken_at_its_price_is_taken_again_for_a_new_card() {
            let mut game = Game::new(&[
                &[
                    ("Basalt Monolith", Battlefield, 1),
                    ("Power Artifact", Battlefield, 1),
                    ("Plains", Battlefield, 1),
                    ("Darksteel Colossus", Hand, 1),
                    ("Scour from Existence", Zone::Exile, 1),
                ],
                &[("Burning-Tree Shaman", Battlefield, 1)],
            ]);
            game.count = None;
            game.attach(game.id("Power Artifact"), game.id("Basalt Monolith"));
            let scour = game.id("Scour from Existence");
            let held = |game: &Game| {
                let player = &game.state().players[0];
                (player.mana_pool.total(), player.life)
            };
            run_monolith_to_offer(&mut game);
            assert_eq!(held(&game), (2, 19));
            assert_eq!(game.ask(&no, &[]), Some("take"));
            assert_eq!(held(&game), (8, 16));
            engine::game::zones::move_to_zone(game.run.state_mut(), scour, Hand, &mut Vec::new());
            run_monolith_to_offer(&mut game);
            assert_eq!(game.ask(&no, &[]), Some("take"));
            assert_eq!(held(&game), (14, 13));
        }

        /// P0's Monolith loop with `cards` beside it and `theirs` opposite, taken once.
        fn monolith_taken(cards: Cards, theirs: Cards) -> Game {
            monolith_taken_after(|_| {}, cards, theirs)
        }

        /// The same, begun once `prepare` has changed the game.
        fn monolith_taken_after(prepare: fn(&mut GameState), cards: Cards, theirs: Cards) -> Game {
            let own = [
                &[
                    ("Basalt Monolith", Battlefield, 1),
                    ("Power Artifact", Battlefield, 1),
                ][..],
                cards,
            ];
            let foes = [&[("Burning-Tree Shaman", Battlefield, 1)][..], theirs];
            let mut game = Game::new(&[&own.concat(), &foes.concat()]);
            game.count = None;
            game.attach(game.id("Power Artifact"), game.id("Basalt Monolith"));
            prepare(game.run.state_mut());
            run_monolith_to_offer(&mut game);
            assert_eq!(game.ask(&no, &[]), Some("take"));
            game
        }

        /// CR 614.10a: Felidar Sovereign asks for its life total at an upkeep that Eon Hub skips.
        #[test]
        fn a_win_at_a_skipped_upkeep_comes_once_the_skip_is_gone() {
            for casts_scour in [true, false] {
                let mut game = monolith_taken_after(
                    |state| {
                        state.players[0].life = 60;
                        state.active_player = P1;
                        state.phase = Phase::End;
                    },
                    &[
                        ("Plains", Battlefield, 1),
                        ("Felidar Sovereign", Battlefield, 1),
                        ("Scour from Existence", Hand, 1),
                    ],
                    &[("Eon Hub", Battlefield, 1)],
                );
                let hub = game.foe("Eon Hub");
                if casts_scour {
                    let ours = WaitingFor::Priority { player: P0 };
                    game.pass_until(|state| state.waiting_for == ours);
                    game.cast(game.id("Scour from Existence"));
                    game.until(&yes(&[hub]), |_| false);
                }
                assert_eq!(game.named("Eon Hub").is_empty(), casts_scour);
                let turn = game.state().turn_number;
                game.pass_until(|state| state.turn_number == turn + 2);
                assert_eq!(game.won(), casts_scour);
            }
        }

        /// Casts Finale of Eternity for `x` at as many of P1's creatures as it can, asked once by
        /// `theirs` for a tax that it `pays` or not, and returns what not paying it would do.
        fn finale_asked_to_pay(theirs: &'static str, x: u32, pays: bool) -> (Game, Effect) {
            let mut game = monolith_taken_after(
                |state| state.players[0].life = 4,
                &[("Swamp", Battlefield, 2), ("Finale of Eternity", Hand, 1)],
                &[
                    (theirs, Battlefield, 1),
                    ("Eldrazi Devastator", Battlefield, 1),
                ],
            );
            game.cast(game.id("Finale of Eternity"));
            let ours = WaitingFor::Priority { player: P0 };
            let mut asked = Vec::new();
            while game.state().waiting_for != ours || !game.state().stack.is_empty() {
                let action = match &game.state().waiting_for {
                    WaitingFor::ChooseXValue { .. } => GameAction::ChooseX { value: x },
                    WaitingFor::UnlessPayment {
                        player: P0,
                        pending_effect,
                        ..
                    } => {
                        asked.push(pending_effect.effect.clone());
                        GameAction::PayUnlessCost { pay: pays }
                    }
                    WaitingFor::Priority { .. } => GameAction::PassPriority,
                    _ => {
                        game.answer(&|_, action| match action {
                            GameAction::DecideOptionalEffect { accept: true } => 1,
                            action => i32::from(aims_at(action).is_some()),
                        });
                        continue;
                    }
                };
                game.act(action);
            }
            let finale = &game.state().objects[&game.id("Finale of Eternity")];
            assert_eq!(finale.zone, Zone::Graveyard);
            assert_eq!(asked.len(), 1);
            (game, asked.remove(0))
        }

        #[test]
        fn a_refused_tax_lets_the_opponent_draw() {
            let (game, unless) = finale_asked_to_pay("Rhystic Study", 9, false);
            assert!(matches!(unless, Effect::Draw { .. }), "{unless:?}");
            assert_eq!(game.state().players[1].hand.len(), 1);
            assert!(game.named("Burning-Tree Shaman").is_empty());
            assert!(game.named("Eldrazi Devastator").is_empty());
        }

        /// CR 702.21a: Ancient Imperiosaur's ward counters the spell unless its {2} is paid.
        #[test]
        fn a_refused_ward_counters_the_spell() {
            for (x, pays) in [(9, false), (7, true)] {
                let (game, unless) = finale_asked_to_pay("Ancient Imperiosaur", x, pays);
                assert!(matches!(unless, Effect::Counter { .. }), "{unless:?}");
                for name in ["Burning-Tree Shaman", "Ancient Imperiosaur"] {
                    assert_eq!(game.named(name).is_empty(), pays, "{name}");
                }
                // Its toughness is 9.
                assert_eq!(game.named("Eldrazi Devastator").len(), 1);
            }
        }

        /// CR 118.12a: P1 draws unless P0 pays, and the count leaves the mana to pay.
        #[test]
        fn a_tax_that_the_count_pays_for_is_paid() {
            let mut game = monolith_taken(
                &[("Darksteel Colossus", Hand, 1)],
                &[("Rhystic Study", Battlefield, 1)],
            );
            let config = create_config(AiDifficulty::Hard, Platform::Native).into_measurement(0);
            let mut rng = SmallRng::seed_from_u64(0);
            while game.named("Darksteel Colossus").is_empty() {
                if game.state().waiting_for.acting_player() == Some(P0) {
                    let action =
                        choose_action_with_session(game.state(), P0, &config, &mut rng, &game.ai);
                    game.act(action.expect("an action"));
                } else {
                    game.answer(&yes(&[]));
                }
            }
            assert!(game.state().players[1].hand.is_empty());
        }

        /// {18}{R} and {1} for the second target give each 9 damage.
        #[test]
        fn an_even_split_is_paid_for_in_full() {
            let mut game = monolith_taken(
                &[("Mountain", Battlefield, 2), ("Fireball", Hand, 1)],
                &[
                    ("Leyline of Sanctity", Battlefield, 1),
                    ("Eldrazi Devastator", Battlefield, 1),
                ],
            );
            game.cast(game.id("Fireball"));
            let ours = WaitingFor::Priority { player: P0 };
            while game.state().waiting_for != ours || !game.state().stack.is_empty() {
                let action = match &game.state().waiting_for {
                    WaitingFor::ChooseXValue { .. } => GameAction::ChooseX { value: 18 },
                    WaitingFor::DistributeAmong { targets, .. } => GameAction::DistributeAmong {
                        distribution: targets.iter().map(|one| (one.clone(), 9)).collect(),
                    },
                    WaitingFor::Priority { .. } => GameAction::PassPriority,
                    _ => {
                        game.answer(&|_, action| match action {
                            GameAction::ChooseTarget { target: None } => 1,
                            action => 2 * i32::from(aims_at(action).is_some()),
                        });
                        continue;
                    }
                };
                game.act(action);
            }
            assert!(game.named("Burning-Tree Shaman").is_empty());
            assert!(game.named("Eldrazi Devastator").is_empty());
        }

        /// Activates `steps` in turn until the loop is offered.
        fn activate_until_offered(game: &mut Game, steps: &[(ObjectId, usize)], wish: Wish) {
            for &(id, ability) in steps.iter().cycle().take(24) {
                game.activate(id, ability);
                game.until(wish, is_offer);
                if is_offer(game.state()) {
                    return;
                }
            }
            panic!("no offer");
        }

        #[test]
        fn each_of_two_oaks_is_taken_once() {
            let (mut game, first) = oaks(&[], &[]);
            let second = game.ids[&(P0, "Scurry Oak")][1];
            assert_eq!(game.ask(&yes(&[first]), &[]), Some("take"));

            // The second Oak's loop is offered before its "may", so its "may" is asked on a copy.
            let taken = game.state().clone();
            game.reach_offer(&yes(&[second]));
            game.act(GameAction::DeclineShortcut);
            assert_eq!(game.ask(&yes(&[second]), &[second]), Some("yes"));
            game.run = GameRunner::from_state(taken);

            for (oak, expected) in [(second, "take"), (first, "decline"), (second, "decline")] {
                game.reach_offer(&yes(&[oak]));
                assert_eq!(game.ask(&no, &[]), Some(expected));
            }
        }

        #[test]
        fn a_loop_is_taken_again_after_its_tokens_are_spent() {
            let (mut game, oak) = oaks(&[("Ashnod's Altar", Battlefield, 1)], &[]);
            game.count = Some(8);
            let wish = yes(&[oak]);
            assert_eq!(game.ask(&wish, &[oak]), Some("take"));
            for _ in 0..5 {
                game.reach_response(&wish);
                let squirrel = game.named("Squirrel")[0];
                game.spend(game.id("Ashnod's Altar"), squirrel, None);
                if is_offer(game.state()) {
                    game.act(GameAction::DeclineShortcut);
                }
            }
            assert_eq!(game.ask(&wish, &[oak]), Some("yes"));
            game.reach_offer(&wish);
            assert_eq!(game.ask(&wish, &[oak]), Some("take"));
        }

        #[test]
        fn a_may_of_a_card_outside_the_loop_is_answered_yes() {
            let (mut game, oak) = oaks(
                &[("Grazing Gladehart", Battlefield, 1), ("Island", Hand, 1)],
                &[],
            );
            assert_eq!(game.play_on(&yes(&[oak]), &[oak]), TAKEN_ONCE);
            let island = game.id("Island");
            game.act(GameAction::PlayLand {
                object_id: island,
                card_id: game.state().objects[&island].card_id,
            });
            let gladehart = game.id("Grazing Gladehart");
            assert_eq!(game.ask(&no, &[gladehart]), Some("yes"));
        }

        /// Neighborhood Guardian pumps one Grizzly Bears. When P1 destroys it, the loop can pump the
        /// other.
        #[test]
        fn a_loop_is_taken_again_after_an_opponents_play() {
            for (murdered, expected) in [(false, &LEFT_ALONE[..]), (true, &TAKEN_AGAIN[..])] {
                let (mut game, oak) = oaks(
                    &[
                        ("Neighborhood Guardian", Battlefield, 1),
                        ("Grizzly Bears", Battlefield, 2),
                    ],
                    &[("Murder", Hand, 1), ("Swamp", Battlefield, 3)],
                );
                let [first, second] = game.ids[&(P0, "Grizzly Bears")][..] else {
                    unreachable!()
                };
                let (denizen, guardian) = (
                    game.id("Ivy Lane Denizen"),
                    game.id("Neighborhood Guardian"),
                );
                let at = |bears| aimed(&[(denizen, oak), (guardian, bears)]);
                game.act(GameAction::DeclineShortcut);
                game.reach_offer(&at(first));
                assert_eq!(game.ask(&at(first), &[oak]), Some("take"));
                if murdered {
                    game.foe_casts("Murder", &at(first), &yes(&[first]));
                }
                let next = if murdered { second } else { first };
                assert_eq!(game.play_on(&at(next), &[oak]), expected);
            }
        }

        /// Restoration Angel and Felidar Guardian return each other, each a new object every time.
        #[test]
        fn a_may_that_chose_a_target_is_answered_yes() {
            let mut game = Game::new(&[
                &[
                    ("Restoration Angel", Battlefield, 1),
                    ("Soul Warden", Battlefield, 1),
                    ("Acid Web Spider", Battlefield, 1),
                    ("Felidar Guardian", Hand, 1),
                    ("Plains", Battlefield, 4),
                ],
                &[],
            ]);
            let (angel, guardian) = (game.id("Restoration Angel"), game.id("Felidar Guardian"));
            let (warden, spider) = (game.id("Soul Warden"), game.id("Acid Web Spider"));
            let at = |blinked| {
                let aims = [(guardian, angel), (angel, blinked)];
                on_top(warden, true, aimed(&aims))
            };
            game.cast(guardian);
            for expected in ["take", "decline"] {
                assert_eq!(game.ask(&at(guardian), &[]), Some(expected));
            }
            // The Angel returns Acid Web Spider instead, which ends the loop.
            let said = game.play_on(&at(spider), &[guardian, angel]);
            assert_eq!(said, ["yes", "yes"]);
        }

        /// Each payoff becomes a source of the Oak loop, cast after the AI's last "no".
        #[test]
        fn a_payoff_the_ai_casts_makes_another_loop() {
            for payoffs in [&["Essence Warden", "Impact Tremors"][..], &["Beck"][..]] {
                let (mut game, oak) = oaks(
                    &[
                        ("Essence Warden", Hand, 1),
                        ("Impact Tremors", Hand, 1),
                        ("Beck", Hand, 1),
                        ("Mountain", Battlefield, 1),
                        ("Island", Battlefield, 1),
                        ("Llanowar Elves", Hand, 1),
                    ],
                    &[],
                );
                let wish = yes(&[oak]);
                assert_eq!(game.play_on(&wish, &[oak]), TAKEN_ONCE);
                for payoff in payoffs {
                    game.cast(game.id(payoff));
                    if *payoff != "Essence Warden" {
                        assert_eq!(game.play_on(&wish, &[oak]), [""; 0]);
                        game.cast(game.id("Llanowar Elves"));
                    }
                    assert_eq!(game.ask(&wish, &[oak]), Some("yes"), "{payoff}");
                    game.reach_offer(&wish);
                    assert!(game.offer_has_source(payoff));
                    assert_eq!(game.play_on(&wish, &[oak])[0], "take", "{payoff}");
                }
                assert_eq!(game.won(), payoffs.contains(&"Impact Tremors"));
            }
        }

        #[test]
        fn a_creature_the_ai_casts_does_not_bring_the_loop_back() {
            let (mut game, oak) = oaks(
                &[
                    ("Llanowar Elves", Hand, 1),
                    ("Elvish Mystic", Hand, 1),
                    ("Grizzly Bears", Hand, 2),
                ],
                &[],
            );
            let wish = yes(&[oak]);
            assert_eq!(game.play_on(&wish, &[oak]), TAKEN_ONCE);
            for name in ["Llanowar Elves", "Elvish Mystic", "Grizzly Bears"] {
                for id in game.ids[&(P0, name)].clone() {
                    game.cast(id);
                    let said = game.play_on(&wish, &[oak]);
                    assert!(said.contains(&"decline"), "{name}: {said:?}");
                    assert!(!said.contains(&"take"), "{name}: {said:?}");
                    assert_eq!(said.last(), Some(&"no"), "{name}: {said:?}");
                }
            }
        }

        /// Two Oaks make the same Squirrels and are fed in turn: one spent allows one take, not two.
        #[test]
        fn a_take_moves_the_other_loops_up_too() {
            let (mut game, first) = oaks(
                &[
                    ("Viscera Seer", Battlefield, 1),
                    ("Llanowar Elves", Hand, 2),
                    ("Elvish Mystic", Hand, 1),
                ],
                &[],
            );
            let second = game.ids[&(P0, "Scurry Oak")][1];
            let elves = game.ids[&(P0, "Llanowar Elves")].clone();
            assert_eq!(game.play_on(&yes(&[first]), &[first, second]), TAKEN_ONCE);
            game.cast(elves[0]);
            assert_eq!(game.play_on(&yes(&[second]), &[first, second]), TAKEN_AGAIN);

            let squirrel = game.named("Squirrel")[0];
            game.spend(game.id("Viscera Seer"), squirrel, None);
            let in_turn = |state: &GameState, action: &GameAction| {
                let squirrels = (state.battlefield.iter())
                    .filter(|id| state.objects[id].name == "Squirrel")
                    .count();
                yes(&[[first, second][squirrels % 2]])(state, action)
            };
            assert_eq!(game.play_on(&in_turn, &[first, second]), [""; 0]);
            game.cast(elves[1]);
            assert_eq!(game.play_on(&in_turn, &[first, second]), TAKEN_AGAIN);
            game.cast(game.id("Elvish Mystic"));
            assert_eq!(game.play_on(&in_turn, &[first, second]), LEFT_ALONE);
        }

        /// Imposing Sovereign's tapped Squirrels are still held; Glare of Subdual's are used.
        #[test]
        fn tapped_tokens_are_held_unless_a_play_tapped_them() {
            let (mut game, oak) = oaks(&[], &[("Imposing Sovereign", Battlefield, 1)]);
            assert_eq!(game.play_on(&yes(&[oak]), &[oak]), TAKEN_ONCE);

            let (mut game, oak) = oaks(
                &[("Glare of Subdual", Battlefield, 1)],
                &[("Grizzly Bears", Battlefield, 1)],
            );
            let wish = yes(&[oak]);
            assert_eq!(game.ask(&wish, &[oak]), Some("take"));
            game.reach_response(&wish);
            let squirrel = game.named("Squirrel")[0];
            let bears = game.foe("Grizzly Bears");
            game.spend(game.id("Glare of Subdual"), squirrel, Some(bears));
            assert_eq!(game.play_on(&wish, &[oak]), TAKEN_AGAIN);
        }

        #[test]
        fn a_loop_is_taken_again_in_a_later_step() {
            let (mut game, oak) = oaks(&[("Luminarch Aspirant", Battlefield, 1)], &[]);
            let wish = yes(&[oak]);
            assert_eq!(game.play_on(&wish, &[oak]), TAKEN_ONCE);
            while game.state().phase == Phase::PreCombatMain {
                game.run.pass_holding_team().expect("passing priority");
            }
            assert_eq!(game.play_on(&wish, &[oak]), TAKEN_AGAIN);
        }

        /// Sanctum Weaver under Umbral Mantle makes white mana, then blue.
        #[test]
        fn a_loop_that_raises_another_axis_is_another_loop() {
            let mut game = Game::new(&[
                &[
                    ("Sanctum Weaver", Battlefield, 1),
                    ("Umbral Mantle", Battlefield, 1),
                    ("Ajani's Welcome", Battlefield, 5),
                ],
                &[],
            ]);
            let weaver = game.id("Sanctum Weaver");
            game.attach(game.id("Umbral Mantle"), weaver);
            for (wanted, expected) in [
                (ManaType::White, "take"),
                (ManaType::White, "decline"),
                (ManaType::White, "decline"),
                (ManaType::Blue, "take"),
            ] {
                let choice = ManaChoice::SingleColor(wanted);
                activate_until_offered(&mut game, &[(weaver, 0), (weaver, 1)], &|_, action| {
                    i32::from(
                        matches!(action, GameAction::ChooseManaColor { choice: made, .. }
                        if *made == choice),
                    )
                });
                assert_eq!(game.ask(&no, &[]), Some(expected), "{wanted:?}");
            }
        }

        /// Nim Deathmantle's payment is what returns Grave Titan after the take.
        #[test]
        fn a_take_that_ends_inside_a_repetition_is_finished() {
            let mut game = Game::new(&[
                &[
                    ("Nim Deathmantle", Battlefield, 1),
                    ("Ashnod's Altar", Battlefield, 1),
                    ("Grave Titan", Battlefield, 1),
                    ("Grizzly Bears", Battlefield, 2),
                ],
                &[],
            ]);
            let (mantle, altar) = (game.id("Nim Deathmantle"), game.id("Ashnod's Altar"));
            let titan = game.id("Grave Titan");
            let wish = yes(&[]);
            for _ in 0..5 {
                let mut fodder = [game.named("Zombie"), game.named("Grizzly Bears")].concat();
                fodder.truncate(2);
                for victim in fodder.into_iter().chain([titan]) {
                    game.spend(altar, victim, None);
                    if victim != titan && is_offer(game.state()) {
                        game.act(GameAction::DeclineShortcut);
                    }
                }
                game.until(&wish, is_offer);
                if is_offer(game.state()) {
                    break;
                }
            }
            assert_eq!(game.ask(&wish, &[mantle]), Some("take"));
            assert_eq!(game.state().objects[&titan].zone, Zone::Graveyard);
            assert_eq!(game.ask(&wish, &[mantle]), Some("yes"));
            game.until(&wish, is_offer);
            assert_eq!(game.state().objects[&titan].zone, Battlefield);
        }

        /// The loop answers Mentor of the Meek's payment no; three lands are left to pay it.
        #[test]
        fn a_may_the_loop_answers_no_stays_open() {
            let mut game = Game::new(&[
                &[
                    ("Mentor of the Meek", Battlefield, 1),
                    ("Ivy Lane Denizen", Battlefield, 1),
                    ("Forest", Battlefield, 9),
                    ("Scurry Oak", Hand, 2),
                ],
                &[],
            ]);
            let (oak, mentor) = (game.id("Scurry Oak"), game.id("Mentor of the Meek"));
            let wish = on_top(mentor, false, yes(&[oak]));
            game.cast(oak);
            game.until(&no, is_offer);
            game.cast(game.ids[&(P0, "Scurry Oak")][1]);
            game.reach_offer(&wish);
            let said = game.play_on(&wish, &[oak, mentor]);
            assert_eq!(said, ["take", "yes", "yes", "yes", "no"]);
        }

        /// The loop answers Aether Charge no the first time and yes the second. With a third player
        /// alive, the second offer names no winner, and the loop goes on by hand after it is taken.
        #[test]
        fn an_offer_that_eliminates_a_player_is_not_a_repetition() {
            let start = |third: &[Cards]| {
                let ours: Cards = &[
                    ("Ivy Lane Denizen", Battlefield, 1),
                    ("Herd Baloth", Battlefield, 1),
                    ("Aether Charge", Battlefield, 1),
                    ("Forest", Battlefield, 1),
                    ("Llanowar Elves", Hand, 1),
                ];
                let mut game = Game::new(&[&[ours, &[]], third].concat());
                game.cast(game.id("Llanowar Elves"));
                game
            };
            let charged = |game: &Game, accept| {
                let baloth = game.id("Herd Baloth");
                on_top(game.id("Aether Charge"), accept, yes(&[baloth]))
            };
            let third: &[Cards] = &[&[("Leyline of Sanctity", Battlefield, 1)]];
            for third in [&[], third] {
                let mut game = start(third);
                assert_eq!(game.ask(&charged(&game, false), &[]), Some("take"));
                game.reach_offer(&charged(&game, true));
                assert!(!is_unbounded(game.state()));
                assert!(!game.rejects(declare(IterationCount::Fixed(3)).action));
                if third.is_empty() {
                    assert_eq!(game.ask(&no, &[]), Some("take"));
                    assert!(game.won());
                }
            }

            let mut game = start(third);
            game.run.state_mut().players[1].life = 40;
            let (wish, baloth) = (charged(&game, true), game.id("Herd Baloth"));
            game.reach_offer(&wish);
            if let WaitingFor::LoopShortcut { schema, .. } = &mut game.run.state_mut().waiting_for {
                schema.iteration_count = IterationCount::Fixed(2);
            }
            assert_eq!(game.ask(&wish, &[]), Some("take"));
            assert_eq!(game.ask(&wish, &[baloth]), Some("yes"));
            game.reach_offer(&wish);
            game.act(GameAction::DeclineShortcut);
            assert_eq!(game.ask(&wish, &[baloth]), Some("yes"));
        }

        /// P1's Charismatic Conqueror asks once per Squirrel whether it is tapped.
        #[test]
        fn an_opponents_question_inside_the_loop_stays_open() {
            let conqueror = &[("Charismatic Conqueror", Battlefield, 1)];
            let (mut game, oak) = oaks(&[], conqueror);
            let conqueror = game.foe("Charismatic Conqueror");
            let wish = yes(&[oak]);
            let vampires = game.named("Vampire").len();
            assert_eq!(
                game.play_on(&wish, &[oak, conqueror]),
                ["take", "yes", "yes", "decline", "yes", "no"]
            );
            assert_eq!(game.named("Vampire").len(), vampires);
        }

        /// Lys Alana Huntmaster's Elf restarts the loop while the Elf spell that made it waits.
        fn huntmaster(p0: Cards, p1: Cards) -> (Game, ObjectId) {
            let ours = [&[("Lys Alana Huntmaster", Battlefield, 1)][..], p0].concat();
            let (mut game, oak) = oaks(&ours, p1);
            assert_eq!(game.play_on(&yes(&[oak]), &[oak]), TAKEN_ONCE);
            (game, oak)
        }

        /// With two Squirrels spent, the loop is offered above the spell. With Peregrin Took, each
        /// Elf and each Squirrel comes with a Food, so one repetition makes two tokens.
        #[test]
        fn a_payoff_counts_as_cast_once_it_has_resolved() {
            for (other, spent, above) in [
                ("Ashnod's Altar", 0, &["no"][..]),
                ("Ashnod's Altar", 2, &LEFT_ALONE[..]),
                ("Peregrin Took", 0, &["no"][..]),
            ] {
                let (mut game, oak) =
                    huntmaster(&[("Essence Warden", Hand, 1), (other, Battlefield, 1)], &[]);
                let wish = yes(&[oak]);
                for _ in 0..spent {
                    let squirrel = game.named("Squirrel")[0];
                    game.spend(game.id(other), squirrel, None);
                    if is_offer(game.state()) {
                        game.act(GameAction::DeclineShortcut);
                    }
                }
                let warden = game.id("Essence Warden");
                game.cast(warden);
                for said in above {
                    assert_eq!(game.ask(&wish, &[oak]), Some(*said), "{other} {spent}");
                }
                assert_eq!(game.state().objects[&warden].zone, Zone::Stack);
                assert_eq!(game.ask(&wish, &[oak]), Some("yes"), "{other} {spent}");
                game.reach_offer(&wish);
                assert!(game.offer_has_source("Essence Warden"));
                assert_eq!(
                    game.play_on(&wish, &[oak]),
                    ["take", "no"],
                    "{other} {spent}"
                );
            }
        }

        /// One Mazirek trigger puts a counter on every creature, which uses up the whole allowance.
        #[test]
        fn a_loop_mazirek_restarts_stays_refused() {
            let (mut game, oak) = oaks(
                &[
                    ("Mazirek, Kraul Death Priest", Battlefield, 1),
                    ("Swamp", Battlefield, 4),
                    ("Village Rites", Hand, 4),
                    ("Llanowar Elves", Hand, 1),
                ],
                &[],
            );
            let wish = feeding(oak, oak);
            game.count = Some(9);
            assert_eq!(game.play_on(&wish, &[oak]), TAKEN_ONCE);
            let mut rites = game.ids[&(P0, "Village Rites")].clone().into_iter();
            for uses in [1, 1, 2] {
                for id in rites.by_ref().take(uses) {
                    let squirrel = game.named("Squirrel")[0];
                    game.spend(id, squirrel, None);
                }
                assert_eq!(game.play_on(&wish, &[oak]), vec!["no"; uses]);
            }
            game.cast(game.id("Llanowar Elves"));
            assert_eq!(game.play_on(&wish, &[oak]), ["no"]);
        }

        /// Sacrificing Essence Warden makes Mazirek restart the loop, which gains no more life.
        #[test]
        fn a_loop_that_lost_a_payoff_stops_at_what_it_still_makes() {
            for casts in [false, true] {
                let (mut game, oak) = oaks(
                    &[
                        ("Mazirek, Kraul Death Priest", Battlefield, 1),
                        ("Ashnod's Altar", Battlefield, 1),
                        ("Essence Warden", Battlefield, 1),
                        ("Elvish Mystic", Hand, 1),
                    ],
                    &[],
                );
                let wish = feeding(oak, oak);
                assert_eq!(game.play_on(&wish, &[oak]), TAKEN_ONCE);
                if casts {
                    game.cast(game.id("Elvish Mystic"));
                    let mazirek = game.id("Mazirek, Kraul Death Priest");
                    game.until(&feeding(oak, mazirek), |_| false);
                }
                let held = game.named("Squirrel").len();
                game.spend(game.id("Ashnod's Altar"), game.id("Essence Warden"), None);
                let said = game.play_on(&wish, &[oak]);
                assert_eq!(said.last(), Some(&"no"), "{said:?}");
                assert!(game.state().stack.is_empty());
                assert!(game.named("Squirrel").len() <= held + 2, "{said:?}");
            }
        }

        /// Essence Warden is countered; Wings of Velis Vel resolves.
        #[test]
        fn a_spell_that_adds_nothing_brings_the_loop_back_at_most_once() {
            for spell in ["Essence Warden", "Wings of Velis Vel"] {
                let (mut game, oak) = huntmaster(
                    &[
                        (spell, Hand, 1),
                        ("Island", Battlefield, 1),
                        ("Llanowar Elves", Hand, 1),
                        ("Elvish Mystic", Hand, 1),
                    ],
                    &[("Essence Scatter", Hand, 1), ("Island", Battlefield, 2)],
                );
                let wish = yes(&[oak]);
                let mut said = vec![];
                for name in [spell, "Llanowar Elves", "Elvish Mystic"] {
                    let cast = game.id(name);
                    game.cast(cast);
                    if name == "Essence Warden" {
                        game.foe_casts("Essence Scatter", &wish, &yes(&[cast]));
                    }
                    said.extend(game.play_on(&wish, &[oak]));
                }
                assert_eq!(game.state().objects[&game.id(spell)].zone, Zone::Graveyard);
                let takes = said.iter().filter(|said| **said == "take").count();
                assert_eq!((takes, said.last()), (1, Some(&"no")), "{spell}: {said:?}");
            }
        }
    }
}
