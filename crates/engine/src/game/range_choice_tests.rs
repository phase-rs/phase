//! Tests for the P3a1 choice-offer dual-range gates + 801.5c fallback (CR 801.5a–c).
//!
//! Production entries per `card-test`: real effect resolution
//! (`resolve_ability_chain` with parsed or mechanic-level abilities), spell
//! casts (`runner.cast`), ability activations, trigger/attack flows, and the
//! departure path; completion boundary = settled prompt/event + asserted game
//! state. Fixtures build N-seat states with `format_config.range_of_influence`
//! set directly (P1-established legitimate setup: no engine path re-validates
//! the config mid-game) and seed the snapshot through the production
//! turn-begin entry (`start_game_skip_mulligan`), then stage boards and move
//! to main phase. Five or six seats everywhere range must differ from
//! "everyone". Every negative names its paired positive reach-guard.
//!
//! Real-card fixtures (verbatim Oracle, sources noted per test):
//! Council's Judgment, Plea for Power, Fact or Fiction, The Toymaker's Trap,
//! The Seventh Doctor, Cuombajj Witches, Library of Lat-Nam, Volcanic
//! Offering (via Mizzix's Mastery), Huddle Up, Master of the Wild Hunt,
//! Slippery Bogle (hexproof body), Lava Axe (V-P2-19 board reuse).
//! Mechanic-level rows (explicitly allowed by the plan) hand-build the
//! minimal AST the gated seam reads and resolve it through the production
//! chain — never through the gate helper in isolation, except the two
//! verify-only authority pins (V-P3a-15 life-costs, V-P3a-19 as-enters)
//! whose production entries route through the same authority with zero
//! P3a1 edits.
//!
//! Row map: V-P3a-01..21 (V-P3a-21 with the D14 corrected revert directions
//! and the (c) outcome-pin), V-P3a-26-28, V-P3a-29 (a-e), V-P3a-25/P3a1
//! (structural pins live at the candidate gate, not here - see below).
//! V-P3a-22-24 are P3a2's rows (CR 801.6 activation gates, at the end of
//! this file).
//!
//! V-P3a-25/P3a1 structural pins (gate-level, recorded in the addendum):
//! no existing-test edits; `WaitingFor`/`GameAction` enums untouched (grep
//! pin); ingress `reject_unimplemented_range_of_influence` sites unchanged
//! (6-site grep pin); unlimited suites green (full-suite run).

use std::collections::{BTreeMap, BTreeSet};

use crate::game::combat::AttackTarget;
use crate::game::engine;
use crate::game::life_costs::LifeGainCostRecipients;
use crate::game::object_reads::Reader;
use crate::game::scenario::{GameRunner, GameScenario};
use crate::types::ability::ChoiceValue;
use crate::types::ability::{
    AbilityCost, AbilityDefinition, AbilityKind, CardSelectionMode, CastingPermission, ChoiceType,
    ChosenGroupId, Comparator, ContinuousModification, ControllerRef, CostRecipientSelection,
    DamageSource, DistributedZoneChoice, Duration, Effect, EffectError, GuessSubject,
    LibraryTopDisclosure, ModalChoice, ObjectScope, PerPlayerScope, PileChooser, PileSeparator,
    PileSource, PlayerFilter, PlayerScope, PowerTargetSlot, QuantityExpr, QuantityRef,
    ResolvedAbility, StaticDefinition, SubAbilityLink, TargetFilter, TargetRef,
    TargetSelectionMode, TypedFilter, VoterScope, ZoneChoiceCandidateSource, ZoneChoiceChooser,
    ZoneOwner,
};
use crate::types::actions::GameAction;
use crate::types::card_type::CoreType;
use crate::types::counter::CounterType;
use crate::types::events::{ClashResult, GameEvent, LossReason};
use crate::types::format::{FormatConfig, RangeOfInfluenceConfig};
use crate::types::game_state::{
    CastingVariant, DistributionScope, DistributionUnit, GameState, PileSide, StackEntry,
    StackEntryKind, WaitingFor,
};
use crate::types::identifiers::{CardId, ObjectId, TrackedSetId};
use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use crate::types::phase::Phase;
use crate::types::player::{PlayerId, PlayerStatus};
use crate::types::statics::StaticMode;
use crate::types::zones::Zone;

fn p(id: u8) -> PlayerId {
    PlayerId(id)
}

/// An N-seat standard game with `default_range` for every seat except the
/// per-seat `overrides`. Mirrors the P1/P2 helper: the config is set directly
/// (legitimate fixture setup per P1 V-08).
fn n_seat_limited(seats: u8, default_range: u8, overrides: BTreeMap<PlayerId, u8>) -> GameScenario {
    let mut config = FormatConfig::standard();
    config.range_of_influence = Some(Box::new(RangeOfInfluenceConfig {
        default_range,
        player_overrides: overrides,
    }));
    GameScenario::new_with_format(config, seats, 42)
}

fn six_seat_range_one() -> GameScenario {
    n_seat_limited(6, 1, BTreeMap::new())
}

/// Six seats, uniform range 1, except P0 at range 0 (P0 reaches only P0 —
/// the D4-safe all-opponents-out-of-range board: radii only, no elimination).
fn six_seat_p0_range_zero() -> GameScenario {
    n_seat_limited(6, 1, BTreeMap::from([(p(0), 0)]))
}

/// Seed the snapshot through the production turn-begin entry, then move to a
/// main-phase Priority window for P0 (sorcery timing). Staged hands and
/// boards survive `start_game_skip_mulligan` (it sets turn/phase/order plus
/// the snapshot; scenario states carry no libraries, so no mulligan deals).
fn begin_limited(runner: &mut GameRunner) {
    let result = engine::start_game_skip_mulligan(runner.state_mut());
    assert!(
        result.events.iter().any(|event| matches!(
            event,
            GameEvent::TurnStarted {
                player_id,
                turn_number: 1
            } if *player_id == p(0)
        )),
        "turn 1 must begin for P0"
    );
    assert!(
        runner.state().range_snapshot.is_some(),
        "limited range must snapshot at turn begin"
    );
    let state = runner.state_mut();
    state.phase = Phase::PreCombatMain;
    state.active_player = p(0);
    state.priority_player = p(0);
    state.waiting_for = WaitingFor::Priority { player: p(0) };
}

fn in_range_set(state: &GameState, observer: PlayerId) -> BTreeSet<PlayerId> {
    state
        .range_snapshot
        .as_ref()
        .expect("limited range must snapshot")
        .0
        .get(&observer)
        .expect("observer must have a snapshot entry")
        .clone()
}

fn add_mana(state: &mut GameState, player: PlayerId, color: ManaType, count: usize) {
    let player_data = state.players.iter_mut().find(|p| p.id == player).unwrap();
    for _ in 0..count {
        player_data.mana_pool.add(ManaUnit {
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
}

fn set_mana_cost(state: &mut GameState, spell: ObjectId, shards: Vec<ManaCostShard>, generic: u32) {
    state.objects.get_mut(&spell).unwrap().mana_cost =
        crate::types::mana::ManaCost::Cost { shards, generic };
}

/// Pass priority through empty windows until the engine pauses on `want` (a
/// `WaitingFor` kind name) or stalls on a non-priority state.
fn drive_to_wait(runner: &mut GameRunner, want: &str) {
    for _ in 0..64 {
        if runner.waiting_for_kind() == want {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                if runner.act(GameAction::PassPriority).is_err() {
                    return;
                }
            }
            _ => return,
        }
    }
}

/// A mechanic-level `Effect::Choose` ability, resolved through the production
/// chain. `targets` carries announced targets (read by targeted choosers).
fn choose_ability(
    choice_type: ChoiceType,
    chooser: ControllerRef,
    targets: Vec<TargetRef>,
    source: ObjectId,
    controller: PlayerId,
) -> ResolvedAbility {
    ResolvedAbility::new(
        Effect::Choose {
            choice_type,
            chooser,
            persist: false,
            selection: TargetSelectionMode::Chosen,
        },
        targets,
        source,
        controller,
    )
}

/// Resolve `ability` through the production chain and return the opened
/// `NamedChoice` prompt's asker + options.
fn resolve_named_choice(
    runner: &mut GameRunner,
    ability: &ResolvedAbility,
) -> (PlayerId, Vec<String>) {
    let mut events = Vec::new();
    crate::game::effects::resolve_ability_chain(runner.state_mut(), ability, &mut events, 0)
        .expect("choice resolution must succeed");
    match &runner.state().waiting_for {
        WaitingFor::NamedChoice {
            player, options, ..
        } => (*player, options.clone()),
        other => panic!("expected NamedChoice, got {other:?}"),
    }
}

fn sorted(mut options: Vec<String>) -> Vec<String> {
    options.sort();
    options
}

/// V-P3a-01: "Choose an opponent" offers chooser-range ∩ controller-range
/// (CR 801.5a dual). Production entry: NamedChoice via `choose::resolve`,
/// 6-seat r1, P0 controller, P1 chooser (targeted).
/// Revert-failing: drop the controller half → {P0,P2} offered; drop the
/// chooser half → {P0,P5} offered.
#[test]
fn choose_opponent_offers_dual_range_intersection() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    assert_eq!(
        in_range_set(runner.state(), p(0)),
        BTreeSet::from([p(0), p(1), p(5)]),
        "premise: P0 at range 1 reaches self plus both neighbors"
    );
    // P1's opponents ∩ P1-range = {P0,P2}; ∩ P0-range = {P0}.
    let ability = choose_ability(
        ChoiceType::opponent(),
        ControllerRef::TargetOpponent,
        vec![TargetRef::Player(p(1))],
        source,
        p(0),
    );
    let (asker, options) = resolve_named_choice(&mut runner, &ability);
    assert_eq!(asker, p(1), "the targeted chooser is asked");
    assert_eq!(
        sorted(options),
        vec!["0".to_string()],
        "offer must be exactly P1-opponents ∩ P1-range ∩ P0-range = {{P0}}"
    );
    // Reach-guard: P0 is offered AND answerable.
    runner
        .act(GameAction::ChooseOption {
            choice: "0".to_string(),
        })
        .expect("answering the offered opponent must succeed");
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::NamedChoice { .. }),
        "the choice must complete, got {:?}",
        runner.state().waiting_for
    );
}

/// V-P3a-01 hostile: a phased-out in-range candidate is refused by the
/// existence arm first (CR 702.26b mirror; first branch:
/// `choosable_opponents`, before either range half).
#[test]
fn choose_opponent_refuses_phased_out_candidate_first() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // Phase out P0 (in both ranges): the only candidate vanishes by existence.
    runner.state_mut().players[0].status = PlayerStatus::PhasedOut;
    let ability = choose_ability(
        ChoiceType::opponent(),
        ControllerRef::TargetOpponent,
        vec![TargetRef::Player(p(1))],
        source,
        p(0),
    );
    let mut events = Vec::new();
    crate::game::effects::resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("choice resolution must succeed");
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::NamedChoice { .. }),
        "no candidate ⇒ 609.3 no-op, no prompt, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().cost_payment_failed_flag,
        "the empty-options 609.3 path must set the flag"
    );
}

/// V-P3a-01 reach-guard (R-1 unlimited parity): the same ChoiceType::Opponent
/// offer on an unlimited board is the full opponent set (existing suites pin
/// the same; this is the direct sibling).
#[test]
fn choose_opponent_unlimited_board_offers_every_opponent() {
    let mut scenario = GameScenario::new_n_player(6, 42);
    let source = scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    assert!(
        runner.state().range_snapshot.is_none(),
        "premise: no snapshot without a range config"
    );
    let ability = choose_ability(
        ChoiceType::opponent(),
        ControllerRef::TargetOpponent,
        vec![TargetRef::Player(p(1))],
        source,
        p(0),
    );
    let (asker, options) = resolve_named_choice(&mut runner, &ability);
    assert_eq!(asker, p(1));
    assert_eq!(
        sorted(options),
        vec![
            "0".to_string(),
            "2".to_string(),
            "3".to_string(),
            "4".to_string(),
            "5".to_string()
        ],
        "unlimited: every P1 opponent offered"
    );
}

/// V-P3a-02: "Choose a player" offers chooser-range ∩ controller-range
/// (CR 801.5a dual). Same board as V-P3a-01 with ChoiceType::Player.
/// Revert-failing: drop either half → a superset is offered.
#[test]
fn choose_player_offers_dual_range_intersection() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // {P0..P5} ∩ P1-range ∩ P0-range = {P0,P1} (self-choice P1 allowed, 801.2b).
    let ability = choose_ability(
        ChoiceType::player(),
        ControllerRef::TargetOpponent,
        vec![TargetRef::Player(p(1))],
        source,
        p(0),
    );
    let (asker, options) = resolve_named_choice(&mut runner, &ability);
    assert_eq!(asker, p(1), "the targeted chooser is asked");
    assert_eq!(
        sorted(options),
        vec!["0".to_string(), "1".to_string()],
        "offer must be exactly {{P0,P1}}"
    );
    runner
        .act(GameAction::ChooseOption {
            choice: "1".to_string(),
        })
        .expect("self-choice by P1 must succeed (801.2b)");
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::NamedChoice { .. }),
        "the choice must complete, got {:?}",
        runner.state().waiting_for
    );
}

/// V-P3a-02 hostile: an eliminated seat is refused by existence first
/// (CR 102.1/800.4; first branch: `player_exists_for_choice`).
#[test]
fn choose_player_refuses_eliminated_seat_first() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // P5 is in P0's range but has left the game.
    runner.state_mut().players[5].is_eliminated = true;
    let ability = choose_ability(
        ChoiceType::player(),
        ControllerRef::You,
        vec![],
        source,
        p(0),
    );
    let (asker, options) = resolve_named_choice(&mut runner, &ability);
    assert_eq!(asker, p(0));
    assert_eq!(
        sorted(options),
        vec!["0".to_string(), "1".to_string()],
        "eliminated P5 refused despite being in range (existence first)"
    );
}

/// V-P3a-02 hostile: DistinctFromPriorChoices still subtracts AFTER range
/// (the Gluntch ordinal shape; first branch: the distinctness filter runs
/// last, so a prior pick inside the intersection is removed, not re-offered).
#[test]
fn choose_player_distinctness_subtracts_after_range() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    let mut ability = choose_ability(
        ChoiceType::player_distinct_from_prior(),
        ControllerRef::TargetOpponent,
        vec![TargetRef::Player(p(1))],
        source,
        p(0),
    );
    ability.context.prior_player_choices = vec![p(0)];
    // Direct `choose::resolve` (not the chain): the chain driver rebuilds the
    // ability context, while this hostile pins the offer authority's filter
    // order — the same direct-resolve shape the existing choose.rs
    // distinctness tests use.
    let mut events = Vec::new();
    crate::game::effects::choose::resolve(runner.state_mut(), &ability, &mut events)
        .expect("choice resolution must succeed");
    let (asker, options) = match &runner.state().waiting_for {
        WaitingFor::NamedChoice {
            player, options, ..
        } => (*player, options.clone()),
        other => panic!("expected NamedChoice, got {other:?}"),
    };
    assert_eq!(asker, p(1));
    assert_eq!(
        sorted(options),
        vec!["1".to_string()],
        "dual set {{P0,P1}} minus prior P0 = {{P1}}"
    );
}

/// V-P3a-03: options merely mentioning out-of-range players stay choosable
/// (CR 801.5b negative — all non-player arms unchanged).
#[test]
fn labeled_options_naming_out_of_range_players_offered_verbatim() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    let labels = vec!["P3 wins".to_string(), "P0 wins".to_string()];
    let ability = choose_ability(
        ChoiceType::Labeled {
            options: labels.clone(),
        },
        ControllerRef::You,
        vec![],
        source,
        p(0),
    );
    let (asker, options) = resolve_named_choice(&mut runner, &ability);
    assert_eq!(asker, p(0));
    assert_eq!(options, labels, "801.5b: labels offered verbatim");
    runner
        .act(GameAction::ChooseOption {
            choice: "P3 wins".to_string(),
        })
        .expect("a label naming out-of-range P3 must be choosable");
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::NamedChoice { .. }),
        "the choice must complete, got {:?}",
        runner.state().waiting_for
    );
}

/// V-P3a-03 sibling: Color/NumberRange arms are unaffected by range.
#[test]
fn number_range_options_unaffected_by_range() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    let ability = choose_ability(
        ChoiceType::NumberRange {
            min: 1,
            max: Some(5),
            distinctness: crate::types::ability::NumberDistinctness::Repeatable,
        },
        ControllerRef::You,
        vec![],
        source,
        p(0),
    );
    let (_, options) = resolve_named_choice(&mut runner, &ability);
    assert_eq!(
        options,
        vec![
            "1".to_string(),
            "2".to_string(),
            "3".to_string(),
            "4".to_string(),
            "5".to_string()
        ],
        "801.5b: number domain unaffected"
    );
}

/// V-P3a-04: a targeted chooser outside the controller's range is replaced by
/// the closest opponent left (CR 801.5c). P0 at range 0, designated P3.
/// Revert-failing: drop the fallback → the prompt names out-of-range P3 (or
/// the choice 609.3 no-ops).
#[test]
fn targeted_chooser_out_of_range_falls_back_to_closest_opponent_left() {
    let mut scenario = six_seat_p0_range_zero();
    let source = scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    assert_eq!(
        in_range_set(runner.state(), p(0)),
        BTreeSet::from([p(0)]),
        "premise: P0 at range 0 reaches only self"
    );
    let ability = choose_ability(
        ChoiceType::player(),
        ControllerRef::TargetOpponent,
        vec![TargetRef::Player(p(3))],
        source,
        p(0),
    );
    // P3 is out of P0's range ⇒ P1 (closest opponent left of P0) chooses.
    // P1-range ∩ P0-range = {P0}.
    let (asker, options) = resolve_named_choice(&mut runner, &ability);
    assert_eq!(
        asker,
        p(1),
        "the fallback (closest opponent left, P1 — not P5: the walk goes left) must be asked"
    );
    assert_eq!(sorted(options), vec!["0".to_string()]);
    // Reach-guard: the fallback's choice binds and the effect completes.
    runner
        .act(GameAction::ChooseOption {
            choice: "0".to_string(),
        })
        .expect("the fallback's choice must succeed");
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::NamedChoice { .. }),
        "the fallback choice must complete, got {:?}",
        runner.state().waiting_for
    );
}

/// V-P3a-04 hostile: a designated chooser in range is asked directly (no
/// fallback; first branch: the designated-membership check).
#[test]
fn targeted_chooser_in_range_asked_directly() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    let ability = choose_ability(
        ChoiceType::player(),
        ControllerRef::TargetOpponent,
        vec![TargetRef::Player(p(1))],
        source,
        p(0),
    );
    let (asker, _) = resolve_named_choice(&mut runner, &ability);
    assert_eq!(asker, p(1), "in-range P1 asked directly, no substitution");
}

/// A mechanic-level battlefield-creature zone choice, resolved through the
/// production chain. `targets` carries announced targets (read by the
/// pre-targeted-opponent arm of `resolve_chooser`).
fn zone_choice_ability(
    chooser: ZoneChoiceChooser,
    zone_owner: ZoneOwner,
    targets: Vec<TargetRef>,
    source: ObjectId,
    controller: PlayerId,
) -> ResolvedAbility {
    ResolvedAbility::new(
        Effect::ChooseFromZone {
            count: 1,
            zone: Zone::Battlefield,
            additional_zones: vec![],
            zone_owner,
            filter: Some(TargetFilter::Typed(TypedFilter::creature())),
            chooser,
            candidate_source: ZoneChoiceCandidateSource::Direct,
            reciprocal_role: None,
            gather_role: None,
            up_to: false,
            selection: CardSelectionMode::Chosen,
            constraint: None,
        },
        targets,
        source,
        controller,
    )
}

