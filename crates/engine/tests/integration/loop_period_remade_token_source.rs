//! CR 733.2a: a loop whose mana source is a token it sacrifices and makes again every cycle
//! (CR 111.7, CR 111.1) is offered at its first recurrence, and its take performs the cycles.
//!
//! Every board is driven through `apply()` in each mode that offers. A reference is the same
//! board with detection off, driven by hand for as many cycles as the live board performed.
//! A row that pins a refusal asks the certifier about frames driven by hand with detection off.

use engine::game::object_reads::Reader;
use std::collections::BTreeSet;
use std::path::Path;

use engine::analysis::decision_template::{IterationCount, ShortcutDecisionSchema};
use engine::analysis::loop_check::{LoopCertificate, ShortcutResponse, WinKind};
use engine::analysis::repetition_delta::{certify, first_breakpoint, foreign_breakpoint_for_tests};
use engine::analysis::resource::{
    history_covers_for_tests, loop_states_equal_modulo_resources, CounterClass, FodderCoverRefusal,
    ObjectClass, ObjectGrowthVerdict, RecurrenceCover, ResourceAxis, ResourceVector,
    SignatureScope,
};
use engine::database::card_db::CardDatabase;
use engine::game::engine::{apply, certify_object_growth_frames_for_tests};
use engine::game::mana_abilities::is_mana_ability;
use engine::game::period_confirm::PeriodPerformance;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::{play_trace_view, NamingCause};
use engine::types::ability::{AbilityKind, TargetFilter, TargetRef};
use engine::types::actions::{DebugAction, DebugTokenRequest, GameAction};
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, LossReason};
use engine::types::game_state::{
    ActionResult, CastPaymentMode, GameState, LoopDetectionMode, ManaChoice, PersistedGameState,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::{
    InteractionChoice, InteractionOpportunityResponse, InteractionPresentationSurface,
    InteractionResponseSpec, InteractionRoleCode, InteractionShortcutCountSpec,
    InteractionShortcutObjectChangeKind, InteractionShortcutOutcome,
    InteractionShortcutOutcomeKind, InteractionShortcutPeriod, InteractionShortcutPreview,
    InteractionShortcutPreviewEntry, InteractionShortcutPreviewFamily,
};
use engine::types::log::{LogCategory, LogImportance, LogSegment};
use engine::types::mana::{ManaColor, ManaType};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::mandatory_loop_draws::damage_rows;
use crate::support::shared_card_db;

/// Bounds a runaway drive; no assertion reads it.
const BEAT_CAP: usize = 400;

/// The cycles a fixed-count take is declared for.
const TAKEN: u32 = 5;

const POOL: [ManaType; 6] = [
    ManaType::White,
    ManaType::Blue,
    ManaType::Black,
    ManaType::Red,
    ManaType::Green,
    ManaType::Colorless,
];

/// How a drive answers the prompts a board's loop asks.
#[derive(Clone)]
pub(crate) struct Answers {
    pub(crate) color: ManaType,
    /// What every target prompt names, and every source choice and cost `cost` leaves unnamed.
    pub(crate) aim: Option<TargetRef>,
    /// The permanent a sacrifice or tap cost names when it is not `aim`.
    pub(crate) cost: Option<ObjectId>,
    /// The answer to a "you may".
    pub(crate) accept: bool,
}

impl Answers {
    /// The object `aim` names.
    fn aimed(&self) -> Option<ObjectId> {
        match self.aim {
            Some(TargetRef::Object(aimed)) => Some(aimed),
            _ => None,
        }
    }
}

fn act(state: &mut GameState, action: GameAction) {
    let actor = state
        .waiting_for
        .acting_player()
        .unwrap_or_else(|| panic!("nobody acts at {:?}", state.waiting_for));
    let shown = format!("{action:?}");
    if let Err(error) = apply(state, actor, action) {
        panic!("{shown} rejected: {error:?}");
    }
}

/// Answers prompts until a player has priority, an offer is made or the game ends.
fn answer_prompts(state: &mut GameState, answers: &Answers) {
    for _ in 0..BEAT_CAP {
        let action = match &state.waiting_for {
            WaitingFor::Priority { .. }
            | WaitingFor::LoopShortcut { .. }
            | WaitingFor::GameOver { .. } => return,
            WaitingFor::ChooseManaColor { .. } => GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(answers.color),
                count: 1,
            },
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                GameAction::ChooseTarget {
                    target: answers.aim.clone(),
                }
            }
            WaitingFor::PayCost { .. } => match answers.cost.or(answers.aimed()) {
                Some(paid) => GameAction::SelectCards { cards: vec![paid] },
                None => panic!("no object to pay {:?} with", state.waiting_for),
            },
            WaitingFor::DamageSourceChoice { .. } => match answers.aimed() {
                Some(source) => GameAction::ChooseDamageSource { source },
                None => panic!("no source to choose at {:?}", state.waiting_for),
            },
            // The pool holds the payment.
            WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::OptionalEffectChoice { .. } => GameAction::DecideOptionalEffect {
                accept: answers.accept,
            },
            other => panic!("the drive has no answer to {other:?}"),
        };
        act(state, action);
    }
    panic!("the prompts did not end");
}

/// [`answer_prompts`], with every player passing priority until the stack is empty.
pub(crate) fn settle(state: &mut GameState, answers: &Answers) {
    for _ in 0..BEAT_CAP {
        answer_prompts(state, answers);
        if !matches!(state.waiting_for, WaitingFor::Priority { .. }) || state.stack.is_empty() {
            return;
        }
        act(state, GameAction::PassPriority);
    }
    panic!("the stack did not empty");
}

pub(crate) fn activate(state: &mut GameState, source_id: ObjectId, ability_index: usize) {
    act(
        state,
        GameAction::ActivateAbility {
            source_id,
            ability_index,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        },
    );
}

/// Activates `source`'s first mana ability (CR 605.1a).
fn tap_for_mana(state: &mut GameState, source: ObjectId) {
    let index = state.objects[&source]
        .abilities
        .iter()
        .position(is_mana_ability)
        .expect("a mana ability");
    activate(state, source, index);
}

/// Activates `source`'s first activated ability that is not a mana ability.
fn activate_ability(state: &mut GameState, source: ObjectId) {
    let index = state.objects[&source]
        .abilities
        .iter()
        .position(|ability| ability.kind == AbilityKind::Activated && !is_mana_ability(ability))
        .expect("an activated ability");
    activate(state, source, index);
}

/// P0's untapped tokens named `name`, oldest first.
fn tokens(state: &GameState, name: &str) -> Vec<ObjectId> {
    let mut ids: Vec<ObjectId> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let object = &state.objects[id];
            object.is_token && object.name == name && object.controller == P0 && !object.tapped
        })
        .collect();
    ids.sort_unstable();
    ids
}

/// Makes `count` Treasures under `owner` with the debug action a live game makes them with.
pub(crate) fn make_treasures(state: &mut GameState, owner: PlayerId, count: u32) {
    let preset_id = engine::game::token_presets::known_token_presets()
        .iter()
        .find(|preset| preset.body.display_name == "Treasure")
        .expect("the Treasure preset")
        .id
        .clone();
    let debug = std::mem::replace(&mut state.debug_mode, true);
    act(
        state,
        GameAction::Debug(DebugAction::CreateToken {
            request: DebugTokenRequest::Preset {
                preset_id,
                owner,
                power_override: None,
                toughness_override: None,
                enter_with_counters: vec![],
            },
            count,
            run_etb: false,
        }),
    );
    state.debug_mode = debug;
}

fn in_mode(board: &GameState, mode: LoopDetectionMode) -> GameState {
    let mut state = board.clone();
    state.loop_detection = mode;
    state
}

fn is_offer(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::LoopShortcut { .. })
}

/// The standing offer, which must be the recorded period's.
fn offer(state: &GameState) -> (&LoopCertificate, &ShortcutDecisionSchema) {
    let WaitingFor::LoopShortcut {
        certificate,
        schema,
        ..
    } = &state.waiting_for
    else {
        panic!("no offer at {:?}", state.waiting_for);
    };
    (certificate, schema)
}

/// The shortcut spec P0's view of the standing offer publishes, with its candidates.
pub(crate) fn p0_offer(state: &GameState) -> (InteractionResponseSpec, Vec<InteractionChoice>) {
    let mut state = state.clone();
    engine::game::interaction::bind_interaction_authority(
        &mut state,
        engine::types::interaction::InteractionSessionId("p0".into()),
    )
    .expect("binds authority");
    let filtered = engine::game::visibility::filter_state_for_viewer(&state, P0);
    engine::game::interaction::derive_viewer_interaction(&state, &filtered, P0)
        .opportunities
        .into_iter()
        .find_map(|opportunity| match opportunity.response {
            InteractionOpportunityResponse::Schema {
                spec: spec @ InteractionResponseSpec::Shortcut { .. },
                candidates,
            } => Some((spec, candidates)),
            InteractionOpportunityResponse::Schema { .. }
            | InteractionOpportunityResponse::ExactChoices { .. } => None,
        })
        .expect("P0 is offered a shortcut")
}

/// The shortcut P0's view of the standing offer publishes: its count, preview and outcome.
pub(crate) fn p0_shortcut(
    state: &GameState,
) -> (
    InteractionShortcutCountSpec,
    Vec<InteractionShortcutPreview>,
    Option<InteractionShortcutOutcome>,
) {
    let InteractionResponseSpec::Shortcut {
        count,
        preview,
        outcome,
        ..
    } = p0_offer(state).0
    else {
        unreachable!("a shortcut spec")
    };
    (count, preview, outcome)
}

/// The period statement P0's view of the standing offer publishes.
pub(crate) fn p0_period(state: &GameState) -> Option<InteractionShortcutPeriod> {
    let InteractionResponseSpec::Shortcut { period, .. } = p0_offer(state).0 else {
        unreachable!("a shortcut spec")
    };
    period
}

/// Each surface's card name, in order.
pub(crate) fn names(surfaces: &[InteractionPresentationSurface]) -> Vec<&str> {
    surfaces
        .iter()
        .map(|surface| {
            let InteractionPresentationSurface::Object {
                name: Some(name), ..
            } = surface
            else {
                panic!("not a named object: {surface:?}")
            };
            name.as_str()
        })
        .collect()
}

/// Declares the standing offer at `count`, and every seat asked accepts it.
fn take(state: &mut GameState, count: u32) {
    act(
        state,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(count),
            template: None,
        },
    );
    while matches!(state.waiting_for, WaitingFor::RespondToShortcut { .. }) {
        act(
            state,
            GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            },
        );
    }
}

/// Declares the standing offer at `count` and every seat asked accepts it; the last accept's
/// result, which carries the whole take.
pub(crate) fn take_recorded(state: &mut GameState, count: u32) -> ActionResult {
    act(
        state,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(count),
            template: None,
        },
    );
    let mut last = None;
    while let WaitingFor::RespondToShortcut { player, .. } = state.waiting_for.clone() {
        let accepted = apply(
            state,
            player,
            GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            },
        );
        last = Some(accepted.unwrap_or_else(|error| panic!("accept rejected: {error:?}")));
    }
    last.expect("a seat accepts")
}

/// The take's repetition markers in order, as `(proposer, repetition)`.
pub(crate) fn markers(events: &[GameEvent]) -> Vec<(PlayerId, u32)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::ShortcutRepetition {
                controller,
                repetition,
                ..
            } => Some((*controller, *repetition)),
            _ => None,
        })
        .collect()
}

/// The events after each marker, up to the next one.
pub(crate) fn repetitions(events: &[GameEvent]) -> Vec<&[GameEvent]> {
    let starts: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(_, event)| matches!(event, GameEvent::ShortcutRepetition { .. }))
        .map(|(index, _)| index + 1)
        .collect();
    starts
        .iter()
        .enumerate()
        .map(|(at, start)| {
            let end = starts.get(at + 1).map_or(events.len(), |next| next - 1);
            &events[*start..end]
        })
        .collect()
}

/// The entries the game log's default view lists (`Essential` and `Context`), each as its
/// importance and segments, a player named by seat only.
fn timeline(result: &ActionResult) -> Vec<(LogImportance, Vec<LogSegment>)> {
    result
        .log_entries
        .iter()
        .filter(|entry| {
            matches!(
                entry.presentation.importance,
                LogImportance::Essential | LogImportance::Context
            )
        })
        .map(|entry| {
            let segments = entry
                .segments
                .iter()
                .map(|segment| match segment {
                    LogSegment::PlayerName { player_id, .. } => seat(*player_id),
                    other => other.clone(),
                })
                .collect();
            (entry.presentation.importance, segments)
        })
        .collect()
}

fn seat(player_id: PlayerId) -> LogSegment {
    LogSegment::PlayerName {
        name: String::new(),
        player_id,
    }
}

fn said(text: &str) -> LogSegment {
    LogSegment::Text(text.to_string())
}

fn card(name: &str, object_id: ObjectId) -> LogSegment {
    LogSegment::CardName {
        name: name.to_string(),
        object_id,
    }
}

/// The timeline entry a marker reads as.
fn marker_line(proposer: PlayerId, repetition: i32) -> (LogImportance, Vec<LogSegment>) {
    (
        LogImportance::Context,
        vec![
            seat(proposer),
            said(" repeats the loop — repetition "),
            LogSegment::Number(repetition),
        ],
    )
}

/// Whether P0 has priority.
fn has_priority(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
}

/// One pass of priority, then the prompts.
fn pass(state: &mut GameState, answers: &Answers) {
    act(state, GameAction::PassPriority);
    answer_prompts(state, answers);
}

/// Passes priority until `reached`, with no offer made on the way.
fn pass_until(state: &mut GameState, answers: &Answers, reached: impl Fn(&GameState) -> bool) {
    for _ in 0..BEAT_CAP {
        if reached(state) {
            return;
        }
        assert!(!is_offer(state), "an offer at {:?}", state.waiting_for);
        pass(state, answers);
    }
    panic!("the drive did not arrive");
}

/// Passes priority until P0 has it at the empty stack of the next step, which starts with no
/// last-known record.
fn pass_to_the_next_step(state: &mut GameState, answers: &Answers) {
    let began = state.phase;
    pass_until(state, answers, |state| {
        state.phase != began && has_priority(state) && state.stack.is_empty()
    });
    assert!(state.lki_cache.is_empty());
}

/// The top-level fields in which `taken`, read with detection off, and `reference` differ once
/// each is serialized whole.
///
/// CR 733.1b: a take retires its repetitions' action-scoped journal entries, which the hand game
/// keeps, so both journals are read with every action-scoped entry retired. Everything else in
/// them (node slots and metadata, mana provenance, the turn-retained commands and both
/// allocators) is still compared exactly.
///
/// The four `∞` display fields are left out of both: a take writes them, a hand game never does,
/// and no rules code reads them.
pub(crate) fn differing_fields(taken: &GameState, reference: &GameState) -> BTreeSet<String> {
    const DISPLAY_FIELDS: [&str; 4] = [
        "unbounded_resources",
        "unbounded_rising",
        "unbounded_loop_pile",
        "unbounded_counter_targets",
    ];
    let fields = |state: &GameState| {
        let mut state = state.clone();
        state.resolved_rules_journal.retire_action_scoped_since(0);
        match crate::support::state_modulo_journal_ordinals(&state) {
            serde_json::Value::Object(mut fields) => {
                for display in DISPLAY_FIELDS {
                    fields.remove(display);
                }
                fields
            }
            other => panic!("a state serialized to {other:?}"),
        }
    };
    let (taken, reference) = (
        fields(&in_mode(taken, LoopDetectionMode::Off)),
        fields(reference),
    );
    taken
        .keys()
        .chain(reference.keys())
        .filter(|key| taken.get(*key) != reference.get(*key))
        .cloned()
        .collect()
}

