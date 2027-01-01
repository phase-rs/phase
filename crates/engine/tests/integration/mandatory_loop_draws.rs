//! CR 104.4b + CR 733.4: a loop of mandatory actions is a draw, whether the players pass
//! through it or take the auto-pass shortcut over it (CR 733.1), and even when each cycle
//! only re-mints identities, discloses a card, or asks a choice with one legal option. A
//! loop holding an optional action — a "may" answered or remembered, a remembered optional
//! replacement, or a choice one of whose options ends it — is not; one holding an out or a
//! choice every option of which continues it is offered.

use engine::game::object_reads::Reader;
use std::collections::{BTreeMap, BTreeSet};

use engine::ai_support::{
    legal_actions, legal_actions_for_viewer, legal_actions_full, LegalActionsFull,
};
use engine::analysis::decision_template::IterationCount;
use engine::analysis::loop_check::{CountedTake, ShortcutResponse, UnperformableCause, WinKind};
use engine::analysis::repetition_delta::{
    arm_group_refusal, condition_one_equal_for_tests, grouped_rebase_for_tests, slice_between,
    take_forced_group_refusal, RepetitionSlice,
};
use engine::analysis::resource::{
    functioning_comparator_seats_for_tests, ObjectGrowthVerdict, PeriodSignature, ResourceAxis,
    SignatureScope,
};
use engine::game::derived_views::{derive_filtered_views, derive_views, UnboundedFamily};
use engine::game::engine::{apply, EngineError};
use engine::game::game_object::{AttachTarget, GameObject};
use engine::game::interaction::{
    bind_interaction_authority, derive_viewer_interaction, resolve_interaction_response,
};
use engine::game::perf_counters::{
    self, arm_repetition_capture, play_trace_counters, take_repetition_captures, RepetitionCapture,
};
use engine::game::period_batch::BatchRefusal;
use engine::game::period_confirm::{
    confirm_for_tests, mandatory_offered_count_for_tests, mandatory_reading_for_tests, OfferRefusal,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_events_for_viewer, filter_state_for_viewer};
use engine::game::NamingCause;
use engine::types::ability::{ChosenAttribute, ResolvedAbility, TargetRef};
use engine::types::actions::{GameAction, PriorityYieldOp, ReplacementAutoChoice};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_record::{DamageCount, FinishedGame};
use engine::types::game_state::{
    ActionResult, AutoMayChoice, AutoPassRequest, CastPaymentMode, GameEnd, GameEndCause, GameRng,
    GameState, LoopDecision, LoopDetectionMode, MayTriggerAutoChoiceScope, PersistedGameState,
    PriorityPassingMode, RandomDraw, StackEntryKind, WaitingFor, YieldScope,
};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::{
    InteractionAvailability, InteractionOpportunityResponse, InteractionResponse,
    InteractionResponseSpec, InteractionSessionId, InteractionShortcutCountSpec,
    InteractionShortcutDecision, InteractionSubmission, ViewerInteraction,
};
use engine::types::log::GameLogEntry;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::{PlayerCounterKind, PlayerId};
use engine::types::resolved_commands::{ResolvedRulesCommand, ResolvedZoneRecordEdit};
use engine::types::zones::Zone;
use rand::Rng;

use crate::fantastic_four_bounded_loop::MAX_SHORTCUT_CYCLES_MIRROR;
use crate::support::shared_card_db;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Drive {
    Pass,
    UntilTurnBoundary,
    UntilStackEmpty,
    /// P0 stands on UntilStackEmpty and P1 passes.
    P0UntilStackEmpty,
    /// Both players pass until the turn boundary, and P1 yields to each of P0's triggers as
    /// it reaches the top of the stack, so one action drives many cycles.
    FullYields,
}

/// How P0 answers Leonin Snarecaster's "may": at every prompt, or once, remembered.
#[derive(Clone, Copy, Debug)]
enum May {
    Prompted { accept: bool },
    Remembered { accept: bool },
}

/// Which option P0 takes at a target or card choice among several.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Pick {
    #[default]
    First,
    /// The option after the one the previous choice took, by position.
    Alternate,
    /// The option with this name.
    Named(&'static str),
}

impl Pick {
    /// The position of the option this pick takes among `names`, at the run's `made`th choice.
    fn index(self, names: &[String], made: usize) -> usize {
        match self {
            Pick::First => 0,
            Pick::Alternate => made % names.len(),
            Pick::Named(name) => names
                .iter()
                .position(|option| option == name)
                .expect("the named option is offered"),
        }
    }
}

const EVERY_DRIVE: [Drive; 3] = [
    Drive::Pass,
    Drive::UntilTurnBoundary,
    Drive::UntilStackEmpty,
];

#[derive(Clone, Copy, Debug, Default)]
struct Board {
    /// This many Brain Maggots on P0's battlefield, and a Lightning Bolt in P1's hand.
    maggots: usize,
    /// A Murder in P1's hand.
    murder: bool,
    /// Oblivion Ring on P0's battlefield.
    oring: bool,
    /// How P0 answers a target or card choice among several.
    pick: Pick,
    /// Animate Dead targets Grizzly Bears instead of Worldgorger Dragon.
    bears: bool,
    /// P1 has a Mountain on the battlefield and a Lightning Bolt in hand.
    optional: bool,
    /// A Stifle in P1's hand.
    p1_stifle: bool,
    /// P1 selects Auto-pass after the kickoff spell is cast.
    p1_auto_pass: bool,
    /// Leonin Snarecaster on P0's battlefield.
    snarecaster: Option<May>,
    /// Gibbering Fiend on P0's battlefield and Battletide Alchemist on P1's, whose
    /// prevention P1 remembers at its first prompt.
    fiend: bool,
    /// Banisher Priest on P0's battlefield and this many Grizzly Bears on P1's.
    banisher: Option<usize>,
    /// P0 has a Mountain on the battlefield and a Lightning Bolt in hand.
    p0_out: bool,
    /// Marauding Raptor on P0's battlefield and Polyraptor cast from P0's hand, in place of
    /// Worldgorger Dragon and Animate Dead.
    raptor: bool,
    /// Soul Warden on this player's battlefield.
    soul_warden: Option<PlayerId>,
    /// Animate Dead returns Grizzly Bears, P0 casts Worldgorger Dragon, which exiles both, and on
    /// P1's turn P1 casts Murder on the Dragon, so the loop runs on P1's turn.
    opponents_turn: bool,
    /// With `opponents_turn`, the Lightning Bolts P1 casts at P0, holding priority, before Murder.
    opponents_bolts: usize,
    /// Prodigal Sorcerer on P1's battlefield.
    p1_sorcerer: bool,
    /// Lumberknot on P1's battlefield.
    lumberknot: bool,
    /// Real cards on P0's battlefield.
    p0_cards: &'static [&'static str],
    /// Real cards on P1's battlefield; Grief Tyrant enters with its four -1/-1 counters.
    p1_cards: &'static [&'static str],
    /// Real cards in P1's hand.
    p1_hand: &'static [&'static str],
    /// Creatures on P1's battlefield built from their verbatim Oracle text: name, power,
    /// toughness, text.
    p1_from_oracle: &'static [(&'static str, i32, i32, &'static str)],
    /// A textless P1 creature token of this toughness.
    p1_token: Option<i32>,
    /// Grizzly Bears on P1's battlefield.
    p1_bears: bool,
    /// Poison-Tip Archer on P1's battlefield.
    archer: bool,
    /// Rest in Peace on P0's battlefield.
    rest_in_peace: bool,
    /// This many Grizzly Bears on P0's battlefield.
    p0_bears: usize,
    /// Ichor Rats on P0's battlefield.
    ichor_rats: bool,
    /// The card whose trigger P0 orders to resolve first; otherwise Animate Dead's resolves last.
    first: Option<&'static str>,
    /// Wood Elves on P0's battlefield, and this many Swamps, no Forest, in P0's library.
    wood_elves: Option<usize>,
    /// This player answers each of their library searches by finding no card.
    finds_nothing: Option<PlayerId>,
    /// Impact Tremors on P0's battlefield.
    tremors: bool,
    /// The affected player remembers the first replacement order asked, in prompt order.
    remember_order: bool,
    /// Dee Kay, Finder of the Lost on this player's battlefield.
    dee_kay: Option<PlayerId>,
    /// Earth-Cult Elemental on P0's battlefield.
    earth_cult: bool,
    /// The game's random seed, in place of the scenario's.
    seed: Option<u64>,
    /// Poison counters P0 starts with.
    p0_poison: u32,
    /// P1's library: this many cards, named in turn from the list.
    p1_library: (usize, &'static [&'static str]),
    /// The life P1 starts with.
    p1_life: i32,
    /// The life P0 starts with.
    p0_life: i32,
    /// Synthetic prevention-shield creature on P0's battlefield; not a printed-card witness.
    synthetic_shield: bool,
    /// Gibbering Fiend on P0's battlefield and Shieldmate's Blessing cast at P1 before kickoff.
    finite_prevention: bool,
    /// Two Shocks P0 casts at P1 before kickoff, so the turn's damage journal holds two real
    /// rows when the loop begins.
    shocks: bool,
    /// The seats in the game.
    seats: u8,
    /// Loop detection starts once this many actions have been played, so the asks of a loop that
    /// has not come round often enough are not made.
    detect_from: usize,
}

#[derive(Debug, PartialEq)]
enum Terminal {
    GameOver(Option<PlayerId>),
    SettledOnEmptyStack,
    BeatsExhausted,
    Offer {
        predicted_winner: Option<PlayerId>,
        mandatory: bool,
    },
    OtherPrompt(String),
}

struct Run {
    terminal: Terminal,
    runner: GameRunner,
    target: ObjectId,
    /// Times the watched card entered the battlefield, at the end and at half time.
    entries: usize,
    /// Times a token entered the battlefield.
    token_entries: usize,
    entries_at_half: usize,
    /// The most entries one action produced.
    max_entries_per_action: usize,
    reveals: usize,
    reveals_at_half: usize,
    /// Times each prompt other than priority was answered.
    prompts: BTreeMap<&'static str, usize>,
    /// Priority beats at which P0's Mountain stood untapped on the battlefield.
    out_beats: usize,
    /// The most floating damage replacements ever present at a sampled beat.
    max_shields: usize,
    /// Each action's acting player, whether it ordered triggers, and the confirm replays it ran.
    replays: Vec<(Option<PlayerId>, bool, u64)>,
}

impl Run {
    fn prompted(&self, prompt: &str) -> usize {
        self.prompts.get(prompt).copied().unwrap_or(0)
    }

    fn state(&self) -> &GameState {
        self.runner.state()
    }

    /// The permanents named `name` on the battlefield.
    fn on_battlefield(&self, name: &str) -> Vec<&GameObject> {
        let state = self.state();
        state
            .battlefield
            .iter()
            .filter_map(|id| state.objects.get(id))
            .filter(|object| object.name == name)
            .collect()
    }

    /// The `counter`s on the permanent named `name`.
    fn counters_on(&self, name: &str, counter: CounterType) -> u32 {
        self.on_battlefield(name)
            .first()
            .and_then(|object| object.counters(Reader::Outside).get(&counter).copied())
            .unwrap_or(0)
    }

    fn poison(&self, player: PlayerId) -> u32 {
        self.state().players[player.0 as usize].poison_counters
    }

    fn life(&self, player: PlayerId) -> i32 {
        self.state().players[player.0 as usize].life
    }
}

/// The objects a board's drive answers prompts about.
struct Built {
    runner: GameRunner,
    /// The card whose entries are counted: the reanimation target, or Polyraptor.
    watched: ObjectId,
    animate: Option<ObjectId>,
    p0_mountain: Option<ObjectId>,
}

/// Builds `board` and casts its kickoff spell: Animate Dead on Worldgorger Dragon (or Grizzly
/// Bears), or Polyraptor.
fn build(board: Board, mode: LoopDetectionMode) -> Option<Built> {
    let db = shared_card_db()?;
    let mut scenario = match board.seats {
        2 => GameScenario::new(),
        seats => GameScenario::new_n_player(seats, 42),
    };
    scenario.at_phase(Phase::PreCombatMain);
    let kickoff = if board.raptor {
        scenario.add_real_card(P0, "Marauding Raptor", Zone::Battlefield, db);
        let polyraptor = scenario.add_real_card(P0, "Polyraptor", Zone::Hand, db);
        let mut pool = vec![
            ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
        ];
        pool.extend((0..6).map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![])));
        scenario.with_mana_pool(P0, pool);
        (polyraptor, false)
    } else {
        let target_name = if board.bears || board.opponents_turn {
            "Grizzly Bears"
        } else {
            "Worldgorger Dragon"
        };
        let target = scenario.add_real_card(P0, target_name, Zone::Graveyard, db);
        scenario.with_mana_pool(
            P0,
            (0..2)
                .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
                .collect(),
        );
        (target, true)
    };
    if board.maggots > 0 {
        for _ in 0..board.maggots {
            scenario.add_real_card(P0, "Brain Maggot", Zone::Battlefield, db);
        }
        scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    }
    if board.murder {
        scenario.add_real_card(P1, "Murder", Zone::Hand, db);
    }
    if board.oring {
        scenario.add_real_card(P0, "Oblivion Ring", Zone::Battlefield, db);
    }
    if board.optional {
        scenario.add_real_card(P1, "Mountain", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    }
    if board.p1_stifle {
        scenario.add_real_card(P1, "Stifle", Zone::Hand, db);
    }
    if board.snarecaster.is_some() {
        scenario.add_real_card(P0, "Leonin Snarecaster", Zone::Battlefield, db);
    }
    if board.fiend {
        scenario.add_real_card(P0, "Gibbering Fiend", Zone::Battlefield, db);
        scenario.add_real_card(P1, "Battletide Alchemist", Zone::Battlefield, db);
    }
    if board.tremors {
        scenario.add_real_card(P0, "Impact Tremors", Zone::Battlefield, db);
    }
    if board.synthetic_shield {
        // Explicitly synthetic, like `Test Counter Sink`: this target-free mandatory ETB
        // exercises shield multiplicity without claiming to model a printed card's choices.
        scenario
            .add_creature_from_oracle(
                P0,
                "Test Prevention Shield Creature",
                5,
                5,
                SYNTHETIC_SHIELD_CREATURE,
            )
            .id();
    }
    if let Some(bears) = board.banisher {
        scenario.add_real_card(P0, "Banisher Priest", Zone::Battlefield, db);
        for _ in 0..bears {
            scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        }
    }
    let p0_mountain = board.p0_out.then(|| {
        scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db)
    });
    if let Some(seat) = board.soul_warden {
        scenario.add_real_card(seat, "Soul Warden", Zone::Battlefield, db);
    }
    if let Some(seat) = board.dee_kay {
        scenario.add_creature_from_oracle(seat, "Dee Kay, Finder of the Lost", 1, 4, DEE_KAY);
    }
    if board.earth_cult {
        scenario.add_creature_from_oracle(P0, "Earth-Cult Elemental", 6, 6, EARTH_CULT);
    }
    let opponents_turn = board.opponents_turn.then(|| {
        let dragon = scenario.add_real_card(P0, "Worldgorger Dragon", Zone::Hand, db);
        let murder = scenario.add_real_card(P1, "Murder", Zone::Hand, db);
        let bolts: Vec<ObjectId> = (0..board.opponents_bolts)
            .map(|_| scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db))
            .collect();
        (dragon, murder, bolts)
    });
    if board.p1_sorcerer {
        scenario.add_real_card(P1, "Prodigal Sorcerer", Zone::Battlefield, db);
    }
    if board.lumberknot {
        scenario.add_real_card(P1, "Lumberknot", Zone::Battlefield, db);
    }
    for (seat, cards) in [(P0, board.p0_cards), (P1, board.p1_cards)] {
        for &name in cards {
            scenario.add_real_card(seat, name, Zone::Battlefield, db);
        }
    }
    for &name in board.p1_hand {
        scenario.add_real_card(P1, name, Zone::Hand, db);
    }
    for &(name, power, toughness, text) in board.p1_from_oracle {
        scenario.add_creature_from_oracle(P1, name, power, toughness, text);
    }
    let token = board
        .p1_token
        .map(|toughness| scenario.add_creature(P1, "Token", 4, toughness).id());
    if board.p1_bears {
        scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    }
    if board.archer {
        scenario.add_real_card(P1, "Poison-Tip Archer", Zone::Battlefield, db);
    }
    if board.ichor_rats {
        scenario.add_real_card(P0, "Ichor Rats", Zone::Battlefield, db);
    }
    if board.rest_in_peace {
        scenario.add_real_card(P0, "Rest in Peace", Zone::Battlefield, db);
    }
    for _ in 0..board.p0_bears {
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    }
    if board.wood_elves.is_some() {
        scenario.add_real_card(P0, "Wood Elves", Zone::Battlefield, db);
    }
    let blessing = board.finite_prevention.then(|| {
        scenario.add_real_card(P0, "Gibbering Fiend", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Shieldmate's Blessing", Zone::Hand, db)
    });
    for _ in 0..board.wood_elves.unwrap_or(10) {
        scenario.add_real_card(P0, "Swamp", Zone::Library, db);
    }
    let (p1_cards, p1_names) = board.p1_library;
    for &name in p1_names.iter().cycle().take(p1_cards) {
        scenario.add_real_card(P1, name, Zone::Library, db);
    }
    // Created after the board's cards, so a return lists Animate Dead's enters trigger last.
    let animate = kickoff
        .1
        .then(|| scenario.add_real_card(P0, "Animate Dead", Zone::Hand, db));
    let shocks: Vec<ObjectId> = (0..if board.shocks { 2 } else { 0 })
        .map(|_| scenario.add_real_card(P0, "Shock", Zone::Hand, db))
        .collect();
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = mode;
    runner.state_mut().players[0].poison_counters = board.p0_poison;
    runner.state_mut().players[0].life = board.p0_life;
    runner.state_mut().players[1].life = board.p1_life;
    if let Some(seed) = board.seed {
        runner.state_mut().rng = GameRng::seed_from_u64(seed);
    }
    for shock in shocks {
        add_mana(&mut runner, P0, &[ManaType::Red]);
        drop(runner.cast(shock).target_player(P1).commit());
        settle(&mut runner, |state| holds_priority(state, P0));
    }
    // CR 111.7: a token that dies ceases to exist, leaving no card for Animate Dead to enchant.
    if let Some(token) = token {
        runner
            .state_mut()
            .objects
            .get_mut(&token)
            .expect("the token is on the battlefield")
            .is_token = true;
    }
    // CR 614.1c: Grief Tyrant enters with the four -1/-1 counters its replacement puts on it.
    let tyrants: Vec<ObjectId> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].name == "Grief Tyrant")
        .collect();
    for tyrant in tyrants {
        runner
            .state_mut()
            .objects
            .get_mut(&tyrant)
            .expect("Grief Tyrant is on the battlefield")
            .counters_mut(Reader::Outside)
            .insert(CounterType::Minus1Minus1, 4);
    }
    if let Some(blessing) = blessing {
        add_mana(&mut runner, P0, &[ManaType::White]);
        drop(runner.cast(blessing).target_player(P1).commit());
        settle(&mut runner, |state| holds_priority(state, P0));
    }
    let mut watched = kickoff.0;
    match animate {
        Some(animate) => drop(runner.cast(animate).target_object(watched).commit()),
        None => drop(runner.cast(watched).commit()),
    }
    if let Some((dragon, murder, bolts)) = opponents_turn {
        settle(&mut runner, |state| holds_priority(state, P0));
        add_mana(&mut runner, P0, &[ManaType::Red; 3]);
        add_mana(&mut runner, P0, &[ManaType::Colorless; 3]);
        drop(runner.cast(dragon).commit());
        settle(&mut runner, |state| holds_priority(state, P0));
        settle(&mut runner, |state| {
            state.active_player == P1
                && state.phase == Phase::PreCombatMain
                && holds_priority(state, P1)
        });
        add_mana(&mut runner, P1, &[ManaType::Black; 2]);
        add_mana(&mut runner, P1, &[ManaType::Colorless]);
        for bolt in bolts {
            add_mana(&mut runner, P1, &[ManaType::Red]);
            drop(runner.cast(bolt).target_player(P0).commit());
        }
        drop(runner.cast(murder).target_object(dragon).commit());
        watched = dragon;
    }
    if board.p1_auto_pass {
        engine::game::engine::select_priority_passing_mode(
            runner.state_mut(),
            P1,
            PriorityPassingMode::AutoPass,
        )
        .expect("P1 may set its own mode");
    }
    Some(Built {
        runner,
        watched,
        animate,
        p0_mountain,
    })
}

/// Whether `player` holds priority on an empty stack.
fn holds_priority(state: &GameState, player: PlayerId) -> bool {
    state.stack.is_empty()
        && matches!(state.waiting_for, WaitingFor::Priority { player: holder } if holder == player)
}

/// Passes priority until `done` holds.
fn settle(runner: &mut GameRunner, done: impl Fn(&GameState) -> bool) {
    for _ in 0..200 {
        if done(runner.state()) {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("each player may pass priority");
    }
    panic!("the setup did not reach its frame");
}

fn add_mana(runner: &mut GameRunner, player: PlayerId, kinds: &[ManaType]) {
    for &kind in kinds {
        let _ = runner
            .state_mut()
            .add_mana_to_pool(player, ManaUnit::new(kind, ObjectId(0), false, vec![]));
    }
}

fn run(board: Board, mode: LoopDetectionMode, drive: Drive, beats: usize) -> Option<Run> {
    run_observed(board, mode, drive, beats, |_| {})
}

/// [`run`], showing `observe` every frame before it is answered.
fn run_observed(
    board: Board,
    mode: LoopDetectionMode,
    drive: Drive,
    beats: usize,
    mut observe: impl FnMut(&GameState),
) -> Option<Run> {
    Some(drive_built(
        build(board, mode)?,
        board,
        drive,
        beats,
        |state, _| observe(state),
    ))
}

/// Drives `built`, laid from `board`, for at most `beats` actions, showing `observe` every frame
/// before it is answered, with the result of the action that produced it (`None` at the first).
fn drive_built(
    built: Built,
    board: Board,
    drive: Drive,
    beats: usize,
    mut observe: impl FnMut(&GameState, Option<&ActionResult>),
) -> Run {
    let Built {
        mut runner,
        watched: target,
        animate,
        p0_mountain,
    } = built;

    let (mut entries, mut entries_at_half, mut reveals, mut reveals_at_half) = (0, 0, 0, 0);
    let mut token_entries = 0;
    let (mut max_entries_per_action, mut out_beats, mut remembered) = (0, 0, false);
    let mut max_shields = 0usize;
    let mut picks = 0;
    let mut prompts = BTreeMap::new();
    let mut replays = Vec::new();
    let mut terminal = Terminal::BeatsExhausted;
    let mut produced: Option<ActionResult> = None;
    let detection = runner.state().loop_detection;
    for beat in 0..beats {
        runner.state_mut().loop_detection = if beat < board.detect_from {
            LoopDetectionMode::Off
        } else {
            detection
        };
        if beat == beats / 2 {
            (entries_at_half, reveals_at_half) = (entries, reveals);
        }
        let state = runner.state();
        observe(state, produced.as_ref());
        let mut yield_first = None;
        max_shields = max_shields.max(
            state
                .pending_damage_replacements
                .iter()
                .filter(|shield| !shield.is_consumed)
                .count(),
        );
        if !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
            *prompts.entry(state.waiting_for.variant_name()).or_insert(0) += 1;
        }
        let action = match &state.waiting_for {
            WaitingFor::GameOver { winner } => {
                terminal = Terminal::GameOver(*winner);
                break;
            }
            WaitingFor::LoopShortcut {
                predicted_winner,
                certificate,
                ..
            } => {
                terminal = Terminal::Offer {
                    predicted_winner: *predicted_winner,
                    mandatory: certificate.mandatory,
                };
                break;
            }
            WaitingFor::Priority { .. } if state.stack.is_empty() => {
                terminal = Terminal::SettledOnEmptyStack;
                break;
            }
            WaitingFor::Priority { player } => {
                if p0_mountain.is_some_and(|mountain| {
                    let mountain = &state.objects[&mountain];
                    mountain.zone == Zone::Battlefield && !mountain.tapped
                }) {
                    out_beats += 1;
                }
                match drive {
                    Drive::Pass => GameAction::PassPriority,
                    Drive::UntilTurnBoundary => until_turn_boundary(),
                    Drive::UntilStackEmpty => until_stack_empty(),
                    Drive::P0UntilStackEmpty if *player == P0 => until_stack_empty(),
                    Drive::P0UntilStackEmpty => GameAction::PassPriority,
                    Drive::FullYields => {
                        yield_first = state.stack.back().and_then(|top| match &top.kind {
                            StackEntryKind::TriggeredAbility { source_id, .. }
                                if *player == P1
                                    && top.controller == P0
                                    && !state.is_priority_yielded(P1, top) =>
                            {
                                Some(*source_id)
                            }
                            _ => None,
                        });
                        until_turn_boundary()
                    }
                }
            }
            // The trigger listed last goes on the stack last and resolves first.
            WaitingFor::OrderTriggers { triggers, .. } => {
                let mut order: Vec<usize> = (0..triggers.len()).collect();
                order.sort_by_key(|&index| {
                    let source = triggers[index].source_id;
                    match board.first {
                        Some(name) => state.objects.get(&source).is_some_and(|o| o.name == name),
                        None => Some(source) != animate,
                    }
                });
                GameAction::OrderTriggers { order }
            }
            WaitingFor::RevealChoice { cards, .. } => {
                reveals += 1;
                let names: Vec<String> = cards
                    .iter()
                    .map(|card| state.objects[card].name.clone())
                    .collect();
                let card = cards[board.pick.index(&names, picks)];
                picks += 1;
                GameAction::SelectCards { cards: vec![card] }
            }
            WaitingFor::OptionalEffectChoice {
                may_trigger_key,
                same_card_may_trigger_choice_available,
                ..
            } => match board.snarecaster {
                Some(May::Remembered { accept }) if !remembered && may_trigger_key.is_some() => {
                    remembered = true;
                    GameAction::DecideOptionalEffectAndRemember {
                        choice: if accept {
                            AutoMayChoice::Accept
                        } else {
                            AutoMayChoice::Decline
                        },
                        scope: if *same_card_may_trigger_choice_available {
                            MayTriggerAutoChoiceScope::SameCard
                        } else {
                            MayTriggerAutoChoiceScope::ExactInstance
                        },
                    }
                }
                Some(May::Prompted { accept } | May::Remembered { accept }) => {
                    GameAction::DecideOptionalEffect { accept }
                }
                None => GameAction::DecideOptionalEffect { accept: false },
            },
            WaitingFor::ReplacementChoice {
                candidate_count, ..
            } if board.remember_order && !remembered => {
                remembered = true;
                GameAction::ChooseReplacementAndRemember {
                    choice: ReplacementAutoChoice::Order {
                        order: (0..*candidate_count).collect(),
                    },
                }
            }
            WaitingFor::ReplacementChoice { .. } if board.fiend && !remembered => {
                remembered = true;
                GameAction::ChooseReplacementAndRemember {
                    choice: ReplacementAutoChoice::Optional { index: 0 },
                }
            }
            WaitingFor::ReplacementChoice { .. } => GameAction::ChooseReplacement { index: 0 },
            WaitingFor::TriggerTargetSelection { selection, .. } if board.pick != Pick::First => {
                let targets = &selection.current_legal_targets;
                let names: Vec<String> = targets
                    .iter()
                    .map(|target| match target {
                        TargetRef::Object(id) => state.objects[id].name.clone(),
                        TargetRef::Player(player) => format!("{player:?}"),
                    })
                    .collect();
                let target = targets[board.pick.index(&names, picks)].clone();
                picks += 1;
                GameAction::ChooseTarget {
                    target: Some(target),
                }
            }
            WaitingFor::TriggerTargetSelection { .. } => engine::ai_support::legal_actions(state)
                .into_iter()
                .next()
                .expect("the trigger has a target"),
            WaitingFor::CopyRetarget { .. } => GameAction::KeepAllCopyTargets,
            // CR 701.23b: a search for cards of a stated quality need not find any.
            WaitingFor::SearchChoice { player, .. } if board.finds_nothing == Some(*player) => {
                GameAction::SelectCards { cards: vec![] }
            }
            other => {
                terminal = Terminal::OtherPrompt(format!("{other:?}"));
                break;
            }
        };
        if let Some(source_id) = yield_first {
            runner
                .act(GameAction::SetPriorityYield {
                    op: PriorityYieldOp::Add {
                        source_id,
                        scope: YieldScope::AllCopies,
                    },
                })
                .expect("P1 may yield to a trigger on the stack");
        }
        let acting = runner.state().waiting_for.acting_player();
        let ordered = matches!(action, GameAction::OrderTriggers { .. });
        let drives_before = play_trace_counters().confirm_drives;
        let result = runner.act(action).expect("every driven action is legal");
        replays.push((
            acting,
            ordered,
            play_trace_counters().confirm_drives - drives_before,
        ));
        let entered = result
            .events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    GameEvent::ZoneChanged { object_id, to: Zone::Battlefield, .. }
                        if *object_id == target
                )
            })
            .count();
        entries += entered;
        max_entries_per_action = max_entries_per_action.max(entered);
        token_entries += result
            .events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    GameEvent::ZoneChanged { to: Zone::Battlefield, record, .. } if record.is_token
                )
            })
            .count();
        produced = Some(result);
    }
    Run {
        terminal,
        runner,
        target,
        entries,
        token_entries,
        entries_at_half,
        max_entries_per_action,
        reveals,
        reveals_at_half,
        prompts,
        out_beats,
        max_shields,
        replays,
    }
}

fn until_turn_boundary() -> GameAction {
    GameAction::SetAutoPass {
        mode: AutoPassRequest::UntilTurnBoundary {
            until: Default::default(),
            first_pass: Default::default(),
        },
    }
}

fn until_stack_empty() -> GameAction {
    GameAction::SetAutoPass {
        mode: AutoPassRequest::UntilStackEmpty,
    }
}

const PLAIN: Board = Board {
    maggots: 0,
    murder: false,
    oring: false,
    pick: Pick::First,
    bears: false,
    optional: false,
    p1_stifle: false,
    p1_auto_pass: false,
    snarecaster: None,
    fiend: false,
    banisher: None,
    p0_out: false,
    raptor: false,
    soul_warden: None,
    opponents_turn: false,
    opponents_bolts: 0,
    p1_sorcerer: false,
    lumberknot: false,
    p0_cards: &[],
    p1_cards: &[],
    p1_hand: &[],
    p1_from_oracle: &[],
    p1_token: None,
    p1_bears: false,
    archer: false,
    ichor_rats: false,
    rest_in_peace: false,
    p0_bears: 0,
    first: None,
    wood_elves: None,
    finds_nothing: None,
    tremors: false,
    remember_order: false,
    dee_kay: None,
    earth_cult: false,
    seed: None,
    p0_poison: 0,
    p1_library: (10, &["Swamp"]),
    p1_life: 20,
    p0_life: 20,
    synthetic_shield: false,
    finite_prevention: false,
    shocks: false,
    seats: 2,
    detect_from: 0,
};

const ANCHOR: Board = Board {
    maggots: 1,
    first: Some("Brain Maggot"),
    ..PLAIN
};

/// Synthetic mechanism fixture for the comparator's multiplicity rule, not a printed card.
/// Its nearest printed card is Angel of Salvation, whose ETB targets and divides prevention
/// (CR 603.3d + CR 601.2c-d: triggers announce targets and division). The real Angel is NOT
/// exercised here.
const SYNTHETIC_SHIELD_CREATURE: &str =
    "When this creature enters, prevent the next 5 damage that would be dealt this turn.";

const SYNTHETIC_SHIELD: Board = Board {
    synthetic_shield: true,
    // CR 603.3b: this is the board default too — with Animate Dead's trigger first in
    // the order it resolves LAST, so the synthetic creature's trigger is listed last and
    // resolves first. The install itself does not depend on the order (CR 113.7a).
    first: Some("Test Prevention Shield Creature"),
    ..PLAIN
};

/// Worldgorger Dragon returned by Animate Dead repeats with no player choice, so under
/// Interactive loop detection the game is a draw on every drive.
#[test]
fn worldgorger_animate_dead_is_a_draw_on_every_drive() {
    for drive in EVERY_DRIVE {
        let Some(run) = run(PLAIN, LoopDetectionMode::Interactive, drive, 300) else {
            return;
        };
        assert_eq!(run.terminal, Terminal::GameOver(None), "{drive:?}");
        assert!(
            run.entries >= 1,
            "{drive:?}: reach: the Dragon re-entered, got {}",
            run.entries
        );
    }
}

/// CR 104.4b + CR 733.4: Thundermaw Hellkite ("When this creature enters, it deals 1 damage to
/// each creature with flying your opponents control. Tap those creatures.") leaves and returns
/// with everything Worldgorger Dragon ("When this creature enters, exile all other permanents you
/// control.") exiles, and with no opposing flyer it changes nothing, so the loop is still a draw.
#[test]
fn thundermaw_worldgorger_loop_is_drawn() {
    let board = Board {
        p0_cards: &["Thundermaw Hellkite"],
        ..PLAIN
    };
    // A few beats past where the draw lands, since each beat the cover refuses re-confirms the loop.
    let Some(run) = run(board, LoopDetectionMode::Interactive, Drive::Pass, 24) else {
        return;
    };
    assert_eq!(run.terminal, Terminal::GameOver(None));
    assert!(run.entries >= 1, "reach: the Dragon re-entered");
}

/// CR 104.4b + CR 733.4: Uruk-hai Berserker ("When this creature enters, the Ring tempts you."),
/// exiled and returned by Worldgorger Dragon under Animate Dead, tempts P0 every cycle, and with
/// nothing reading how often, the mandatory loop is a draw.
fn ring_tempting_loop_is_drawn(drive: Drive) {
    let board = Board {
        p0_cards: &["Uruk-hai Berserker"],
        ..PLAIN
    };
    let Some(run) = run(board, LoopDetectionMode::Interactive, drive, 40) else {
        return;
    };
    assert_eq!(run.terminal, Terminal::GameOver(None));
    assert!(run.entries >= 1, "reach: the Dragon re-entered");
    assert!(
        run.state().ring_tempt_count.get(&P0) >= Some(&1),
        "reach: the Ring tempted P0"
    );
}

#[test]
fn a_mandatory_loop_in_which_the_ring_tempts_is_a_draw_passing() {
    ring_tempting_loop_is_drawn(Drive::Pass);
}

#[test]
fn a_mandatory_loop_in_which_the_ring_tempts_is_a_draw_until_turn_boundary() {
    ring_tempting_loop_is_drawn(Drive::UntilTurnBoundary);
}

#[test]
fn a_mandatory_loop_in_which_the_ring_tempts_is_a_draw_until_stack_empty() {
    ring_tempting_loop_is_drawn(Drive::UntilStackEmpty);
}

/// CR 104.4b + CR 615.7: the synthetic creature's mandatory, target-free ETB appends one
/// identical amount shield to `pending_damage_replacements` every Worldgorger Dragon /
/// Animate Dead cycle. This mechanism test checks that the comparator's multiplicity rule
/// lets the mandatory loop draw despite the growing registry; it does not exercise real Angel.
#[test]
fn worldgorger_with_a_synthetic_prevention_shield_is_still_a_draw() {
    for drive in EVERY_DRIVE {
        let Some(run) = run(SYNTHETIC_SHIELD, LoopDetectionMode::Interactive, drive, 300) else {
            return;
        };
        assert_eq!(run.terminal, Terminal::GameOver(None), "{drive:?}");
        assert!(
            run.entries >= 2,
            "{drive:?}: reach: the Dragon entered at least twice, got {}",
            run.entries
        );
        assert!(
            run.max_shields >= 1,
            "{drive:?}: reach: the synthetic ETB resolved and its shield was live at a \
             sampled beat, got {}",
            run.max_shields
        );
    }
}

/// CR 615.7: the synthetic multiplicity mechanism — the registry grows by one by-value
/// identical, unconsumed, rider-less amount shield per cycle. With the detector off the board
/// does not end by itself, so this row is also the synthetic draw row's negative control.
#[test]
fn worldgorger_with_a_synthetic_prevention_shield_accumulates_identical_shields() {
    let Some(run) = run(SYNTHETIC_SHIELD, LoopDetectionMode::Off, Drive::Pass, 120) else {
        return;
    };
    assert_eq!(run.terminal, Terminal::BeatsExhausted);
    assert!(run.entries >= 3, "reach: {}", run.entries);
    assert!(
        run.max_shields >= 3,
        "reach: registry grew, got {}",
        run.max_shields
    );
    let shields = &run.state().pending_damage_replacements;
    assert!(!shields.is_empty(), "reach: the registry is non-empty");
    assert!(
        shields.iter().all(|def| def == &shields[0]),
        "each cycle installs a by-value identical shield"
    );
    assert!(
        shields.iter().all(|def| def.runtime_execute.is_none()),
        "the synthetic shield has no rider, so the arena is not in play"
    );
}

/// CR 615.7 + CR 104.4b: Shieldmate's Blessing absorbs only the first three Fiend ETBs.
/// Its remaining capacity is progress even while P1's life stays unchanged; the mandatory
/// Worldgorger / Animate Dead cycle eventually exhausts it and kills P1, rather than drawing.
#[test]
fn worldgorger_with_a_finite_player_prevention_shield_is_not_a_draw() {
    let board = Board {
        finite_prevention: true,
        first: Some("Gibbering Fiend"),
        ..PLAIN
    };
    for mode in [LoopDetectionMode::Off, LoopDetectionMode::Interactive] {
        for drive in EVERY_DRIVE {
            let result = run(board, mode, drive, 1800).expect("the integration fixture exists");
            assert_eq!(
                result.terminal,
                Terminal::GameOver(Some(P0)),
                "{mode:?}, {drive:?}: finite prevention must not turn a lethal loop into a draw"
            );
            if mode == LoopDetectionMode::Off {
                // CR 615.7: three prevented points, then twenty points of lethal damage.
                assert_eq!(
                    result.entries, 23,
                    "{drive:?}: the finite shield was exhausted"
                );
                assert_eq!(result.life(P1), 0, "{drive:?}: P1 naturally reached lethal");
            }
        }
    }
}

/// CR 603.3b + CR 733.4: Brain Maggot's forced reveal of P1's only nonland card repeats each
/// cycle with one legal option, and the saved order of Brain Maggot's and Animate Dead's
/// triggers is no decision, since the loop continues under either order; so the loop is a draw.
#[test]
fn worldgorger_with_a_forced_reveal_under_a_saved_order_is_a_draw() {
    for drive in EVERY_DRIVE {
        let Some(run) = run(ANCHOR, LoopDetectionMode::Interactive, drive, 120) else {
            return;
        };
        assert_eq!(run.terminal, Terminal::GameOver(None), "{drive:?}");
        assert!(
            run.reveals >= 2,
            "{drive:?}: reach: reveals were answered across cycles, got {}",
            run.reveals
        );
        assert_eq!(
            run.prompted("OrderTriggers"),
            1,
            "{drive:?}: reach: the trigger order was asked once and then saved"
        );
        assert!(
            run.entries >= 2,
            "{drive:?}: reach: the saved order applied after it was asked, got {}",
            run.entries
        );
    }
}

/// Loop detection Off keeps the game running on every drive.
#[test]
fn worldgorger_runs_on_with_loop_detection_off() {
    for (board, beats) in [(PLAIN, 300), (ANCHOR, 400)] {
        for drive in EVERY_DRIVE {
            let Some(run) = run(board, LoopDetectionMode::Off, drive, beats) else {
                return;
            };
            assert_eq!(run.terminal, Terminal::BeatsExhausted, "{drive:?}");
            assert!(
                run.entries > run.entries_at_half,
                "{drive:?}: reach: the Dragon keeps entering ({} at half, {} at the end)",
                run.entries_at_half,
                run.entries
            );
            if board.maggots > 0 {
                assert!(
                    run.reveals > run.reveals_at_half,
                    "{drive:?}: reach: the reveals keep coming ({} at half, {} at the end)",
                    run.reveals_at_half,
                    run.reveals
                );
            }
        }
    }
}

/// A position compared against its own sample trivially recurs; a finite reanimation
/// must settle rather than draw.
#[test]
fn a_finite_reanimation_settles_without_a_draw() {
    let board = Board {
        bears: true,
        ..PLAIN
    };
    let Some(run) = run(board, LoopDetectionMode::Interactive, Drive::Pass, 60) else {
        return;
    };
    assert_eq!(run.terminal, Terminal::SettledOnEmptyStack);
    let bears = run
        .runner
        .state()
        .objects
        .get(&run.target)
        .expect("Bears exist");
    assert_eq!(bears.zone, Zone::Battlefield, "reach: the Bears returned");
}

/// CR 104.4b + CR 733.5: "Loops that contain an optional action don't result in a draw." P1
/// can cast Lightning Bolt at any point and nobody is forced to, so P0 is offered a draw without
/// end; Off runs on.
#[test]
fn worldgorger_with_an_optional_action_is_not_a_draw() {
    let board = Board {
        optional: true,
        ..PLAIN
    };
    for drive in EVERY_DRIVE {
        let Some(run) = run(board, LoopDetectionMode::Interactive, drive, 300) else {
            return;
        };
        assert_out_offer(&run, &format!("{drive:?}"));
        // CR 733.2a: one repetition returns every permanent it moves, so it states no change.
        let signature = offered_signature(run.state()).expect("the draw states its signature");
        assert_eq!(signature.scope, SignatureScope::Unbounded, "{drive:?}");
        assert!(signature.period.delta.is_zero(), "{drive:?}: {signature:?}");
        assert!(
            signature.period.growth.is_zero(),
            "{drive:?}: {signature:?}"
        );
        let (_, preview, _) = crate::loop_period_remade_token_source::p0_shortcut(run.state());
        assert!(
            preview.is_empty(),
            "{drive:?}: a draw without end states no count"
        );
        // CR 400.7: every card the repetition moves comes back a new object, so none is changed.
        let period = crate::loop_period_remade_token_source::p0_period(run.state())
            .expect("the draw states its period");
        assert_eq!(period.entries, Some(Vec::new()), "{drive:?}");
        assert!(period.changes.is_empty(), "{drive:?}: {period:?}");
        assert_eq!(
            crate::loop_period_remade_token_source::names(&period.sources),
            ["Worldgorger Dragon", "Animate Dead"],
            "{drive:?}"
        );
        // CR 400.2: the Dragon is stated from the graveyard, a public zone.
        assert!(
            matches!(
                period.sources[0],
                engine::types::interaction::InteractionPresentationSurface::Object {
                    zone: Some(engine::types::interaction::InteractionZoneCode::Graveyard),
                    ..
                }
            ),
            "{drive:?}: {:?}",
            period.sources[0]
        );
    }
    for drive in EVERY_DRIVE {
        let Some(run) = run(board, LoopDetectionMode::Off, drive, 40) else {
            return;
        };
        assert_runs_on(&run, &format!("Off {drive:?}"));
    }
}

/// Asserts the run stopped at P0's offer of a draw without end, naming no winner and marking
/// nothing unbounded.
fn assert_out_offer(run: &Run, leg: &str) {
    assert_eq!(
        run.terminal,
        Terminal::Offer {
            predicted_winner: None,
            mandatory: false
        },
        "{leg}"
    );
    let state = run.state();
    match &state.waiting_for {
        WaitingFor::LoopShortcut {
            proposer,
            schema,
            certificate,
            ..
        } => {
            assert_eq!(*proposer, P0, "{leg}");
            assert_eq!(schema.iteration_count, IterationCount::WithoutEnd, "{leg}");
            assert!(certificate.unbounded.is_empty(), "{leg}");
        }
        other => panic!("{leg}: no offer: {other:?}"),
    }
    assert_eq!(
        legal_actions(state),
        vec![DECLARE_WITHOUT_END, GameAction::DeclineShortcut],
        "{leg}"
    );
    assert!(state.unbounded_resources.is_empty(), "{leg}");
}

/// CR 104.4b + CR 603.5: P0 answers Leonin Snarecaster's "may" every cycle beside P1's Bolt, so
/// the period holds an optional action and is offered as a finite proposal, not drawn.
#[test]
fn a_may_beside_an_out_is_offered() {
    let board = Board {
        optional: true,
        ..snarecaster(May::Prompted { accept: true })
    };
    for drive in EVERY_DRIVE {
        let leg = format!("{drive:?}");
        let Some(run) = run(board, LoopDetectionMode::Interactive, drive, 40) else {
            return;
        };
        assert_may_loop_offered(&run, P0, &leg);
        assert!(
            run.prompted("OptionalEffectChoice") >= 1,
            "{leg}: reach: the may was asked"
        );
    }
}

const MODES: [LoopDetectionMode; 2] = [LoopDetectionMode::Interactive, LoopDetectionMode::Off];

fn snarecaster(may: May) -> Board {
    Board {
        snarecaster: Some(may),
        ..PLAIN
    }
}

/// Asserts the run stopped at `proposer`'s offer of its may loop as a finite proposal with no
/// winner and no draw (CR 104.4b + CR 733.2a), and returns the offered board.
fn assert_may_offer<'a>(run: &'a Run, proposer: PlayerId, leg: &str) -> &'a GameState {
    assert_eq!(
        run.terminal,
        Terminal::Offer {
            predicted_winner: None,
            mandatory: false
        },
        "{leg}"
    );
    let state = run.state();
    match &state.waiting_for {
        WaitingFor::LoopShortcut {
            proposer: offered_by,
            schema,
            ..
        } => {
            assert_eq!(*offered_by, proposer, "{leg}");
            assert_eq!(
                (&schema.iteration_count, schema.repetition_bound),
                (
                    &IterationCount::Fixed(MAX_SHORTCUT_CYCLES_MIRROR),
                    engine::analysis::decision_template::RepetitionBound::Unmeasured
                ),
                "{leg}: no threshold bounds the period, so the count is the repetition budget"
            );
        }
        other => panic!("{leg}: no offer: {other:?}"),
    }
    state
}

/// [`assert_may_offer`], and a smaller count the proposer names (CR 733.2a) is performed and the
/// game goes on.
fn assert_may_loop_offered(run: &Run, proposer: PlayerId, leg: &str) -> Vec<GameEvent> {
    let offered = assert_may_offer(run, proposer, leg);
    let (proposed, _) = admitted(offered, proposer, declare(IterationCount::Fixed(3)), leg);
    let WaitingFor::RespondToShortcut { player, .. } = proposed.waiting_for else {
        panic!("{leg}: no response window: {:?}", proposed.waiting_for);
    };
    let (taken, events) = admitted(
        &proposed,
        player,
        GameAction::RespondToShortcut {
            response: ShortcutResponse::Accept,
        },
        leg,
    );
    assert_eq!(repetitions(&events), 3, "{leg}");
    assert!(
        matches!(taken.waiting_for, WaitingFor::Priority { .. }),
        "{leg}: the game goes on; {:?}",
        taken.waiting_for
    );
    events
}

/// The taps each repetition the take's record keeps performed.
fn taps_per_kept_repetition(events: &[GameEvent]) -> Vec<usize> {
    let mut taps = Vec::new();
    for event in events {
        match event {
            GameEvent::ShortcutRepetition { .. } => taps.push(0),
            GameEvent::PermanentTapped { .. } => {
                if let Some(last) = taps.last_mut() {
                    *last += 1;
                }
            }
            _ => {}
        }
    }
    taps
}

/// Asserts the loop ran its beats without being declared while the Dragon kept entering.
fn assert_runs_on(run: &Run, leg: &str) {
    assert_eq!(run.terminal, Terminal::BeatsExhausted, "{leg}");
    assert!(
        run.entries > run.entries_at_half && run.entries_at_half > 0,
        "{leg}: reach: the Dragon keeps entering ({} at half, {} at the end)",
        run.entries_at_half,
        run.entries
    );
}

/// CR 104.4b + CR 603.5: Leonin Snarecaster's "you may tap" is answered every cycle, so the
/// loop holds an optional action and is no draw, whichever way it is answered. Under Interactive
/// it is offered with the answer pinned (CR 733.2a), and a responder holding a game choice may
/// shorten it (CR 733.2b); Off runs on.
#[test]
fn a_may_answered_every_cycle_is_not_a_draw() {
    for accept in [true, false] {
        for mode in MODES {
            for drive in EVERY_DRIVE {
                let leg = format!("accept={accept} {mode:?} {drive:?}");
                let board = Board {
                    detect_from: 10,
                    ..snarecaster(May::Prompted { accept })
                };
                let Some(run) = run(board, mode, drive, 40) else {
                    return;
                };
                if mode == LoopDetectionMode::Off {
                    assert_runs_on(&run, &leg);
                    assert!(
                        run.prompted("OptionalEffectChoice") >= 2,
                        "{leg}: reach: the may was asked across cycles"
                    );
                    continue;
                }
                assert!(
                    run.prompted("OptionalEffectChoice") >= 1,
                    "{leg}: reach: the may was asked"
                );
                let taken = assert_may_loop_offered(&run, P0, &leg);
                assert_eq!(
                    taps_per_kept_repetition(&taken),
                    vec![usize::from(accept); 2],
                    "{leg}: CR 603.5: each repetition answers the may as pinned"
                );
                if drive != Drive::Pass {
                    continue;
                }
                let offered = run.state();
                let (proposed, _) = admitted(
                    &armed(offered),
                    P0,
                    declare(IterationCount::Fixed(MAX_SHORTCUT_CYCLES_MIRROR)),
                    &leg,
                );
                let (shortened, _) = admitted(&proposed, P1, shorten_at(0), &leg);
                assert!(
                    priority_to(&shortened, P1),
                    "{leg}: CR 733.2b: the shortener holds priority; {:?}",
                    shortened.waiting_for
                );
                if accept {
                    accepted_take(offered, 30, &leg);
                }
            }
        }
    }
}

#[test]
fn a_remembered_may_decline_under_off_is_not_a_draw() {
    remembered_answer_runs_on(false, LoopDetectionMode::Off);
}

#[test]
fn a_remembered_may_accept_under_interactive_is_not_a_draw() {
    remembered_answer_runs_on(true, LoopDetectionMode::Interactive);
}

#[test]
fn a_remembered_may_accept_under_off_is_not_a_draw() {
    remembered_answer_runs_on(true, LoopDetectionMode::Off);
}

/// CR 104.4b + CR 603.5: a "may" answered once and remembered is still answered every cycle,
/// so the loop holds an optional action and is no draw.
fn remembered_answer_runs_on(accept: bool, mode: LoopDetectionMode) {
    remembered_may_runs_on(&[(snarecaster(May::Remembered { accept }), mode, Drive::Pass)]);
}

/// The Interactive remembered-decline legs, one drive per test: each replays its period
/// at every beat.
#[test]
fn a_remembered_may_decline_passing_is_not_a_draw() {
    remembered_decline_runs_on(Drive::Pass);
}

#[test]
fn a_remembered_may_decline_until_stack_empty_is_not_a_draw() {
    remembered_decline_runs_on(Drive::UntilStackEmpty);
}

#[test]
fn a_remembered_may_decline_until_turn_boundary_is_not_a_draw() {
    remembered_decline_runs_on(Drive::UntilTurnBoundary);
}

fn remembered_decline_runs_on(drive: Drive) {
    let decline = snarecaster(May::Remembered { accept: false });
    remembered_may_runs_on(&[(decline, LoopDetectionMode::Interactive, drive)]);
}

fn remembered_may_runs_on(legs: &[(Board, LoopDetectionMode, Drive)]) {
    for &(board, mode, drive) in legs {
        let leg = format!("{:?} {mode:?} {drive:?}", board.snarecaster);
        let Some(run) = run(board, mode, drive, 40) else {
            return;
        };
        match mode {
            LoopDetectionMode::Off => assert_runs_on(&run, &leg),
            _ => {
                assert_may_loop_offered(&run, P0, &leg);
            }
        }
        assert_eq!(
            run.prompted("OptionalEffectChoice"),
            1,
            "{leg}: reach: the may was asked once and then remembered"
        );
    }
}

#[test]
fn a_remembered_optional_prevention_passing_is_not_a_draw() {
    remembered_prevention_runs_on(Drive::Pass);
}

#[test]
fn a_remembered_optional_prevention_until_turn_boundary_is_not_a_draw() {
    remembered_prevention_runs_on(Drive::UntilTurnBoundary);
}

#[test]
fn a_remembered_optional_prevention_until_stack_empty_is_not_a_draw() {
    remembered_prevention_runs_on(Drive::UntilStackEmpty);
}

/// CR 104.4b + CR 616.1e: Battletide Alchemist's prevention of Gibbering Fiend's damage,
/// remembered once, is chosen every cycle, so the loop is no draw.
fn remembered_prevention_runs_on(drive: Drive) {
    let board = Board {
        fiend: true,
        ..PLAIN
    };
    for mode in MODES {
        let leg = format!("{mode:?} {drive:?}");
        let Some(run) = run(board, mode, drive, 30) else {
            return;
        };
        match mode {
            LoopDetectionMode::Off => assert_runs_on(&run, &leg),
            _ => {
                assert_may_loop_offered(&run, P1, &leg);
            }
        }
        assert_eq!(
            run.prompted("ReplacementChoice"),
            1,
            "{leg}: reach: the prevention was asked once and then remembered"
        );
    }
}

/// Asserts that, under each of `picks`, every drive at `board` stops at P0's offer of a draw
/// without end after at least `choices` prompts of `prompt`, whose counted take is `take` (CR
/// 733.2c), and returns the runs.
fn offers_on_every_drive(
    board: Board,
    picks: &[Pick],
    prompt: &str,
    choices: usize,
    take: CountedTake,
) -> Option<Vec<Run>> {
    let mut runs = Vec::new();
    for &pick in picks {
        let board = Board { pick, ..board };
        for drive in EVERY_DRIVE {
            let leg = format!("{:?} {pick:?} {drive:?}", board.first);
            let run = run(board, LoopDetectionMode::Interactive, drive, 60)?;
            assert_out_offer(&run, &leg);
            assert!(
                run.prompted(prompt) >= choices,
                "{leg}: reach: {prompt} was answered {choices} times, prompts {:?}",
                run.prompts
            );
            match take {
                CountedTake::Unperformable(_) => assert_no_counted_take(run.state(), take, &leg),
                CountedTake::Performs => assert_eq!(counted_take(run.state()), take, "{leg}"),
            }
            runs.push(run);
        }
    }
    Some(runs)
}

/// [`offers_on_every_drive`], returning the first drive's run.
fn offered_on_every_drive(
    board: Board,
    picks: &[Pick],
    prompt: &str,
    choices: usize,
    take: CountedTake,
) -> Option<Run> {
    Some(offers_on_every_drive(board, picks, prompt, choices, take)?.remove(0))
}

const TWO_TARGETS: Board = Board {
    banisher: Some(2),
    ..PLAIN
};

const TREMORS_TWO_TARGETS: Board = Board {
    tremors: true,
    ..TWO_TARGETS
};

/// CR 601.2c + CR 733.2a: Banisher Priest's trigger chooses between two creatures each cycle,
/// and the loop continues whichever is exiled, so P0 is offered a draw without end, and every
/// player accepting it draws the game; Off runs on.
#[test]
fn a_target_chosen_every_cycle_is_offered() {
    let Some(offered) = offered_on_every_drive(
        TWO_TARGETS,
        &[Pick::First, Pick::Alternate],
        "TriggerTargetSelection",
        1,
        CountedTake::Unperformable(UnperformableCause::UncontainedChoice),
    ) else {
        return;
    };
    offer_accepted_is_a_draw(offered);
    for drive in EVERY_DRIVE {
        let Some(run) = run(TWO_TARGETS, LoopDetectionMode::Off, drive, 40) else {
            return;
        };
        assert_runs_on(&run, &format!("Off {drive:?}"));
    }
}

/// CR 601.2c + CR 733.2a: with Animate Dead's trigger first, the first cycle's one target choice
/// is the period read, and the loop continues whichever creature Banisher Priest exiles, so P0 is
/// offered a draw without end.
#[test]
fn a_target_chosen_every_cycle_after_animate_deads_trigger_is_offered() {
    let board = Board {
        first: Some("Animate Dead"),
        ..TWO_TARGETS
    };
    offered_on_every_drive(
        board,
        &[Pick::First, Pick::Alternate],
        "TriggerTargetSelection",
        1,
        CountedTake::Unperformable(UnperformableCause::UncontainedChoice),
    );
}

/// Declares the offer `offered` stopped at, and asserts every player accepting it draws the game.
fn offer_accepted_is_a_draw(mut offered: Run) {
    assert_out_offer(&offered, "accepted");
    offered.runner.act(DECLARE_WITHOUT_END).expect("declare");
    offered
        .runner
        .act(GameAction::RespondToShortcut {
            response: ShortcutResponse::Accept,
        })
        .expect("accept");
    assert_eq!(
        offered.state().waiting_for,
        WaitingFor::GameOver { winner: None }
    );
}

const TWO_CARDS: Board = Board {
    maggots: 1,
    murder: true,
    ..PLAIN
};

/// CR 608.2d + CR 733.2a: Brain Maggot's trigger makes P0 choose between P1's Lightning Bolt and
/// Murder each cycle, and the loop continues whichever is exiled, so P0 is offered a draw without
/// end, and every player accepting it draws the game; Off runs on.
#[test]
fn a_card_chosen_every_cycle_is_offered() {
    let Some(offered) = offered_on_every_drive(
        TWO_CARDS,
        &[Pick::First],
        "RevealChoice",
        2,
        CountedTake::Unperformable(UnperformableCause::UncontainedChoice),
    ) else {
        return;
    };
    offer_accepted_is_a_draw(offered);
    for drive in EVERY_DRIVE {
        let Some(run) = run(TWO_CARDS, LoopDetectionMode::Off, drive, 40) else {
            return;
        };
        assert_runs_on(&run, &format!("Off {drive:?}"));
    }
}

/// CR 608.2d + CR 733.2a: P0 choosing P1's Lightning Bolt and Murder in turn at Brain Maggot's
/// trigger each cycle is offered a draw without end, since the loop continues whichever is exiled.
#[test]
fn a_card_chosen_in_turn_every_cycle_is_offered() {
    offered_on_every_drive(
        TWO_CARDS,
        &[Pick::Alternate],
        "RevealChoice",
        2,
        CountedTake::Unperformable(UnperformableCause::UncontainedChoice),
    );
}

/// CR 104.4b + CR 601.2c: Oblivion Ring's trigger can target P0's own Animate Dead, which ends the
/// loop, so choosing its target each cycle holds an optional action even when P0 always exiles
/// P1's Grizzly Bears, and the loop is neither drawn nor offered.
#[test]
fn a_target_choice_that_can_end_the_loop_is_not_offered() {
    let board = Board {
        oring: true,
        p1_bears: true,
        pick: Pick::Named("Grizzly Bears"),
        detect_from: 20,
        ..PLAIN
    };
    for mode in MODES {
        for drive in EVERY_DRIVE {
            let leg = format!("{mode:?} {drive:?}");
            let Some(run) = run(board, mode, drive, 40) else {
                return;
            };
            assert_runs_on(&run, &leg);
            assert!(
                mode == LoopDetectionMode::Off
                    || run.replays.iter().any(|&(_, _, replays)| replays > 1),
                "{leg}: reach: the loop was asked"
            );
            assert!(
                run.prompted("TriggerTargetSelection") >= 2,
                "{leg}: reach: a target was chosen across cycles"
            );
        }
    }
}

/// CR 104.4b + CR 601.2c: Banisher Priest's trigger chooses among three creatures each cycle;
/// every choice continues the loop, but its choices are past the every-option proof's budget, so
/// the loop is not offered.
#[test]
fn a_choice_tree_past_the_budget_is_not_offered() {
    let board = Board {
        banisher: Some(3),
        detect_from: 24,
        ..PLAIN
    };
    // In measured runs a cycle was 11 beats, and each from the second on repeated the same proof
    // work: 45 beats hold four target choices and three of those cycles.
    let Some(run) = run(board, LoopDetectionMode::Interactive, Drive::Pass, 45) else {
        return;
    };
    assert_runs_on(&run, "Pass");
    assert!(
        run.prompted("TriggerTargetSelection") >= 4,
        "reach: a target was chosen across cycles"
    );
    assert!(
        run.replays.iter().any(|&(_, _, replays)| replays > 1),
        "reach: the every-option proof expanded the choices"
    );
}

/// CR 603.3b + CR 608.2d + CR 733.4: with Animate Dead's trigger resolving first, the period's
/// only decision is the saved trigger order, and under the other order Brain Maggot's choice
/// between two revealed cards continues the loop whichever is chosen, so the loop is a draw.
#[test]
fn worldgorger_choosing_between_two_revealed_cards_under_a_saved_order_is_a_draw() {
    let board = Board {
        first: Some("Animate Dead"),
        ..TWO_CARDS
    };
    for drive in [Drive::Pass, Drive::UntilTurnBoundary] {
        let Some(run) = run(board, LoopDetectionMode::Interactive, drive, 150) else {
            return;
        };
        assert_eq!(run.terminal, Terminal::GameOver(None), "{drive:?}");
        assert!(
            run.prompted("OrderTriggers") >= 1,
            "{drive:?}: reach: the triggers were ordered"
        );
    }
}

/// CR 603.3b + CR 733.5: Soul Warden's trigger beside the Dragon's is an ordering point under
/// which either order continues, so with P1's Bolt outside the loop P0 is offered a draw without
/// end, and every player accepting it draws the game; Off runs on.
#[test]
fn a_loop_whose_every_trigger_order_continues_beside_an_out_is_offered() {
    let board = Board {
        optional: true,
        soul_warden: Some(P0),
        ..PLAIN
    };
    for drive in EVERY_DRIVE {
        let leg = format!("{drive:?}");
        let Some(run) = run(board, LoopDetectionMode::Interactive, drive, 200) else {
            return;
        };
        assert_out_offer(&run, &leg);
        assert!(
            run.prompted("OrderTriggers") >= 1,
            "{leg}: reach: the triggers were ordered"
        );
    }
    let Some(mut offered) = run(board, LoopDetectionMode::Interactive, Drive::Pass, 200) else {
        return;
    };
    offered.runner.act(DECLARE_WITHOUT_END).expect("declare");
    offered
        .runner
        .act(GameAction::RespondToShortcut {
            response: ShortcutResponse::Accept,
        })
        .expect("accept");
    assert_eq!(
        offered.state().waiting_for,
        WaitingFor::GameOver { winner: None }
    );
    for drive in EVERY_DRIVE {
        let Some(run) = run(board, LoopDetectionMode::Off, drive, 40) else {
            return;
        };
        assert_runs_on(&run, &format!("Off {drive:?}"));
    }
}

/// CR 104.4b + CR 733.5: P0 can cast Lightning Bolt whenever its Mountain is back on the
/// battlefield, so the loop holds an out and is no draw, even judged from a position where
/// the Mountain is exiled: Interactive offers P0 a draw without end, Off runs on.
#[test]
fn an_out_held_within_the_period_is_not_a_draw() {
    let p0_out = Board {
        p0_out: true,
        ..PLAIN
    };
    let p1_out = Board {
        optional: true,
        ..PLAIN
    };
    for (board, modes) in [
        (p0_out, &MODES[..]),
        (p1_out, &[LoopDetectionMode::Off][..]),
    ] {
        for &mode in modes {
            for drive in EVERY_DRIVE {
                let leg = format!("p0_out={} {mode:?} {drive:?}", board.p0_out);
                let Some(run) = run(board, mode, drive, 40) else {
                    return;
                };
                if mode == LoopDetectionMode::Interactive {
                    assert_out_offer(&run, &leg);
                } else {
                    assert_runs_on(&run, &leg);
                }
                if board.p0_out {
                    assert!(
                        run.out_beats >= 1,
                        "{leg}: reach: P0's Mountain stood untapped at some priority"
                    );
                }
            }
        }
    }
}

/// CR 104.4b + CR 733.5: P1 holds Murder with three untapped Swamps, and Murder has a target
/// whenever Worldgorger Dragon is back on the battlefield, so the loop holds an out even read at a
/// frame where the Dragon is in the graveyard and P1's hand is hidden from P0: P0 is offered a
/// draw without end; Off runs on.
#[test]
fn an_opponents_out_legal_only_mid_period_is_offered() {
    let board = Board {
        murder: true,
        p1_cards: &["Swamp", "Swamp", "Swamp"],
        ..PLAIN
    };
    let murder_castable = |state: &GameState| {
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P1)
            && legal_actions(state).iter().any(|action| {
                matches!(action, GameAction::CastSpell { object_id, .. }
                    if state.objects[object_id].name == "Murder")
            })
    };
    for drive in EVERY_DRIVE {
        let leg = format!("{drive:?}");
        let mut castable = false;
        let Some(run) = run_observed(board, LoopDetectionMode::Interactive, drive, 80, |state| {
            castable |= murder_castable(state)
                && state.objects.values().any(|object| {
                    object.name == "Worldgorger Dragon" && object.zone == Zone::Battlefield
                });
        }) else {
            return;
        };
        assert_out_offer(&run, &leg);
        assert_eq!(
            run.state().objects[&run.target].zone,
            Zone::Graveyard,
            "{leg}: reach: the offer is read with the Dragon in the graveyard"
        );
        assert!(
            castable,
            "{leg}: reach: P1 could cast Murder while the Dragon was on the battlefield"
        );
        if run_off(board, drive, 60).is_none() {
            return;
        }
    }
}

/// CR 117.3d + CR 733.5: P1 holds Stifle with an untapped Island, so the loop holds an out
/// whether or not P1 stands on Auto-pass. On Auto-pass the engine passes P1's windows and P0 is
/// still offered a draw without end; on Standard P1 holds those windows.
#[test]
fn an_auto_pass_opponent_holding_stifle_is_passed_through_the_loop() {
    for p1_auto_pass in [true, false] {
        let board = Board {
            p1_stifle: true,
            p1_auto_pass,
            p1_cards: &["Island"],
            ..PLAIN
        };
        let leg = format!("p1_auto_pass={p1_auto_pass}");
        let (mut p1_frames, mut castable) = (0, false);
        let Some(run) = run_observed(
            board,
            LoopDetectionMode::Interactive,
            Drive::Pass,
            80,
            |state| {
                if matches!(state.waiting_for, WaitingFor::Priority { player } if player == P1) {
                    p1_frames += 1;
                    castable |= legal_actions(state).iter().any(|action| {
                        matches!(action, GameAction::CastSpell { object_id, .. }
                            if state.objects[object_id].name == "Stifle")
                    });
                }
            },
        ) else {
            return;
        };
        assert_out_offer(&run, &leg);
        if p1_auto_pass {
            assert_eq!(p1_frames, 0, "{leg}: P1 is never left a window");
            assert!(run.entries >= 1, "{leg}: reach: the Dragon re-entered");
            let state = run.state();
            assert!(
                state.players[1]
                    .hand
                    .iter()
                    .any(|id| state.objects[id].name == "Stifle"),
                "{leg}: Stifle is still in P1's hand"
            );
        } else {
            assert!(p1_frames >= 1, "{leg}: reach: P1 held priority");
            assert!(castable, "{leg}: reach: P1 could cast Stifle");
        }
    }
}

/// Off, with full yields one action drives many cycles, and the auto-pass backstop declares
/// none of these boards.
#[test]
fn full_yield_drives_run_on_with_loop_detection_off() {
    let fiend = Board {
        fiend: true,
        ..PLAIN
    };
    for (leg, board, beats, remembered) in [
        ("plain", PLAIN, 7, None),
        (
            "remembered decline",
            snarecaster(May::Remembered { accept: false }),
            11,
            Some("OptionalEffectChoice"),
        ),
        (
            "remembered accept",
            snarecaster(May::Remembered { accept: true }),
            11,
            Some("OptionalEffectChoice"),
        ),
        (
            "remembered prevention",
            fiend,
            11,
            Some("ReplacementChoice"),
        ),
    ] {
        let Some(run) = run(board, LoopDetectionMode::Off, Drive::FullYields, beats) else {
            return;
        };
        assert_eq!(run.terminal, Terminal::BeatsExhausted, "{leg}");
        assert!(
            run.max_entries_per_action >= 16,
            "{leg}: reach: one action returned the Dragon many times, got {}",
            run.max_entries_per_action
        );
        if let Some(prompt) = remembered {
            assert_eq!(
                run.prompted(prompt),
                1,
                "{leg}: reach: one remembered answer"
            );
        }
    }
}

/// Under Interactive, the capped auto-pass drive over a mandatory loop still draws.
#[test]
fn a_capped_auto_pass_drive_over_a_mandatory_loop_draws() {
    let Some((terminal, _, _)) = full_yield_drive_returns(PLAIN, 12, capped_reading) else {
        return;
    };
    assert_eq!(
        terminal,
        Terminal::GameOver(None),
        "control: the mandatory loop draws"
    );
}

/// CR 733.2a: under Interactive, the may loop's offer interrupts the capped auto-pass drive.
#[test]
fn a_capped_auto_pass_action_returns_after_a_remembered_accept() {
    capped_drive_is_offered(snarecaster(May::Remembered { accept: true }));
}

#[test]
fn a_capped_auto_pass_action_returns_after_a_remembered_decline() {
    capped_drive_is_offered(snarecaster(May::Remembered { accept: false }));
}

fn capped_drive_is_offered(board: Board) {
    let leg = format!("{:?}", board.snarecaster);
    let Some(run) = run(board, LoopDetectionMode::Interactive, Drive::FullYields, 12) else {
        return;
    };
    assert_may_offer(&run, P0, &leg);
    assert_eq!(
        run.prompted("OptionalEffectChoice"),
        1,
        "{leg}: reach: one remembered answer"
    );
}

fn capped_reading(run: Run) -> (Terminal, usize, usize) {
    let prompts = run.prompted("OptionalEffectChoice");
    (run.terminal, run.max_entries_per_action, prompts)
}

/// Runs an Interactive full-yield drive of `beats` and reads the run.
fn full_yield_drive_returns<T>(board: Board, beats: usize, read: fn(Run) -> T) -> Option<T> {
    run(
        board,
        LoopDetectionMode::Interactive,
        Drive::FullYields,
        beats,
    )
    .map(read)
}

/// CR 117.4 + CR 733.2a: a period confirmed on a frame where its holder stands on an auto-pass
/// is replayed one recorded pass at a time, so each triggered ability the replay resolves takes
/// a pass from both players, each its own action.
#[test]
fn a_standing_auto_pass_does_not_pass_inside_a_confirm_replay() {
    let before = play_trace_counters();
    let Some(run) = run(
        snarecaster(May::Remembered { accept: false }),
        LoopDetectionMode::Interactive,
        Drive::UntilTurnBoundary,
        12,
    ) else {
        return;
    };
    let counted = play_trace_counters().since(before);
    assert_eq!(run.terminal, Terminal::BeatsExhausted);
    assert!(
        counted.confirm_drives > 0 && counted.resolution_hooks_in_probe > 0,
        "reach: a replay resolved triggered abilities ({counted:?})"
    );
    assert!(
        2 * counted.resolution_hooks_in_probe <= counted.probe_entries,
        "a replayed action passed for its holder as well ({counted:?})"
    );
}

const RAPTOR: Board = Board {
    raptor: true,
    ..PLAIN
};

/// CR 104.4b + CR 733.4: Marauding Raptor deals 2 damage to each Polyraptor copy as it enters,
/// and the copy's enrage makes another; nothing in the loop is optional, so it is a draw on every
/// drive. Off declares nothing, and the battlefield keeps growing.
#[test]
fn a_mandatory_token_copy_loop_is_a_draw_on_every_drive() {
    for drive in [
        Drive::Pass,
        Drive::UntilTurnBoundary,
        Drive::UntilStackEmpty,
        Drive::P0UntilStackEmpty,
    ] {
        let Some(run) = run(RAPTOR, LoopDetectionMode::Interactive, drive, 60) else {
            return;
        };
        assert_eq!(run.terminal, Terminal::GameOver(None), "{drive:?}");
        assert!(
            run.on_battlefield("Polyraptor").len() >= 2,
            "{drive:?}: reach: a copy entered"
        );
    }
    let Some((terminal, polyraptors)) = full_yield_drive_returns(RAPTOR, 6, |run| {
        let polyraptors = run.on_battlefield("Polyraptor").len();
        (run.terminal, polyraptors)
    }) else {
        return;
    };
    assert_eq!(terminal, Terminal::GameOver(None), "FullYields");
    assert!(polyraptors >= 2, "FullYields: reach: a copy entered");
    for drive in EVERY_DRIVE {
        let Some(run) = run(RAPTOR, LoopDetectionMode::Off, drive, 60) else {
            return;
        };
        assert_eq!(run.terminal, Terminal::BeatsExhausted, "Off {drive:?}");
        assert!(
            run.on_battlefield("Polyraptor").len() >= 4,
            "Off {drive:?}: reach: the copies kept coming"
        );
    }
}

const LUMBERKNOT: Board = Board {
    lumberknot: true,
    ..PLAIN
};

/// CR 104.4b + CR 733.4: Lumberknot grows a +1/+1 counter at each Dragon death, and nothing in
/// the loop reads it, so the loop is still a draw.
#[test]
fn monotone_counter_growth_nothing_reads_is_a_draw() {
    for drive in EVERY_DRIVE {
        let Some(run) = run(LUMBERKNOT, LoopDetectionMode::Interactive, drive, 60) else {
            return;
        };
        assert_eq!(run.terminal, Terminal::GameOver(None), "{drive:?}");
        assert!(
            run.counters_on("Lumberknot", CounterType::Plus1Plus1) >= 1,
            "{drive:?}: reach: Lumberknot grew"
        );
        let Some(off) = run_off(LUMBERKNOT, drive, 60) else {
            return;
        };
        assert!(
            off.counters_on("Lumberknot", CounterType::Plus1Plus1) >= 2,
            "Off {drive:?}: reach: Lumberknot kept growing"
        );
    }
}

/// Runs `board` with loop detection Off and asserts it ran its beats with the Dragon still
/// entering.
fn run_off(board: Board, drive: Drive, beats: usize) -> Option<Run> {
    let run = run(board, LoopDetectionMode::Off, drive, beats)?;
    assert_runs_on(&run, &format!("Off {drive:?}"));
    Some(run)
}

/// The most `counter`s any permanent named `name` held at one frame.
fn most_counters(seen: &mut u32, state: &GameState, name: &str, counter: CounterType) {
    for id in &state.battlefield {
        let object = &state.objects[id];
        if object.name == name {
            *seen = (*seen).max(
                object
                    .counters(Reader::Outside)
                    .get(&counter)
                    .copied()
                    .unwrap_or(0),
            );
        }
    }
}

const SNUFFERS_BESIDE_A_TOKEN: Board = Board {
    p0_cards: &["Soul Snuffers"],
    p1_token: Some(4),
    ..PLAIN
};

/// CR 704.5f + CR 704.5q + CR 111.7: Soul Snuffers' -1/-1 counter on P1's 4/4 token each cycle
/// keeps the loop from being drawn until the token dies and ceases to exist, after which the loop
/// recurs exactly and is drawn; Mazirek's +1/+1 counters on P1's creatures, at each sacrifice
/// Animate Dead makes, annihilate Grief Tyrant's -1/-1 counters, and the loop is drawn only once
/// that annihilation has run its course. One test per drive of `EVERY_DRIVE`.
fn counter_growth_is_not_drawn_early_on(drive: Drive) {
    // A drive added to `EVERY_DRIVE` needs its own test below.
    const _: () = assert!(EVERY_DRIVE.len() == 3);
    let annihilating = Board {
        p1_cards: &["Mazirek, Kraul Death Priest", "Grief Tyrant"],
        ..PLAIN
    };
    let mut shrunk_to = 0;
    let Some(shrunk) = run_observed(
        SNUFFERS_BESIDE_A_TOKEN,
        LoopDetectionMode::Interactive,
        drive,
        120,
        |state| most_counters(&mut shrunk_to, state, "Token", CounterType::Minus1Minus1),
    ) else {
        return;
    };
    assert_eq!(shrunk.terminal, Terminal::GameOver(None), "{drive:?}");
    assert!(
        shrunk.on_battlefield("Token").is_empty(),
        "{drive:?}: drawn while the token was shrinking"
    );
    assert!(
        shrunk_to >= 3,
        "{drive:?}: reach: the token held {shrunk_to} -1/-1 counters"
    );
    assert_eq!(
        shrunk.prompted("OrderTriggers"),
        1,
        "{drive:?}: reach: the order was asked once and then saved"
    );

    let Some(annihilated) = run(annihilating, LoopDetectionMode::Interactive, drive, 120) else {
        return;
    };
    assert_eq!(annihilated.terminal, Terminal::GameOver(None), "{drive:?}");
    assert!(
        annihilated.counters_on("Grief Tyrant", CounterType::Minus1Minus1) <= 1,
        "{drive:?}: declared before the annihilation ran its course"
    );
    assert!(
        annihilated.counters_on("Mazirek, Kraul Death Priest", CounterType::Plus1Plus1) >= 1,
        "{drive:?}: reach: Mazirek grew"
    );

    for board in [SNUFFERS_BESIDE_A_TOKEN, annihilating] {
        if run_off(board, drive, 60).is_none() {
            return;
        }
    }
}

#[test]
fn counter_growth_toward_a_state_based_action_is_not_a_draw_passing() {
    counter_growth_is_not_drawn_early_on(Drive::Pass);
}

#[test]
fn counter_growth_toward_a_state_based_action_is_not_a_draw_until_turn_boundary() {
    counter_growth_is_not_drawn_early_on(Drive::UntilTurnBoundary);
}

#[test]
fn counter_growth_toward_a_state_based_action_is_not_a_draw_until_stack_empty() {
    counter_growth_is_not_drawn_early_on(Drive::UntilStackEmpty);
}

/// CR 704.5g + CR 111.7: Chaos Maw deals 3 damage to P1's 4/12 token each cycle, so the loop is
/// not drawn while the damage grows toward lethal; once the token dies and ceases to exist the
/// loop recurs exactly and is drawn.
#[test]
fn damage_growing_toward_lethal_is_not_a_draw() {
    let board = Board {
        p0_cards: &["Chaos Maw"],
        p1_token: Some(12),
        ..PLAIN
    };
    for drive in EVERY_DRIVE {
        let mut damaged = 0;
        let Some(run) = run_observed(board, LoopDetectionMode::Interactive, drive, 120, |state| {
            for id in &state.battlefield {
                let object = &state.objects[id];
                if object.name == "Token" {
                    damaged = damaged.max(object.damage_marked(Reader::Outside));
                }
            }
        }) else {
            return;
        };
        assert_eq!(run.terminal, Terminal::GameOver(None), "{drive:?}");
        assert!(
            run.on_battlefield("Token").is_empty(),
            "{drive:?}: drawn while the damage was growing"
        );
        assert!(
            damaged >= 3,
            "{drive:?}: reach: the token had {damaged} damage marked"
        );
        if run_off(board, drive, 60).is_none() {
            return;
        }
    }
}

/// CR 104.4b + CR 122.1: Ezuri, Claw of Progress gives P0 an experience counter each time Grizzly
/// Bears returns, and nothing in the loop reads them (Ezuri's own reader is a beginning-of-combat
/// trigger the loop never reaches), so the loop is drawn, with or without P1's Soul Warden's net
/// progress beside it.
#[test]
fn a_player_counter_nothing_in_the_loop_reads_is_a_draw() {
    let experience = |run: &Run| {
        run.state().players[P0.0 as usize].player_counter(&PlayerCounterKind::Experience)
    };
    let zero = Board {
        p0_cards: &["Ezuri, Claw of Progress"],
        p0_bears: 1,
        detect_from: 10,
        ..PLAIN
    };
    let net = Board {
        soul_warden: Some(P1),
        ..zero
    };
    for (leg, board) in [("zero", zero), ("net", net)] {
        for drive in EVERY_DRIVE {
            let leg = format!("{leg} {drive:?}");
            let Some(run) = run(board, LoopDetectionMode::Interactive, drive, 120) else {
                return;
            };
            assert_eq!(run.terminal, Terminal::GameOver(None), "{leg}");
            assert!(
                experience(&run) >= 1,
                "{leg}: reach: P0 has {} experience counters",
                experience(&run)
            );
        }
        let half = run(board, LoopDetectionMode::Off, Drive::Pass, 30);
        let Some(off) = run_off(board, Drive::Pass, 60) else {
            return;
        };
        let half = half.expect("the card database loaded above");
        assert!(
            experience(&off) > experience(&half),
            "Off {leg}: reach: the experience counters keep growing"
        );
    }
}

/// CR 104.4b + CR 603.3b + CR 733.4: with Soul Warden, P0 orders Raptor's and Warden's triggers
/// each cycle, and the copies keep coming whichever resolves first, so the order is no decision
/// and the growth loop is a draw.
#[test]
fn a_mandatory_growth_loop_whose_every_trigger_order_continues_is_a_draw() {
    for first in ["Marauding Raptor", "Soul Warden"] {
        let board = Board {
            soul_warden: Some(P0),
            first: Some(first),
            ..RAPTOR
        };
        for drive in EVERY_DRIVE {
            let Some(run) = run(board, LoopDetectionMode::Interactive, drive, 60) else {
                return;
            };
            assert_eq!(run.terminal, Terminal::GameOver(None), "{first} {drive:?}");
            assert!(
                run.prompted("OrderTriggers") >= 1,
                "{first} {drive:?}: reach: the triggers were ordered"
            );
            assert!(
                run.on_battlefield("Polyraptor").len() >= 2,
                "{first} {drive:?}: reach: the copies kept coming"
            );
        }
        let Some(off) = run(board, LoopDetectionMode::Off, Drive::Pass, 60) else {
            return;
        };
        assert_eq!(off.terminal, Terminal::BeatsExhausted, "Off {first}");
        assert!(
            off.on_battlefield("Polyraptor").len() >= 3,
            "Off {first}: reach: the copies kept coming"
        );
    }
}

/// CR 104.4b: a window whose stack shrinks and then returns to its depth is still a drawn loop.
#[test]
fn a_shrinking_beat_inside_a_returning_window_is_still_drawn() {
    let Some(run) = run(LUMBERKNOT, LoopDetectionMode::Interactive, Drive::Pass, 60) else {
        return;
    };
    assert_eq!(run.terminal, Terminal::GameOver(None));
}

/// CR 733.2b: Poison-Tip Archer drains P0 at each Dragon death. With nothing P0 can do, P1 wins
/// before the drain ends; with a Bolt P0 can cast while its Mountain is back, the drain is
/// offered, and a counted take of it drives that many cycles (CR 733.2c).
#[test]
fn a_drain_with_an_out_outside_the_loop_is_offered_not_won() {
    let drain = Board {
        archer: true,
        ..PLAIN
    };
    let with_out = Board {
        p0_out: true,
        ..drain
    };
    for drive in EVERY_DRIVE {
        let Some(won) = run(drain, LoopDetectionMode::Interactive, drive, 60) else {
            return;
        };
        assert_eq!(won.terminal, Terminal::GameOver(Some(P1)), "{drive:?}");
        assert!(won.life(P0) > 0, "{drive:?}: won before the drain ended");

        let Some(offered) = run(with_out, LoopDetectionMode::Interactive, drive, 60) else {
            return;
        };
        assert_eq!(
            offered.terminal,
            Terminal::Offer {
                predicted_winner: Some(P1),
                mandatory: false
            },
            "{drive:?}"
        );
        let mut frame = offered.state().clone();
        let (proposer, _) = offer_seats(&frame);
        frame.waiting_for = WaitingFor::Priority { player: proposer };
        let confirmed: Vec<NamingCause> = confirm_for_tests(&frame)
            .into_iter()
            .filter(|(_, verdict)| verdict.is_ok())
            .map(|(span, _)| span.cause)
            .collect();
        assert!(
            !confirmed.is_empty()
                && confirmed
                    .iter()
                    .all(|cause| *cause == NamingCause::MandatoryRecurrence),
            "{drive:?}: CR 104.4b: the drain's spans hold no optional answer, so the offer is the \
             mandatory pass's breakable span, not a may loop: {confirmed:?}"
        );
        let leg = format!("{drive:?}");
        let state = &armed(offered.state());
        assert_eq!(counted_take(state), CountedTake::Performs, "{leg}");
        let (proposer, responder) = offer_seats(state);
        let (window, _) = admitted(state, proposer, declare(IterationCount::Fixed(3)), &leg);
        assert!(
            responds(&window, responder),
            "{leg}: {:?}",
            window.waiting_for
        );
        let (one_state, one) = admitted(&window, responder, shorten_at(1), &leg);
        let cycle = battlefield_entries(&one);
        let lost = state.players[0].life - one_state.players[0].life;
        assert!(
            cycle > 0 && lost > 0,
            "{leg}: reach: a cycle enters permanents and drains P0"
        );
        let (accepted_state, accepted) = admitted(
            &window,
            responder,
            GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            },
            &leg,
        );
        assert_eq!(repetitions(&accepted), 3, "{leg}");
        assert_eq!(
            state.players[0].life - accepted_state.players[0].life,
            3 * lost,
            "{leg}"
        );

        for board in [drain, with_out] {
            let Some(off) = run_off(board, drive, 60) else {
                return;
            };
            assert!(off.life(P0) < 20, "Off {drive:?}: reach: P0 was drained");
        }
    }
}

/// CR 603.3d + CR 601.2c: Banisher Priest's trigger chooses between two Grizzly Bears each cycle,
/// which the recorded period pins as a declared choice (CR 733.2a), while Impact Tremors drains P1
/// (CR 120.3a), so P0's winning loop is offered at the repetitions P1's life holds (CR 704.5a);
/// Off plays it to P1's loss.
#[test]
fn a_winning_loop_holding_a_target_choice_passing_is_offered() {
    winning_choice_loop_is_offered(TREMORS_TWO_TARGETS, Drive::Pass);
}

#[test]
fn a_winning_loop_holding_a_target_choice_until_turn_boundary_is_offered() {
    winning_choice_loop_is_offered(TREMORS_TWO_TARGETS, Drive::UntilTurnBoundary);
}

#[test]
fn a_winning_loop_holding_a_target_choice_until_stack_empty_is_offered() {
    winning_choice_loop_is_offered(TREMORS_TWO_TARGETS, Drive::UntilStackEmpty);
}

/// CR 733.5: P0's Bolt is an out beside the target choice, and the winning loop is still offered.
#[test]
fn a_winning_loop_holding_a_target_choice_beside_an_out_is_offered() {
    winning_choice_loop_is_offered(
        Board {
            p0_out: true,
            ..TREMORS_TWO_TARGETS
        },
        Drive::Pass,
    );
}

/// Asserts `drive` at `board` ends under Off in P0's win at P1's 0 life, and under Interactive at
/// an offer crowning P0 at P1's life, with no action ordering no triggers running more than the
/// mandatory pass's reading of its span and one confirm at each seat's priority.
fn winning_choice_loop_is_offered(board: Board, drive: Drive) {
    let leg = format!("p0_out={} {drive:?}", board.p0_out);
    let Some(off) = run(board, LoopDetectionMode::Off, drive, 400) else {
        return;
    };
    assert_eq!(off.terminal, Terminal::GameOver(Some(P0)), "Off {leg}");
    assert_eq!(off.life(P1), 0, "Off {leg}");
    let Some(played) = run(board, LoopDetectionMode::Interactive, drive, 400) else {
        return;
    };
    // CR 603.3b: a drive that takes every priority frame is offered at the one between a
    // repetition's two Tremors damages, which `UntilStackEmpty` passes through.
    let (count, life) = if matches!(drive, Drive::UntilStackEmpty) {
        (9, 18)
    } else {
        (10, 19)
    };
    assert_eq!(
        (
            &played.terminal,
            offer_schema(played.state()).0,
            played.life(P1)
        ),
        (
            &Terminal::Offer {
                predicted_winner: Some(P0),
                mandatory: false
            },
            IterationCount::Fixed(count),
            life
        ),
        "{leg}: CR 120.3a: each repetition's Dragon and Banisher Priest entries deal P1 2"
    );
    assert!(
        played
            .replays
            .iter()
            .map(|&(_, _, drives)| drives)
            .sum::<u64>()
            > 0,
        "{leg}: reach: the confirm drives ran"
    );
    assert!(
        played
            .replays
            .iter()
            .filter(|&&(_, ordered, _)| !ordered)
            .all(|&(_, _, drives)| drives <= 1 + played.state().players.len() as u64),
        "{leg}: an action ordering no triggers ran at most the mandatory pass's reading and one \
         confirm at each seat's priority: {:?}",
        played.replays
    );
}

/// CR 603.3b + CR 704.5a: against one Grizzly Bears, Banisher Priest's trigger has one target, so
/// the period holds only the trigger order, and P0 wins outright before the drain ends; Off plays
/// it to P1's 0 life.
#[test]
fn a_forced_winning_loop_passing_is_won_outright() {
    forced_winning_loop_is_won(Drive::Pass);
}

#[test]
fn a_forced_winning_loop_until_turn_boundary_is_won_outright() {
    forced_winning_loop_is_won(Drive::UntilTurnBoundary);
}

#[test]
fn a_forced_winning_loop_until_stack_empty_is_won_outright() {
    forced_winning_loop_is_won(Drive::UntilStackEmpty);
}

/// `(player, card, damage)` per card in the running count of the game, in its order.
pub(crate) fn damage_rows(state: &GameState) -> Vec<(PlayerId, &str, u32)> {
    let tally = state.damage_tally.get().as_ref();
    tally.map_or_else(Vec::new, |tally| {
        let rows = tally.cards.iter();
        rows.map(|row| (row.player, row.card.name.as_str(), row.damage))
            .collect()
    })
}

/// The result of the one finished game of `state`.
fn finished_game(state: &GameState) -> &FinishedGame {
    let record = state.game_record.get().as_ref().expect("the game ended");
    let [game] = record.finished.as_slice() else {
        panic!("one finished game, got {}", record.finished.len());
    };
    game
}

/// The winner's best card in `state`'s result, which counted every hit.
fn complete_headline(state: &GameState) -> (PlayerId, &str, u32) {
    let game = finished_game(state);
    assert_eq!(
        game.damage_count,
        DamageCount::Complete,
        "every repetition was counted"
    );
    let card = game.headline_card.as_ref().expect("the winner's best card");
    (card.player, card.card.name.as_str(), card.damage)
}

/// CR 104.2a + CR 106.4 + CR 119.3: each Worldgorger Dragon return makes P1's Carnival of Souls
/// ("Whenever a creature enters, you lose 1 life and add {B}.") cost P1 1 life and add {B} to P1's
/// pool, so P0 wins the forced loop and its ∞ mana badge is P1's.
#[test]
fn a_forced_win_marks_mana_for_the_player_whose_pool_it_raises() {
    let board = Board {
        p1_cards: &["Carnival of Souls"],
        ..PLAIN
    };
    for drive in EVERY_DRIVE {
        let Some(won) = run(board, LoopDetectionMode::Interactive, drive, 60) else {
            return;
        };
        assert_eq!(won.terminal, Terminal::GameOver(Some(P0)), "{drive:?}");
        assert!(won.life(P1) > 0, "{drive:?}: won before the drain ended");
        let mana = ResourceAxis::Mana(P1, ManaType::Black);
        assert_eq!(
            won.state().unbounded_resources,
            BTreeMap::from([(P0, BTreeSet::from([mana, ResourceAxis::Life(P1)]))]),
            "{drive:?}"
        );
        assert_eq!(
            won.state().unbounded_rising,
            BTreeMap::from([(P0, BTreeSet::from([mana]))]),
            "{drive:?}"
        );
        let badges: Vec<(PlayerId, UnboundedFamily)> = derive_views(won.state(), Some(P1))
            .unbounded_families
            .iter()
            .map(|badge| (badge.player, badge.family))
            .collect();
        assert_eq!(
            badges,
            [(P1, UnboundedFamily::Mana), (P1, UnboundedFamily::Life)],
            "{drive:?}"
        );
    }
}

fn forced_winning_loop_is_won(drive: Drive) {
    let board = Board {
        tremors: true,
        banisher: Some(1),
        ..PLAIN
    };
    let leg = format!("{drive:?}");
    let Some(won) = run(board, LoopDetectionMode::Interactive, drive, 250) else {
        return;
    };
    assert!(
        won.prompted("OrderTriggers") >= 1,
        "{leg}: reach: the triggers were ordered"
    );
    assert_eq!(won.terminal, Terminal::GameOver(Some(P0)), "{leg}");
    assert!(won.life(P1) > 0, "{leg}: won before the drain ended");
    let dealt = u32::try_from(20 - won.life(P1)).expect("P1 gains no life");
    assert!(dealt > 0, "{leg}: reach: the drain had begun");
    assert_eq!(
        damage_rows(won.state()),
        [(P0, "Impact Tremors", dealt)],
        "{leg}"
    );
    assert_eq!(
        finished_game(won.state()).damage_count,
        DamageCount::Partial,
        "{leg}: the repetitions that would have won were not played"
    );
    let departures = &finished_game(won.state()).departures;
    assert!(
        departures.is_empty(),
        "{leg}: nobody left, so there is no final blow: {departures:?}"
    );
    let Some(off) = run(board, LoopDetectionMode::Off, drive, 250) else {
        return;
    };
    assert_eq!(off.terminal, Terminal::GameOver(Some(P0)), "Off {leg}");
    assert_eq!(off.life(P1), 0, "Off {leg}");
    assert_eq!(
        complete_headline(off.state()),
        (P0, "Impact Tremors", 20),
        "Off {leg}"
    );
}

/// CR 733.2c: a restored winning offer whose take refuses one repetition refuses every counted
/// declaration with the board as it was, and the AI's only move is to decline, which leaves
/// priority with the proposer (CR 733.2a: suggesting a shortcut is the priority holder's option).
#[test]
fn a_restored_winning_offer_over_a_choice_refuses_every_counted_declaration() {
    let choice = UnperformableCause::UncontainedChoice;
    let board = Board {
        archer: true,
        p0_out: true,
        ..PLAIN
    };
    let leg = "restored";
    let Some(offered) = run(board, LoopDetectionMode::Interactive, Drive::Pass, 60) else {
        return;
    };
    assert_eq!(
        offered.terminal,
        Terminal::Offer {
            predicted_winner: Some(P1),
            mandatory: false
        },
        "{leg}"
    );
    let (count, _, _) = offer_schema(offered.state());
    let (proposer, _) = offer_seats(offered.state());
    assert_eq!(
        legal_actions(offered.state()),
        vec![declare(count.clone()), GameAction::DeclineShortcut],
        "{leg}: reach: a performing offer takes its count"
    );
    let mut carried = offered.state().clone();
    let WaitingFor::LoopShortcut {
        counted_take: take, ..
    } = &mut carried.waiting_for
    else {
        panic!("{leg}: {:?}", carried.waiting_for);
    };
    *take = CountedTake::Unperformable(choice);
    let restored = serde_json::from_value::<PersistedGameState>(
        serde_json::to_value(&carried).expect("the offer encodes"),
    )
    .expect("the offer decodes")
    .into_game_state()
    .expect("the offer restores");
    assert_eq!(
        counted_take(&restored),
        CountedTake::Unperformable(choice),
        "{leg}: reach"
    );
    for count in [count, IterationCount::Fixed(3)] {
        assert_refused(
            &restored,
            proposer,
            declare(count.clone()),
            choice.reason(),
            &format!("{leg} {count:?}"),
        );
    }
    let (declined, _) = admitted(&restored, proposer, GameAction::DeclineShortcut, leg);
    assert!(
        priority_to(&declined, proposer),
        "{leg}: {:?}",
        declined.waiting_for
    );
    assert_eq!(
        legal_actions(&restored),
        vec![GameAction::DeclineShortcut],
        "{leg}"
    );
    run_off(board, Drive::Pass, 60);
}

/// CR 117.3d + CR 733.2a: P1's untapped Prodigal Sorcerer is an out beside the mandatory loop
/// (CR 733.5), so the priority holder at each recurrence is offered it; P0 declines each offer,
/// and P1 holds priority under its paused standing pass between them.
#[test]
fn a_mandatory_token_copy_loop_is_offered_to_its_holder_at_each_recurrence() {
    let board = Board {
        p1_sorcerer: true,
        ..RAPTOR
    };
    let mut paused_p1 = false;
    let mut offers: Vec<(PlayerId, PlayerId)> = Vec::new();
    let mut observe = |state: &GameState| match &state.waiting_for {
        WaitingFor::Priority { player } => {
            paused_p1 |= *player == P1 && state.stack_resolution_session.is_some();
        }
        WaitingFor::LoopShortcut { proposer, .. } => {
            offers.push((*proposer, state.priority_player));
        }
        _ => {}
    };
    let Some(Run { mut runner, .. }) = run_observed(
        board,
        LoopDetectionMode::Interactive,
        Drive::UntilStackEmpty,
        30,
        &mut observe,
    ) else {
        return;
    };
    for _ in 0..30 {
        let state = runner.state();
        observe(state);
        let action = match &state.waiting_for {
            WaitingFor::LoopShortcut { .. } => GameAction::DeclineShortcut,
            WaitingFor::Priority { .. } => until_stack_empty(),
            other => panic!("unexpected prompt {other:?}"),
        };
        runner.act(action).expect("a legal drive action");
    }
    assert!(
        offers.iter().any(|&(proposer, _)| proposer == P0),
        "reach: P0 was offered the loop: {offers:?}"
    );
    assert!(
        offers.iter().all(|&(proposer, holder)| proposer == holder),
        "each offer goes to the priority holder: {offers:?}"
    );
    assert!(
        paused_p1,
        "reach: P1 held priority under a paused standing pass"
    );
}

/// The mandatory period is replayed once per span start: P0's passes leave the same span on top,
/// so only P1's passes, which bring a new one, replay it.
#[test]
fn a_mandatory_period_is_replayed_once_per_span_start() {
    let Some(run) = run(
        SNUFFERS_BESIDE_A_TOKEN,
        LoopDetectionMode::Interactive,
        Drive::Pass,
        120,
    ) else {
        return;
    };
    assert_eq!(run.terminal, Terminal::GameOver(None));
    let replays_by = |seat: PlayerId| -> u64 {
        run.replays
            .iter()
            .filter(|&&(acting, ordered, _)| acting == Some(seat) && !ordered)
            .map(|&(_, _, replays)| replays)
            .sum()
    };
    assert!(
        replays_by(P1) >= 1,
        "reach: P1's passes replayed the period"
    );
    assert_eq!(replays_by(P0), 0);
}

/// Each of a source's triggered abilities below the top of the stack.
fn buried_triggers(state: &GameState, source: &str) -> usize {
    state
        .stack
        .iter()
        .rev()
        .skip(1)
        .filter(|entry| {
            matches!(&entry.kind, StackEntryKind::TriggeredAbility { source_name, .. } if source_name == source)
        })
        .count()
}

/// CR 603.3b + CR 405.5 + CR 733.4: on P1's turn, P1's Soul Warden trigger goes on the stack
/// before P0's trigger of the same event, so each cycle leaves P1's triggers beneath the loop. No
/// player chooses anything, so the loop is a draw on every drive; with loop detection Off it runs
/// on.
#[test]
fn a_loop_burying_its_opponents_triggers_on_the_opponents_turn_is_a_draw() {
    let board = Board {
        soul_warden: Some(P1),
        opponents_turn: true,
        ..PLAIN
    };
    for drive in EVERY_DRIVE {
        let mut buried = 0;
        let Some(run) = run_observed(board, LoopDetectionMode::Interactive, drive, 150, |state| {
            buried = buried.max(buried_triggers(state, "Soul Warden"));
        }) else {
            return;
        };
        assert_eq!(run.terminal, Terminal::GameOver(None), "{drive:?}");
        assert_eq!(
            run.prompted("OrderTriggers"),
            0,
            "{drive:?}: reach: no player ordered triggers"
        );
        assert!(
            buried >= 2 && run.entries >= 1,
            "{drive:?}: reach: the Dragon re-entered ({}) over buried Soul Warden triggers ({buried})",
            run.entries
        );
    }
    let mut seen = Vec::new();
    let Some(off) = run_observed(board, LoopDetectionMode::Off, Drive::Pass, 150, |state| {
        seen.push(buried_triggers(state, "Soul Warden"));
    }) else {
        return;
    };
    assert_eq!(off.terminal, Terminal::BeatsExhausted);
    assert!(
        seen[seen.len() / 2] < seen[seen.len() - 1],
        "reach: the buried Soul Warden triggers keep growing: {seen:?}"
    );
}

/// Each spell named `name` on the stack below its top object.
fn buried_spells(state: &GameState, name: &str) -> usize {
    state
        .stack
        .iter()
        .rev()
        .skip(1)
        .filter(|entry| {
            matches!(entry.kind, StackEntryKind::Spell { .. })
                && state
                    .objects
                    .get(&entry.id)
                    .is_some_and(|object| object.name == name)
        })
        .count()
}

/// CR 405.5 + CR 608.1 + CR 733.4: spells P1 cast before the loop began stay beneath it and never
/// resolve, so the loop is still a draw on every drive.
#[test]
fn a_loop_above_its_opponents_spells_is_a_draw() {
    let board = Board {
        soul_warden: Some(P1),
        opponents_turn: true,
        opponents_bolts: 2,
        ..PLAIN
    };
    for drive in EVERY_DRIVE {
        let mut bolts = 0;
        let Some(run) = run_observed(board, LoopDetectionMode::Interactive, drive, 150, |state| {
            bolts = bolts.max(buried_spells(state, "Lightning Bolt"));
        }) else {
            return;
        };
        assert_eq!(run.terminal, Terminal::GameOver(None), "{drive:?}");
        assert_eq!(
            run.runner.state().players[0].life,
            20,
            "{drive:?}: no Lightning Bolt resolved"
        );
        assert!(
            bolts >= 2 && run.entries >= 1,
            "{drive:?}: reach: the Dragon re-entered ({}) over buried Lightning Bolts ({bolts})",
            run.entries
        );
    }
}

const BURIED_MAGGOT: Board = Board {
    first: Some("Animate Dead"),
    ..ANCHOR
};

/// CR 405.5 + CR 603.3b + CR 733.4: with Animate Dead's trigger resolving first, the Dragon is
/// back before Brain Maggot's trigger resolves, so each cycle leaves one more Brain Maggot trigger
/// beneath the loop. The loop continues under either order and the reveal has one option, so it
/// is a draw on every drive; Off keeps burying.
#[test]
fn worldgorger_burying_brain_maggot_triggers_is_a_draw_on_every_drive() {
    for drive in EVERY_DRIVE {
        let mut buried = 0;
        let Some(run) = run_observed(
            BURIED_MAGGOT,
            LoopDetectionMode::Interactive,
            drive,
            150,
            |state| buried = buried.max(buried_triggers(state, "Brain Maggot")),
        ) else {
            return;
        };
        assert_eq!(run.terminal, Terminal::GameOver(None), "{drive:?}");
        assert!(
            buried >= 1,
            "{drive:?}: reach: a Brain Maggot trigger was buried"
        );
    }
    let mut depths = Vec::new();
    let Some(off) = run_observed(
        BURIED_MAGGOT,
        LoopDetectionMode::Off,
        Drive::Pass,
        150,
        |state| depths.push(buried_triggers(state, "Brain Maggot")),
    ) else {
        return;
    };
    assert_eq!(off.terminal, Terminal::BeatsExhausted);
    assert!(
        depths[depths.len() - 1] > depths[depths.len() / 2],
        "Off: reach: the buried triggers keep growing"
    );
}

#[test]
fn banisher_priest_against_one_creature_passing_is_a_draw_in_either_order() {
    banisher_priest_against_one_creature_is_a_draw(Drive::Pass);
}

#[test]
fn banisher_priest_against_one_creature_until_turn_boundary_is_a_draw_in_either_order() {
    banisher_priest_against_one_creature_is_a_draw(Drive::UntilTurnBoundary);
}

#[test]
fn banisher_priest_against_one_creature_until_stack_empty_is_a_draw_in_either_order() {
    banisher_priest_against_one_creature_is_a_draw(Drive::UntilStackEmpty);
}

/// CR 603.3b + CR 733.4: Banisher Priest's trigger against P1's only creature has one legal
/// target, and the loop continues whichever of its trigger and Animate Dead's resolves first,
/// so it is a draw in either order; Off, passing, runs on.
fn banisher_priest_against_one_creature_is_a_draw(drive: Drive) {
    for first in ["Banisher Priest", "Animate Dead"] {
        let board = Board {
            banisher: Some(1),
            first: Some(first),
            ..PLAIN
        };
        let Some(played) = run(board, LoopDetectionMode::Interactive, drive, 150) else {
            return;
        };
        assert_eq!(
            played.terminal,
            Terminal::GameOver(None),
            "{first} {drive:?}"
        );
        assert!(
            played.prompted("OrderTriggers") >= 1,
            "{first} {drive:?}: reach: the triggers were ordered"
        );
        if drive == Drive::Pass {
            let Some(off) = run(board, LoopDetectionMode::Off, Drive::Pass, 150) else {
                return;
            };
            assert_runs_on(&off, &format!("Off {first}"));
        }
    }
}

/// CR 104.4b + CR 603.3b: with Rest in Peace, ordering its trigger to resolve first exiles the
/// Dragon from the graveyard before Animate Dead's trigger returns it, ending the loop, so the
/// loop that orders Animate Dead's first holds an optional action and is no draw.
#[test]
fn an_order_that_could_end_the_loop_is_not_a_draw() {
    let board = |first| Board {
        rest_in_peace: true,
        first: Some(first),
        ..PLAIN
    };
    for drive in EVERY_DRIVE {
        let Some(continued) = run(
            board("Animate Dead"),
            LoopDetectionMode::Interactive,
            drive,
            60,
        ) else {
            return;
        };
        assert_runs_on(&continued, &format!("{drive:?}"));
        assert!(
            continued.prompted("OrderTriggers") >= 2,
            "{drive:?}: reach: the order was asked each cycle"
        );
        let Some(ended) = run(
            board("Rest in Peace"),
            LoopDetectionMode::Interactive,
            drive,
            120,
        ) else {
            return;
        };
        assert_eq!(ended.terminal, Terminal::SettledOnEmptyStack, "{drive:?}");
    }
}

/// The every-order proof is replayed once per span start: P0's passes leave the span its trigger
/// order began on top, so only the actions that begin one replay the orders.
#[test]
fn the_every_order_proof_is_replayed_once_per_span_start() {
    let board = Board {
        rest_in_peace: true,
        first: Some("Animate Dead"),
        ..PLAIN
    };
    let Some(run) = run(board, LoopDetectionMode::Interactive, Drive::Pass, 60) else {
        return;
    };
    let replays_by = |seat: PlayerId, ordering: bool| -> u64 {
        run.replays
            .iter()
            .filter(|&&(acting, ordered, _)| acting == Some(seat) && ordered == ordering)
            .map(|&(_, _, replays)| replays)
            .sum()
    };
    assert_eq!(run.terminal, Terminal::BeatsExhausted);
    assert!(
        replays_by(P1, false) >= 1,
        "reach: P1's passes replayed the orders"
    );
    assert_eq!(replays_by(P0, false), 0);
}

/// CR 603.3b + CR 104.4b: an ordering point of Animate Dead's, Rest in Peace's and three Brain
/// Maggots' triggers, past the every-order proof's budget, stays a decision, so the loop that
/// orders a Brain Maggot's trigger first is no draw.
#[test]
fn an_ordering_point_past_the_proof_budget_is_not_a_draw() {
    let board = Board {
        rest_in_peace: true,
        maggots: 3,
        first: Some("Brain Maggot"),
        ..PLAIN
    };
    let before = play_trace_counters();
    let Some(run) = run(board, LoopDetectionMode::Interactive, Drive::Pass, 120) else {
        return;
    };
    let counted = play_trace_counters().since(before);
    assert_runs_on(&run, "Pass");
    assert_eq!(
        run.prompted("OrderTriggers"),
        1,
        "reach: the order was asked once and then saved"
    );
    assert!(
        counted.confirm_drives > 0,
        "reach: the period was replayed ({counted:?})"
    );
    assert_eq!(
        counted.mandatory_replays, 0,
        "an order-only period is asked its proof without the holds replay"
    );
}

/// CR 603.6a + CR 603.3b + CR 733.4: Soul Warden returns with two Grizzly Bears, so it triggers
/// twice beside Animate Dead's trigger; every order of the three, its two triggers among
/// themselves included, continues the loop, so it is a draw.
#[test]
fn an_ordering_point_holding_one_card_twice_is_proved_in_every_order() {
    let board = Board {
        soul_warden: Some(P0),
        p0_bears: 2,
        first: Some("Animate Dead"),
        ..PLAIN
    };
    for drive in EVERY_DRIVE {
        let mut buried = 0;
        let Some(run) = run_observed(board, LoopDetectionMode::Interactive, drive, 150, |state| {
            buried = buried.max(buried_triggers(state, "Soul Warden"))
        }) else {
            return;
        };
        assert_eq!(run.terminal, Terminal::GameOver(None), "{drive:?}");
        assert!(
            buried >= 2,
            "{drive:?}: reach: Soul Warden's triggers were buried"
        );
    }
    let mut depths = Vec::new();
    let Some(off) = run_observed(board, LoopDetectionMode::Off, Drive::Pass, 150, |state| {
        depths.push(buried_triggers(state, "Soul Warden"))
    }) else {
        return;
    };
    assert_eq!(off.terminal, Terminal::BeatsExhausted);
    assert!(
        depths[depths.len() - 1] > depths[depths.len() / 2],
        "Off: reach: the buried triggers keep growing"
    );
}

/// CR 603.3b + CR 104.4b: Soul Warden returns with four Grizzly Bears, so it triggers four times
/// beside Animate Dead's trigger; every order continues the loop, but the point's 120 orders are
/// past the every-order proof's budget, so the order stays a decision and the loop is no draw.
#[test]
fn a_continuing_loop_past_the_proof_budget_is_not_a_draw() {
    let board = Board {
        soul_warden: Some(P0),
        p0_bears: 4,
        first: Some("Animate Dead"),
        ..PLAIN
    };
    let mut widest = 0;
    let Some(run) = run_observed(
        board,
        LoopDetectionMode::Interactive,
        Drive::Pass,
        150,
        |state| {
            if let WaitingFor::OrderTriggers { triggers, .. } = &state.waiting_for {
                widest = widest.max(triggers.len());
            }
        },
    ) else {
        return;
    };
    assert_runs_on(&run, "Pass");
    assert_eq!(widest, 5, "reach: five triggers were ordered at one point");
    let mut depths = Vec::new();
    let Some(off) = run_observed(board, LoopDetectionMode::Off, Drive::Pass, 150, |state| {
        depths.push(buried_triggers(state, "Soul Warden"))
    }) else {
        return;
    };
    assert_eq!(off.terminal, Terminal::BeatsExhausted);
    assert!(
        depths[depths.len() - 1] > depths[depths.len() / 2],
        "Off: reach: the buried triggers keep growing"
    );
}

/// CR 603.3b + CR 704.5c: Ichor Rats ("When this creature enters, each player gets a poison
/// counter.") returns beside Animate Dead each cycle and its trigger, resolving first, gives each
/// player a poison counter, so both players reach ten poison counters and lose together, as Off
/// plays it. Poison is a loss axis the holder may shortcut (CR 733.2a): from one poison counter
/// each, the offer is the 7 repetitions that leave P0 a round to respond in: an 8th leaves nine
/// with Ichor Rats' trigger, which gives the tenth (CR 104.3d), on the stack. A take of 8 is still
/// P0's to name; the take of 7 ends nothing, so the offer names no win.
fn mandatory_poison_loop_is_offered_short_of_ten_poison(drive: Drive) {
    let board = Board {
        ichor_rats: true,
        first: Some("Ichor Rats"),
        ..PLAIN
    };
    let Some(off) = run(board, LoopDetectionMode::Off, drive, 250) else {
        return;
    };
    assert_eq!(off.terminal, Terminal::GameOver(None), "Off {drive:?}");
    assert_eq!(
        (off.poison(P0), off.poison(P1)),
        (10, 10),
        "Off {drive:?}: the game ended at ten poison counters"
    );
    assert!(
        off.prompted("OrderTriggers") >= 1,
        "Off {drive:?}: reach: the triggers were ordered"
    );
    let Some(offered) = run(board, LoopDetectionMode::Interactive, drive, 250) else {
        return;
    };
    assert_eq!(
        (
            &offered.terminal,
            offer_schema(offered.state()),
            offered.poison(P0),
            offered.poison(P1)
        ),
        (
            &Terminal::Offer {
                predicted_winner: None,
                mandatory: false
            },
            (
                IterationCount::Fixed(7),
                8,
                engine::analysis::decision_template::RepetitionBound::Measured
            ),
            1,
            1
        ),
        "{drive:?}"
    );
    let WaitingFor::LoopShortcut { certificate, .. } = &offered.state().waiting_for else {
        unreachable!("the terminal above is an offer");
    };
    assert!(
        certificate.unbounded.contains(&ResourceAxis::Poison(P1))
            && (certificate.win_kind, certificate.win_kind_at) == (None, None),
        "{drive:?}: {certificate:?}"
    );
    let (taken, _) = accepted_take(offered.state(), 7, &format!("{drive:?}"));
    assert_eq!(
        (
            taken.players[0].poison_counters,
            taken.players[1].poison_counters
        ),
        (8, 8),
        "{drive:?}: the take of 7 ends nothing"
    );
}

/// CR 704.5c + CR 733.2a: from six poison counters one repetition of the Ichor Rats loop leaves P0
/// at eight with a round to respond in, and a second leaves nine with the trigger that gives the
/// tenth, so P0's offer is 1. From seven the first already leaves that, so P0 is offered nothing
/// and P1, next to get priority, is offered the 2 that win.
#[test]
fn a_poison_loop_one_repetition_short_of_the_proposers_tenth_counter_is_offered_one() {
    for (p0_poison, proposer, winner, count, capacity) in
        [(6, P0, None, 1, 2), (7, P1, Some(P1), 2, 2)]
    {
        let board = Board {
            ichor_rats: true,
            first: Some("Ichor Rats"),
            p0_poison,
            ..PLAIN
        };
        let Some(offered) = run(board, LoopDetectionMode::Interactive, Drive::Pass, 250) else {
            return;
        };
        assert!(
            offered.prompted("OrderTriggers") >= 1
                && offered.replays.iter().any(|&(_, _, replays)| replays > 0),
            "reach: the triggers were ordered and a period was replayed"
        );
        assert_eq!(
            (
                &offered.terminal,
                offer_seats(offered.state()).0,
                offer_schema(offered.state()),
                offered.poison(P0),
                offered.poison(P1)
            ),
            (
                &Terminal::Offer {
                    predicted_winner: winner,
                    mandatory: false
                },
                proposer,
                (
                    IterationCount::Fixed(count),
                    capacity,
                    engine::analysis::decision_template::RepetitionBound::Measured
                ),
                p0_poison + 1,
                1
            ),
            "P0 from {p0_poison}"
        );
    }
}

/// CR 704.5c: from eight poison counters P0 survives no repetition of the Ichor Rats loop, so
/// nothing is offered and the loop plays on to P0's tenth counter, the terminal Off reaches.
#[test]
fn a_poison_loop_the_proposer_survives_no_repetition_of_is_not_offered() {
    let board = Board {
        ichor_rats: true,
        first: Some("Ichor Rats"),
        p0_poison: 8,
        ..PLAIN
    };
    let Some(off) = run(board, LoopDetectionMode::Off, Drive::Pass, 250) else {
        return;
    };
    let Some(played) = run(board, LoopDetectionMode::Interactive, Drive::Pass, 250) else {
        return;
    };
    assert!(
        played.prompted("OrderTriggers") >= 1
            && played.replays.iter().any(|&(_, _, replays)| replays > 0),
        "reach: the triggers were ordered and a period was replayed"
    );
    assert_eq!(
        [
            (&off.terminal, off.poison(P0), off.poison(P1)),
            (&played.terminal, played.poison(P0), played.poison(P1)),
        ],
        [(&Terminal::GameOver(Some(P1)), 10, 2); 2]
    );
}

#[test]
fn a_mandatory_poison_loop_whose_every_trigger_order_continues_passing_is_offered() {
    mandatory_poison_loop_is_offered_short_of_ten_poison(Drive::Pass);
}

#[test]
fn a_mandatory_poison_loop_whose_every_trigger_order_continues_until_turn_boundary_is_offered() {
    mandatory_poison_loop_is_offered_short_of_ten_poison(Drive::UntilTurnBoundary);
}

#[test]
fn a_mandatory_poison_loop_whose_every_trigger_order_continues_until_stack_empty_is_offered() {
    mandatory_poison_loop_is_offered_short_of_ten_poison(Drive::UntilStackEmpty);
}

/// P0's Forest beside triggered mana sources, and Grizzly Bears in P0's hand.
#[derive(Clone, Copy, Debug)]
struct SunBoard {
    toph: bool,
    /// This many Caged Suns, each choosing `sun_color`.
    suns: usize,
    sun_color: ManaColor,
    /// The Caged Suns are tokens.
    token_suns: bool,
    /// A Gauntlet of Power choosing green.
    gauntlet: bool,
    aura: Option<ForestAura>,
}

/// An Aura enchanting the Forest; Utopia Sprawl chooses blue.
#[derive(Clone, Copy, Debug)]
enum ForestAura {
    FertileGround,
    UtopiaSprawl,
}

const TOPH_GREEN_SUN: SunBoard = SunBoard {
    toph: true,
    suns: 1,
    sun_color: ManaColor::Green,
    token_suns: false,
    gauntlet: false,
    aura: None,
};

#[derive(Clone, Copy, Debug)]
enum SunRoute {
    TapForest,
    CastAuto,
    /// A manual cast, then the Forest's tap at the payment prompt.
    CastManual,
}

struct SunRun {
    /// What the last action returned.
    returned: WaitingFor,
    /// Every action's events.
    events: Vec<GameEvent>,
    runner: GameRunner,
}

impl SunRun {
    /// Counts production announcements, including those for ordinary observers only.
    fn produced_by(&self, name: &str) -> usize {
        let objects = &self.runner.state().objects;
        self.events
            .iter()
            .filter(|event| {
                matches!(event, GameEvent::ManaAbilityProduced { source_id, .. }
                    if objects.get(source_id).is_some_and(|object| object.name == name))
            })
            .count()
    }

    fn game_overs(&self) -> usize {
        self.events
            .iter()
            .filter(|event| matches!(event, GameEvent::GameOver { .. }))
            .count()
    }

    fn pool(&self, mana: ManaType) -> usize {
        self.runner.state().players[0].mana_pool.count_color(mana)
    }

    fn pool_total(&self) -> usize {
        self.runner.state().players[0].mana_pool.total()
    }
}

fn choose_color(state: &mut GameState, id: ObjectId, color: ManaColor) {
    state
        .objects
        .get_mut(&id)
        .expect("the chooser is on the battlefield")
        .chosen_attributes
        .push(ChosenAttribute::Color(color));
}

fn build_suns(
    board: SunBoard,
    mode: LoopDetectionMode,
) -> Option<(GameRunner, ObjectId, ObjectId)> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    if board.toph {
        scenario.add_real_card(P0, "Toph, the First Metalbender", Zone::Battlefield, db);
    }
    let suns: Vec<ObjectId> = (0..board.suns)
        .map(|_| scenario.add_real_card(P0, "Caged Sun", Zone::Battlefield, db))
        .collect();
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    let gauntlet = board
        .gauntlet
        .then(|| scenario.add_real_card(P0, "Gauntlet of Power", Zone::Battlefield, db));
    let aura = board.aura.map(|aura| {
        let name = match aura {
            ForestAura::FertileGround => "Fertile Ground",
            ForestAura::UtopiaSprawl => "Utopia Sprawl",
        };
        (
            aura,
            scenario.add_real_card(P0, name, Zone::Battlefield, db),
        )
    });
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.loop_detection = mode;
    for &sun in &suns {
        choose_color(state, sun, board.sun_color);
        state.objects.get_mut(&sun).expect("the Sun").is_token = board.token_suns;
    }
    if let Some(gauntlet) = gauntlet {
        choose_color(state, gauntlet, ManaColor::Green);
    }
    if let Some((aura, id)) = aura {
        if matches!(aura, ForestAura::UtopiaSprawl) {
            choose_color(state, id, ManaColor::Blue);
        }
        state.objects.get_mut(&id).expect("the Aura").attached_to =
            Some(AttachTarget::Object(forest));
        state
            .objects
            .get_mut(&forest)
            .expect("the Forest")
            .attachments
            .push(id);
    }
    state.layers_dirty.mark_full();
    Some((runner, forest, bears))
}

fn forest_tap(runner: &GameRunner, forest: ObjectId) -> GameAction {
    let (_, _, grouped) = legal_actions_full(runner.state());
    grouped
        .get(&forest)
        .and_then(|actions| {
            actions
                .iter()
                .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
        })
        .cloned()
        .expect("the Forest can tap for mana")
}

/// Drives `route` from a fresh board.
fn drive_suns(board: SunBoard, mode: LoopDetectionMode, route: SunRoute) -> Option<SunRun> {
    let (mut runner, forest, bears) = build_suns(board, mode)?;
    let cast = |runner: &GameRunner, payment_mode| GameAction::CastSpell {
        object_id: bears,
        card_id: runner.state().objects[&bears].card_id,
        targets: vec![],
        payment_mode,
    };
    let first = match route {
        SunRoute::TapForest => forest_tap(&runner, forest),
        SunRoute::CastAuto => cast(&runner, CastPaymentMode::Auto),
        SunRoute::CastManual => cast(&runner, CastPaymentMode::Manual),
    };
    let mut result = runner.act(first).expect("the first action applies");
    let mut events = Vec::new();
    if matches!(route, SunRoute::CastManual) {
        assert!(
            matches!(result.waiting_for, WaitingFor::ManaPayment { .. }),
            "reach: the manual cast asks for payment, got {:?}",
            result.waiting_for
        );
        events.append(&mut result.events);
        let tap = forest_tap(&runner, forest);
        result = runner.act(tap).expect("the Forest's tap applies");
    }
    events.extend(result.events);
    Some(SunRun {
        returned: result.waiting_for,
        events,
        runner,
    })
}

/// CR 605.1b + CR 104.4b: under Toph, Caged Sun is a land, so the mana its own ability adds
/// triggers that ability again with no way to stop it. The game is a draw whether the Forest is
/// tapped for mana or to pay a cost.
#[test]
fn a_caged_sun_land_retriggering_itself_is_a_draw_on_every_route() {
    for route in [
        SunRoute::TapForest,
        SunRoute::CastAuto,
        SunRoute::CastManual,
    ] {
        let Some(run) = drive_suns(TOPH_GREEN_SUN, LoopDetectionMode::Interactive, route) else {
            return;
        };
        assert_eq!(
            run.produced_by("Forest"),
            1,
            "{route:?}: reach: the Forest's mana ability produced"
        );
        assert_eq!(
            run.returned,
            WaitingFor::GameOver { winner: None },
            "{route:?}"
        );
        assert_eq!(
            run.runner.state().waiting_for,
            WaitingFor::GameOver { winner: None },
            "{route:?}"
        );
        assert_eq!(
            run.runner.state().game_end,
            Some(GameEnd {
                winner: None,
                cause: GameEndCause::MandatoryLoop,
            }),
            "{route:?}"
        );
        assert_eq!(run.game_overs(), 1, "{route:?}");
    }
}

/// CR 104.4b: two self-retriggering Caged Suns end the game once.
#[test]
fn two_caged_suns_end_the_game_once() {
    let board = SunBoard {
        suns: 2,
        ..TOPH_GREEN_SUN
    };
    let Some(run) = drive_suns(board, LoopDetectionMode::Interactive, SunRoute::TapForest) else {
        return;
    };
    assert_eq!(
        run.produced_by("Forest"),
        1,
        "reach: the Forest's mana ability produced"
    );
    assert_eq!(run.game_overs(), 1);
    assert_eq!(
        run.runner.state().game_end,
        Some(GameEnd {
            winner: None,
            cause: GameEndCause::MandatoryLoop,
        })
    );
}

/// CR 605.1b: a Caged Sun that is not a land, or whose color the Forest does not add, does not
/// retrigger itself, and an Aura's triggered mana ability is not a land's ability; each adds one
/// mana. Both modes announce that production.
#[test]
fn one_extra_mana_without_a_self_retrigger() {
    let no_toph = SunBoard {
        toph: false,
        ..TOPH_GREEN_SUN
    };
    let red_sun = SunBoard {
        sun_color: ManaColor::Red,
        ..TOPH_GREEN_SUN
    };
    let fertile = SunBoard {
        aura: Some(ForestAura::FertileGround),
        ..no_toph
    };
    let utopia = SunBoard {
        aura: Some(ForestAura::UtopiaSprawl),
        ..no_toph
    };
    // (board, the triggered source whose production is an event, green, blue, total)
    let legs = [
        (no_toph, Some("Caged Sun"), 2, 0, 2),
        (red_sun, None, 1, 0, 1),
        (fertile, Some("Fertile Ground"), 2, 0, 3),
        (utopia, Some("Utopia Sprawl"), 2, 1, 3),
    ];
    for mode in MODES {
        for (board, producer, green, blue, total) in legs {
            let leg = format!("{mode:?} {board:?}");
            let Some(run) = drive_suns(board, mode, SunRoute::TapForest) else {
                return;
            };
            assert_eq!(
                run.produced_by("Forest"),
                1,
                "{leg}: reach: the Forest's mana ability produced"
            );
            assert!(
                matches!(run.returned, WaitingFor::Priority { .. }),
                "{leg}: got {:?}",
                run.returned
            );
            assert_eq!(
                (
                    run.pool(ManaType::Green),
                    run.pool(ManaType::Blue),
                    run.pool_total()
                ),
                (green, blue, total),
                "{leg}"
            );
            match producer {
                Some(producer) => assert_eq!(run.produced_by(producer), 1, "{leg}: {producer}"),
                None => assert_eq!(run.produced_by("Caged Sun"), 0, "{leg}"),
            }
        }
    }
}

/// CR 605.1b: under Toph, Gauntlet of Power is a land and a token Caged Sun is not, so the Sun
/// adds one mana for the Forest's ability and one for Gauntlet's, and its own triggers nothing.
/// Off announces Gauntlet's production for ordinary observers only, so the Sun adds mana once.
#[test]
fn a_token_caged_sun_under_toph_adds_once_per_land_ability() {
    let board = SunBoard {
        token_suns: true,
        gauntlet: true,
        ..TOPH_GREEN_SUN
    };
    for (mode, green, gauntlet, sun) in [
        (LoopDetectionMode::Interactive, 4, 1, 2),
        (LoopDetectionMode::Off, 3, 1, 1),
    ] {
        let Some(run) = drive_suns(board, mode, SunRoute::TapForest) else {
            return;
        };
        assert_eq!(
            run.produced_by("Forest"),
            1,
            "{mode:?}: reach: the Forest's mana ability produced"
        );
        assert!(
            matches!(run.returned, WaitingFor::Priority { .. }),
            "{mode:?}: got {:?}",
            run.returned
        );
        assert_eq!(run.pool(ManaType::Green), green, "{mode:?}");
        assert_eq!(
            (
                run.produced_by("Gauntlet of Power"),
                run.produced_by("Caged Sun")
            ),
            (gauntlet, sun),
            "{mode:?}"
        );
        assert_eq!(run.game_overs(), 0, "{mode:?}");
    }
}

/// The name of the source of the triggered ability on top of the stack.
fn top_trigger_source(state: &GameState) -> Option<String> {
    match &state.stack.back()?.kind {
        StackEntryKind::TriggeredAbility { source_id, .. } => {
            state.objects.get(source_id).map(|o| o.name.clone())
        }
        _ => None,
    }
}

fn bolts_in_hand(state: &GameState, player: PlayerId) -> usize {
    state.players[player.0 as usize]
        .hand
        .iter()
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|o| o.name == "Lightning Bolt")
        })
        .count()
}

/// The Lightning Bolt board, passed until the engine offers P0 a draw without end.
fn at_a_without_end_offer() -> Option<GameRunner> {
    let board = Board {
        optional: true,
        ..PLAIN
    };
    let Built { mut runner, .. } = build(board, LoopDetectionMode::Interactive)?;
    for _ in 0..60 {
        let action = match &runner.state().waiting_for {
            WaitingFor::LoopShortcut { .. } => return Some(runner),
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            other => panic!("unexpected prompt {other:?}"),
        };
        runner.act(action).expect("a legal drive action");
    }
    panic!("the engine never offered the loop");
}

/// Passes priority and orders triggers until another prompt opens, returning it.
fn pass_on(runner: &mut GameRunner, beats: usize) -> WaitingFor {
    for _ in 0..beats {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            _ => break,
        };
        runner.act(action).expect("a legal drive action");
    }
    runner.state().waiting_for.clone()
}

/// P1 casts its Lightning Bolt at P0 and it resolves; the loop then has no out left and the
/// players pass on to a draw (CR 104.4b + CR 733.4).
fn bolt_p0_then_draw(runner: &mut GameRunner) {
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P1),
        "{:?}",
        state.waiting_for
    );
    let bolt = state.players[P1.0 as usize]
        .hand
        .iter()
        .copied()
        .find(|id| state.objects[id].name == "Lightning Bolt")
        .expect("P1 holds its Bolt");
    drop(runner.cast(bolt).target_player(P0).commit());
    assert_eq!(pass_on(runner, 200), WaitingFor::GameOver { winner: None });
    let state = runner.state();
    assert_eq!(state.players[P0.0 as usize].life, 17, "the Bolt resolved");
    assert_eq!(state.objects[&bolt].zone, Zone::Graveyard);
}

fn dragon_entries(runner: &GameRunner, events: &[GameEvent]) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(event, GameEvent::ZoneChanged { object_id, to: Zone::Battlefield, .. }
                if runner.state().objects.get(object_id)
                    .is_some_and(|o| o.name == "Worldgorger Dragon"))
        })
        .count()
}

const DECLARE_WITHOUT_END: GameAction = GameAction::DeclareShortcut {
    count: IterationCount::WithoutEnd,
    template: None,
};

/// CR 733.2a: the offer to drain P0 published no "without end", so declaring one is refused.
#[test]
fn a_proposal_without_end_is_refused_on_an_offer_that_did_not_publish_one() {
    let with_out = Board {
        archer: true,
        p0_out: true,
        ..PLAIN
    };
    for drive in EVERY_DRIVE {
        let Some(mut run) = run(with_out, LoopDetectionMode::Interactive, drive, 60) else {
            return;
        };
        let WaitingFor::LoopShortcut {
            proposer,
            predicted_winner,
            ..
        } = run.state().waiting_for
        else {
            panic!("{drive:?}: no offer: {:?}", run.state().waiting_for);
        };
        assert_eq!(predicted_winner, Some(P1), "{drive:?}");
        let (count, _, _) = offer_schema(run.state());
        assert!(
            matches!(count, IterationCount::Fixed(_)),
            "{drive:?}: {count:?}"
        );
        let stack = run.state().stack.len();
        let mut control = run.state().clone();
        let counted = apply(
            &mut control,
            proposer,
            GameAction::DeclareShortcut {
                count,
                template: None,
            },
        )
        .expect("the offer's own count is declarable");
        assert!(
            matches!(counted.waiting_for, WaitingFor::RespondToShortcut { .. }),
            "{drive:?}: {:?}",
            counted.waiting_for
        );

        apply(run.runner.state_mut(), proposer, DECLARE_WITHOUT_END)
            .expect("a refused declaration hands priority back");
        let state = run.state();
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { .. }),
            "{drive:?}: CR 733.2a: a refused declaration performs nothing and play goes on: {:?}",
            state.waiting_for
        );
        assert_eq!(state.stack.len(), stack, "{drive:?}");
    }
}

/// CR 104.4b + CR 733.4: once every player accepts a proposal to repeat this mandatory loop
/// without end, the game is a draw and nothing the loop does is performed.
#[test]
fn a_proposal_without_end_every_player_accepts_is_a_draw() {
    let Some(mut runner) = at_a_without_end_offer() else {
        return;
    };
    assert_eq!(
        legal_actions(runner.state()),
        vec![DECLARE_WITHOUT_END, GameAction::DeclineShortcut]
    );
    assert_eq!(bolts_in_hand(runner.state(), P1), 1);

    runner.act(DECLARE_WITHOUT_END).expect("declare");
    match &runner.state().waiting_for {
        WaitingFor::RespondToShortcut {
            player,
            remaining_players,
            proposal,
        } => {
            assert_eq!(*player, P1);
            assert!(remaining_players.is_empty());
            assert_eq!(proposal.count, IterationCount::WithoutEnd);
        }
        other => panic!("no response window: {other:?}"),
    }

    let accepted = runner
        .act(GameAction::RespondToShortcut {
            response: ShortcutResponse::Accept,
        })
        .expect("accept");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: None }
    );
    assert_eq!(
        accepted
            .events
            .iter()
            .filter(|event| matches!(event, GameEvent::GameOver { winner: None }))
            .count(),
        1
    );
    assert_eq!(bolts_in_hand(runner.state(), P1), 1);
}

/// CR 733.2b + CR 733.2c: shortened at the current place, the proposal takes nothing and the
/// shortener holds priority over the same stack.
#[test]
fn a_proposal_without_end_shortened_at_the_current_place_gives_the_shortener_priority() {
    let Some(mut runner) = at_a_without_end_offer() else {
        return;
    };
    let stack = runner.state().stack.len();
    let top = top_trigger_source(runner.state());
    assert!(top.is_some(), "reach: a trigger is on top at the offer");
    runner.act(DECLARE_WITHOUT_END).expect("declare");
    let shortened = runner
        .act(GameAction::RespondToShortcut {
            response: ShortcutResponse::Shorten { at_iteration: 0 },
        })
        .expect("place 0 is a place a responder may name");
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P1),
        "{:?}",
        state.waiting_for
    );
    assert_eq!(top_trigger_source(state), top);
    assert_eq!(state.stack.len(), stack);
    assert!(!shortened.events.iter().any(|event| matches!(
        event,
        GameEvent::ZoneChanged {
            to: Zone::Battlefield,
            ..
        }
    )));
    bolt_p0_then_draw(&mut runner);
}

/// CR 733.2b + CR 733.2a: an unmeasured predecessor WithoutEnd offer (headroom Unmeasured, empty
/// period, no per_cycle) stores deliverable_capacity Some(0) upon declaring WithoutEnd.
/// That zero-capacity proposal round-trips through checked restore (persisted game state),
/// permits immediate shortening at place 0 where the shortener (P1) receives priority and can
/// make a different choice (cast Lightning Bolt), while shortening at positive repetitions (>= 1)
/// is refused because positive repetitions require proof (#10543).
#[test]
fn a_predecessor_without_end_proposal_round_trips_and_shortens_at_zero() {
    let Some(mut runner) = at_a_without_end_offer() else {
        return;
    };
    // Convert the live offer into an unmeasured predecessor WithoutEnd offer:
    let WaitingFor::LoopShortcut {
        schema,
        certificate,
        period,
        ..
    } = &mut runner.state_mut().waiting_for
    else {
        panic!("at an offer");
    };
    schema.headroom = engine::analysis::decision_template::RepresentableHeadroom::Unmeasured;
    certificate.per_cycle = None;
    *period = engine::game::period_confirm::ConfirmedPeriod::default();

    // Declare WithoutEnd on this unmeasured offer
    runner
        .act(DECLARE_WITHOUT_END)
        .expect("declare WithoutEnd succeeds");
    let WaitingFor::RespondToShortcut { proposal, .. } = &runner.state().waiting_for else {
        panic!("must enter RespondToShortcut");
    };
    assert_eq!(proposal.deliverable_capacity, Some(0));
    assert_eq!(proposal.count, IterationCount::WithoutEnd);

    // Shortening at a positive repetition (>= 1) is refused because positive repetitions require proof
    let positive_shorten_err = runner.act(GameAction::RespondToShortcut {
        response: ShortcutResponse::Shorten { at_iteration: 1 },
    });
    assert!(
        positive_shorten_err.is_err(),
        "shortening at 1 on an unproved zero-capacity WithoutEnd proposal must be refused"
    );

    // Round-trip through persistence: checked restore must succeed and admit Some(0)
    let payload = serde_json::to_value(runner.state()).expect("serializes");
    let restored_state =
        serde_json::from_value::<engine::types::game_state::PersistedGameState>(payload)
            .expect("persisted state decodes")
            .into_game_state()
            .expect("checked restore succeeds for zero-capacity WithoutEnd proposal");
    let mut restored_runner = GameRunner::from_state(restored_state);

    // Shortening at zero succeeds on the restored proposal
    let shortened = restored_runner
        .act(GameAction::RespondToShortcut {
            response: ShortcutResponse::Shorten { at_iteration: 0 },
        })
        .expect("place 0 is admitted on the restored zero-capacity WithoutEnd proposal");

    let state = restored_runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P1),
        "P1 receives priority after shortening at 0; got {:?}",
        state.waiting_for
    );
    assert!(!shortened.events.iter().any(|event| matches!(
        event,
        GameEvent::ZoneChanged {
            to: Zone::Battlefield,
            ..
        }
    )));
    bolt_p0_then_draw(&mut restored_runner);
}

/// CR 733.2b + CR 733.2c: shortened at a later place, the proposal performs the loop up to it
/// and the shortener holds priority there.
#[test]
fn a_proposal_without_end_shortened_at_a_later_place_drives_the_loop_to_it() {
    let Some(mut runner) = at_a_without_end_offer() else {
        return;
    };
    let top = top_trigger_source(runner.state());
    assert!(top.is_some(), "reach: a trigger is on top at the offer");
    runner.act(DECLARE_WITHOUT_END).expect("declare");
    let shortened = runner
        .act(GameAction::RespondToShortcut {
            response: ShortcutResponse::Shorten { at_iteration: 2 },
        })
        .expect("place 2 is a place a responder may name");
    assert_eq!(dragon_entries(&runner, &shortened.events), 2);
    assert_eq!(top_trigger_source(runner.state()), top);
    bolt_p0_then_draw(&mut runner);
}

/// The counted take the offer or the proposal at `state` carries.
pub(crate) fn counted_take(state: &GameState) -> CountedTake {
    match &state.waiting_for {
        WaitingFor::LoopShortcut { counted_take, .. } => *counted_take,
        WaitingFor::RespondToShortcut { proposal, .. } => proposal.counted_take,
        other => panic!("no offer or proposal: {other:?}"),
    }
}

type WindowBoard = (
    WaitingFor,
    Vec<ObjectId>,
    BTreeMap<ObjectId, (Zone, std::collections::HashMap<CounterType, u32>)>,
);

/// The prompt, the stack, and every object's zone and counters.
fn window_board(state: &GameState) -> WindowBoard {
    (
        state.waiting_for.clone(),
        state.stack.iter().map(|entry| entry.id).collect(),
        state
            .objects
            .iter()
            .map(|(id, object)| (*id, (object.zone, object.counters(Reader::Outside).clone())))
            .collect(),
    )
}

/// Asserts `seat`'s `action` at `state` is refused as invalid for `refusal` and leaves the prompt,
/// the stack, and every zone and counter as they were.
fn assert_refused(state: &GameState, seat: PlayerId, action: GameAction, refusal: &str, leg: &str) {
    let mut probe = state.clone();
    let refused = apply(&mut probe, seat, action.clone()).err();
    assert!(
        matches!(&refused, Some(EngineError::InvalidAction(message)) if message.contains(refusal)),
        "{leg}: {action:?} -> {refused:?}"
    );
    assert!(
        window_board(&probe) == window_board(state),
        "{leg}: the refused {action:?} moved the board"
    );
}

/// `seat`'s `action` applied to a copy of `state`: the board after it, and its events.
fn admitted(
    state: &GameState,
    seat: PlayerId,
    action: GameAction,
    leg: &str,
) -> (GameState, Vec<GameEvent>) {
    let mut next = state.clone();
    let applied = apply(&mut next, seat, action.clone())
        .unwrap_or_else(|error| panic!("{leg}: {action:?} -> {error:?}"));
    (next, applied.events)
}

fn declare(count: IterationCount) -> GameAction {
    GameAction::DeclareShortcut {
        count,
        template: None,
    }
}

fn shorten_at(at_iteration: u32) -> GameAction {
    GameAction::RespondToShortcut {
        response: ShortcutResponse::Shorten { at_iteration },
    }
}

fn priority_to(state: &GameState, player: PlayerId) -> bool {
    matches!(state.waiting_for, WaitingFor::Priority { player: holder } if holder == player)
}

fn responds(state: &GameState, player: PlayerId) -> bool {
    matches!(&state.waiting_for, WaitingFor::RespondToShortcut { player: responder, .. } if *responder == player)
}

fn battlefield_entries(events: &[GameEvent]) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::ZoneChanged {
                    to: Zone::Battlefield,
                    ..
                }
            )
        })
        .count()
}

/// The repetitions a take performed: the record elides the middle ones but keeps the last marker.
fn repetitions(events: &[GameEvent]) -> u32 {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::ShortcutRepetition { repetition, .. } => Some(*repetition),
            _ => None,
        })
        .max()
        .unwrap_or(0)
}

/// P0's `Fixed(n)` declaration at `offered`, accepted by P1: the board after the take and its
/// events, after asserting the take performed `n` repetitions and gave P0 priority (CR 733.2a).
pub(crate) fn accepted_take(offered: &GameState, n: u32, leg: &str) -> (GameState, Vec<GameEvent>) {
    assert_eq!(counted_take(offered), CountedTake::Performs, "{leg}");
    let (proposed, _) = admitted(offered, P0, declare(IterationCount::Fixed(n)), leg);
    let (taken, events) = admitted(
        &proposed,
        P1,
        GameAction::RespondToShortcut {
            response: ShortcutResponse::Accept,
        },
        leg,
    );
    assert_eq!(repetitions(&events), n, "{leg}");
    assert!(priority_to(&taken, P0), "{leg}: {:?}", taken.waiting_for);
    (taken, events)
}

/// The Goblin tokens `events` created.
fn goblin_tokens_created(events: &[GameEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, GameEvent::TokenCreated { name, .. } if name == "Goblin"))
        .count()
}

/// Asserts each player's view of the offer at `offered` carries the engine's counted take.
fn assert_viewers_read_the_take(offered: &GameState, leg: &str) {
    for viewer in [P0, P1] {
        assert_eq!(
            counted_take(&filter_state_for_viewer(offered, viewer)),
            counted_take(offered),
            "{leg}: {viewer:?}"
        );
    }
}

/// `offered` with its responders armed, so P1 holds a game choice at every place it names.
fn armed(offered: &GameState) -> GameState {
    let mut armed = offered.clone();
    crate::loop_shortcut::arm_responders(&mut armed);
    armed
}

/// Asserts the offer at `offered` carries `take`, so P0's counted declarations and P1's shortens
/// past the current place are refused with the board as it was, while a
/// declaration without end is admitted and a shorten at the current place gives P1 priority.
pub(crate) fn assert_no_counted_take(offered: &GameState, take: CountedTake, leg: &str) {
    let offered = &armed(offered);
    let CountedTake::Unperformable(cause) = take else {
        panic!("{leg}: a take that performs takes counts");
    };
    assert_eq!(counted_take(offered), take, "{leg}");
    assert_viewers_read_the_take(offered, leg);
    assert_refused(
        offered,
        P0,
        declare(IterationCount::Fixed(3)),
        cause.reason(),
        leg,
    );
    let (window, _) = admitted(offered, P0, DECLARE_WITHOUT_END, leg);
    assert!(responds(&window, P1), "{leg}: {:?}", window.waiting_for);
    assert_eq!(
        counted_take(&window),
        take,
        "{leg}: the proposal copies the take"
    );
    for place in [1, 2] {
        assert_refused(&window, P1, shorten_at(place), cause.reason(), leg);
    }
    let (current, _) = admitted(&window, P1, shorten_at(0), leg);
    assert!(
        priority_to(&current, P1),
        "{leg}: {:?}",
        current.waiting_for
    );
}

/// Asserts the offer at `offered` carries a counted take that performs: a proposal without end or
/// a declared `Fixed(3)` shortened at place 2 drives two cycles and gives P1 priority, the
/// accepted `Fixed(3)` drives three.
fn assert_counted_take_performs(offered: &GameState, leg: &str) {
    assert_eq!(counted_take(offered), CountedTake::Performs, "{leg}");
    assert_viewers_read_the_take(offered, leg);
    let (without_end, _) = admitted(offered, P0, DECLARE_WITHOUT_END, leg);
    let (_, one) = admitted(&without_end, P1, shorten_at(1), leg);
    let cycle = battlefield_entries(&one);
    assert!(cycle > 0, "{leg}: reach: a cycle enters permanents");
    let (fixed, _) = admitted(offered, P0, declare(IterationCount::Fixed(3)), leg);
    for window in [&without_end, &fixed] {
        assert!(responds(window, P1), "{leg}: {:?}", window.waiting_for);
        let (at_two, events) = admitted(window, P1, shorten_at(2), leg);
        assert_eq!(battlefield_entries(&events), 2 * cycle, "{leg}");
        assert_eq!(repetitions(&events), 2, "{leg}");
        assert!(priority_to(&at_two, P1), "{leg}: {:?}", at_two.waiting_for);
    }
    let (_, accepted) = admitted(
        &fixed,
        P1,
        GameAction::RespondToShortcut {
            response: ShortcutResponse::Accept,
        },
        leg,
    );
    assert_eq!(repetitions(&accepted), 3, "{leg}");
}

/// CR 733.2b + CR 733.2c: on the Lightning Bolt board, beside P0's Soul Warden with its trigger
/// ordered first or not, and over Wood Elves' shuffle, a counted take performs on every drive.
/// One test per board.
fn a_counted_take_performs_on_every_drive(board: Board) {
    for drive in EVERY_DRIVE {
        let leg = format!(
            "warden={:?} first={:?} wood_elves={:?} {drive:?}",
            board.soul_warden, board.first, board.wood_elves
        );
        let Some(offered) = run(board, LoopDetectionMode::Interactive, drive, 60) else {
            return;
        };
        assert_out_offer(&offered, &leg);
        assert_counted_take_performs(offered.state(), &leg);
    }
}

const BOLT_AND_WARDEN: Board = Board {
    optional: true,
    soul_warden: Some(P0),
    ..PLAIN
};

#[test]
fn a_without_end_offer_the_drain_delimits_takes_every_count() {
    a_counted_take_performs_on_every_drive(Board {
        optional: true,
        ..PLAIN
    });
}

#[test]
fn a_without_end_offer_beside_soul_warden_takes_every_count() {
    a_counted_take_performs_on_every_drive(BOLT_AND_WARDEN);
}

#[test]
fn a_without_end_offer_with_soul_warden_ordered_first_takes_every_count() {
    a_counted_take_performs_on_every_drive(Board {
        first: Some("Soul Warden"),
        ..BOLT_AND_WARDEN
    });
}

#[test]
fn a_without_end_offer_over_wood_elves_shuffle_takes_every_count() {
    a_counted_take_performs_on_every_drive(Board {
        p1_cards: P1_SHORTENER,
        detect_from: 10,
        ..WOOD_ELVES
    });
}

/// CR 733.2a: a declined offer hands P0 priority; P1 may then use its out, after which the loop
/// is a draw, and a loop left alone is offered again.
#[test]
fn a_declined_offer_without_end_leaves_the_out_and_is_offered_again() {
    let Some(mut runner) = at_a_without_end_offer() else {
        return;
    };
    runner.act(GameAction::DeclineShortcut).expect("decline");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "{:?}",
        runner.state().waiting_for
    );
    for _ in 0..20 {
        if matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass");
    }
    bolt_p0_then_draw(&mut runner);

    let Some(mut again) = at_a_without_end_offer() else {
        return;
    };
    again.act(GameAction::DeclineShortcut).expect("decline");
    assert!(
        matches!(pass_on(&mut again, 60), WaitingFor::LoopShortcut { .. }),
        "{:?}",
        again.state().waiting_for
    );
}

/// CR 733.2a: a counted declaration past the offer's capacity is refused; P0 gets priority and
/// the window does not offer the period again, while a loop left alone is offered again.
#[test]
fn a_refused_declaration_without_end_is_not_offered_again_at_its_window() {
    let Some(mut runner) = at_a_without_end_offer() else {
        return;
    };
    let WaitingFor::LoopShortcut { schema, .. } = &runner.state().waiting_for else {
        unreachable!("at an offer");
    };
    assert_eq!(schema.iteration_count, IterationCount::WithoutEnd);
    let past = IterationCount::Fixed(schema.deliverable_capacity + 1);
    runner
        .act(declare(past))
        .expect("a refused declaration hands priority back");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "{:?}",
        runner.state().waiting_for
    );
    assert!(
        matches!(pass_on(&mut runner, 60), WaitingFor::LoopShortcut { .. }),
        "{:?}",
        runner.state().waiting_for
    );
}

/// CR 733.2a + CR 733.2b: the interaction publishes the proposal's count, answers its
/// acceptance with the declaration, and offers the responder every place to shorten it.
#[test]
fn a_proposal_without_end_is_published_and_answered_through_the_interaction() {
    let Some(mut runner) = at_a_without_end_offer() else {
        return;
    };
    let mut offered = runner.state().clone();
    bind_interaction_authority(
        &mut offered,
        InteractionSessionId("without-end-offer".into()),
    )
    .expect("bind");
    let view = derive_viewer_interaction(&offered, &filter_state_for_viewer(&offered, P0), P0);
    assert_eq!(view.availability, InteractionAvailability::InputRequired);
    let opportunity = view.opportunities.first().expect("P0 is asked");
    assert!(
        matches!(
            &opportunity.response,
            InteractionOpportunityResponse::Schema {
                spec: InteractionResponseSpec::Shortcut {
                    count: InteractionShortcutCountSpec::WithoutEnd,
                    points,
                    allow_decline: true,
                    ..
                },
                ..
            } if points.is_empty()
        ),
        "{:?}",
        opportunity.response
    );
    let resolved = resolve_interaction_response(
        &offered,
        P0,
        &InteractionSubmission {
            interaction_id: opportunity.interaction_id.clone(),
            response: InteractionResponse::Shortcut {
                decision: InteractionShortcutDecision::AcceptSuggested,
                pins: Vec::new(),
            },
        },
    )
    .expect("accepting the suggestion resolves");
    assert_eq!(resolved, DECLARE_WITHOUT_END);

    runner.act(DECLARE_WITHOUT_END).expect("declare");
    let mut declared = runner.state().clone();
    bind_interaction_authority(
        &mut declared,
        InteractionSessionId("without-end-reply".into()),
    )
    .expect("bind");
    let reply = derive_viewer_interaction(&declared, &filter_state_for_viewer(&declared, P1), P1);
    let opportunity = reply.opportunities.first().expect("P1 is asked");
    assert!(
        matches!(
            opportunity.response,
            InteractionOpportunityResponse::Schema {
                spec: InteractionResponseSpec::ShortcutReply {
                    min_iteration: 0,
                    max_iteration: u32::MAX,
                    ..
                },
                ..
            }
        ),
        "{:?}",
        opportunity.response
    );
}

/// CR 603.3b + CR 701.24a: with Animate Dead's trigger first, Wood Elves' trigger is buried each
/// cycle, and the order that resolves it first shuffles a library no player knows, which recurs by
/// its cards, so every order continues and the loop is a draw; Off runs on.
#[test]
fn a_shuffle_buried_under_animate_deads_trigger_is_a_draw() {
    a_buried_shuffle_is_a_draw(BURIED_WOOD_ELVES);
}

const BURIED_WOOD_ELVES: Board = Board {
    wood_elves: Some(10),
    first: Some("Animate Dead"),
    ..PLAIN
};

/// Asserts every drive at `board`, with Wood Elves' trigger buried under Animate Dead's, draws the
/// game, and that Off runs on.
fn a_buried_shuffle_is_a_draw(board: Board) {
    for drive in EVERY_DRIVE {
        let Some(run) = run(board, LoopDetectionMode::Interactive, drive, 40) else {
            return;
        };
        assert_eq!(run.terminal, Terminal::GameOver(None), "{drive:?}");
        assert!(
            run.prompted("OrderTriggers") >= 1,
            "{drive:?}: reach: the triggers were ordered"
        );
        assert!(run.entries >= 1, "{drive:?}: reach: the Dragon entered");
    }
    for drive in EVERY_DRIVE {
        if run_off(board, drive, 40).is_none() {
            return;
        }
    }
}

/// CR 701.23f + CR 104.4b: under P1's Aven Mindcensor ("If an opponent would search a library,
/// that player searches the top four cards of that library instead.") Wood Elves' search reads
/// four Swamps, which hold no Forest, so every order still continues and the loop is a draw.
#[test]
fn a_buried_shuffle_under_aven_mindcensor_is_a_draw() {
    a_buried_shuffle_is_a_draw(Board {
        p1_cards: &["Aven Mindcensor"],
        ..BURIED_WOOD_ELVES
    });
}

/// CR 724.5 + CR 104.4b: under P1's Opposition Agent ("You control your opponents while they're
/// searching their libraries.") P1 makes Wood Elves' search's decisions over a library of Swamps,
/// which holds no Forest to find, so every order still continues and the loop is a draw.
#[test]
fn a_buried_shuffle_under_opposition_agent_is_a_draw() {
    a_buried_shuffle_is_a_draw(Board {
        p1_cards: &["Opposition Agent"],
        ..BURIED_WOOD_ELVES
    });
}

const WOOD_ELVES: Board = Board {
    wood_elves: Some(10),
    ..PLAIN
};

/// CR 701.23f + CR 733.2a: Wood Elves' search under P1's Aven Mindcensor ("If an opponent would
/// search a library, that player searches the top four cards of that library instead.") records
/// no answer, so the shortcut fixes no pick and the shuffle is still offered.
#[test]
fn a_shuffle_under_aven_mindcensor_is_offered() {
    a_shuffle_is_offered_beside(&["Aven Mindcensor"]);
}

/// CR 724.5 + CR 733.2a: Wood Elves' search under P1's Opposition Agent ("You control your
/// opponents while they're searching their libraries.") records no answer, so the shortcut fixes
/// no pick and the shuffle is still offered.
#[test]
fn a_shuffle_under_opposition_agent_is_offered() {
    a_shuffle_is_offered_beside(&["Opposition Agent"]);
}

/// CR 701.23b + CR 733.2a: P0's Scholarship Sponsor ("When this creature enters, each player who
/// controls fewer lands than the player who controls the most lands searches their library for a
/// number of basic land cards less than or equal to the difference, puts those cards onto the
/// battlefield tapped, then shuffles.") returns with the loop, and P0's recorded answer finds no
/// card, so the shortcut fixes no pick in P0's library and the loop is offered.
#[test]
fn a_recorded_empty_find_is_offered() {
    let board = Board {
        p0_cards: &["Scholarship Sponsor"],
        p1_cards: &["Swamp", "Swamp", "Swamp"],
        finds_nothing: Some(P0),
        ..PLAIN
    };
    let mut scoped_searches = 0;
    let Some(run) = run_observed(
        board,
        LoopDetectionMode::Interactive,
        Drive::Pass,
        40,
        |state| {
            if matches!(
                state.waiting_for,
                WaitingFor::SearchChoice { player: P0, .. }
            ) && state.pending_scoped_library_search.is_some()
            {
                scoped_searches += 1;
            }
        },
    ) else {
        return;
    };
    assert!(
        scoped_searches >= 1,
        "reach: P0 answered Scholarship Sponsor's scoped search"
    );
    assert_eq!(
        run.terminal,
        Terminal::Offer {
            predicted_winner: None,
            mandatory: false
        }
    );
}

/// Terramorphic Expanse ("{T}, Sacrifice this land: Search your library for a basic land card, put
/// it onto the battlefield tapped, then shuffle."), held from the start, so P1 has a game choice
/// at every place it may name (CR 733.2b) that reaches only its own library.
const P1_SHORTENER: &[&str] = &["Terramorphic Expanse"];

/// Asserts P0 is offered a draw without end over their shuffled library beside `p1_cards`.
fn a_shuffle_is_offered_beside(p1_cards: &'static [&'static str]) {
    let board = Board {
        p1_cards,
        ..WOOD_ELVES
    };
    let Some(offered) = run(board, LoopDetectionMode::Interactive, Drive::Pass, 60) else {
        return;
    };
    assert_out_offer(&offered, "passing");
    assert_eq!(counted_take(offered.state()), CountedTake::Performs);
    assert_eq!(
        offered.state().library_of(P0).len(),
        10,
        "reach: P0's library kept its cards"
    );
}

/// Asserts every drive at `board` stops at P0's offer of a draw without end over its shuffled
/// library, that every player accepting it draws the game, and that Off runs on; the board offered.
fn a_shuffle_is_offered(board: Board) -> Option<GameState> {
    let board = Board {
        detect_from: 10,
        ..board
    };
    let offered = offered_on_every_drive(
        board,
        &[Pick::First],
        "OrderTriggers",
        1,
        CountedTake::Performs,
    )?;
    let state = offered.state().clone();
    assert_eq!(
        state.library_of(P0).len(),
        10,
        "reach: P0's library kept its cards"
    );
    assert!(
        state.rng.get_word_pos() > 0,
        "reach: the shuffles drew randomness"
    );
    offer_accepted_is_a_draw(offered);
    for drive in EVERY_DRIVE {
        run_off(board, drive, 40)?;
    }
    Some(state)
}

/// CR 701.24a + CR 733.2a: Wood Elves' trigger finds no Forest and shuffles P0's library each
/// cycle, and nothing reads the order, so the period differs only in randomness and is offered,
/// never declared.
#[test]
fn a_shuffle_no_player_observes_is_offered() {
    a_shuffle_is_offered(WOOD_ELVES);
}

/// CR 701.24a + CR 733.2a + CR 733.4: the same shuffle over damage history play wrote earlier
/// in the turn: P0 cast Shock ("Shock deals 2 damage to any target.") at P1 twice before the
/// loop began. The mandatory replay settles the same performing take, over a journal of real
/// rows.
#[test]
fn a_shuffle_over_real_damage_history_is_offered() {
    let board = Board {
        shocks: true,
        ..WOOD_ELVES
    };
    let Some(offered) = a_shuffle_is_offered(board) else {
        return;
    };
    assert_eq!(
        offered.damage_dealt_this_turn.len(),
        2,
        "reach: both Shocks wrote their journal rows"
    );
}

/// CR 701.24a + CR 733.2a: P1's Lightning Bolt beside the shuffle is an out, so the period is
/// offered.
#[test]
fn a_shuffle_beside_an_out_is_offered() {
    a_shuffle_is_offered(Board {
        optional: true,
        ..WOOD_ELVES
    });
}

/// CR 104.4b + CR 733.4: shuffling a one-card library draws no randomness, so the period repeats
/// exactly and is a draw; Off runs on.
#[test]
fn a_shuffle_of_a_one_card_library_is_a_draw() {
    let board = Board {
        wood_elves: Some(1),
        ..PLAIN
    };
    let Some(run) = run(board, LoopDetectionMode::Interactive, Drive::Pass, 40) else {
        return;
    };
    assert_eq!(run.terminal, Terminal::GameOver(None));
    assert!(run.entries >= 2, "reach: the Dragon entered at least twice");
    assert_eq!(run.state().rng.get_word_pos(), 0, "reach: no shuffle drew");
    run_off(board, Drive::Pass, 40);
}

/// The published residual of the offer at `state`.
fn offered_residual(state: &GameState) -> &engine::analysis::resource::BoardDelta {
    match &state.waiting_for {
        WaitingFor::LoopShortcut { certificate, .. } => &certificate.residual_board_delta,
        other => panic!("no offer: {other:?}"),
    }
}

/// Asserts every drive at `board`, whose loop flips a coin or rolls a die each cycle, stops at
/// P0's offer of a draw without end with counted take `take`, publishing no residual, after at
/// least `tokens` tokens entered; that every player accepting it draws the game; and that Off runs
/// on. Returns each drive's offered board.
fn a_random_outcome_is_offered(board: Board, take: CountedTake, tokens: usize) -> Vec<GameState> {
    let board = Board {
        detect_from: 10,
        ..board
    };
    let Some(mut runs) = offers_on_every_drive(board, &[Pick::First], "OrderTriggers", 1, take)
    else {
        return Vec::new();
    };
    let offers = runs.iter().map(|run| run.state().clone()).collect();
    let offered = runs.remove(0);
    let state = offered.state();
    assert!(
        state.rng.outcome_draws() > 0,
        "reach: the trigger drew an outcome"
    );
    // CR 705.1 + CR 706.1: the replay saw one outcome of many, so no fixed repetition states it.
    assert_eq!(offered_signature(state), None);
    assert!(offered.entries >= 1, "reach: the Dragon entered");
    assert!(
        offered.token_entries >= tokens,
        "reach: {tokens} tokens entered, got {}",
        offered.token_entries
    );
    assert_eq!(
        offered_residual(state),
        &engine::analysis::resource::BoardDelta::default()
    );
    // CR 705.1 + CR 706.1: nothing is stated of a repetition its holder's view cannot replay
    // without an outcome.
    assert_eq!(
        crate::loop_period_remade_token_source::p0_period(state),
        None
    );
    let WaitingFor::LoopShortcut { certificate, .. } = &state.waiting_for else {
        unreachable!("an offer")
    };
    assert!(certificate.period_objects.is_empty());
    offer_accepted_is_a_draw(offered);
    for drive in EVERY_DRIVE {
        if run_off(board, drive, 40).is_none() {
            break;
        }
    }
    offers
}

const FIRECAT: Board = Board {
    p0_cards: &["Crazed Firecat"],
    ..PLAIN
};

const GOBLINS: Board = Board {
    p0_cards: &["Swarming Goblins"],
    ..PLAIN
};

/// Dee Kay, Finder of the Lost's Oracle text.
const DEE_KAY: &str = "When Dee Kay enters, open an Attraction.\nWhenever you roll a 2, each \
                       opponent loses 1 life and you gain 1 life.\nWhenever you roll a 4, you may \
                       tap or untap target artifact or creature.\nWhenever you roll a 6, return \
                       target creature card from your graveyard to your hand.";

/// Earth-Cult Elemental's Oracle text.
const EARTH_CULT: &str = "Siege Monster — When this creature enters, roll a d20.\n1—9 | Each \
                          player sacrifices a permanent of their choice.\n10—19 | Each opponent \
                          sacrifices a permanent of their choice.\n20 | Each opponent sacrifices \
                          two permanents of their choice.";

/// Asserts every drive at `board`, whose loop flips a coin or rolls a die each cycle, is a draw
/// after the trigger drew an outcome, and that Off runs on.
fn a_random_outcome_is_drawn(board: Board) {
    let board = Board {
        detect_from: 10,
        ..board
    };
    for drive in EVERY_DRIVE {
        let Some(run) = run(board, LoopDetectionMode::Interactive, drive, 60) else {
            return;
        };
        assert_eq!(run.terminal, Terminal::GameOver(None), "{drive:?}");
        assert!(
            run.state().rng.outcome_draws() > 0,
            "{drive:?}: reach: the trigger drew an outcome"
        );
        assert!(run.entries >= 1, "{drive:?}: reach: the Dragon entered");
    }
    for drive in EVERY_DRIVE {
        if run_off(board, drive, 40).is_none() {
            return;
        }
    }
}

/// CR 104.4b + CR 733.4 + CR 705.1 + CR 400.7: Crazed Firecat ("When this creature enters, flip a
/// coin until you lose a flip. Put a +1/+1 counter on this creature for each flip you won.")
/// returns with Worldgorger Dragon each cycle. The flips write only the Firecat's counters, which
/// leave with it when the Dragon exiles it, and nothing else reads them, so with no out no flip is
/// a way to stop the loop and it is a draw.
#[test]
fn a_coin_flip_no_player_can_stop_is_a_draw() {
    a_random_outcome_is_drawn(FIRECAT);
}

/// CR 705.1 + CR 733.5: beside P1's Lightning Bolt and untapped Mountain, an out, the coin-flip
/// loop is offered.
#[test]
fn a_coin_flip_beside_an_out_is_offered() {
    a_random_outcome_is_offered(
        Board {
            optional: true,
            ..FIRECAT
        },
        CountedTake::Performs,
        0,
    );
}

/// CR 733.2a + CR 104.3a + CR 800.4a + CR 705.1: three seats. Animate Dead ("Return enchanted
/// creature card to the battlefield under your control and attach this Aura to it. When this Aura
/// leaves the battlefield, that creature's controller sacrifices it.") returns Worldgorger Dragon
/// ("When this creature enters, exile all other permanents you control. When this creature leaves
/// the battlefield, return the exiled cards to the battlefield under their owners' control."), and
/// Crazed Firecat ("When this creature enters, flip a coin until you lose a flip.") flips with each
/// return, so each repetition returns the Dragon once. Beside P1's Lightning Bolt ("Lightning Bolt
/// deals 3 damage to any target.") and untapped Mountain, an out, the mandatory loop is offered, not
/// drawn, and a take of 3 performs three repetitions. P2 owns and controls nothing the period uses;
/// its concession while the offer stands still changes the board the offer was made on, so the
/// offer is withdrawn: the take of 3 commits nothing and P0 gets priority. Passing plays the loop on,
/// and it is offered again on the board the concession left: a take of 3 performs three
/// repetitions.
#[test]
fn a_concession_withdraws_a_mandatory_offer_and_the_loop_is_offered_again() {
    let p2 = PlayerId(2);
    let board = Board {
        optional: true,
        seats: 3,
        ..FIRECAT
    };
    // P0's `Fixed(n)` at `offered`, accepted by every responder: the board after and the
    // repetitions the take performed.
    let taken = |offered: &GameState, n: u32, leg: &str| {
        let (mut state, mut events) = admitted(offered, P0, declare(IterationCount::Fixed(n)), leg);
        while let WaitingFor::RespondToShortcut { player, .. } = state.waiting_for {
            let accept = GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            };
            let (next, more) = admitted(&state, player, accept, leg);
            (state, events) = (next, [events, more].concat());
        }
        let performed = repetitions(&events);
        (state, performed)
    };
    let Some(built) = build(board, LoopDetectionMode::Interactive) else {
        return;
    };
    let (watched, animate, p0_mountain) = (built.watched, built.animate, built.p0_mountain);
    let offered = drive_built(built, board, Drive::Pass, 60, |_, _| {});
    assert_out_offer(&offered, "offered");
    assert_eq!(offered.state().players.len(), 3, "reach: three seats");
    assert_eq!(counted_take(offered.state()), CountedTake::Performs);
    let (state, performed) = taken(offered.state(), 3, "unconceded");
    assert_eq!(
        (performed, &state.waiting_for),
        (3, &WaitingFor::Priority { player: P0 }),
        "unconceded"
    );
    let mut conceded = offered.state().clone();
    apply(&mut conceded, p2, GameAction::Concede { player_id: p2 }).expect("P2 concedes");
    assert!(
        matches!(conceded.waiting_for, WaitingFor::LoopShortcut { .. }),
        "the offer stays open"
    );
    let (refused, performed) = taken(&conceded, 3, "withdrawn");
    assert_eq!(
        (performed, &refused.waiting_for),
        (0, &WaitingFor::Priority { player: P0 }),
        "withdrawn"
    );
    let again = drive_built(
        Built {
            runner: GameRunner::from_state(refused),
            watched,
            animate,
            p0_mountain,
        },
        board,
        Drive::Pass,
        60,
        |_, _| {},
    );
    assert_out_offer(&again, "offered again");
    let (state, performed) = taken(again.state(), 3, "offered again");
    assert_eq!(
        (performed, &state.waiting_for),
        (3, &WaitingFor::Priority { player: P0 }),
        "the take of the offer made again"
    );
}

/// CR 733.2a + CR 705.1: Crazed Firecat ("When this creature enters, flip a coin until you lose a
/// flip. Put a +1/+1 counter on this creature for each flip you won.") beside Simic Ascendancy
/// ("Whenever one or more +1/+1 counters are put on a creature you control, put that many growth
/// counters on this enchantment.") acts in the next repetition only if its first flip is won, so
/// neither the offer's certificate nor the statement its proposer is shown names anything.
#[test]
fn a_coin_flip_offer_states_nothing_the_next_flip_decides() {
    let statement = |seed| {
        let board = Board {
            p0_cards: &["Crazed Firecat", "Simic Ascendancy"],
            seed: Some(seed),
            ..PLAIN
        };
        let run = run(board, LoopDetectionMode::Interactive, Drive::Pass, 60)?;
        let state = run.state();
        let won = state.rng.clone().draw(RandomDraw::Outcome).random_bool(0.5);
        let per_cycle = [P0, P1].map(|viewer| {
            let view = filter_state_for_viewer(state, viewer);
            let WaitingFor::LoopShortcut { certificate, .. } = &view.waiting_for else {
                panic!("seed {seed}: no offer: {:?}", view.waiting_for)
            };
            certificate.per_cycle.clone()
        });
        let WaitingFor::LoopShortcut { certificate, .. } = &state.waiting_for else {
            unreachable!("seed {seed}: the views saw an offer")
        };
        let objects = certificate.period_objects.clone();
        let period = crate::loop_period_remade_token_source::p0_period(state);
        Some((won, per_cycle, objects, period))
    };
    let (Some(at_won), Some(at_lost)) = (statement(1), statement(3)) else {
        return;
    };
    assert!(
        at_won.0 && !at_lost.0,
        "reach: the next flip is won at one seed, lost at the other"
    );
    for (_, per_cycle, objects, period) in [at_won, at_lost] {
        assert!(per_cycle.iter().all(Option::is_none));
        assert!(objects.is_empty(), "{objects:?}");
        assert_eq!(period, None);
    }
}

/// CR 104.4b + CR 733.4 + CR 706.1 + CR 111.7: Swarming Goblins rolls a d20 each cycle and makes
/// one to three Goblin tokens, which Worldgorger Dragon exiles, where they cease to exist, and
/// nothing but the Dragon's exile reads them, so with no out no roll is a way to stop the loop and
/// it is a draw.
#[test]
fn a_die_roll_each_cycle_is_a_draw() {
    a_random_outcome_is_drawn(GOBLINS);
}

/// CR 603.2 + CR 706.1: P1's Soul Warden ("Whenever another creature enters, you gain 1 life.")
/// triggers on each Goblin token the d20 makes, so P1's life depends on the roll and outlasts the
/// cycle, and the die-roll loop is offered, never drawn.
#[test]
fn a_die_roll_another_players_trigger_reads_is_offered() {
    let board = Board {
        soul_warden: Some(P1),
        ..GOBLINS
    };
    for drive in EVERY_DRIVE {
        let Some(run) = run(board, LoopDetectionMode::Interactive, drive, 60) else {
            return;
        };
        assert_eq!(
            run.terminal,
            Terminal::Offer {
                predicted_winner: None,
                mandatory: false
            },
            "{drive:?}"
        );
        assert!(
            matches!(
                &run.state().waiting_for,
                WaitingFor::LoopShortcut { schema, .. }
                    if schema.iteration_count == IterationCount::WithoutEnd
            ),
            "{drive:?}"
        );
        assert!(
            run.state().rng.outcome_draws() > 0,
            "{drive:?}: reach: a d20 was rolled"
        );
        assert!(run.life(P1) > 20, "{drive:?}: reach: P1's life rose");
    }
}

/// CR 603.2 + CR 706.1: Dee Kay, Finder of the Lost ("Whenever you roll a 2, each opponent loses 1
/// life and you gain 1 life.") triggers on the d20 Swarming Goblins rolls, whatever tokens that
/// roll makes, so the reading of each mandatory span keeps the roll as randomness: no certificate
/// covers it and the loop is never drawn.
#[test]
fn a_die_roll_a_trigger_keyed_on_the_roll_reads_is_not_certified() {
    let board = Board {
        dee_kay: Some(P0),
        seed: Some(1),
        ..GOBLINS
    };
    let mut named = 0;
    let mut readings = Vec::new();
    let Some(run) = run_observed(
        board,
        LoopDetectionMode::Interactive,
        Drive::Pass,
        40,
        |state| {
            let Some(view) = engine::game::play_trace_view(state) else {
                return;
            };
            for &span in &view.named[named..] {
                if span.cause == NamingCause::MandatoryRecurrence {
                    readings.extend(mandatory_reading_for_tests(state, span));
                }
            }
            named = view.named.len();
        },
    ) else {
        return;
    };
    assert!(!readings.is_empty(), "reach: a mandatory span was read");
    for (certified, profile) in &readings {
        assert!(!certified, "{profile:?}");
        assert!(
            profile.members.contains(&LoopDecision::Random),
            "{profile:?}"
        );
    }
    assert_ne!(run.terminal, Terminal::GameOver(None));
}

/// CR 104.4b + CR 705.1 + CR 400.7: the coin-flip loop with no out is a draw on every seed in
/// `seeds`, whatever the flips: the Firecat may win flips or lose its first, which writes nothing,
/// and either way what any flip can write leaves with it. Loop detection starts at action
/// `detect_from`, so a seed whose proof is refused over and over is asked only at the end.
fn a_coin_flip_no_player_can_stop_is_drawn_on(
    seeds: std::ops::RangeInclusive<u64>,
    detect_from: usize,
) {
    for seed in seeds {
        let board = Board {
            seed: Some(seed),
            detect_from,
            ..FIRECAT
        };
        let Some(run) = run(board, LoopDetectionMode::Interactive, Drive::Pass, 60) else {
            return;
        };
        assert_eq!(run.terminal, Terminal::GameOver(None), "seed {seed}");
        assert!(
            run.state().rng.outcome_draws() > 0,
            "seed {seed}: reach: a coin was flipped"
        );
    }
}

#[test]
fn a_coin_flip_no_player_can_stop_is_a_draw_on_seeds_1_and_2() {
    a_coin_flip_no_player_can_stop_is_drawn_on(1..=2, 10);
}

#[test]
fn a_coin_flip_no_player_can_stop_is_a_draw_on_seeds_3_and_4() {
    a_coin_flip_no_player_can_stop_is_drawn_on(3..=4, 10);
}

#[test]
fn a_coin_flip_no_player_can_stop_is_a_draw_on_seeds_5_and_6() {
    a_coin_flip_no_player_can_stop_is_drawn_on(5..=6, 10);
}

#[test]
fn a_coin_flip_no_player_can_stop_is_a_draw_on_seeds_7_and_8() {
    a_coin_flip_no_player_can_stop_is_drawn_on(7..=8, 10);
}

// .config/nextest.toml gives seed 9 the CI runner to itself.
#[test]
fn a_coin_flip_no_player_can_stop_is_a_draw_on_seed_9() {
    a_coin_flip_no_player_can_stop_is_drawn_on(9..=9, 32);
}

#[test]
fn a_coin_flip_no_player_can_stop_is_a_draw_on_seed_10() {
    a_coin_flip_no_player_can_stop_is_drawn_on(10..=10, 10);
}

#[test]
fn a_coin_flip_no_player_can_stop_is_a_draw_on_seed_11() {
    a_coin_flip_no_player_can_stop_is_drawn_on(11..=11, 10);
}

/// CR 706.1 + CR 733.5 + CR 733.2a: beside P1's Lightning Bolt and untapped Mountain the die-roll
/// loop is offered, and on every drive P0's accepted `Fixed(3)` performs three cycles, each
/// resolving Swarming Goblins' trigger once, so it rolls exactly three d20s.
#[test]
fn a_die_roll_beside_an_out_is_offered() {
    let board = Board {
        optional: true,
        ..GOBLINS
    };
    let offers = a_random_outcome_is_offered(board, CountedTake::Performs, 1);
    for (drive, offered) in EVERY_DRIVE.iter().zip(&offers) {
        let leg = format!("{drive:?}");
        let (taken, _) = accepted_take(offered, 3, &leg);
        assert_eq!(
            taken.rng.outcome_draws() - offered.rng.outcome_draws(),
            3,
            "{leg}"
        );
    }
}

/// CR 733.2a + CR 705.1: at the coin-flip loop's offer beside P1's Lightning Bolt on every drive,
/// P0's accepted `Fixed(3)` performs three cycles, each resolving the Firecat's trigger once, which
/// flips until it loses one flip, so the take draws exactly the flips up to the third lost one.
#[test]
fn a_counted_take_of_a_coin_flip_loop_performs_its_count() {
    let board = Board {
        optional: true,
        detect_from: 10,
        ..FIRECAT
    };
    for drive in EVERY_DRIVE {
        let leg = format!("{drive:?}");
        let Some(offered) = run(board, LoopDetectionMode::Interactive, drive, 60) else {
            return;
        };
        assert_out_offer(&offered, &leg);
        let mut rng = offered.state().rng.clone();
        let (mut flips, mut lost) = (0, 0);
        while lost < 3 {
            flips += 1;
            lost += u64::from(!rng.draw(RandomDraw::Outcome).random_bool(0.5));
        }
        let (taken, _) = accepted_take(offered.state(), 3, &leg);
        assert_eq!(
            taken.rng.outcome_draws() - offered.state().rng.outcome_draws(),
            flips,
            "{leg}"
        );
    }
}

const INSTIGATOR: Board = Board {
    p0_cards: &["Goblin Instigator"],
    ..PLAIN
};

/// CR 104.4b + CR 733.4 + CR 111.7: Goblin Instigator ("When this creature enters, create a 1/1
/// red Goblin creature token.") returns with Worldgorger Dragon each cycle, and the Dragon exiles
/// the token in the next cycle, where it ceases to exist, so with no out nothing grows and the
/// loop is a draw on every drive, through no random outcome.
#[test]
fn a_token_made_and_exiled_every_cycle_is_a_draw() {
    for drive in EVERY_DRIVE {
        let Some(run) = run(INSTIGATOR, LoopDetectionMode::Interactive, drive, 60) else {
            return;
        };
        assert_eq!(run.terminal, Terminal::GameOver(None), "{drive:?}");
        assert!(
            run.token_entries >= 1,
            "{drive:?}: reach: a Goblin token entered"
        );
        assert_eq!(run.state().rng.outcome_draws(), 0, "{drive:?}");
    }
}

/// CR 733.5 + CR 733.2a: beside P1's Lightning Bolt and untapped Mountain, an out, the token loop
/// is offered with no predicted winner, and on every drive P0's accepted `Fixed(2)` performs two
/// cycles, each resolving Goblin Instigator's trigger once, so it creates exactly two Goblins.
#[test]
fn a_token_made_and_exiled_every_cycle_beside_an_out_is_offered() {
    let board = Board {
        optional: true,
        detect_from: 10,
        ..INSTIGATOR
    };
    let Some(offers) = offers_on_every_drive(
        board,
        &[Pick::First],
        "OrderTriggers",
        1,
        CountedTake::Performs,
    ) else {
        return;
    };
    for (drive, offered) in EVERY_DRIVE.iter().zip(&offers) {
        let leg = format!("{drive:?}");
        let (_, events) = accepted_take(offered.state(), 2, &leg);
        assert_eq!(goblin_tokens_created(&events), 2, "{leg}");
    }
}

const LIFE_REPLACEMENTS: &[&str] = &["Boon Reflection", "Angel of Vitality"];

/// Asserts that with `seat`'s Soul Warden, Boon Reflection and Angel of Vitality beside the loop,
/// and the first replacement order remembered, every drive is a draw with `seat` above 20 life,
/// and returns how many replacement orders each drive asked.
fn every_replacement_order_gains_life_is_drawn(seat: PlayerId) -> Option<Vec<usize>> {
    let board = Board {
        soul_warden: Some(seat),
        remember_order: true,
        ..PLAIN
    };
    let board = if seat == P0 {
        Board {
            p0_cards: LIFE_REPLACEMENTS,
            ..board
        }
    } else {
        Board {
            p1_cards: LIFE_REPLACEMENTS,
            ..board
        }
    };
    let mut asked = Vec::new();
    for drive in EVERY_DRIVE {
        let run = run(board, LoopDetectionMode::Interactive, drive, 80)?;
        assert_eq!(run.terminal, Terminal::GameOver(None), "{drive:?}");
        assert!(
            run.life(seat) > 20,
            "{drive:?}: reach: {seat:?} gained life"
        );
        asked.push(run.prompted("ReplacementChoice"));
    }
    Some(asked)
}

/// CR 616.1 + CR 104.4b: P1 remembers the order of Boon Reflection ("If you would gain life, you
/// gain twice that much life instead.") and Angel of Vitality ("... that much life plus 1
/// instead.") beside Soul Warden's life gain; every order gains life and none stops the loop, so
/// the remembered order is no decision and the loop is a draw on every drive.
#[test]
fn a_remembered_replacement_order_every_order_of_which_gains_life_is_a_draw() {
    let Some(asked) = every_replacement_order_gains_life_is_drawn(P1) else {
        return;
    };
    assert_eq!(
        asked,
        vec![1; EVERY_DRIVE.len()],
        "reach: the order is asked once"
    );
}

/// CR 616.1 + CR 400.7: on P0's side the Dragon exiles and returns both replacements as new
/// objects each cycle, so the order is asked again; every order gains life, so the loop is a draw.
#[test]
fn a_replacement_order_asked_every_cycle_whose_every_order_gains_life_is_a_draw() {
    let Some(asked) = every_replacement_order_gains_life_is_drawn(P0) else {
        return;
    };
    assert!(
        asked.iter().all(|&asked| asked >= 2),
        "reach: the order is asked again: {asked:?}"
    );
}

/// How many `counter`s P1's permanent named `name` holds; `None` once it is gone.
fn p1_counters(state: &GameState, name: &str, counter: &str) -> Option<u32> {
    let object = (state.battlefield.iter())
        .map(|id| &state.objects[id])
        .find(|object| object.controller == P1 && object.name == name)?;
    let kind = CounterType::Generic(counter.to_string());
    Some((object.counters(Reader::Outside).get(&kind).copied()).unwrap_or(0))
}

/// P0's Gibbering Fiend, whose trigger P0 orders to resolve first, against P1's Nine Lives with no
/// counters on it.
const NINE_LIVES: Board = Board {
    p0_cards: &["Gibbering Fiend"],
    p1_cards: &["Nine Lives"],
    first: Some("Gibbering Fiend"),
    ..PLAIN
};

/// CR 104.4b + CR 603.8: P1 controls Nine Lives ("If a source would deal damage to you, prevent
/// that damage and put an incarnation counter on this enchantment. / When there are nine or more
/// incarnation counters on this enchantment, exile it. / When this enchantment leaves the
/// battlefield, you lose the game."), and Gibbering Fiend ("When this creature enters, it deals 1
/// damage to each opponent.") returns each cycle, putting one counter on Nine Lives. The ninth ends
/// the loop, so it is never a draw, with loop detection on or off.
#[test]
fn a_loop_nine_lives_will_end_is_not_a_draw() {
    for mode in MODES {
        let mut most = 0;
        let Some(run) = run_observed(NINE_LIVES, mode, Drive::Pass, 120, |state| {
            most = most.max(p1_counters(state, "Nine Lives", "incarnation").unwrap_or(0));
        }) else {
            return;
        };
        assert_eq!(run.terminal, Terminal::GameOver(Some(P0)), "{mode:?}");
        assert!(
            most >= 8,
            "{mode:?}: reach: Nine Lives grew to {most} counters"
        );
    }
}

/// CR 104.4b + CR 603.8: P1 controls Transcendence ("You don't lose the game for having 0 or less
/// life. / When you have 20 or more life, you lose the game. / Whenever you lose life, you gain 2
/// life for each 1 life you lost.") and Soul Warden. Twenty life ends the loop, so it is never a
/// draw, with loop detection on or off.
#[test]
fn a_loop_transcendence_will_end_is_not_a_draw() {
    let board = Board {
        soul_warden: Some(P1),
        p1_cards: &["Transcendence"],
        p1_life: 15,
        ..PLAIN
    };
    for mode in MODES {
        let Some(run) = run(board, mode, Drive::Pass, 90) else {
            return;
        };
        assert_ne!(run.terminal, Terminal::GameOver(None), "{mode:?}");
        assert_eq!(run.terminal, Terminal::GameOver(Some(P0)), "{mode:?}");
    }
}

/// P1's Soul Warden and Serra Ascendant beside the loop, P1 four life short of its threshold.
const ASCENDANT: Board = Board {
    soul_warden: Some(P1),
    p1_cards: &["Serra Ascendant"],
    p1_life: 26,
    ..PLAIN
};

/// CR 104.4b + CR 611.3a: P1's Serra Ascendant ("As long as you have 30 or more life, this creature
/// gets +5/+5 and has flying.") switches as Soul Warden gains P1 life, and that ends nothing: the
/// loop is a draw once P1 has 30 life.
#[test]
fn a_loop_past_a_harmless_threshold_is_a_draw() {
    let Some(run) = run(ASCENDANT, LoopDetectionMode::Interactive, Drive::Pass, 90) else {
        return;
    };
    assert_eq!(run.terminal, Terminal::GameOver(None));
    assert!(run.life(P1) >= 30, "drawn at {} life", run.life(P1));
    run_off(ASCENDANT, Drive::Pass, 60);
}

/// P1's Soul Warden and Prize Pig beside the loop.
const PRIZE_PIG: Board = Board {
    soul_warden: Some(P1),
    p1_cards: &["Prize Pig"],
    ..PLAIN
};

/// CR 104.4b + CR 608.2c: P1's Prize Pig ("Whenever you gain life, put that many ribbon counters on
/// this creature. Then if there are three or more ribbon counters on this creature, remove those
/// counters and untap it.") nears three counters and is reset, over and over, so the loop is a
/// draw.
#[test]
fn a_loop_whose_condition_keeps_resetting_is_a_draw() {
    let mut ribbons: Vec<u32> = Vec::new();
    let Some(run) = run_observed(
        PRIZE_PIG,
        LoopDetectionMode::Interactive,
        Drive::Pass,
        130,
        |state| ribbons.extend(p1_counters(state, "Prize Pig", "ribbon")),
    ) else {
        return;
    };
    assert_eq!(run.terminal, Terminal::GameOver(None));
    let full = (ribbons.iter().position(|&held| held == 2)).expect("reach: two ribbon counters");
    assert!(
        ribbons[full..].contains(&0),
        "reach: the counters were removed"
    );
    run_off(PRIZE_PIG, Drive::Pass, 60);
}

/// CR 104.4b + CR 614.1a: P1's Phial of Galadriel ("If you would gain life while you have 5 or less
/// life, you gain twice that much life instead.") doubles Soul Warden's gains at 1, 3 and 5 life,
/// and the loop is a draw once P1 is past its threshold, at 7.
#[test]
fn a_loop_past_a_replacements_threshold_is_a_draw() {
    let board = Board {
        soul_warden: Some(P1),
        p1_cards: &["Phial of Galadriel"],
        p1_life: 1,
        ..PLAIN
    };
    let Some(run) = run(board, LoopDetectionMode::Interactive, Drive::Pass, 90) else {
        return;
    };
    assert_eq!(run.terminal, Terminal::GameOver(None));
    assert_eq!(run.life(P1), 7);
    run_off(board, Drive::Pass, 60);
}

/// CR 104.4b + CR 603.2b: Felidar Sovereign's ability triggers as P1's upkeep begins, which a loop
/// inside P0's main phase never reaches, so P1's life rising toward 40 does not delay the draw.
#[test]
fn a_loop_an_upkeep_condition_cannot_end_is_a_draw() {
    let board = Board {
        soul_warden: Some(P1),
        p1_from_oracle: &[(
            "Felidar Sovereign",
            4,
            6,
            "Vigilance (Attacking doesn't cause this creature to tap.)\nLifelink (Damage dealt by \
             this creature also causes you to gain that much life.)\nAt the beginning of your \
             upkeep, if you have 40 or more life, you win the game.",
        )],
        ..PLAIN
    };
    let Some(run) = run(board, LoopDetectionMode::Interactive, Drive::Pass, 90) else {
        return;
    };
    assert_eq!(run.terminal, Terminal::GameOver(None));
    assert!(
        (21..40).contains(&run.life(P1)),
        "drawn at {} life",
        run.life(P1)
    );
    let sovereign = owned_in(run.state(), P1, "Felidar Sovereign", Zone::Battlefield);
    assert!(
        functioning_comparator_seats_for_tests(run.state())
            .iter()
            .any(|(source, _)| *source == sovereign),
        "reach: its condition is read"
    );
    run_off(board, Drive::Pass, 60);
}

/// CR 402.3 + CR 104.4b: P1 holds Avatar of Hope ("If you have 3 or less life, this spell costs {6}
/// less to cast. / Flying / This creature can block any number of creatures.") or a Swamp, which P0
/// can't tell apart. P1's life passing 3 changes only the Avatar's cost, and waiting for it would
/// show P0 the card, so both loops are drawn at the same frame.
#[test]
fn a_threshold_on_a_card_in_hand_does_not_delay_the_draw() {
    let leg = |hand: &'static [&'static str]| {
        (
            Board {
                soul_warden: Some(P1),
                p1_life: 1,
                p1_hand: hand,
                ..PLAIN
            },
            &no_setup as &dyn Fn(&mut GameState),
        )
    };
    let Some(legs) = p0_frames([leg(&["Avatar of Hope"]), leg(&["Swamp"])]) else {
        return;
    };
    assert_p0_sent_the_same(&legs, DRAWN);
    let run = &legs[0].0;
    assert_eq!(run.life(P1), 2, "drawn before P1's life passes 3");
    let avatar = owned_in(run.state(), P1, "Avatar of Hope", Zone::Hand);
    assert!(
        functioning_comparator_seats_for_tests(run.state())
            .iter()
            .any(|(source, _)| *source == avatar),
        "reach: its condition functions in hand"
    );
}

/// Drives `board`, declining each offer, up to its first offer of a draw without end, and returns
/// each offered board with the count it names.
fn offers_until_without_end(board: Board) -> Option<Vec<(GameState, IterationCount)>> {
    let mut runner = build(board, LoopDetectionMode::Interactive)?.runner;
    let mut offers = Vec::new();
    for _ in 0..20 {
        let prompt = pass_on(&mut runner, 130);
        assert!(
            matches!(prompt, WaitingFor::LoopShortcut { .. }),
            "after {} offers: {prompt:?}",
            offers.len()
        );
        let count = offered_count(runner.state()).clone();
        let last = count == IterationCount::WithoutEnd;
        offers.push((runner.state().clone(), count));
        if last {
            return Some(offers);
        }
        runner.act(GameAction::DeclineShortcut).expect("decline");
    }
    panic!("no offer of a draw without end in {} offers", offers.len());
}

/// CR 733.2a + CR 611.3a: beside P0's out, the loop nearing Serra Ascendant's threshold is offered
/// a finite count below 30 life, and a draw without end from 30 life on.
#[test]
fn an_offer_short_of_a_threshold_names_a_count() {
    let Some(offers) = offers_until_without_end(Board {
        p0_out: true,
        ..ASCENDANT
    }) else {
        return;
    };
    assert!(offers.len() >= 2, "reach: an offer below the threshold");
    for (state, count) in &offers {
        let life = state.players[P1.0 as usize].life;
        assert_eq!(
            *count == IterationCount::WithoutEnd,
            life >= 30,
            "{count:?} at {life} life"
        );
    }
}

/// CR 733.2a: beside P0's out, the Prize Pig loop's first offer names a finite count. What the
/// engine has seen of the counters outlives a declined offer, so a later one is a draw without end.
#[test]
fn a_declined_offer_keeps_how_near_the_loop_has_come() {
    let Some(offers) = offers_until_without_end(Board {
        p0_out: true,
        ..PRIZE_PIG
    }) else {
        return;
    };
    assert!(
        matches!(offers[0].1, IterationCount::Fixed(_)),
        "{:?}",
        offers[0].1
    );
}

/// CR 733.2a + CR 603.8: beside P0's out, the Nine Lives loop is offered a finite count. A count of
/// 12 runs past the ninth counter from any start, so its take stops with P1 still in the game, and
/// playing on P1 loses.
#[test]
fn an_offer_before_nine_lives_ends_the_loop_is_no_draw() {
    let board = Board {
        p0_out: true,
        ..NINE_LIVES
    };
    let Some(run) = run(board, LoopDetectionMode::Interactive, Drive::Pass, 90) else {
        return;
    };
    assert!(
        matches!(run.terminal, Terminal::Offer { .. }),
        "{:?}",
        run.terminal
    );
    assert!(
        matches!(offered_count(run.state()), IterationCount::Fixed(_)),
        "{:?}",
        offered_count(run.state())
    );
    let taken = halted_take(run.state(), "Nine Lives");
    assert!(
        p1_counters(&taken, "Nine Lives", "incarnation").is_some_and(|held| held < 9),
        "the take stops with Nine Lives on the battlefield"
    );
    assert!(!taken.players[P1.0 as usize].is_eliminated);
    let mut runner = GameRunner::from_state(taken);
    let ended = (0..20)
        .find_map(|_| match pass_on(&mut runner, 90) {
            WaitingFor::LoopShortcut { .. } => {
                runner.act(GameAction::DeclineShortcut).expect("decline");
                None
            }
            prompt => Some(prompt),
        })
        .expect("the loop ends");
    assert_eq!(ended, WaitingFor::GameOver { winner: Some(P0) });
}

/// CR 733.2b + CR 701.24a: beside Wood Elves' shuffle, Poison-Tip Archer's drain is offered with
/// P1 as its predicted winner, not won outright.
#[test]
fn a_drain_beside_a_shuffle_is_offered_not_won() {
    let board = Board {
        archer: true,
        ..WOOD_ELVES
    };
    for drive in EVERY_DRIVE {
        let Some(run) = run(board, LoopDetectionMode::Interactive, drive, 60) else {
            return;
        };
        assert!(
            matches!(
                run.terminal,
                Terminal::Offer {
                    predicted_winner: Some(P1),
                    ..
                }
            ),
            "{drive:?}: {:?}",
            run.terminal
        );
        assert!(
            run.state().rng.get_word_pos() > 0,
            "{drive:?}: reach: the shuffles drew randomness"
        );
        assert!(
            (1..20).contains(&run.life(P0)),
            "{drive:?}: reach: P0 was drained before the drain ended"
        );
    }
}

const RAPTOR_DRIVES: [Drive; 4] = [
    Drive::Pass,
    Drive::UntilTurnBoundary,
    Drive::UntilStackEmpty,
    Drive::P0UntilStackEmpty,
];

/// `seat` casts its Lightning Bolt at Marauding Raptor; the Raptor dies and the turn moves on to
/// combat.
fn bolt_the_raptor_and_play_on(runner: &mut GameRunner, seat: PlayerId) {
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == seat),
        "{:?}",
        state.waiting_for
    );
    let bolt = state.players[seat.0 as usize]
        .hand
        .iter()
        .copied()
        .find(|id| state.objects[id].name == "Lightning Bolt")
        .expect("the seat holds its Bolt");
    let raptor = state
        .battlefield
        .iter()
        .copied()
        .find(|id| state.objects[id].name == "Marauding Raptor")
        .expect("the Raptor is on the battlefield");
    drop(runner.cast(bolt).target_object(raptor).commit());
    assert!(
        matches!(pass_on(runner, 200), WaitingFor::DeclareAttackers { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    let state = runner.state();
    assert_eq!(state.objects[&raptor].zone, Zone::Graveyard);
    assert_eq!(state.objects[&bolt].zone, Zone::Graveyard);
}

fn raptor_copies_keep_coming_off(board: Board) {
    for drive in RAPTOR_DRIVES {
        let Some(run) = run(board, LoopDetectionMode::Off, drive, 60) else {
            return;
        };
        assert_eq!(run.terminal, Terminal::BeatsExhausted, "Off {drive:?}");
        assert!(
            run.on_battlefield("Polyraptor").len() >= 4,
            "Off {drive:?}: reach: the copies kept coming"
        );
    }
}

fn raptor_full_yields_are_offered(board: Board) {
    let Some(terminal) = full_yield_drive_returns(board, 6, |run| run.terminal) else {
        return;
    };
    assert_eq!(
        terminal,
        Terminal::Offer {
            predicted_winner: None,
            mandatory: false
        },
        "FullYields"
    );
}

/// CR 733.5 + CR 733.2a: P1's Lightning Bolt kills Marauding Raptor (CR 704.5g), so the
/// token-copy loop is offered to P0 on every drive and accepting it draws; Off runs on.
#[test]
fn a_token_copy_loop_beside_p1s_bolt_is_offered() {
    let board = Board {
        optional: true,
        ..RAPTOR
    };
    for drive in RAPTOR_DRIVES {
        let leg = format!("{drive:?}");
        let Some(offered) = run(board, LoopDetectionMode::Interactive, drive, 60) else {
            return;
        };
        assert_out_offer(&offered, &leg);
        assert!(
            offered.on_battlefield("Polyraptor").len() >= 2,
            "{leg}: reach: a copy entered"
        );
        offer_accepted_is_a_draw(offered);

        let Some(mut shortened) = run(board, LoopDetectionMode::Interactive, drive, 60) else {
            return;
        };
        let stack = shortened.state().stack.len();
        shortened.runner.act(DECLARE_WITHOUT_END).expect("declare");
        shortened
            .runner
            .act(GameAction::RespondToShortcut {
                response: ShortcutResponse::Shorten { at_iteration: 0 },
            })
            .expect("the current place");
        assert_eq!(shortened.state().stack.len(), stack, "{leg}");
        bolt_the_raptor_and_play_on(&mut shortened.runner, P1);
    }
    raptor_full_yields_are_offered(board);
    raptor_copies_keep_coming_off(board);
}

/// CR 733.5 + CR 733.2a: P0's Lightning Bolt kills Marauding Raptor (CR 704.5g), so the
/// token-copy loop is offered to P0 on every drive, accepting it draws, and declining it lets P0
/// end it by play; Off runs on.
#[test]
fn a_token_copy_loop_beside_p0s_bolt_is_offered() {
    let board = Board {
        p0_out: true,
        ..RAPTOR
    };
    for drive in RAPTOR_DRIVES {
        let leg = format!("{drive:?}");
        let Some(offered) = run(board, LoopDetectionMode::Interactive, drive, 60) else {
            return;
        };
        assert_out_offer(&offered, &leg);
        assert!(
            offered.on_battlefield("Polyraptor").len() >= 2,
            "{leg}: reach: a copy entered"
        );
        offer_accepted_is_a_draw(offered);

        let Some(mut declined) = run(board, LoopDetectionMode::Interactive, drive, 60) else {
            return;
        };
        declined
            .runner
            .act(GameAction::DeclineShortcut)
            .expect("decline");
        bolt_the_raptor_and_play_on(&mut declined.runner, P0);
    }
    raptor_full_yields_are_offered(board);
    raptor_copies_keep_coming_off(board);
}

/// CR 733.5: beside P1's Bolt, the period without progress and the growth period are both
/// offered.
#[test]
fn a_period_without_progress_is_offered() {
    for board in [
        Board {
            optional: true,
            ..PLAIN
        },
        Board {
            optional: true,
            ..RAPTOR
        },
    ] {
        for drive in EVERY_DRIVE {
            let leg = format!("raptor={} {drive:?}", board.raptor);
            let Some(offered) = run(board, LoopDetectionMode::Interactive, drive, 60) else {
                return;
            };
            assert_out_offer(&offered, &leg);
        }
    }
}

/// CR 701.24a + CR 733.2a: with no out held, the shuffle's period is offered; Marauding Raptor's
/// growth period with no out is replayed and declared.
#[test]
fn an_offered_shuffle_period_and_a_drawn_growth_period() {
    let shuffling = Board {
        detect_from: 10,
        ..WOOD_ELVES
    };
    for drive in EVERY_DRIVE {
        let leg = format!("{drive:?}");
        let Some(offered) = run(shuffling, LoopDetectionMode::Interactive, drive, 60) else {
            return;
        };
        assert_out_offer(&offered, &leg);

        let before = play_trace_counters();
        let Some(declared) = run(RAPTOR, LoopDetectionMode::Interactive, drive, 60) else {
            return;
        };
        let replays = play_trace_counters().since(before).mandatory_replays;
        assert_eq!(declared.terminal, Terminal::GameOver(None), "{leg}");
        assert!(replays >= 1, "{leg}: reach: the growth period was replayed");
    }
}

/// CR 701.24a + CR 733.2a: Wood Elves' shuffle each cycle beside Lumberknot's +1/+1 counter at
/// each Dragon death, with no out held, is offered without end on every drive and accepting it
/// draws; Off runs on.
fn shuffle_beside_counter_growth_is_offered(drive: Drive) {
    let board = Board {
        lumberknot: true,
        ..WOOD_ELVES
    };
    let leg = format!("{drive:?}");
    let before = play_trace_counters();
    let Some(offered) = run(board, LoopDetectionMode::Interactive, drive, 60) else {
        return;
    };
    let replays = play_trace_counters().since(before).mandatory_replays;
    assert_out_offer(&offered, &leg);
    assert!(
        replays >= 1,
        "{leg}: reach: the witness replayed the period"
    );
    assert!(
        offered.counters_on("Lumberknot", CounterType::Plus1Plus1) >= 1,
        "{leg}: reach: Lumberknot grew"
    );
    assert!(
        offered.state().rng.get_word_pos() > 0,
        "{leg}: reach: the shuffles drew randomness"
    );
    offer_accepted_is_a_draw(offered);
    run_off(board, drive, 60);
}

#[test]
fn a_shuffle_beside_counter_growth_nothing_reads_passing_is_offered() {
    shuffle_beside_counter_growth_is_offered(Drive::Pass);
}

#[test]
fn a_shuffle_beside_counter_growth_nothing_reads_until_turn_boundary_is_offered() {
    shuffle_beside_counter_growth_is_offered(Drive::UntilTurnBoundary);
}

#[test]
fn a_shuffle_beside_counter_growth_nothing_reads_until_stack_empty_is_offered() {
    shuffle_beside_counter_growth_is_offered(Drive::UntilStackEmpty);
}

/// CR 733.2a: Board B with an out on either seat is offered, and on every drive P0's accepted
/// `Fixed(3)` performs three cycles, each making one Polyraptor copy that Marauding Raptor's 2
/// damage does not kill, so three more Polyraptors stand on the battlefield.
#[test]
fn a_counted_take_of_a_token_copy_loop_beside_an_out_performs_its_count() {
    for board in [
        Board {
            optional: true,
            ..RAPTOR
        },
        Board {
            p0_out: true,
            ..RAPTOR
        },
    ] {
        for drive in RAPTOR_DRIVES {
            let leg = format!("p0_out={} {drive:?}", board.p0_out);
            let Some(offered) = run(board, LoopDetectionMode::Interactive, drive, 60) else {
                return;
            };
            assert_out_offer(&offered, &leg);
            assert!(
                offered.on_battlefield("Polyraptor").len() >= 2,
                "{leg}: reach: a copy entered"
            );
            let (taken, _) = accepted_take(offered.state(), 3, &leg);
            let polyraptors = |state: &GameState| {
                state
                    .battlefield
                    .iter()
                    .filter(|id| state.objects[id].name == "Polyraptor")
                    .count()
            };
            assert_eq!(
                polyraptors(&taken),
                polyraptors(offered.state()) + 3,
                "{leg}"
            );
        }
    }
}

/// CR 733.2b: a counted proposal over Banisher Priest's choice reaches a response window only by a
/// restore, since its declaration is refused; restored, it keeps the offer's counted take, a later
/// place is refused with the window intact, and the current place gives P1 priority.
#[test]
fn a_restored_counted_proposal_over_a_choice_refuses_a_later_place() {
    let choice = UnperformableCause::UncontainedChoice;
    for board in [
        TWO_TARGETS,
        Board {
            first: Some("Animate Dead"),
            ..TWO_TARGETS
        },
    ] {
        let Some(offered) = run(board, LoopDetectionMode::Interactive, Drive::Pass, 60) else {
            return;
        };
        let leg = format!("{:?}", board.first);
        assert_out_offer(&offered, &leg);
        let (window, _) = admitted(&armed(offered.state()), P0, DECLARE_WITHOUT_END, &leg);
        {
            let count = IterationCount::Fixed(3);
            let leg = format!("{leg} {count:?}");
            let mut counted = window.clone();
            let WaitingFor::RespondToShortcut { proposal, .. } = &mut counted.waiting_for else {
                panic!("{leg}: {:?}", counted.waiting_for);
            };
            proposal.count = count.clone();
            let restored = serde_json::from_value::<PersistedGameState>(
                serde_json::to_value(&counted).expect("the window encodes"),
            )
            .expect("the window decodes")
            .into_game_state()
            .expect("the window restores");
            let WaitingFor::RespondToShortcut { proposal, .. } = &restored.waiting_for else {
                panic!("{leg}: {:?}", restored.waiting_for);
            };
            assert_eq!(proposal.count, count, "{leg}: reach: the counted proposal");
            assert_eq!(
                counted_take(&restored),
                CountedTake::Unperformable(choice),
                "{leg}"
            );
            assert_refused(&restored, P1, shorten_at(2), choice.reason(), &leg);
            let (current, _) = admitted(&restored, P1, shorten_at(0), &leg);
            assert!(
                priority_to(&current, P1),
                "{leg}: {:?}",
                current.waiting_for
            );
        }
    }
}

/// CR 701.24a + CR 733.2a: beside Soul Warden on either seat, the period the play trace names
/// holds no shuffle while its replay shuffles P0's library, so the period is offered, never
/// declared, and every player accepting it draws the game; Off runs on. The period is whole on
/// both seats, so a count is taken beside either Soul Warden (CR 603.6a: P0's Warden returns beside
/// Wood Elves each cycle and triggers twice per period). P0's accepted `Fixed(3)` performs three
/// cycles, in each of which Wood Elves and Worldgorger Dragon enter, so Soul Warden's controller
/// gains exactly 6 life (CR 603.2). P1's shortens are driven only where P1 holds Terramorphic
/// Expanse, since a responder names only places at which it has a game choice (CR 733.2b).
fn shuffle_only_the_replay_draws_is_offered(drive: Drive) {
    for (seat, p1_cards) in [(P1, P1_SHORTENER), (P0, &[][..]), (P0, P1_SHORTENER)] {
        let board = Board {
            soul_warden: Some(seat),
            p1_cards,
            detect_from: 10,
            ..WOOD_ELVES
        };
        let leg = format!("{seat:?} p1={p1_cards:?} {drive:?}");
        let before = play_trace_counters();
        let Some(offered) = run(board, LoopDetectionMode::Interactive, drive, 60) else {
            return;
        };
        let replays = play_trace_counters().since(before).mandatory_replays;
        assert_out_offer(&offered, &leg);
        assert!(
            replays >= 1,
            "{leg}: reach: the witness replayed the period"
        );
        assert!(
            offered.state().rng.get_word_pos() > 0,
            "{leg}: reach: the shuffles drew randomness"
        );
        if !p1_cards.is_empty() {
            assert_counted_take_performs(offered.state(), &leg);
        }
        let (taken, _) = accepted_take(offered.state(), 3, &leg);
        assert_eq!(
            taken.players[seat.0 as usize].life,
            offered.life(seat) + 6,
            "{leg}"
        );
        offer_accepted_is_a_draw(offered);
        run_off(board, drive, 60);
    }
}

#[test]
fn a_shuffle_only_the_replay_draws_passing_is_offered() {
    shuffle_only_the_replay_draws_is_offered(Drive::Pass);
}

#[test]
fn a_shuffle_only_the_replay_draws_until_turn_boundary_is_offered() {
    shuffle_only_the_replay_draws_is_offered(Drive::UntilTurnBoundary);
}

/// CR 603.5 + CR 603.6a + CR 733.2a: Suture Priest ("Whenever another creature you control
/// enters, you may gain 1 life. Whenever a creature an opponent controls enters, you may have that
/// player lose 1 life.") beside the Wood Elves loop triggers optionally on each creature entry,
/// and each frame at which its trigger tops a stack of three names no `TriggerTop` span: its
/// trigger's span starts at the
/// resolution with that frame's entry beneath it, which is the one span P0 is offered.
#[test]
fn an_optional_trigger_over_a_frame_entry_names_only_the_period_beneath_it() {
    let board = Board {
        p0_cards: &["Suture Priest"],
        p1_cards: P1_SHORTENER,
        ..WOOD_ELVES
    };
    let (mut named, mut priest_frames, mut priest_spans) = (0, 0, Vec::new());
    let Some(run) = run_observed(
        board,
        LoopDetectionMode::Interactive,
        Drive::Pass,
        120,
        |state| {
            let priest_on_top = state.stack.len() == 3
                && matches!(
                    state.stack.back().map(|entry| &entry.kind),
                    Some(StackEntryKind::TriggeredAbility { source_name, .. })
                        if source_name == "Suture Priest"
                );
            priest_frames += usize::from(priest_on_top);
            let Some(view) = engine::game::play_trace_view(state) else {
                return;
            };
            if priest_on_top {
                priest_spans.extend(
                    view.named
                        .iter()
                        .skip(named)
                        .filter(|span| span.cause == NamingCause::TriggerTop)
                        .copied(),
                );
            }
            named = view.named.len();
        },
    ) else {
        return;
    };
    assert!(
        priest_frames > 0,
        "reach: Suture Priest's trigger topped a stack of three"
    );
    assert_eq!(priest_spans, Vec::new());
    assert_eq!(
        run.terminal,
        Terminal::Offer {
            predicted_winner: None,
            mandatory: false
        }
    );
    let state = run.state();
    assert_eq!(counted_take(state), CountedTake::Performs);
    let view = engine::game::play_trace_view(state).expect("the offer reads its play trace");
    let span = view.offered.expect("the offer names its span");
    assert_eq!(
        (span.start, span.end, span.cause),
        (9, 32, NamingCause::TriggerTop)
    );
    let resolutions = view.entries[span.start..span.end]
        .iter()
        .filter(|entry| matches!(entry.kind, engine::game::EntryKind::Resolution { .. }))
        .count();
    assert_eq!(resolutions, 7);
}

#[test]
fn a_shuffle_only_the_replay_draws_until_stack_empty_is_offered() {
    shuffle_only_the_replay_draws_is_offered(Drive::UntilStackEmpty);
}

/// Banisher Priest against two Grizzly Bears, passed to P0's offer and declared without end: P1's
/// response window over a proposal no count above zero is taken from.
/// A responder window on a proposal WITHOUT END whose counted take performs: Wood Elves beside
/// P1's Soul Warden. A proposal without end has no ending point, so its places run past the
/// engine's budget — the one proposal shape whose published range does.
#[allow(dead_code)]
pub(crate) fn performing_without_end_window() -> Option<GameState> {
    let leg = "wood elves beside P1's soul warden";
    let board = Board {
        soul_warden: Some(P1),
        ..WOOD_ELVES
    };
    let offered = run(board, LoopDetectionMode::Interactive, Drive::Pass, 60)?;
    assert_out_offer(&offered, leg);
    assert_counted_take_performs(offered.state(), leg);
    Some(admitted(offered.state(), P0, DECLARE_WITHOUT_END, leg).0)
}

pub(crate) fn two_targets_without_end_window() -> Option<GameState> {
    let offered = run(TWO_TARGETS, LoopDetectionMode::Interactive, Drive::Pass, 60)?;
    assert_out_offer(&offered, "two targets");
    Some(
        admitted(
            &armed(offered.state()),
            P0,
            DECLARE_WITHOUT_END,
            "two targets",
        )
        .0,
    )
}

/// `seats` players in P0's main phase, P0 at `p0_life` casting Animate Dead on its Worldgorger
/// Dragon, P1 controlling Poison-Tip Archer: each Dragon death drains every opponent of P1 by 1.
/// With `beneath`, P2 is at its life and first casts its instant with one blue mana, every other
/// seat passing until P0 holds priority, and P0 casts Animate Dead over it through Leyline of
/// Anticipation ("You may cast spells as though they had flash.").
fn archer_drain(
    db: &'static engine::database::card_db::CardDatabase,
    p0_life: i32,
    seats: u8,
    beneath: Option<(i32, &str)>,
) -> (GameRunner, ObjectId) {
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(seats, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, p0_life);
    let dragon = scenario.add_real_card(P0, "Worldgorger Dragon", Zone::Graveyard, db);
    let animate = scenario.add_real_card(P0, "Animate Dead", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        (0..2)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    scenario.add_real_card(P1, "Poison-Tip Archer", Zone::Battlefield, db);
    let instant = beneath.map(|(life, instant)| {
        scenario.with_life(p2, life);
        scenario.add_real_card(P0, "Leyline of Anticipation", Zone::Battlefield, db);
        scenario.with_mana_pool(
            p2,
            vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![])],
        );
        scenario.add_real_card(p2, instant, Zone::Hand, db)
    });
    for seat in (0..seats).map(PlayerId) {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Swamp", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    if let Some(instant) = instant {
        while runner.state().waiting_for != (WaitingFor::Priority { player: p2 }) {
            runner
                .act(GameAction::PassPriority)
                .expect("the seat passes");
        }
        drop(runner.cast(instant).commit());
        while runner.state().waiting_for != (WaitingFor::Priority { player: P0 }) {
            runner
                .act(GameAction::PassPriority)
                .expect("the seat passes");
        }
        assert_eq!(
            runner.state().stack.len(),
            1,
            "reach: the instant is beneath"
        );
    }
    drop(runner.cast(animate).target_object(dragon).commit());
    (runner, animate)
}

/// One beat of the archer drain outside an offer: priority passes, and Animate Dead's trigger is
/// ordered first; `None` once P0's turn is over.
fn archer_beat(state: &GameState, beat: usize, animate: ObjectId) -> Option<GameAction> {
    Some(match &state.waiting_for {
        WaitingFor::Priority { .. }
            if state.stack.is_empty() && beat > 5 && state.active_player != P0 =>
        {
            return None;
        }
        WaitingFor::Priority { .. } => GameAction::PassPriority,
        WaitingFor::OrderTriggers { triggers, .. } => {
            let mut order: Vec<usize> = (0..triggers.len()).collect();
            order.sort_by_key(|&i| triggers[i].source_id != animate);
            GameAction::OrderTriggers { order }
        }
        _ => legal_actions(state).into_iter().next()?,
    })
}

fn archer_lives(state: &GameState) -> Vec<(i32, bool)> {
    state
        .players
        .iter()
        .map(|player| (player.life, player.is_eliminated))
        .collect()
}

/// `state`'s offer taken: `proposer` declares `count` with no template and every seat asked
/// accepts.
fn archer_take(state: &GameState, proposer: PlayerId, count: u32) -> GameState {
    let mut take = state.clone();
    apply(
        &mut take,
        proposer,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(count),
            template: None,
        },
    )
    .expect("the proposer declares");
    while let WaitingFor::RespondToShortcut { player, .. } = take.waiting_for.clone() {
        apply(
            &mut take,
            player,
            GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            },
        )
        .expect("accept");
    }
    take
}

/// CR 733.2a: the holder may suggest a shortcut, so declining one lets play go on rather than
/// offering the same period again. P0's Dragon and Animate Dead leave with P0, so the drain stops
/// there (CR 800.4a) and two players remain (CR 104.2a). P1's offer at P0 2 counts P0's
/// elimination as its second repetition, and taken, it ends at P1's priority (CR 733.2c).
#[test]
fn a_declined_breakable_drain_is_not_offered_again_and_plays_on() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, animate) = archer_drain(db, 6, 3, None);
    let mut offers = Vec::new();
    let mut p1_offer = None;
    for beat in 0..600 {
        let state = runner.state().clone();
        if let WaitingFor::LoopShortcut {
            proposer,
            predicted_winner,
            schema,
            ..
        } = &state.waiting_for
        {
            offers.push((*proposer, schema.iteration_count.clone(), *predicted_winner));
            if *proposer == P1 && archer_lives(&state) == [(2, false), (20, false), (16, false)] {
                let take = archer_take(&state, P1, 2);
                p1_offer = Some((
                    schema.iteration_count.clone(),
                    *predicted_winner,
                    take.waiting_for.clone(),
                    archer_lives(&take),
                ));
            }
            let mut declined = state.clone();
            apply(&mut declined, *proposer, GameAction::DeclineShortcut).expect("decline");
            assert!(
                !matches!(declined.waiting_for, WaitingFor::LoopShortcut { .. }),
                "offer {}: the decline re-offered at {:?}",
                offers.len(),
                archer_lives(&declined)
            );
            *runner.state_mut() = declined;
            continue;
        }
        let Some(action) = archer_beat(&state, beat, animate) else {
            break;
        };
        runner.act(action).expect("the drain plays on");
    }
    assert_eq!(
        offers.first(),
        Some(&(P0, IterationCount::Fixed(3), None)),
        "reach: the first offer"
    );
    assert!(offers.len() > 1, "reach: a later offer was declined too");
    assert_eq!(
        p1_offer,
        Some((
            IterationCount::Fixed(2),
            None,
            WaitingFor::Priority { player: P1 },
            vec![(0, true), (20, false), (14, false)]
        ))
    );
    assert_eq!(
        archer_lives(runner.state()),
        [(0, true), (20, false), (14, false)]
    );
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::GameOver { .. }
    ));
}

/// CR 704.5a + CR 800.4a + CR 733.2a: from P0 at 3 the loop is offered at P0's 2. One repetition
/// would leave P0 at 1 with the next drain on the stack, so P0 is offered nothing. P1 is offered
/// the two that end with P0 gone and no winner.
#[test]
fn a_drain_that_leaves_its_holder_no_round_to_respond_is_offered_to_the_next_seat() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, animate) = archer_drain(db, 3, 3, None);
    let mut taken = None;
    for beat in 0..600 {
        let state = runner.state().clone();
        if let WaitingFor::LoopShortcut {
            proposer,
            predicted_winner,
            schema,
            ..
        } = &state.waiting_for
        {
            assert_eq!(
                (
                    (*proposer, schema.iteration_count.clone(), *predicted_winner),
                    archer_lives(&state)
                ),
                (
                    (P1, IterationCount::Fixed(2), None),
                    vec![(2, false), (20, false), (19, false)]
                )
            );
            let take = archer_take(&state, P1, 2);
            taken = Some((take.waiting_for.clone(), archer_lives(&take)));
            *runner.state_mut() = take;
            continue;
        }
        let Some(action) = archer_beat(&state, beat, animate) else {
            break;
        };
        runner.act(action).expect("the drain plays on");
    }
    assert_eq!(
        taken,
        Some((
            WaitingFor::Priority { player: P1 },
            vec![(0, true), (20, false), (17, false)]
        ))
    );
    assert_eq!(
        archer_lives(runner.state()),
        [(0, true), (20, false), (17, false)]
    );
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::GameOver { .. }
    ));
}

/// Whether P2 has left the game and no spell, Opt included, is on the stack (Animate Dead resolved
/// before any drain).
fn opt_left_with_p2(state: &GameState) -> bool {
    state.players[2].is_eliminated
        && !state
            .stack
            .iter()
            .any(|entry| matches!(entry.kind, StackEntryKind::Spell { .. }))
}

/// CR 704.5a + CR 800.4a: P2, at 1 life, cast Opt ("Scry 1. (Look at the top card of your
/// library. You may put that card on the bottom.) / Draw a card.") before Animate Dead, so Opt
/// sits beneath the loop. Poison-Tip Archer's first drain takes P2 out of
/// the game and Opt leaves the stack with it; from then on each repetition drains only P0, so the
/// mandatory loop is won by P1 when it is first named after the departure, with P0 at 19.
#[test]
fn a_seat_leaving_beneath_a_drain_keeps_its_period_named() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, animate) = archer_drain(db, 20, 3, Some((1, "Opt")));
    let mut departed = false;
    for beat in 0..600 {
        let state = runner.state().clone();
        departed |= opt_left_with_p2(&state);
        if let WaitingFor::LoopShortcut { proposer, .. } = state.waiting_for {
            let mut declined = state.clone();
            apply(&mut declined, proposer, GameAction::DeclineShortcut).expect("decline");
            *runner.state_mut() = declined;
            continue;
        }
        let Some(action) = archer_beat(&state, beat, animate) else {
            break;
        };
        runner.act(action).expect("the drain plays on");
    }
    assert!(departed, "reach: P2 left and Opt is gone from the stack");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P1) }
    );
    assert_eq!(
        archer_lives(runner.state()),
        [(19, false), (20, false), (0, true)]
    );
}

/// CR 800.4a + CR 733.2a: the board above with a fourth seat at 20 and P0 at 6, every offer
/// declined by its proposer. A decline drops the proposer's plays from the window's trace, and
/// the period started before P2 left stays named across it, so the offers run as at the first.
#[test]
fn a_declined_offer_after_a_seat_left_keeps_its_period_named() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, animate) = archer_drain(db, 6, 4, Some((1, "Opt")));
    let mut offers = Vec::new();
    for beat in 0..600 {
        let state = runner.state().clone();
        if let WaitingFor::LoopShortcut {
            proposer, schema, ..
        } = &state.waiting_for
        {
            if offers.is_empty() {
                assert!(
                    opt_left_with_p2(&state),
                    "reach: P2 left and Opt is gone before the first offer"
                );
            }
            offers.push((
                *proposer,
                schema.iteration_count.clone(),
                state.players[0].life,
            ));
            let mut declined = state.clone();
            apply(&mut declined, *proposer, GameAction::DeclineShortcut).expect("decline");
            *runner.state_mut() = declined;
            continue;
        }
        let Some(action) = archer_beat(&state, beat, animate) else {
            break;
        };
        runner.act(action).expect("the drain plays on");
    }
    assert_eq!(
        offers.get(..3),
        Some(
            &[
                (P0, IterationCount::Fixed(3), 5),
                (P0, IterationCount::Fixed(3), 5),
                (P1, IterationCount::Fixed(5), 5),
            ][..]
        )
    );
}

/// The offer's count, deliverable capacity and measured repetition bound.
fn offer_schema(
    state: &GameState,
) -> (
    IterationCount,
    u32,
    engine::analysis::decision_template::RepetitionBound,
) {
    let WaitingFor::LoopShortcut { schema, .. } = &state.waiting_for else {
        panic!(
            "expected a loop-shortcut offer, got {:?}",
            state.waiting_for
        );
    };
    (
        schema.iteration_count.clone(),
        schema.deliverable_capacity,
        schema.repetition_bound,
    )
}

/// CR 733.2a: the offer's proposer, the priority holder it was minted at, and the other seat of
/// this two-player board, which answers it.
fn offer_seats(state: &GameState) -> (PlayerId, PlayerId) {
    let WaitingFor::LoopShortcut { proposer, .. } = state.waiting_for else {
        panic!(
            "expected a loop-shortcut offer, got {:?}",
            state.waiting_for
        );
    };
    (proposer, if proposer == P0 { P1 } else { P0 })
}

/// Sixty cards in P1's library, alternately Lightning Bolt ("Lightning Bolt deals 3 damage to any
/// target.") and Swamp.
const BOLTS_AND_SWAMPS: (usize, &[&str]) = (60, &["Lightning Bolt", "Swamp"]);
const SIXTY_SWAMPS: (usize, &[&str]) = (60, &["Swamp"]);

/// The Worldgorger Dragon and Animate Dead loop with Altar of the Brood ("Whenever another
/// permanent you control enters, each opponent mills a card.") under P0, milling P1's `library`.
const ALTAR_MILL: Board = Board {
    p0_cards: &["Altar of the Brood"],
    p1_library: BOLTS_AND_SWAMPS,
    ..PLAIN
};

/// The standing offer's per-repetition signature.
fn offered_signature(state: &GameState) -> Option<&PeriodSignature> {
    let WaitingFor::LoopShortcut { certificate, .. } = &state.waiting_for else {
        panic!(
            "expected a loop-shortcut offer, got {:?}",
            state.waiting_for
        );
    };
    certificate.per_cycle.as_ref()
}

/// The life one repetition of the offer at `state` moves, by seat.
fn per_cycle_life(state: &GameState) -> BTreeMap<PlayerId, i64> {
    let WaitingFor::LoopShortcut { certificate, .. } = &state.waiting_for else {
        panic!(
            "expected a loop-shortcut offer, got {:?}",
            state.waiting_for
        );
    };
    certificate
        .per_cycle
        .as_ref()
        .expect("the offer states its period")
        .period
        .delta
        .life
        .clone()
}

/// Asserts `board`'s loop replays a period, runs past P1 library 58, where the board without its
/// additions is offered, and is never offered, every period it replays refused; returns the run.
fn assert_mill_loop_never_offered(board: Board, leg: &str) -> Option<Run> {
    let played = run(board, LoopDetectionMode::Interactive, Drive::Pass, 40)?;
    assert_eq!(played.terminal, Terminal::BeatsExhausted, "{leg}");
    assert!(
        played.replays.iter().any(|&(_, _, replays)| replays > 0)
            && played.state().library_of(P1).len() < 58,
        "{leg}: reach: a period was replayed and the loop ran past the control's ask"
    );
    let verdicts = mill_loop_verdicts(&played);
    assert!(
        !verdicts.is_empty() && verdicts.iter().all(Result::is_err),
        "{leg}: {verdicts:?}"
    );
    Some(played)
}

fn mill_loop_verdicts(played: &Run) -> Vec<Result<(), OfferRefusal>> {
    confirm_for_tests(played.state())
        .into_iter()
        .map(|(_, verdict)| verdict.map(|_| ()))
        .collect()
}

/// [`assert_mill_loop_never_offered`], with the cover refusing a period.
fn assert_mill_loop_refused(board: Board, leg: &str) -> Option<Run> {
    let played = assert_mill_loop_never_offered(board, leg)?;
    let verdicts = mill_loop_verdicts(&played);
    assert!(
        verdicts.contains(&Err(OfferRefusal::Cover(
            ObjectGrowthVerdict::ResourceRecurrence(None)
        ))),
        "{leg}: {verdicts:?}"
    );
    Some(played)
}

/// CR 701.17a + CR 701.17b + CR 104.4b: Altar of the Brood mills P1 two cards each repetition
/// (the Dragon and Animate Dead enter), and nothing on the board makes a player lose. Milling an
/// empty library does nothing and loses no one, so once P1's library is empty the loop repeats
/// with nothing changing: the mandatory loop is a draw on either library. Each repetition mills a
/// card no player may look at (CR 401.2), so the engine rules the draw only once P1's library is
/// milled out (CR 104.4b + CR 733.2a).
#[test]
fn a_mandatory_mill_loop_is_a_draw_on_either_library() {
    for library in [(18, BOLTS_AND_SWAMPS.1), (18, SIXTY_SWAMPS.1)] {
        let leg = format!("{library:?}");
        let board = Board {
            p1_library: library,
            ..ALTAR_MILL
        };
        let Some(played) = run(board, LoopDetectionMode::Interactive, Drive::Pass, 600) else {
            return;
        };
        assert!(
            played.state().library_of(P1).len() < 18,
            "{leg}: reach: Altar milled P1"
        );
        assert_eq!(
            (&played.terminal, played.state().library_of(P1).len()),
            (&Terminal::GameOver(None), 0),
            "{leg}"
        );
    }
}

/// CR 701.17a + CR 603.2 + CR 401.2 + CR 104.4b: Glowing One ("Deathtouch / Whenever this
/// creature deals combat damage to a player, they get four rad counters. / Whenever a player mills
/// a nonland card, you gain 1 life.") under P1 gains P1 1 life for each nonland card Altar of the
/// Brood mills. That gain moves no player toward losing, so the mandatory mill loop is a draw on
/// either library, as it is without Glowing One. Each repetition mills a card no player may look at
/// (CR 401.2), so the engine rules the draw only once P1's library is milled out (CR 104.4b +
/// CR 733.2a).
#[test]
fn a_mill_observer_that_only_gains_its_controller_life_is_a_draw() {
    for library in [(18, BOLTS_AND_SWAMPS.1), (18, SIXTY_SWAMPS.1)] {
        let leg = format!("{library:?}");
        let board = Board {
            p1_cards: &["Glowing One"],
            p1_library: library,
            ..ALTAR_MILL
        };
        let Some(played) = run(board, LoopDetectionMode::Interactive, Drive::Pass, 600) else {
            return;
        };
        assert!(
            played.state().library_of(P1).len() < 18,
            "{leg}: reach: Altar milled P1"
        );
        if library.1 == BOLTS_AND_SWAMPS.1 {
            assert!(
                played.state().players[1].life > 20,
                "{leg}: reach: Glowing One gained P1 life for a milled Bolt"
            );
        }
        assert_eq!(
            (&played.terminal, played.state().library_of(P1).len()),
            (&Terminal::GameOver(None), 0),
            "{leg}"
        );
    }
}

/// CR 401.2 + CR 104.4b + CR 702.34a: Altar of the Brood mills P1's library, where Coffin Purge
/// ("Exile target card from a graveyard. / Flashback {B}") is third and every fourth card after,
/// and P1 has a Swamp. P1's out is Coffin Purge's flashback, which no player can see while the
/// card is in P1's library, so the loop is not drawn before Coffin Purge is public, and is offered
/// once it is in P1's graveyard.
#[test]
fn an_out_a_milled_card_makes_is_offered_once_that_card_is_public() {
    let board = Board {
        p1_cards: &["Swamp"],
        p1_library: (60, &["Swamp", "Swamp", "Coffin Purge", "Swamp"]),
        ..ALTAR_MILL
    };
    let Some(played) = run(board, LoopDetectionMode::Interactive, Drive::Pass, 120) else {
        return;
    };
    let state = played.state();
    assert!(
        matches!(played.terminal, Terminal::Offer { .. }) && state.library_of(P1).len() == 57,
        "{:?} at P1 library {}",
        played.terminal,
        state.library_of(P1).len()
    );
    assert_eq!(
        in_graveyard(state, P1, "Coffin Purge"),
        1,
        "reach: Coffin Purge is public at the offer"
    );
    assert!(
        matches!(offered_count(state), IterationCount::Fixed(_)),
        "{:?}",
        offered_count(state)
    );
}

/// CR 120.3a + CR 401.2 + CR 733.2a: with Impact Tremors ("Whenever a creature you control
/// enters, this enchantment deals 1 damage to each opponent.") under P0, P1 loses 1 life a
/// repetition beside Glowing One's hidden gains, so when P1 reaches 0 is no predictable result.
#[test]
fn a_relieved_mill_observer_beside_other_life_motion_is_refused() {
    assert_mill_loop_refused(
        Board {
            p1_cards: &["Glowing One"],
            tremors: true,
            ..ALTAR_MILL
        },
        "Impact Tremors",
    );
}

/// CR 104.4b + CR 733.4: a mandatory loop is a draw only when it repeats a sequence of events
/// with no way to stop. Slogurk, the Overslime ("Whenever a land card is put into your graveyard
/// from anywhere, put a +1/+1 counter on Slogurk.") beside Shalai and Hallar ("Whenever one or more
/// +1/+1 counters are put on a creature you control, Shalai and Hallar deals that much damage to
/// target opponent."), or Ajani's Pridemate ("Whenever you gain life, put a +1/+1 counter on this
/// creature.") beside Glowing One ("Deathtouch / Whenever this creature deals combat damage to a
/// player, they get four rad counters. / Whenever a player mills a nonland card, you gain 1
/// life."), grows on the cards Altar of the Brood mills from P1's library, which the two cycles
/// read cannot show; so with P0 holding no out the loop is played on, not ruled a draw.
#[test]
fn a_forced_loop_is_not_drawn_on_a_relieved_counter_writer() {
    for (cards, library) in [
        (
            &["Slogurk, the Overslime", "Shalai and Hallar"][..],
            BOLTS_ON_SWAMPS,
        ),
        (
            &["Slogurk, the Overslime", "Shalai and Hallar"],
            SIXTY_BOLTS,
        ),
        (&["Glowing One", "Ajani's Pridemate"], BOLTS_AND_SWAMPS),
        (&["Glowing One", "Ajani's Pridemate"], SIXTY_SWAMPS),
    ] {
        let leg = format!("{cards:?} on {library:?}");
        let board = Board {
            p1_cards: cards,
            p1_library: library,
            ..ALTAR_MILL
        };
        let Some(played) = run(board, LoopDetectionMode::Interactive, Drive::Pass, 21) else {
            return;
        };
        assert!(
            played.state().players[1].graveyard.len() >= 2
                && played.replays.iter().any(|&(_, _, replays)| replays > 0),
            "{leg}: reach: Altar milled P1 and a period was replayed"
        );
        assert_eq!(played.terminal, Terminal::BeatsExhausted, "{leg}");
    }
}

/// Sixty Lightning Bolts in P1's library: no card a land observer matches.
const SIXTY_BOLTS: (usize, &[&str]) = (60, &["Lightning Bolt"]);

/// `board`'s Altar mill loop on `library`, offered after its first repetition.
fn offered_mill_loop(board: Board, library: (usize, &'static [&'static str])) -> Option<GameState> {
    let board = Board {
        p1_library: library,
        // An alternating library shows the same cards only every second repetition.
        detect_from: if library == BOLTS_AND_SWAMPS { 9 } else { 5 },
        ..board
    };
    let played = run(board, LoopDetectionMode::Interactive, Drive::Pass, 40)?;
    assert!(
        matches!(played.terminal, Terminal::Offer { .. }),
        "{board:?}: {:?}",
        played.terminal
    );
    Some(played.state().clone())
}

/// What a take of 10 from `offered` moved: P1's library and graveyard sizes, P1's life, and the
/// +1/+1 counters on `writer`.
fn take_of_ten(offered: &GameState, writer: &str) -> (usize, usize, i32, u32) {
    let plus_ones = |state: &GameState| {
        state
            .battlefield
            .iter()
            .filter_map(|id| state.objects.get(id))
            .find(|object| object.name == writer)
            .map_or(0, |object| {
                object
                    .counters(Reader::Outside)
                    .get(&CounterType::Plus1Plus1)
                    .copied()
                    .unwrap_or(0)
            })
    };
    let (taken, _) = accepted_take(offered, 10, writer);
    let (before, after) = (&offered.players[1], &taken.players[1]);
    (
        before.library.len() - after.library.len(),
        after.graveyard.len() - before.graveyard.len(),
        after.life - before.life,
        plus_ones(&taken) - plus_ones(offered),
    )
}

/// CR 701.17a + CR 603.2c + CR 401.2 + CR 733.2a: Slogurk, the Overslime and Countryside Crusher
/// ("Whenever a land card is put into your graveyard from anywhere, put a +1/+1 counter on
/// [this creature].") under P1 grow by one for each land card Altar of the Brood mills, which
/// writes nothing a player reads, so the loop is offered on either hidden library. Each repetition
/// mills 3 (the Dragon, Animate Dead and P0's Mountain enter), so a take of 10 mills 30, a counter
/// for each Swamp and none for a Bolt.
#[test]
fn a_mill_observer_that_only_grows_its_own_counters_is_offered_and_taken() {
    for library in [SIXTY_SWAMPS, SIXTY_BOLTS] {
        let control = Board {
            p0_out: true,
            ..ALTAR_MILL
        };
        if offered_mill_loop(control, library).is_none() {
            return;
        }
        let grown = if library == SIXTY_SWAMPS { 30 } else { 0 };
        for cards in [&["Slogurk, the Overslime"][..], &["Countryside Crusher"]] {
            let board = Board {
                p1_cards: cards,
                ..control
            };
            let offered = offered_mill_loop(board, library).expect("the board builds");
            assert_eq!(
                take_of_ten(&offered, cards[0]),
                (30, 30, 0, grown),
                "{cards:?} on {library:?}"
            );
        }
    }
}

/// CR 701.17a + CR 119.3 + CR 603.2c + CR 401.2: Glowing One ("Whenever a player mills a nonland
/// card, you gain 1 life.") and Ajani's Pridemate ("Whenever you gain life, put a +1/+1 counter on
/// this creature.") under P1 gain P1 1 life and the Pridemate one counter (it triggers once per
/// life-gaining event) for each nonland card milled, so a take of 10 gains 30 and 30 on Bolts and
/// nothing on Swamps. Every such counter is the hidden cards' (CR 401.2), so the offer states no
/// change on the Pridemate.
#[test]
fn a_life_gain_reader_that_only_grows_its_own_counters_is_offered_and_taken() {
    for (library, grown) in [(SIXTY_SWAMPS, 0), (SIXTY_BOLTS, 30)] {
        let alone = Board {
            p1_cards: &["Glowing One"],
            p0_out: true,
            ..ALTAR_MILL
        };
        if offered_mill_loop(alone, library).is_none() {
            return;
        }
        let board = Board {
            p1_cards: &["Glowing One", "Ajani's Pridemate"],
            ..alone
        };
        let offered = offered_mill_loop(board, library).expect("the board builds");
        let WaitingFor::LoopShortcut { certificate, .. } = &offered.waiting_for else {
            panic!("{:?}", offered.waiting_for);
        };
        let pridemate = (offered.battlefield.iter())
            .find(|id| offered.objects[*id].name == "Ajani's Pridemate")
            .expect("the Pridemate");
        assert!(
            (certificate.period_objects.changes.iter()).all(|change| change.object != *pridemate),
            "{library:?}: {:?}",
            certificate.period_objects.changes
        );
        assert_eq!(
            take_of_ten(&offered, "Ajani's Pridemate"),
            (30, 30, grown as i32, grown),
            "{library:?}"
        );
    }
}

/// CR 401.2: what each player sees of the offer is the same whether P1's hidden library is all
/// Swamps or all Bolts, beside a land counter writer or a life-gain counter writer.
#[test]
fn an_own_counter_writer_offer_is_identical_across_hidden_libraries() {
    for cards in [
        &["Slogurk, the Overslime"][..],
        &["Countryside Crusher"],
        &["Glowing One", "Ajani's Pridemate"],
    ] {
        let board = Board {
            p1_cards: cards,
            p0_out: true,
            ..ALTAR_MILL
        };
        let Some(swamps) = offered_mill_loop(board, (20, SIXTY_SWAMPS.1)) else {
            return;
        };
        let bolts = offered_mill_loop(board, (20, SIXTY_BOLTS.1)).expect("the board builds");
        for viewer in [P0, P1] {
            let seen = |state: &GameState| {
                format!("{:?}", filter_state_for_viewer(state, viewer).waiting_for)
            };
            assert!(seen(&swamps).starts_with("LoopShortcut"), "reach");
            assert_eq!(seen(&swamps), seen(&bolts), "{cards:?} to {viewer:?}");
        }
    }
}

/// Sixty card names: `bolts` Lightning Bolts on top, then Swamps.
const fn bolts_on_swamps(bolts: usize) -> [&'static str; 60] {
    let mut names = ["Swamp"; 60];
    let mut at = 0;
    while at < bolts {
        names[at] = "Lightning Bolt";
        at += 1;
    }
    names
}

/// Sixty cards in P1's library: twelve Lightning Bolts on top, then Swamps.
const BOLTS_ON_SWAMPS: (usize, &[&str]) = (60, &bolts_on_swamps(12));

/// Sixty cards in P1's library: three Lightning Bolts on top, then Swamps.
const THREE_BOLTS_ON_SWAMPS: (usize, &[&str]) = (60, &bolts_on_swamps(3));

/// Sixty cards in P1's library: five Lightning Bolts on top, then Swamps.
const FIVE_BOLTS_ON_SWAMPS: (usize, &[&str]) = (60, &bolts_on_swamps(5));

/// P0's `Fixed(n)` at `offered`, accepted by P1: the board after and the repetitions the take
/// committed, after asserting it gave P0 priority (CR 733.2a).
fn committed_take(offered: &GameState, n: u32, leg: &str) -> (GameState, u32) {
    let (proposed, _) = admitted(offered, P0, declare(IterationCount::Fixed(n)), leg);
    let (taken, events) = admitted(
        &proposed,
        P1,
        GameAction::RespondToShortcut {
            response: ShortcutResponse::Accept,
        },
        leg,
    );
    assert!(priority_to(&taken, P0), "{leg}: {:?}", taken.waiting_for);
    (taken, repetitions(&events))
}

/// How many cards named `name` are in `seat`'s graveyard.
fn in_graveyard(state: &GameState, seat: PlayerId, name: &str) -> usize {
    (state.players[seat.0 as usize].graveyard.iter())
        .filter(|id| state.objects[*id].name == name)
        .count()
}

/// The counters of `kind` on the battlefield object named `name`.
fn named_counters(state: &GameState, name: &str, kind: CounterType) -> u32 {
    (state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id)))
    .find(|object| object.name == name)
    .and_then(|object| object.counters(Reader::Outside).get(&kind).copied())
    .unwrap_or(0)
}

/// The cards `state` holds at `ids`, by name.
fn names_of<'a>(state: &GameState, ids: impl IntoIterator<Item = &'a ObjectId>) -> Vec<String> {
    ids.into_iter()
        .map(|id| state.objects[id].name.clone())
        .collect()
}

/// The source of the top entry of `state`'s stack, by name.
fn top_of_stack(state: &GameState) -> Option<&str> {
    let entry = state.stack.last()?;
    Some(state.objects[&entry.source_id].name.as_str())
}

/// CR 733.2a + CR 401.2 + CR 603.2c: Slogurk, the Overslime ("Whenever a land card is put into
/// your graveyard from anywhere, put a +1/+1 counter on Slogurk.") under P1 grows by one for each
/// land card Altar of the Brood ("Whenever another permanent you control enters, each opponent
/// mills a card.") mills, three a repetition. Shalai and Hallar ("Whenever one or more +1/+1
/// counters are put on a creature you control, Shalai and Hallar deals that much damage to target
/// opponent.") or Simic Ascendancy ("Whenever one or more +1/+1 counters are put on a creature you
/// control, put that many growth counters on this enchantment.") beside it fires on that growth.
/// P0 cannot see P1's library, so the offer is the same on each of these library orders, names a
/// count, and is no draw; a take is performed until the first milled Swamp is public and stops at
/// P0's next priority, Slogurk's trigger on the stack. Slogurk alone never stops a take.
#[test]
fn a_take_reveals_the_card_that_diverges_it_before_it_stops() {
    let shalai: &'static [&'static str] = &["Slogurk, the Overslime", "Shalai and Hallar"];
    let board = |cards: &'static [&'static str]| Board {
        p1_cards: cards,
        p0_out: true,
        ..ALTAR_MILL
    };
    let slogurk = |state: &GameState| {
        named_counters(state, "Slogurk, the Overslime", CounterType::Plus1Plus1)
    };
    let lives = |state: &GameState| (state.players[0].life, state.players[1].life);
    let mut offers = Vec::new();
    for (name, library) in [
        ("12 Bolts on Swamps", BOLTS_ON_SWAMPS),
        ("3 Bolts on Swamps", THREE_BOLTS_ON_SWAMPS),
        ("all Bolts", SIXTY_BOLTS),
    ] {
        let Some(offered) = offered_mill_loop(board(shalai), library) else {
            return;
        };
        offers.push((name, offered));
    }

    // (a) CR 401.2: the published offer is a function of the public board.
    let public = |state: &GameState| {
        let seen = filter_state_for_viewer(state, P1);
        let graveyards: Vec<Vec<String>> = (seen.players.iter())
            .map(|player| names_of(&seen, player.graveyard.iter()))
            .collect();
        (graveyards, lives(&seen), slogurk(&seen))
    };
    let (_, reference) = &offers[0];
    for (name, offered) in &offers {
        assert_eq!(
            in_graveyard(offered, P1, "Lightning Bolt"),
            3,
            "{name}: reach"
        );
        assert!(
            matches!(offered.waiting_for, WaitingFor::LoopShortcut { .. }),
            "{name}: reach: {:?}",
            offered.waiting_for
        );
        for seat in [P0, P1] {
            assert_eq!(
                filter_state_for_viewer(offered, seat).waiting_for,
                filter_state_for_viewer(reference, seat).waiting_for,
                "{name} to {seat:?}"
            );
        }
        assert_eq!(public(offered), public(reference), "{name}");
    }

    // (a′) CR 733.2a: a repetition that mills P1's hidden library has no predictable result past
    // the card it shows, so the offer names a count and declaring "without end" is refused.
    for (name, offered) in &offers {
        assert!(
            matches!(offered_count(offered), IterationCount::Fixed(_)),
            "{name}: {:?}",
            offered_count(offered)
        );
        let mut declared = offered.clone();
        apply(&mut declared, P0, DECLARE_WITHOUT_END)
            .unwrap_or_else(|error| panic!("{name}: {error:?}"));
        assert!(
            priority_to(&declared, P0),
            "{name}: {:?}",
            declared.waiting_for
        );
    }

    // (e) CR 733.2b + CR 733.2c: a Shorten is decided on what P1 and P0 can see, which shows P1
    // no choice, and a refused one performs only the repetitions that decide it.
    let repetitions_run = |before: perf_counters::PeriodBatchCounters| {
        let ran = perf_counters::period_batch_counters().since(before);
        ran.performed + ran.applied
    };
    for (name, offered) in &offers {
        let (proposed, _) = admitted(offered, P0, declare(IterationCount::Fixed(10)), name);
        for place in [1, 4, 9] {
            let mut shortened = proposed.clone();
            let before = perf_counters::period_batch_counters();
            match apply(&mut shortened, P1, shorten_at(place)) {
                Err(EngineError::InvalidAction(message))
                    if message.contains(
                        engine::game::engine::ShortenRefusal::NoDifferentChoice.reason(),
                    ) => {}
                other => panic!("{name} at {place}: {other:?}"),
            }
            assert_eq!(
                repetitions_run(before),
                u64::from(place),
                "{name} at {place}"
            );
        }
    }
    // An admitted Shorten is performed on the game: P1, holding a Lightning Bolt, is asked.
    let optional = offered_mill_loop(
        Board {
            optional: true,
            ..board(shalai)
        },
        SIXTY_BOLTS,
    )
    .expect("the board builds");
    let (proposed, _) = admitted(
        &optional,
        P0,
        declare(IterationCount::Fixed(10)),
        "optional",
    );
    let before = perf_counters::period_batch_counters();
    let (shortened, events) = admitted(&proposed, P1, shorten_at(4), "optional");
    assert_eq!(
        (
            repetitions(&events),
            priority_to(&shortened, P1),
            repetitions_run(before)
        ),
        (4, true, 8),
        "optional"
    );

    // (f) The AI proposer declares the offered count.
    for (name, offered) in &offers {
        let declares: Vec<GameAction> = legal_actions(offered)
            .into_iter()
            .filter(|action| matches!(action, GameAction::DeclareShortcut { .. }))
            .collect();
        assert_eq!(
            declares,
            vec![declare(offered_count(offered).clone())],
            "{name}"
        );
    }

    // (b) + (c) CR 733.2a: a take is performed up to P0's first priority after the card that
    // diverges it is public, and no further.
    let simic = offered_mill_loop(
        board(&["Slogurk, the Overslime", "Simic Ascendancy"]),
        BOLTS_ON_SWAMPS,
    )
    .expect("the board builds");
    let growth = |state: &GameState| {
        named_counters(
            state,
            "Simic Ascendancy",
            CounterType::Generic("growth".into()),
        )
    };
    let (_, all_bolts) = &offers[2];
    let bolts_library = names_of(all_bolts, all_bolts.players[1].library.iter());
    let (bolts_taken, bolts_count) = committed_take(all_bolts, 10, "all Bolts");
    let bolts_milled = names_of(
        &bolts_taken,
        (bolts_taken.players[1].graveyard.iter()).skip(all_bolts.players[1].graveyard.len()),
    );
    assert_eq!((bolts_count, bolts_milled.len()), (10, 30), "all Bolts");
    for (name, offered, committed, milled, damages) in [
        (offers[0].0, &offers[0].1, 3, 10, true),
        (offers[1].0, &offers[1].1, 0, 1, false),
        ("Simic on 12 Bolts on Swamps", &simic, 3, 10, false),
    ] {
        let (taken, taken_count) = committed_take(offered, 10, name);
        let library = names_of(offered, offered.players[1].library.iter());
        let diverges = (library.iter().zip(&bolts_library))
            .position(|(card, bolt)| card != bolt)
            .expect("the library is not all Bolts");
        let taken_cards = names_of(
            &taken,
            (taken.players[1].graveyard.iter()).skip(offered.players[1].graveyard.len()),
        );
        assert_eq!(
            taken_cards[..diverges],
            bolts_milled[..diverges],
            "{name}: (b)"
        );
        assert!(taken_cards.len() > diverges, "{name}: (b) {taken_cards:?}");
        assert!(
            bolts_milled.len() > diverges,
            "{name}: (b) {bolts_milled:?}"
        );
        assert_eq!(
            (taken_count, taken_cards.len()),
            (committed, milled),
            "{name}"
        );
        assert_eq!(
            taken_cards.last().map(String::as_str),
            Some("Swamp"),
            "{name}"
        );
        assert_eq!(
            top_of_stack(&taken),
            Some("Slogurk, the Overslime"),
            "{name}"
        );
        assert_eq!(slogurk(&taken), slogurk(offered), "{name}");
        assert_eq!(lives(&taken), lives(offered), "{name}");
        assert_eq!(growth(&taken), growth(offered), "{name}");
        if damages {
            // CR 405.5: passing resolves Slogurk's counter, and then Shalai and Hallar's damage.
            let mut after = taken.clone();
            for _ in 0..8 {
                if lives(&after) != lives(&taken) {
                    break;
                }
                let WaitingFor::Priority { player } = after.waiting_for else {
                    panic!("{name}: {:?}", after.waiting_for);
                };
                apply(&mut after, player, GameAction::PassPriority)
                    .unwrap_or_else(|error| panic!("{name}: {error:?}"));
            }
            assert_eq!(slogurk(&after), slogurk(&taken) + 1, "{name}");
            assert_eq!(
                lives(&after),
                (taken.players[0].life - 1, taken.players[1].life),
                "{name}"
            );
        }
    }

    // (f) The AI's declaration is taken to the same stop.
    let (_, offered) = &offers[0];
    let (proposed, _) = admitted(
        offered,
        P0,
        declare(offered_count(offered).clone()),
        "AI declaration",
    );
    let (taken, events) = admitted(
        &proposed,
        P1,
        GameAction::RespondToShortcut {
            response: ShortcutResponse::Accept,
        },
        "AI declaration",
    );
    assert!(priority_to(&taken, P0), "{:?}", taken.waiting_for);
    assert_eq!(
        (
            repetitions(&events),
            taken.players[1].graveyard.len() - offered.players[1].graveyard.len()
        ),
        (3, 10)
    );

    // (d) Slogurk alone reads no growth, so nothing diverges.
    let alone = offered_mill_loop(board(&["Slogurk, the Overslime"]), BOLTS_ON_SWAMPS)
        .expect("the board builds");
    assert_eq!(committed_take(&alone, 10, "Slogurk alone").1, 10);
}

/// What `seat` is sent at a frame: its view of the board, the events and log of the action that
/// produced the frame, its derived views, its legal actions and its interaction.
struct SeatFrame {
    state: serde_json::Value,
    derived: serde_json::Value,
    events: Option<Vec<GameEvent>>,
    log: Option<Vec<GameLogEntry>>,
    legal: LegalActionsFull,
    interaction: ViewerInteraction,
}

impl SeatFrame {
    fn at(state: &GameState, produced: Option<&ActionResult>, seat: PlayerId) -> Self {
        let mut bound = state.clone();
        bind_interaction_authority(&mut bound, InteractionSessionId("seat-frame".into()))
            .expect("bind");
        let view = filter_state_for_viewer(&bound, seat);
        Self {
            state: serde_json::to_value(&view).expect("a view serializes"),
            derived: serde_json::to_value(derive_filtered_views(&bound, &view, Some(seat)))
                .expect("derived views serialize"),
            events: produced.map(|result| filter_events_for_viewer(&result.events, state, seat)),
            log: produced.map(|result| result.log_entries.clone()),
            legal: legal_actions_for_viewer(state, seat),
            interaction: derive_viewer_interaction(&bound, &view, seat),
        }
    }

    /// The parts of what `self` and `other` send that differ.
    fn differs(&self, other: &Self) -> Vec<&'static str> {
        [
            ("state", self.state == other.state),
            ("derived", self.derived == other.derived),
            ("events", self.events == other.events),
            ("log", self.log == other.log),
            ("legal", self.legal == other.legal),
            ("interaction", self.interaction == other.interaction),
        ]
        .into_iter()
        .filter_map(|(part, equal)| (!equal).then_some(part))
        .collect()
    }
}

/// Each seat's parts that differ between two frames.
fn seats_differ(
    seats: &[SeatFrame; 2],
    other_seats: &[SeatFrame; 2],
) -> Vec<(PlayerId, &'static str)> {
    [P0, P1]
        .into_iter()
        .zip(seats.iter().zip(other_seats))
        .flat_map(|(seat, (sent, other_sent))| {
            sent.differs(other_sent)
                .into_iter()
                .map(move |part| (seat, part))
        })
        .collect()
}

/// CR 401.2 + CR 733.2a: Altar of the Brood ("Whenever another permanent you control enters, each
/// opponent mills a card.") under P0 mills P1's library three a repetition; under P1, Slogurk, the
/// Overslime ("Trample" / "Whenever a land card is put into your graveyard from anywhere, put a
/// +1/+1 counter on Slogurk." / "Remove three +1/+1 counters from Slogurk: Return it to its
/// owner's hand." / "When Slogurk leaves the battlefield, return up to three target land cards
/// from your graveyard to your hand.") grows on each milled land, and Shalai and Hallar ("Flying,
/// vigilance" / "Whenever one or more +1/+1 counters are put on a creature you control, Shalai
/// and Hallar deals that much damage to target opponent.") deals P0, at 1 life, that much. Whether
/// the first Swamp under the Lightning Bolts on top is milled within the next two repetitions is
/// hidden from P0, so each seat is sent the same frames and the same offer on three, five or
/// twelve Bolts, and a take stops at P0's priority once that Swamp is public. With the Lightning
/// Bolt in P1's hand in place of P0's, each seat is sent the same frames and offer too: whether a
/// player can stop the loop is read on a view that blanks the library and keeps both hands.
#[test]
fn a_shortcut_offer_at_one_life_reads_no_hidden_card() {
    let shalai = Board {
        p1_cards: &["Slogurk, the Overslime", "Shalai and Hallar"],
        p0_life: 1,
        detect_from: 5,
        ..ALTAR_MILL
    };
    assert_one_life_offer_reads_no_hidden_card(
        Board {
            p0_out: true,
            ..shalai
        },
        3,
    );
    assert_one_life_offer_reads_no_hidden_card(
        Board {
            optional: true,
            ..shalai
        },
        2,
    );
}

/// [`a_shortcut_offer_at_one_life_reads_no_hidden_card`] on `out` over three, five and twelve
/// Bolts on Swamps, each offered once `milled` Bolts are milled.
fn assert_one_life_offer_reads_no_hidden_card(out: Board, milled: usize) {
    let leg = if out.p0_out { "P0 out" } else { "P1 out" };
    let mut legs = Vec::new();
    for (library, diverges) in [
        (THREE_BOLTS_ON_SWAMPS, 3),
        (FIVE_BOLTS_ON_SWAMPS, 5),
        (BOLTS_ON_SWAMPS, 12),
    ] {
        let board = Board {
            p1_library: library,
            ..out
        };
        let Some(built) = build(board, LoopDetectionMode::Interactive) else {
            return;
        };
        let mut frames = Vec::new();
        let run = drive_built(built, board, Drive::Pass, 40, |state, produced| {
            frames.push((
                state.players[1].graveyard.len(),
                [P0, P1].map(|seat| SeatFrame::at(state, produced, seat)),
            ));
        });
        legs.push((diverges, frames, run));
    }

    // Frames are compared while neither run has milled the first card on which their libraries
    // differ.
    for (at, (bolts, frames, _)) in legs.iter().enumerate() {
        for (other, other_frames, _) in &legs[at + 1..] {
            let diverges = (*bolts).min(*other);
            let mut compared = 0;
            for (frame, ((milled, seats), (other_milled, other_seats))) in
                frames.iter().zip(other_frames).enumerate()
            {
                if *milled > diverges || *other_milled > diverges {
                    break;
                }
                let differs = seats_differ(seats, other_seats);
                assert!(
                    differs.is_empty(),
                    "{leg}, {bolts} vs {other} Bolts, frame {frame}: {differs:?}"
                );
                compared += 1;
            }
            assert!(compared > 0, "{leg}, {bolts} vs {other} Bolts: reach");
        }
    }
    for (bolts, frames, run) in &legs {
        let offered = run.state();
        let (_, [holder, _]) = frames.last().expect("a frame");
        assert!(
            matches!(run.terminal, Terminal::Offer { .. })
                && in_graveyard(offered, P1, "Lightning Bolt") == milled
                && offered.players[1].graveyard.len() == milled
                && holder.interaction.availability == InteractionAvailability::InputRequired
                && holder.interaction.opportunities.len() == 1,
            "{leg}, {bolts} Bolts: reach: {:?}",
            run.terminal
        );
        assert_eq!(frames.len(), legs[0].1.len(), "{leg}, {bolts} Bolts");
    }

    // CR 733.2a: P0 declares the offered count, P1 accepts, and the take stops at P0's priority
    // after the first Swamp is public.
    let mut declarations = Vec::new();
    for (bolts, _, run) in &legs {
        let offered = run.state();
        let mut proposed = offered.clone();
        let declared = apply(&mut proposed, P0, declare(offered_count(offered).clone()))
            .unwrap_or_else(|error| panic!("{leg}, {bolts} Bolts: {error:?}"));
        declarations.push((
            bolts,
            [P0, P1].map(|seat| SeatFrame::at(&proposed, Some(&declared), seat)),
        ));
        let (taken, _) = admitted(
            &proposed,
            P1,
            GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            },
            "accept",
        );
        let milled = names_of(&taken, taken.players[1].graveyard.iter());
        assert_eq!(
            (
                milled.len(),
                milled.last().map(String::as_str),
                top_of_stack(&taken),
                &taken.waiting_for,
                taken.players[0].life,
            ),
            (
                bolts + 1,
                Some("Swamp"),
                Some("Slogurk, the Overslime"),
                &WaitingFor::Priority { player: P0 },
                1,
            ),
            "{leg}, {bolts} Bolts"
        );
    }
    let (first, first_seats) = &declarations[0];
    for (bolts, seats) in &declarations[1..] {
        let differs = seats_differ(first_seats, seats);
        assert!(
            differs.is_empty(),
            "{leg}, {first} vs {bolts} Bolts, declaration: {differs:?}"
        );
    }
}

/// CR 733.2a: an offer's first repetition is its forecast's first cycle, so when Altar of the
/// Brood ("Whenever another permanent you control enters, each opponent mills a card.") mills the
/// last cards of P1's library in it, P0 is shown cards hidden at the offer and the offer names a
/// count, and declaring "without end" is refused. Beside Slogurk, the Overslime ("Trample" /
/// "Whenever a land card is put into your graveyard from anywhere, put a +1/+1 counter on
/// Slogurk." / "Remove three +1/+1 counters from Slogurk: Return it to its owner's hand." / "When
/// Slogurk leaves the battlefield, return up to three target land cards from your graveyard to
/// your hand.") and Shalai and Hallar ("Flying, vigilance" / "Whenever one or more +1/+1 counters
/// are put on a creature you control, Shalai and Hallar deals that much damage to target
/// opponent.") with P0 at 1 life, a take stops at P0's priority after the first Swamp is public.
#[test]
fn an_offer_whose_first_repetition_mills_the_last_cards_names_a_count() {
    let readerless = Board {
        p0_out: true,
        ..ALTAR_MILL
    };
    let shalai = Board {
        p1_cards: &["Slogurk, the Overslime", "Shalai and Hallar"],
        p0_life: 1,
        ..readerless
    };
    let Some(offered) = offered_mill_loop(shalai, (6, THREE_BOLTS_ON_SWAMPS.1)) else {
        return;
    };
    let mut declared = offered.clone();
    apply(&mut declared, P0, DECLARE_WITHOUT_END)
        .unwrap_or_else(|error| panic!("without end: {error:?}"));
    let (proposed, _) = admitted(
        &offered,
        P0,
        declare(offered_count(&offered).clone()),
        "declare",
    );
    let (taken, _) = admitted(
        &proposed,
        P1,
        GameAction::RespondToShortcut {
            response: ShortcutResponse::Accept,
        },
        "accept",
    );
    let milled = names_of(&taken, taken.players[1].graveyard.iter());
    assert_eq!(
        (
            offered.players[1].library.len(),
            matches!(offered_count(&offered), IterationCount::Fixed(_)),
            &declared.waiting_for,
            &taken.waiting_for,
            milled.last().map(String::as_str),
            top_of_stack(&taken),
            taken.players[0].life,
        ),
        (
            3,
            true,
            &WaitingFor::Priority { player: P0 },
            &WaitingFor::Priority { player: P0 },
            Some("Swamp"),
            Some("Slogurk, the Overslime"),
            1,
        ),
        "Shalai: {:?}",
        offered_count(&offered)
    );

    let offered = offered_mill_loop(readerless, (6, SIXTY_BOLTS.1)).expect("the board builds");
    let mut declared = offered.clone();
    apply(&mut declared, P0, DECLARE_WITHOUT_END)
        .unwrap_or_else(|error| panic!("without end: {error:?}"));
    assert_eq!(
        (
            offered.players[1].library.len(),
            matches!(offered_count(&offered), IterationCount::Fixed(_)),
            &declared.waiting_for,
        ),
        (3, true, &WaitingFor::Priority { player: P0 }),
        "six Bolts: {:?}",
        offered_count(&offered)
    );
}

/// CR 733.1b + CR 401.2: Altar of the Brood ("Whenever another permanent you control enters, each
/// opponent mills a card.") mills P1's library of Swamps three a repetition, and Slogurk, the
/// Overslime ("Whenever a land card is put into your graveyard from anywhere, put a +1/+1 counter
/// on Slogurk.") grows by one for each. Every repetition that mills shows P0 a card, so it is
/// performed; once the library is empty a repetition shows nothing, and the rest of the take is
/// applied, ending where performing every repetition ends.
#[test]
fn a_take_applies_its_repetitions_after_the_last_reveal() {
    let board = Board {
        p1_cards: &["Slogurk, the Overslime"],
        p0_out: true,
        ..ALTAR_MILL
    };
    let Some(offered) = offered_mill_loop(board, SIXTY_SWAMPS) else {
        return;
    };
    let library = offered.players[1].library.len();
    assert!(library > 0, "reach: P1's library is not empty at the offer");
    let (taken, (committed, milled_performing), records) =
        crate::loop_shortcut::taken_both_ways(&offered, |state| {
            take_repetition_captures();
            arm_repetition_capture();
            let (taken, committed) = committed_take(state, 30, "Slogurk on Swamps");
            *state = taken;
            let milled: usize = (take_repetition_captures().iter())
                .map(|capture| {
                    capture.start.players[1].library.len() - capture.end.players[1].library.len()
                })
                .sum();
            (committed, milled)
        });
    assert_eq!(committed, 30);
    assert!(
        records.iter().any(|take| take.applied > 0),
        "reach: the take applies repetitions: {records:?}"
    );
    assert_eq!(milled_performing, library);
    assert!(taken.players[1].library.is_empty());
    assert_eq!(
        names_of(&taken, taken.players[1].graveyard.iter()),
        vec!["Swamp".to_string(); 60]
    );
    assert_eq!(
        named_counters(&taken, "Slogurk, the Overslime", CounterType::Plus1Plus1),
        60
    );
    assert_eq!((taken.players[0].life, taken.players[1].life), (20, 20));
    assert!(priority_to(&taken, P0), "{:?}", taken.waiting_for);
}

/// CR 603.2 + CR 401.2 + CR 119.3: beside Glowing One ("Whenever a player mills a nonland card,
/// you gain 1 life."), Exemplar of Light ("Whenever you gain life, put a +1/+1 counter on this
/// creature. / Whenever you put one or more +1/+1 counters on this creature, draw a card. This
/// ability triggers only once each turn.") under P1 drew before the offer, so on the alternating
/// library a take of 10 commits 10, P1 draws nothing, and Exemplar grows by one for each Bolt
/// milled. On all Swamps its draw would be the replay's, so the loop is never offered.
#[test]
fn an_exemplar_of_light_whose_draw_is_spent_is_taken() {
    let board = Board {
        p1_cards: &["Glowing One", "Exemplar of Light"],
        p0_out: true,
        ..ALTAR_MILL
    };
    let Some(offered) = offered_mill_loop(board, BOLTS_AND_SWAMPS) else {
        return;
    };
    let (taken, committed) = committed_take(&offered, 10, "alternating");
    assert_eq!(committed, 10);
    assert_eq!(taken.players[1].hand.len(), offered.players[1].hand.len());
    let bolts =
        in_graveyard(&taken, P1, "Lightning Bolt") - in_graveyard(&offered, P1, "Lightning Bolt");
    assert_eq!(bolts, 15, "reach: half of thirty milled are Bolts");
    assert_eq!(
        named_counters(&taken, "Exemplar of Light", CounterType::Plus1Plus1)
            - named_counters(&offered, "Exemplar of Light", CounterType::Plus1Plus1),
        bolts as u32
    );
    let played = assert_mill_loop_never_offered(
        Board {
            p1_library: SIXTY_SWAMPS,
            detect_from: 20,
            ..board
        },
        "Exemplar of Light on Swamps",
    )
    .expect("the board builds");
    assert!(
        mill_loop_verdicts(&played).iter().any(|verdict| matches!(
            verdict,
            Err(OfferRefusal::Cover(
                ObjectGrowthVerdict::ResourceRecurrence(_)
            ))
        )),
        "{:?}",
        mill_loop_verdicts(&played)
    );
}

/// CR 119.3 + CR 119.9 + CR 611.3a + CR 401.2: Essence Channeler ("As long as you've lost life
/// this turn, this creature has flying and vigilance. / Whenever you gain life, put a +1/+1 counter
/// on this creature.") beside Glowing One ("Whenever a player mills a nonland card, you gain 1
/// life.") under P1 reads P1's life only through gains the offer relieves, so the loop is offered
/// alike on either hidden library with no per-cycle counter or life motion, and a take of 10
/// commits 10: P1 gains 1 life and the Channeler one counter for each nonland card milled. P1 lost
/// no life this turn, so it has neither keyword; after two Shocks at P1 it has both, before and
/// after the take.
#[test]
fn a_life_reader_beside_a_relieved_mill_observer_is_offered_and_taken() {
    let board = Board {
        p1_cards: &["Glowing One", "Essence Channeler"],
        p0_out: true,
        ..ALTAR_MILL
    };
    let Some(alternating) = offered_mill_loop(board, BOLTS_AND_SWAMPS) else {
        return;
    };
    let swamps = offered_mill_loop(board, SIXTY_SWAMPS).expect("the board builds");
    for viewer in [P0, P1] {
        let seen =
            |state: &GameState| format!("{:?}", filter_state_for_viewer(state, viewer).waiting_for);
        assert_eq!(seen(&alternating), seen(&swamps), "{viewer:?}");
    }
    let period = &offered_signature(&alternating)
        .expect("the offer states its period")
        .period;
    assert!(
        period.delta.counters.is_empty() && period.delta.life.is_empty(),
        "{period:?}"
    );
    let keywords = |state: &GameState| {
        let channeler = (state.battlefield.iter().map(|id| &state.objects[id]))
            .find(|object| object.name == "Essence Channeler")
            .expect("the Channeler");
        (
            channeler.has_keyword(&engine::types::keywords::Keyword::Flying),
            channeler.has_keyword(&engine::types::keywords::Keyword::Vigilance),
        )
    };
    for (offered, nonland) in [(&alternating, 15), (&swamps, 0)] {
        let (taken, committed) = committed_take(offered, 10, "Channeler");
        assert_eq!(committed, 10);
        assert_eq!(
            in_graveyard(&taken, P1, "Lightning Bolt")
                - in_graveyard(offered, P1, "Lightning Bolt"),
            nonland,
            "reach"
        );
        assert_eq!(
            taken.players[1].life - offered.players[1].life,
            nonland as i32
        );
        assert_eq!(
            named_counters(&taken, "Essence Channeler", CounterType::Plus1Plus1)
                - named_counters(offered, "Essence Channeler", CounterType::Plus1Plus1),
            nonland as u32
        );
        assert_eq!(keywords(&taken), (false, false));
    }
    let shocked = offered_mill_loop(
        Board {
            shocks: true,
            ..board
        },
        BOLTS_AND_SWAMPS,
    )
    .expect("the board builds");
    assert_eq!(keywords(&shocked), (true, true));
    let (taken, committed) = committed_take(&shocked, 10, "shocks");
    assert_eq!((committed, keywords(&taken)), (10, (true, true)));
}

/// CR 733.2a + CR 119.3 + CR 401.2: Sanguine Bond ("Whenever you gain life, target opponent loses
/// that much life.") beside Glowing One under P1 drains P0, the proposer, for each nonland card
/// milled, so the offer is counted; with twelve Bolts on top the take stops in the first Swamp
/// repetition, and a counted take that stops keeps its whole repetitions and performs the stopped
/// one until the Swamps it mills are public. On all Bolts it commits its whole count.
#[test]
fn a_counted_take_a_divergence_stops_commits_its_prefix() {
    let board = Board {
        p1_cards: &["Glowing One", "Sanguine Bond"],
        p0_out: true,
        ..ALTAR_MILL
    };
    for (leg, library, committed, milled) in [
        ("12 Bolts on Swamps", BOLTS_ON_SWAMPS, 3, 12),
        ("all Bolts", SIXTY_BOLTS, 4, 12),
    ] {
        let Some(offered) = offered_mill_loop(board, library) else {
            return;
        };
        assert_eq!(offered_count(&offered), &IterationCount::Fixed(4), "{leg}");
        let (taken, taken_count) = committed_take(&offered, 4, leg);
        let taken_cards: Vec<&str> = (taken.players[1].graveyard.iter())
            .skip(offered.players[1].graveyard.len())
            .map(|id| taken.objects[id].name.as_str())
            .collect();
        assert_eq!(
            (taken_count, taken_cards.len()),
            (committed, milled),
            "{leg}"
        );
        if library == BOLTS_ON_SWAMPS {
            assert_eq!(taken_cards.last(), Some(&"Swamp"), "{leg}");
        }
    }
}

/// CR 614.1a + CR 119.9: Rhox Faithmender ("If you would gain life, you gain twice that much life
/// instead.") doubles each of Glowing One's gains under P1, one life-gain event each, so the relief
/// omits the doubled gains and the loop is offered: a take of 10 gains P1 two life and puts one
/// counter on Ajani's Pridemate ("Whenever you gain life, put a +1/+1 counter on this creature.")
/// for each nonland card milled; on all Swamps neither grows.
#[test]
fn a_doubled_relieved_gain_is_offered_and_taken() {
    let board = Board {
        p1_cards: &["Glowing One", "Rhox Faithmender", "Ajani's Pridemate"],
        p0_out: true,
        ..ALTAR_MILL
    };
    for (library, nonland) in [(BOLTS_AND_SWAMPS, 15), (SIXTY_SWAMPS, 0)] {
        let leg = format!("{nonland} nonland");
        let Some(offered) = offered_mill_loop(board, library) else {
            return;
        };
        assert!(per_cycle_life(&offered).is_empty(), "{leg}");
        let (taken, committed) = committed_take(&offered, 10, &leg);
        assert_eq!(committed, 10, "{leg}");
        assert_eq!(
            in_graveyard(&taken, P1, "Lightning Bolt")
                - in_graveyard(&offered, P1, "Lightning Bolt"),
            nonland,
            "{leg}: reach"
        );
        assert_eq!(
            taken.players[1].life - offered.players[1].life,
            2 * nonland as i32,
            "{leg}"
        );
        assert_eq!(
            named_counters(&taken, "Ajani's Pridemate", CounterType::Plus1Plus1)
                - named_counters(&offered, "Ajani's Pridemate", CounterType::Plus1Plus1),
            nonland as u32,
            "{leg}"
        );
    }
}

/// CR 400.7 + CR 603.6a: with Glowing One and Ajani's Pridemate under P0 beside Impact Tremors, the
/// Dragon exiles and returns the Pridemate each repetition, so the writer is a new object every
/// repetition and the loop is refused.
#[test]
fn an_own_counter_writer_the_loop_blinks_is_refused() {
    assert_mill_loop_refused(
        Board {
            p0_cards: &["Altar of the Brood", "Glowing One", "Ajani's Pridemate"],
            tremors: true,
            ..ALTAR_MILL
        },
        "Ajani's Pridemate under P0",
    );
}

/// CR 603.2 + CR 401.2: Zellix, Sanity Flayer ("Hive Mind — Whenever a player mills one or more
/// creature cards, you create a 1/1 black Horror creature token. / {1}, {T}: Target player mills
/// three cards. / Choose a Background (You can have a Background as a second commander.)") under
/// P1 creates a token when hidden cards are creatures, so the board the period carries rests on
/// them.
#[test]
fn a_mill_observer_that_writes_the_board_is_refused() {
    assert_mill_loop_refused(
        Board {
            p1_cards: &["Zellix, Sanity Flayer"],
            ..ALTAR_MILL
        },
        "Zellix",
    );
}

/// CR 603.6a + CR 120.3a + CR 704.5a + CR 603.3a + CR 401.2: with Impact Tremors and Glowing One
/// under P0, the Dragon and Glowing One enter each repetition, so P1 loses 2 life a repetition and
/// reaches 0 at the tenth. Glowing One gains P0, its controller, life for the hidden nonland cards
/// milled, so no published axis carries P0's life, and a take of 10 ends the game.
#[test]
fn a_controller_gain_beside_a_lethal_drain_is_published_on_no_axis() {
    for library in [BOLTS_AND_SWAMPS, SIXTY_SWAMPS] {
        let leg = format!("{library:?}");
        let board = Board {
            p0_cards: &["Altar of the Brood", "Glowing One"],
            tremors: true,
            p1_library: library,
            ..PLAIN
        };
        let Some(offered) = run(board, LoopDetectionMode::Interactive, Drive::Pass, 120) else {
            return;
        };
        assert_eq!(
            offered.terminal,
            Terminal::Offer {
                predicted_winner: Some(P0),
                mandatory: false
            },
            "{leg}"
        );
        let state = offered.state();
        let WaitingFor::LoopShortcut { certificate, .. } = &state.waiting_for else {
            unreachable!("the terminal above is an offer");
        };
        assert_eq!(
            (offer_schema(state).0, certificate.win_kind),
            (IterationCount::Fixed(10), Some(WinKind::LethalDamage)),
            "{leg}"
        );
        assert!(
            !certificate.unbounded.contains(&ResourceAxis::Life(P0))
                && !certificate.rising.contains(&ResourceAxis::Life(P0)),
            "{leg}: {certificate:?}"
        );
        assert_eq!(per_cycle_life(state), BTreeMap::from([(P1, -2)]), "{leg}");
        assert_take_wins(state, 10, 20, &leg);
    }
}

/// CR 704.5a + CR 733.2a: the same board with P1 at 4 life is at 3 at the ask and dies in the
/// second repetition, so the counted offer is 2, and its one repetition carries no P0 life.
#[test]
fn a_counted_controller_gain_beside_a_lethal_drain_is_published_on_no_axis() {
    let board = Board {
        p0_cards: &["Altar of the Brood", "Glowing One"],
        tremors: true,
        p1_life: 4,
        ..ALTAR_MILL
    };
    let Some(offered) = run(board, LoopDetectionMode::Interactive, Drive::Pass, 120) else {
        return;
    };
    assert_eq!(
        offered.terminal,
        Terminal::Offer {
            predicted_winner: Some(P0),
            mandatory: false
        }
    );
    let state = offered.state();
    let WaitingFor::LoopShortcut { certificate, .. } = &state.waiting_for else {
        unreachable!("the terminal above is an offer");
    };
    assert_eq!(
        (offer_schema(state).0, certificate.win_kind),
        (IterationCount::Fixed(2), Some(WinKind::LethalDamage))
    );
    assert_eq!(per_cycle_life(state), BTreeMap::from([(P1, -2)]));
    assert_take_wins(state, 2, 4, "P1 at 4 life");
}

/// P0's `Fixed(n)` declaration at `offered`, accepted by P1, ends the game with P1 at 0 life and P0
/// the winner (CR 704.5a). Impact Tremors dealt all of the life P1 started with.
fn assert_take_wins(offered: &GameState, n: u32, p1_started_at: u32, leg: &str) {
    let (proposed, _) = admitted(offered, P0, declare(IterationCount::Fixed(n)), leg);
    let (taken, _) = admitted(
        &proposed,
        P1,
        GameAction::RespondToShortcut {
            response: ShortcutResponse::Accept,
        },
        leg,
    );
    assert_eq!(
        (&taken.waiting_for, taken.players[1].life),
        (&WaitingFor::GameOver { winner: Some(P0) }, 0),
        "{leg}"
    );
    assert_eq!(
        complete_headline(&taken),
        (P0, "Impact Tremors", p1_started_at),
        "{leg}"
    );
}

/// CR 120.1 + CR 400.7: each repetition exiles Impact Tremors and returns it, so every hit comes
/// from a new object. The hits a take applies are counted like the ones it performs.
#[test]
fn a_take_counts_the_damage_of_a_source_that_returns_each_repetition() {
    let leg = "Impact Tremors";
    let offered = random_offer(
        Board {
            tremors: true,
            optional: true,
            ..PLAIN
        },
        leg,
    );
    assert!(
        matches!(
            offered.waiting_for,
            WaitingFor::LoopShortcut {
                predicted_winner: Some(P0),
                ..
            }
        ),
        "{:?}",
        offered.waiting_for
    );
    let take = random_take(&offered, 8, leg);
    assert!(take.applied > 0, "reach: some repetitions are applied");
    let life = |state: &GameState| state.players[1].life;
    assert_eq!(life(&take.taken), life(&take.offered) - 8);
    let incarnation = |state: &GameState| {
        state
            .battlefield
            .iter()
            .map(|id| &state.objects[id])
            .find(|object| object.name == "Impact Tremors")
            .map(|object| object.incarnation)
    };
    assert!(
        incarnation(&take.taken) > incarnation(&take.offered),
        "reach: the source is a new object: {:?} then {:?}",
        incarnation(&take.offered),
        incarnation(&take.taken)
    );
    let dealt = u32::try_from(20 - life(&take.taken)).expect("P1 gains no life");
    assert_eq!(damage_rows(&take.taken), [(P0, "Impact Tremors", dealt)]);
    let tally = take.taken.damage_tally.get().as_ref().expect("a tally");
    assert_eq!(tally.count, DamageCount::Complete);
}

/// One take of a random loop from its offer, run batched and inside `PerformEveryRepetition`
/// (`taken_both_ways`, which requires the two boards to agree).
struct RandomTake {
    offered: GameState,
    taken: GameState,
    /// The repetitions the batched take applied.
    applied: u32,
    /// The repetitions the batched leg performed.
    batched: Vec<RepetitionCapture>,
    /// Every repetition, from the performed leg.
    performed: Vec<RepetitionCapture>,
}

impl RandomTake {
    /// Whether the batched leg performed the performed-leg repetition `capture`, matched by its
    /// start's outcome draws.
    fn performs(&self, capture: &RepetitionCapture) -> bool {
        let at = capture.start.rng.outcome_draws();
        self.batched
            .iter()
            .any(|batched| batched.start.rng.outcome_draws() == at)
    }

    fn outcome_draws(&self) -> u64 {
        self.taken.rng.outcome_draws() - self.offered.rng.outcome_draws()
    }
}

/// `take` from `offered`, run both ways, capturing each leg's performed repetitions.
fn random_take_with(offered: &GameState, take: impl Fn(&GameState) -> GameState) -> RandomTake {
    let legs = std::cell::RefCell::new(Vec::new());
    let (taken, (), records) = crate::loop_shortcut::taken_both_ways(offered, |state| {
        take_repetition_captures();
        arm_repetition_capture();
        *state = take(state);
        legs.borrow_mut().push(take_repetition_captures());
    });
    let [batched, performed]: [Vec<RepetitionCapture>; 2] = legs
        .into_inner()
        .try_into()
        .unwrap_or_else(|_| panic!("both legs ran"));
    RandomTake {
        offered: offered.clone(),
        taken,
        applied: records.iter().map(|take| take.applied).sum(),
        batched,
        performed,
    }
}

/// P0's accepted `Fixed(n)` at `offered`, run both ways.
fn random_take(offered: &GameState, n: u32, leg: &str) -> RandomTake {
    random_take_with(offered, |state| accepted_take(state, n, leg).0)
}

/// The offered board of a random loop: `board` driven by passing to its offer.
fn random_offer(board: Board, leg: &str) -> GameState {
    let run = run(board, LoopDetectionMode::Interactive, Drive::Pass, 60)
        .unwrap_or_else(|| panic!("{leg}: reach: the board builds"));
    assert_eq!(
        counted_take(run.state()),
        CountedTake::Performs,
        "{leg}: reach: offered with a counted take"
    );
    run.state().clone()
}

/// The natural a `sides`-sided die rolls first from `state`'s generator.
fn first_natural(state: &GameState, sides: u8) -> u8 {
    state
        .rng
        .clone()
        .draw(RandomDraw::Outcome)
        .random_range(1..=sides)
}

/// The outcomes the repetition `capture` drew.
fn draws_in(capture: &RepetitionCapture) -> u64 {
    capture.end.rng.outcome_draws() - capture.start.rng.outcome_draws()
}

/// CR 706.2 + CR 733.1b: Swarming Goblins ("When this creature enters, roll a d20. / 1—9 | Create a
/// 1/1 red Goblin creature token. / 10—19 | Create two of those tokens. / 20 | Create three of
/// those tokens.") rolls one d20 a repetition; repetitions that rolled the same natural after the
/// same predecessor are one group, so a take of 100 applies some of them, and the board equals the
/// one performing every repetition.
#[test]
fn a_swarming_goblins_take_batches_by_roll() {
    let leg = "V1";
    let offered = random_offer(
        Board {
            optional: true,
            ..GOBLINS
        },
        leg,
    );
    perf_counters::reset();
    let take = random_take(&offered, 100, leg);
    assert_eq!(take.outcome_draws(), 100, "reach: one d20 a repetition");
    assert!(take.applied > 0, "{leg}: applied {}", take.applied);
    assert!(
        perf_counters::batched_journal_high_water() > 0,
        "{leg}: each repetition the take applies from a group is committed"
    );
}

/// CR 706.2 + CR 733.1b: with P1's Soul Warden ("Whenever another creature enters, you gain 1
/// life.") each Goblins repetition raises P1's life by the tokens its natural makes, and a take of
/// 30 still applies repetitions from their groups, P1's life as performing them leaves it.
#[test]
fn a_swarming_goblins_take_beside_soul_warden_batches_by_roll() {
    let leg = "V2";
    let offered = random_offer(
        Board {
            soul_warden: Some(P1),
            ..GOBLINS
        },
        leg,
    );
    let take = random_take(&offered, 30, leg);
    let performed_life = take.performed.last().expect("captured").end.players[1].life;
    assert!(
        take.taken.players[1].life > offered.players[1].life,
        "reach: P1's life rose"
    );
    assert_eq!(take.taken.players[1].life, performed_life);
    assert!(take.applied > 0, "{leg}: applied {}", take.applied);
}

/// CR 705.1 + CR 733.1b: Crazed Firecat ("When this creature enters, flip a coin until you lose a
/// flip. Put a +1/+1 counter on this creature for each flip you won.") draws a different number of
/// flips a repetition, and a take of 30 applies repetitions from their groups.
#[test]
fn a_crazed_firecat_take_batches_by_flips() {
    let leg = "V3";
    let offered = random_offer(
        Board {
            optional: true,
            ..FIRECAT
        },
        leg,
    );
    let take = random_take(&offered, 30, leg);
    assert!(
        take.batched.iter().any(|capture| draws_in(capture) == 1)
            && take.batched.iter().any(|capture| draws_in(capture) > 1),
        "reach: performed members drew one flip and more than one"
    );
    assert!(take.applied > 0, "{leg}: applied {}", take.applied);
}

/// CR 706.2 + CR 400.7 + CR 733.1b: Mother Kangaroo ("When this creature enters, roll a six-sided
/// die. Put a number of +1/+1 counters on this creature equal to the result.") rolls one d6 a
/// repetition; members with the same natural after predecessors that rolled differently re-base
/// the predecessor's counters and characteristics, so a take of 30 applies repetitions.
#[test]
fn a_mother_kangaroo_take_batches_by_roll() {
    let leg = "V4";
    let offered = random_offer(
        Board {
            p0_cards: &["Mother Kangaroo"],
            optional: true,
            seed: Some(2),
            detect_from: 22,
            ..PLAIN
        },
        leg,
    );
    let take = random_take(&offered, 30, leg);
    let naturals: Vec<u8> = take
        .performed
        .iter()
        .map(|capture| first_natural(&capture.start, 6))
        .collect();
    assert!(
        (1..naturals.len())
            .any(|b| (1..b)
                .any(|a| naturals[a] == naturals[b] && naturals[a - 1] != naturals[b - 1])),
        "reach: two same-natural members after differing predecessors: {naturals:?}"
    );
    assert!(take.applied > 0, "{leg}: applied {}", take.applied);
}

/// CR 704.5f + CR 733.1b: beside P0's Soul Warden ("Whenever another creature enters, you gain 1
/// life."), each Goblins repetition starts with the Goblin tokens its predecessor made, and
/// Worldgorger Dragon ("exile all other permanents you control") exiles them; a permanent its
/// repetition moves away is no survival lapse, so a take of 100 still applies repetitions.
#[test]
fn a_goblin_token_its_repetition_exiles_is_no_survival_lapse() {
    let leg = "V1b";
    let offered = random_offer(
        Board {
            optional: true,
            soul_warden: Some(P0),
            ..GOBLINS
        },
        leg,
    );
    let take = random_take(&offered, 100, leg);
    assert!(
        take.performed.iter().all(|capture| {
            capture.start.battlefield.iter().any(|id| {
                capture.start.objects[id].is_token && !capture.end.battlefield.contains(id)
            })
        }),
        "reach: every repetition exiles a Goblin token it started with"
    );
    assert!(take.applied > 0, "{leg}: applied {}", take.applied);
}

/// CR 122.1 + CR 733.1b: beside P1's Lumberknot ("Whenever a creature dies, put a +1/+1 counter on
/// this creature."), each Crazed Firecat repetition's Lumberknot trigger carries Lumberknot's last
/// known counters, one more at each member's start; a re-based member reads them on its own
/// start, so a take of 30 applies repetitions.
#[test]
fn a_lumberknot_trigger_reads_its_counters_on_each_members_start() {
    let leg = "V4b";
    let offered = random_offer(
        Board {
            optional: true,
            lumberknot: true,
            ..FIRECAT
        },
        leg,
    );
    let take = random_take(&offered, 30, leg);
    let counters: Vec<u32> = take
        .performed
        .iter()
        .map(|capture| {
            let lumberknot = capture
                .start
                .battlefield
                .iter()
                .map(|id| &capture.start.objects[id])
                .find(|object| object.name == "Lumberknot")
                .expect("Lumberknot stays");
            lumberknot
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0)
        })
        .collect();
    assert!(
        counters.windows(2).all(|pair| pair[0] < pair[1]),
        "reach: Lumberknot's counters differ at every start: {counters:?}"
    );
    assert!(take.applied > 0, "{leg}: applied {}", take.applied);
}

/// The count `state`'s open offer names.
fn offered_count(state: &GameState) -> &IterationCount {
    match &state.waiting_for {
        WaitingFor::LoopShortcut { schema, .. } => &schema.iteration_count,
        other => panic!("no offer: {other:?}"),
    }
}

/// P0's `Fixed(12)` at the offered `state`, accepted by P1, which halts within 1 to 11
/// repetitions.
fn halted_take(state: &GameState, leg: &str) -> GameState {
    let (proposed, _) = admitted(state, P0, declare(IterationCount::Fixed(12)), leg);
    let (taken, events) = admitted(
        &proposed,
        P1,
        GameAction::RespondToShortcut {
            response: ShortcutResponse::Accept,
        },
        leg,
    );
    assert!(
        (1..12).contains(&repetitions(&events)),
        "{leg}: halted after {} repetitions",
        repetitions(&events)
    );
    taken
}

/// Asserts a halted take from `offered`, run both ways, stops before Swarming Goblins rolls a 4,
/// and returns the taken board.
fn halts_before_a_four(offered: &GameState, leg: &str) -> GameState {
    let take = random_take_with(offered, |state| halted_take(state, leg));
    let top = take.taken.stack.last().expect("the next roll's trigger");
    assert_eq!(
        (
            &take.taken.waiting_for,
            take.taken.objects[&top.source_id].name.as_str(),
            first_natural(&take.taken, 20)
        ),
        (&WaitingFor::Priority { player: P0 }, "Swarming Goblins", 4),
        "{leg}: the take halts before the roll of a 4"
    );
    take.taken
}

/// CR 733.2a + CR 603.3b: Dee Kay, Finder of the Lost's "Whenever you roll a 4, you may tap or
/// untap target artifact or creature." opens a prompt on the repetition that rolls a 4, which
/// halts the take there; no group applies past it, so the batched take delivers what the
/// performed one does. CR 104.4b + CR 603.5: that optional action makes the offer name a count.
#[test]
fn a_die_roll_that_opens_a_prompt_halts_the_take_both_ways() {
    let leg = "V5";
    let offered = random_offer(
        Board {
            optional: true,
            dee_kay: Some(P0),
            ..GOBLINS
        },
        leg,
    );
    assert_eq!(
        offered_count(&offered),
        &IterationCount::Fixed(MAX_SHORTCUT_CYCLES_MIRROR),
        "{leg}"
    );
    halts_before_a_four(&offered, leg);
}

/// CR 104.4b + CR 603.5 + CR 733.2a: with no out, Dee Kay's "Whenever you roll a 4, you may tap
/// or untap target artifact or creature." and "Whenever you roll a 6, return target creature card
/// from your graveyard to your hand." open choices on rolls the reading never drew, so the loop is
/// offered with a count, not drawn. A take halts before the roll of a 4, and the choices that roll
/// opens stay P0's: the target as the trigger is put on the stack (CR 603.3d), then whether to tap
/// or untap (CR 608.2d).
#[test]
fn a_die_roll_whose_unrolled_results_open_a_choice_is_offered_a_count() {
    let leg = "F6";
    let offered = random_offer(
        Board {
            dee_kay: Some(P0),
            ..GOBLINS
        },
        leg,
    );
    assert_eq!(
        offered_count(&offered),
        &IterationCount::Fixed(MAX_SHORTCUT_CYCLES_MIRROR),
        "{leg}"
    );
    let pass = |state: &GameState, seat| admitted(state, seat, GameAction::PassPriority, leg).0;
    let rolled = pass(&pass(&halts_before_a_four(&offered, leg), P0), P1);
    let WaitingFor::TriggerTargetSelection {
        player,
        selection,
        source_id,
        ..
    } = &rolled.waiting_for
    else {
        panic!("{leg}: the 4 asks for a target: {:?}", rolled.waiting_for);
    };
    assert_eq!(
        (
            *player,
            source_id.map(|id| rolled.objects[&id].name.as_str())
        ),
        (P0, Some("Dee Kay, Finder of the Lost")),
        "{leg}"
    );
    let legal: Vec<&str> = (selection.current_legal_targets.iter())
        .filter_map(|target| match target {
            TargetRef::Object(id) => Some(rolled.objects[id].name.as_str()),
            TargetRef::Player(_) => None,
        })
        .collect();
    for name in ["Dee Kay, Finder of the Lost", "Swarming Goblins", "Goblin"] {
        assert!(legal.contains(&name), "{leg}: {name} in {legal:?}");
    }
    let target = selection.current_legal_targets.first().cloned();
    let chosen = admitted(&rolled, P0, GameAction::ChooseTarget { target }, leg).0;
    let resolving = pass(&pass(&chosen, P0), P1);
    assert!(
        matches!(
            &resolving.waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, source_id, .. }
                if resolving.objects[source_id].name == "Dee Kay, Finder of the Lost"
        ),
        "{leg}: {:?}",
        resolving.waiting_for
    );
}

/// Asserts every drive at `board`, whose loop rolls a die each cycle, stops at P0's draw offer
/// naming `count`.
fn a_random_outcome_is_offered_with(board: Board, count: IterationCount) {
    for drive in EVERY_DRIVE {
        let Some(run) = run(board, LoopDetectionMode::Interactive, drive, 60) else {
            return;
        };
        assert_eq!(
            run.terminal,
            Terminal::Offer {
                predicted_winner: None,
                mandatory: false
            },
            "{drive:?}"
        );
        assert_eq!(offered_count(run.state()), &count, "{drive:?}");
        assert!(
            run.state().rng.outcome_draws() > 0,
            "{drive:?}: reach: a d20 was rolled"
        );
    }
}

/// CR 104.4b + CR 603.2: Monoxa, Midway Manager ("Whenever you roll a 3 or higher, Monoxa gains
/// first strike until end of turn. If the roll was 4 or higher, it gains menace until end of turn.
/// If the roll was 5 or higher, it gains lifelink until end of turn.") reads the roll but names no
/// choice, so every action in the loop is mandatory and the offer stays without end.
#[test]
fn a_die_roll_a_choiceless_trigger_reads_is_offered_without_end() {
    a_random_outcome_is_offered_with(
        Board {
            p0_cards: &["Swarming Goblins", "Monoxa, Midway Manager"],
            ..PLAIN
        },
        IterationCount::WithoutEnd,
    );
}

/// CR 104.4b + CR 603.5 + CR 733.2a: Goblin Blastronauts ("Whenever you roll a 6, you may copy the
/// spell, ability, or Attraction visit that caused you to roll that die. You may choose new
/// targets for the copy.") makes a 6 an optional action, so the loop is offered with a count.
#[test]
fn a_die_roll_whose_six_offers_a_copy_is_offered_a_count() {
    a_random_outcome_is_offered_with(
        Board {
            p0_cards: &["Swarming Goblins", "Goblin Blastronauts"],
            ..PLAIN
        },
        IterationCount::Fixed(MAX_SHORTCUT_CYCLES_MIRROR),
    );
}

/// CR 104.4b + CR 109.5 + CR 603.2: Dee Kay on P1's battlefield triggers only on P1's rolls
/// ("Whenever you roll ..."), so P0's d20 never triggers it and the Goblins loop is a draw.
#[test]
fn a_die_roll_an_opponents_dee_kay_never_triggers_on_is_a_draw() {
    a_random_outcome_is_drawn(Board {
        dee_kay: Some(P1),
        ..GOBLINS
    });
}

/// CR 104.4b + CR 608.2d: Earth-Cult Elemental ("When this creature enters, roll a d20. 1—9 | Each
/// player sacrifices a permanent of their choice.") returns with Worldgorger Dragon each cycle.
/// P1 controls no permanent, so a roll of 10 or more resolves with no choice, but a 1–9 makes P0
/// choose a permanent to sacrifice, Animate Dead among them, which ends the loop: a roll of 10 or
/// more is offered with a count.
#[test]
fn a_die_roll_whose_unrolled_branch_opens_a_choice_is_offered_a_count() {
    let board = |seed| Board {
        earth_cult: true,
        seed: Some(seed),
        ..PLAIN
    };
    let mut first = None;
    let Some(counted) = run_observed(
        board(4),
        LoopDetectionMode::Interactive,
        Drive::Pass,
        80,
        |state| {
            first.get_or_insert(first_natural(state, 20));
        },
    ) else {
        return;
    };
    assert_eq!(
        counted.terminal,
        Terminal::Offer {
            predicted_winner: None,
            mandatory: false
        }
    );
    assert_eq!(
        offered_count(counted.state()),
        &IterationCount::Fixed(MAX_SHORTCUT_CYCLES_MIRROR)
    );
    assert!(
        counted.state().rng.outcome_draws() > 0 && first >= Some(10),
        "reach: a d20 rolled {first:?}"
    );
    let Some(opened) = run(board(1), LoopDetectionMode::Interactive, Drive::Pass, 80) else {
        return;
    };
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        effect_kind,
        ..
    } = &opened.state().waiting_for
    else {
        panic!("a 1–9 asks P0: {:?}", opened.state().waiting_for);
    };
    let names: Vec<&str> = (cards.iter())
        .map(|id| opened.state().objects[id].name.as_str())
        .collect();
    assert_eq!(
        (*player, effect_kind),
        (P0, &engine::types::ability::EffectKind::Sacrifice)
    );
    assert!(names.contains(&"Animate Dead"), "{names:?}");
}

/// `seats` players in P0's main phase: P0 controls Leyline of Anticipation, Dualcaster Mage and
/// `p0_cards`, casts Myrkul's Edict, then Animate Dead on its Worldgorger Dragon over it, under
/// `seed`; the state at the first offer or opponent choice, and the Edict.
fn dualcaster_edict(
    db: &'static engine::database::card_db::CardDatabase,
    seats: u8,
    seed: u64,
    p0_cards: &[&str],
) -> (GameState, ObjectId) {
    let (state, edict, _) = dualcaster_edict_until(db, seats, seed, p0_cards, |waiting_for| {
        matches!(
            waiting_for,
            WaitingFor::LoopShortcut { .. } | WaitingFor::NamedChoice { .. }
        )
    });
    (state, edict)
}

/// The d20s the driven actions rolled: the most in one action, and the count between each
/// Worldgorger Dragon entry and the next.
struct Rolls {
    most_in_one_action: usize,
    per_dragon_entry: Vec<usize>,
}

/// [`dualcaster_edict`]'s board, driven until `stop` holds.
fn dualcaster_edict_until(
    db: &'static engine::database::card_db::CardDatabase,
    seats: u8,
    seed: u64,
    p0_cards: &[&str],
    stop: impl Fn(&WaitingFor) -> bool,
) -> (GameState, ObjectId, Rolls) {
    let mut scenario = GameScenario::new_n_player(seats, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let dragon = scenario.add_real_card(P0, "Worldgorger Dragon", Zone::Graveyard, db);
    scenario.add_real_card(P0, "Leyline of Anticipation", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Dualcaster Mage", Zone::Battlefield, db);
    for name in p0_cards {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let edict = scenario.add_real_card(P0, "Myrkul's Edict", Zone::Hand, db);
    let animate = scenario.add_real_card(P0, "Animate Dead", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    for seat in (0..seats).map(PlayerId) {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Swamp", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    runner.state_mut().rng = GameRng::seed_from_u64(seed);
    drop(runner.cast(edict).commit());
    drop(runner.cast(animate).target_object(dragon).commit());
    let mut rolls = Rolls {
        most_in_one_action: 0,
        per_dragon_entry: vec![0],
    };
    for beat in 0..200 {
        let state = runner.state();
        if stop(&state.waiting_for) {
            break;
        }
        let Some(action) = archer_beat(state, beat, animate) else {
            break;
        };
        let result = runner.act(action).expect("legal");
        let mut rolled = 0;
        for event in &result.events {
            match event {
                GameEvent::DieRolled { .. } => {
                    rolled += 1;
                    *rolls.per_dragon_entry.last_mut().expect("an entry") += 1;
                }
                GameEvent::ZoneChanged {
                    object_id,
                    to: Zone::Battlefield,
                    ..
                } if *object_id == dragon => rolls.per_dragon_entry.push(0),
                _ => {}
            }
        }
        rolls.most_in_one_action = rolls.most_in_one_action.max(rolled);
    }
    (runner.state().clone(), edict, rolls)
}

/// CR 707.10 + CR 101.3 + CR 104.4b: Dualcaster Mage ("When this creature enters, copy target
/// instant or sorcery spell.") returns with Worldgorger Dragon ("When this creature leaves the
/// battlefield, return the exiled cards to the battlefield under their owners' control.") each
/// cycle and copies Myrkul's Edict beneath the loop. The copy's d20 ("1—9 | Choose an opponent.
/// That player sacrifices a creature of their choice.") resolves inside the mandatory recurrence,
/// and no opponent controls a creature, so no answer to any result stops it: at three seats and
/// at two, where the opponent choice has one option, the loop is offered without end, and every
/// player accepting it draws the game.
#[test]
fn a_copied_spells_die_roll_whose_choices_cannot_stop_it_is_a_draw() {
    let Some(db) = shared_card_db() else { return };
    for seats in [3u8, 2] {
        let (opened, edict) = dualcaster_edict(db, seats, 1, &[]);
        assert!(
            matches!(
                &opened.waiting_for,
                WaitingFor::NamedChoice {
                    player: P0,
                    choice_type: engine::types::ability::ChoiceType::Opponent { .. },
                    options,
                    ..
                } if options.len() == usize::from(seats) - 1
            ),
            "{seats} seats: {:?}",
            opened.waiting_for
        );
        assert!(
            opened.stack.iter().any(|entry| entry.id == edict),
            "reach: the cast Edict is still beneath"
        );

        let (offered, _) = dualcaster_edict(db, seats, 4, &[]);
        assert!(offered.rng.outcome_draws() > 0, "reach: a d20 was rolled");
        assert_eq!(
            offered_count(&offered),
            &IterationCount::WithoutEnd,
            "{seats} seats"
        );
        let mut runner = GameRunner::from_state(offered);
        runner.act(DECLARE_WITHOUT_END).expect("declare");
        let mut accepts = 0;
        while matches!(
            runner.state().waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ) && accepts < seats
        {
            runner
                .act(GameAction::RespondToShortcut {
                    response: ShortcutResponse::Accept,
                })
                .expect("accept");
            accepts += 1;
        }
        assert_eq!(
            (runner.state().waiting_for.clone(), accepts),
            (WaitingFor::GameOver { winner: None }, seats - 1),
            "{seats} seats"
        );
    }
}

/// CR 706.6 + CR 104.4b: beside Pixie Guide ("If you would roll one or more dice, instead roll
/// that many dice plus one and ignore the lowest roll."), every die a forced result shows ties for
/// the lowest, and the roll ignored among equal results is no way to stop the copied Edict's loop,
/// which is offered without end and drawn when every player accepts.
#[test]
fn a_tie_among_forced_dice_is_no_way_to_stop_the_loop() {
    let Some(db) = shared_card_db() else { return };
    let seats = 3;
    let (offered, _) = dualcaster_edict(db, seats, 4, &["Pixie Guide"]);
    assert!(offered.rng.outcome_draws() > 0, "reach: a d20 was rolled");
    assert_eq!(offered_count(&offered), &IterationCount::WithoutEnd);
    let mut runner = GameRunner::from_state(offered);
    runner.act(DECLARE_WITHOUT_END).expect("declare");
    let mut accepts = 0;
    while matches!(
        runner.state().waiting_for,
        WaitingFor::RespondToShortcut { .. }
    ) && accepts < seats
    {
        runner
            .act(GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            })
            .expect("accept");
        accepts += 1;
    }
    assert_eq!(
        (runner.state().waiting_for.clone(), accepts),
        (WaitingFor::GameOver { winner: None }, seats - 1)
    );
}

/// CR 104.4b + CR 707.10: with a second Dualcaster Mage ("When this creature enters, copy target
/// instant or sorcery spell."), each cycle copies Myrkul's Edict twice, and each copy rolls its own
/// d20 ("1—9 | Choose an opponent. That player sacrifices a creature of their choice."). The proof
/// holds one natural for every d20 it replays, so two rolls in one cycle keep the offer's count
/// even though no result here can stop the loop; one Mage rolls once a cycle and is offered
/// without end.
#[test]
fn a_cycle_rolling_in_two_resolutions_keeps_its_count() {
    let Some(db) = shared_card_db() else { return };
    let offer = |waiting_for: &WaitingFor| matches!(waiting_for, WaitingFor::LoopShortcut { .. });
    let largest = |rolls: &Rolls| rolls.per_dragon_entry.iter().copied().max();

    let (once, _, rolls) = dualcaster_edict_until(db, 2, 4, &[], offer);
    assert_eq!(largest(&rolls), Some(1), "reach: one d20 a cycle");
    assert_eq!(offered_count(&once), &IterationCount::WithoutEnd);

    let (twice, edict, rolls) = dualcaster_edict_until(db, 2, 4, &["Dualcaster Mage"], offer);
    assert_eq!(
        (rolls.most_in_one_action, largest(&rolls)),
        (1, Some(2)),
        "reach: two d20s a cycle, in separate actions: {:?}",
        rolls.per_dragon_entry
    );
    assert!(
        twice.stack.iter().any(|entry| entry.id == edict),
        "reach: the cast Edict is still beneath"
    );
    assert_eq!(
        offered_count(&twice),
        &IterationCount::Fixed(MAX_SHORTCUT_CYCLES_MIRROR)
    );
}

/// CR 104.4b + CR 608.2d: a mandatory span whose profile is refused runs no proof: reading it runs
/// no forced-outcome proof, and deciding it runs no every-option proof. On the copied Myrkul's
/// Edict loop at three seats under seed 0, a kept d20 opens "Choose an opponent." and every period
/// read holds a decision.
#[test]
fn a_refused_mandatory_span_runs_no_proof() {
    let Some(db) = shared_card_db() else { return };
    let (opened, _) = dualcaster_edict(db, 3, 0, &[]);
    let animate = (opened.objects.values())
        .find(|object| object.name == "Animate Dead")
        .map(|object| object.id)
        .expect("Animate Dead");
    let mut runner = GameRunner::from_state(opened);
    let (mut named, mut decided) = (0, 0);
    let mut refused = None;
    for beat in 0..12 {
        let state = runner.state();
        let view = engine::game::play_trace_view(state).expect("a play trace");
        for &span in &view.named[named..] {
            if span.cause != NamingCause::MandatoryRecurrence {
                continue;
            }
            let before = play_trace_counters();
            let Some((_, profile)) = mandatory_reading_for_tests(state, span) else {
                continue;
            };
            assert_eq!(
                play_trace_counters().since(before).confirm_drives,
                1,
                "reading {span:?} replays it once and proves nothing"
            );
            assert!(
                [LoopDecision::Decision, LoopDecision::Random]
                    .iter()
                    .all(|member| profile.members.contains(member)),
                "{profile:?}"
            );
            refused.get_or_insert((state.clone(), span));
        }
        named = view.named.len();
        let action = archer_beat(state, beat, animate).expect("the loop runs");
        let before = play_trace_counters();
        runner.act(action).expect("legal");
        let drives = play_trace_counters().since(before).confirm_drives;
        assert!(
            drives <= 1,
            "beat {beat}: deciding reads a span once: {drives}"
        );
        decided += drives;
    }
    assert!(decided > 1, "reach: spans were decided");
    let (state, span) = refused.expect("reach: a mandatory span was read");
    let before = play_trace_counters();
    mandatory_offered_count_for_tests(&state, span).expect("the span reads");
    assert!(
        play_trace_counters().since(before).confirm_drives > 1,
        "reach: the count its offer names runs the forced-outcome proof"
    );
}

/// CR 104.4b + CR 109.5 + CR 603.2 + CR 603.4: Goblin Blastronauts on P1's battlefield ("Whenever
/// you roll a 6, ...") never triggers on P0's d20, so it reads none of the Goblin tokens the roll
/// makes and the Goblins loop is a draw.
#[test]
fn a_die_roll_an_opponents_blastronauts_never_triggers_on_is_a_draw() {
    a_random_outcome_is_drawn(Board {
        p1_cards: &["Goblin Blastronauts"],
        ..GOBLINS
    });
}

/// CR 705.1 + CR 733.1b + CR 733.2a: beside P1's Soul Warden and Serra Ascendant ("As long as you
/// have 30 or more life, this creature gets +5/+5 and has flying."), from P1 at 4 life, the
/// Firecat repetition across which P1's life reaches 30 is performed; no group measured before
/// that crossing applies after it, and a key certifies again from members after it.
#[test]
fn a_crossing_over_drawn_results_is_performed_and_its_groups_are_measured_again() {
    let leg = "V6";
    let mut offered = random_offer(
        Board {
            optional: true,
            soul_warden: Some(P1),
            p0_cards: &["Crazed Firecat"],
            p1_cards: &["Serra Ascendant"],
            ..PLAIN
        },
        leg,
    );
    offered.players[1].life = 4;
    let take = random_take(&offered, 40, leg);
    let life = |state: &GameState| state.players[1].life;
    let after = |capture: &RepetitionCapture| life(&capture.start) >= 30;
    let crossing = take
        .performed
        .iter()
        .position(|capture| !after(capture) && life(&capture.end) >= 30)
        .expect("reach: P1's life passes 30 in the performed leg");
    assert!(take.applied > 0, "{leg}: applied {}", take.applied);
    assert!(
        take.performs(&take.performed[crossing]),
        "{leg}: the crossing repetition is performed"
    );
    assert!(
        take.performs(&take.performed[crossing + 1]),
        "{leg}: the repetition after the crossing is performed"
    );
    let first_applied = (crossing + 1..take.performed.len())
        .find(|&at| !take.performs(&take.performed[at]))
        .unwrap_or_else(|| panic!("{leg}: a repetition after the crossing is applied"));
    let key = |at: usize| {
        (
            draws_in(&take.performed[at - 1]),
            draws_in(&take.performed[at]),
        )
    };
    let measured = (crossing + 1..first_applied)
        .filter(|&at| take.performs(&take.performed[at]) && key(at) == key(first_applied))
        .count();
    assert!(
        measured >= 2,
        "{leg}: repetition {first_applied} applies from a group measured after the crossing"
    );
    let one_after_one = |at: usize| key(at) == (1, 1);
    assert!(
        (1..crossing)
            .filter(|&at| one_after_one(at) && take.performs(&take.performed[at]))
            .count()
            >= 2,
        "reach: the one-flip-after-one-flip key is measured before the crossing"
    );
    assert!(
        (crossing + 1..take.performed.len())
            .any(|at| one_after_one(at) && !take.performs(&take.performed[at])),
        "{leg}: the one-flip-after-one-flip key certifies again after the crossing and applies"
    );
    assert_eq!(take.applied, 4, "{leg}: applied");
}

/// CR 607.2a + CR 400.7: across a performed Goblins take, `linked_exile_lki` holds only
/// Worldgorger Dragon's entry for the cards still exiled, never one per repetition.
#[test]
fn linked_exile_lki_keeps_one_entry_across_a_goblins_take() {
    let leg = "V10";
    let offered = random_offer(
        Board {
            optional: true,
            ..GOBLINS
        },
        leg,
    );
    let _every = engine::game::period_batch::PerformEveryRepetition::enter();
    take_repetition_captures();
    arm_repetition_capture();
    accepted_take(&offered, 12, leg);
    let captures = take_repetition_captures();
    assert_eq!(captures.len(), 12, "reach: every repetition captured");
    for capture in &captures {
        let state = &capture.start;
        let dragon = state
            .objects
            .values()
            .find(|object| object.name == "Worldgorger Dragon")
            .expect("the Dragon")
            .id;
        assert!(
            state.linked_exile_lki.contains_key(&dragon),
            "reach: Worldgorger Dragon's departure entry"
        );
        assert_eq!(
            state.linked_exile_lki.values().map(Vec::len).sum::<usize>(),
            1,
            "{leg}: {:?}",
            state.linked_exile_lki
        );
    }
}

/// CR 400.7 + CR 607.2a: Worldgorger Dragon's exile links belong to the object that leaves the
/// battlefield, so a slice in which the Dragon leaves, applied to its start, ends with the links
/// and this turn's exiled-with list the live play ends with.
#[test]
fn a_dragon_exit_slice_applied_prunes_the_links_the_live_exit_prunes() {
    use engine::game::period_batch::apply_slice;
    let mut frames = Vec::new();
    run_observed(
        Board {
            optional: true,
            ..GOBLINS
        },
        LoopDetectionMode::Interactive,
        Drive::Pass,
        60,
        |state| frames.push(state.clone()),
    )
    .expect("reach: the board builds");
    let dragon_on_battlefield = |state: &GameState| {
        state
            .battlefield
            .iter()
            .find(|id| state.objects[*id].name == "Worldgorger Dragon")
            .copied()
    };
    let mut exits = 0;
    for pair in frames.windows(2) {
        let [pre, post] = pair else { unreachable!() };
        let Some(dragon) = dragon_on_battlefield(pre) else {
            continue;
        };
        if dragon_on_battlefield(post).is_some() {
            continue;
        }
        exits += 1;
        assert!(
            pre.exile_links.iter().any(|link| link.source_id == dragon),
            "reach: the Dragon's links before it leaves"
        );
        let slice = slice_between(pre, post).expect("the later frame extends the earlier");
        let mut applied = pre.clone();
        apply_slice(&mut applied, &slice).expect("the slice applies");
        assert_eq!(applied.exile_links, post.exile_links, "exit {exits}");
        assert_eq!(
            applied.cards_exiled_with_source_this_turn, post.cards_exiled_with_source_this_turn,
            "exit {exits}"
        );
    }
    assert!(exits > 0, "reach: the Dragon leaves the battlefield");
}

/// CR 733.1b + CR 733.2a: a group whose second member does not certify sends the rest of the take
/// down the performed path: every repetition from the refusal on is performed, after repetitions
/// before it were applied.
#[test]
fn a_refused_group_certification_performs_the_rest_of_the_take() {
    let leg = "V20";
    let offered = random_offer(
        Board {
            optional: true,
            ..FIRECAT
        },
        leg,
    );
    let unarmed = random_take(&offered, 30, leg);
    arm_group_refusal(2);
    let take = random_take(&offered, 30, leg);
    let forced = take_forced_group_refusal().expect("reach: a certification was refused");
    let from_refusal = |capture: &&RepetitionCapture| capture.start.rng.outcome_draws() >= forced;
    assert!(
        unarmed
            .performed
            .iter()
            .filter(from_refusal)
            .any(|capture| !unarmed.performs(capture)),
        "reach: unarmed, a repetition from the refusal on is applied"
    );
    assert!(
        take.performed
            .iter()
            .any(|capture| !from_refusal(&capture) && !take.performs(capture)),
        "{leg}: a repetition before the refusal is applied"
    );
    assert!(
        take.performed
            .iter()
            .filter(from_refusal)
            .all(|capture| take.performs(capture)),
        "{leg}: every repetition from the refusal on is performed"
    );
}

/// Two members of one group key in a performed Goblins take beside P1's Soul Warden, picked by
/// the natural each rolled and the tokens its two predecessors made.
struct SameKeyMembers {
    captures: Vec<RepetitionCapture>,
    template: usize,
    live: usize,
}

impl SameKeyMembers {
    fn of(leg: &str) -> Self {
        let offered = random_offer(
            Board {
                soul_warden: Some(P1),
                ..GOBLINS
            },
            leg,
        );
        let captures = {
            let _every = engine::game::period_batch::PerformEveryRepetition::enter();
            take_repetition_captures();
            arm_repetition_capture();
            accepted_take(&offered, 30, leg);
            take_repetition_captures()
        };
        let natural = |at: usize| first_natural(&captures[at].start, 20);
        // Swarming Goblins: 1—9 one token, 10—19 two, 20 three.
        let tokens = |at: usize| match natural(at) {
            1..=9 => 1,
            10..=19 => 2,
            _ => 3,
        };
        let key = |at: usize| (natural(at), tokens(at - 1), tokens(at - 2));
        let (template, live) = (2..captures.len())
            .flat_map(|live| (2..live).map(move |template| (template, live)))
            .find(|&(template, live)| key(template) == key(live))
            .expect("reach: two members of one key");
        Self {
            captures,
            template,
            live,
        }
    }

    fn template_start(&self) -> &GameState {
        &self.captures[self.template].start
    }

    fn live_start(&self) -> &GameState {
        &self.captures[self.live].start
    }

    /// The template re-based onto the repetition starting at `live_start`.
    fn rebase(&self, live_start: &GameState) -> Result<RepetitionSlice, BatchRefusal> {
        let template = &self.captures[self.template];
        grouped_rebase_for_tests(
            [
                &self.captures[self.template - 1].start,
                &template.start,
                &template.end,
            ],
            [&self.captures[self.live - 1].start, live_start],
        )
    }

    /// A clone of the live start with `edit` applied to its stack entry `entry`'s triggered
    /// ability.
    fn live_with(&self, entry: usize, edit: impl FnOnce(&mut ResolvedAbility)) -> GameState {
        let mut live = self.live_start().clone();
        let StackEntryKind::TriggeredAbility { ability, .. } = &mut live.stack[entry].kind else {
            panic!("a triggered ability at {entry}");
        };
        edit(ability);
        live
    }
}

/// The zone-ledger indices a slice records, in journal order.
fn zone_ledger_indices(slice: &RepetitionSlice) -> Vec<usize> {
    slice
        .entries
        .iter()
        .filter_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::ZoneChange(command)) => Some(command.turn_zone_change_index),
            Some(ResolvedRulesCommand::ZoneRecord(record)) => match &record.edit {
                ResolvedZoneRecordEdit::Append { expected_index, .. } => Some(*expected_index),
                ResolvedZoneRecordEdit::ObservationSettled { position, .. } => Some(*position),
                ResolvedZoneRecordEdit::Rewrite {
                    zone_change: Some(rewrite),
                    ..
                } => Some(rewrite.index),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// The stack position of Swarming Goblins' trigger, and the timestamp its triggering zone change
/// recorded for its source.
fn goblins_trigger(state: &GameState) -> (usize, u64) {
    state
        .stack
        .iter()
        .enumerate()
        .find_map(|(at, entry)| match &entry.kind {
            StackEntryKind::TriggeredAbility {
                trigger_event: Some(GameEvent::ZoneChanged { record, .. }),
                ..
            } if state.objects[&entry.source_id].name == "Swarming Goblins" => Some((
                at,
                record
                    .trigger_source_context
                    .as_ref()
                    .expect("a recorded source")
                    .timestamp,
            )),
            _ => None,
        })
        .expect("Swarming Goblins' trigger on the stack")
}

/// CR 400.7 + CR 608.2h + CR 733.1b: a group's template re-based onto a later member of its key
/// is that member's performed slice: an index the template minted moves by the zone ledger's
/// length difference, and the timestamp a pending trigger carries from before the template's
/// predecessor takes the value the later member's start holds in its place.
#[test]
fn a_grouped_rebase_is_the_later_members_slice() {
    let members = SameKeyMembers::of("V13");
    let (template, live) = (members.template_start(), members.live_start());
    let older = members.captures[members.template - 1]
        .start
        .zone_changes_this_turn
        .len();
    let (_, carried) = goblins_trigger(template);
    let (_, live_carried) = goblins_trigger(live);
    assert!(
        carried < members.captures[members.template - 1].start.next_timestamp,
        "reach: the template's start stack carries a timestamp from before its predecessor"
    );
    assert_ne!(carried, live_carried);
    let measured = slice_between(template, &members.captures[members.template].end).unwrap();
    let rebased = members.rebase(live).expect("re-based");
    let shift = live.zone_changes_this_turn.len() - template.zone_changes_this_turn.len();
    let indices = zone_ledger_indices(&measured);
    assert!(
        indices.iter().any(|&index| index >= older),
        "reach: the template minted a zone-ledger index"
    );
    let expected: Vec<usize> = indices
        .iter()
        .map(|&index| if index >= older { index + shift } else { index })
        .collect();
    assert_eq!(zone_ledger_indices(&rebased), expected);
    let performed = slice_between(live, &members.captures[members.live].end).unwrap();
    assert!(condition_one_equal_for_tests(&rebased, &performed));
}

/// CR 400.7: start stacks of different lengths do not pair.
#[test]
fn a_grouped_rebase_refuses_start_stacks_of_different_lengths() {
    let members = SameKeyMembers::of("V13");
    assert!(
        members.rebase(members.live_start()).is_ok(),
        "reach: unedited"
    );
    let mut live = members.live_start().clone();
    live.stack.pop_back();
    assert_eq!(members.rebase(&live), Err(BatchRefusal::Unrepresentable));
}

/// CR 400.7: a start entry whose operands differ from its counterpart's does not pair.
#[test]
fn a_grouped_rebase_refuses_start_entries_whose_walks_differ() {
    let members = SameKeyMembers::of("V13");
    assert!(
        members.rebase(members.live_start()).is_ok(),
        "reach: unedited"
    );
    let (entry, _) = goblins_trigger(members.live_start());
    let live = members.live_with(entry, |ability| ability.trigger_source = None);
    assert_eq!(members.live_start().stack.len(), live.stack.len());
    assert_eq!(members.rebase(&live), Err(BatchRefusal::Unrepresentable));
}

/// CR 400.7: one value the template's start carries, paired with two live values, does not pair.
#[test]
fn a_grouped_rebase_refuses_a_carried_value_paired_with_two() {
    let members = SameKeyMembers::of("V13");
    assert!(
        members.rebase(members.live_start()).is_ok(),
        "reach: unedited"
    );
    let (goblins, _) = goblins_trigger(members.live_start());
    let entry = 1 - goblins;
    let live = members.live_with(entry, |ability| {
        let source = ability.trigger_source.as_mut().expect("a recorded source");
        source.timestamp += 1000;
    });
    assert_eq!(members.rebase(&live), Err(BatchRefusal::Unrepresentable));
}

/// CR 401.2 + CR 701.20e + CR 733.2a: Altar of the Brood under P0 mills P1's library, and P1 has
/// a Swamp and Vizier of the Menagerie ("You may look at the top card of your library any time. /
/// You may cast creature spells from the top of your library. / You can spend mana of any type to
/// cast creature spells."). Coffin Purge ("Exile target card from a graveyard. / Flashback {B}")
/// is third or fourth in P1's library. Only P1 may look at its top card, so P0 is sent the same
/// frames whichever is third until it is milled, and once Coffin Purge is in P1's graveyard P1 can
/// cast it (CR 702.34a).
#[test]
fn a_library_card_one_player_may_look_at_decides_no_offer() {
    let mut legs = Vec::new();
    for library in [
        (60, &["Swamp", "Swamp", "Coffin Purge", "Swamp"][..]),
        (60, &["Swamp", "Swamp", "Swamp", "Coffin Purge"]),
    ] {
        let board = Board {
            p1_cards: &["Swamp", "Vizier of the Menagerie"],
            p1_library: library,
            ..ALTAR_MILL
        };
        let Some(built) = build(board, LoopDetectionMode::Interactive) else {
            return;
        };
        let mut frames = Vec::new();
        let run = drive_built(built, board, Drive::Pass, 120, |state, produced| {
            frames.push((
                60 - state.library_of(P1).len(),
                SeatFrame::at(state, produced, P0),
            ));
        });
        legs.push((frames, run));
    }
    let mut compared = 0;
    for (frame, ((milled, sent), (other_milled, other_sent))) in
        legs[0].0.iter().zip(&legs[1].0).enumerate()
    {
        if *milled >= 3 || *other_milled >= 3 {
            break;
        }
        assert_eq!(
            sent.differs(other_sent),
            Vec::<&str>::new(),
            "frame {frame}"
        );
        compared += 1;
    }
    assert!(compared > 0, "reach");
    for (frames, run) in &legs {
        let state = run.state();
        assert_eq!(
            (
                matches!(run.terminal, Terminal::Offer { .. }),
                state.library_of(P1).len(),
                names_of(state, state.players[1].graveyard.iter()),
                frames.len(),
            ),
            (
                true,
                58,
                vec!["Swamp".to_string(), "Swamp".to_string()],
                legs[0].0.len()
            ),
            "{:?}",
            run.terminal
        );
    }

    // P0 declares the offered count, P1 accepts, and once P1 holds priority it may cast the
    // milled Coffin Purge.
    for (_, run) in &legs {
        let offered = run.state();
        let (proposed, _) = admitted(
            offered,
            P0,
            declare(offered_count(offered).clone()),
            "declare",
        );
        let (mut taken, _) = admitted(
            &proposed,
            P1,
            GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            },
            "accept",
        );
        for _ in 0..4 {
            if taken.waiting_for != (WaitingFor::Priority { player: P0 }) {
                break;
            }
            apply(&mut taken, P0, GameAction::PassPriority).expect("P0 passes");
        }
        assert_eq!(taken.waiting_for, WaitingFor::Priority { player: P1 });
        let coffin = taken.players[1]
            .graveyard
            .iter()
            .copied()
            .find(|id| taken.objects[id].name == "Coffin Purge")
            .expect("Coffin Purge is in P1's graveyard");
        assert!(
            legal_actions(&taken).iter().any(|action| matches!(
                action,
                GameAction::CastSpell { object_id, .. } if *object_id == coffin
            )),
            "P1 may cast Coffin Purge"
        );
    }
}

/// A board and the setup applied to its built game.
type Leg<'a> = (Board, &'a dyn Fn(&mut GameState));

/// Each `(board, setup)` built, `setup` applied to the built game, and driven 40 beats, with what
/// P0 is sent at each frame.
fn p0_frames(legs: [Leg; 2]) -> Option<Vec<(Run, Vec<SeatFrame>)>> {
    legs.into_iter()
        .map(|(board, setup)| {
            let mut built = build(board, LoopDetectionMode::Interactive)?;
            setup(built.runner.state_mut());
            let mut frames = Vec::new();
            let run = drive_built(built, board, Drive::Pass, 40, |state, produced| {
                frames.push(SeatFrame::at(state, produced, P0));
            });
            Some((run, frames))
        })
        .collect()
}

/// How `run` ended: its terminal, and the count an open offer names.
fn ending(run: &Run) -> (&Terminal, Option<&IterationCount>) {
    (
        &run.terminal,
        matches!(run.terminal, Terminal::Offer { .. }).then(|| offered_count(run.state())),
    )
}

const OFFERED_WITHOUT_END: (&Terminal, Option<&IterationCount>) = (
    &Terminal::Offer {
        predicted_winner: None,
        mandatory: false,
    },
    Some(&IterationCount::WithoutEnd),
);

const DRAWN: (&Terminal, Option<&IterationCount>) = (&Terminal::GameOver(None), None);

/// Both legs end `expected`, and P0 is sent the same frames throughout.
fn assert_p0_sent_the_same(
    legs: &[(Run, Vec<SeatFrame>)],
    expected: (&Terminal, Option<&IterationCount>),
) {
    for (run, frames) in legs {
        assert_eq!(ending(run), expected);
        assert_eq!(frames.len(), legs[0].1.len());
    }
    for (frame, (sent, other_sent)) in legs[0].1.iter().zip(&legs[1].1).enumerate() {
        assert_eq!(
            sent.differs(other_sent),
            Vec::<&str>::new(),
            "frame {frame}"
        );
    }
}

/// `board` with each of `libraries` as P1's library.
fn with_libraries(board: Board, libraries: [&'static [&'static str]; 2]) -> [Leg<'static>; 2] {
    libraries.map(|library| {
        (
            Board {
                p1_library: (10, library),
                ..board
            },
            &no_setup as &'static dyn Fn(&mut GameState),
        )
    })
}

fn no_setup(_: &mut GameState) {}

/// CR 601.3 + CR 401.2 + CR 104.4b: P1 controls Bolas's Citadel ("You may look at the top card of
/// your library any time. / You may play lands and cast spells from the top of your library. If
/// you cast a spell this way, pay life equal to its mana value rather than pay its mana cost. /
/// {T}, Sacrifice ten nonland permanents: Each opponent loses 10 life."). Whether its top card is
/// a Lightning Bolt P1 can cast or a Swamp, the grant is a way to stop the loop, so both are
/// offered and P0 is sent the same frames.
#[test]
fn a_library_top_its_owner_may_cast_is_an_out() {
    let Some(legs) = p0_frames(with_libraries(
        Board {
            p1_cards: &["Bolas's Citadel"],
            ..PLAIN
        },
        [&["Lightning Bolt", "Swamp"], &["Swamp", "Lightning Bolt"]],
    )) else {
        return;
    };
    assert_p0_sent_the_same(&legs, OFFERED_WITHOUT_END);
}

/// CR 305.9 + CR 305.1 + CR 104.4b: P1 controls Ka-Zar of the Savage Land ("You may look at the
/// top card of your library any time. / You may play lands from the top of your library. / When
/// Ka-Zar enters, create Zabu, …"). A land is played, never cast, and not mid-loop, so the grant is
/// no way to stop the loop whether a Lightning Bolt or a Swamp is on top.
#[test]
fn a_land_only_library_grant_is_no_out() {
    let Some(legs) = p0_frames(with_libraries(
        Board {
            p1_cards: &["Ka-Zar of the Savage Land"],
            ..PLAIN
        },
        [&["Lightning Bolt", "Swamp"], &["Swamp", "Lightning Bolt"]],
    )) else {
        return;
    };
    assert_p0_sent_the_same(&legs, DRAWN);
}

/// The object named `name` that `owner` owns in `zone`.
fn owned_in(state: &GameState, owner: PlayerId, name: &str, zone: Zone) -> ObjectId {
    *state
        .objects
        .iter()
        .find(|(_, object)| object.owner == owner && object.name == name && object.zone == zone)
        .unwrap_or_else(|| panic!("{name} in {zone:?}"))
        .0
}

fn p1_top(state: &GameState) -> ObjectId {
    *state.library_of(P1).front().expect("a top card")
}

/// CR 708.7 + CR 116.2b + CR 701.40a: P1's top card is manifested with a Forest as its source. A
/// manifested Grizzly Bears may be turned face up for {1}{G}; a manifested Swamp may not. P0 can't
/// see which, so both loops are offered and P0 is sent the same frames.
#[test]
fn a_face_down_permanent_its_controller_may_turn_up_is_an_out() {
    let manifest = |state: &mut GameState| {
        let top = p1_top(state);
        let forest = owned_in(state, P1, "Forest", Zone::Battlefield);
        engine::game::morph::manifest_card(
            state,
            P1,
            top,
            forest,
            engine::types::ability::FaceDownProfile::vanilla_2_2(),
            None,
            &mut Vec::new(),
        )
        .expect("manifest");
        assert!(state.objects[&top].face_down, "reach: manifested");
    };
    let board = Board {
        p1_cards: &["Forest", "Forest"],
        ..PLAIN
    };
    let Some(legs) = p0_frames([
        (
            Board {
                p1_library: (10, &["Grizzly Bears", "Swamp"]),
                ..board
            },
            &manifest,
        ),
        (
            Board {
                p1_library: (10, &["Swamp", "Grizzly Bears"]),
                ..board
            },
            &manifest,
        ),
    ]) else {
        return;
    };
    assert_p0_sent_the_same(&legs, OFFERED_WITHOUT_END);
}

/// CR 702.143a + CR 406.3: P1's top card is foretold on the turn before: exiled face down with the
/// permission the foretell action writes. Surge of Brilliance ("Paradox — Draw a card for each
/// spell you've cast this turn from anywhere other than your hand. / Foretell {1}{U}") is an
/// instant P1 can pay for; Delayed Blast Fireball ("Delayed Blast Fireball deals 2 damage to each
/// opponent and each creature they control. If this spell was cast from exile, it deals 5 damage
/// to each opponent and each creature they control instead. / Foretell {4}{R}{R}") is not. P0
/// can't see which, so both loops are offered and P0 is sent the same frames.
#[test]
fn a_foretold_card_its_owner_may_cast_is_an_out() {
    let foretell = |state: &mut GameState| {
        let top = p1_top(state);
        engine::game::zone_pipeline::move_object_for_test(
            state,
            engine::game::zone_pipeline::ZoneMoveRequest::effect(top, Zone::Exile, top),
            &mut Vec::new(),
        );
        let turn_foretold = state.turn_number - 1;
        let card = state.objects.get_mut(&top).expect("exiled");
        let cost = card
            .keywords
            .iter()
            .find_map(|keyword| match keyword {
                engine::types::keywords::Keyword::Foretell(cost) => Some(cost.clone()),
                _ => None,
            })
            .expect("a foretell cost");
        card.face_down = true;
        card.foretold = true;
        card.casting_permissions
            .push(engine::types::ability::CastingPermission::Foretold {
                cost,
                turn_foretold,
            });
    };
    let board = Board {
        p1_cards: &["Island", "Island", "Swamp", "Swamp"],
        ..PLAIN
    };
    let Some(legs) = p0_frames([
        (
            Board {
                p1_library: (10, &["Surge of Brilliance", "Delayed Blast Fireball"]),
                ..board
            },
            &foretell,
        ),
        (
            Board {
                p1_library: (10, &["Delayed Blast Fireball", "Surge of Brilliance"]),
                ..board
            },
            &foretell,
        ),
    ]) else {
        return;
    };
    assert_p0_sent_the_same(&legs, OFFERED_WITHOUT_END);
}

/// CR 406.3a + CR 601.3 + CR 717.2a + CR 104.4b: Rogue Class at level 3 ("… exile the top card of
/// that player's library face down. You may look at it for as long as it remains exiled. / … /
/// You may play cards exiled with this Class, and you may spend mana as though it were mana of any
/// color to cast those spells.") holds P1's top card exiled face down. A Lightning Bolt ("Lightning
/// Bolt deals 3 damage to any target.") there is a spell P1 can cast with its Mountain; a Swamp is
/// not. P0 can't see which, so both loops are offered and P0 is sent the same frames.
#[test]
fn a_card_exiled_face_down_its_holder_may_play_is_an_out() {
    let exile = |state: &mut GameState| {
        use engine::types::game_state::{ExileLink, ExileLinkKind};
        let rogue = owned_in(state, P1, "Rogue Class", Zone::Battlefield);
        state
            .objects
            .get_mut(&rogue)
            .expect("Rogue Class")
            .class_level = Some(3);
        let top = p1_top(state);
        engine::game::zone_pipeline::move_object_for_test(
            state,
            engine::game::zone_pipeline::ZoneMoveRequest::effect(top, Zone::Exile, rogue),
            &mut Vec::new(),
        );
        state.objects.get_mut(&top).expect("exiled").face_down = true;
        state.exile_links.push(ExileLink {
            exiled_id: top,
            source_id: rogue,
            kind: ExileLinkKind::TrackedBySource,
            supplier: None,
        });
        engine::game::layers::mark_layers_full(state);
    };
    let board = Board {
        p1_cards: &["Rogue Class", "Mountain"],
        ..PLAIN
    };
    let Some(legs) = p0_frames([
        (
            Board {
                p1_library: (10, &["Lightning Bolt", "Swamp"]),
                ..board
            },
            &exile,
        ),
        (
            Board {
                p1_library: (10, &["Swamp", "Lightning Bolt"]),
                ..board
            },
            &exile,
        ),
    ]) else {
        return;
    };
    assert_p0_sent_the_same(&legs, OFFERED_WITHOUT_END);
}

/// CR 901.4 + CR 702.106c + CR 104.4b: a face-down planar deck card, Akoum ("Players may cast enchantment
/// spells as though they had flash. / Whenever chaos ensues, destroy target creature that isn't
/// enchanted."), is a card no player may turn face up, so the plain loop beside it is a draw. A
/// face-down Brago's Favor ("Hidden agenda (… You may turn this conspiracy face up any time and
/// reveal that name.) / Spells with the chosen name you cast cost {1} less to cast.") is one its
/// owner may turn face up, so the loop is offered whichever name P1 chose, and P0 is sent the same
/// frames.
#[test]
fn a_face_down_command_zone_card_is_an_out_only_when_its_owner_may_turn_it_up() {
    let plane = |state: &mut GameState| {
        let face = shared_card_db()
            .expect("the card database")
            .get_face_by_name("Akoum")
            .expect("Akoum")
            .clone();
        let akoum = engine::game::deck_loading::create_planar_deck_card(state, &face, P0);
        state.planar_controller = Some(P0);
        let hidden =
            |seat| filter_state_for_viewer(state, seat).objects[&akoum].name == "Hidden Card";
        assert!(
            state.planar_deck.contains(&akoum)
                && state.objects[&akoum].face_down
                && hidden(P0)
                && hidden(P1),
            "reach: Akoum is a face-down planar deck card no seat may look at"
        );
    };
    let Some(mut built) = build(PLAIN, LoopDetectionMode::Interactive) else {
        return;
    };
    plane(built.runner.state_mut());
    let run = drive_built(built, PLAIN, Drive::Pass, 40, |_, _| {});
    assert_eq!(ending(&run), DRAWN);

    fn agenda(state: &mut GameState, chosen: &str) {
        let favor = owned_in(state, P1, "Brago's Favor", Zone::Battlefield);
        state.battlefield.retain(|id| *id != favor);
        state
            .objects
            .get_mut(&favor)
            .expect("Brago's Favor")
            .secret_chosen_names = vec![chosen.to_string()];
        engine::game::conspiracy::start_with_conspiracy(state, favor, true);
        engine::game::layers::mark_layers_full(state);
        assert!(
            state.command_zone.contains(&favor) && state.objects[&favor].face_down,
            "reach: Brago's Favor is face down in the command zone"
        );
    }
    let board = Board {
        p1_cards: &["Brago's Favor"],
        ..PLAIN
    };
    let Some(legs) = p0_frames([
        (board, &|state: &mut GameState| {
            agenda(state, "Worldgorger Dragon")
        }),
        (board, &|state: &mut GameState| {
            agenda(state, "Lightning Bolt")
        }),
    ]) else {
        return;
    };
    assert_p0_sent_the_same(&legs, OFFERED_WITHOUT_END);
}

/// Worldgorger Dragon under Animate Dead beside Dualcaster Mage ("When this creature enters, copy
/// target instant or sorcery spell. You may choose new targets for the copy.") above P0's Nourish
/// and `held`, aimed at P1's Darksteel Ingot where it takes a target.
fn dualcaster_board(held: &str) -> Option<Built> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let dragon = scenario.add_real_card(P0, "Worldgorger Dragon", Zone::Graveyard, db);
    for name in ["Dualcaster Mage", "Vedalken Orrery"] {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let ingot = scenario.add_real_card(P1, "Darksteel Ingot", Zone::Battlefield, db);
    let [nourish, held_id, animate] = ["Nourish", held, "Animate Dead"]
        .map(|name| scenario.add_real_card(P0, name, Zone::Hand, db));
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    add_mana(&mut runner, P0, &[ManaType::Green; 2]);
    drop(runner.cast(nourish).commit());
    if held == "Disenchant" {
        add_mana(&mut runner, P0, &[ManaType::White; 2]);
        drop(runner.cast(held_id).target_object(ingot).commit());
    } else {
        add_mana(&mut runner, P0, &[ManaType::Green; 2]);
        drop(runner.cast(held_id).commit());
    }
    add_mana(&mut runner, P0, &[ManaType::Black; 2]);
    drop(runner.cast(animate).target_object(dragon).commit());
    Some(Built {
        runner,
        watched: dragon,
        animate: Some(animate),
        p0_mountain: None,
    })
}

/// CR 104.4b + CR 707.10c: Dualcaster Mage may copy Disenchant ("Destroy target artifact or
/// enchantment.") and aim the copy at Animate Dead, which ends the loop, so the loop is not offered
/// though P0 copies Nourish ("You gain 6 life.") every time; with a second Nourish in Disenchant's
/// place every choice continues it and it is offered without end.
#[test]
fn a_copy_that_may_be_aimed_to_end_the_loop_is_not_offered() {
    let copying = |name| Board {
        pick: Pick::Named(name),
        ..PLAIN
    };
    let Some(built) = dualcaster_board("Nourish") else {
        return;
    };
    let offered = drive_built(built, copying("Nourish"), Drive::Pass, 24, |_, _| {});
    assert_out_offer(&offered, "two Nourish");

    let built = dualcaster_board("Disenchant").expect("loaded above");
    let run = drive_built(built, copying("Nourish"), Drive::Pass, 24, |_, _| {});
    assert_eq!(run.terminal, Terminal::BeatsExhausted);
    assert!(
        offered.entries >= 1 && run.entries >= offered.entries,
        "reach: the Dragon re-entered as often as beside two Nourish"
    );

    // A copy of Disenchant aimed at Animate Dead leaves the stack to empty.
    let built = dualcaster_board("Disenchant").expect("loaded above");
    let animate = built.animate.expect("Animate Dead");
    let mut retarget = None;
    drive_built(built, copying("Disenchant"), Drive::Pass, 24, |state, _| {
        if matches!(state.waiting_for, WaitingFor::CopyRetarget { .. }) {
            retarget.get_or_insert_with(|| state.clone());
        }
    });
    let mut runner = GameRunner::from_state(retarget.expect("reach: the copy's targets are asked"));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(animate)),
        })
        .expect("Animate Dead is an enchantment");
    let ended = Built {
        runner,
        watched: animate,
        animate: Some(animate),
        p0_mountain: None,
    };
    let ended = drive_built(ended, copying("Nourish"), Drive::Pass, 24, |_, _| {});
    assert_eq!(ended.terminal, Terminal::SettledOnEmptyStack);
}