/// V-P3a-05: an opponent-chooser zone choice offers objects in chooser ∩
/// controller range (CR 801.5a dual). 6-seat r1, P0 controller; the
/// controller designates P1, whose pool is the intersection.
/// Revert-failing: drop the chooser half → the P5 (controller-only) creature
/// is offered; drop the controller half (P2) → the P2 (chooser-only)
/// creature is offered.
#[test]
fn zone_choice_opponent_chooser_offers_dual_range_intersection() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_land(p(0), "Source Land").id();
    let o0 = scenario.add_vanilla(p(0), 2, 2);
    let o1 = scenario.add_vanilla(p(1), 2, 2);
    let o5 = scenario.add_vanilla(p(5), 2, 2);
    let o2 = scenario.add_vanilla(p(2), 2, 2);
    let o3 = scenario.add_vanilla(p(3), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    let ability = zone_choice_ability(
        ZoneChoiceChooser::Opponent,
        ZoneOwner::AllOwners,
        vec![],
        source,
        p(0),
    );
    let mut events = Vec::new();
    crate::game::effects::resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("zone choice resolution must succeed");
    // The controller designates which opponent chooses (P2-gated set).
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneOpponentChooser {
            player, candidates, ..
        } => {
            assert_eq!(*player, p(0), "the controller designates the chooser");
            assert_eq!(
                candidates.iter().copied().collect::<BTreeSet<_>>(),
                BTreeSet::from([p(1), p(5)]),
                "designation over P0's in-range opponents"
            );
        }
        other => panic!("expected the opponent designation, got {other:?}"),
    }
    runner
        .act(GameAction::ChooseZoneOpponentChooser { opponent: p(1) })
        .expect("designating P1 must succeed");
    // P1's pool: controller half {o0,o1,o5} ∩ chooser half {o0,o1,o2}.
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
            assert_eq!(*player, p(1), "P1 makes the choice");
            assert_eq!(
                cards.iter().copied().collect::<BTreeSet<_>>(),
                BTreeSet::from([o0, o1]),
                "pool must be the dual intersection {{o0,o1}}"
            );
        }
        other => panic!("expected P1's zone choice, got {other:?}"),
    }
    // Reach-guard: the intersection member is choosable and the choice applies.
    runner
        .act(GameAction::SelectCards { cards: vec![o1] })
        .expect("choosing the intersection member must succeed");
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ),
        "the choice must complete, got {:?}",
        runner.state().waiting_for
    );
    let _ = (o2, o3, o5);
}

/// V-P3a-06: an Opponent-chooser zone choice with no in-range opponent seats
/// the 801.5c fallback (CR 801.5c). P0 at range 0: no designation prompt —
/// the fallback P1 is bound directly.
#[test]
fn zone_choice_no_in_range_opponent_falls_back() {
    let mut scenario = six_seat_p0_range_zero();
    let source = scenario.add_land(p(0), "Source Land").id();
    let o0 = scenario.add_vanilla(p(0), 2, 2);
    let o1 = scenario.add_vanilla(p(1), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    let ability = zone_choice_ability(
        ZoneChoiceChooser::Opponent,
        ZoneOwner::AllOwners,
        vec![],
        source,
        p(0),
    );
    let mut events = Vec::new();
    crate::game::effects::resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("zone choice resolution must succeed");
    // No designation prompt (zero candidates): the fallback chooses, and the
    // pool is still dual-gated (P0-range ∩ P1-range = {o0}).
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
            assert_eq!(*player, p(1), "the fallback P1 must choose directly");
            assert_eq!(
                cards.iter().copied().collect::<BTreeSet<_>>(),
                BTreeSet::from([o0]),
                "P0-range-0 ∩ P1-range = {{o0}}"
            );
        }
        other => panic!("expected the fallback's zone choice, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards { cards: vec![o0] })
        .expect("the fallback's choice must succeed");
    let _ = o1;
}

/// V-P3a-06: a pre-targeted opponent outside the controller's range is
/// replaced by the fallback (CR 801.5c, targeted arm).
#[test]
fn zone_choice_targeted_opponent_out_of_range_falls_back() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_land(p(0), "Source Land").id();
    let o0 = scenario.add_vanilla(p(0), 2, 2);
    let o1 = scenario.add_vanilla(p(1), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    let ability = zone_choice_ability(
        ZoneChoiceChooser::Opponent,
        ZoneOwner::AllOwners,
        vec![TargetRef::Player(p(3))],
        source,
        p(0),
    );
    let mut events = Vec::new();
    crate::game::effects::resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("zone choice resolution must succeed");
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
            assert_eq!(*player, p(1), "out-of-range P3 replaced by fallback P1");
            assert_eq!(
                cards.iter().copied().collect::<BTreeSet<_>>(),
                BTreeSet::from([o0, o1]),
                "the fallback chooses over the dual pool"
            );
        }
        other => panic!("expected the fallback's zone choice, got {other:?}"),
    }
}

/// V-P3a-06 hostile: a pre-targeted opponent in range is asked directly
/// (first branch: the targeted-membership check — P5, not the fallback P1).
#[test]
fn zone_choice_targeted_opponent_in_range_asked_directly() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_land(p(0), "Source Land").id();
    let o0 = scenario.add_vanilla(p(0), 2, 2);
    let o1 = scenario.add_vanilla(p(1), 2, 2);
    let o5 = scenario.add_vanilla(p(5), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    let ability = zone_choice_ability(
        ZoneChoiceChooser::Opponent,
        ZoneOwner::AllOwners,
        vec![TargetRef::Player(p(5))],
        source,
        p(0),
    );
    let mut events = Vec::new();
    crate::game::effects::resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("zone choice resolution must succeed");
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
            assert_eq!(*player, p(5), "in-range P5 asked directly, no fallback");
            // P5-range {P4,P5,P0} ∩ P0-range {P5,P0,P1} over {o0,o1,o5}.
            assert_eq!(
                cards.iter().copied().collect::<BTreeSet<_>>(),
                BTreeSet::from([o0, o5]),
                "P5's pool is P5-range ∩ P0-range"
            );
        }
        other => panic!("expected P5's zone choice, got {other:?}"),
    }
    let _ = o1;
}

fn declared_player_zone_choice_root(
    declared_target: PlayerId,
    source: ObjectId,
    controller: PlayerId,
) -> (ResolvedAbility, ChosenGroupId) {
    let group = ChosenGroupId::declared_player(0);
    let mut inner = zone_choice_ability(
        ZoneChoiceChooser::DeclaredPlayer { group },
        ZoneOwner::AllOwners,
        vec![],
        source,
        controller,
    );
    inner.kind = AbilityKind::Spell;
    let mut root = ResolvedAbility::new(
        Effect::TargetOnly {
            target: TargetFilter::Opponent,
        },
        vec![TargetRef::Player(declared_target)],
        source,
        controller,
    );
    root.kind = AbilityKind::Spell;
    root.declares_chosen_group = Some(group);
    root.sub_ability = Some(Box::new(inner));
    (root, group)
}

/// V-P3a-06 (DeclaredPlayer, stack-illegal): a declared opponent marked
/// illegal by CR 608.2b/801.4 on the stack path still substitutes to the
/// closest opponent left (CR 801.5c), with the dual-range pool.
#[test]
fn zone_choice_declared_player_out_of_range_stack_illegal_falls_back() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_land(p(0), "Source Land").id();
    let o0 = scenario.add_vanilla(p(0), 2, 2);
    let o1 = scenario.add_vanilla(p(1), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    let (root, _group) = declared_player_zone_choice_root(p(3), source, p(0));
    let mut stack_root = root.clone();
    stack_root.illegal_target_slots = vec![0];
    let inner = root.sub_ability.as_ref().unwrap().as_ref().clone();
    runner.state_mut().stack.push_back(StackEntry {
        id: ObjectId(999_001),
        source_id: source,
        controller: p(0),
        kind: StackEntryKind::Spell {
            card_id: CardId(0),
            ability: Some(Box::new(stack_root)),
            casting_variant: CastingVariant::Normal,
            actual_mana_spent: 0,
        },
    });
    let mut events = Vec::new();
    crate::game::effects::resolve_ability_chain(runner.state_mut(), &inner, &mut events, 0)
        .expect("out-of-range declared chooser must fall back, not MissingParam");
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
            assert_eq!(*player, p(1), "out-of-range P3 replaced by fallback P1");
            assert_eq!(
                cards.iter().copied().collect::<BTreeSet<_>>(),
                BTreeSet::from([o0, o1]),
                "the fallback chooses over the dual pool"
            );
        }
        other => panic!("expected fallback's zone choice, got {other:?}"),
    }
}

/// V-P3a-06 (DeclaredPlayer, off-stack live): an out-of-range declared
/// opponent on the live (unstamped) path also substitutes to the closest
/// opponent left (CR 801.5c).
#[test]
fn zone_choice_declared_player_out_of_range_live_falls_back() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_land(p(0), "Source Land").id();
    let o0 = scenario.add_vanilla(p(0), 2, 2);
    let o1 = scenario.add_vanilla(p(1), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    let (root, _group) = declared_player_zone_choice_root(p(3), source, p(0));
    let inner = root.sub_ability.as_ref().unwrap().as_ref().clone();
    runner.state_mut().stack.push_back(StackEntry {
        id: ObjectId(999_003),
        source_id: source,
        controller: p(0),
        kind: StackEntryKind::Spell {
            card_id: CardId(0),
            ability: Some(Box::new(root)),
            casting_variant: CastingVariant::Normal,
            actual_mana_spent: 0,
        },
    });
    let mut events = Vec::new();
    crate::game::effects::resolve_ability_chain(runner.state_mut(), &inner, &mut events, 0)
        .expect("live out-of-range declared chooser must fall back");
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
            assert_eq!(*player, p(1), "out-of-range P3 replaced by fallback P1");
            assert_eq!(
                cards.iter().copied().collect::<BTreeSet<_>>(),
                BTreeSet::from([o0, o1]),
                "the fallback chooses over the dual pool"
            );
        }
        other => panic!("expected fallback's zone choice, got {other:?}"),
    }
}

/// V-P3a-06 (DeclaredPlayer hostile): an in-range declared opponent is asked
/// directly, never substituted.
#[test]
fn zone_choice_declared_player_in_range_asked_directly() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_land(p(0), "Source Land").id();
    let o0 = scenario.add_vanilla(p(0), 2, 2);
    let o1 = scenario.add_vanilla(p(1), 2, 2);
    let o5 = scenario.add_vanilla(p(5), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    let (root, _group) = declared_player_zone_choice_root(p(5), source, p(0));
    let inner = root.sub_ability.as_ref().unwrap().as_ref().clone();
    runner.state_mut().stack.push_back(StackEntry {
        id: ObjectId(999_004),
        source_id: source,
        controller: p(0),
        kind: StackEntryKind::Spell {
            card_id: CardId(0),
            ability: Some(Box::new(root)),
            casting_variant: CastingVariant::Normal,
            actual_mana_spent: 0,
        },
    });
    let mut events = Vec::new();
    crate::game::effects::resolve_ability_chain(runner.state_mut(), &inner, &mut events, 0)
        .expect("in-range declared chooser must resolve directly");
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
            assert_eq!(*player, p(5), "in-range P5 asked directly, no fallback");
            assert_eq!(
                cards.iter().copied().collect::<BTreeSet<_>>(),
                BTreeSet::from([o0, o5]),
                "P5's pool is P5-range ∩ P0-range"
            );
        }
        other => panic!("expected P5's zone choice, got {other:?}"),
    }
    let _ = o1;
}

/// V-P3a-06 (DeclaredPlayer departed): a departed declared opponent still
/// returns `MissingParam` (no substitution for CR 800.4a).
#[test]
fn zone_choice_declared_player_departed_returns_missing_param() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_land(p(0), "Source Land").id();
    let _o0 = scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    runner.state_mut().players[3].is_eliminated = true;

    let (root, _group) = declared_player_zone_choice_root(p(3), source, p(0));
    let mut stack_root = root.clone();
    stack_root.illegal_target_slots = vec![0];
    let inner = root.sub_ability.as_ref().unwrap().as_ref().clone();
    runner.state_mut().stack.push_back(StackEntry {
        id: ObjectId(999_002),
        source_id: source,
        controller: p(0),
        kind: StackEntryKind::Spell {
            card_id: CardId(0),
            ability: Some(Box::new(stack_root)),
            casting_variant: CastingVariant::Normal,
            actual_mana_spent: 0,
        },
    });
    let mut events = Vec::new();
    let result = crate::game::effects::resolve_effect(runner.state_mut(), &inner, &mut events);
    assert!(
        matches!(result, Err(EffectError::MissingParam(_))),
        "departed declared chooser must remain MissingParam, got {result:?}"
    );
}

/// Attach `effects` (head-first) to a tapped-cost artifact ability, the
/// Each-iteration production entry (mirrors the typed per-player zone-choice
/// tests: the iteration parks stack-bound frames, so it resolves via
/// activation, not a bare chain).
fn each_ability_source(
    scenario: &mut GameScenario,
    controller: PlayerId,
    effects: Vec<Effect>,
) -> ObjectId {
    let tail = AbilityDefinition::new(
        AbilityKind::Database,
        Effect::GainLife {
            amount: QuantityExpr::Fixed { value: 1 },
            player: TargetFilter::Controller,
        },
    );
    let mut ability = effects.into_iter().rev().fold(tail, |mut tail, effect| {
        tail.sub_link = SubAbilityLink::SequentialSibling;
        let mut head = AbilityDefinition::new(AbilityKind::Database, effect);
        head.sub_ability = Some(Box::new(tail));
        head
    });
    ability.kind = AbilityKind::Activated;
    scenario
        .add_artifact_from_oracle(controller, "Choice source", "")
        .with_ability_definition(ability.cost(AbilityCost::Tap))
        .id()
}

fn each_opponents_graveyard_choice() -> Effect {
    Effect::ChooseFromZone {
        count: 1,
        zone: Zone::Graveyard,
        additional_zones: vec![],
        zone_owner: ZoneOwner::Each(PerPlayerScope::Opponents),
        filter: Some(TargetFilter::Typed(TypedFilter::creature())),
        chooser: ZoneChoiceChooser::Each(DistributedZoneChoice::Scope(PerPlayerScope::Opponents)),
        candidate_source: ZoneChoiceCandidateSource::Direct,
        reciprocal_role: None,
        gather_role: None,
        up_to: false,
        selection: CardSelectionMode::Chosen,
        constraint: None,
    }
}

fn activate_each_source(runner: &mut GameRunner, source: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        })
        .expect("activation must succeed");
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
}

/// V-P3a-07: an "each opponent chooses" zone iteration prompts only
/// in-controller-range seats in APNAP order, with NO substitution
/// (CR 801.5c N/A pin). P2/P3/P4 hold non-empty pools yet are never prompted.
#[test]
fn each_opponent_zone_iteration_skips_out_of_range_seats() {
    let mut scenario = six_seat_range_one();
    for seat in 0..6 {
        scenario.add_creature_to_graveyard(p(seat), &format!("Seat {seat} Creature"), 2, 2);
    }
    let source = each_ability_source(&mut scenario, p(0), vec![each_opponents_graveyard_choice()]);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    activate_each_source(&mut runner, source);

    // Drive the whole iteration, recording every prompted seat.
    let mut prompted: Vec<PlayerId> = Vec::new();
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ChooseFromZoneChoice {
                player,
                cards,
                prior_choices,
                ..
            } => {
                // Reach-guard: each seat chooses over its own non-empty pool,
                // and earlier seats' picks are recorded (P5 sees P1's pick).
                assert_eq!(cards.len(), 1, "each seat holds exactly one creature");
                if player == p(5) {
                    assert!(
                        !prior_choices.is_empty(),
                        "P1's pick must be recorded before P5 chooses"
                    );
                }
                prompted.push(player);
                runner
                    .act(GameAction::SelectCards { cards })
                    .expect("each seat's choice must succeed");
            }
            _ => break,
        }
    }
    assert_eq!(
        prompted,
        vec![p(1), p(5)],
        "only in-range seats prompted, in APNAP order, no substitution"
    );
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ),
        "the iteration must complete, got {:?}",
        runner.state().waiting_for
    );
}

/// Coin of Fate (verbatim Oracle from the production card-data export —
/// never paraphrase: a paraphrase can take a different parser branch).
/// Artifact {1}{W}.
const COIN_OF_FATE: &str = "When this artifact enters, surveil 1.\n{3}{W}, {T}, Exile two creature cards from your graveyard, Sacrifice this artifact: An opponent chooses one of the exiled cards. You put that card on the bottom of your library and return the other to the battlefield tapped. You become the monarch.";

/// Drive a Coin of Fate activation through its cost windows until the
/// opponent-chooser designation opens. `cost_cards` selects the exile-cost
/// payment when offered.
fn activate_coin_until_designation(
    runner: &mut GameRunner,
    coin: ObjectId,
    cost_cards: &[ObjectId],
) {
    let index = runner.state().objects[&coin]
        .abilities
        .iter()
        .position(|a| a.cost.is_some())
        .expect("Coin must carry its activated ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: coin,
            ability_index: index,
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        })
        .expect("activation must be available");
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ChooseFromZoneOpponentChooser { .. } => return,
            WaitingFor::PayCost { choices, count, .. } => {
                let selection: Vec<ObjectId> = cost_cards
                    .iter()
                    .copied()
                    .filter(|id| choices.contains(id))
                    .collect();
                let selection = if selection.len() == count {
                    selection
                } else {
                    choices.iter().copied().take(count).collect()
                };
                runner
                    .act(GameAction::SelectCards { cards: selection })
                    .expect("cost payment must be accepted");
            }
            WaitingFor::ManaPayment { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("mana must finalize from the pool");
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("unexpected wait during Coin activation: {other:?}"),
        }
    }
    panic!("the chooser designation never opened");
}

/// V-P3a-05 hostile: the CostPaidObjects-source pool (Coin-of-Fate shape)
/// routes through the same dual-gated choke (first branch: the C3
/// post-filter AFTER `retain_matching_candidates`) — the funnel offers
/// exactly the cost-exiled set on a limited board, never unrelated exiled
/// cards, and the choice dispositions exactly.
#[test]
fn zone_choice_cost_paid_pool_dual_filtered() {
    let mut scenario = six_seat_range_one();
    let coin = scenario
        .add_artifact_from_oracle(p(0), "Coin of Fate", COIN_OF_FATE)
        .id();
    let grave_a = scenario
        .add_creature_to_graveyard(p(0), "Graveyard Bear A", 2, 2)
        .id();
    let grave_b = scenario
        .add_creature_to_graveyard(p(0), "Graveyard Bear B", 3, 3)
        .id();
    // An unrelated card already in exile: the funnel must not offer it.
    let stale_exile = scenario
        .add_creature_to_exile(p(0), "Unrelated Exiled Creature", 4, 4)
        .id();
    let library_filler = scenario.add_card_to_library_top(p(0), "Library Filler");
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // Fund AFTER the turn-begin entry (a fresh game drains staged pools).
    add_mana(runner.state_mut(), p(0), ManaType::White, 4);

    activate_coin_until_designation(&mut runner, coin, &[grave_a, grave_b]);
    runner
        .act(GameAction::ChooseZoneOpponentChooser { opponent: p(1) })
        .expect("designating P1 must succeed");
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
            assert_eq!(*player, p(1));
            assert_eq!(
                cards.iter().copied().collect::<BTreeSet<_>>(),
                BTreeSet::from([grave_a, grave_b]),
                "the funnel offers exactly the cost-exiled set"
            );
            assert!(
                !cards.contains(&stale_exile),
                "the funnel never offers unrelated exiled cards"
            );
        }
        other => panic!("expected P1's zone choice, got {other:?}"),
    }
    // Dispositions exact: the pick to the library bottom, the other returned
    // tapped, P0 the monarch.
    runner
        .act(GameAction::SelectCards {
            cards: vec![grave_a],
        })
        .expect("P1's pick must succeed");
    runner.advance_until_stack_empty();
    let state = runner.state();
    let library: Vec<ObjectId> = state.players[0].library.iter().copied().collect();
    assert_eq!(
        library.last(),
        Some(&grave_a),
        "the pick goes to the library bottom"
    );
    assert_eq!(state.objects[&grave_b].zone, Zone::Battlefield);
    assert!(state.objects[&grave_b].tapped, "the other returns tapped");
    assert_eq!(state.monarch, Some(p(0)), "P0 becomes the monarch");
    assert!(
        !library.contains(&library_filler) || library.first() == Some(&library_filler),
        "the filler stays on top"
    );
}