/// CR 733.2a: a take of each of `counts` from the offer leaves, on the whole serialized state,
/// what that many hand-driven `period`s leave from the frame the offer is declined at; returns
/// each count with its taken state and its reference.
fn taken_and_hand_driven(
    offered: &GameState,
    counts: &[u32],
    period: impl Fn(&mut GameState),
    context: &str,
) -> Vec<(u32, GameState, GameState)> {
    let mut declined = offered.clone();
    act(&mut declined, GameAction::DeclineShortcut);
    counts
        .iter()
        .map(|count| {
            let mut taken = offered.clone();
            take(&mut taken, *count);
            let mut reference = in_mode(&declined, LoopDetectionMode::Off);
            for _ in 0..*count {
                period(&mut reference);
            }
            let differing = differing_fields(&taken, &reference);
            assert!(
                differing.is_empty(),
                "{context}, {count} cycles: {differing:?}"
            );
            (*count, taken, reference)
        })
        .collect()
}

/// One play of a period, with its prompts answered and its stack resolved.
type Step<'a> = &'a dyn Fn(&mut GameState);

/// Plays `steps` in order: no offer stands before the last, and the one after it stands at the
/// empty stack.
fn offered_after_one_period(state: &mut GameState, steps: &[Step], context: &str) {
    let (last, earlier) = steps.split_last().expect("a step");
    for step in earlier {
        step(state);
        assert!(!is_offer(state), "{context}");
    }
    last(state);
    assert!(is_offer(state), "{context}: {:?}", state.waiting_for);
    assert!(state.stack.is_empty(), "{context}");
}

/// The certifier's verdict on three frames, `casts` being the spells their periods cast.
fn certified(frames: &[GameState], casts: &[ObjectId]) -> ObjectGrowthVerdict {
    let [first, second, third] = frames else {
        panic!("three frames, not {}", frames.len());
    };
    certify_object_growth_frames_for_tests([first, second, third], casts, P0)
}

/// A floating replacement or prevention effect as a row reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Floating {
    used_up: bool,
    /// It holds an ability to execute.
    executes: bool,
    /// It holds a filter on the source of damage.
    filters_source: bool,
}

/// Noble Vestige's shield, not yet used up.
const SHIELD: Floating = Floating {
    used_up: false,
    executes: false,
    filters_source: false,
};

/// Circle of Protection: Red's effect on its chosen source, not yet used up.
const CHOSEN_SOURCE: Floating = Floating {
    filters_source: true,
    ..SHIELD
};

/// Mystic Reflection's effect on its chosen creature, not yet used up.
const COPY: Floating = Floating {
    executes: true,
    ..SHIELD
};

/// The floating effects `state` holds, oldest first.
fn floating(state: &GameState) -> Vec<Floating> {
    state
        .pending_damage_replacements
        .iter()
        .map(|effect| Floating {
            used_up: effect.is_consumed,
            executes: effect.execute.is_some(),
            filters_source: effect.damage_source_filter.is_some(),
        })
        .collect()
}

/// What a loop moves: every seat's life and standing, P0's pool by mana type and token count,
/// and the damage and +1/+1 counters on one permanent.
#[derive(Debug, PartialEq)]
struct Reading {
    life: Vec<i32>,
    eliminated: Vec<bool>,
    mana: Vec<usize>,
    tokens: usize,
    damage: u32,
    counters: u32,
}

fn reading(state: &GameState, tracked: ObjectId) -> Reading {
    let object = &state.objects[&tracked];
    Reading {
        life: state.players.iter().map(|player| player.life).collect(),
        eliminated: state.players.iter().map(|p| p.is_eliminated).collect(),
        mana: POOL
            .iter()
            .map(|color| state.players[0].mana_pool.count_color(*color))
            .collect(),
        tokens: state
            .battlefield
            .iter()
            .filter(|id| state.objects[*id].is_token && state.objects[*id].controller == P0)
            .count(),
        damage: object.damage_marked(Reader::Outside),
        counters: object
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
    }
}

fn mana_of(color: ManaType, amount: usize) -> Vec<usize> {
    POOL.iter()
        .map(|pooled| if *pooled == color { amount } else { 0 })
        .collect()
}

/// The opponents of P0 still in the game.
fn living_opponents(state: &GameState) -> Vec<PlayerId> {
    state
        .players
        .iter()
        .filter(|player| player.id != P0 && !player.is_eliminated)
        .map(|player| player.id)
        .collect()
}

/// CR 704.5a: the cycles until the last living opponent is at 0 or less life, each losing
/// `per_cycle` life a cycle.
fn cycles_to_the_last_loss(state: &GameState, per_cycle: i32) -> u32 {
    living_opponents(state)
        .into_iter()
        .map(|seat| (state.players[seat.0 as usize].life + per_cycle - 1) / per_cycle)
        .max()
        .expect("a living opponent") as u32
}