/// V-P3a-05 hostile (directional bite): the chooser half empties a
/// CostPaidObjects pool whose exiled cards sit outside the chooser's range.
/// P1 at range 0: both P0-owned exiled cards fail P1's half, so no zone
/// prompt opens (CR 609.3 skip) and the resolution continues without wedging.
#[test]
fn zone_choice_cost_paid_pool_emptied_by_chooser_half_skips() {
    let mut scenario = n_seat_limited(6, 1, BTreeMap::from([(p(1), 0)]));
    let coin = scenario
        .add_artifact_from_oracle(p(0), "Coin of Fate", COIN_OF_FATE)
        .id();
    let grave_a = scenario
        .add_creature_to_graveyard(p(0), "Graveyard Bear A", 2, 2)
        .id();
    let grave_b = scenario
        .add_creature_to_graveyard(p(0), "Graveyard Bear B", 3, 3)
        .id();
    scenario.add_card_to_library_top(p(0), "Library Filler");
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    assert_eq!(
        in_range_set(runner.state(), p(1)),
        BTreeSet::from([p(1)]),
        "premise: P1 at range 0 reaches only self"
    );
    add_mana(runner.state_mut(), p(0), ManaType::White, 4);

    activate_coin_until_designation(&mut runner, coin, &[grave_a, grave_b]);
    // P1 is designatable (P1 ∈ P0-range) but their pool is empty.
    runner
        .act(GameAction::ChooseZoneOpponentChooser { opponent: p(1) })
        .expect("designating P1 must succeed");
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ),
        "a pool the chooser half empties raises no prompt (609.3), got {:?}",
        runner.state().waiting_for
    );
    runner.advance_until_stack_empty();
    // Nothing chosen: both stay exiled, no wedge.
    assert_eq!(runner.state().objects[&grave_a].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&grave_b].zone, Zone::Exile);
}

/// Mizzix's Mastery (verbatim Oracle, Scryfall) — the copy engine for V-P3a-08.
const MIZZIXS_MASTERY: &str = "Exile target card that's an instant or sorcery from your graveyard. For each card exiled this way, copy it, and you may cast the copy without paying its mana cost. Exile Mizzix's Mastery.\nOverload {5}{R}{R}{R} (You may cast this spell for its overload cost. If you do, change \"target\" in its text to \"each.\")";

/// Mechanic-level villainous instant (single typed slot, no "you don't
/// control" restriction): the only slot is announcer-announced, so a
/// zero-in-range board still has legal targets for the fallback announcer.
const FATEBOLT: &str = "~ deals 3 damage to target creature of an opponent's choice.";

fn pass_to_choice(runner: &mut GameRunner) {
    for _ in 0..32 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            return;
        }
        assert!(!runner.state().stack.is_empty(), "reach: the stack drained");
        runner.act(GameAction::PassPriority).expect("pass");
    }
    panic!("no choice opened");
}

/// Cast a zero-cost Mizzix's Mastery at `offering` (in P0's graveyard),
/// choose to cast the copy, and return at the copy's first announcement
/// prompt.
fn mastery_copy_at_announcement(scenario: GameScenario, offering: ObjectId) -> GameRunner {
    let mut scenario = scenario;
    let mastery = scenario
        .add_spell_to_hand(p(0), "Mizzix's Mastery", false)
        .from_oracle_text_with_keywords(&["Overload"], MIZZIXS_MASTERY)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    runner.cast(mastery).target_object(offering).commit();
    pass_to_choice(&mut runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ),
        "reach: Mizzix offers the copy, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![offering],
        })
        .expect("cast the copy");
    // Reach-guard: the copy left the choice prompt. Fresh copies travel the
    // normal cast flow (upstream's resolution-election authority), not the
    // CopyRetarget walk — the fallback/election assertions below pin the
    // same 801.5c behavior through the promptless (C5 + auto-target),
    // `TargetSelection`, or `ChooseAnnouncingOpponent` shapes.
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ),
        "the copy offer must resolve, got {:?}",
        runner.state().waiting_for
    );
    runner
}

/// V-P3a-08: a copied villainous spell with no in-range opponent seats the
/// 801.5c fallback as announcer with NO election prompt (CR 801.5c, C4).
/// The fallback announces over the dual (announcer ∩ controller) pool and
/// the copy resolves.
#[test]
fn copy_walk_zero_in_range_fallback_announces_without_election() {
    let mut scenario = six_seat_p0_range_zero();
    let offering = scenario
        .add_spell_to_graveyard(p(0), "Fatebolt", true)
        .from_oracle_text(FATEBOLT)
        .id();
    // P0's bear: the only target in P0-range-0 (every slot is
    // announcer-announced, so the fallback still has a legal target).
    // Toughness 9: it survives the 3 damage, so the mark is assertable.
    let bear = scenario.add_creature(p(0), "P0 Bear", 2, 9).id();
    let mut runner = mastery_copy_at_announcement(scenario, offering);

    // No election and no prompt: with a single legal target the announcement
    // completes immediately — the copy is stacked with the fallback stamped
    // (same auto-target shape as the hand-cast V-P3a-20 above).
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseAnnouncingOpponent { .. } | WaitingFor::TargetSelection { .. }
        ),
        "fallback ⇒ no election and no prompt, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().stack.len(), 1, "the copy is stacked");
    {
        let entry = runner.state().stack.iter().next().unwrap();
        let ability = entry.ability().expect("stacked copy ability");
        assert_eq!(
            ability.context.announcing_opponent,
            Some(p(1)),
            "C5 stamps the P1 fallback directly (no prompt)"
        );
        assert_eq!(
            ability.targets,
            vec![TargetRef::Object(bear)],
            "the single legal target is announced"
        );
    }
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&bear].damage_marked(crate::game::object_reads::Reader::Outside),
        3,
        "the fallback-announced copy resolves for 3"
    );
}

/// V-P3a-08: with two in-range opponents the copy runs the real election over
/// the P2-gated set (candidates prove `walk.player` is the copy controller);
/// an out-of-range write-in is refused; the elected announcer's slots offer
/// the dual pool.
#[test]
fn copy_walk_election_membership_and_dual_slots() {
    let mut scenario = six_seat_range_one();
    let offering = scenario
        .add_spell_to_graveyard(p(0), "Fatebolt", true)
        .from_oracle_text(FATEBOLT)
        .id();
    let bear_p0 = scenario.add_creature(p(0), "P0 Bear", 2, 9).id();
    let bear_p5 = scenario.add_creature(p(5), "P5 Bear", 2, 9).id();
    let mut runner = mastery_copy_at_announcement(scenario, offering);

    // The election runs over choosable_opponents(P0) = {P1,P5}: the set
    // proves the copy controller elects (hostile).
    match &runner.state().waiting_for {
        WaitingFor::ChooseAnnouncingOpponent {
            player, candidates, ..
        } => {
            assert_eq!(*player, p(0), "the caster elects");
            assert_eq!(
                candidates.iter().copied().collect::<BTreeSet<_>>(),
                BTreeSet::from([p(1), p(5)]),
                "election over P0's in-range opponents"
            );
        }
        other => panic!("expected the announcer election, got {other:?}"),
    }
    // Membership: an out-of-range write-in is refused.
    let refused = runner.act(GameAction::ChooseAnnouncingOpponent { opponent: p(3) });
    assert!(
        refused.is_err(),
        "electing out-of-range P3 must be refused, got {refused:?}"
    );
    runner
        .act(GameAction::ChooseAnnouncingOpponent { opponent: p(1) })
        .expect("electing P1 must succeed");
    // P1's slot: announcer ∩ controller — the live offer (not the slot's
    // broad pool) is dual-narrowed, so P5's bear (out of P1's range) is
    // refused while P0's bear (in both ranges) is offered.
    match &runner.state().waiting_for {
        WaitingFor::TargetSelection {
            pending_cast,
            target_slots,
            ..
        } => {
            assert_eq!(
                pending_cast.ability.context.announcing_opponent,
                Some(p(1)),
                "P1 announces the villainous slot"
            );
            assert_eq!(target_slots.len(), 1, "Fatebolt's one creature slot");
            assert_eq!(
                target_slots[0].chooser,
                Some(p(1)),
                "the elected P1 announces the slot"
            );
            let offered = current_object_offer(&runner.state().waiting_for);
            assert!(
                offered.contains(&bear_p0),
                "P0's bear (in both ranges) offered, got {offered:?}"
            );
            assert!(
                !offered.contains(&bear_p5),
                "P5's bear (out of P1's range) refused, got {offered:?}"
            );
        }
        other => panic!("expected P1's announcement, got {other:?}"),
    }
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear_p0)),
        })
        .expect("P1 announces P0's bear");
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&bear_p0].damage_marked(crate::game::object_reads::Reader::Outside),
        3,
        "the copy resolves for 3"
    );
}

/// Library of Lat-Nam (fixture-exact Oracle incl. the stored separators —
/// the fixture proves this text parses to a 700.2e modal with an Opponent
/// chooser). Sorcery {4}{U}.
const LIBRARY_OF_LAT_NAM: &str = "An opponent chooses one \u{2014}\n\u{2022} You draw three cards at the beginning of the next turn's upkeep.\n\u{2022} You search your library for a card, put that card into your hand, then shuffle.";

fn opponent_modal() -> ModalChoice {
    ModalChoice {
        min_choices: 1,
        max_choices: 1,
        mode_count: 2,
        chooser: PlayerFilter::Opponent,
        ..Default::default()
    }
}

/// V-P3a-09: a 700.2e modal with no in-range opponent names the 801.5c
/// fallback (spell-announcement path). Cast Library of Lat-Nam on the
/// all-out board: ModeChoice goes to P1 with no election, and the fallback's
/// mode choice completes.
/// Revert-failing: drop the C6 fallback ⇒ `unwrap_or(controller)` names P0.
#[test]
fn opponent_modal_all_out_fallback_chooses_modes() {
    let mut scenario = six_seat_p0_range_zero();
    let lat_nam = scenario
        .add_spell_to_hand_from_oracle(p(0), "Library of Lat-Nam", false, LIBRARY_OF_LAT_NAM)
        .id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    add_mana(runner.state_mut(), p(0), ManaType::Blue, 1);
    add_mana(runner.state_mut(), p(0), ManaType::Colorless, 4);

    let card_id = runner.state().objects[&lat_nam].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: lat_nam,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        })
        .expect("announcement must reach the mode choice");
    match &runner.state().waiting_for {
        WaitingFor::ModeChoice { player, modal, .. } => {
            assert_eq!(
                modal.chooser,
                PlayerFilter::Opponent,
                "premise: Lat-Nam parses to an opponent-chooser modal"
            );
            assert_eq!(*player, p(1), "the fallback P1 chooses the modes");
        }
        other => panic!("expected ModeChoice, got {other:?}"),
    }
    runner
        .act(GameAction::SelectModes { indices: vec![0] })
        .expect("the fallback's mode pick must succeed");
    runner.advance_until_stack_empty();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the fallback mode-choice must complete, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().stack.is_empty(),
        "the modal spell must resolve"
    );
}

/// V-P3a-09: the triggered-modal path consumes the same authority's full set
/// (no produced triggered 700.2e exists per D7, so the authority pin covers
/// both consumers): all-out ⇒ the fallback singleton, no prompt.
#[test]
fn opponent_modal_authority_names_fallback_singleton_all_out() {
    let mut scenario = six_seat_p0_range_zero();
    let source = scenario.add_land(p(0), "Source Land").id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    let candidates = crate::game::ability_utils::modal_chooser_candidates(
        runner.state(),
        &opponent_modal(),
        p(0),
        source,
    );
    assert_eq!(
        candidates,
        vec![p(1)],
        "all-out ⇒ the fallback singleton (no election prompt)"
    );
}

/// V-P3a-09 hostile: two in-range opponents ⇒ the real election set (first
/// branch: candidates-len — the existing shape, no fallback).
#[test]
fn opponent_modal_two_in_range_yields_election_set() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_land(p(0), "Source Land").id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    let candidates = crate::game::ability_utils::modal_chooser_candidates(
        runner.state(),
        &opponent_modal(),
        p(0),
        source,
    );
    assert_eq!(
        candidates.iter().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([p(1), p(5)]),
        "two in-range ⇒ both candidates (existing election shape)"
    );
}

/// V-P3a-09 reach-guard: Controller-chooser modals are unaffected.
#[test]
fn controller_modal_unaffected() {
    let mut scenario = six_seat_p0_range_zero();
    let source = scenario.add_land(p(0), "Source Land").id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    let modal = ModalChoice {
        chooser: PlayerFilter::Controller,
        ..Default::default()
    };
    let candidates =
        crate::game::ability_utils::modal_chooser_candidates(runner.state(), &modal, p(0), source);
    assert_eq!(candidates, vec![p(0)]);
}

/// Make an Example (test-exact Oracle — the integration test proves this
/// text parses to battlefield SeparateIntoPiles). Sorcery {3}{B}.
const MAKE_AN_EXAMPLE: &str = "Each opponent separates the creatures they control into two piles. For each opponent, you choose one of their piles. Each opponent sacrifices the creatures in their chosen pile.";

/// V-P3a-10: battlefield pile subjects with empty in-range pools are skipped
/// silently (C7 verify-only — current = correct). Only P5 holds creatures:
/// P1–P4 (in-range-empty and out-of-range alike) are never prompted; P5's
/// pool is exact; the chosen pile is sacrificed.
#[test]
fn battlefield_piles_skip_empty_pool_subjects_silently() {
    let mut scenario = six_seat_range_one();
    let a5 = scenario.add_creature(p(5), "P5 Bear A", 2, 2).id();
    let b5 = scenario.add_creature(p(5), "P5 Bear B", 3, 3).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(p(0), "Make an Example", false, MAKE_AN_EXAMPLE)
        .id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    add_mana(runner.state_mut(), p(0), ManaType::Black, 1);
    add_mana(runner.state_mut(), p(0), ManaType::Colorless, 3);

    runner.cast(spell).resolve();
    // Drive every partition + choice, recording prompted subjects.
    let mut partitioned: Vec<PlayerId> = Vec::new();
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::SeparatePilesPartition {
                player, eligible, ..
            } => {
                partitioned.push(player);
                let pile_a = eligible.iter().copied().take(1).collect();
                runner
                    .act(GameAction::SubmitPilePartition { pile_a })
                    .expect("partition must succeed");
            }
            WaitingFor::SeparatePilesChoice { .. } => {
                runner
                    .act(GameAction::ChoosePile { pile: PileSide::A })
                    .expect("pile choice must succeed");
            }
            _ => break,
        }
    }
    assert_eq!(
        partitioned,
        vec![p(5)],
        "only the non-empty-pool subject is prompted"
    );
    // Reach-guard: the chosen pile is sacrificed, the other stays.
    assert_eq!(runner.state().objects[&a5].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&b5].zone, Zone::Battlefield);
}

/// V-P3a-10: full board — middle out-of-range subjects are prompted with
/// EMPTY eligible sets (vacuous: zero candidates offered, so no range rule
/// engages — unlike votes, an empty partition cannot wedge, so no skip is
/// needed) and record empty partitions; in-range pools are exact and the
/// stolen-away permanent sorts by CONTROLLER authority (hostile).
#[test]
fn battlefield_piles_middle_empties_prompted_vacuous_and_pools_exact() {
    let mut scenario = six_seat_range_one();
    let a1 = scenario.add_creature(p(1), "P1 Bear A", 2, 2).id();
    let b1 = scenario.add_creature(p(1), "P1 Bear B", 3, 3).id();
    // Stolen-away geometry: owned by out-of-range P2, controlled by P1.
    let stolen = scenario.add_creature(p(2), "Stolen Bear", 2, 2).id();
    let a5 = scenario.add_creature(p(5), "P5 Bear A", 2, 2).id();
    let b5 = scenario.add_creature(p(5), "P5 Bear B", 3, 3).id();
    let y2 = scenario.add_creature(p(2), "P2 Bear", 2, 2).id();
    let c3 = scenario.add_creature(p(3), "P3 Bear", 2, 2).id();
    let c4 = scenario.add_creature(p(4), "P4 Bear", 2, 2).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(p(0), "Make an Example", false, MAKE_AN_EXAMPLE)
        .id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // Stolen-away: controller is a Layer-2 derived property (reset from
    // `base_controller` every layer pass), so set the base, not just the
    // derived field.
    {
        let obj = runner.state_mut().objects.get_mut(&stolen).unwrap();
        obj.base_controller = Some(p(1));
        obj.controller = p(1);
    }
    add_mana(runner.state_mut(), p(0), ManaType::Black, 1);
    add_mana(runner.state_mut(), p(0), ManaType::Colorless, 3);

    runner.cast(spell).resolve();
    // First partition: P1's pool is controller-keyed (includes the stolen
    // bear) and range-exact (nothing out-of-controller-range leaks in).
    let mut partitioned: Vec<PlayerId> = Vec::new();
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::SeparatePilesPartition {
                player, eligible, ..
            } => {
                partitioned.push(player);
                if player == p(1) {
                    assert_eq!(
                        eligible.iter().copied().collect::<BTreeSet<_>>(),
                        BTreeSet::from([a1, b1, stolen]),
                        "P1's pool is controller-keyed + controller-range-exact"
                    );
                } else if player == p(5) {
                    assert_eq!(
                        eligible.iter().copied().collect::<BTreeSet<_>>(),
                        BTreeSet::from([a5, b5]),
                    );
                } else {
                    assert!(
                        eligible.is_empty(),
                        "{player:?} (out of range) must see an empty pool"
                    );
                }
                let pile_a = eligible.iter().copied().take(1).collect();
                runner
                    .act(GameAction::SubmitPilePartition { pile_a })
                    .expect("partition must succeed");
            }
            WaitingFor::SeparatePilesChoice { .. } => {
                runner
                    .act(GameAction::ChoosePile { pile: PileSide::A })
                    .expect("pile choice must succeed");
            }
            _ => break,
        }
    }
    assert_eq!(
        partitioned,
        vec![p(1), p(2), p(3), p(4), p(5)],
        "APNAP subject order; middle empties prompted vacuously"
    );
    // Reach-guard: chosen piles sacrificed (first-eligible each), others stay.
    assert_eq!(runner.state().objects[&a1].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&b1].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&a5].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&b5].zone, Zone::Battlefield);
    for id in [y2, c3, c4, stolen] {
        assert_eq!(
            runner.state().objects[&id].zone,
            Zone::Battlefield,
            "{id:?} untouched (empty or unchosen piles)"
        );
    }
}

/// Fact or Fiction (test-exact Oracle — the integration test proves this
/// text parses to private-library SeparateIntoPiles). Instant {3}{U}.
const FACT_OR_FICTION: &str = "Reveal the top five cards of your library. An opponent separates those cards into two piles. Put one pile into your hand and the other into your graveyard.";

fn fof_board(scenario: &mut GameScenario) -> (Vec<ObjectId>, ObjectId) {
    // add_card_to_library_top inserts at index 0: add in reverse so LibCard0
    // ends up on top.
    let mut lib_cards = Vec::new();
    for i in (0..5).rev() {
        lib_cards.push(scenario.add_card_to_library_top(p(0), &format!("LibCard{i}")));
    }
    lib_cards.reverse();
    let fof = scenario
        .add_spell_to_hand_from_oracle(p(0), "Fact or Fiction", true, FACT_OR_FICTION)
        .id();
    (lib_cards, fof)
}

/// Answer the open partition (pile A = first three) + P0's pile choice
/// (pile A), then assert exact 5-card accounting.
fn drive_fof_partition_and_assert(
    runner: &mut GameRunner,
    lib_cards: &[ObjectId],
    separator: PlayerId,
) {
    match &runner.state().waiting_for {
        WaitingFor::SeparatePilesPartition {
            player, eligible, ..
        } => {
            assert_eq!(*player, separator, "the separator partitions");
            assert_eq!(eligible.len(), 5, "all five revealed cards eligible");
        }
        other => panic!("expected SeparatePilesPartition, got {other:?}"),
    }
    runner
        .act(GameAction::SubmitPilePartition {
            pile_a: lib_cards[0..3].to_vec(),
        })
        .expect("partition accepted");
    match &runner.state().waiting_for {
        WaitingFor::SeparatePilesChoice { player, .. } => {
            assert_eq!(*player, p(0), "the controller chooses");
        }
        other => panic!("expected SeparatePilesChoice, got {other:?}"),
    }
    runner
        .act(GameAction::ChoosePile { pile: PileSide::A })
        .expect("pile choice accepted");
    let state = runner.state();
    let hand: BTreeSet<ObjectId> = state.players[0].hand.iter().copied().collect();
    let grave: BTreeSet<ObjectId> = state.players[0].graveyard.iter().copied().collect();
    assert_eq!(
        hand,
        lib_cards[0..3].iter().copied().collect(),
        "chosen pile (A) to hand"
    );
    assert!(
        lib_cards[3..5].iter().all(|id| grave.contains(id)),
        "unchosen pile (B) to graveyard"
    );
}