/// Four players at 40 life in P0's precombat main, with Smaug the Impenetrable ("Whenever Smaug
/// is dealt noncombat damage, create that many Treasure tokens.") and Mayhem Devil ("Whenever a
/// player sacrifices a permanent, this creature deals 1 damage to any target.") under P0.
fn smaug_scenario(db: &CardDatabase) -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new_n_player(4, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in 0..4 {
        scenario.with_life(PlayerId(seat), 40);
    }
    let smaug = scenario.add_real_card(P0, "Smaug the Impenetrable", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Mayhem Devil", Zone::Battlefield, db);
    (scenario, smaug)
}

/// The built scenario with `treasures` Treasures under P0.
fn built(scenario: GameScenario, treasures: u32) -> GameState {
    let mut state = scenario.build().state().clone();
    make_treasures(&mut state, P0, treasures);
    state
}

/// One cycle of a Treasure engine: P0's oldest Treasure sacrificed for mana, then the stack.
fn treasure_cycle(state: &mut GameState, answers: &Answers) {
    let treasure = tokens(state, "Treasure")[0];
    tap_for_mana(state, treasure);
    settle(state, answers);
}

/// CR 111.7 + CR 702.12b: the sacrificed Treasure ceases to exist, the Devil's damage on
/// indestructible Smaug makes another, and each cycle nets one mana.
#[test]
fn a_treasure_remade_by_damage_on_smaug_is_offered_and_taken() {
    let db = shared_card_db().expect("the card fixture");
    let (scenario, smaug) = smaug_scenario(db);
    let board = built(scenario, 1);
    let answers = Answers {
        color: ManaType::Red,
        aim: Some(TargetRef::Object(smaug)),
        cost: None,
        accept: true,
    };
    let mut reference = in_mode(&board, LoopDetectionMode::Off);
    for _ in 0..=TAKEN {
        treasure_cycle(&mut reference, &answers);
    }
    assert_eq!(
        reading(&reference, smaug),
        Reading {
            life: vec![40; 4],
            eliminated: vec![false; 4],
            mana: mana_of(ManaType::Red, 6),
            tokens: 1,
            damage: 6,
            counters: 0,
        }
    );
    let mode = LoopDetectionMode::Interactive;
    let mut live = in_mode(&board, mode);
    treasure_cycle(&mut live, &answers);
    let (certificate, schema) = offer(&live);
    assert_eq!(
        certificate.unbounded,
        [ResourceAxis::Mana(P0, ManaType::Red)],
        "{mode:?}"
    );
    // CR 111.10a + CR 733.2a: one repetition adds one red mana and nothing else, every time.
    let signature = certificate
        .per_cycle
        .as_ref()
        .expect("the unbounded road publishes its signature");
    assert_eq!(signature.scope, SignatureScope::Unbounded);
    assert_eq!(
        signature.period.delta,
        ResourceVector {
            mana: std::collections::BTreeMap::from([((P0, ManaType::Red), 1)]),
            ..Default::default()
        }
    );
    assert!(signature.period.growth.is_zero(), "{signature:?}");
    assert_eq!(
        (schema.iteration_count.clone(), schema.deliverable_capacity),
        (IterationCount::Fixed(1_000), 1_000)
    );
    let (count, preview, outcome) = p0_shortcut(&live);
    assert_eq!(
        count,
        InteractionShortcutCountSpec::Fixed {
            min: 1,
            max: 1_000,
            suggested: 1_000
        }
    );
    assert_eq!(
        outcome,
        Some(InteractionShortcutOutcome {
            count: None,
            kind: InteractionShortcutOutcomeKind::Advantage,
        })
    );
    assert_eq!(preview.first().map(|element| element.count), Some(1));
    assert_eq!(preview.last().map(|element| element.count), Some(1_000));
    for element in &preview {
        assert_eq!(
            element.entries,
            [InteractionShortcutPreviewEntry {
                family: InteractionShortcutPreviewFamily::Mana,
                player: Some(P0.0),
                amount: element.count as i32,
            }],
            "count {}",
            element.count
        );
    }
    // CR 603.3: the Treasure the next repetition sacrifices is made by a resolving trigger.
    let WaitingFor::LoopShortcut { period, .. } = &live.waiting_for else {
        unreachable!("offer")
    };
    assert_eq!(
        period.performance(),
        Some(PeriodPerformance::UsesTheStack),
        "{mode:?}"
    );
    take(&mut live, TAKEN);
    assert!(
        live.unbounded_resources
            .get(&P0)
            .is_some_and(|axes| axes.contains(&ResourceAxis::Mana(P0, ManaType::Red))),
        "an unbounded take marks its axis: {:?}",
        live.unbounded_resources
    );
    assert_eq!(
        reading(&live, smaug),
        reading(&reference, smaug),
        "{mode:?}"
    );
}

/// CR 733.2a: the Smaug offer states one repetition. The Treasure ("{T}, Sacrifice this token: Add
/// one mana of any color.") adds the recorded red (CR 111.10a); its sacrifice triggers Mayhem Devil,
/// which deals Smaug 1 damage that stays marked on the indestructible dragon (CR 702.12b +
/// CR 120.3e); Smaug makes a Treasure, so the one spent is remade (CR 111.7 + CR 111.1).
/// Bonesplitter ("Equipped creature gets +2/+0.\nEquip {1}") is never activated and is no part of it.
#[test]
fn the_smaug_offer_states_what_one_repetition_does() {
    use engine::analysis::resource::{ObjectChange, PeriodObjectChange, PeriodObjects};
    use engine::types::interaction::InteractionShortcutPointKind;

    let db = shared_card_db().expect("the card fixture");
    let (mut scenario, smaug) = smaug_scenario(db);
    let bonesplitter = scenario.add_real_card(P0, "Bonesplitter", Zone::Battlefield, db);
    let answers = Answers {
        color: ManaType::Red,
        aim: Some(TargetRef::Object(smaug)),
        cost: None,
        accept: true,
    };
    let mut live = in_mode(&built(scenario, 1), LoopDetectionMode::Interactive);
    let devil = live
        .battlefield
        .iter()
        .copied()
        .find(|id| live.objects[id].name == "Mayhem Devil")
        .expect("Mayhem Devil");
    treasure_cycle(&mut live, &answers);
    let [treasure] = tokens(&live, "Treasure")[..] else {
        panic!("one Treasure at the offer")
    };
    let (certificate, schema) = offer(&live);
    assert_eq!(
        (schema.iteration_count.clone(), schema.deliverable_capacity),
        (IterationCount::Fixed(1_000), 1_000)
    );
    assert_eq!(
        certificate.period_objects,
        PeriodObjects {
            sources: vec![smaug, devil, treasure],
            changes: vec![
                PeriodObjectChange {
                    object: smaug,
                    change: ObjectChange::DamageMarked { amount: 1 },
                },
                PeriodObjectChange {
                    object: treasure,
                    change: ObjectChange::Remade,
                },
            ],
            delta: None,
        }
    );
    assert!(!certificate.period_objects.sources.contains(&bonesplitter));

    let (spec, candidates) = p0_offer(&live);
    let InteractionResponseSpec::Shortcut {
        count,
        outcome,
        period,
        points,
        ..
    } = spec
    else {
        unreachable!("a shortcut spec")
    };
    assert_eq!(
        (count, outcome),
        (
            InteractionShortcutCountSpec::Fixed {
                min: 1,
                max: 1_000,
                suggested: 1_000
            },
            Some(InteractionShortcutOutcome {
                count: None,
                kind: InteractionShortcutOutcomeKind::Advantage,
            })
        )
    );
    let period = period.expect("the offer states its period");
    assert_eq!(
        period.entries,
        Some(vec![InteractionShortcutPreviewEntry {
            family: InteractionShortcutPreviewFamily::Mana,
            player: Some(P0.0),
            amount: 1,
        }])
    );
    assert_eq!(
        names(&period.sources),
        ["Smaug the Impenetrable", "Mayhem Devil", "Treasure"]
    );
    let surface = |surface: &InteractionPresentationSurface| {
        let InteractionPresentationSurface::Object {
            role, reference, ..
        } = surface
        else {
            panic!("not an object: {surface:?}")
        };
        (*role, reference.clone())
    };
    assert_eq!(
        period.sources.iter().map(surface).collect::<Vec<_>>(),
        [smaug, devil, treasure].map(|id| (InteractionRoleCode::Source, id.0.to_string()))
    );
    assert_eq!(
        period
            .changes
            .iter()
            .map(|changed| (surface(&changed.object), changed.change.clone()))
            .collect::<Vec<_>>(),
        [
            (
                (InteractionRoleCode::Changed, smaug.0.to_string()),
                InteractionShortcutObjectChangeKind::DamageMarked { amount: 1 }
            ),
            (
                (InteractionRoleCode::Changed, treasure.0.to_string()),
                InteractionShortcutObjectChangeKind::Remade
            ),
        ]
    );
    // CR 111.10a + CR 733.2a: the color the shortcut repeats is the recorded choice, read only.
    let color = points
        .iter()
        .find(|point| point.kind == InteractionShortcutPointKind::ManaColor)
        .expect("a mana-color point");
    assert!(color.read_only);
    let symbols: Vec<_> = (color.candidate_ids.iter())
        .flat_map(|id| {
            let choice = candidates.iter().find(|choice| &choice.id == id);
            choice
                .into_iter()
                .flat_map(|choice| choice.surfaces.clone())
        })
        .filter_map(|surface| match surface {
            InteractionPresentationSurface::Mana { symbols, .. } => Some(symbols),
            InteractionPresentationSurface::Summary { .. }
            | InteractionPresentationSurface::Action { .. }
            | InteractionPresentationSurface::Player { .. }
            | InteractionPresentationSurface::Object { .. }
            | InteractionPresentationSurface::Zone { .. }
            | InteractionPresentationSurface::Value { .. }
            | InteractionPresentationSurface::Selection { .. }
            | InteractionPresentationSurface::Amount { .. }
            | InteractionPresentationSurface::Counter { .. }
            | InteractionPresentationSurface::ShortcutResponse { .. } => None,
        })
        .collect();
    assert_eq!(symbols, [vec!["R".to_string()]]);
}

/// CR 702.12b + CR 704.5g + CR 733.2a: the damage Mayhem Devil ("Whenever a player sacrifices a
/// permanent, this creature deals 1 damage to any target.") marks on Smaug the Impenetrable
/// ("Flying, indestructible, haste\nWhenever Smaug is dealt noncombat damage, create that many
/// Treasure tokens.") is no breakpoint of the certified repetition.
#[test]
fn damage_marked_on_indestructible_smaug_is_no_breakpoint() {
    let db = shared_card_db().expect("the card fixture");
    let (scenario, smaug) = smaug_scenario(db);
    let mut board = in_mode(&built(scenario, 1), LoopDetectionMode::Off);
    let answers = Answers {
        color: ManaType::Red,
        aim: Some(TargetRef::Object(smaug)),
        cost: None,
        accept: true,
    };
    let frames: Vec<GameState> = (0..3)
        .map(|_| {
            treasure_cycle(&mut board, &answers);
            board.clone()
        })
        .collect();
    let [s0, s1, s2] = &frames[..] else {
        unreachable!("three frames")
    };
    assert_eq!(
        frames
            .iter()
            .map(|frame| frame.objects[&smaug].damage_marked(Reader::Outside))
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );
    let delta = certify([s0, s1, s2], GameState::clone, P0).expect("reach: certified");
    assert_eq!(first_breakpoint(&delta, s2, 998), None);
    assert_eq!(foreign_breakpoint_for_tests([s0, s1, s2], P0, 998), None);
}

/// CR 733.1b + CR 733.2c: a take of the Smaug loop keeps its first and last repetition, each opened
/// by a marker the game log's default view lists. One repetition: P0 sacrifices a Treasure for
/// mana (CR 111.10a); Mayhem Devil ("Whenever a player sacrifices a permanent, this creature deals
/// 1 damage to any target.") targets Smaug (CR 115.4 + CR 115.1d) and deals it 1 damage (CR
/// 120.3e); Smaug ("Whenever Smaug is dealt noncombat damage, create that many Treasure tokens.")
/// makes one Treasure.
#[test]
fn a_take_of_the_smaug_loop_keeps_its_first_and_last_repetition() {
    let db = shared_card_db().expect("the card fixture");
    let (scenario, smaug) = smaug_scenario(db);
    let board = built(scenario, 1);
    let devil = board
        .battlefield
        .iter()
        .copied()
        .find(|id| board.objects[id].name == "Mayhem Devil")
        .expect("Mayhem Devil");
    let answers = Answers {
        color: ManaType::Red,
        aim: Some(TargetRef::Object(smaug)),
        cost: None,
        accept: true,
    };
    for (count, kept) in [(1, vec![1]), (2, vec![1, 2]), (TAKEN, vec![1, TAKEN])] {
        let mut live = in_mode(&board, LoopDetectionMode::Interactive);
        treasure_cycle(&mut live, &answers);
        offer(&live);
        let before = reading(&live, smaug);
        assert_eq!(
            (before.damage, before.tokens),
            (1, 1),
            "reach: one cycle to the offer"
        );

        let result = take_recorded(&mut live, count);

        assert_eq!(
            markers(&result.events),
            kept.iter()
                .map(|repetition| (P0, *repetition))
                .collect::<Vec<_>>(),
            "Fixed({count})"
        );
        let mut expected = Vec::new();
        for (repetition, events) in kept.iter().zip(repetitions(&result.events)) {
            let sacrificed: Vec<ObjectId> = events
                .iter()
                .filter_map(|event| match event {
                    GameEvent::PermanentSacrificed {
                        object_id,
                        player_id: P0,
                        ..
                    } => Some(*object_id),
                    _ => None,
                })
                .collect();
            let created: Vec<ObjectId> = events
                .iter()
                .filter_map(|event| match event {
                    GameEvent::TokenCreated {
                        object_id, name, ..
                    } if name == "Treasure" => Some(*object_id),
                    _ => None,
                })
                .collect();
            let hits = events
                .iter()
                .filter(|event| {
                    matches!(
                        event,
                        GameEvent::DamageDealt {
                            source_id,
                            target: TargetRef::Object(target),
                            amount: 1,
                            ..
                        } if *source_id == devil && *target == smaug
                    )
                })
                .count();
            assert_eq!(
                (sacrificed.len(), hits, created.len()),
                (1, 1, 1),
                "Fixed({count}), repetition {repetition}"
            );
            expected.extend([
                marker_line(P0, *repetition as i32),
                (
                    LogImportance::Essential,
                    vec![
                        seat(P0),
                        said(" sacrifices "),
                        card("Treasure", sacrificed[0]),
                    ],
                ),
                (
                    LogImportance::Context,
                    vec![
                        card("Smaug the Impenetrable", smaug),
                        said(" is targeted by "),
                        card("Mayhem Devil", devil),
                    ],
                ),
                (
                    LogImportance::Essential,
                    vec![
                        card("Mayhem Devil", devil),
                        said(" deals "),
                        LogSegment::Number(1),
                        said(" damage to "),
                        card("Smaug the Impenetrable", smaug),
                    ],
                ),
                (
                    LogImportance::Essential,
                    vec![card("Treasure", created[0]), said(" token is created")],
                ),
            ]);
        }
        assert_eq!(timeline(&result), expected, "Fixed({count})");
        assert!(
            result
                .log_entries
                .iter()
                .filter(|entry| entry
                    .segments
                    .contains(&said(" repeats the loop — repetition ")))
                .all(|entry| entry.category == LogCategory::Game),
            "Fixed({count})"
        );
        assert_eq!(
            reading(&live, smaug),
            Reading {
                mana: mana_of(ManaType::Red, 1 + count as usize),
                damage: 1 + count,
                ..before
            },
            "Fixed({count})"
        );
        assert_eq!(live.waiting_for, WaitingFor::Priority { player: P0 });
    }
}

/// A land tapped through its mana ability earlier in the step is a consumed play, and the
/// Treasure made again is still offered at its first recurrence, as a play restored.
#[test]
fn a_land_tapped_earlier_in_the_step_does_not_delay_the_offer() {
    let db = shared_card_db().expect("the card fixture");
    let (mut scenario, smaug) = smaug_scenario(db);
    let land = scenario.add_basic_land(P0, ManaColor::Red);
    let board = built(scenario, 1);
    let answers = Answers {
        color: ManaType::Red,
        aim: Some(TargetRef::Object(smaug)),
        cost: None,
        accept: true,
    };
    let mode = LoopDetectionMode::Interactive;
    let mut live = in_mode(&board, mode);
    tap_for_mana(&mut live, land);
    settle(&mut live, &answers);
    assert!(live.objects[&land].tapped, "{mode:?}");
    treasure_cycle(&mut live, &answers);
    offer(&live);
    let offered = play_trace_view(&live)
        .and_then(|view| view.offered)
        .expect("the offered span");
    assert_eq!(offered.cause, NamingCause::Restored, "{mode:?}");
}

/// CR 111.7: a Treasure spent and never made again ceases to exist, and Phyrexian Altar
/// ("Sacrifice a creature: Add one mana of any color.") sacrificing Kitchen Finks ("When this
/// creature enters, you gain 2 life." Persist) beside Vizier of Remedies ("If one or more -1/-1
/// counters would be put on a creature you control, that many -1/-1 counters minus one are put
/// on it instead.") is offered after its first activation all the same.
#[test]
fn a_treasure_spent_earlier_in_the_step_does_not_delay_another_plays_offer() {
    let db = shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    let finks = scenario.add_real_card(P0, "Kitchen Finks", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Vizier of Remedies", Zone::Battlefield, db);
    let board = built(scenario, 1);
    let answers = Answers {
        color: ManaType::Black,
        aim: Some(TargetRef::Object(finks)),
        cost: None,
        accept: true,
    };
    let mode = LoopDetectionMode::Interactive;
    let mut live = in_mode(&board, mode);
    let treasure = tokens(&live, "Treasure")[0];
    treasure_cycle(&mut live, &answers);
    assert!(!live.objects.contains_key(&treasure), "{mode:?}");
    assert_eq!(live.players[0].mana_pool.total(), 1, "{mode:?}");
    let life = live.players[0].life;

    tap_for_mana(&mut live, altar);
    settle(&mut live, &answers);
    assert!(is_offer(&live), "{mode:?}: {:?}", live.waiting_for);
    assert_eq!(live.players[0].life, life + 2, "{mode:?}");
    let returned = &live.objects[&finks];
    assert_eq!(returned.zone, Zone::Battlefield, "{mode:?}");
    assert!(returned.counters(Reader::Outside).is_empty(), "{mode:?}");
}

/// The captured four-player game, one seat already eliminated, with Mirkwood Bats ("Whenever
/// you create or sacrifice a token, each opponent loses 1 life.") beside Smaug and Mayhem Devil,
/// resolved with detection off to the empty stack its loop starts from.
fn bats_capture() -> (GameState, ObjectId) {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/smaug_devil_bats_4p.json.gz");
    let mut state = crate::committed_dump_walk::restore_committed(&path).expect("the capture");
    state.loop_detection = LoopDetectionMode::Off;
    let smaug = state
        .battlefield
        .iter()
        .copied()
        .find(|id| state.objects[id].name == "Smaug the Impenetrable")
        .expect("Smaug");
    assert_eq!(state.objects[&smaug].controller, P0);
    let answers = Answers {
        color: ManaType::Red,
        aim: Some(TargetRef::Object(smaug)),
        cost: None,
        accept: true,
    };
    settle(&mut state, &answers);
    (state, smaug)
}

/// CR 704.5a + CR 733.2a: each cycle of the capture costs every living opponent 2 life, so the
/// offer is bounded by the last of them; `pick` names the Treasure of the stock each cycle
/// sacrifices.
fn bats_capture_offered_and_taken(pick: fn(&[ObjectId]) -> Option<&ObjectId>) {
    let (board, smaug) = bats_capture();
    let answers = Answers {
        color: ManaType::Red,
        aim: Some(TargetRef::Object(smaug)),
        cost: None,
        accept: true,
    };
    let cycle = |state: &mut GameState| {
        let stock = tokens(state, "Treasure");
        tap_for_mana(state, *pick(&stock).expect("a Treasure"));
        settle(state, &answers);
    };
    let mut reference = in_mode(&board, LoopDetectionMode::Off);
    cycle(&mut reference);
    let bound = cycles_to_the_last_loss(&reference, 2);
    assert!(bound > TAKEN);
    let mut references = Vec::new();
    for count in 1..=bound {
        cycle(&mut reference);
        if count == TAKEN || count == bound {
            references.push((count, reference.clone()));
        }
    }
    let mode = LoopDetectionMode::Interactive;
    let mut live = in_mode(&board, mode);
    assert!(tokens(&live, "Treasure").len() > 1, "{mode:?}");
    cycle(&mut live);
    let (certificate, schema) = offer(&live);
    assert_eq!(
        (schema.repetition_bound, schema.deliverable_capacity),
        (
            engine::analysis::decision_template::RepetitionBound::Measured,
            bound
        ),
        "{mode:?}"
    );
    // CR 704.5a + CR 733.2a: the threshold authority's period, n repetitions of it n times over.
    assert_eq!(
        certificate
            .per_cycle
            .as_ref()
            .map(|signature| signature.scope),
        Some(SignatureScope::EveryRepetition)
    );
    let (_, preview, _) = p0_shortcut(&live);
    assert!(!preview.is_empty());
    for element in &preview {
        let n = element.count as i32;
        let life = |seat| InteractionShortcutPreviewEntry {
            family: InteractionShortcutPreviewFamily::Life,
            player: Some(seat),
            amount: -2 * n,
        };
        assert_eq!(
            element.entries,
            [
                InteractionShortcutPreviewEntry {
                    family: InteractionShortcutPreviewFamily::Mana,
                    player: Some(P0.0),
                    amount: n,
                },
                life(2),
                life(3),
            ],
            "count {n}"
        );
    }
    // CR 733.2a: one repetition's statement is the count-1 element, and its Treasure is the one
    // the live cycle made, which the next repetition spends.
    let period = p0_period(&live).expect("the offer states its period");
    assert_eq!(
        period.entries.as_ref(),
        preview
            .iter()
            .find(|element| element.count == 1)
            .map(|element| &element.entries)
    );
    assert_eq!(period.entries.as_deref().map(<[_]>::len), Some(3), "reach");
    assert_eq!(
        names(&period.sources),
        [
            "Mayhem Devil",
            "Mirkwood Bats",
            "Smaug the Impenetrable",
            "Treasure"
        ]
    );
    let made: Vec<ObjectId> = tokens(&live, "Treasure")
        .into_iter()
        .filter(|id| !board.objects.contains_key(id))
        .collect();
    let [made] = made[..] else {
        panic!("the live cycle made one Treasure: {made:?}")
    };
    let reference_of = |surface: &InteractionPresentationSurface| {
        let InteractionPresentationSurface::Object { reference, .. } = surface else {
            panic!("not an object: {surface:?}")
        };
        reference.clone()
    };
    assert_eq!(
        reference_of(&period.sources[3]),
        made.0.to_string(),
        "the Treasure the next repetition spends"
    );
    assert_eq!(
        period
            .changes
            .iter()
            .map(|changed| (reference_of(&changed.object), changed.change.clone()))
            .collect::<Vec<_>>(),
        [
            (
                smaug.0.to_string(),
                InteractionShortcutObjectChangeKind::DamageMarked { amount: 1 }
            ),
            (
                made.0.to_string(),
                InteractionShortcutObjectChangeKind::Remade
            ),
        ]
    );

    for (count, reference) in &references {
        let mut taken = live.clone();
        take(&mut taken, *count);
        assert_eq!(
            reading(&taken, smaug),
            reading(reference, smaug),
            "{mode:?}, {count} cycles"
        );
        assert_eq!(
            taken.waiting_for, reference.waiting_for,
            "{mode:?}, {count} cycles"
        );
        assert_eq!(
            matches!(taken.waiting_for, WaitingFor::GameOver { .. }),
            *count == bound,
            "{mode:?}, {count} cycles"
        );
    }
}

/// The sacrificed Treasure is older than the trace.
#[test]
fn the_bats_capture_sacrificing_its_oldest_treasure_is_offered_a_bounded_shortcut_and_taken() {
    bats_capture_offered_and_taken(<[ObjectId]>::first);
}

/// The sacrificed Treasure is the stock's newest.
#[test]
fn the_bats_capture_sacrificing_its_newest_treasure_is_offered_a_bounded_shortcut_and_taken() {
    bats_capture_offered_and_taken(<[ObjectId]>::last);
}

/// CR 704.5a + CR 800.4a: a take of the Bats capture keeps the seat that loses and leaves in an
/// elided repetition. Each repetition's Treasure sacrifice triggers Mirkwood Bats ("Whenever you
/// create or sacrifice a token, each opponent loses 1 life.") and Mayhem Devil; the Devil's 1
/// damage makes Smaug create a Treasure, which triggers the Bats again (CR 119.3), so each living
/// opponent loses 2 life a repetition. From 23 at the offer P2 is at 1 after repetition 11 and
/// reaches 0 in repetition 12; P3 reaches 0 from 32 in repetition 16, leaving P0 the last player.
#[test]
fn a_take_of_the_bats_capture_keeps_each_seat_that_leaves_in_an_elided_repetition() {
    const P2: PlayerId = PlayerId(2);
    const P3: PlayerId = PlayerId(3);
    const BOUND: u32 = 16;
    let (board, smaug) = bats_capture();
    let answers = Answers {
        color: ManaType::Red,
        aim: Some(TargetRef::Object(smaug)),
        cost: None,
        accept: true,
    };
    let mut offered = in_mode(&board, LoopDetectionMode::Interactive);
    treasure_cycle(&mut offered, &answers);
    let (_, schema) = offer(&offered);
    assert_eq!(
        (schema.repetition_bound, schema.deliverable_capacity),
        (
            engine::analysis::decision_template::RepetitionBound::Measured,
            BOUND
        )
    );
    let life = |state: &GameState, seat: PlayerId| state.players[seat.0 as usize].life;
    assert_eq!((life(&offered, P2), life(&offered, P3)), (23, 32));

    let mut live = offered.clone();
    let result = take_recorded(&mut live, TAKEN);
    assert_eq!(markers(&result.events), [(P0, 1), (P0, TAKEN)]);
    for events in repetitions(&result.events) {
        let count = |hit: &dyn Fn(&GameEvent) -> bool| events.iter().filter(|e| hit(e)).count();
        let losses = |seat: PlayerId| {
            count(
                &|event| matches!(event, GameEvent::LifeChanged { player_id, amount: -1, .. } if *player_id == seat),
            )
        };
        assert_eq!(
            count(&|event| matches!(event, GameEvent::PermanentSacrificed { .. })),
            1
        );
        assert_eq!(
            count(&|event| matches!(
                event,
                GameEvent::DamageDealt { target: TargetRef::Object(target), amount: 1, .. }
                    if *target == smaug
            )),
            1
        );
        assert_eq!(
            count(&|event| matches!(event, GameEvent::TokenCreated { .. })),
            1
        );
        assert_eq!(
            count(&|event| matches!(event, GameEvent::LifeChanged { .. })),
            4
        );
        assert_eq!((losses(P2), losses(P3)), (2, 2));
    }
    assert_eq!((life(&live, P2), life(&live, P3)), (13, 22));
    assert_eq!(live.waiting_for, WaitingFor::Priority { player: P0 });

    let mut live = offered;
    let result = take_recorded(&mut live, BOUND);
    assert_eq!(live.waiting_for, WaitingFor::GameOver { winner: Some(P0) });
    assert_eq!(markers(&result.events), [(P0, 1), (P0, BOUND)]);
    let at = |wanted: &GameEvent| {
        result
            .events
            .iter()
            .position(|event| event == wanted)
            .unwrap_or_else(|| panic!("{wanted:?} in the record"))
    };
    let first = at(&GameEvent::ShortcutRepetition {
        controller: P0,
        repetition: 1,
        stop: None,
    });
    let last = at(&GameEvent::ShortcutRepetition {
        controller: P0,
        repetition: BOUND,
        stop: None,
    });
    let lost = |player_id| GameEvent::PlayerLost {
        player_id,
        reasons: BTreeSet::from([LossReason::LifeTotal]),
    };
    let p2_lost = at(&lost(P2));
    let p2_left = at(&GameEvent::PlayerEliminated { player_id: P2 });
    let p3_lost = at(&lost(P3));
    let p3_left = at(&GameEvent::PlayerEliminated { player_id: P3 });
    let over = at(&GameEvent::GameOver { winner: Some(P0) });
    assert!(first < p2_lost && p2_lost < p2_left && p2_left < last);
    assert!(last < p3_lost && p3_lost < p3_left && p3_left < over);
    assert_eq!((life(&live, P2), life(&live, P3)), (0, 0));
}

/// CR 111.7: with the Devil's damage aimed at an opponent nothing makes a Treasure, so each
/// cycle sacrifices by hand a Treasure the next cycle's replay no longer finds, and every span
/// is refused (phase-rs/phase#9928).
#[test]
fn a_treasure_stock_spent_without_remaking_is_not_offered() {
    let (board, _) = bats_capture();
    let victim = living_opponents(&board)[0];
    let answers = Answers {
        color: ManaType::Red,
        aim: Some(TargetRef::Player(victim)),
        cost: None,
        accept: true,
    };
    let lives = |state: &GameState| -> Vec<i32> {
        living_opponents(state)
            .into_iter()
            .map(|seat| state.players[seat.0 as usize].life)
            .collect()
    };
    let mode = LoopDetectionMode::Interactive;
    let mut live = in_mode(&board, mode);
    for cycle in 0..6 {
        let (stock, before) = (tokens(&live, "Treasure").len(), lives(&live));
        treasure_cycle(&mut live, &answers);
        assert!(!is_offer(&live), "{mode:?}, cycle {cycle}");
        assert_eq!(tokens(&live, "Treasure").len(), stock - 1, "{mode:?}");
        let after = lives(&live);
        assert_eq!(after.len(), before.len(), "{mode:?}");
        assert!(
            after.iter().zip(&before).all(|(now, then)| now < then),
            "{mode:?}: {before:?} -> {after:?}"
        );
    }
}

/// Four players in P0's precombat main, with Basking Broodscale ("{1}{G}: Adapt 1. Whenever one
/// or more +1/+1 counters are put on this creature, you may create a 0/1 colorless Eldrazi Spawn
/// creature token with 'Sacrifice this token: Add {C}.'"), Blade of the Bloodchief ("Whenever a
/// creature dies, put a +1/+1 counter on equipped creature." Equip {1}) and three Forests.
fn broodscale_scenario(db: &CardDatabase) -> (GameScenario, ObjectId, ObjectId, [ObjectId; 3]) {
    let mut scenario = GameScenario::new_n_player(4, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let broodscale = scenario.add_real_card(P0, "Basking Broodscale", Zone::Battlefield, db);
    let blade = scenario.add_real_card(P0, "Blade of the Bloodchief", Zone::Battlefield, db);
    let forests = [(); 3].map(|()| scenario.add_basic_land(P0, ManaColor::Green));
    (scenario, broodscale, blade, forests)
}

/// [`broodscale_scenario`], built.
fn broodscale_board(db: &CardDatabase) -> (GameState, ObjectId, ObjectId, [ObjectId; 3]) {
    let (scenario, broodscale, blade, forests) = broodscale_scenario(db);
    (scenario.build().state().clone(), broodscale, blade, forests)
}

/// The Forests tapped, the Blade equipped and Adapt paid, which leaves the first Spawn at the
/// empty stack.
fn start_spawn_engine(
    state: &mut GameState,
    answers: &Answers,
    forests: [ObjectId; 3],
    blade: ObjectId,
    broodscale: ObjectId,
) {
    for forest in forests {
        tap_for_mana(state, forest);
        settle(state, answers);
    }
    for source in [blade, broodscale] {
        activate_ability(state, source);
        settle(state, answers);
    }
    assert_eq!(state.objects[&blade].attached_to, Some(broodscale.into()));
    assert_eq!(tokens(state, "Eldrazi Spawn").len(), 1);
    assert!(state.stack.is_empty());
}

/// One cycle of the Spawn engine: the Spawn sacrificed for mana, then the stack.
fn spawn_cycle(state: &mut GameState, answers: &Answers) {
    let spawn = tokens(state, "Eldrazi Spawn")[0];
    tap_for_mana(state, spawn);
    settle(state, answers);
}

/// Casts Mystic Reflection ("Choose target nonlegendary creature. The next time one or more
/// creatures or planeswalkers enter this turn, they enter as copies of the chosen creature.")
/// from P0's hand on `chosen`, paid from the pool, and resolves it.
fn cast_reflection(state: &mut GameState, reflection: ObjectId, chosen: ObjectId) {
    cast_on(state, reflection, chosen);
}

/// Casts `spell` from P0's hand on `chosen`, paid from the pool, and resolves it.
fn cast_on(state: &mut GameState, spell: ObjectId, chosen: ObjectId) {
    let card_id = state.objects[&spell].card_id;
    act(
        state,
        GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    );
    let answers = Answers {
        color: ManaType::Blue,
        aim: Some(TargetRef::Object(chosen)),
        cost: None,
        accept: true,
    };
    settle(state, &answers);
    assert!(state.stack.is_empty());
}

/// One hand-driven period of the Spawn engine that ends with Broodscale's "may" trigger on the
/// stack and no Spawn: the Spawn is made, `reflection` if any is cast on it, and it is
/// sacrificed; returns that Spawn.
fn spawn_period_under_the_may(
    state: &mut GameState,
    answers: &Answers,
    broodscale: ObjectId,
    reflection: Option<ObjectId>,
) -> ObjectId {
    let counters = reading(state, broodscale).counters;
    pass_until(state, answers, |state| {
        has_priority(state) && state.stack.is_empty() && !tokens(state, "Eldrazi Spawn").is_empty()
    });
    let spawn = tokens(state, "Eldrazi Spawn")[0];
    if let Some(reflection) = reflection {
        cast_reflection(state, reflection, spawn);
    }
    tap_for_mana(state, spawn);
    answer_prompts(state, answers);
    pass_until(state, answers, |state| {
        has_priority(state)
            && state.stack.len() == 1
            && tokens(state, "Eldrazi Spawn").is_empty()
            && reading(state, broodscale).counters == counters + 1
    });
    spawn
}

/// CR 702.6a + CR 701.46a + CR 603.5 + CR 733.2a: with its Forests tapped, the Blade equipped
/// and Adapt paid under detection, the Spawn sacrificed for {C} dies, the Blade's counter puts
/// Broodscale's "may" trigger on the stack, and the cycle is offered there, before the "may" is
/// asked, with it as its one decision.
#[test]
fn a_spawn_remade_by_broodscale_is_offered_and_taken() {
    let db = shared_card_db().expect("the card fixture");
    let (board, broodscale, blade, forests) = broodscale_board(db);
    let answers = Answers {
        color: ManaType::Green,
        aim: Some(TargetRef::Object(broodscale)),
        cost: None,
        accept: true,
    };
    let decline = Answers {
        accept: false,
        ..answers.clone()
    };
    let set_up = |mode: LoopDetectionMode| {
        let mut state = in_mode(&board, mode);
        start_spawn_engine(&mut state, &answers, forests, blade, broodscale);
        state
    };
    let mode = LoopDetectionMode::Interactive;
    let mut live = set_up(mode);
    spawn_cycle(&mut live, &answers);
    let (certificate, schema) = offer(&live);
    assert_eq!(
        certificate.unbounded,
        [
            ResourceAxis::Mana(P0, ManaType::Colorless),
            ResourceAxis::Counter(CounterClass::Plus1Plus1, ObjectClass::Creature),
        ],
        "{mode:?}"
    );
    assert_eq!(schema.points.len(), 1, "{mode:?}");
    assert_eq!(live.stack.len(), 1, "{mode:?}");
    assert!(tokens(&live, "Eldrazi Spawn").is_empty(), "{mode:?}");
    let offered = play_trace_view(&live)
        .and_then(|view| view.offered)
        .expect("the offered span");
    assert_eq!(offered.cause, NamingCause::TriggerTop, "{mode:?}");

    let hand_period = |state: &mut GameState| {
        spawn_period_under_the_may(state, &answers, broodscale, None);
    };
    let takes = taken_and_hand_driven(&live, &[1, 2, TAKEN], hand_period, &format!("{mode:?}"));
    for (count, taken, reference) in takes {
        assert_eq!(taken.stack.len(), 1, "{mode:?}, {count} cycles");
        assert_eq!(
            reading(&taken, broodscale),
            Reading {
                life: vec![20; 4],
                eliminated: vec![false; 4],
                mana: mana_of(ManaType::Colorless, 1 + count as usize),
                tokens: 0,
                damage: 0,
                counters: 2 + count,
            },
            "{mode:?}, {count} cycles"
        );
        for may in [&answers, &decline] {
            let (mut taken, mut reference) = (taken.clone(), reference.clone());
            taken.loop_detection = LoopDetectionMode::Off;
            settle(&mut taken, may);
            settle(&mut reference, may);
            assert_eq!(
                tokens(&taken, "Eldrazi Spawn").len(),
                usize::from(may.accept),
                "{mode:?}, {count} cycles"
            );
            let differing = differing_fields(&taken, &reference);
            assert!(
                differing.is_empty(),
                "{mode:?}, {count} cycles, the \"may\" answered {}: {differing:?}",
                may.accept
            );
        }
    }

    let mut declined = set_up(mode);
    spawn_cycle(&mut declined, &decline);
    assert!(is_offer(&declined), "{mode:?}");
    act(&mut declined, GameAction::DeclineShortcut);
    settle(&mut declined, &decline);
    assert!(!is_offer(&declined), "{mode:?}");
    assert_eq!(
        reading(&declined, broodscale),
        Reading {
            life: vec![20; 4],
            eliminated: vec![false; 4],
            mana: mana_of(ManaType::Colorless, 1),
            tokens: 0,
            damage: 0,
            counters: 2,
        },
        "{mode:?}"
    );
}

/// CR 111.7 + CR 111.1: two Treasures sacrificed while the first's triggers are on the stack
/// are two plays of one ability, each made again from its own Treasure; Adapt on a Broodscale
/// that has its counter spends the mana, and Mirkwood Bats costs each opponent 4 life a cycle.
#[test]
fn two_treasures_sacrificed_before_the_stack_empties_are_offered_and_taken() {
    let db = shared_card_db().expect("the card fixture");
    let (mut scenario, smaug) = smaug_scenario(db);
    scenario.add_real_card(P0, "Mirkwood Bats", Zone::Battlefield, db);
    let broodscale = scenario.add_real_card(P0, "Basking Broodscale", Zone::Battlefield, db);
    let mut board = in_mode(&built(scenario, 2), LoopDetectionMode::Off);
    let answers = Answers {
        color: ManaType::Green,
        aim: Some(TargetRef::Object(smaug)),
        cost: None,
        accept: true,
    };
    let cycle = |state: &mut GameState| {
        for _ in 0..2 {
            let treasure = tokens(state, "Treasure")[0];
            tap_for_mana(state, treasure);
            answer_prompts(state, &answers);
            assert!(!state.stack.is_empty());
        }
        activate_ability(state, broodscale);
        settle(state, &answers);
    };
    cycle(&mut board);
    assert_eq!(
        board.objects[&broodscale].counters(Reader::Outside)[&CounterType::Plus1Plus1],
        1
    );
    let mode = LoopDetectionMode::Interactive;
    let mut live = in_mode(&board, mode);
    let mut reference = in_mode(&board, LoopDetectionMode::Off);
    cycle(&mut live);
    cycle(&mut reference);
    let (_, schema) = offer(&live);
    assert_eq!(
        (schema.repetition_bound, schema.deliverable_capacity),
        (
            engine::analysis::decision_template::RepetitionBound::Measured,
            cycles_to_the_last_loss(&live, 4)
        ),
        "{mode:?}"
    );
    let before = reading(&reference, smaug);
    take(&mut live, TAKEN);
    for _ in 0..TAKEN {
        cycle(&mut reference);
    }
    let after = reading(&reference, smaug);
    assert_eq!(reading(&live, smaug), after, "{mode:?}");
    assert_eq!(
        (after.mana, after.tokens, after.damage),
        (before.mana, before.tokens, before.damage + 10)
    );
    assert_eq!(
        after.life[1..],
        before.life[1..]
            .iter()
            .map(|life| life - 20)
            .collect::<Vec<_>>()
    );
}

/// CR 601.2g + CR 605.3a: Warren Soultrader ("Pay 1 life, Sacrifice another creature: Create a
/// Treasure token.") sacrificing Gravecrawler ("You may cast this card from your graveyard as
/// long as you control a Zombie.") beside Blood Artist ("Whenever this creature or another
/// creature dies, target player loses 1 life and you gain 1 life.") makes again the Treasure
/// that pays for Gravecrawler, however `payment` has that Treasure spent.
fn a_treasure_remade_after_paying_for_a_cast_is_offered_and_taken(payment: CastPaymentMode) {
    let db = shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let trader = scenario.add_real_card(P0, "Warren Soultrader", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Blood Artist", Zone::Battlefield, db);
    let crawler = scenario.add_real_card(P0, "Gravecrawler", Zone::Graveyard, db);
    let board = built(scenario, 1);
    let answers = Answers {
        color: ManaType::Black,
        aim: Some(TargetRef::Player(PlayerId(1))),
        cost: None,
        accept: true,
    };
    let cycle = |state: &mut GameState| {
        let treasure = tokens(state, "Treasure")[0];
        let card_id = state.objects[&crawler].card_id;
        act(
            state,
            GameAction::CastSpell {
                object_id: crawler,
                card_id,
                targets: vec![],
                payment_mode: payment,
            },
        );
        match payment {
            CastPaymentMode::Auto => {}
            CastPaymentMode::Manual => {
                assert!(matches!(state.waiting_for, WaitingFor::ManaPayment { .. }));
                tap_for_mana(state, treasure);
            }
            CastPaymentMode::AutoExceptSacrificialMana => {
                let WaitingFor::ManaSourceSelection { options, .. } = &state.waiting_for else {
                    panic!("no mana source asked for at {:?}", state.waiting_for);
                };
                let [selection] = &options[..] else {
                    panic!("one Treasure offers {options:?}");
                };
                assert_eq!(selection.source.object_id, treasure);
                let selection = selection.clone();
                act(state, GameAction::ActivateManaSource { selection });
            }
        }
        settle(state, &answers);
        assert!(!state.objects.contains_key(&treasure));
        assert_eq!(state.objects[&crawler].zone, Zone::Battlefield);
        activate_ability(state, trader);
        act(
            state,
            GameAction::SelectCards {
                cards: vec![crawler],
            },
        );
        settle(state, &answers);
    };
    let mut reference = in_mode(&board, LoopDetectionMode::Off);
    for _ in 0..4 {
        cycle(&mut reference);
    }
    assert_eq!(
        reading(&reference, trader),
        Reading {
            life: vec![20, 16],
            eliminated: vec![false; 2],
            mana: mana_of(ManaType::Black, 0),
            tokens: 1,
            damage: 0,
            counters: 0,
        }
    );
    assert_eq!(reference.objects[&crawler].zone, Zone::Graveyard);
    let mode = LoopDetectionMode::Interactive;
    let mut live = in_mode(&board, mode);
    cycle(&mut live);
    let (certificate, schema) = offer(&live);
    assert_eq!(
        certificate.unbounded,
        [ResourceAxis::Life(PlayerId(1)), ResourceAxis::Casts],
        "{mode:?}"
    );
    assert_eq!(
        (schema.repetition_bound, schema.deliverable_capacity),
        (
            engine::analysis::decision_template::RepetitionBound::Measured,
            19
        ),
        "{mode:?}"
    );
    let mut captured = live.clone();
    engine::game::perf_counters::take_repetition_captures();
    engine::game::perf_counters::arm_repetition_capture();
    {
        let _every = engine::game::period_batch::PerformEveryRepetition::enter();
        take(&mut captured, 3);
    }
    let captures = engine::game::perf_counters::take_repetition_captures();
    let residual: Vec<String> =
        engine::analysis::repetition_delta::condition_two_residual_for_tests(
            [&captures[0].start, &captures[1].start, &captures[2].start],
            GameState::clone,
            P0,
        )
        .expect("the repetitions measure and re-apply")
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(
        !residual
            .iter()
            .any(|field| field.starts_with("instruction_boundary_marks")),
        "{mode:?}: {residual:?}"
    );
    take(&mut live, 3);
    assert_eq!(
        reading(&live, trader),
        reading(&reference, trader),
        "{mode:?}"
    );
    assert_eq!(live.objects[&crawler].zone, Zone::Graveyard, "{mode:?}");
    assert_eq!(live.waiting_for, reference.waiting_for, "{mode:?}");
}

/// The engine spends the Treasure, and no play records it.
#[test]
fn a_treasure_the_engine_pays_a_cast_with_is_offered_and_taken() {
    a_treasure_remade_after_paying_for_a_cast_is_offered_and_taken(CastPaymentMode::Auto);
}

/// The Treasure's ability is activated at the payment.
#[test]
fn a_treasure_activated_at_a_casts_payment_is_offered_and_taken() {
    a_treasure_remade_after_paying_for_a_cast_is_offered_and_taken(CastPaymentMode::Manual);
}

/// The Treasure is the mana source selected when the engine asks before sacrificing one.
#[test]
fn a_treasure_selected_as_a_casts_sacrificial_mana_is_offered_and_taken() {
    a_treasure_remade_after_paying_for_a_cast_is_offered_and_taken(
        CastPaymentMode::AutoExceptSacrificialMana,
    );
}

/// Answers for plays that name no target.
fn untargeted() -> Answers {
    Answers {
        color: ManaType::Green,
        aim: None,
        cost: None,
        accept: true,
    }
}

/// Three cards in each player's library, for the draws of the steps a drive passes through.
fn stock_libraries(scenario: &mut GameScenario, db: &CardDatabase) {
    for seat in [P0, PlayerId(1)] {
        for _ in 0..3 {
            scenario.add_real_card(seat, "Mayhem Devil", Zone::Library, db);
        }
    }
}

/// Two players, the opponent at 200 life, with Smaug the Impenetrable, Mayhem Devil, Mirkwood
/// Bats and one Treasure under P0.
fn chained_board(db: &CardDatabase) -> (GameState, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(PlayerId(1), 200);
    let smaug = scenario.add_real_card(P0, "Smaug the Impenetrable", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Mayhem Devil", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Mirkwood Bats", Zone::Battlefield, db);
    (built(scenario, 1), smaug)
}

/// P0's Treasure sacrificed for mana and the prompts answered, the stack left standing.
fn sacrifice_treasure(state: &mut GameState, answers: &Answers) {
    let treasure = tokens(state, "Treasure")[0];
    tap_for_mana(state, treasure);
    answer_prompts(state, answers);
}

/// CR 111.7 + CR 733.2a: the Treasure made again is sacrificed while the first sacrifice's
/// triggers are still on the stack, the ceased Treasures leave only last-known information
/// (CR 608.2h), and the period is offered under Mirkwood Bats' and Smaug's triggers; played one
/// Treasure at a time, the same board keeps its offer at the empty stack.
#[test]
fn the_chained_smaug_play_is_offered_under_its_triggers_and_taken() {
    let db = shared_card_db().expect("the card fixture");
    let (board, smaug) = chained_board(db);
    let answers = Answers {
        color: ManaType::Red,
        aim: Some(TargetRef::Object(smaug)),
        cost: None,
        accept: true,
    };
    let treasured = |state: &GameState| !tokens(state, "Treasure").is_empty();
    let moved = |state: &GameState| {
        (
            state.players[0].mana_pool.count_color(ManaType::Red) as i32,
            state.objects[&smaug].damage_marked(Reader::Outside) as i32,
            state.players[1].life,
        )
    };
    let cause = |state: &GameState| {
        play_trace_view(state)
            .and_then(|view| view.offered)
            .expect("the offered span")
            .cause
    };
    let mode = LoopDetectionMode::Interactive;
    let context = format!("{mode:?}");
    let mut live = in_mode(&board, mode);
    sacrifice_treasure(&mut live, &answers);
    pass_until(&mut live, &answers, |state| {
        has_priority(state) && treasured(state)
    });
    assert!(!live.stack.is_empty(), "{context}");
    sacrifice_treasure(&mut live, &answers);
    pass_until(&mut live, &answers, |state| {
        is_offer(state) || state.stack.is_empty()
    });

    let (certificate, schema) = offer(&live);
    let mut triggers: Vec<&str> = live
        .stack
        .iter()
        .map(|entry| live.objects[&entry.source_id].name.as_str())
        .collect();
    triggers.sort_unstable();
    assert_eq!(
        triggers,
        ["Mirkwood Bats", "Smaug the Impenetrable"],
        "{context}"
    );
    assert!(!treasured(&live), "{context}");
    assert_eq!(
        certificate.unbounded,
        [
            ResourceAxis::Mana(P0, ManaType::Red),
            ResourceAxis::Life(PlayerId(1)),
        ],
        "{context}"
    );
    assert_eq!(
        (schema.repetition_bound, schema.deliverable_capacity),
        (
            engine::analysis::decision_template::RepetitionBound::Measured,
            cycles_to_the_last_loss(&live, 2)
        ),
        "{context}"
    );
    assert_eq!(cause(&live), NamingCause::Repeat, "{context}");

    let depth = live.stack.len();
    let hand_period = |state: &mut GameState| {
        let damage = state.objects[&smaug].damage_marked(Reader::Outside);
        pass_until(state, &answers, |state| {
            has_priority(state) && treasured(state) && state.stack.len() + 1 == depth
        });
        sacrifice_treasure(state, &answers);
        pass_until(state, &answers, |state| {
            has_priority(state)
                && !treasured(state)
                && state.stack.len() == depth
                && state.objects[&smaug].damage_marked(Reader::Outside) == damage + 1
        });
    };
    let (mana, damage, life) = moved(&live);
    let saved_damage_batch_mark = |state: &GameState| {
        let snapshot = PersistedGameState::capture(state.clone());
        serde_json::to_value(snapshot).expect("state saves")["state"]["resolution_frames"]
            ["last_damage_batch_id"]
            .as_u64()
            .expect("Smaug has taken damage")
    };
    for (count, taken, hand) in taken_and_hand_driven(&live, &[1, 3, TAKEN], hand_period, &context)
    {
        assert_eq!(
            saved_damage_batch_mark(&taken),
            saved_damage_batch_mark(&hand),
            "{context}, {count} cycles"
        );
        let cycles = count as i32;
        assert_eq!(
            moved(&taken),
            (mana + cycles, damage + cycles, life - 2 * cycles),
            "{context}, {count} cycles"
        );
    }

    let mut unchained = in_mode(&board, mode);
    treasure_cycle(&mut unchained, &answers);
    offer(&unchained);
    assert!(unchained.stack.is_empty(), "{context}");
    assert_eq!(cause(&unchained), NamingCause::LegalNow, "{context}");
}

/// Mystic Reflection cast on a Spawn that is then sacrificed waits to copy a creature only
/// last-known information (CR 608.2h) describes, so the period that leaves it waiting is not
/// covered, and the same periods without the cast are.
#[test]
fn a_copy_effect_naming_a_departed_spawn_keeps_the_period_refused() {
    let db = shared_card_db().expect("the card fixture");
    let (mut scenario, broodscale, blade, forests) = broodscale_scenario(db);
    let reflection = scenario.add_real_card(P0, "Mystic Reflection", Zone::Hand, db);
    let islands = [(); 2].map(|()| scenario.add_basic_land(P0, ManaColor::Blue));
    let answers = Answers {
        color: ManaType::Green,
        aim: Some(TargetRef::Object(broodscale)),
        cost: None,
        accept: true,
    };
    let mut board = in_mode(scenario.build().state(), LoopDetectionMode::Off);
    start_spawn_engine(&mut board, &answers, forests, blade, broodscale);
    for island in islands {
        tap_for_mana(&mut board, island);
        settle(&mut board, &answers);
    }
    let periods = |cast: Option<ObjectId>| {
        let mut state = board.clone();
        let mut sacrificed = Vec::new();
        let frames = [None, cast, None].map(|cast| {
            sacrificed.push(spawn_period_under_the_may(
                &mut state, &answers, broodscale, cast,
            ));
            state.clone()
        });
        (frames, sacrificed[1])
    };

    let (frames, chosen) = periods(Some(reflection));
    let used_up = Floating {
        used_up: true,
        ..COPY
    };
    assert_eq!(
        frames.each_ref().map(floating),
        [vec![], vec![COPY], vec![used_up]]
    );
    assert!(frames
        .iter()
        .all(|frame| !frame.objects.contains_key(&chosen)));
    let (plain, _) = periods(None);
    assert_eq!(
        [
            certified(&frames, &[reflection]),
            certified(&plain, &[reflection]),
        ],
        [
            ObjectGrowthVerdict::ResourceRecurrence(None),
            ObjectGrowthVerdict::ResourceRecurrence(Some(RecurrenceCover::History)),
        ]
    );
}

/// CR 614.3: Mystic Reflection cast on each period's Spawn is used up when the next Spawn
/// enters as a copy of it, so every frame holds only used-up effects, one more a period, and
/// the periods are covered as they are without the casts.
#[test]
fn copy_effects_used_up_inside_each_spawn_period_leave_the_periods_covered() {
    let db = shared_card_db().expect("the card fixture");
    let (mut scenario, broodscale, blade, forests) = broodscale_scenario(db);
    let reflections =
        [(); 4].map(|()| scenario.add_real_card(P0, "Mystic Reflection", Zone::Hand, db));
    let islands = [(); 8].map(|()| scenario.add_basic_land(P0, ManaColor::Blue));
    let answers = Answers {
        color: ManaType::Green,
        aim: Some(TargetRef::Object(broodscale)),
        cost: None,
        accept: true,
    };
    let mut board = in_mode(scenario.build().state(), LoopDetectionMode::Off);
    start_spawn_engine(&mut board, &answers, forests, blade, broodscale);
    for island in islands {
        tap_for_mana(&mut board, island);
        settle(&mut board, &answers);
    }
    let periods = |cast: bool| {
        let mut state = board.clone();
        reflections.map(|reflection| {
            let spawn = tokens(&state, "Eldrazi Spawn")[0];
            if cast {
                cast_reflection(&mut state, reflection, spawn);
            }
            spawn_cycle(&mut state, &answers);
            assert!(has_priority(&state) && state.stack.is_empty());
            assert!(!state.objects.contains_key(&spawn));
            assert_eq!(tokens(&state, "Eldrazi Spawn").len(), 1);
            state.clone()
        })
    };

    let frames = periods(true);
    let used_up = Floating {
        used_up: true,
        ..COPY
    };
    for (period, frame) in frames.iter().enumerate() {
        assert_eq!(floating(frame), vec![used_up; period + 1]);
    }
    assert_eq!(
        vec![
            certified(&frames[..3], &reflections),
            certified(&frames[1..], &reflections),
            certified(&periods(false)[..3], &reflections),
        ],
        vec![ObjectGrowthVerdict::ResourceRecurrence(Some(RecurrenceCover::History)); 3]
    );
}

/// Sliver Queen's ability, then the stack.
fn make_sliver(state: &mut GameState, queen: ObjectId, answers: &Answers) {
    activate_ability(state, queen);
    settle(state, answers);
}

/// P0's newest Sliver sacrificed to `altar` for mana, then the stack.
fn sacrifice_newest_sliver(state: &mut GameState, altar: ObjectId, answers: &Answers) {
    let sliver = *tokens(state, "Sliver").last().expect("a Sliver");
    sacrifice_sliver(state, altar, sliver, answers);
}

/// `sliver` sacrificed to `altar` for mana, then the stack.
fn sacrifice_sliver(state: &mut GameState, altar: ObjectId, sliver: ObjectId, answers: &Answers) {
    tap_for_mana(state, altar);
    let answers = Answers {
        cost: Some(sliver),
        ..answers.clone()
    };
    settle(state, &answers);
}

/// Sliver Queen ("{2}: Create a 1/1 colorless Sliver creature token.") and Peregrin Took ("If
/// one or more tokens would be created under your control, those tokens plus an additional Food
/// token are created instead.") over `forests` Forests tapped for mana, with Ashnod's Altar
/// ("Sacrifice a creature: Add {C}{C}.") when `outlet`. Each of three periods makes a Sliver and
/// a Food, sacrifices the Sliver to the Altar if there is one, and sacrifices the Food for its
/// own ability (CR 111.10b); returns the frames with that ability on the stack, then the frames
/// with it resolved.
fn food_periods(db: &CardDatabase, forests: usize, outlet: bool) -> [Vec<GameState>; 2] {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let queen = scenario.add_real_card(P0, "Sliver Queen", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Peregrin Took", Zone::Battlefield, db);
    let altar = outlet.then(|| scenario.add_real_card(P0, "Ashnod's Altar", Zone::Battlefield, db));
    let forests: Vec<ObjectId> = (0..forests)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Green))
        .collect();
    let answers = untargeted();
    let mut state = in_mode(scenario.build().state(), LoopDetectionMode::Off);
    for forest in forests {
        tap_for_mana(&mut state, forest);
        settle(&mut state, &answers);
    }
    let (mut on_stack, mut resolved) = (Vec::new(), Vec::new());
    for _ in 0..3 {
        make_sliver(&mut state, queen, &answers);
        if let Some(altar) = altar {
            sacrifice_newest_sliver(&mut state, altar, &answers);
        }
        let food = tokens(&state, "Food")[0];
        activate_ability(&mut state, food);
        answer_prompts(&mut state, &answers);
        let sources: Vec<ObjectId> = state.stack.iter().map(|entry| entry.source_id).collect();
        assert_eq!(sources, [food]);
        assert!(!state.objects.contains_key(&food) && state.lki_cache.contains_key(&food));
        on_stack.push(state.clone());
        settle(&mut state, &answers);
        resolved.push(state.clone());
    }
    [on_stack, resolved]
}

/// CR 113.7a: a Food's ability on the stack exists apart from the Food sacrificed for it, and
/// the periods that hold it there stay refused while the periods that resolved it are covered.
#[test]
fn a_departed_foods_ability_on_the_stack_keeps_the_pair_refused() {
    let db = shared_card_db().expect("the card fixture");
    let [on_stack, resolved] = food_periods(db, 6, true);
    assert_eq!(
        [certified(&on_stack, &[]), certified(&resolved, &[])],
        [
            ObjectGrowthVerdict::ResourceRecurrence(None),
            ObjectGrowthVerdict::ResourceRecurrence(Some(RecurrenceCover::History)),
        ]
    );
}

/// With no outlet the Slivers accumulate, and the same Food ability on the stack keeps the
/// growing periods refused while the periods that resolved it are covered.
#[test]
fn a_departed_foods_ability_on_the_stack_keeps_the_sliver_period_refused() {
    let db = shared_card_db().expect("the card fixture");
    let [on_stack, resolved] = food_periods(db, 12, false);
    for frames in [&on_stack, &resolved] {
        let slivers: Vec<usize> = frames
            .iter()
            .map(|frame| tokens(frame, "Sliver").len())
            .collect();
        assert_eq!(slivers, [1, 2, 3]);
    }
    let refused = vec![FodderCoverRefusal::NonObjectRemainder];
    assert_eq!(
        [certified(&on_stack, &[]), certified(&resolved, &[])],
        [
            ObjectGrowthVerdict::FodderGrowth([refused.clone(), refused]),
            ObjectGrowthVerdict::FodderGrowth([vec![], vec![]]),
        ]
    );
}

/// Sliver Queen, Parallel Lives ("If an effect would create one or more tokens under your
/// control, it creates twice that many of those tokens instead."), Ashnod's Altar and two
/// Forests in P0's precombat main: a period makes two Slivers and sacrifices one.
fn netted_sliver_scenario(db: &CardDatabase) -> (GameScenario, ObjectId, ObjectId, [ObjectId; 2]) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let queen = scenario.add_real_card(P0, "Sliver Queen", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Parallel Lives", Zone::Battlefield, db);
    let altar = scenario.add_real_card(P0, "Ashnod's Altar", Zone::Battlefield, db);
    let forests = [(); 2].map(|()| scenario.add_basic_land(P0, ManaColor::Green));
    (scenario, queen, altar, forests)
}

/// CR 111.7 + CR 733.2a: each period nets one Sliver while the sacrificed one ceases to exist,
/// the growing board is offered at its first sacrifice, and a take performs its periods and shows
/// the certificate's axes as ∞.
#[test]
fn slivers_netted_while_one_is_sacrificed_are_offered_and_taken() {
    let db = shared_card_db().expect("the card fixture");
    let (scenario, queen, altar, forests) = netted_sliver_scenario(db);
    let board = scenario.build().state().clone();
    let answers = untargeted();
    let make = |state: &mut GameState| make_sliver(state, queen, &answers);
    let sacrifice = |state: &mut GameState| sacrifice_newest_sliver(state, altar, &answers);
    let steps: [Step; 2] = [&make, &sacrifice];
    let hand_period = |state: &mut GameState| steps.iter().for_each(|step| step(state));
    let mode = LoopDetectionMode::Interactive;
    let context = format!("{mode:?}");
    let mut live = in_mode(&board, mode);
    for forest in forests {
        tap_for_mana(&mut live, forest);
        settle(&mut live, &answers);
    }
    offered_after_one_period(&mut live, &steps, &context);
    let (certificate, _) = offer(&live);
    assert_eq!(
        certificate.unbounded,
        [ResourceAxis::TokensCreated],
        "{context}"
    );
    assert_eq!(tokens(&live, "Sliver").len(), 1, "{context}");
    for (count, taken, _) in taken_and_hand_driven(&live, &[1, 3, TAKEN], hand_period, &context) {
        assert_eq!(
            taken.unbounded_resources.get(&P0),
            Some(
                &certificate
                    .unbounded
                    .iter()
                    .copied()
                    .collect::<BTreeSet<_>>()
            ),
            "{context}, {count} cycles"
        );
        assert_eq!(
            (
                tokens(&taken, "Sliver").len(),
                taken.players[0].mana_pool.total()
            ),
            (1 + count as usize, 2),
            "{context}, {count} cycles"
        );
    }
}

/// CR 111.7 + CR 733.2a: under Training Grounds ("Activated abilities of creatures you control
/// cost {2} less to activate. This effect can't reduce the mana in that cost to less than one
/// mana.") Sliver Queen's ability costs {1}, and Ashnod's Altar adds {C}{C} for the Sliver, which
/// ceases to exist, so each period nets one mana and leaves no Sliver; it is offered at its first
/// sacrifice, and a take performs its periods and shows the certificate's axes as ∞.
#[test]
fn a_sliver_made_and_sacrificed_for_more_mana_than_it_costs_is_offered_and_taken() {
    let db = shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let queen = scenario.add_real_card(P0, "Sliver Queen", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Training Grounds", Zone::Battlefield, db);
    let altar = scenario.add_real_card(P0, "Ashnod's Altar", Zone::Battlefield, db);
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let board = scenario.build().state().clone();
    let answers = untargeted();
    let make = |state: &mut GameState| make_sliver(state, queen, &answers);
    let sacrifice = |state: &mut GameState| sacrifice_newest_sliver(state, altar, &answers);
    let steps: [Step; 2] = [&make, &sacrifice];
    let hand_period = |state: &mut GameState| steps.iter().for_each(|step| step(state));
    let mode = LoopDetectionMode::Interactive;
    let context = format!("{mode:?}");
    let mut live = in_mode(&board, mode);
    tap_for_mana(&mut live, forest);
    settle(&mut live, &answers);
    offered_after_one_period(&mut live, &steps, &context);
    let (certificate, _) = offer(&live);
    assert_eq!(
        certificate.unbounded,
        [ResourceAxis::Mana(P0, ManaType::Colorless)],
        "{context}"
    );
    assert!(tokens(&live, "Sliver").is_empty(), "{context}");
    for (count, taken, _) in taken_and_hand_driven(&live, &[1, 3], hand_period, &context) {
        assert_eq!(
            taken.unbounded_resources.get(&P0),
            Some(
                &certificate
                    .unbounded
                    .iter()
                    .copied()
                    .collect::<BTreeSet<_>>()
            ),
            "{context}, {count} cycles"
        );
        assert_eq!(
            (
                tokens(&taken, "Sliver").len(),
                taken.players[0].mana_pool.total()
            ),
            (0, 2 + count as usize),
            "{context}, {count} cycles"
        );
    }
}

/// CR 111.7 + CR 120.2b + CR 733.2a: beside Warstorm Surge ("Whenever a creature you control
/// enters, it deals damage equal to its power to any target.") each repetition makes two Slivers,
/// which deal P1 2, and sacrifices one an earlier repetition left, so with P1 at 16 the loop is
/// offered 8 times: 7 leave P1 at 2 and 8 win.
#[test]
fn slivers_that_deal_damage_are_offered_at_p1s_life_when_an_older_one_is_sacrificed() {
    let db = shared_card_db().expect("the card fixture");
    let (mut scenario, queen, altar, forests) = netted_sliver_scenario(db);
    scenario.add_real_card(P0, "Warstorm Surge", Zone::Battlefield, db);
    let answers = Answers {
        aim: Some(TargetRef::Player(P1)),
        ..untargeted()
    };
    let mut live = in_mode(scenario.build().state(), LoopDetectionMode::Off);
    for forest in forests {
        tap_for_mana(&mut live, forest);
        settle(&mut live, &answers);
    }
    make_sliver(&mut live, queen, &answers);
    sacrifice_newest_sliver(&mut live, altar, &answers);
    let [older] = tokens(&live, "Sliver")[..] else {
        panic!("one Sliver is left");
    };

    // Detection waits until there is an older Sliver for the offered repetition to sacrifice.
    live.loop_detection = LoopDetectionMode::Interactive;
    make_sliver(&mut live, queen, &answers);
    sacrifice_sliver(&mut live, altar, older, &answers);
    let slivers = tokens(&live, "Sliver");
    assert!(
        slivers.len() == 2
            && !slivers.contains(&older)
            && slivers
                .iter()
                .all(|id| !live.objects[id].dealt_damage_kinds.is_empty()),
        "reach: both Slivers made with the older one sacrificed dealt damage"
    );
    assert!(is_offer(&live), "no offer");
    let (certificate, schema) = offer(&live);
    assert_eq!(certificate.win_kind, Some(WinKind::LethalDamage));
    assert_eq!(schema.iteration_count, IterationCount::Fixed(8));
    assert_eq!(live.players[1].life, 16);

    let [seven, eight] = [7, 8].map(|count| {
        let mut taken = live.clone();
        take(&mut taken, count);
        taken
    });
    assert_eq!(seven.players[1].life, 2);
    assert!(matches!(
        eight.waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    ));
}

/// Mystic Reflection cast on a Sliver that is then sacrificed waits to copy a creature only
/// last-known information (CR 608.2h) describes, so the growing period that uses it up is
/// refused, and the same periods without the cast are covered.
#[test]
fn a_copy_effect_naming_a_departed_sliver_keeps_the_period_refused() {
    let db = shared_card_db().expect("the card fixture");
    let (mut scenario, queen, altar, forests) = netted_sliver_scenario(db);
    let reflection = scenario.add_real_card(P0, "Mystic Reflection", Zone::Hand, db);
    let islands = [(); 2].map(|()| scenario.add_basic_land(P0, ManaColor::Blue));
    let answers = untargeted();
    let mut board = in_mode(scenario.build().state(), LoopDetectionMode::Off);
    for forest in forests {
        tap_for_mana(&mut board, forest);
        settle(&mut board, &answers);
    }
    let periods = |cast: bool| {
        let mut state = board.clone();
        [false, cast, false].map(|cast| {
            make_sliver(&mut state, queen, &answers);
            if cast {
                for island in islands {
                    tap_for_mana(&mut state, island);
                    settle(&mut state, &answers);
                }
                let sliver = *tokens(&state, "Sliver").last().expect("a Sliver");
                cast_reflection(&mut state, reflection, sliver);
            }
            sacrifice_newest_sliver(&mut state, altar, &answers);
            state.clone()
        })
    };

    let frames = periods(true);
    let used_up = Floating {
        used_up: true,
        ..COPY
    };
    assert_eq!(
        frames.each_ref().map(floating),
        [vec![], vec![COPY], vec![used_up]]
    );
    let ObjectGrowthVerdict::FodderGrowth([_, second]) = certified(&frames, &[reflection]) else {
        panic!("the Slivers did not grow");
    };
    assert_eq!(second, [FodderCoverRefusal::NonObjectRemainder]);

    assert_eq!(
        certified(&periods(false), &[reflection]),
        ObjectGrowthVerdict::FodderGrowth([vec![], vec![]])
    );
}

/// Ulvenwald Tracker ("{1}{G}, {T}: Target creature you control fights another target creature.")
/// makes P0's newest Sliver fight `other`, paid by `elves`, then the stack.
fn newest_sliver_fights(
    state: &mut GameState,
    tracker: ObjectId,
    elves: ObjectId,
    other: ObjectId,
) {
    tap_for_mana(state, elves);
    activate_ability(state, tracker);
    let sliver = *tokens(state, "Sliver").last().expect("a Sliver");
    for target in [sliver, other] {
        act(
            state,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            },
        );
    }
    settle(state, &untargeted());
}

/// CR 701.14a + CR 111.7 + CR 733.2a: a Sliver that Ulvenwald Tracker makes fight before Ashnod's
/// Altar sacrifices it leaves only a spent fight entry, so the loop Intruder Alarm ("Whenever a
/// creature enters, untap all creatures.") untaps is offered and taken like hand-driven play.
#[test]
fn a_sliver_that_fought_before_it_was_sacrificed_is_offered_and_taken() {
    let db = shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let queen = scenario.add_real_card(P0, "Sliver Queen", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Training Grounds", Zone::Battlefield, db);
    let altar = scenario.add_real_card(P0, "Ashnod's Altar", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Intruder Alarm", Zone::Battlefield, db);
    let tracker = scenario.add_real_card(P0, "Ulvenwald Tracker", Zone::Battlefield, db);
    let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let myr = scenario.add_real_card(P1, "Darksteel Myr", Zone::Battlefield, db);
    let board = scenario.build().state().clone();
    let answers = untargeted();
    let make = |state: &mut GameState| make_sliver(state, queen, &answers);
    let fight = |state: &mut GameState| newest_sliver_fights(state, tracker, elves, myr);
    let sacrifice = |state: &mut GameState| sacrifice_newest_sliver(state, altar, &answers);
    let period: [Step; 3] = [&fight, &sacrifice, &make];
    let hand_period = |state: &mut GameState| period.iter().for_each(|step| step(state));
    let mode = LoopDetectionMode::Interactive;
    let context = format!("{mode:?}");
    let mut live = in_mode(&board, mode);
    tap_for_mana(&mut live, forest);
    settle(&mut live, &answers);
    offered_after_one_period(&mut live, &[&make, &fight, &sacrifice, &make], &context);
    let (certificate, _) = offer(&live);
    assert_eq!(
        certificate.unbounded,
        [ResourceAxis::Mana(P0, ManaType::Colorless)]
    );
    assert_eq!(tokens(&live, "Sliver").len(), 1);
    for (count, taken, _) in taken_and_hand_driven(&live, &[1, 3], hand_period, &context) {
        assert_eq!(
            taken.unbounded_resources.get(&P0),
            Some(
                &certificate
                    .unbounded
                    .iter()
                    .copied()
                    .collect::<BTreeSet<_>>()
            ),
            "{count}"
        );
        assert_eq!(
            (
                tokens(&taken, "Sliver").len(),
                taken.players[0].mana_pool.total()
            ),
            (1, 1 + count as usize),
            "{count} cycles"
        );
    }
}

/// Kitchen Finks returns under the id it died with, so dying untapped and then tapped by
/// Earthcraft ("Tap an untapped creature you control: Untap target basic land.") changes its
/// last-known information (CR 608.2h) between two frames, and that pair is not covered.
#[test]
fn a_changed_record_of_a_returned_creature_keeps_the_pair_refused() {
    let db = shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    let finks = scenario.add_real_card(P0, "Kitchen Finks", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Vizier of Remedies", Zone::Battlefield, db);
    let earthcraft = scenario.add_real_card(P0, "Earthcraft", Zone::Battlefield, db);
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let answers = Answers {
        color: ManaType::Green,
        aim: Some(TargetRef::Object(forest)),
        cost: Some(finks),
        accept: true,
    };
    let sacrifice = |state: &mut GameState| {
        tap_for_mana(state, altar);
        settle(state, &answers);
    };
    let mut state = in_mode(scenario.build().state(), LoopDetectionMode::Off);
    tap_for_mana(&mut state, forest);
    settle(&mut state, &answers);
    sacrifice(&mut state);
    let first = state.clone();
    sacrifice(&mut state);
    let second = state.clone();
    activate_ability(&mut state, earthcraft);
    settle(&mut state, &answers);
    assert!(state.objects[&finks].tapped && !state.objects[&forest].tapped);
    tap_for_mana(&mut state, forest);
    settle(&mut state, &answers);
    sacrifice(&mut state);
    let third = state;

    assert!(loop_states_equal_modulo_resources(&first, &second));
    assert_eq!(
        [&second, &third].map(|frame| frame.lki_cache[&finks].tapped),
        [false, true]
    );
    assert!(!history_covers_for_tests(&second, &third));
}

/// Kitchen Finks returns under the id it died with, so its first death of a step adds
/// last-known information (CR 608.2h) of a creature both frames hold, and that period is not
/// covered while the periods after it are.
#[test]
fn a_first_record_of_a_returned_creature_keeps_the_period_refused() {
    let db = shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Upkeep);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    let finks = scenario.add_real_card(P0, "Kitchen Finks", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Vizier of Remedies", Zone::Battlefield, db);
    stock_libraries(&mut scenario, db);
    let answers = Answers {
        color: ManaType::Black,
        aim: None,
        cost: Some(finks),
        accept: true,
    };
    let sacrifice = |state: &mut GameState| {
        tap_for_mana(state, altar);
        settle(state, &answers);
    };
    let mut state = in_mode(scenario.build().state(), LoopDetectionMode::Off);
    sacrifice(&mut state);
    pass_to_the_next_step(&mut state, &answers);
    let mut frames = vec![state.clone()];
    for _ in 0..3 {
        sacrifice(&mut state);
        frames.push(state.clone());
    }

    assert!(!frames[0].lki_cache.contains_key(&finks) && frames[1].lki_cache.contains_key(&finks));
    assert!(frames
        .iter()
        .all(|frame| frame.objects[&finks].zone == Zone::Battlefield));
    assert_eq!(
        [certified(&frames[..3], &[]), certified(&frames[1..], &[])],
        [
            ObjectGrowthVerdict::ResourceRecurrence(None),
            ObjectGrowthVerdict::ResourceRecurrence(Some(RecurrenceCover::Equal)),
        ]
    );
}

/// The same first death beside Slivers netted each period: the pair that adds the returned
/// Finks' last-known information (CR 608.2h) is refused, and the pairs after it are covered.
#[test]
fn a_first_record_of_a_returned_creature_keeps_the_sliver_period_refused() {
    let db = shared_card_db().expect("the card fixture");
    let (mut scenario, queen, altar, forests) = netted_sliver_scenario(db);
    scenario.at_phase(Phase::Upkeep);
    let finks = scenario.add_real_card(P0, "Kitchen Finks", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Vizier of Remedies", Zone::Battlefield, db);
    stock_libraries(&mut scenario, db);
    let answers = untargeted();
    let sacrifice_finks = |state: &mut GameState| {
        tap_for_mana(state, altar);
        let answers = Answers {
            cost: Some(finks),
            ..answers.clone()
        };
        settle(state, &answers);
    };
    let sliver_period = |state: &mut GameState| {
        make_sliver(state, queen, &answers);
        sacrifice_newest_sliver(state, altar, &answers);
    };
    let mut state = in_mode(scenario.build().state(), LoopDetectionMode::Off);
    sacrifice_finks(&mut state);
    pass_to_the_next_step(&mut state, &answers);
    for forest in forests {
        tap_for_mana(&mut state, forest);
        settle(&mut state, &answers);
    }
    // The land taps are then no longer the step's last mana plays.
    sliver_period(&mut state);
    let mut frames = vec![state.clone()];
    for _ in 0..3 {
        sliver_period(&mut state);
        sacrifice_finks(&mut state);
        frames.push(state.clone());
    }

    assert!(!frames[0].lki_cache.contains_key(&finks) && frames[1].lki_cache.contains_key(&finks));
    assert!(frames
        .iter()
        .all(|frame| frame.objects[&finks].zone == Zone::Battlefield));
    assert_eq!(
        [certified(&frames[..3], &[]), certified(&frames[1..], &[])],
        [
            ObjectGrowthVerdict::FodderGrowth([
                vec![FodderCoverRefusal::NonObjectRemainder],
                vec![]
            ]),
            ObjectGrowthVerdict::FodderGrowth([vec![], vec![]]),
        ]
    );
}

/// CR 615.7: Noble Vestige ("{T}: Prevent the next 1 damage that would be dealt to target player
/// or planeswalker this turn.") shields P0 every period while Mayhem Devil is aimed at the
/// opponent, and Kitchen Finks sacrificed to Phyrexian Altar beside one more unused shield each
/// period (Intruder Alarm, "Whenever a creature enters, untap all creatures.", untaps the
/// Vestige) keeps its offer and its take.
#[test]
fn a_shield_left_unused_each_period_keeps_its_offer_and_take() {
    let db = shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    let finks = scenario.add_real_card(P0, "Kitchen Finks", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Vizier of Remedies", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Mayhem Devil", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Intruder Alarm", Zone::Battlefield, db);
    let vestige = scenario.add_real_card(P0, "Noble Vestige", Zone::Battlefield, db);
    let board = scenario.build().state().clone();
    let aimed_at = |seat: PlayerId| Answers {
        color: ManaType::Green,
        aim: Some(TargetRef::Player(seat)),
        cost: Some(finks),
        accept: true,
    };
    let shield = |state: &mut GameState| {
        activate_ability(state, vestige);
        settle(state, &aimed_at(P0));
    };
    let sacrifice = |state: &mut GameState| {
        tap_for_mana(state, altar);
        settle(state, &aimed_at(PlayerId(1)));
    };
    let steps: [Step; 2] = [&shield, &sacrifice];
    let hand_period = |state: &mut GameState| steps.iter().for_each(|step| step(state));
    let moved = |state: &GameState| {
        (
            state.players[0].mana_pool.total() as i32,
            state.players[0].life,
            state.players[1].life,
        )
    };
    let mode = LoopDetectionMode::Interactive;
    let context = format!("{mode:?}");
    let mut live = in_mode(&board, mode);
    offered_after_one_period(&mut live, &steps, &context);
    let (certificate, schema) = offer(&live);
    assert_eq!(
        certificate.unbounded,
        [
            ResourceAxis::Mana(P0, ManaType::Green),
            ResourceAxis::Life(P0),
            ResourceAxis::Life(PlayerId(1)),
        ],
        "{context}"
    );
    assert_eq!(
        (schema.repetition_bound, schema.deliverable_capacity),
        (
            engine::analysis::decision_template::RepetitionBound::Measured,
            cycles_to_the_last_loss(&live, 1)
        ),
        "{context}"
    );
    assert_eq!(floating(&live), [SHIELD], "{context}");
    let (mana, life, opposing) = moved(&live);
    for (count, taken, _) in taken_and_hand_driven(&live, &[1, 3], hand_period, &context) {
        let cycles = count as i32;
        assert_eq!(
            floating(&taken),
            vec![SHIELD; 1 + count as usize],
            "{context}, {count} cycles"
        );
        assert_eq!(
            moved(&taken),
            (mana + cycles, life + 2 * cycles, opposing - cycles),
            "{context}, {count} cycles"
        );
    }
}

/// CR 603.3b + CR 400.7: each period's two trigger orders (persist with Mayhem Devil's on the
/// sacrifice, Kitchen Finks' with Intruder Alarm's on its return) mark a Finks that is a new
/// object each period, and the template edits a repetition records advance with it, so a take of
/// 8 applies four of its repetitions in closed form. Each period gives P0 one mana and 2 life and
/// deals P1 1 damage.
#[test]
fn a_remade_marker_source_keeps_its_closed_form_take() {
    let db = shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    let finks = scenario.add_real_card(P0, "Kitchen Finks", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Vizier of Remedies", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Mayhem Devil", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Intruder Alarm", Zone::Battlefield, db);
    let vestige = scenario.add_real_card(P0, "Noble Vestige", Zone::Battlefield, db);
    let board = scenario.build().state().clone();
    let aimed_at = |seat: PlayerId| Answers {
        color: ManaType::Green,
        aim: Some(TargetRef::Player(seat)),
        cost: Some(finks),
        accept: true,
    };
    let shield = |state: &mut GameState| {
        activate_ability(state, vestige);
        settle(state, &aimed_at(P0));
    };
    let sacrifice = |state: &mut GameState| {
        tap_for_mana(state, altar);
        settle(state, &aimed_at(P1));
    };
    let steps: [Step; 2] = [&shield, &sacrifice];
    let mut live = in_mode(&board, LoopDetectionMode::Interactive);
    offered_after_one_period(&mut live, &steps, "remade marker source");
    assert!(offer(&live).1.deliverable_capacity > 8);
    let moved = |state: &GameState| {
        (
            state.players[0].mana_pool.total() as i32,
            state.players[0].life,
            state.players[1].life,
        )
    };
    let (mana, life, opposing) = moved(&live);
    let mut taken = live.clone();
    engine::game::perf_counters::reset_take_cost();
    take(&mut taken, 8);
    let records = engine::game::perf_counters::take_cost_records();
    let [record] = records.as_slice() else {
        panic!("one take, got {}", records.len());
    };
    assert_eq!(
        (
            record.count,
            record.delivered,
            record.applied,
            record.cycles.len()
        ),
        (8, 8, 4, 4)
    );
    assert_eq!(moved(&taken), (mana + 8, life + 16, opposing - 8));
}

/// The floating effects a [`SliverBoard`]'s period stands beside.
#[derive(Clone, Copy, PartialEq)]
enum Beside {
    /// Noble Vestige's shield on P0, made every period.
    Shield,
    /// Circle of Protection: Red's effect on Mayhem Devil, made once in the upkeep before.
    Circle,
    CircleAndShield,
}

/// Sliver Queen, Ashnod's Altar, Mayhem Devil, Mirkwood Bats and two Forests under P0, the
/// opponent at 200 life: a period makes a Sliver and sacrifices it. A shield adds Intruder Alarm
/// and Noble Vestige, activated on P0 before each Sliver is made; a Circle adds Circle of
/// Protection: Red ("{1}: The next time a red source of your choice would deal damage to you
/// this turn, prevent that damage.") and a Plains, and starts the board in P0's upkeep.
struct SliverBoard {
    state: GameState,
    queen: ObjectId,
    altar: ObjectId,
    devil: ObjectId,
    forests: [ObjectId; 2],
    vestige: Option<ObjectId>,
    /// Circle of Protection: Red and the Plains that pays for it.
    circle: Option<(ObjectId, ObjectId)>,
    /// Whom Mayhem Devil's trigger is aimed at.
    devil_aim: PlayerId,
}

impl SliverBoard {
    fn new(db: &CardDatabase, beside: Beside, devil_aim: PlayerId) -> Self {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(PlayerId(1), 200);
        let queen = scenario.add_real_card(P0, "Sliver Queen", Zone::Battlefield, db);
        let altar = scenario.add_real_card(P0, "Ashnod's Altar", Zone::Battlefield, db);
        let devil = scenario.add_real_card(P0, "Mayhem Devil", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Mirkwood Bats", Zone::Battlefield, db);
        let vestige = (beside != Beside::Circle).then(|| {
            scenario.add_real_card(P0, "Intruder Alarm", Zone::Battlefield, db);
            scenario.add_real_card(P0, "Noble Vestige", Zone::Battlefield, db)
        });
        let circle = (beside != Beside::Shield).then(|| {
            scenario.at_phase(Phase::Upkeep);
            stock_libraries(&mut scenario, db);
            (
                scenario.add_real_card(P0, "Circle of Protection: Red", Zone::Battlefield, db),
                scenario.add_basic_land(P0, ManaColor::White),
            )
        });
        let forests = [(); 2].map(|()| scenario.add_basic_land(P0, ManaColor::Green));
        SliverBoard {
            state: scenario.build().state().clone(),
            queen,
            altar,
            devil,
            forests,
            vestige,
            circle,
            devil_aim,
        }
    }

    fn answers(&self, cost: Option<ObjectId>) -> Answers {
        Answers {
            color: ManaType::Green,
            aim: Some(TargetRef::Player(self.devil_aim)),
            cost,
            accept: true,
        }
    }

    /// The board under `mode` with its Forests tapped for mana, after the Circle, if there is
    /// one, chose Mayhem Devil in the upkeep and that step passed.
    fn started(&self, mode: LoopDetectionMode) -> GameState {
        let mut state = in_mode(&self.state, mode);
        let answers = self.answers(None);
        if let Some((circle, plains)) = self.circle {
            tap_for_mana(&mut state, plains);
            settle(&mut state, &answers);
            activate_ability(&mut state, circle);
            let source = Answers {
                aim: Some(TargetRef::Object(self.devil)),
                ..answers.clone()
            };
            settle(&mut state, &source);
            pass_to_the_next_step(&mut state, &answers);
        }
        for forest in self.forests {
            tap_for_mana(&mut state, forest);
            settle(&mut state, &answers);
        }
        state
    }

    /// Noble Vestige activated on P0, then the stack.
    fn shield(&self, state: &mut GameState) {
        activate_ability(state, self.vestige.expect("Noble Vestige"));
        let shielded = Answers {
            aim: Some(TargetRef::Player(P0)),
            ..self.answers(None)
        };
        settle(state, &shielded);
    }

    fn make(&self, state: &mut GameState) {
        make_sliver(state, self.queen, &self.answers(None));
    }

    fn sacrifice(&self, state: &mut GameState) {
        sacrifice_newest_sliver(state, self.altar, &self.answers(None));
    }
}

/// CR 733.2a: in each mode the board's whole period is offered after its first sacrifice and
/// not before, at the empty stack with no Sliver, as costing the opponent `per_cycle` life a
/// cycle; takes of 1 and 3 equal the hand-driven periods, and `stored` is what the floating
/// effects are after that many taken periods.
fn a_sliver_period_beside_floating_effects_is_offered_and_taken(
    board: &SliverBoard,
    per_cycle: i32,
    stored: impl Fn(usize) -> Vec<Floating>,
) {
    let shield = |state: &mut GameState| board.shield(state);
    let make = |state: &mut GameState| board.make(state);
    let sacrifice = |state: &mut GameState| board.sacrifice(state);
    let mut steps: Vec<Step> = vec![&make, &sacrifice];
    if board.vestige.is_some() {
        steps.insert(0, &shield);
    }
    let hand_period = |state: &mut GameState| steps.iter().for_each(|step| step(state));
    let moved = |state: &GameState| {
        (
            state.players[0].mana_pool.total(),
            state.players[0].life,
            state.players[1].life,
        )
    };
    let mode = LoopDetectionMode::Interactive;
    let context = format!("{mode:?}");
    let mut live = board.started(mode);
    offered_after_one_period(&mut live, &steps, &context);
    let (certificate, schema) = offer(&live);
    assert!(tokens(&live, "Sliver").is_empty(), "{context}");
    assert_eq!(
        certificate.unbounded,
        [ResourceAxis::Life(PlayerId(1))],
        "{context}"
    );
    assert_eq!(
        (schema.repetition_bound, schema.deliverable_capacity),
        (
            engine::analysis::decision_template::RepetitionBound::Measured,
            cycles_to_the_last_loss(&live, per_cycle)
        ),
        "{context}"
    );
    assert_eq!(floating(&live), stored(0), "{context}");
    let (mana, life, opposing) = moved(&live);
    for (count, taken, _) in taken_and_hand_driven(&live, &[1, 3], hand_period, &context) {
        assert_eq!(
            floating(&taken),
            stored(count as usize),
            "{context}, {count} cycles"
        );
        assert_eq!(
            moved(&taken),
            (mana, life, opposing - per_cycle * count as i32),
            "{context}, {count} cycles"
        );
    }
}

/// CR 615.7: Noble Vestige's shield on P0 is used up each period by Mayhem Devil's damage, and
/// the period, which also adds a ceased Sliver's last-known information (CR 608.2h), is offered.
#[test]
fn a_shield_used_up_beside_a_sliver_made_and_sacrificed_is_offered_and_taken() {
    let db = shared_card_db().expect("the card fixture");
    let board = SliverBoard::new(db, Beside::Shield, P0);
    let used_up = Floating {
        used_up: true,
        ..SHIELD
    };
    a_sliver_period_beside_floating_effects_is_offered_and_taken(&board, 2, |taken| {
        vec![used_up; 1 + taken]
    });
}

/// CR 615.7: each period activates Noble Vestige on P0, makes a Sliver with Sliver Queen, which
/// untaps the Vestige through Intruder Alarm, and sacrifices it to Ashnod's Altar with Mayhem
/// Devil aimed at the opponent, so it leaves one more shield unused, and the whole period, the
/// shield's activation included, is offered.
#[test]
fn a_shield_left_unused_each_period_beside_a_sliver_made_and_sacrificed_is_offered_and_taken() {
    let db = shared_card_db().expect("the card fixture");
    let board = SliverBoard::new(db, Beside::Shield, PlayerId(1));
    a_sliver_period_beside_floating_effects_is_offered_and_taken(&board, 3, |taken| {
        vec![SHIELD; 1 + taken]
    });
}

/// CR 615.8 + CR 609.7a: Circle of Protection: Red chose Mayhem Devil in the upkeep and the
/// Devil never deals damage to P0, so every frame of the Sliver period holds the same unused
/// effect naming an object, and the period is offered.
#[test]
fn a_chosen_source_effect_on_a_creature_that_stays_beside_a_sliver_period_is_offered_and_taken() {
    let db = shared_card_db().expect("the card fixture");
    let board = SliverBoard::new(db, Beside::Circle, PlayerId(1));
    a_sliver_period_beside_floating_effects_is_offered_and_taken(&board, 3, |_| {
        vec![CHOSEN_SOURCE]
    });
}

/// The Circle's effect on Mayhem Devil is the same in every frame while each period leaves one
/// more Noble Vestige shield unused, and the whole period is offered.
#[test]
fn a_chosen_source_effect_beside_a_shield_left_unused_each_period_is_offered_whole_and_taken() {
    let db = shared_card_db().expect("the card fixture");
    let board = SliverBoard::new(db, Beside::CircleAndShield, PlayerId(1));
    a_sliver_period_beside_floating_effects_is_offered_and_taken(&board, 3, |taken| {
        let mut stored = vec![CHOSEN_SOURCE];
        stored.resize(2 + taken, SHIELD);
        stored
    });
}

/// CR 609.7a + CR 111.7: Circle of Protection: Red chooses a Dragon made by Avatar Roku ("{8}:
/// Create a 4/4 red Dragon creature token with flying and firebending 4.") that is then
/// sacrificed, so its effect names a source only last-known information (CR 608.2h) describes,
/// and the period that installs it is not covered while the periods beside it are.
#[test]
fn a_chosen_source_effect_naming_a_departed_dragon_keeps_the_period_refused() {
    let db = shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let roku = scenario.add_real_card(P0, "Avatar Roku", Zone::Battlefield, db);
    let altar = scenario.add_real_card(P0, "Ashnod's Altar", Zone::Battlefield, db);
    let circle = scenario.add_real_card(P0, "Circle of Protection: Red", Zone::Battlefield, db);
    // Four periods spend six mana each, the Circle one, and the last must still pay {8}.
    let forests = [(); 27].map(|()| scenario.add_basic_land(P0, ManaColor::Green));
    let answers = untargeted();
    let mut board = in_mode(scenario.build().state(), LoopDetectionMode::Off);
    for forest in forests {
        tap_for_mana(&mut board, forest);
        settle(&mut board, &answers);
    }
    let periods = |activated: bool| {
        let mut state = board.clone();
        let mut chosen = None;
        let frames = [false, activated, false, false].map(|activated| {
            activate_ability(&mut state, roku);
            settle(&mut state, &answers);
            let dragon = *tokens(&state, "Dragon").last().expect("a Dragon");
            if activated {
                activate_ability(&mut state, circle);
                let source = Answers {
                    aim: Some(TargetRef::Object(dragon)),
                    ..answers.clone()
                };
                settle(&mut state, &source);
                chosen = Some(dragon);
            }
            tap_for_mana(&mut state, altar);
            let sacrificed = Answers {
                cost: Some(dragon),
                ..answers.clone()
            };
            settle(&mut state, &sacrificed);
            state.clone()
        });
        (frames, chosen)
    };
    let covered = ObjectGrowthVerdict::ResourceRecurrence(Some(RecurrenceCover::History));

    let (frames, chosen) = periods(true);
    let dragon = chosen.expect("the chosen Dragon");
    for frame in &frames[1..] {
        assert_eq!(floating(frame), [CHOSEN_SOURCE]);
        let effect = &frame.pending_damage_replacements[0];
        assert!(matches!(
            &effect.damage_source_filter,
            Some(TargetFilter::And { filters })
                if filters.contains(&TargetFilter::SpecificObject { id: dragon })
        ));
        assert_eq!(effect.source_object, Some(circle));
        assert!(frame.lki_cache.contains_key(&dragon));
    }
    assert!(frames.iter().all(|frame| {
        frame.objects[&circle].zone == Zone::Battlefield && !frame.objects.contains_key(&dragon)
    }));
    let (plain, _) = periods(false);
    assert_eq!(
        [
            certified(&frames[..3], &[]),
            certified(&frames[1..], &[]),
            certified(&plain[..3], &[]),
        ],
        [
            ObjectGrowthVerdict::ResourceRecurrence(None),
            covered.clone(),
            covered,
        ]
    );
}

/// A token copy of Noble Vestige made by Cackling Counterpart ("Create a token that's a copy of
/// target creature you control.") under Madrush Cyclops ("Creatures you control have haste.")
/// shields P0 and is then sacrificed, so the shield's host has left and its last-known
/// information (CR 608.2h) could be asked for, and the periods that leave such shields stay
/// refused while the same periods without the activation are covered.
#[test]
fn a_shield_made_by_a_departed_token_keeps_the_period_refused() {
    let db = shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let vestige = scenario.add_real_card(P0, "Noble Vestige", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Madrush Cyclops", Zone::Battlefield, db);
    let altar = scenario.add_real_card(P0, "Ashnod's Altar", Zone::Battlefield, db);
    let counterparts =
        [(); 5].map(|()| scenario.add_real_card(P0, "Cackling Counterpart", Zone::Hand, db));
    let islands = [(); 15].map(|()| scenario.add_basic_land(P0, ManaColor::Blue));
    let answers = Answers {
        color: ManaType::Blue,
        ..untargeted()
    };
    let mut board = in_mode(scenario.build().state(), LoopDetectionMode::Off);
    for island in islands {
        tap_for_mana(&mut board, island);
        settle(&mut board, &answers);
    }
    // Casts a Counterpart on the nontoken Vestige; returns the token it makes.
    let copy = |state: &mut GameState, counterpart: ObjectId| {
        cast_on(state, counterpart, vestige);
        *tokens(state, "Noble Vestige")
            .last()
            .expect("a token Vestige")
    };
    let first = copy(&mut board, counterparts[0]);
    // Each frame with the tokens sacrificed up to it, oldest first.
    let periods = |shielded: bool| {
        let mut state = board.clone();
        let mut token = first;
        let mut sacrificed = Vec::new();
        let frames: Vec<GameState> = counterparts[1..]
            .iter()
            .map(|counterpart| {
                if shielded {
                    activate_ability(&mut state, token);
                    let shield = Answers {
                        aim: Some(TargetRef::Player(P0)),
                        ..answers.clone()
                    };
                    settle(&mut state, &shield);
                }
                let next = copy(&mut state, *counterpart);
                tap_for_mana(&mut state, altar);
                let paid = Answers {
                    cost: Some(token),
                    ..answers.clone()
                };
                settle(&mut state, &paid);
                assert!(has_priority(&state) && state.stack.is_empty());
                sacrificed.push(std::mem::replace(&mut token, next));
                state.clone()
            })
            .collect();
        (frames, sacrificed)
    };
    let refused = ObjectGrowthVerdict::ResourceRecurrence(None);
    let covered = ObjectGrowthVerdict::ResourceRecurrence(Some(RecurrenceCover::History));

    let (frames, hosts) = periods(true);
    for (period, frame) in frames.iter().enumerate() {
        assert_eq!(floating(frame), vec![SHIELD; period + 1]);
        let sources: Vec<Option<ObjectId>> = frame
            .pending_damage_replacements
            .iter()
            .map(|effect| effect.source_object)
            .collect();
        let departed: Vec<Option<ObjectId>> = hosts[..=period].iter().copied().map(Some).collect();
        assert_eq!(sources, departed);
        assert!(hosts[..=period]
            .iter()
            .all(|host| !frame.objects.contains_key(host)));
        assert_eq!(tokens(frame, "Noble Vestige").len(), 1);
    }
    let (plain, _) = periods(false);
    assert_eq!(
        [
            certified(&frames[..3], &counterparts),
            certified(&frames[1..], &counterparts),
            certified(&plain[..3], &counterparts),
            certified(&plain[1..], &counterparts),
        ],
        [refused.clone(), refused, covered.clone(), covered]
    );
}

/// CR 733.2a: at a count the offer published no element for, a draft naming nothing is completed
/// with Smaug as its one subject, and with no seat to split over it states that partition alone.
#[test]
fn an_unsampled_smaug_draft_states_its_partition_only() {
    use crate::period_confirm_rows::Draft;

    let db = shared_card_db().expect("the card fixture");
    let (scenario, smaug) = smaug_scenario(db);
    let answers = Answers {
        color: ManaType::Red,
        aim: Some(TargetRef::Object(smaug)),
        cost: None,
        accept: true,
    };
    let mut live = in_mode(&built(scenario, 1), LoopDetectionMode::Interactive);
    treasure_cycle(&mut live, &answers);
    let mana = |amount| InteractionShortcutPreviewEntry {
        family: InteractionShortcutPreviewFamily::Mana,
        player: Some(P0.0),
        amount,
    };
    let (_, published, _) = p0_shortcut(&live);
    assert!(published.iter().all(|element| element.count != 2));
    let one = published.iter().find(|element| element.count == 1);
    assert_eq!(
        one.map(|element| element.entries.clone()),
        Some(vec![mana(1)])
    );

    let draft = Draft::at(&live, 2, &[]);
    let element = draft.element();
    assert_eq!(element.entries, vec![]);
    assert_eq!(
        element
            .allocation
            .iter()
            .map(|assignment| (&assignment.choice_id, assignment.amount))
            .collect::<Vec<_>>(),
        vec![(&draft.ids[0], 2)]
    );
    assert_eq!(draft.ids.len(), 1);
    assert_eq!(
        p0_period(&live).and_then(|period| period.entries),
        Some(vec![mana(1)])
    );
}

/// CR 702.79a + CR 704.5q: Kitchen Finks sacrificed to Phyrexian Altar persists back with a -1/-1
/// counter, Cathars' Crusade puts a +1/+1 counter on it, and the pair is removed. All Will Be One
/// deals P1 1 damage for each of the two placements. The loop is offered after one cycle. Returns
/// the state at that offer and the Finks.
fn finks_offer() -> (GameState, ObjectId) {
    let db = shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P1, 200);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    let finks = scenario.add_real_card(P0, "Kitchen Finks", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Cathars' Crusade", Zone::Battlefield, db);
    scenario.add_real_card(P0, "All Will Be One", Zone::Battlefield, db);
    let mut state = in_mode(scenario.build().state(), LoopDetectionMode::Interactive);
    let answers = Answers {
        color: ManaType::Green,
        aim: Some(TargetRef::Player(P1)),
        cost: Some(finks),
        accept: true,
    };
    tap_for_mana(&mut state, altar);
    settle(&mut state, &answers);
    assert!(is_offer(&state), "offered after one cycle");
    (state, finks)
}

/// P0's floating mana and life, and P1's life.
fn finks_totals(state: &GameState) -> (i32, i32, i32) {
    (
        state.players[0].mana_pool.total() as i32,
        state.players[0].life,
        state.players[1].life,
    )
}

/// CR 400.7: a take of the Finks loop delivers the events of its first and last repetitions. Each
/// repetition's four counter events name the Finks that entered in that same repetition, and the
/// two repetitions' Finks differ.
fn assert_counters_name_their_own_finks(events: &[GameEvent], state: &GameState, finks: ObjectId) {
    let mut named = Vec::new();
    for repetition in repetitions(events) {
        let entries: Vec<_> = repetition
            .iter()
            .filter_map(|event| match event {
                GameEvent::ZoneChanged {
                    object_id,
                    to: Zone::Battlefield,
                    record,
                    ..
                } if *object_id == finks => record.entered_incarnation,
                _ => None,
            })
            .collect();
        let counters: Vec<_> = repetition
            .iter()
            .map(|event| serde_json::to_value(event).expect("an event serializes"))
            .filter(|event| event["type"] == "CounterAdded" || event["type"] == "CounterRemoved")
            .collect();
        if counters.is_empty() {
            continue;
        }
        let [entry] = entries[..] else {
            panic!("the Finks enters once a repetition, got {entries:?}");
        };
        for event in &counters {
            let data = &event["data"];
            assert_eq!(data["object_id"], finks.0, "only the Finks: {event}");
            assert_eq!(data["count"], 1);
            assert_eq!(
                data["battlefield_incarnation"], entry,
                "the entry of its own repetition: {event}"
            );
        }
        let of = |kind: &str| {
            counters
                .iter()
                .filter(|event| event["type"] == kind)
                .count()
        };
        assert_eq!((of("CounterAdded"), of("CounterRemoved")), (2, 2));
        named.push(entry);
    }
    let [first, last] = named[..] else {
        panic!("two repetitions are delivered, got {named:?}");
    };
    assert_ne!(first, last, "two different Finks");
    assert_eq!(last, state.objects[&finks].incarnation);
    let delivered = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::CounterAdded { .. } | GameEvent::CounterRemoved { .. }
            )
        })
        .count();
    assert_eq!(delivered, 8, "every counter event belongs to a repetition");
}

/// CR 733.2c: an accepted take of 8 performs three repetitions and applies five.
#[test]
fn a_taken_loops_counter_events_name_the_finks_of_their_own_repetition() {
    let (mut state, finks) = finks_offer();
    let (mana, life, opposing) = finks_totals(&state);
    engine::game::perf_counters::reset_take_cost();
    let events = take_recorded(&mut state, 8).events;
    let records = engine::game::perf_counters::take_cost_records();
    let [record] = records.as_slice() else {
        panic!("one take, got {}", records.len());
    };
    assert_eq!(
        (record.count, record.delivered, record.applied),
        (8, 8, 5),
        "five repetitions are applied without being performed"
    );
    assert_eq!(finks_totals(&state), (mana + 8, life + 16, opposing - 16));
    assert_counters_name_their_own_finks(&events, &state, finks);
}

/// CR 733.2b + CR 733.2c: P1, who can activate Relic of Progenitus, shortens a take of 9 to 8. The
/// engine performed the loop to that place to check the answer, and the take publishes that run's
/// recorded events instead of performing again. The run's damage count comes with it.
#[test]
fn a_shortened_loops_counter_events_name_the_finks_of_their_own_repetition() {
    let (mut state, finks) = finks_offer();
    crate::loop_shortcut::arm_responders(&mut state);
    let (mana, life, opposing) = finks_totals(&state);
    let dealt = |state: &GameState| u32::try_from(200 - state.players[1].life).expect("no gain");
    let before = dealt(&state);
    assert_eq!(damage_rows(&state), [(P0, "All Will Be One", before)]);
    act(
        &mut state,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(9),
            template: None,
        },
    );
    let WaitingFor::RespondToShortcut {
        player,
        remaining_players,
        ..
    } = &state.waiting_for
    else {
        panic!("P1 is asked, got {:?}", state.waiting_for);
    };
    assert_eq!((*player, remaining_players.len()), (P1, 0));

    engine::game::perf_counters::reset_take_cost();
    let events = apply(
        &mut state,
        P1,
        GameAction::RespondToShortcut {
            response: ShortcutResponse::Shorten { at_iteration: 8 },
        },
    )
    .expect("P1 may act after the eighth repetition")
    .events;
    let records = engine::game::perf_counters::take_cost_records();
    let [record] = records.as_slice() else {
        panic!("one take, got {}", records.len());
    };
    assert_eq!((record.count, record.delivered, record.applied), (8, 8, 0));
    assert!(
        record.cycles.is_empty(),
        "the take adopts the run already performed: {record:?}"
    );
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P1 });
    assert_eq!(finks_totals(&state), (mana + 8, life + 16, opposing - 16));
    assert_eq!(dealt(&state), before + 16);
    assert_eq!(damage_rows(&state), [(P0, "All Will Be One", before + 16)]);
    assert_counters_name_their_own_finks(&events, &state, finks);
}