/// V-P3a-11: FoF separator election over the gated set (≥2 in-range).
#[test]
fn fact_or_fiction_election_over_gated_set() {
    let mut scenario = six_seat_range_one();
    let (lib_cards, fof) = fof_board(&mut scenario);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    add_mana(runner.state_mut(), p(0), ManaType::Blue, 1);
    add_mana(runner.state_mut(), p(0), ManaType::Colorless, 3);

    let outcome = runner.cast(fof).resolve();
    match outcome.final_waiting_for() {
        WaitingFor::SeparatePilesChooseOpponent { candidates, .. } => {
            assert_eq!(
                candidates.iter().copied().collect::<BTreeSet<_>>(),
                BTreeSet::from([p(1), p(5)]),
                "election over P0's in-range opponents"
            );
        }
        other => panic!("expected the separator election, got {other:?}"),
    }
    runner
        .act(GameAction::ChoosePileOpponent { opponent: p(1) })
        .expect("electing P1 must succeed");
    drive_fof_partition_and_assert(&mut runner, &lib_cards, p(1));
}

/// V-P3a-11: FoF with one in-range opponent binds directly (no election).
#[test]
fn fact_or_fiction_singleton_binds_directly() {
    let mut scenario = six_seat_range_one();
    let (lib_cards, fof) = fof_board(&mut scenario);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    runner.state_mut().players[5].is_eliminated = true;
    add_mana(runner.state_mut(), p(0), ManaType::Blue, 1);
    add_mana(runner.state_mut(), p(0), ManaType::Colorless, 3);

    let outcome = runner.cast(fof).resolve();
    assert!(
        !matches!(
            outcome.final_waiting_for(),
            WaitingFor::SeparatePilesChooseOpponent { .. }
        ),
        "singleton ⇒ direct bind, no election, got {:?}",
        outcome.final_waiting_for()
    );
    drive_fof_partition_and_assert(&mut runner, &lib_cards, p(1));
}

/// V-P3a-11: FoF with zero in-range opponents seats the 801.5c fallback
/// (no election prompt).
/// Revert-failing: drop the fallback ⇒ the 0-board wedges or 609.3 no-ops
/// (wrong: 801.5c demands the fallback choice).
#[test]
fn fact_or_fiction_zero_in_range_falls_back() {
    let mut scenario = six_seat_p0_range_zero();
    let (lib_cards, fof) = fof_board(&mut scenario);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    add_mana(runner.state_mut(), p(0), ManaType::Blue, 1);
    add_mana(runner.state_mut(), p(0), ManaType::Colorless, 3);

    let outcome = runner.cast(fof).resolve();
    assert!(
        !matches!(
            outcome.final_waiting_for(),
            WaitingFor::SeparatePilesChooseOpponent { .. }
        ),
        "fallback ⇒ no election, got {:?}",
        outcome.final_waiting_for()
    );
    drive_fof_partition_and_assert(&mut runner, &lib_cards, p(1));
}

/// V-P3a-11 hostile: a targeted (announced) separator outside the
/// controller's range is NOT 801.5c-substituted — the illegal TARGET no-ops
/// at the `begin` membership check (first branch: `candidates.contains`).
/// Mechanic-level: FoF-shaped private piles with a TargetOpponent separator.
#[test]
fn fact_or_fiction_targeted_separator_out_of_range_no_ops() {
    let mut scenario = six_seat_range_one();
    for i in (0..5).rev() {
        scenario.add_card_to_library_top(p(0), &format!("LibCard{i}"));
    }
    let source = scenario.add_land(p(0), "Source Land").id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    let gain = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::GainLife {
            amount: QuantityExpr::Fixed { value: 1 },
            player: TargetFilter::Controller,
        },
    );
    let ability = ResolvedAbility::new(
        Effect::SeparateIntoPiles {
            partition_subject: VoterScope::EachOpponent,
            separator: Some(PileSeparator::TargetOpponent {
                target: TargetFilter::Opponent,
            }),
            pile_chooser: Some(PileChooser::Controller),
            pile_faces: None,
            object_filter: TargetFilter::Any,
            chooser: PlayerScope::Controller,
            chosen_pile_effect: Box::new(gain),
            pile_source: PileSource::RevealedFromLibraryTop {
                count: 5,
                disclosure: LibraryTopDisclosure::Revealed,
            },
            unchosen_pile_effect: None,
        },
        vec![TargetRef::Player(p(3))],
        source,
        p(0),
    );
    let mut events = Vec::new();
    crate::game::effects::resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("resolution must succeed");
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::SeparatePilesChooseOpponent { .. }
                | WaitingFor::SeparatePilesPartition { .. }
                | WaitingFor::SeparatePilesChoice { .. }
        ),
        "illegal targeted separator ⇒ 609.3 no-op, no prompt, got {:?}",
        runner.state().waiting_for
    );
}

fn add_plus_one(state: &mut GameState, id: ObjectId, count: u32) {
    state
        .objects
        .get_mut(&id)
        .unwrap()
        .counters_mut(Reader::Outside)
        .insert(CounterType::Plus1Plus1, count);
}

fn set_poison(state: &mut GameState, player: PlayerId, count: u32) {
    state
        .players
        .iter_mut()
        .find(|p| p.id == player)
        .unwrap()
        .poison_counters = count;
}

/// V-P3a-12: proliferate offers actor-range permanents AND players
/// (CR 801.5a, both arms — C9). 6-seat r1, P0 actor.
/// Revert-failing: drop the object half ⇒ P2's bear offered; drop the
/// player half ⇒ P3 offered.
#[test]
fn proliferate_offers_actor_range_permanents_and_players() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_land(p(0), "Source Land").id();
    let o0 = scenario.add_vanilla(p(0), 2, 2);
    let o5 = scenario.add_vanilla(p(5), 2, 2);
    let o2 = scenario.add_vanilla(p(2), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    add_plus_one(runner.state_mut(), o0, 1);
    add_plus_one(runner.state_mut(), o5, 1);
    add_plus_one(runner.state_mut(), o2, 1);
    set_poison(runner.state_mut(), p(0), 1);
    set_poison(runner.state_mut(), p(1), 1);
    set_poison(runner.state_mut(), p(3), 1);

    let ability = ResolvedAbility::new(Effect::Proliferate, vec![], source, p(0));
    let mut events = Vec::new();
    crate::game::effects::proliferate::resolve(runner.state_mut(), &ability, &mut events)
        .expect("proliferate must open its choice");
    match &runner.state().waiting_for {
        WaitingFor::ProliferateChoice { player, eligible } => {
            assert_eq!(*player, p(0), "the actor chooses");
            assert_eq!(
                eligible.iter().cloned().collect::<BTreeSet<_>>(),
                BTreeSet::from([
                    TargetRef::Object(o0),
                    TargetRef::Object(o5),
                    TargetRef::Player(p(0)),
                    TargetRef::Player(p(1)),
                ]),
                "eligible == actor-range subset on both arms"
            );
        }
        other => panic!("expected ProliferateChoice, got {other:?}"),
    }
    // Reach-guard: in-range permanent + player choosable; counters added.
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(o0), TargetRef::Player(p(1))],
        })
        .expect("choosing in-range recipients must succeed");
    assert_eq!(
        runner.state().objects[&o0]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&2),
        "the chosen permanent proliferates"
    );
    assert_eq!(
        runner
            .state()
            .players
            .iter()
            .find(|seat| seat.id == p(1))
            .unwrap()
            .poison_counters,
        2,
        "the chosen player proliferates"
    );
    assert_eq!(
        runner.state().objects[&o2]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&1),
        "the out-of-range permanent is untouched"
    );
}

/// V-P3a-12 hostile: a phased-out in-range permanent is refused by existence
/// first (CR 702.26b; first branch: `is_phased_in` precedes range).
#[test]
fn proliferate_refuses_phased_out_permanent_first() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_land(p(0), "Source Land").id();
    let o5 = scenario.add_vanilla(p(5), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    add_plus_one(runner.state_mut(), o5, 1);
    // Phase out the OBJECT (player-phased-out does not phase their permanents).
    runner
        .state_mut()
        .objects
        .get_mut(&o5)
        .unwrap()
        .phase_status = crate::game::game_object::PhaseStatus::PhasedOut {
        cause: crate::game::game_object::PhaseOutCause::Directly,
    };

    let ability = ResolvedAbility::new(Effect::Proliferate, vec![], source, p(0));
    let mut events = Vec::new();
    crate::game::effects::proliferate::resolve(runner.state_mut(), &ability, &mut events)
        .expect("proliferate must resolve");
    // P5 phased out ⇒ nothing eligible ⇒ no choice opens (empty path).
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ProliferateChoice { .. }
        ),
        "phased-out o5 refused by existence first, got {:?}",
        runner.state().waiting_for
    );
}

/// V-P3a-12 sibling: `restore_proliferate_choice` retains range (re-collect
/// under the prompt player as actor, then retain).
#[test]
fn proliferate_restore_retains_range() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_land(p(0), "Source Land").id();
    let o0 = scenario.add_vanilla(p(0), 2, 2);
    let o5 = scenario.add_vanilla(p(5), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    add_plus_one(runner.state_mut(), o0, 1);
    add_plus_one(runner.state_mut(), o5, 1);

    let ability = ResolvedAbility::new(Effect::Proliferate, vec![], source, p(0));
    let mut events = Vec::new();
    crate::game::effects::proliferate::resolve(runner.state_mut(), &ability, &mut events)
        .expect("proliferate must open its choice");
    // Phase out o5 mid-prompt, then restore: the set narrows, range holds.
    runner
        .state_mut()
        .objects
        .get_mut(&o5)
        .unwrap()
        .phase_status = crate::game::game_object::PhaseStatus::PhasedOut {
        cause: crate::game::game_object::PhaseOutCause::Directly,
    };
    crate::game::effects::proliferate::restore_proliferate_choice(runner.state_mut());
    match &runner.state().waiting_for {
        WaitingFor::ProliferateChoice { eligible, .. } => {
            assert_eq!(
                eligible.iter().cloned().collect::<BTreeSet<_>>(),
                BTreeSet::from([TargetRef::Object(o0)]),
                "restore re-collects actor-range-eligible only"
            );
        }
        other => panic!("expected the retained prompt, got {other:?}"),
    }
}

/// V-P3a-13: clash offers in-range opponents (CR 801.5a, C10); the clash
/// resolves fully (reveal + win/lose + top/bottom).
/// Revert-failing: drop the gate ⇒ out-of-range opponents offered.
#[test]
fn clash_offers_in_range_opponents_and_resolves() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_land(p(0), "Source Land").id();
    let p0_top = scenario.add_card_to_library_top(p(0), "Big Spell");
    let p1_top = scenario.add_card_to_library_top(p(1), "Small Spell");
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    set_mana_cost(runner.state_mut(), p0_top, vec![], 5);
    set_mana_cost(runner.state_mut(), p1_top, vec![], 2);

    let ability = ResolvedAbility::new(Effect::Clash, vec![], source, p(0));
    let mut events = Vec::new();
    crate::game::effects::resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("clash must open its choice");
    match &runner.state().waiting_for {
        WaitingFor::ClashChooseOpponent {
            player, candidates, ..
        } => {
            assert_eq!(*player, p(0));
            assert_eq!(
                candidates.iter().copied().collect::<BTreeSet<_>>(),
                BTreeSet::from([p(1), p(5)]),
                "clash candidates exclude out-of-range seats"
            );
        }
        other => panic!("expected ClashChooseOpponent, got {other:?}"),
    }
    let outcome = runner
        .act(GameAction::ChooseClashOpponent { opponent: p(1) })
        .expect("choosing P1 must succeed");
    assert!(
        outcome.events.iter().any(|e| matches!(
            e,
            GameEvent::Clash {
                controller,
                opponent,
                controller_mana_value: Some(5),
                opponent_mana_value: Some(2),
                result: ClashResult::Won,
            } if *controller == p(0) && *opponent == p(1)
        )),
        "P0 wins the reveal 5 > 2, got {:?}",
        outcome.events
    );
    // Both clashers place top/bottom in APNAP order (reach-guard).
    for _ in 0..4 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ClashCardPlacement { .. } => {
                runner
                    .act(GameAction::ChooseTopOrBottom { top: true })
                    .expect("placement must succeed");
            }
            _ => break,
        }
    }
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ClashCardPlacement { .. } | WaitingFor::ClashChooseOpponent { .. }
        ),
        "the clash must complete, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().players[0].library.iter().copied().next(),
        Some(p0_top),
        "P0's card back on top"
    );
}

/// V-P3a-13 hostile: all opponents out of range ⇒ Complete no-op (CR 609.3),
/// no prompt and NO 801.5c fallback (options exhausted, chooser available).
#[test]
fn clash_all_out_completes_with_no_prompt() {
    let mut scenario = six_seat_p0_range_zero();
    let source = scenario.add_land(p(0), "Source Land").id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    // Direct step pin: Complete + no result.
    let ability = ResolvedAbility::new(Effect::Clash, vec![], source, p(0));
    let mut events = Vec::new();
    let step = crate::game::effects::clash::resolve(runner.state_mut(), &ability, &mut events)
        .expect("clash must resolve");
    assert!(matches!(
        step.progress,
        crate::game::effects::ResolutionProgress::Complete
    ));
    assert!(step.result.is_none());
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ClashChooseOpponent { .. } | WaitingFor::ClashCardPlacement { .. }
        ),
        "no prompt and no fallback, got {:?}",
        runner.state().waiting_for
    );
}

/// V-P3a-13 hostile: a single in-range opponent clashes directly (first
/// branch: `candidates.len()` shapes — no prompt).
#[test]
fn clash_singleton_direct_no_prompt() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_land(p(0), "Source Land").id();
    let p0_top = scenario.add_card_to_library_top(p(0), "Big Spell");
    let p1_top = scenario.add_card_to_library_top(p(1), "Small Spell");
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    runner.state_mut().players[5].is_eliminated = true;
    set_mana_cost(runner.state_mut(), p0_top, vec![], 5);
    set_mana_cost(runner.state_mut(), p1_top, vec![], 2);

    let ability = ResolvedAbility::new(Effect::Clash, vec![], source, p(0));
    let mut events = Vec::new();
    crate::game::effects::resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("clash must resolve");
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ClashChooseOpponent { .. }
        ),
        "singleton ⇒ direct, no prompt, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ClashCardPlacement { .. }
        ),
        "the direct clash proceeds to placement, got {:?}",
        runner.state().waiting_for
    );
}

/// Huddle Up (fixture-exact Oracle). Instant {2}{U}, Assist.
const HUDDLE_UP: &str = "Assist (Another player can pay up to {2} of this spell's cost.)\nTwo target players each draw a card.";

/// V-P3a-14: Assist offers in-range "another player" helpers (CR 801.5a,
/// C11); the helper pays generic and the cast completes.
/// Revert-failing: drop the gate ⇒ out-of-range helpers offered.
#[test]
fn assist_offers_in_range_helpers_and_helper_pays() {
    let mut scenario = six_seat_range_one();
    let huddle = scenario
        .add_spell_to_hand(p(0), "Huddle Up", true)
        .from_oracle_text_with_keywords(&["Assist"], HUDDLE_UP)
        .id();
    for _ in 0..3 {
        scenario.add_card_to_library_top(p(1), "P1 Library");
        scenario.add_card_to_library_top(p(5), "P5 Library");
    }
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    set_mana_cost(runner.state_mut(), huddle, vec![ManaCostShard::Blue], 2);
    add_mana(runner.state_mut(), p(0), ManaType::Blue, 1);
    add_mana(runner.state_mut(), p(1), ManaType::Colorless, 2);
    let p1_hand_before = runner.state().players[1].hand.len();
    let p5_hand_before = runner.state().players[5].hand.len();

    let card_id = runner.state().objects[&huddle].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: huddle,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        })
        .expect("cast must announce");
    // Adaptive driver: assist offer/payment and two target slots arrive in
    // engine order; record the assist candidates once.
    let mut assist_candidates: Option<Vec<PlayerId>> = None;
    let mut targets_picked: Vec<PlayerId> = Vec::new();
    for _ in 0..48 {
        match runner.state().waiting_for.clone() {
            WaitingFor::AssistChoosePlayer {
                candidates,
                max_generic,
                ..
            } => {
                assert_eq!(max_generic, 2, "the helper may pay up to {{2}}");
                assist_candidates.get_or_insert(candidates.clone());
                runner
                    .act(GameAction::ChooseAssistPlayer { player: Some(p(1)) })
                    .expect("choosing P1 must succeed");
            }
            WaitingFor::AssistPayment { .. } => {
                runner
                    .act(GameAction::CommitAssistPayment { generic: 2 })
                    .expect("P1 pays {{2}}");
            }
            WaitingFor::TargetSelection { .. } => {
                let next = if targets_picked.contains(&p(1)) {
                    p(5)
                } else {
                    p(1)
                };
                targets_picked.push(next);
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(next)),
                    })
                    .expect("in-range target must succeed");
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("pass");
            }
            _ => break,
        }
    }
    assert_eq!(
        assist_candidates
            .expect("the assist offer must appear")
            .into_iter()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([p(1), p(5)]),
        "assist candidates exclude out-of-range seats AND the caster"
    );
    // Reach-guard: P1 paid the generic (both pools drained exactly), both
    // targets drew.
    assert!(
        runner.state().players[0].mana_pool.is_empty(),
        "P0 paid only {{U}}"
    );
    assert!(
        runner.state().players[1].mana_pool.is_empty(),
        "P1 paid {{2}}"
    );
    assert_eq!(
        runner.state().players[1].hand.len(),
        p1_hand_before + 1,
        "P1 drew"
    );
    assert_eq!(
        runner.state().players[5].hand.len(),
        p5_hand_before + 1,
        "P5 drew"
    );
}

/// V-P3a-14: none in range ⇒ the existing `None` path (no assist offer);
/// authority pin + r1 sanity pair for `assist_offer_params`.
#[test]
fn assist_none_in_range_takes_none_path() {
    let cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Blue],
        generic: 2,
    };
    // All-out: None (the cast proceeds without assist).
    let mut scenario = six_seat_p0_range_zero();
    let huddle = scenario
        .add_spell_to_hand(p(0), "Huddle Up", true)
        .from_oracle_text_with_keywords(&["Assist"], HUDDLE_UP)
        .id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    assert_eq!(
        crate::game::casting_costs::assist_offer_params(runner.state(), p(0), huddle, &cost, false),
        None,
        "no other player in range ⇒ no assist offer"
    );
    // r1 sanity: the offer carries the gated set.
    let mut scenario = six_seat_range_one();
    let huddle = scenario
        .add_spell_to_hand(p(0), "Huddle Up", true)
        .from_oracle_text_with_keywords(&["Assist"], HUDDLE_UP)
        .id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    assert_eq!(
        crate::game::casting_costs::assist_offer_params(runner.state(), p(0), huddle, &cost, false),
        Some((2, vec![p(1), p(5)])),
        "r1 ⇒ generic 2 over P0's in-range others"
    );
}

fn opponent_gain_recipient() -> TargetFilter {
    TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent))
}

/// V-P3a-15: life-gain cost recipients are payer-gated with no P3a1 edit
/// (verify-only — P2 G2 complete via `player_matches_target_filter_in_state`,
/// observer = payer = chooser).
/// Revert-failing: any P3a1 conjunct added to life_costs ⇒ drift.
#[test]
fn life_gain_cost_recipients_payer_gated() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_land(p(0), "Source Land").id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    assert_eq!(
        crate::game::life_costs::life_gain_cost_recipients(
            runner.state(),
            p(0),
            source,
            &opponent_gain_recipient(),
            CostRecipientSelection::ChosenOne,
        ),
        LifeGainCostRecipients::Choose(vec![p(1), p(5)]),
        "recipients exclude out-of-payer-range seats (P2 G2)"
    );
}

/// V-P3a-15 hostile: with divergent payer/controller the observer is the
/// PAYER, not the spell controller (mechanic-level params).
#[test]
fn life_gain_cost_recipients_follow_payer_not_controller() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_land(p(0), "Source Land").id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // Payer P1 (source controlled by P0): P1's opponents in P1's range.
    // P5 is in P0's range but out of P1's ⇒ excluded (payer observer).
    assert_eq!(
        crate::game::life_costs::life_gain_cost_recipients(
            runner.state(),
            p(1),
            source,
            &opponent_gain_recipient(),
            CostRecipientSelection::ChosenOne,
        ),
        LifeGainCostRecipients::Choose(vec![p(0), p(2)]),
        "payer-relative: P5 (out of P1's range) excluded"
    );
}

/// V-P3a-15 sibling: the CR 119.7 "can't gain life" lock still excludes
/// (no P3a1 drift in the sibling behavior).
#[test]
fn life_gain_cost_cant_gain_life_lock_intact() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_land(p(0), "Source Land").id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // Everlasting-Torment shape: nobody can gain life.
    let torment = crate::game::zones::create_object(
        runner.state_mut(),
        crate::types::identifiers::CardId(911),
        p(0),
        "Everlasting Torment".to_string(),
        Zone::Battlefield,
    );
    runner
        .state_mut()
        .objects
        .get_mut(&torment)
        .unwrap()
        .static_definitions
        .push(
            StaticDefinition::new(StaticMode::CantGainLife)
                .affected(TargetFilter::Typed(TypedFilter::default())),
        );
    // Install the static through the layer system (the lock reads installed
    // statics, not raw definitions).
    crate::game::layers::mark_layers_full(runner.state_mut());
    crate::game::layers::evaluate_layers(runner.state_mut());
    assert_eq!(
        crate::game::life_costs::life_gain_cost_recipients(
            runner.state(),
            p(0),
            source,
            &opponent_gain_recipient(),
            CostRecipientSelection::ChosenOne,
        ),
        LifeGainCostRecipients::Unpayable,
        "119.7: all recipients locked ⇒ unpayable"
    );
}

/// V-P3a-16: departure mid-choice rebuilds dual-range candidates (C12
/// settle parity). A NamedChoice-player prompt is open; a candidate departs
/// via the production elimination path; the prompt re-offers over the living
/// ring and still completes.
/// Revert-failing: drop parity ⇒ the stale departed candidate stays
/// answerable.
#[test]
fn departure_mid_choice_rebuilds_dual_range_candidates() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_land(p(0), "Source Land").id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    let ability = choose_ability(
        ChoiceType::player(),
        ControllerRef::You,
        vec![],
        source,
        p(0),
    );
    let (asker, options) = resolve_named_choice(&mut runner, &ability);
    assert_eq!(asker, p(0));
    assert_eq!(
        sorted(options),
        vec!["0".to_string(), "1".to_string(), "5".to_string()],
        "premise: P0's dual offer"
    );
    // P5 (a candidate, not the chooser) leaves via the production path.
    let mut events = Vec::new();
    crate::game::elimination::eliminate_player(
        runner.state_mut(),
        p(5),
        LossReason::Conceded,
        &mut events,
    );
    match &runner.state().waiting_for {
        WaitingFor::NamedChoice {
            player, options, ..
        } => {
            assert_eq!(*player, p(0), "the chooser keeps the prompt");
            assert_eq!(
                sorted(options.clone()),
                vec!["0".to_string(), "1".to_string()],
                "rebuilt over the living ring (P5 gone, range still dual)"
            );
        }
        other => panic!("expected the rebuilt prompt, got {other:?}"),
    }
    // Hostile: the departed seat's answer is refused (membership under the
    // current snapshot — first branch).
    let refused = runner.act(GameAction::ChooseOption {
        choice: "5".to_string(),
    });
    assert!(
        refused.is_err(),
        "answering departed P5 must be refused, got {refused:?}"
    );
    // Reach-guards: survivors answerable; the continuation resumes.
    runner
        .act(GameAction::ChooseOption {
            choice: "1".to_string(),
        })
        .expect("surviving candidates stay answerable");
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::NamedChoice { .. }),
        "the choice completes after settle, got {:?}",
        runner.state().waiting_for
    );
}

/// V-P3a-17: V-P2-19 SUPERSEDED — the controller half asserts at the OFFER
/// (C1), not the matcher. Same 5-seat r1 matcher board as V-P2-19, driven
/// through `choose::resolve`: P2 is admitted by the chooser-relative matcher
/// (the P2 half, still true) but refused by the offer (the P3a1 half).
/// Revert-failing: drop the C1 controller half ⇒ P2 offered.
#[test]
fn offer_asserts_controller_half_over_matcher_set() {
    let mut scenario = n_seat_limited(5, 1, BTreeMap::new());
    let probe = scenario.add_vanilla(p(0), 2, 2);
    let source = scenario.add_land(p(0), "Source Land").id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // The P2 matcher half still admits P2 (chooser P1's range) — V-P2-19's
    // pin stays green as the P2-half guard.
    assert!(
        crate::game::effects::matches_player_scope(
            runner.state(),
            p(2),
            &PlayerFilter::Opponent,
            p(1),
            probe
        ),
        "premise: the matcher admits in-chooser-range P2 (V-P2-19 interim)"
    );
    // The offer refuses P2 (out of controller P0's range).
    let ability = choose_ability(
        ChoiceType::opponent(),
        ControllerRef::TargetOpponent,
        vec![TargetRef::Player(p(1))],
        source,
        p(0),
    );
    let (asker, options) = resolve_named_choice(&mut runner, &ability);
    assert_eq!(asker, p(1));
    assert_eq!(
        sorted(options),
        vec!["0".to_string()],
        "offer excludes controller-out-of-range P2 the matcher admits"
    );
}

/// V-P3a-18: a random Choose resolves in controller range with no prompt
/// (C1 via `resolve_random_in_chain`; chooser == controller).
/// Revert-failing: drop the halves ⇒ out-of-range pickable.
#[test]
fn random_choose_resolves_in_controller_range_without_prompt() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_land(p(0), "Source Land").id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    let ability = ResolvedAbility::new(
        Effect::Choose {
            choice_type: ChoiceType::player(),
            chooser: ControllerRef::You,
            persist: false,
            selection: TargetSelectionMode::Random,
        },
        vec![],
        source,
        p(0),
    );
    let mut events = Vec::new();
    crate::game::effects::resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("random choice must resolve");
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::NamedChoice { .. }),
        "no prompt for a random choice, got {:?}",
        runner.state().waiting_for
    );
    match &runner.state().last_named_choice {
        Some(ChoiceValue::Player(picked)) => {
            assert!(
                [p(0), p(1), p(5)].contains(picked),
                "game-picked value ∈ controller range, got {picked:?}"
            );
        }
        other => panic!("expected a bound player pick, got {other:?}"),
    }
}

/// V-P3a-18 hostile: fixed-seed determinism over the GATED set (first
/// branch: options computed before the draw) + impossible ⇒ 609.3 no-op.
#[test]
fn random_choose_deterministic_over_gated_set_and_impossible_no_ops() {
    // Determinism: two identical boards pick identically, in range.
    let mut picks = Vec::new();
    for _ in 0..2 {
        let mut scenario = six_seat_range_one();
        let source = scenario.add_land(p(0), "Source Land").id();
        let mut runner = scenario.build();
        begin_limited(&mut runner);
        let ability = ResolvedAbility::new(
            Effect::Choose {
                choice_type: ChoiceType::player(),
                chooser: ControllerRef::You,
                persist: false,
                selection: TargetSelectionMode::Random,
            },
            vec![],
            source,
            p(0),
        );
        let mut events = Vec::new();
        crate::game::effects::resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
            .expect("random choice must resolve");
        picks.push(runner.state().last_named_choice.clone());
    }
    assert_eq!(picks[0], picks[1], "fixed-seed determinism");
    assert!(
        matches!(
            &picks[0],
            Some(ChoiceValue::Player(picked)) if [p(0), p(1), p(5)].contains(picked)
        ),
        "deterministic pick ∈ gated set, got {:?}",
        picks[0]
    );
    // Impossible (no legal option) ⇒ 609.3 no-op: Opponent choice on the
    // all-out board (chooser == controller P0 at range 0).
    let mut scenario = six_seat_p0_range_zero();
    let source = scenario.add_land(p(0), "Source Land").id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    let ability = ResolvedAbility::new(
        Effect::Choose {
            choice_type: ChoiceType::opponent(),
            chooser: ControllerRef::You,
            persist: false,
            selection: TargetSelectionMode::Random,
        },
        vec![],
        source,
        p(0),
    );
    let mut events = Vec::new();
    crate::game::effects::resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("impossible random choice must no-op");
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::NamedChoice { .. }),
        "no prompt for an impossible choice"
    );
    assert!(
        runner.state().cost_payment_failed_flag,
        "the 609.3 flag marks the impossible choice"
    );
}

/// V-P3a-19: as-enters choices inherit controller range (C1 via
/// `as_enters_choice_options`); `replacement::as_enters_named_choice` is
/// unedited (structural — verified by the candidate-gate diff pin).
/// Revert-failing: drop the halves ⇒ out-of-range offered pre-entry.
#[test]
fn as_enters_choice_inherits_controller_range() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_land(p(0), "Source Land").id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    assert_eq!(
        crate::game::effects::choose::as_enters_choice_options(
            runner.state(),
            &ChoiceType::player(),
            p(0),
            source,
        )
        .map(sorted),
        Some(vec!["0".to_string(), "1".to_string(), "5".to_string()]),
        "as-enters Player offers controller range"
    );
    assert_eq!(
        crate::game::effects::choose::as_enters_choice_options(
            runner.state(),
            &ChoiceType::opponent(),
            p(0),
            source,
        )
        .map(sorted),
        Some(vec!["1".to_string(), "5".to_string()]),
        "as-enters Opponent offers controller-range opponents"
    );
}

/// Volcanic Offering (verbatim Oracle, Scryfall — the copy-announcement
/// tests prove this parses to two villainous groups). Instant.
const VOLCANIC_OFFERING: &str = "Destroy target nonbasic land you don't control and target nonbasic land of an opponent's choice you don't control.\nVolcanic Offering deals 7 damage to target creature you don't control and 7 damage to target creature of an opponent's choice you don't control.";

// V-P3a-20/21 defective-reference record (plan Reference Readings route):
// the plan names Cuombajj Witches ACTIVATIONS, but two independent premises
// fail: (1) the parser drops "any target of an opponent's choice"
// (card-data.json parses Cuombajj as two plain `DealDamage{Any}` links with
// NO `target_chooser`, verified by read), and (2) ACTIVATIONS never reach
// the C5 election (`continue_with_prepared`'s announcer check is not on the
// activation path - probed: no election for any activated villainous
// ability, pre-existing engine behavior). Parser work is out of P3a1 scope
// (Nom N/A) and wiring activation elections is an announcement redesign,
// not gating - so these rows pin the SAME C5/D17/D8 machinery through
// CASTS: Volcanic Offering (real card, both slots) for the election + dual
// + recheck pins, and mechanic Fatebolt (single villainous slot, no
// controller-restricted slots) for the 0-board fallback E2E (Volcanic's
// controller slots are unfillable at range 0).

fn volcanic_in_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(p(0), "Volcanic Offering", true, VOLCANIC_OFFERING)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn fatebolt_in_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand(p(0), "Fatebolt", true)
        .from_oracle_text(FATEBOLT)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn begin_cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        })
        .expect("cast must announce");
}

/// The live object offer of the CURRENT slot: `selection.current_legal_targets`
/// — the set the announcer actually picks from AND the set answer validation
/// enforces (`choose_target_for_ability`). Stored per-slot `legal_targets`
/// are the unfiltered pools; reading those would mix per-slot observers.
/// (The D17 announcer-half choke filters exactly this live set.)
fn current_object_offer(prompt: &WaitingFor) -> BTreeSet<ObjectId> {
    match prompt {
        WaitingFor::TargetSelection { selection, .. } => selection
            .current_legal_targets
            .iter()
            .filter_map(|target| match target {
                TargetRef::Object(id) => Some(*id),
                _ => None,
            })
            .collect(),
        other => panic!("expected TargetSelection, got {other:?}"),
    }
}

/// V-P3a-20: ChooseAnnouncingOpponent 801.5c + villainous announcement
/// E2E (≥2 in-range) through a Volcanic Offering cast. Both elections are
/// gated; per-group announcers are independent; askers, zones, and damage
/// are exact.
/// Revert-failing: drop the P2 half ⇒ out-of-range seats elected.
#[test]
fn volcanic_election_gated_and_damage_exact() {
    let mut scenario = six_seat_range_one();
    let land_p1 = scenario.add_land_from_oracle(p(1), "P1 Nonbasic", "").id();
    let land_p2 = scenario.add_land_from_oracle(p(2), "P2 Nonbasic", "").id();
    let land_p5 = scenario.add_land_from_oracle(p(5), "P5 Nonbasic", "").id();
    // Toughness 20: stacking 7+7 must not destroy (damage is the assertable).
    let bear_p1 = scenario.add_creature(p(1), "P1 Bear", 3, 20).id();
    let bear_p2 = scenario.add_creature(p(2), "P2 Bear", 3, 20).id();
    let bear_p5 = scenario.add_creature(p(5), "P5 Bear", 3, 20).id();
    let offering = volcanic_in_hand(&mut scenario);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    begin_cast(&mut runner, offering);

    // Election 1/2 (land group): gated.
    match &runner.state().waiting_for {
        WaitingFor::ChooseAnnouncingOpponent {
            player,
            candidates,
            choice_index,
            choice_count,
            ..
        } => {
            assert_eq!(*player, p(0), "the caster elects");
            assert_eq!((*choice_index, *choice_count), (1, 2));
            assert_eq!(
                candidates.iter().copied().collect::<BTreeSet<_>>(),
                BTreeSet::from([p(1), p(5)]),
                "land-group election over in-range opponents"
            );
        }
        other => panic!("expected election 1, got {other:?}"),
    }
    // Hostile: a write-in out-of-range announcer is refused (first branch:
    // the answer membership check).
    let refused = runner.act(GameAction::ChooseAnnouncingOpponent { opponent: p(3) });
    assert!(
        refused.is_err(),
        "electing out-of-range P3 must be refused, got {refused:?}"
    );
    runner
        .act(GameAction::ChooseAnnouncingOpponent { opponent: p(5) })
        .expect("land group announces via P5");
    // Election 2/2 (creature group): gated, independent.
    match &runner.state().waiting_for {
        WaitingFor::ChooseAnnouncingOpponent {
            candidates,
            choice_index,
            choice_count,
            ..
        } => {
            assert_eq!((*choice_index, *choice_count), (2, 2));
            assert_eq!(
                candidates.iter().copied().collect::<BTreeSet<_>>(),
                BTreeSet::from([p(1), p(5)]),
                "creature-group election over in-range opponents"
            );
        }
        other => panic!("expected election 2, got {other:?}"),
    }
    runner
        .act(GameAction::ChooseAnnouncingOpponent { opponent: p(1) })
        .expect("creature group announces via P1");
    // Slots in order; askers [P0, P5, P0, P1].
    let mut askers: Vec<PlayerId> = Vec::new();
    for target in [land_p1, land_p5, bear_p1, bear_p1] {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { player, .. } => askers.push(player),
            other => panic!("expected an announcement prompt, got {other:?}"),
        }
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .expect("the asked player announces");
    }
    assert_eq!(askers, vec![p(0), p(5), p(0), p(1)]);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&land_p1].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&land_p5].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&bear_p1].damage_marked(Reader::Outside),
        14,
        "both creature slots hit P1's bear (3/12 survives)"
    );
    let _ = (land_p2, bear_p2, bear_p5);
}

/// V-P3a-20: single in-range opponent ⇒ direct assignment, no election
/// (existing shape).
#[test]
fn volcanic_singleton_direct_no_election() {
    let mut scenario = six_seat_range_one();
    let land_p1 = scenario.add_land_from_oracle(p(1), "P1 Nonbasic", "").id();
    let bear_p1 = scenario.add_creature(p(1), "P1 Bear", 3, 20).id();
    let offering = volcanic_in_hand(&mut scenario);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    runner.state_mut().players[5].is_eliminated = true;
    begin_cast(&mut runner, offering);

    // No elections: both groups announce via P1 directly.
    let mut askers: Vec<PlayerId> = Vec::new();
    for target in [land_p1, land_p1, bear_p1, bear_p1] {
        match runner.state().waiting_for.clone() {
            WaitingFor::ChooseAnnouncingOpponent { .. } => {
                panic!(
                    "singleton ⇒ no election, got {:?}",
                    runner.state().waiting_for
                )
            }
            WaitingFor::TargetSelection { player, .. } => askers.push(player),
            other => panic!("expected an announcement prompt, got {other:?}"),
        }
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .expect("the asked player announces");
    }
    assert_eq!(askers, vec![p(0), p(1), p(0), p(1)]);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&land_p1].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&bear_p1].damage_marked(Reader::Outside),
        14
    );
}

/// V-P3a-20: zero in-range opponents ⇒ the 801.5c fallback announces with
/// NO election prompt (C5 direct assignment via
/// `assign_next_announcing_opponent`). Mechanic Fatebolt (Volcanic's
/// controller slots are unfillable at range 0).
/// Revert-failing: drop the fallback ⇒ the 0-board wedges or elects over
/// out-of-range seats.
#[test]
fn fatebolt_zero_in_range_fallback_announces_without_election() {
    let mut scenario = six_seat_p0_range_zero();
    let bear = scenario.add_creature(p(0), "P0 Bear", 2, 9).id();
    let fatebolt = fatebolt_in_hand(&mut scenario);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    begin_cast(&mut runner, fatebolt);

    // No election: with a single legal target the announcement completes
    // immediately — the spell is stacked with the fallback stamped.
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseAnnouncingOpponent { .. } | WaitingFor::TargetSelection { .. }
        ),
        "fallback ⇒ no election and no prompt, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().stack.len(), 1, "the spell is stacked");
    {
        let entry = runner.state().stack.iter().next().unwrap();
        let ability = entry.ability().expect("stacked spell ability");
        assert_eq!(
            ability.context.announcing_opponent,
            Some(p(1)),
            "C5 stamps the fallback directly (no prompt)"
        );
        assert_eq!(
            ability.targets,
            vec![TargetRef::Object(bear)],
            "the single legal target is announced"
        );
    }
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&bear].damage_marked(Reader::Outside),
        3,
        "the fallback-announced spell resolves for 3"
    );
}

/// V-P3a-21: announced targets are dual-range (announcer ∩ controller) with
/// the D14 corrections: (a)/(b) revert directions per the V-P3a-01
/// convention, (c) pins the refused OUTCOME via P2-inherited
/// controller-perspective hexproof (no new hexproof code). Volcanic cast;
/// the creature group announces via P1.
#[test]
fn announced_targets_dual_range_with_hexproof_outcome() {
    let mut scenario = six_seat_range_one();
    let land_p1 = scenario.add_land_from_oracle(p(1), "P1 Nonbasic", "").id();
    let land_p5 = scenario.add_land_from_oracle(p(5), "P5 Nonbasic", "").id();
    let bear_p1 = scenario.add_creature(p(1), "P1 Bear", 3, 20).id();
    // P2's bear is a decoy: the exact-set assert below pins its absence.
    let _bear_p2 = scenario.add_creature(p(2), "P2 Bear", 3, 20).id();
    // P5's bear is a decoy: the exact-set assert below pins its absence.
    let _bear_p5 = scenario.add_creature(p(5), "P5 Bear", 3, 20).id();
    // (c): a hexproof bear controlled by the announcer P1. Keywords do not
    // flow through `add_creature_from_oracle`, so grant directly on both the
    // base and derived lists (layers reset `keywords` from `base_keywords`).
    let bogle = scenario.add_creature(p(1), "Slippery Bogle", 1, 1).id();
    let offering = volcanic_in_hand(&mut scenario);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    {
        let obj = runner.state_mut().objects.get_mut(&bogle).unwrap();
        obj.base_keywords
            .push(crate::types::keywords::Keyword::Hexproof);
        obj.keywords.push(crate::types::keywords::Keyword::Hexproof);
    }
    begin_cast(&mut runner, offering);

    runner
        .act(GameAction::ChooseAnnouncingOpponent { opponent: p(5) })
        .expect("land group announces via P5");
    runner
        .act(GameAction::ChooseAnnouncingOpponent { opponent: p(1) })
        .expect("creature group announces via P1");
    // Slot 1 (land, P0-announced) is controller-range-only (no announcer
    // half — proves halves attach per-slot): P5's land IS offered here.
    assert!(
        current_object_offer(&runner.state().waiting_for).contains(&land_p5),
        "slot 1 (controller-announced) offers P5's land"
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(land_p1)),
        })
        .expect("P0 announces");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(land_p5)),
        })
        .expect("P5 announces");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear_p1)),
        })
        .expect("P0 announces");
    // Creature-P1 slot: (a) in-controller-only refused, (b)
    // in-announcer-only refused, intersection offered, (c)
    // announcer-controlled hexproof refused by controller-perspective
    // hexproof (P0 is P1's opponent).
    match &runner.state().waiting_for {
        WaitingFor::TargetSelection { player, .. } => {
            assert_eq!(*player, p(1));
        }
        other => panic!("expected the creature-P1 slot, got {other:?}"),
    }
    assert_eq!(
        current_object_offer(&runner.state().waiting_for),
        BTreeSet::from([bear_p1]),
        "exactly the intersection; (a) P5-bear, (b) P2-bear, (c) bogle refused"
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear_p1)),
        })
        .expect("P1 announces");
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&bear_p1].damage_marked(Reader::Outside),
        14
    );
    assert_eq!(
        runner.state().objects[&bogle].damage_marked(Reader::Outside),
        0,
        "the hexproof bear is never a legal announcement"
    );
}

/// Lend `id` (owned by someone else) to `controller` through a production
/// control effect (mirrors the typed per-player zone-choice tests): control
/// ends cleanly if the borrower leaves.
fn borrow(runner: &mut GameRunner, id: ObjectId, controller: PlayerId) {
    runner.state_mut().add_transient_continuous_effect(
        id,
        controller,
        Duration::Permanent,
        TargetFilter::SpecificObject { id },
        vec![ContinuousModification::ChangeController],
        None,
    );
    crate::game::layers::mark_layers_full(runner.state_mut());
    crate::game::layers::evaluate_layers(runner.state_mut());
    assert_eq!(runner.state().objects[&id].controller, controller);
}

/// V-P3a-21 hostile: the 608.2b recheck keeps BOTH observers — an announcer
/// who departs between announce and resolve makes the target illegal (first
/// branch: recheck observer threading). P1 announces a P0-owned bear they
/// borrow; P1 then leaves (control reverts, the bear stays); the slot
/// fizzles while the controller-announced slot still resolves (7, not 0).
#[test]
fn announced_target_illegal_when_announcer_departs_before_resolve() {
    let mut scenario = six_seat_range_one();
    let land_p1 = scenario.add_land_from_oracle(p(1), "P1 Nonbasic", "").id();
    let land_p5 = scenario.add_land_from_oracle(p(5), "P5 Nonbasic", "").id();
    let bear_p5 = scenario.add_creature(p(5), "P5 Bear", 3, 20).id();
    let owned_bear = scenario.add_creature(p(0), "P0 Bear", 3, 20).id();
    let offering = volcanic_in_hand(&mut scenario);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // P1 borrows P0's bear: P1-controlled (announceable by P1) but P0-owned
    // (survives P1's departure).
    borrow(&mut runner, owned_bear, p(1));
    begin_cast(&mut runner, offering);

    runner
        .act(GameAction::ChooseAnnouncingOpponent { opponent: p(5) })
        .expect("land group announces via P5");
    runner
        .act(GameAction::ChooseAnnouncingOpponent { opponent: p(1) })
        .expect("creature group announces via P1");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(land_p1)),
        })
        .expect("P0 announces");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(land_p5)),
        })
        .expect("P5 announces");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear_p5)),
        })
        .expect("P0 announces P5's bear");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(owned_bear)),
        })
        .expect("P1 announces the borrowed bear");
    // P1 leaves after announcement, before resolution: control reverts to
    // P0, the bear stays on the battlefield.
    let mut events = Vec::new();
    crate::game::elimination::eliminate_player(
        runner.state_mut(),
        p(1),
        LossReason::Conceded,
        &mut events,
    );
    assert_eq!(runner.state().objects[&owned_bear].zone, Zone::Battlefield);
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&bear_p5].damage_marked(Reader::Outside),
        7,
        "the controller-announced slot still resolves"
    );
    assert_eq!(
        runner.state().objects[&owned_bear].damage_marked(Reader::Outside),
        0,
        "the departed announcer's slot is illegal at recheck"
    );
    let _ = (land_p1, land_p5);
}

/// The Toymaker's Trap (shipping Oracle — the WHO guess tests prove this
/// parses to Choose{NumberRange} → Choose{Opponent} → OpponentGuess).
const TOYMAKER_ORACLE: &str = "At the beginning of your upkeep, secretly choose a number between 1 and 5 that hasn't been chosen. If you do, an opponent guesses which number you chose, then you reveal the number you chose. If they guessed wrong, they lose life equal to the number they guessed and you draw a card. If they guessed right, sacrifice this enchantment.";

/// The Seventh Doctor (shipping Oracle).
const SEVENTH_DOCTOR_ORACLE: &str = "Whenever The Seventh Doctor attacks, choose a card in your hand. Defending player guesses whether that card's mana value is greater than the number of artifacts you control. If they guessed wrong, you may cast it without paying its mana cost. If you don't cast a spell this way, investigate.";

/// Toymaker's Trap as a 0/0 enchantment P0 controls on a limited board, at
/// its upkeep trigger with the secret commit open. Returns the runner, the
/// trap, and P0's hand size before the riders.
fn toymaker_at_upkeep_limited(board: GameScenario) -> (GameRunner, ObjectId, usize) {
    let mut scenario = board;
    scenario.with_library_top(p(0), &["Draw A", "Draw B", "Draw C"]);
    let trap = scenario
        .add_creature_from_oracle(p(0), "The Toymaker's Trap", 0, 0, TOYMAKER_ORACLE)
        .as_enchantment()
        .id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    {
        let state = runner.state_mut();
        state.turn_number = 2;
        state.active_player = p(0);
        state.priority_player = p(0);
        state.phase = Phase::Untap;
        state.waiting_for = WaitingFor::Priority { player: p(0) };
    }
    let hand_before = runner.state().players[0].hand.len();
    runner.advance_to_upkeep();
    drive_to_wait(&mut runner, "NamedChoice");
    (runner, trap, hand_before)
}

fn commit_secret_number(runner: &mut GameRunner, number: &str) {
    match &runner.state().waiting_for {
        WaitingFor::NamedChoice {
            player, options, ..
        } => {
            assert_eq!(*player, p(0), "the controller commits the secret");
            assert_eq!(options.len(), 5, "1..=5 available, got {options:?}");
        }
        other => panic!("expected the secret NamedChoice, got {other:?}"),
    }
    runner
        .act(GameAction::ChooseOption {
            choice: number.to_string(),
        })
        .expect("committing the number must succeed");
}

/// V-P3a-26: Toymaker guesser-designation E2E (≥2 in-range) — the designate
/// set is gated, the designated in-range opponent guesses, riders exact.
#[test]
fn toymaker_designation_gated_set_and_riders_exact() {
    let (mut runner, trap, p0_hand_before) = toymaker_at_upkeep_limited(six_seat_range_one());
    commit_secret_number(&mut runner, "3");

    // The controller designates over the gated set.
    drive_to_wait(&mut runner, "NamedChoice");
    match &runner.state().waiting_for {
        WaitingFor::NamedChoice {
            player,
            choice_type,
            options,
            ..
        } => {
            assert_eq!(*player, p(0));
            assert!(
                matches!(choice_type, ChoiceType::Opponent { .. }),
                "designation is Choose-Opponent, got {choice_type:?}"
            );
            assert_eq!(
                sorted(options.clone()),
                vec!["1".to_string(), "5".to_string()],
                "designate set gated to in-range opponents"
            );
        }
        other => panic!("expected the designation, got {other:?}"),
    }
    runner
        .act(GameAction::ChooseOption {
            choice: "1".to_string(),
        })
        .expect("designating P1 must succeed");
    // P1 guesses wrong (commit was 3): life loss + draw, no sacrifice.
    drive_to_wait(&mut runner, "OpponentGuess");
    match &runner.state().waiting_for {
        WaitingFor::OpponentGuess { player, .. } => {
            assert_eq!(*player, p(1), "the designated opponent guesses");
        }
        other => panic!("expected P1's guess, got {other:?}"),
    }
    let p1_life_before = runner.state().players[1].life;
    runner
        .act(GameAction::ChooseOption {
            choice: "1".to_string(),
        })
        .expect("answering the guess must succeed");
    assert_eq!(
        runner.state().players[1].life,
        p1_life_before - 1,
        "wrong guess: life loss equal to the guess"
    );
    assert_eq!(
        runner.state().players[0].hand.len(),
        p0_hand_before + 1,
        "wrong guess: the controller draws"
    );
    assert_eq!(
        runner.state().objects[&trap].zone,
        Zone::Battlefield,
        "a wrong guess must not sacrifice the enchantment"
    );
}

/// V-P3a-26: Toymaker with one in-range opponent — prompt over the singleton.
#[test]
fn toymaker_singleton_designation_and_right_guess_sacrifices() {
    let (mut runner, trap, p0_hand_before) = toymaker_at_upkeep_limited(six_seat_range_one());
    runner.state_mut().players[5].is_eliminated = true;
    // Re-drive: elimination happened before the upkeep trigger resolved...
    // (eliminate-then-continue: the trigger already fired; designation reads
    // live existence.)
    commit_secret_number(&mut runner, "3");
    drive_to_wait(&mut runner, "NamedChoice");
    match &runner.state().waiting_for {
        WaitingFor::NamedChoice { options, .. } => {
            assert_eq!(
                sorted(options.clone()),
                vec!["1".to_string()],
                "prompt over the singleton"
            );
        }
        other => panic!("expected the singleton designation, got {other:?}"),
    }
    runner
        .act(GameAction::ChooseOption {
            choice: "1".to_string(),
        })
        .expect("designating P1 must succeed");
    drive_to_wait(&mut runner, "OpponentGuess");
    let p1_life_before = runner.state().players[1].life;
    runner
        .act(GameAction::ChooseOption {
            choice: "3".to_string(),
        })
        .expect("answering the guess must succeed");
    assert_eq!(
        runner.state().objects[&trap].zone,
        Zone::Graveyard,
        "a right guess sacrifices the enchantment"
    );
    assert_eq!(runner.state().players[1].life, p1_life_before);
    assert_eq!(runner.state().players[0].hand.len(), p0_hand_before);
}

/// Drive from the secret commit to the guess, failing loudly if a
/// designation prompt ever appears. Returns the guesser.
fn drive_to_guess_without_designation(runner: &mut GameRunner) -> PlayerId {
    for _ in 0..64 {
        match &runner.state().waiting_for {
            WaitingFor::OpponentGuess { .. } => break,
            WaitingFor::NamedChoice { .. } => {
                panic!(
                    "C14 fallback must skip the designation, got {:?}",
                    runner.state().waiting_for
                )
            }
            WaitingFor::Priority { .. } => {
                if runner.act(GameAction::PassPriority).is_err() {
                    break;
                }
            }
            other => panic!("unexpected wait: {other:?}"),
        }
    }
    match &runner.state().waiting_for {
        WaitingFor::OpponentGuess { player, .. } => *player,
        other => panic!("expected the fallback's guess, got {other:?}"),
    }
}

/// V-P3a-26: Toymaker with zero in-range opponents — C14 fallback binds with
/// NO designation prompt; the fallback guesses; the guess resolves (wrong ⇒
/// draw, no sacrifice; right ⇒ sacrifice).
/// Revert-failing: drop C14 ⇒ the 609.3 no-op (the guess never happens).
///
/// Defective-reference correction (plan §Reference Readings route): the plan
/// says "same riders" on all three boards, but P2's normative 801.10 gate
/// (`gate_player_for_context_ref`: a context-ref player outside range
/// resolves to no one) blocks the DRAIN against the out-of-range fallback
/// guesser. Seating (801.5c: the fallback guesses) and affecting (801.10:
/// the drain fizzles) are separate rules; the guess still resolves
/// meaningfully (Correct ⇒ sacrifice, Incorrect ⇒ draw — both in-range).
/// Overriding normative P2 would need a recharter; instead this row asserts
/// the derived values, including the drain BLOCKED as an 801.10 negative pin.
#[test]
fn toymaker_zero_in_range_fallback_guesses_without_designation() {
    // Wrong guess: no designation, fallback guesses, NO drain (801.10),
    // draw fires, trap survives.
    let (mut runner, trap, p0_hand_before) = toymaker_at_upkeep_limited(six_seat_p0_range_zero());
    commit_secret_number(&mut runner, "3");
    assert_eq!(
        drive_to_guess_without_designation(&mut runner),
        p(1),
        "the fallback P1 guesses"
    );
    let p1_life_before = runner.state().players[1].life;
    runner
        .act(GameAction::ChooseOption {
            choice: "1".to_string(),
        })
        .expect("answering the guess must succeed");
    assert_eq!(
        runner.state().players[1].life,
        p1_life_before,
        "801.10: the drain cannot affect the out-of-range guesser"
    );
    assert_eq!(
        runner.state().players[0].hand.len(),
        p0_hand_before + 1,
        "the in-range draw rider still fires"
    );
    assert_eq!(
        runner.state().objects[&trap].zone,
        Zone::Battlefield,
        "a wrong guess must not sacrifice the enchantment"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "wrong guess must settle cleanly to Priority with no second prompt, got {:?}",
        runner.state().waiting_for
    );
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "wrong guess must drain cleanly"
    );
    assert_eq!(runner.state().players[0].hand.len(), p0_hand_before + 1);
    assert_eq!(runner.state().objects[&trap].zone, Zone::Battlefield);
}

/// V-P3a-26: the 0-board fallback's CORRECT guess sacrifices (in-range
/// self-rider, unaffected by 801.10).
#[test]
fn toymaker_zero_in_range_fallback_correct_guess_sacrifices() {
    let (mut runner, trap, p0_hand_before) = toymaker_at_upkeep_limited(six_seat_p0_range_zero());
    commit_secret_number(&mut runner, "3");
    assert_eq!(drive_to_guess_without_designation(&mut runner), p(1));
    runner
        .act(GameAction::ChooseOption {
            choice: "3".to_string(),
        })
        .expect("answering the guess must succeed");
    assert_eq!(
        runner.state().objects[&trap].zone,
        Zone::Graveyard,
        "a right guess sacrifices the enchantment"
    );
    assert_eq!(runner.state().players[0].hand.len(), p0_hand_before);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "right guess must settle cleanly to Priority with no second prompt, got {:?}",
        runner.state().waiting_for
    );
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "right guess must drain cleanly"
    );
    assert_eq!(runner.state().objects[&trap].zone, Zone::Graveyard);
    assert_eq!(runner.state().players[0].hand.len(), p0_hand_before);
}

/// V-P3a-26 hostile: a NON-guess Choose-Opponent on the all-out board STILL
/// 609.3 no-ops (first branch: the sub-shape check — the fallback fires ONLY
/// for guesser designations).
#[test]
fn non_guess_choose_opponent_all_out_still_no_ops() {
    let mut scenario = six_seat_p0_range_zero();
    let source = scenario.add_land(p(0), "Source Land").id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    let ability = choose_ability(
        ChoiceType::opponent(),
        ControllerRef::You,
        vec![],
        source,
        p(0),
    );
    let mut events = Vec::new();
    crate::game::effects::resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("resolution must succeed");
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::NamedChoice { .. }),
        "no fallback for non-guess choices, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().cost_payment_failed_flag,
        "the 609.3 no-op path marks the flag"
    );
}

/// V-P3a-27(c): a same-resolution ChosenPlayer guess reads the designation
/// as-is (no re-gating at guess time): designate P5 ⇒ P5 guesses.
#[test]
fn toymaker_designated_p5_guesses_without_regating() {
    let (mut runner, _trap, _hand) = toymaker_at_upkeep_limited(six_seat_range_one());
    commit_secret_number(&mut runner, "3");
    drive_to_wait(&mut runner, "NamedChoice");
    runner
        .act(GameAction::ChooseOption {
            choice: "5".to_string(),
        })
        .expect("designating P5 must succeed");
    drive_to_wait(&mut runner, "OpponentGuess");
    match &runner.state().waiting_for {
        WaitingFor::OpponentGuess { player, .. } => {
            assert_eq!(*player, p(5), "the designated P5 guesses (no re-gate)");
        }
        other => panic!("expected P5's guess, got {other:?}"),
    }
    runner
        .act(GameAction::ChooseOption {
            choice: "1".to_string(),
        })
        .expect("answering the guess must succeed");
}

/// V-P3a-27(a): bare-`Opponent` guesser with zero in-range opponents seats
/// the 801.5c fallback (C15 placement pin — defense in depth; producers are
/// `#[test]`-only per the D6 census + gate grep).
/// Revert-failing: drop C15 ⇒ 609.3 no-op (no guess).
#[test]
fn bare_opponent_guesser_zero_in_range_falls_back() {
    let mut scenario = six_seat_p0_range_zero();
    let source = scenario.add_land(p(0), "Source Land").id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    let ability = ResolvedAbility::new(
        Effect::OpponentGuess {
            guesser: ControllerRef::Opponent,
            subject: Box::new(GuessSubject::Proposition {
                lhs: QuantityExpr::Fixed { value: 1 },
                comparator: Comparator::EQ,
                rhs: QuantityExpr::Fixed { value: 1 },
            }),
        },
        vec![],
        source,
        p(0),
    );
    let mut events = Vec::new();
    crate::game::effects::resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("resolution must succeed");
    let options = match &runner.state().waiting_for {
        WaitingFor::OpponentGuess {
            player, options, ..
        } => {
            assert_eq!(*player, p(1), "the fallback guesses (no designation)");
            options.clone()
        }
        other => panic!("expected the fallback's guess, got {other:?}"),
    };
    runner
        .act(GameAction::ChooseOption {
            choice: options[0].clone(),
        })
        .expect("answering the guess must succeed");
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::OpponentGuess { .. }),
        "the guess completes, got {:?}",
        runner.state().waiting_for
    );
}

/// V-P3a-27 hostile: the parser wraps "an opponent guesses" (Choose{Opponent}
/// → Guess{ChosenPlayer{0}}) — the designation prompt precedes the guess
/// (never a direct bare guess). Bare-`Opponent` producers are `#[test]`-only
/// (D6 census + gate grep).
#[test]
fn toymaker_parse_wraps_designation_before_guess() {
    let (mut runner, _trap, _hand) = toymaker_at_upkeep_limited(six_seat_range_one());
    commit_secret_number(&mut runner, "3");
    // The FIRST prompt after the commit is the opponent designation — a
    // bare-Opponent guess would skip straight to OpponentGuess.
    drive_to_wait(&mut runner, "NamedChoice");
    match &runner.state().waiting_for {
        WaitingFor::NamedChoice {
            choice_type: ChoiceType::Opponent { .. },
            ..
        } => {}
        other => panic!("expected the wrap designation first, got {other:?}"),
    }
}

/// V-P3a-27(b): DefendingPlayer guesses in-range by construction (P2 801.3 +
/// P1 snapshot) — no P3a1 conjunct (recorded negative; pins current).
#[test]
fn defending_player_guesses_in_range_by_construction() {
    let mut scenario = six_seat_range_one();
    let doctor = scenario
        .add_creature_from_oracle(p(0), "The Seventh Doctor", 3, 3, SEVENTH_DOCTOR_ORACLE)
        .id();
    let hand_card = scenario.add_spell_to_hand(p(0), "Free Spell", true).id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(doctor, AttackTarget::Player(p(1)))])
        .expect("attacking in-range P1 must succeed");

    // The attack trigger: P0 chooses the hand card…
    drive_to_wait(&mut runner, "ChooseFromZoneChoice");
    runner
        .act(GameAction::SelectCards {
            cards: vec![hand_card],
        })
        .expect("choosing the hand card must succeed");
    // …then the DEFENDING player (P1) guesses — no fallback, no re-gate.
    drive_to_wait(&mut runner, "OpponentGuess");
    let options = match &runner.state().waiting_for {
        WaitingFor::OpponentGuess {
            player, options, ..
        } => {
            assert_eq!(*player, p(1), "the defending player guesses");
            options.clone()
        }
        other => panic!("expected the defender's guess, got {other:?}"),
    };
    runner
        .act(GameAction::ChooseOption {
            choice: options[0].clone(),
        })
        .expect("answering the guess must succeed");
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::OpponentGuess { .. }),
        "the guess completes, got {:?}",
        runner.state().waiting_for
    );
}

fn wolf(
    scenario: &mut GameScenario,
    owner: PlayerId,
    name: &str,
    power: i32,
    toughness: i32,
) -> ObjectId {
    scenario
        .add_creature(owner, name, power, toughness)
        .with_subtypes(vec!["Wolf"])
        .id()
}

/// A Master-of-the-Wild-Hunt-shaped damage division node (mechanic-level):
/// the target's power divided among the chain tracked set. `target_chooser`
/// selects the divider relation under test.
fn division_node(
    target: ObjectId,
    source: ObjectId,
    controller: PlayerId,
    target_chooser: Option<TargetFilter>,
    tracked_set: TrackedSetId,
    amount: QuantityExpr,
) -> ResolvedAbility {
    let mut node = ResolvedAbility::new(
        Effect::DealDamage {
            amount,
            target: TargetFilter::TrackedSetFiltered {
                id: tracked_set,
                filter: Box::new(TargetFilter::Typed(
                    TypedFilter::default().subtype("Wolf".to_string()),
                )),
                caused_by: None,
            },
            damage_source: Some(DamageSource::Target),
            excess: None,
        },
        vec![TargetRef::Object(target)],
        source,
        controller,
    );
    node.distribute = Some(DistributionUnit::Damage);
    node.target_chooser = target_chooser;
    node
}

fn power_of_target() -> QuantityExpr {
    QuantityExpr::Ref {
        qty: QuantityRef::Power {
            scope: ObjectScope::Target,
            target_slot: PowerTargetSlot::Derived,
        },
    }
}

fn distribute_among(runner: &mut GameRunner) -> (PlayerId, u32, Vec<TargetRef>) {
    match &runner.state().waiting_for {
        WaitingFor::DistributeAmong {
            player,
            total,
            targets,
            unit,
            scope,
        } => {
            assert_eq!(*unit, DistributionUnit::Damage);
            assert!(
                matches!(scope, DistributionScope::ResolutionCandidates { .. }),
                "a resolution-time division, got {scope:?}"
            );
            (*player, *total, targets.clone())
        }
        other => panic!("expected DistributeAmong, got {other:?}"),
    }
}

/// V-P3a-28: resolution division with an `Opponent`-ref divider on the
/// all-out board seats the 801.5c fallback (C16 seat half). Mechanic-level
/// (D13: no produced `Opponent`-ref divider exists — the TRUE divider set
/// is {Master/ParentTargetController}).
/// Revert-failing: drop the seat fallback ⇒ the controller divides (wrong).
///
/// Split note (defective-reference route): one board cannot make BOTH C16
/// halves bite — the fallback needs P0 at range 0, but then the controller
/// scope (P0's objects only) always sits inside the neighbor fallback's
/// range, so the divider half is vacuous. This test pins the SEAT on r0;
/// the next pins the dual CANDIDATES on r1 (first in-range divider, no
/// election — the existing shape).
#[test]
fn division_opponent_ref_fallback_divides() {
    let mut scenario = six_seat_p0_range_zero();
    let source = scenario.add_land(p(0), "Source Land").id();
    let w0a = wolf(&mut scenario, p(0), "P0 Wolf A", 2, 9);
    let w0b = wolf(&mut scenario, p(0), "P0 Wolf B", 2, 9);
    let giant = scenario.add_creature(p(1), "Giant", 5, 5).id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    crate::game::effects::publish_tracked_set(runner.state_mut(), vec![w0a, w0b]);
    let set = runner
        .state()
        .chain_tracked_set_id
        .expect("the tracked set must publish");

    let node = division_node(
        giant,
        source,
        p(0),
        Some(TargetFilter::Opponent),
        set,
        power_of_target(),
    );
    let mut events = Vec::new();
    crate::game::effects::resolve_ability_chain(runner.state_mut(), &node, &mut events, 0)
        .expect("division must pause");
    let (divider, total, targets) = distribute_among(&mut runner);
    assert_eq!(divider, p(1), "the fallback P1 divides (relation Opponent)");
    assert_eq!(total, 5, "the giant's power");
    assert_eq!(targets.len(), 2, "both P0 wolves offered");
    runner
        .act(GameAction::DistributeAmong {
            distribution: vec![(TargetRef::Object(w0a), 3), (TargetRef::Object(w0b), 2)],
        })
        .expect("the fallback's division must succeed");
    assert_eq!(
        runner.state().objects[&w0a].damage_marked(Reader::Outside),
        3
    );
    assert_eq!(
        runner.state().objects[&w0b].damage_marked(Reader::Outside),
        2
    );
}

/// V-P3a-28: division candidates are controller-scope ∩ divider-range (C16
/// candidate half, both directions). P0 r1, divider P1 (first in-range):
/// the P5 (controller-only) wolf and the P2 (divider-only) wolf are both
/// refused; the intersection divides.
/// Revert-failing: drop the divider conjunct ⇒ P5's wolf offered; drop the
/// controller half (P2) ⇒ P2's wolf offered.
#[test]
fn division_candidates_dual_range_intersection() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_land(p(0), "Source Land").id();
    let w0 = wolf(&mut scenario, p(0), "P0 Wolf", 2, 9);
    let w1 = wolf(&mut scenario, p(1), "P1 Wolf", 2, 9);
    let w5 = wolf(&mut scenario, p(5), "P5 Wolf", 2, 9);
    let w2 = wolf(&mut scenario, p(2), "P2 Wolf", 2, 9);
    let giant = scenario.add_creature(p(1), "Giant", 5, 5).id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    crate::game::effects::publish_tracked_set(runner.state_mut(), vec![w0, w1, w5, w2]);
    let set = runner
        .state()
        .chain_tracked_set_id
        .expect("the tracked set must publish");

    let node = division_node(
        giant,
        source,
        p(0),
        Some(TargetFilter::Opponent),
        set,
        power_of_target(),
    );
    let mut events = Vec::new();
    crate::game::effects::resolve_ability_chain(runner.state_mut(), &node, &mut events, 0)
        .expect("division must pause");
    let (divider, total, targets) = distribute_among(&mut runner);
    assert_eq!(
        divider,
        p(1),
        "first in-range opponent divides (no election)"
    );
    assert_eq!(total, 5, "the giant's power");
    assert_eq!(
        targets.iter().collect::<BTreeSet<_>>(),
        BTreeSet::from([&TargetRef::Object(w0), &TargetRef::Object(w1)]),
        "candidates = controller-scope ∩ divider-range"
    );
    runner
        .act(GameAction::DistributeAmong {
            distribution: vec![(TargetRef::Object(w0), 3), (TargetRef::Object(w1), 2)],
        })
        .expect("the division must succeed");
    assert_eq!(
        runner.state().objects[&w0].damage_marked(Reader::Outside),
        3
    );
    assert_eq!(
        runner.state().objects[&w1].damage_marked(Reader::Outside),
        2
    );
    assert_eq!(
        runner.state().objects[&w5].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(
        runner.state().objects[&w2].damage_marked(Reader::Outside),
        0
    );
}

/// V-P3a-28 hostile: `ParentTargetController` divider whose parent target is
/// unresolvable (dangling announced target — the departed-parent shape) ⇒
/// the controller divides (first branch: unfiltered replay `None`, NOT the
/// fallback — a failed specific beats a generic).
#[test]
fn division_unresolvable_parent_divider_falls_to_controller() {
    let mut scenario = six_seat_range_one();
    let source = scenario.add_land(p(0), "Source Land").id();
    let w0a = wolf(&mut scenario, p(0), "P0 Wolf A", 2, 9);
    let w0b = wolf(&mut scenario, p(0), "P0 Wolf B", 2, 9);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    crate::game::effects::publish_tracked_set(runner.state_mut(), vec![w0a, w0b]);
    let set = runner
        .state()
        .chain_tracked_set_id
        .expect("the tracked set must publish");

    let mut node = division_node(
        ObjectId(9999),
        source,
        p(0),
        Some(TargetFilter::ParentTargetController),
        set,
        QuantityExpr::Fixed { value: 5 },
    );
    node.effect = match node.effect {
        Effect::DealDamage { amount, target, .. } => Effect::DealDamage {
            amount,
            target,
            damage_source: None,
            excess: None,
        },
        other => other,
    };
    let mut events = Vec::new();
    crate::game::effects::resolve_ability_chain(runner.state_mut(), &node, &mut events, 0)
        .expect("division must pause");
    let (divider, total, targets) = distribute_among(&mut runner);
    assert_eq!(
        divider,
        p(0),
        "unresolvable parent ⇒ the controller divides (not the fallback)"
    );
    assert_eq!(total, 5);
    assert_eq!(targets.len(), 2, "both P0 wolves offered");
    runner
        .act(GameAction::DistributeAmong {
            distribution: vec![(TargetRef::Object(w0a), 5)],
        })
        .expect("the controller's division must succeed");
    assert_eq!(
        runner.state().objects[&w0a].damage_marked(Reader::Outside),
        5
    );
}

/// Master of the Wild Hunt (verbatim Oracle — the integration suite proves
/// this parses to the ParentTargetController divider).
const MASTER_OF_THE_WILD_HUNT: &str = "At the beginning of your upkeep, create a 2/2 green Wolf creature token.\n{T}: Tap all untapped Wolf creatures you control. Each Wolf tapped this way deals damage equal to its power to target creature. That creature deals damage equal to its power divided as its controller chooses among any number of those Wolves.";

/// V-P3a-28 hostile: a LEGAL parent target ⇒ its controller is in
/// controller-range by 801.2d + snapshot (fallback unreachable), and the
/// in-range divider divides normally (reach-guard). Real-card Master E2E.
#[test]
fn master_divider_in_range_divides_normally() {
    let mut scenario = six_seat_range_one();
    let master = scenario
        .add_creature_from_oracle(
            p(0),
            "Master of the Wild Hunt",
            3,
            3,
            MASTER_OF_THE_WILD_HUNT,
        )
        .id();
    let w1 = wolf(&mut scenario, p(0), "Wolf One", 1, 1);
    let w4 = wolf(&mut scenario, p(0), "Wolf Four", 4, 4);
    let giant = scenario.add_creature(p(1), "Target Giant", 6, 6).id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    runner
        .act(GameAction::ActivateAbility {
            source_id: master,
            ability_index: 0,
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        })
        .expect("activate Master");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(giant)),
        })
        .expect("target the giant");
    for _ in 0..16 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            WaitingFor::DistributeAmong { .. } => break,
            other => panic!("unexpected wait: {other:?}"),
        }
    }
    let (divider, total, targets) = distribute_among(&mut runner);
    assert_eq!(
        divider,
        p(1),
        "the legal parent target's controller divides (in range by 801.2d)"
    );
    assert_eq!(total, 6, "the giant's power");
    assert_eq!(
        targets.iter().collect::<BTreeSet<_>>(),
        BTreeSet::from([&TargetRef::Object(w1), &TargetRef::Object(w4)]),
        "the tapped Wolves are candidates"
    );
    runner
        .act(GameAction::DistributeAmong {
            distribution: vec![(TargetRef::Object(w1), 1), (TargetRef::Object(w4), 5)],
        })
        .expect("a legal division is accepted");
    assert_eq!(runner.state().objects[&w1].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&w4].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&giant].damage_marked(Reader::Outside),
        5,
        "clause 2 dealt 1+4 before the division"
    );
}

/// Council's Judgment (card-data verbatim Oracle — the recharter's §6
/// anchor, triple-verified: planner, reviewer, and this module's own
/// card-data read). Sorcery {1}{W}{W}.
const COUNCILS_JUDGMENT: &str = "Will of the council \u{2014} Starting with you, each player votes for a nonland permanent you don't control. Exile each permanent with the most votes or tied for most votes.";

/// Plea for Power (Scryfall Oracle, as quoted by the vote integration
/// suite). Sorcery {3}{U}.
const PLEA_FOR_POWER: &str = "Will of the council \u{2014} Starting with you, each player votes for time or knowledge. If time gets more votes, take an extra turn after this one. If knowledge gets more votes or the vote is tied, draw three cards.";

fn councils_judgment_in_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(p(0), "Council's Judgment", false, COUNCILS_JUDGMENT)
        .id()
}

fn plea_in_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(p(0), "Plea for Power", false, PLEA_FOR_POWER)
        .id()
}

fn fund_council(runner: &mut GameRunner) {
    add_mana(runner.state_mut(), p(0), ManaType::White, 2);
    add_mana(runner.state_mut(), p(0), ManaType::Colorless, 1);
}

fn fund_plea(runner: &mut GameRunner) {
    add_mana(runner.state_mut(), p(0), ManaType::Blue, 1);
    add_mana(runner.state_mut(), p(0), ManaType::Colorless, 3);
}

/// The current voter + pool of an open object-vote prompt.
fn vote_prompt(runner: &GameRunner) -> (PlayerId, Vec<ObjectId>) {
    match &runner.state().waiting_for {
        WaitingFor::VoteChoice {
            player,
            candidate_objects,
            ..
        } => (*player, candidate_objects.iter().copied().collect()),
        other => panic!("expected VoteChoice, got {other:?}"),
    }
}

fn submit_candidate(runner: &mut GameRunner, candidate: ObjectId) {
    let (_, pool) = vote_prompt(runner);
    let index = pool
        .iter()
        .position(|id| *id == candidate)
        .expect("the ballot must name a pool member") as u32;
    runner
        .act(GameAction::SubmitVoteCandidate {
            candidate_index: index,
        })
        .expect("a legal ballot must succeed");
}

/// V-P3a-29(a): Council's Judgment seats exactly the in-range electorate
/// with non-empty intersections (C17 population + intersection). 6-seat r1:
/// pool {O1,O5}, prompted [P0,P1,P5] in APNAP order, exile follows the gated
/// tally. (b-hostile folded in: P0's own ballot for any pool member is
/// accepted — P0 votes O1 first.)
/// Revert-failing: drop the population conjunct ⇒ P2/P3/P4 prompted; drop
/// the controller pool-half ⇒ O2 in the pool.
#[test]
fn council_judgment_seats_gated_electorate() {
    let mut scenario = six_seat_range_one();
    let o0 = scenario.add_creature(p(0), "P0 Bear", 2, 2).id();
    let o1 = scenario.add_creature(p(1), "P1 Bear", 2, 2).id();
    let o5 = scenario.add_creature(p(5), "P5 Bear", 2, 2).id();
    let o2 = scenario.add_creature(p(2), "P2 Bear", 2, 2).id();
    let judgment = councils_judgment_in_hand(&mut scenario);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    set_mana_cost(
        runner.state_mut(),
        judgment,
        vec![ManaCostShard::White, ManaCostShard::White],
        1,
    );
    fund_council(&mut runner);

    runner.cast(judgment).resolve();
    // Pool: nonland, not-P0-controlled, in-P0-range.
    let (_, pool) = vote_prompt(&runner);
    assert_eq!(
        pool.iter().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([o1, o5]),
        "pool spans the in-range non-P0 permanents (O0 controlled, O2 out of range)"
    );
    // Ballots in APNAP order; P0 votes O1 (own ballot accepted).
    let mut prompted: Vec<PlayerId> = Vec::new();
    for (voter, pick) in [(p(0), o1), (p(1), o1), (p(5), o5)] {
        let (who, _) = vote_prompt(&runner);
        assert_eq!(who, voter, "APNAP voter order");
        prompted.push(who);
        submit_candidate(&mut runner, pick);
    }
    assert_eq!(prompted, vec![p(0), p(1), p(5)]);
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::VoteChoice { .. }),
        "the vote completes after three ballots, got {:?}",
        runner.state().waiting_for
    );
    // Tally O1:2, O5:1 ⇒ exile O1 only.
    assert_eq!(runner.state().objects[&o1].zone, Zone::Exile);
    for id in [o0, o2, o5] {
        assert_eq!(
            runner.state().objects[&id].zone,
            Zone::Battlefield,
            "{id:?} stays"
        );
    }
    let voters: Vec<PlayerId> = runner
        .state()
        .last_vote_ballots
        .iter()
        .map(|(voter, _)| *voter)
        .collect();
    assert_eq!(
        voters,
        vec![p(0), p(1), p(5)],
        "the ledger holds exactly the gated ballots"
    );
}

/// V-P3a-29(b): the voter half — P1's ballot for O5 (in the pool but out of
/// P1's own range) is REFUSED; a legal ballot then succeeds (C17 answer
/// conjunct).
/// Revert-failing: drop the answer conjunct ⇒ the refusal vanishes.
#[test]
fn council_judgment_voter_half_refuses_out_of_range_ballot() {
    let mut scenario = six_seat_range_one();
    let o1 = scenario.add_creature(p(1), "P1 Bear", 2, 2).id();
    let o5 = scenario.add_creature(p(5), "P5 Bear", 2, 2).id();
    let judgment = councils_judgment_in_hand(&mut scenario);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    set_mana_cost(
        runner.state_mut(),
        judgment,
        vec![ManaCostShard::White, ManaCostShard::White],
        1,
    );
    fund_council(&mut runner);

    runner.cast(judgment).resolve();
    submit_candidate(&mut runner, o1);
    // P1's turn: O5 is in the pool but out of P1's range.
    let (who, pool) = vote_prompt(&runner);
    assert_eq!(who, p(1));
    assert!(pool.contains(&o5), "premise: O5 is in the shared pool");
    let o5_index = pool.iter().position(|id| *id == o5).unwrap() as u32;
    let refused = runner.act(GameAction::SubmitVoteCandidate {
        candidate_index: o5_index,
    });
    match refused {
        Err(crate::game::EngineError::InvalidAction(message)) => {
            assert!(
                message.contains("range of influence"),
                "the C17 refusal names range, got {message:?}"
            );
        }
        other => panic!("P1's ballot for O5 must be refused, got {other:?}"),
    }
    // A legal ballot succeeds and the vote completes.
    submit_candidate(&mut runner, o1);
    submit_candidate(&mut runner, o5);
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::VoteChoice { .. }),
        "the vote completes, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&o1].zone, Zone::Exile);
}

/// V-P3a-29(c): a voter whose ballot intersection is empty is never
/// prompted (C17 mint-time skip). Pool {O5}: P1 (no in-range candidate)
/// sits out; P0 and P5 decide.
/// Revert-failing: drop the intersection conjunct ⇒ P1 prompted.
#[test]
fn council_judgment_empty_intersection_voter_sits_out() {
    let mut scenario = six_seat_range_one();
    let o5 = scenario.add_creature(p(5), "P5 Bear", 2, 2).id();
    let o2 = scenario.add_creature(p(2), "P2 Bear", 2, 2).id();
    let judgment = councils_judgment_in_hand(&mut scenario);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    set_mana_cost(
        runner.state_mut(),
        judgment,
        vec![ManaCostShard::White, ManaCostShard::White],
        1,
    );
    fund_council(&mut runner);

    runner.cast(judgment).resolve();
    let (_, pool) = vote_prompt(&runner);
    assert_eq!(
        pool.iter().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([o5]),
        "pool is exactly {{O5}} (O2 out of controller range)"
    );
    let mut prompted: Vec<PlayerId> = Vec::new();
    for (voter, pick) in [(p(0), o5), (p(5), o5)] {
        let (who, _) = vote_prompt(&runner);
        assert_eq!(who, voter);
        prompted.push(who);
        submit_candidate(&mut runner, pick);
    }
    assert_eq!(
        prompted,
        vec![p(0), p(5)],
        "P1 (empty intersection) is never prompted"
    );
    assert_eq!(runner.state().objects[&o5].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&o2].zone, Zone::Battlefield);
}

/// V-P3a-29(d): NAMED votes are fully ungated (5c-vacuity proof) — same r1
/// board, all six seats vote, out-of-range ballots tally. Plea for Power,
/// all "knowledge" ⇒ P0 draws three.
/// Revert-failing: any population gate on Named ⇒ fewer than six ballots.
#[test]
fn plea_for_power_named_vote_fully_ungated() {
    let mut scenario = six_seat_range_one();
    for i in 0..5 {
        scenario.add_card_to_library_top(p(0), &format!("LibCard{i}"));
    }
    let plea = plea_in_hand(&mut scenario);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    set_mana_cost(runner.state_mut(), plea, vec![ManaCostShard::Blue], 3);
    fund_plea(&mut runner);

    runner.cast(plea).resolve();
    // Hand AFTER the cast leaves it (the draw adds three to this).
    let p0_hand_before = runner.state().players[0].hand.len();
    let mut prompted: Vec<PlayerId> = Vec::new();
    for voter in [p(0), p(1), p(2), p(3), p(4), p(5)] {
        match &runner.state().waiting_for {
            WaitingFor::VoteChoice {
                player, options, ..
            } => {
                assert_eq!(*player, voter, "APNAP voter order");
                if prompted.is_empty() {
                    assert_eq!(
                        options.iter().collect::<BTreeSet<_>>(),
                        BTreeSet::from([&"time".to_string(), &"knowledge".to_string()]),
                        "verbatim option words"
                    );
                }
                prompted.push(*player);
            }
            other => panic!("expected {voter:?}'s ballot, got {other:?}"),
        }
        runner
            .act(GameAction::ChooseOption {
                choice: "knowledge".to_string(),
            })
            .expect("a named ballot must succeed");
    }
    assert_eq!(
        prompted.len(),
        6,
        "every seat votes, including out-of-range"
    );
    let voters: Vec<PlayerId> = runner
        .state()
        .last_vote_ballots
        .iter()
        .map(|(voter, _)| *voter)
        .collect();
    assert_eq!(voters.len(), 6, "out-of-range ballots tally");
    assert_eq!(
        runner.state().players[0].hand.len(),
        p0_hand_before + 3,
        "unanimous knowledge draws three"
    );
}

/// V-P3a-29(e): end-to-end gated tally where the unlimited-electorate winner
/// differs from the gated winner. Scripted P0→O5, P1→O1, P5→O5: gated O5:2
/// wins and only O5 is exiled (had P2/P3/P4 voted O1, O1 would win 4–2 —
/// their would-be ballots are absent by construction).
/// Revert-failing: drop either C17 conjunct ⇒ the outcome changes (extra
/// ballots or an illegal ballot).
#[test]
fn council_judgment_gated_tally_beats_unlimited_counterfactual() {
    let mut scenario = six_seat_range_one();
    let o1 = scenario.add_creature(p(1), "P1 Bear", 2, 2).id();
    let o5 = scenario.add_creature(p(5), "P5 Bear", 2, 2).id();
    let judgment = councils_judgment_in_hand(&mut scenario);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    set_mana_cost(
        runner.state_mut(),
        judgment,
        vec![ManaCostShard::White, ManaCostShard::White],
        1,
    );
    fund_council(&mut runner);

    runner.cast(judgment).resolve();
    for (voter, pick) in [(p(0), o5), (p(1), o1), (p(5), o5)] {
        let (who, _) = vote_prompt(&runner);
        assert_eq!(who, voter);
        submit_candidate(&mut runner, pick);
    }
    assert_eq!(
        runner.state().objects[&o5].zone,
        Zone::Exile,
        "gated winner O5 (2–1) exiled"
    );
    assert_eq!(runner.state().objects[&o1].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().last_vote_ballots.len(),
        3,
        "exactly the three gated ballots (out-of-range seats never vote)"
    );
}

/// V-P3a-29(a)-hostile: an `EachOpponent` object-vote on the all-out board
/// (mechanic-level — the scope is unproduced) emits zero prompts and
/// resolves cleanly (the existing no-tally path over the filtered queue).
#[test]
fn each_opponent_objects_vote_all_out_emits_zero_prompts() {
    let mut scenario = six_seat_p0_range_zero();
    let bear = scenario.add_creature(p(1), "P1 Bear", 2, 2).id();
    let judgment = councils_judgment_in_hand(&mut scenario);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // Mechanic-level scope mutation (the EachOpponent+Objects combination is
    // unproduced): parse CJ, flip the scope, cast.
    let mut abilities = runner.state().objects[&judgment].abilities.as_ref().clone();
    let found = abilities.iter_mut().any(|ability| {
        if let Effect::Vote { voter_scope, .. } = ability.effect.as_mut() {
            *voter_scope = VoterScope::EachOpponent;
            true
        } else {
            false
        }
    });
    assert!(found, "premise: CJ parses to an Effect::Vote");
    runner
        .state_mut()
        .objects
        .get_mut(&judgment)
        .unwrap()
        .abilities = std::sync::Arc::new(abilities);

    runner.cast(judgment).resolve();
    // The whole cast+resolve must never open a vote prompt...
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::VoteChoice { .. }),
        "zero prompts on the all-out EachOpponent board, got {:?}",
        runner.state().waiting_for
    );
    // ...and the spell resolves cleanly with the pool permanent untouched.
    assert_eq!(
        runner.state().objects[&judgment].zone,
        Zone::Graveyard,
        "the spell resolves (no-tally path)"
    );
    assert_eq!(runner.state().objects[&bear].zone, Zone::Battlefield);
}

/// V-P3a-07 hostile: all opponents out of range ⇒ the iteration completes
/// with zero prompts (first branch: the population filter, not per-seat skip).
#[test]
fn each_opponent_zone_iteration_all_out_completes_with_zero_prompts() {
    let mut scenario = six_seat_p0_range_zero();
    for seat in 0..6 {
        scenario.add_creature_to_graveyard(p(seat), &format!("Seat {seat} Creature"), 2, 2);
    }
    let source = each_ability_source(&mut scenario, p(0), vec![each_opponents_graveyard_choice()]);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    activate_each_source(&mut runner, source);

    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ),
        "zero prompts on the all-out board, got {:?}",
        runner.state().waiting_for
    );
}

// ── V-P3a-22–24 (P3a2): CR 801.6 activation gates ──

/// Land's Edge (verbatim Oracle — also in integration_cards/l.jsonl and the
/// ability_utils cross-activation precedent): "Any player may activate this
/// ability" ⇒ `activator_filter == PlayerFilter::All`.
const LANDS_EDGE_ORACLE: &str = "Discard a card: If the discarded card was a land card, this enchantment deals 2 damage to target player or planeswalker. Any player may activate this ability.";

fn lands_edge_on_board(scenario: &mut GameScenario, controller: PlayerId) -> ObjectId {
    scenario
        .add_enchantment_from_oracle(controller, "Land's Edge", LANDS_EDGE_ORACLE)
        .id()
}

/// Move a live Priority window to `player` (instant-speed actions only).
fn priority_to(runner: &mut GameRunner, player: PlayerId) {
    let state = runner.state_mut();
    state.priority_player = player;
    state.waiting_for = WaitingFor::Priority { player };
}

/// V-P3a-22/23 shared board: six seats r1, P0 controls Land's Edge, P0/P1/P3
/// each hold a discardable card (P1's is a land) — so a P3 refusal can only
/// be about range, never cost. Returns the runner, the edge, and P1's land.
fn lands_edge_limited_board() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = six_seat_range_one();
    let edge = lands_edge_on_board(&mut scenario, p(0));
    scenario.add_card_to_hand(p(0), "Mountain");
    let p1_land = scenario.add_land_to_hand(p(1), "Forest").id();
    scenario.add_card_to_hand(p(3), "Island");
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    let definition = &runner.state().objects[&edge].abilities[0];
    assert_eq!(definition.kind, AbilityKind::Activated);
    assert_eq!(definition.activator_filter, Some(PlayerFilter::All));
    (runner, edge, p1_land)
}

/// V-P3a-22: P0 controls Land's Edge; out-of-range P3 submits
/// `ActivateAbility` ⇒ refused with the 801.6 message. Refusal-only: the
/// stack stays empty and P3's hand is untouched (no partial cost payment).
/// Revert-failing: drop the P3a2 gate ⇒ the activation is accepted.
#[test]
fn lands_edge_out_of_range_activation_refused() {
    let (mut runner, edge, _) = lands_edge_limited_board();
    assert!(
        !in_range_set(runner.state(), p(3)).contains(&p(0)),
        "premise: P0 is outside P3's range"
    );
    priority_to(&mut runner, p(3));
    let hand_before = runner.state().players[3].hand.len();
    let refused = runner.act(GameAction::ActivateAbility {
        source_id: edge,
        ability_index: 0,
        payment_mode: crate::types::game_state::CastPaymentMode::Manual,
    });
    match refused {
        Err(crate::game::EngineError::InvalidAction(message)) => {
            assert!(
                message.contains("range of influence"),
                "the 801.6 refusal names range, got {message:?}"
            );
        }
        other => panic!("P3's out-of-range activation must be refused, got {other:?}"),
    }
    assert!(
        runner.state().stack.is_empty(),
        "a refused activation leaves no stack entry"
    );
    assert_eq!(
        runner.state().players[3].hand.len(),
        hand_before,
        "a refused activation pays no cost"
    );
}

/// V-P3a-22 same-board pins: the out-of-range ability is absent from P3's
/// priority offers and flat actions, while in-range P1 IS offered it (the
/// positive control on the same board).
/// Revert-failing: drop the P3a2 gate ⇒ P3 is offered the ability.
#[test]
fn lands_edge_out_of_range_absent_from_offers() {
    let (mut runner, edge, _) = lands_edge_limited_board();
    // P3's window: no offers.
    priority_to(&mut runner, p(3));
    let principal = engine::priority_principal_for_preflight(runner.state())
        .expect("P3's synchronized window has a principal");
    assert!(
        crate::game::casting::priority_activate_ability_announcements(runner.state(), &principal)
            .is_empty(),
        "P3 must not be offered the out-of-range ability"
    );
    assert!(
        !crate::ai_support::flat_priority_actions(runner.state())
            .iter()
            .any(
                |action| matches!(action, GameAction::ActivateAbility { source_id, .. }
                if *source_id == edge)
            ),
        "P3's flat actions must not carry the out-of-range activation"
    );
    // P1's window on the same board: the ability IS offered (nothing else
    // on the board is activatable, so the offer list is exactly the edge).
    priority_to(&mut runner, p(1));
    let principal = engine::priority_principal_for_preflight(runner.state())
        .expect("P1's synchronized window has a principal");
    assert_eq!(
        crate::game::casting::priority_activate_ability_announcements(runner.state(), &principal)
            .len(),
        1,
        "in-range P1 must be offered exactly the edge activation"
    );
    assert!(
        crate::ai_support::flat_priority_actions(runner.state())
            .iter()
            .any(
                |action| matches!(action, GameAction::ActivateAbility { source_id, .. }
                if *source_id == edge)
            ),
        "P1's flat actions must carry the edge activation"
    );
}

/// V-P3a-22 same-board pins: `can_activate_ability_now` is false for P3
/// (true for in-range P1, whose discard is payable) and
/// `activation_block_reasons` carries no entry for the edge — an Illegal
/// ability is not a cost problem.
/// Revert-failing: drop the P3a2 gate ⇒ P3's verdict flips to true.
#[test]
fn lands_edge_out_of_range_verdict_and_no_cost_readout() {
    let (mut runner, edge, _) = lands_edge_limited_board();
    assert!(
        !crate::game::casting::can_activate_ability_now(runner.state(), p(3), edge, 0),
        "P3's verdict must be false (range, not cost — P3 holds a card)"
    );
    assert!(
        crate::game::casting::can_activate_ability_now(runner.state(), p(1), edge, 0),
        "in-range P1's verdict must be true"
    );
    priority_to(&mut runner, p(3));
    assert!(
        !crate::ai_support::activation_block_reasons(runner.state()).contains_key(&edge),
        "an out-of-range (Illegal) ability is not withheld for cost"
    );
}

/// V-P3a-23: in-range P1 activates ⇒ target selection (P2-gated: P0 legal,
/// P3 not) ⇒ discards a land ⇒ resolves for 2 to P0.
/// Revert-failing: drop the P3a2 gate ⇒ unchanged (reach-guard).
#[test]
fn lands_edge_in_range_activation_resolves() {
    let (mut runner, edge, p1_land) = lands_edge_limited_board();
    assert!(
        in_range_set(runner.state(), p(1)).contains(&p(0)),
        "premise: P0 is inside P1's range"
    );
    priority_to(&mut runner, p(1));
    let life_before = runner.state().players[0].life;
    runner
        .act(GameAction::ActivateAbility {
            source_id: edge,
            ability_index: 0,
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        })
        .expect("in-range activation must be accepted");
    match &runner.state().waiting_for {
        WaitingFor::TargetSelection {
            player, selection, ..
        } => {
            assert_eq!(*player, p(1), "the activator chooses the target");
            assert!(
                selection
                    .current_legal_targets
                    .contains(&TargetRef::Player(p(0))),
                "in-range P0 must be targetable, got {:?}",
                selection.current_legal_targets
            );
            assert!(
                !selection
                    .current_legal_targets
                    .contains(&TargetRef::Player(p(3))),
                "out-of-range P3 must not be targetable (P2), got {:?}",
                selection.current_legal_targets
            );
        }
        other => panic!("Land's Edge must reach target selection, got {other:?}"),
    }
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(p(0))),
        })
        .expect("targeting P0 must succeed");
    // Pay the discard cost, then pass to resolution.
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::PayCost { choices, count, .. } => {
                let selection: Vec<ObjectId> = if choices.contains(&p1_land) {
                    vec![p1_land]
                } else {
                    choices.into_iter().take(count).collect()
                };
                runner
                    .act(GameAction::SelectCards { cards: selection })
                    .expect("the discard payment must be accepted");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected wait during Land's Edge resolution: {other:?}"),
        }
    }
    assert!(runner.state().stack.is_empty(), "the ability must resolve");
    assert_eq!(
        runner.state().objects[&p1_land].zone,
        Zone::Graveyard,
        "the discarded land must be in the graveyard"
    );
    assert_eq!(
        runner.state().players[0].life,
        life_before - 2,
        "discarding a land deals 2 to the targeted player"
    );
}

/// V-P3a-23 unlimited parity: the same cross-seat activation (P3 activating
/// P0's edge) is allowed when the snapshot is None.
/// Revert-failing: N/A (None-transparent by construction; guards the `None`
/// arm of the gate).
#[test]
fn lands_edge_cross_seat_activation_allowed_when_unlimited() {
    let config = FormatConfig::standard();
    assert!(
        config.range_of_influence.is_none(),
        "premise: standard is unlimited"
    );
    let mut scenario = GameScenario::new_with_format(config, 6, 42);
    let edge = lands_edge_on_board(&mut scenario, p(0));
    scenario.add_card_to_hand(p(3), "Island");
    let mut runner = scenario.build();
    engine::start_game_skip_mulligan(runner.state_mut());
    assert!(
        runner.state().range_snapshot.is_none(),
        "unlimited boards carry no snapshot"
    );
    {
        let state = runner.state_mut();
        state.phase = Phase::PreCombatMain;
        state.active_player = p(0);
    }
    assert!(
        crate::game::casting::can_activate_ability_now(runner.state(), p(3), edge, 0),
        "P3's verdict must be true on an unlimited board"
    );
    priority_to(&mut runner, p(3));
    runner
        .act(GameAction::ActivateAbility {
            source_id: edge,
            ability_index: 0,
            payment_mode: crate::types::game_state::CastPaymentMode::Manual,
        })
        .expect("cross-seat activation must be allowed when unlimited");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "the activation must reach target selection, got {:?}",
        runner.state().waiting_for
    );
}

/// V-P3a-23 self pin: P0 activates their own edge on the limited board ⇒
/// proceeds to target selection (self always in range, CR 801.2b
/// self-insert).
/// Revert-failing: drop the P3a2 gate ⇒ unchanged (reach-guard).
#[test]
fn lands_edge_self_activation_parity_on_limited_board() {
    let (mut runner, edge, _) = lands_edge_limited_board();
    // P0 already holds priority from `begin_limited`.
    runner
        .act(GameAction::ActivateAbility {
            source_id: edge,
            ability_index: 0,
            payment_mode: crate::types::game_state::CastPaymentMode::Manual,
        })
        .expect("self activation must be accepted");
    match &runner.state().waiting_for {
        WaitingFor::TargetSelection { player, .. } => {
            assert_eq!(*player, p(0), "the controller chooses the target");
        }
        other => panic!("self activation must reach target selection, got {other:?}"),
    }
}

// Fblthp's plot-from-library lines (Ward omitted — irrelevant here; routed
// through the real parser by `from_oracle_text`, mirroring the casting_tests
// plot_from_library suite).
const FBLTHP_PLOT_ORACLE: &str = "You may look at the top card of your library any time.\nThe top card of your library has plot. The plot cost is equal to its mana cost.\nYou may plot nonland cards from the top of your library.";

fn make_nonland_blue(state: &mut GameState, id: ObjectId) {
    let obj = state.objects.get_mut(&id).unwrap();
    obj.card_types.core_types = vec![CoreType::Creature];
    obj.mana_cost = ManaCost::Cost {
        shards: vec![ManaCostShard::Blue],
        generic: 1,
    };
}

/// V-P3a-24: plot-from-library (a special action, CR 702.170b — not an
/// activated ability) still initiates under the same limited snapshot: the
/// card exiles face up, `Plotted` stamps immediately, the stack stays empty.
/// Revert-failing: remove the plot exemption ⇒ the initiation is refused.
#[test]
fn plot_from_library_exempt_under_limited_range() {
    let mut scenario = six_seat_range_one();
    let fblthp = {
        let mut builder = scenario.add_creature(p(0), "Fblthp, Lost on the Range", 1, 1);
        builder.from_oracle_text(FBLTHP_PLOT_ORACLE);
        builder.id()
    };
    let top = scenario.add_card_to_library_top(p(0), "Augury Owl");
    let mut runner = scenario.build();
    make_nonland_blue(runner.state_mut(), top);
    begin_limited(&mut runner);
    assert_eq!(
        crate::game::casting::top_of_library_plot_source(runner.state(), p(0)),
        Some((top, fblthp)),
        "premise: the nonland top is plot-authorized"
    );
    add_mana(runner.state_mut(), p(0), ManaType::Blue, 1);
    add_mana(runner.state_mut(), p(0), ManaType::Colorless, 1);
    let index = crate::game::casting::activated_ability_definitions(runner.state(), top)
        .into_iter()
        .find(|(_, definition)| definition.activation_zone == Some(Zone::Library))
        .map(|(index, _)| index)
        .expect("the authorized top card must carry the runtime-granted plot ability");
    let turn = runner.state().turn_number;
    let events = runner
        .act(GameAction::ActivateAbility {
            source_id: top,
            ability_index: index,
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        })
        .expect("plot must initiate under limited range (special-action exemption)")
        .events;
    assert_eq!(
        runner.state().objects[&top].zone,
        Zone::Exile,
        "paying the plot cost exiles the top card from the library"
    );
    assert!(
        runner.state().stack.is_empty(),
        "plot is a special action — it must NOT use the stack"
    );
    assert!(
        !runner.state().objects[&top].face_down,
        "plot exiles FACE UP — CR 702.170 has no face-down clause"
    );
    let plotted_turn = runner.state().objects[&top]
        .casting_permissions
        .iter()
        .find_map(|permission| match permission {
            CastingPermission::Plotted { turn_plotted } => Some(*turn_plotted),
            _ => None,
        })
        .expect("the exiled card must carry the Plotted permission");
    assert_eq!(
        plotted_turn, turn,
        "turn_plotted stamps to the turn the card was plotted"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::BecomesPlotted {
                object_id,
                player_id
            } if *object_id == top && *player_id == p(0)
        )),
        "a BecomesPlotted event must be emitted for the plotting player"
    );
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "exactly {{1}}{{U}} must be spent"
    );
}

/// Mechanic-level "only your opponents may activate" source (no printed
/// card needed for the seam): permission-then-range composition witness.
fn opponent_activated_source(scenario: &mut GameScenario, controller: PlayerId) -> ObjectId {
    let mut ability = AbilityDefinition::new(
        AbilityKind::Activated,
        Effect::GainLife {
            amount: QuantityExpr::Fixed { value: 1 },
            player: TargetFilter::Controller,
        },
    );
    ability.activator_filter = Some(PlayerFilter::Opponent);
    scenario
        .add_artifact_from_oracle(controller, "Opponent Lever", "")
        .with_ability_definition(ability)
        .id()
}

/// V-P3a-24(b): permission-then-range composition — out-of-range P3 is a
/// genuine opponent (passes the `Opponent` permission arm) and then fails
/// RANGE: the refusal names range, not authority (never `NotYourPriority`).
/// Revert-failing: drop the P3a2 gate ⇒ the activation is accepted.
#[test]
fn opponent_filter_out_of_range_refused_on_range_after_permission() {
    let mut scenario = six_seat_range_one();
    let lever = opponent_activated_source(&mut scenario, p(0));
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    assert!(
        crate::game::players::is_opponent(runner.state(), p(0), p(3)),
        "premise: P3 is P0's opponent, so permission passes"
    );
    priority_to(&mut runner, p(3));
    match runner.act(GameAction::ActivateAbility {
        source_id: lever,
        ability_index: 0,
        payment_mode: crate::types::game_state::CastPaymentMode::Auto,
    }) {
        Err(crate::game::EngineError::InvalidAction(message)) => {
            assert!(
                message.contains("range of influence"),
                "the composition refusal names range, got {message:?}"
            );
        }
        other => panic!("P3's out-of-range activation must fail on range, got {other:?}"),
    }
    assert!(
        runner.state().stack.is_empty(),
        "a refused activation leaves no stack entry"
    );
}

/// V-P3a-24(b) reach-guard: in-range opponent P1 activates the same lever ⇒
/// reaches the stack and resolves (P1 gains 1).
/// Revert-failing: drop the P3a2 gate ⇒ unchanged.
#[test]
fn opponent_filter_in_range_opponent_activates_and_resolves() {
    let mut scenario = six_seat_range_one();
    let lever = opponent_activated_source(&mut scenario, p(0));
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    priority_to(&mut runner, p(1));
    let life_before = runner.state().players[1].life;
    runner
        .act(GameAction::ActivateAbility {
            source_id: lever,
            ability_index: 0,
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        })
        .expect("in-range opponent activation must be accepted");
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the costless, targetless activation reaches the stack"
    );
    runner.resolve_top();
    assert_eq!(
        runner.state().players[1].life,
        life_before + 1,
        "the lever resolves for its activator"
    );
}
