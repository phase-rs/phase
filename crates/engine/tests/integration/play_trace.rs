//! CR 733.2a: the play trace records every play and answer of the step, keyed by ability, and
//! names the candidate periods a shortcut may repeat (CR 104.4b, CR 733.1b).

use engine::ai_support::legal_actions;
use engine::database::card_db::CardDatabase;
use engine::game::casting::can_cast_object_now;
use engine::game::deck_loading::create_object_from_card_face;
use engine::game::effects::attach::attach_to;
use engine::game::mana_abilities::is_mana_ability;
use engine::game::object_reads::Reader;
use engine::game::perf_counters::{
    play_trace_counters, snapshot as perf_snapshot, PlayTraceCounters,
};
use engine::game::period_confirm::{confirm_for_tests, OfferRefusal};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones::{add_to_zone, remove_from_zone};
use engine::game::{
    play_trace_view, AnswerOptionality, EntryKind, NamedSpan, NamingCause, PlayLocus,
    PlayTraceView, TraceEntry,
};
use engine::types::ability::{AbilityCost, AbilityKind, TargetRef};
use engine::types::actions::{
    CastChoice, GameAction, ReplacementAutoChoice, ResolveAllConsentDecision, ResolveAllScope,
};
use engine::types::counter::CounterType;
use engine::types::game_state::{
    AutoMayChoice, CastPaymentMode, GameState, LoopDetectionMode, ManaChoice,
    MayTriggerAutoChoiceScope, MayTriggerAutoChoiceSelector, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::mana::ManaType;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::food_chain_board::{self, BoardCMember};
use crate::loop_shortcut_mana_engine::{drive_one_period, mana_ability_index, untap_ability_index};
use crate::mana_ability_mana_payment_window::mana_ability_costing;
use crate::support::shared_card_db;

const BEAT_CAP: usize = 400;

/// One trace entry as a row compares it.
#[derive(Debug, Clone, PartialEq)]
enum Step {
    Play(usize),
    Resolve(usize),
    Answer(PlayerId, &'static str),
    Remembered(PlayerId),
}

fn trace_of(state: &GameState) -> PlayTraceView {
    play_trace_view(state).expect("the trace recorded this window")
}

fn steps(view: &PlayTraceView, span: &NamedSpan) -> Vec<Step> {
    entry_steps(view, span.start..span.end)
}

fn entry_steps(view: &PlayTraceView, range: std::ops::Range<usize>) -> Vec<Step> {
    view.entries[range]
        .iter()
        .map(|entry| match &entry.kind {
            EntryKind::Play { node, .. } => Step::Play(*node),
            EntryKind::Resolution { node } => Step::Resolve(*node),
            EntryKind::Answer { action, .. } => Step::Answer(entry.seat, action.into()),
            EntryKind::Remembered { .. } => Step::Remembered(entry.seat),
        })
        .collect()
}

fn plays(view: &PlayTraceView, span: &NamedSpan) -> Vec<usize> {
    steps(view, span)
        .into_iter()
        .filter_map(|step| match step {
            Step::Play(node) => Some(node),
            _ => None,
        })
        .collect()
}

fn resolutions(view: &PlayTraceView, span: &NamedSpan) -> usize {
    steps(view, span)
        .iter()
        .filter(|step| matches!(step, Step::Resolve(_)))
        .count()
}

/// The node of the first play whose action `pick` accepts.
fn play_node(view: &PlayTraceView, pick: impl Fn(&GameAction) -> bool) -> usize {
    view.entries
        .iter()
        .find_map(|entry| match &entry.kind {
            EntryKind::Play { action, node, .. } if pick(action) => Some(*node),
            _ => None,
        })
        .expect("the trace holds the play")
}

fn activates(source: ObjectId) -> impl Fn(&GameAction) -> bool {
    move |action| matches!(action, GameAction::ActivateAbility { source_id, .. } if *source_id == source)
}

fn activates_index(source: ObjectId, index: usize) -> impl Fn(&GameAction) -> bool {
    move |action| {
        matches!(action, GameAction::ActivateAbility { source_id, ability_index, .. }
            if *source_id == source && *ability_index == index)
    }
}

fn casts(object: ObjectId) -> impl Fn(&GameAction) -> bool {
    move |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == object)
}

pub(crate) fn place(
    state: &mut GameState,
    player: PlayerId,
    name: &str,
    db: &CardDatabase,
) -> ObjectId {
    let face = db.get_face_by_name(name).expect("card in fixture");
    let id = create_object_from_card_face(state, face, player);
    remove_from_zone(state, id, Zone::Library, player);
    add_to_zone(state, id, Zone::Battlefield, player);
    state.objects.get_mut(&id).expect("placed").zone = Zone::Battlefield;
    // CR 613.1: placed outside an action, it is settled as an action's boundary settles.
    engine::game::layers::mark_layers_full(state);
    engine::game::public_state::finalize_public_state(state);
    id
}

pub(crate) fn ability(state: &GameState, id: ObjectId, mana: bool) -> usize {
    state.objects[&id]
        .abilities
        .iter()
        .position(|a| a.kind == AbilityKind::Activated && is_mana_ability(a) == mana)
        .expect("the ability")
}

fn act(runner: &mut GameRunner, action: GameAction) {
    let shown = format!("{action:?}");
    runner
        .act(action)
        .unwrap_or_else(|error| panic!("{shown} rejected: {error:?}"));
}

pub(crate) fn activate(runner: &mut GameRunner, source: ObjectId, index: usize) {
    act(
        runner,
        GameAction::ActivateAbility {
            source_id: source,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        },
    );
}

pub(crate) fn cast(
    runner: &mut GameRunner,
    object: ObjectId,
    targets: Vec<ObjectId>,
    mode: CastPaymentMode,
) {
    let card_id = runner.state().objects[&object].card_id;
    act(
        runner,
        GameAction::CastSpell {
            object_id: object,
            card_id,
            targets,
            payment_mode: mode,
        },
    );
}

/// Answers a prompt with the highest-scoring non-pass legal action.
pub(crate) fn answer(runner: &mut GameRunner, score: &dyn Fn(&GameAction) -> i32) {
    let best = legal_actions(runner.state())
        .into_iter()
        .filter(|action| {
            !matches!(
                action,
                GameAction::PassPriority
                    | GameAction::CancelCast
                    | GameAction::DeclineShortcut
                    | GameAction::DeclareShortcut { .. }
                    | GameAction::UntapLandForMana { .. }
                    | GameAction::UnspendPoolMana { .. }
                    | GameAction::BackToManaPayment
                    | GameAction::Concede { .. }
            )
        })
        .enumerate()
        .max_by_key(|(at, action)| (score(action), std::cmp::Reverse(*at)))
        .map(|(_, action)| action)
        .unwrap_or(GameAction::PassPriority);
    act(runner, best);
}

/// Passes and answers until an empty-stack priority window or an offer.
pub(crate) fn settle(runner: &mut GameRunner, score: &dyn Fn(&GameAction) -> i32) {
    for _ in 0..BEAT_CAP {
        match &runner.state().waiting_for {
            WaitingFor::LoopShortcut { .. } | WaitingFor::GameOver { .. } => return,
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            // CR 805.5b: the holding team passes, not only its representative.
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("the holding team passes");
            }
            _ => answer(runner, score),
        }
    }
    panic!("the drive did not settle");
}

pub(crate) fn names(ids: &[ObjectId]) -> impl Fn(&GameAction) -> i32 + '_ {
    move |action| {
        let related = action.related_object_ids();
        ids.iter().filter(|id| related.contains(id)).count() as i32
    }
}

pub(crate) fn chooses_color(color: ManaType) -> impl Fn(&GameAction) -> i32 {
    move |action| {
        i32::from(
            matches!(action, GameAction::ChooseManaColor { choice: ManaChoice::SingleColor(c), .. } if *c == color),
        )
    }
}

pub(crate) fn is_offer(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::LoopShortcut { .. })
}

/// The span `runner`'s offer stands for, once it is declined and the drive settled; `None` with no
/// offer. Declining restarts the trace.
fn decline_offer(runner: &mut GameRunner, score: &dyn Fn(&GameAction) -> i32) -> Option<NamedSpan> {
    if !is_offer(runner.state()) {
        return None;
    }
    let span = trace_of(runner.state()).offered;
    act(runner, GameAction::DeclineShortcut);
    settle(runner, score);
    span
}

/// A play or resolution the base's recorded period names, for comparison up to rotation.
#[derive(Debug, Clone, PartialEq)]
enum PeriodStep {
    Cast(CardId),
    Activate(ObjectId, Option<usize>),
}

fn rotation_of(a: &[PeriodStep], b: &[PeriodStep]) -> bool {
    a.len() == b.len() && (a.is_empty() || (0..a.len()).any(|k| a[k..].iter().chain(&a[..k]).eq(b)))
}

/// Row 6's read: some named span's plays are the base's period `wanted` up to rotation, and a
/// period that `resolves` a trigger has one resolving in that span.
fn names_the_period(state: &GameState, wanted: &[PeriodStep], resolves: bool) -> bool {
    let Some(view) = play_trace_view(state) else {
        return false;
    };
    view.named.iter().any(|span| {
        let got: Vec<PeriodStep> = view.entries[span.start..span.end]
            .iter()
            .filter_map(|entry| match &entry.kind {
                EntryKind::Play { action, .. } => Some(match action {
                    GameAction::CastSpell { card_id, .. } => PeriodStep::Cast(*card_id),
                    GameAction::ActivateAbility {
                        source_id,
                        ability_index,
                        ..
                    } => PeriodStep::Activate(*source_id, Some(*ability_index)),
                    GameAction::TapLandForMana { selection, .. }
                    | GameAction::ActivateManaSource { selection } => {
                        PeriodStep::Activate(selection.source.object_id, selection.ability_index)
                    }
                    other => panic!("no period step for {other:?}"),
                }),
                _ => None,
            })
            .collect();
        rotation_of(wanted, &got) && (!resolves || resolutions(&view, span) > 0)
    })
}

// ---------------------------------------------------------------------------------------------
// Boards
// ---------------------------------------------------------------------------------------------

/// Basalt Monolith ("{T}: Add {C}{C}{C}." / "{3}: Untap this artifact.") with Power Artifact
/// ("Enchanted artifact's activated abilities cost {2} less to activate. This effect can't
/// reduce the mana in that cost to less than one mana.") attached, `wastes` Wastes, and
/// `bears` Grizzly Bears per seat.
fn basalt_board(wastes: usize, bears: usize, db: &CardDatabase) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let basalt = scenario.add_real_card(P0, "Basalt Monolith", Zone::Battlefield, db);
    for _ in 0..wastes {
        scenario.add_real_card(P0, "Wastes", Zone::Battlefield, db);
    }
    for seat in [P0, P1] {
        for _ in 0..bears {
            scenario.add_real_card(seat, "Grizzly Bears", Zone::Battlefield, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let power = place(runner.state_mut(), P0, "Power Artifact", db);
    attach_to(runner.state_mut(), power, basalt);
    (runner, basalt)
}

/// Kiki-Jiki, Mirror Breaker ("{T}: Create a token that's a copy of target nonlegendary creature
/// you control, except it has haste. Sacrifice it at the beginning of the next end step.") and
/// Deceiver Exarch ("When this creature enters, choose one — Untap target permanent you control;
/// or Tap target permanent an opponent controls.").
fn kiki_board(mode: LoopDetectionMode, db: &CardDatabase) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kiki = scenario.add_real_card(P0, "Kiki-Jiki, Mirror Breaker", Zone::Battlefield, db);
    let exarch = scenario.add_real_card(P0, "Deceiver Exarch", Zone::Battlefield, db);
    for seat in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Mountain", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = mode;
    (runner, kiki, exarch)
}

/// One Kiki-Jiki cycle: copy the Exarch card, untap Kiki-Jiki with the copy's trigger.
fn kiki_cycle(runner: &mut GameRunner, kiki: ObjectId, exarch: ObjectId) {
    let index = ability(runner.state(), kiki, false);
    activate(runner, kiki, index);
    // Kiki-Jiki is legendary, so only the trigger's "untap target permanent" can name it.
    settle(runner, &|action| match action {
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(id)),
        } if *id == kiki => 3,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(id)),
        } if *id == exarch => 2,
        GameAction::SelectModes { indices } if indices == &[0] => 2,
        _ => 0,
    });
}

/// Phyrexian Altar ("Sacrifice a creature: Add one mana of any color."), Gravecrawler in the
/// graveyard ("You may cast this card from your graveyard as long as you control a Zombie."),
/// Walking Corpse (the Zombie), a Swamp, and `payoff`.
pub(crate) fn altar_board(
    payoff: Option<&str>,
    db: &CardDatabase,
) -> (GameRunner, ObjectId, ObjectId) {
    altar_board_with(payoff, db, |_| {})
}

pub(crate) fn altar_board_with(
    payoff: Option<&str>,
    db: &CardDatabase,
    customize: impl FnOnce(&mut GameScenario),
) -> (GameRunner, ObjectId, ObjectId) {
    altar_board_in_with(GameScenario::new(), payoff, db, customize)
}

pub(crate) fn altar_board_in(
    scenario: GameScenario,
    payoff: Option<&str>,
    db: &CardDatabase,
) -> (GameRunner, ObjectId, ObjectId) {
    altar_board_in_with(scenario, payoff, db, |_| {})
}

fn altar_board_in_with(
    mut scenario: GameScenario,
    payoff: Option<&str>,
    db: &CardDatabase,
    customize: impl FnOnce(&mut GameScenario),
) -> (GameRunner, ObjectId, ObjectId) {
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Walking Corpse", Zone::Battlefield, db);
    let gravecrawler = scenario.add_real_card(P0, "Gravecrawler", Zone::Graveyard, db);
    scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db);
    if let Some(payoff) = payoff {
        scenario.add_real_card(P0, payoff, Zone::Battlefield, db);
    }
    for seat in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Swamp", Zone::Library, db);
        }
    }
    customize(&mut scenario);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    (runner, altar, gravecrawler)
}

/// Grizzly Bears enchanted by Presence of Gond ("Enchanted creature has '{T}: Create a 1/1 green
/// Elf Warrior creature token.'") and Intruder Alarm ("Creatures don't untap during their
/// controllers' untap steps. Whenever a creature enters, untap all creatures.").
fn gond_board(
    with_elves: bool,
    db: &CardDatabase,
) -> (GameRunner, ObjectId, Option<(ObjectId, ObjectId)>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Intruder Alarm", Zone::Battlefield, db);
    // Llanowar Elves: "{T}: Add {G}." Mobilize: "Untap all creatures you control."
    let extra = with_elves.then(|| {
        (
            scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db),
            scenario.add_real_card(P0, "Mobilize", Zone::Hand, db),
        )
    });
    for seat in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Forest", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let gond = place(runner.state_mut(), P0, "Presence of Gond", db);
    attach_to(runner.state_mut(), gond, bears);
    (runner, bears, extra)
}

fn restore_dump(gz: &[u8]) -> GameState {
    use std::io::Read;
    let mut json = String::new();
    flate2::read::GzDecoder::new(gz)
        .read_to_string(&mut json)
        .expect("fixture inflates");
    let mut envelope: serde_json::Value = serde_json::from_str(&json).expect("dump parses");
    // Committed pre-onset capture; onset-independent test (see record_captured_onsets).
    engine::types::game_state::record_captured_onsets(&mut envelope);
    serde_json::from_value::<engine::types::game_state::PersistedGameState>(
        envelope["gameState"].clone(),
    )
    .expect("gameState deserializes")
    .into_game_state()
    .expect("dump restores")
}

/// Board A (Abdel Adrian, Gorion's Ward) and Board B (Preston, the Vanisher) driven by their
/// committed policies to their first offer.
#[derive(Clone, Copy, Debug)]
enum TriggerBoard {
    A,
    B,
}

type Policy = Box<dyn FnMut(&GameState) -> Option<GameAction>>;

struct TriggerDrive {
    runner: GameRunner,
    policy: Policy,
}

fn trigger_drive(board: TriggerBoard) -> Option<TriggerDrive> {
    const ACCEPTS: usize = 8;
    match board {
        TriggerBoard::A => {
            let built = crate::abdel_adrian_animate_dead_altar_board::build()?;
            let mut runner = built.runner;
            runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
            let returned = runner.state().objects[&built.animate_dead].card_id;
            cast(
                &mut runner,
                built.animate_dead,
                vec![built.abdel],
                CastPaymentMode::Auto,
            );
            let mut left = ACCEPTS;
            Some(TriggerDrive {
                runner,
                policy: Box::new(move |state| {
                    let WaitingFor::EffectZoneChoice { cards, .. } = &state.waiting_for else {
                        return None;
                    };
                    let cards = if left > 0 {
                        left -= 1;
                        cards
                            .iter()
                            .copied()
                            .filter(|id| state.objects[id].card_id == returned)
                            .collect()
                    } else {
                        Vec::new()
                    };
                    Some(GameAction::SelectCards { cards })
                }),
            })
        }
        TriggerBoard::B => {
            let built = crate::loop_period_trigger_driven_arming::build_board_b()?;
            let mut runner = built.runner;
            cast(
                &mut runner,
                built.animate_dead,
                vec![built.felidar],
                CastPaymentMode::Auto,
            );
            let felidar = built.felidar;
            let mut left = ACCEPTS;
            Some(TriggerDrive {
                runner,
                policy: Box::new(move |state| {
                    let legal = legal_actions(state);
                    if left > 0 {
                        if let Some(aimed) = legal.iter().find(|action| {
                            matches!(action, GameAction::ChooseTarget {
                                target: Some(TargetRef::Object(id)),
                            } if *id == felidar)
                        }) {
                            return Some(aimed.clone());
                        }
                    }
                    let accept = left > 0;
                    let decided = legal.iter().find(|action| {
                        matches!(action, GameAction::DecideOptionalEffect { accept: answered }
                            if *answered == accept)
                    })?;
                    if accept {
                        left -= 1;
                    }
                    Some(decided.clone())
                }),
            })
        }
    }
}

impl TriggerDrive {
    fn next_action(&mut self) -> GameAction {
        let state = self.runner.state();
        if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
            return GameAction::PassPriority;
        }
        crate::loop_period_accessor_answers::altar_resolves_first(state)
            .or_else(|| (self.policy)(state))
            .unwrap_or_else(|| {
                legal_actions(state)
                    .into_iter()
                    .find(|action| !matches!(action, GameAction::PassPriority))
                    .expect("the prompt offers a legal action")
            })
    }
}

// ---------------------------------------------------------------------------------------------
// Row 1 — the trace names each member's period
// ---------------------------------------------------------------------------------------------

#[test]
fn play_trace_names_each_members_period_basalt_power_artifact() {
    let Some(db) = shared_card_db() else { return };
    let mut rig = crate::loop_shortcut_mana_engine::setup(true, LoopDetectionMode::Interactive, db);
    let mana = mana_ability_index(rig.runner.state(), rig.basalt).expect("{T}: Add {C}{C}{C}");
    let untap = untap_ability_index(rig.runner.state(), rig.basalt).expect("{3}: Untap");
    drive_one_period(&mut rig, mana, untap);
    assert!(
        is_offer(rig.runner.state()),
        "reach: the base offers for one period"
    );

    let view = trace_of(rig.runner.state());
    let (m, u) = (
        play_node(&view, activates_index(rig.basalt, mana)),
        play_node(&view, activates_index(rig.basalt, untap)),
    );
    let span = view
        .named
        .last()
        .expect("a candidate is named at the offer");
    assert_eq!(span.cause, NamingCause::Restored);
    assert_eq!(
        steps(&view, span),
        [
            Step::Play(m),
            Step::Play(u),
            Step::Answer(P0, "PassPriority"),
            Step::Answer(P1, "PassPriority"),
        ],
        "the span is one period, both seats' passes included"
    );
}

#[test]
fn play_trace_names_each_members_period_food_chain_c1_c2() {
    for member in [
        BoardCMember::C1EternalScourge,
        BoardCMember::C2SqueeTheImmortal,
    ] {
        let Some(mut board) = food_chain_board::build(member) else {
            return;
        };
        board.runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
        let mut previous_end = 0;
        for cycle in 0..2 {
            food_chain_board::exile_with_food_chain(
                &mut board.runner,
                board.food_chain,
                board.creature,
                member.mana(),
            );
            food_chain_board::cast_spell(&mut board.runner, board.creature)
                .expect("cast from exile");
            settle(&mut board.runner, &|_| 0);
            let state = board.runner.state();
            assert_eq!(
                state.objects[&board.creature].zone,
                Zone::Battlefield,
                "reach: {member:?} resolved"
            );

            let view = trace_of(state);
            let (fc, creature) = (
                play_node(&view, activates(board.food_chain)),
                play_node(&view, casts(board.creature)),
            );
            let span = view.named.last().expect("a candidate is named");
            assert_eq!(
                span.cause,
                NamingCause::Restored,
                "{member:?} cycle {cycle}"
            );
            assert_eq!(
                steps(&view, span),
                [
                    Step::Play(fc),
                    Step::Answer(P0, "SelectCards"),
                    Step::Answer(P0, "ChooseManaColor"),
                    Step::Play(creature),
                    Step::Answer(P0, "PassPriority"),
                    Step::Answer(P1, "PassPriority"),
                    Step::Answer(PlayerId(2), "PassPriority"),
                    Step::Answer(PlayerId(3), "PassPriority"),
                ],
                "{member:?} cycle {cycle}: activation, cast and every seat's answers"
            );
            assert_eq!(
                span.start, previous_end,
                "{member:?}: each cycle names its own period"
            );
            previous_end = span.end;
            // CR 733.2a: an offered cycle is declined, which restarts the trace.
            if decline_offer(&mut board.runner, &|_| 0).is_some() {
                previous_end = 0;
            }
        }
    }
}

#[test]
fn play_trace_names_each_members_period_altar_gravecrawler_payoffs() {
    let Some(db) = shared_card_db() else { return };
    for (payoff, resolved) in [
        (None, 0),
        // "Whenever this creature or another creature you control dies, each opponent loses 1
        // life and you gain 1 life."
        (Some("Zulaport Cutthroat"), 1),
        // "Whenever another permanent you control enters, each opponent mills a card."
        (Some("Altar of the Brood"), 1),
    ] {
        let (mut runner, altar, gravecrawler) = altar_board(payoff, db);
        let score = |action: &GameAction| {
            2 * names(&[gravecrawler])(action) + chooses_color(ManaType::Black)(action)
        };
        cast(&mut runner, gravecrawler, vec![], CastPaymentMode::Auto);
        settle(&mut runner, &score);
        let index = ability(runner.state(), altar, true);
        activate(&mut runner, altar, index);
        settle(&mut runner, &score);
        assert_eq!(
            runner.state().objects[&gravecrawler].zone,
            Zone::Graveyard,
            "reach: sacrificed"
        );

        let view = trace_of(runner.state());
        let (crawl, sac) = (
            play_node(&view, casts(gravecrawler)),
            play_node(&view, activates(altar)),
        );
        let span = view.named.last().expect("a candidate is named");
        assert_eq!(span.cause, NamingCause::Restored, "{payoff:?}");
        assert_eq!(
            plays(&view, span),
            [crawl, sac],
            "{payoff:?}: the cast and the sacrifice"
        );
        assert_eq!(
            resolutions(&view, span),
            resolved,
            "{payoff:?}: the payoff's resolution"
        );
        assert!(
            steps(&view, span).contains(&Step::Answer(P0, "SelectCards")),
            "{payoff:?}: the sacrifice answer"
        );
    }
}

#[test]
fn play_trace_names_each_members_period_kiki_exarch() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, kiki, exarch) = kiki_board(LoopDetectionMode::Interactive, db);
    let mut offers = Vec::new();
    for cycle in 0..3 {
        kiki_cycle(&mut runner, kiki, exarch);
        assert!(
            !runner.state().objects[&kiki].tapped,
            "reach: cycle {cycle} untapped Kiki-Jiki"
        );
        let view = trace_of(runner.state());
        let (k, x) = (play_node(&view, activates(kiki)), {
            view.entries
                .iter()
                .find_map(|entry| match entry.kind {
                    EntryKind::Resolution { node } => Some(node),
                    _ => None,
                })
                .expect("the Exarch copy's trigger resolved")
        });
        let span = view.named.last().expect("a candidate is named");
        assert_eq!(span.cause, NamingCause::Restored);
        // A single legal target is chosen without a prompt (CR 601.2c), so cycle 0 has no target
        // answer for Kiki-Jiki's ability; every later cycle has the copy as a second target.
        let target = (cycle > 0).then_some(Step::Answer(P0, "ChooseTarget"));
        let expected: Vec<Step> = [Step::Play(k)]
            .into_iter()
            .chain(target)
            .chain([
                Step::Answer(P0, "PassPriority"),
                Step::Answer(P1, "PassPriority"),
                Step::Answer(P0, "SelectModes"),
                Step::Answer(P0, "ChooseTarget"),
                Step::Answer(P0, "PassPriority"),
                Step::Answer(P1, "PassPriority"),
                Step::Resolve(x),
            ])
            .collect();
        assert_eq!(steps(&view, span), expected, "cycle {cycle}");
        if let Some(offered) = decline_offer(&mut runner, &|_| 0) {
            offers.push((cycle, offered.cause));
        }
    }
    // CR 117.3b/c: the repeated trigger's span is offered at the window after it; once that offer
    // is declined, the restored activation's span is offered.
    assert_eq!(
        offers,
        [(1, NamingCause::Repeat), (2, NamingCause::Restored)]
    );
}

#[test]
fn play_trace_names_each_members_period_trigger_boards() {
    for board in [TriggerBoard::A, TriggerBoard::B] {
        let Some(mut drive) = trigger_drive(board) else {
            return;
        };
        for _ in 0..BEAT_CAP {
            if is_offer(drive.runner.state()) {
                break;
            }
            let action = drive.next_action();
            act(&mut drive.runner, action);
        }
        let state = drive.runner.state();
        assert!(is_offer(state), "reach: {board:?} reaches its base offer");
        let view = trace_of(state);
        let span = view
            .named
            .iter()
            .find(|span| span.cause == NamingCause::TriggerTop)
            .unwrap_or_else(|| panic!("{board:?}: the trigger-top window named {:?}", view.named));
        assert!(
            matches!(view.entries[span.start].kind, EntryKind::Resolution { .. }),
            "{board:?}: the span starts at the trigger's previous resolution"
        );
        assert!(
            view.entries[span.start..span.end]
                .iter()
                .any(|entry| matches!(
                    entry.kind,
                    EntryKind::Answer {
                        optional: AnswerOptionality::Optional,
                        ..
                    }
                )),
            "{board:?}: the span holds the optional answer"
        );
        assert!(
            names_the_period(state, &[], true),
            "{board:?}: row 6 — the base's trigger-driven period is named"
        );
    }
}

#[test]
fn play_trace_names_each_members_period_grand_architect_pili_pala() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Grand Architect: "{U}: Target artifact creature becomes blue until end of turn." and "Tap an
    // untapped blue creature you control: Add {C}{C}. Spend this mana only to cast artifact
    // spells or activate abilities of artifacts." Pili-Pala: "{2}, {Q}: Add one mana of any
    // color."
    let architect = scenario.add_real_card(P0, "Grand Architect", Zone::Battlefield, db);
    let pili = scenario.add_real_card(P0, "Pili-Pala", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let prefer_pili =
        |action: &GameAction| 2 * names(&[pili])(action) + chooses_color(ManaType::Blue)(action);
    let blue = ability(runner.state(), architect, false);
    activate(&mut runner, architect, blue);
    settle(&mut runner, &prefer_pili);
    let (tap_blue, untap) = (
        ability(runner.state(), architect, true),
        ability(runner.state(), pili, true),
    );
    let mut offered = None;
    for cycle in 0..3 {
        activate(&mut runner, architect, tap_blue);
        settle(&mut runner, &prefer_pili);
        if is_offer(runner.state()) {
            offered = Some(cycle);
            break;
        }
        activate(&mut runner, pili, untap);
        settle(&mut runner, &prefer_pili);
        assert!(
            !is_offer(runner.state()),
            "cycle {cycle}: no offer after Pili-Pala"
        );
    }
    // CR 117.3c: the window after the second Grand Architect activation offers the period it and
    // Pili-Pala's activation repeat.
    assert_eq!(
        offered,
        Some(1),
        "reach: the second cycle's activation is offered"
    );
    let view = trace_of(runner.state());
    let span = view.offered.expect("the offered span");
    assert_eq!(span.cause, NamingCause::Repeat);
    assert_eq!(
        plays(&view, &span),
        [
            play_node(&view, |action| *action
                == GameAction::ActivateAbility {
                    source_id: architect,
                    ability_index: tap_blue,
                    payment_mode: CastPaymentMode::Auto,
                }),
            play_node(&view, activates(pili)),
        ],
        "the tap for {{C}}{{C}} and Pili-Pala's untap"
    );
}

#[test]
fn play_trace_names_each_members_period_food_chain_griffin_scourge() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    // Food Chain: "Exile a creature you control: Add X mana of any one color, where X is 1 plus
    // the exiled creature's mana value. Spend this mana only to cast creature spells."
    let food_chain = scenario.add_real_card(P0, "Food Chain", Zone::Battlefield, db);
    // Eternal Scourge / Misthollow Griffin: "You may cast this card from exile."
    let scourge = scenario.add_real_card(P0, "Eternal Scourge", Zone::Battlefield, db);
    let griffin = scenario.add_real_card(P0, "Misthollow Griffin", Zone::Exile, db);
    for seat in [P0, P1, PlayerId(2), PlayerId(3)] {
        for _ in 0..8 {
            scenario.add_real_card(seat, "Swamp", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    // CR 601.2g + CR 605.3a: each creature's mana is paid by activating Food Chain inside the
    // cast's payment, exiling the other creature.
    let cast_paying_with_food_chain =
        |runner: &mut GameRunner, creature: ObjectId, other: ObjectId| {
            cast(runner, creature, vec![], CastPaymentMode::Manual);
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
                "reach: a payment prompt"
            );
            activate(runner, food_chain, 0);
            act(runner, GameAction::SelectCards { cards: vec![other] });
            act(
                runner,
                GameAction::ChooseManaColor {
                    choice: ManaChoice::SingleColor(ManaType::Blue),
                    count: 1,
                },
            );
            act(runner, GameAction::PassPriority);
            settle(runner, &|_| 0);
        };
    cast_paying_with_food_chain(&mut runner, griffin, scourge);
    let view = trace_of(runner.state());
    let fc = play_node(&view, activates(food_chain));
    let span = view
        .named
        .last()
        .expect("a candidate is named after the Griffin resolves");
    assert_eq!(span.cause, NamingCause::Restored);
    assert!(
        matches!(&view.entries[span.start].kind, EntryKind::Play { node, .. } if *node == fc),
        "the span starts at the in-payment Food Chain activation"
    );

    cast_paying_with_food_chain(&mut runner, scourge, griffin);
    let state = runner.state();
    assert!(
        can_cast_object_now(state, P0, griffin),
        "reach: the Griffin's exile cast is legal"
    );
    let view = trace_of(state);
    // The window's first span starts at the earliest restored play, the Griffin's cast.
    let span = view
        .named
        .iter()
        .find(|span| span.end == view.entries.len())
        .expect("a candidate is named after the Scourge resolves");
    assert_eq!(span.cause, NamingCause::Restored);
    let (g, s) = (
        play_node(&view, casts(griffin)),
        play_node(&view, casts(scourge)),
    );
    assert_eq!(
        plays(&view, span),
        [g, fc, s, fc],
        "two different casts, one Food Chain node"
    );
    assert_eq!(
        view.offered,
        Some(*span),
        "CR 733.2a: the cycle is offered at its window"
    );
}

// ---------------------------------------------------------------------------------------------
// Row 1 hostiles
// ---------------------------------------------------------------------------------------------

/// Worldgorger Dragon ("When this creature enters, exile all other permanents you control. / When
/// this creature leaves the battlefield, return the exiled cards to the battlefield under their
/// owners' control.") in P0's graveyard with Animate Dead in hand, two Swamps, and ten library
/// Swamps per seat.
fn worldgorger_board(db: &CardDatabase) -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let dragon = scenario.add_real_card(P0, "Worldgorger Dragon", Zone::Graveyard, db);
    let animate = scenario.add_real_card(P0, "Animate Dead", Zone::Hand, db);
    for _ in 0..2 {
        scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db);
    }
    for seat in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Swamp", Zone::Library, db);
        }
    }
    (scenario, dragon, animate)
}

fn mandatory_entry(entry: &TraceEntry) -> bool {
    match &entry.kind {
        EntryKind::Play { .. } | EntryKind::Remembered { .. } => false,
        EntryKind::Answer { optional, .. } => *optional == AnswerOptionality::Mandatory,
        EntryKind::Resolution { .. } => true,
    }
}

#[test]
fn play_trace_names_the_mandatory_recurrence_for_worldgorger_animate_dead() {
    let Some(db) = shared_card_db() else { return };
    // Animate Dead returns the Dragon; nothing is activated and no "may" is asked.
    let (scenario, dragon, animate) = worldgorger_board(db);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    cast(&mut runner, animate, vec![dragon], CastPaymentMode::Auto);
    let mut top_trigger_window = false;
    for _ in 0..60 {
        let state = runner.state();
        match &state.waiting_for {
            WaitingFor::GameOver { .. } => break,
            WaitingFor::Priority { .. } if state.stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                top_trigger_window |= matches!(
                    state.stack.back().map(|e| &e.kind),
                    Some(StackEntryKind::TriggeredAbility { .. })
                ) && play_trace_view(state).is_some_and(|v| {
                    v.entries
                        .iter()
                        .any(|e| matches!(e.kind, EntryKind::Resolution { .. }))
                });
                act(&mut runner, GameAction::PassPriority);
            }
            WaitingFor::LoopShortcut { .. } => act(&mut runner, GameAction::DeclineShortcut),
            _ => answer(&mut runner, &names(&[dragon])),
        }
    }
    let view = trace_of(runner.state());
    let mut occurrences = vec![0usize; view.node_count];
    for entry in &view.entries {
        if let EntryKind::Resolution { node } = entry.kind {
            occurrences[node] += 1;
        }
    }
    assert!(
        top_trigger_window,
        "reach: a resolved trigger node stood on top at a priority window"
    );
    assert!(
        occurrences.iter().filter(|&&n| n >= 2).count() >= 2,
        "reach: the enters triggers recur: {occurrences:?}"
    );
    // CR 104.4b: once named, the recurrence is drawn with no third live cycle.
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: None }
    );
    assert!(
        !view.named.is_empty(),
        "CR 733.4: a loop of mandatory nodes names its recurrence"
    );
    for span in &view.named {
        assert_eq!(span.cause, NamingCause::MandatoryRecurrence, "{span:?}");
        assert!(
            view.entries[span.start..span.end]
                .iter()
                .all(mandatory_entry),
            "the mandatory span holds no play or optional answer: {:?}",
            entry_steps(&view, span.start..span.end)
        );
    }
    assert_eq!(view.offered, None);
}

/// Niv-Mizzet, the Firemind ("Whenever you draw a card, Niv-Mizzet deals 1 damage to any target.
/// / {T}: Draw a card.") enchanted by Curiosity ("Whenever enchanted creature deals damage to an
/// opponent, you may draw a card."), beside Niv-Mizzet, Parun ("Whenever you draw a card,
/// Niv-Mizzet deals 1 damage to any target."), with P0's answer to Curiosity's "may" stored as
/// `choice` before the window.
fn niv_curiosity_board(choice: AutoMayChoice, db: &CardDatabase) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let firemind = scenario.add_real_card(P0, "Niv-Mizzet, the Firemind", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Niv-Mizzet, Parun", Zone::Battlefield, db);
    for seat in [P0, P1] {
        for _ in 0..20 {
            scenario.add_real_card(seat, "Island", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.loop_detection = LoopDetectionMode::Interactive;
    let curiosity = place(state, P0, "Curiosity", db);
    attach_to(state, curiosity, firemind);
    let printed_ref = state.objects[&curiosity]
        .printed_ref
        .clone()
        .expect("a printed card");
    state.set_may_trigger_auto_choice_selector(
        MayTriggerAutoChoiceSelector::SameCard {
            player: P0,
            printed_ref,
            printed_occurrence: 0,
        },
        choice,
    );
    (runner, firemind)
}

fn pings_p1(action: &GameAction) -> i32 {
    i32::from(matches!(
        action,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1))
        }
    ))
}

fn remembered_by(entry: &TraceEntry, seat: PlayerId) -> bool {
    entry.seat == seat && matches!(entry.kind, EntryKind::Remembered { .. })
}

fn optional_answer(entry: &TraceEntry) -> bool {
    matches!(
        entry.kind,
        EntryKind::Answer {
            optional: AnswerOptionality::Optional,
            ..
        }
    )
}

/// What the Niv drive saw at its priority windows.
#[derive(Default)]
struct NivWindows {
    remembered: usize,
    /// The most remembered answers a window held that name the trigger that asked them.
    asked: usize,
    named: usize,
    mandatory: usize,
    /// A P0 window named a trigger-top span over P0's remembered answer and no optional answer.
    remembered_top: bool,
    /// The verdicts of the first such span at a P1 window and at a P0 window.
    foreign: Option<Result<Vec<String>, OfferRefusal>>,
    own: Option<Result<Vec<String>, OfferRefusal>>,
    /// Whether every remembered entry was preceded by the resolution that asked it.
    ordered: bool,
}

fn drive_niv(choice: AutoMayChoice, db: &CardDatabase) -> NivWindows {
    let (runner, firemind) = niv_curiosity_board(choice, db);
    drive_niv_board(runner, firemind)
}

/// [`drive_niv`] on a board already built.
fn drive_niv_board(mut runner: GameRunner, firemind: ObjectId) -> NivWindows {
    let index = ability(runner.state(), firemind, false);
    activate(&mut runner, firemind, index);
    let mut seen = NivWindows {
        ordered: true,
        ..NivWindows::default()
    };
    for _ in 0..BEAT_CAP {
        let state = runner.state();
        match state.waiting_for {
            WaitingFor::GameOver { .. } => break,
            // CR 733.2a: the offer replaced the proposer's priority window, so each seat's verdict
            // is read on that window's frame.
            WaitingFor::LoopShortcut { .. } => {
                for seat in [P0, P1] {
                    let mut frame = state.clone();
                    frame.waiting_for = WaitingFor::Priority { player: seat };
                    observe_niv_window(&mut seen, &frame, seat);
                }
                break;
            }
            WaitingFor::Priority { player } => {
                observe_niv_window(&mut seen, state, player);
                if state.stack.is_empty() {
                    break;
                }
                act(&mut runner, GameAction::PassPriority);
            }
            _ => answer(&mut runner, &pings_p1),
        }
    }
    seen
}

/// Records what `player`'s priority window over `state` names and confirms.
fn observe_niv_window(seen: &mut NivWindows, state: &GameState, player: PlayerId) {
    let view = trace_of(state);
    seen.remembered = seen.remembered.max(
        view.entries
            .iter()
            .filter(|entry| remembered_by(entry, P0))
            .count(),
    );
    seen.asked = seen.asked.max(
        view.entries
            .iter()
            .filter(|entry| {
                matches!(
                    entry.kind,
                    EntryKind::Remembered {
                        asked_by: Some(_),
                        ..
                    }
                )
            })
            .count(),
    );
    seen.named = seen.named.max(view.named.len());
    seen.mandatory += view
        .named
        .iter()
        .filter(|span| span.cause == NamingCause::MandatoryRecurrence)
        .count();
    seen.ordered &= view.entries.iter().enumerate().all(|(at, entry)| {
        let EntryKind::Remembered {
            asked_by: Some(node),
            ..
        } = entry.kind
        else {
            return true;
        };
        at > 0 && view.entries[at - 1].kind == EntryKind::Resolution { node }
    });
    let top = view.named.iter().copied().find(|span| {
        let body = &view.entries[span.start..span.end];
        span.cause == NamingCause::TriggerTop
            && body.iter().any(|entry| remembered_by(entry, P0))
            && !body.iter().any(optional_answer)
    });
    if let Some(span) = top {
        let verdict = || {
            confirm_for_tests(state)
                .into_iter()
                .find_map(|(named, verdict)| (named == span).then_some(verdict))
        };
        seen.remembered_top |= player == P0;
        if player == P1 && seen.foreign.is_none() {
            seen.foreign = verdict();
        }
        if player == P0 && seen.own.is_none() {
            seen.own = verdict();
        }
    }
}

/// CR 603.5 + CR 104.4b: Curiosity's draw is optional each time, whether a person or a stored
/// preference answers it, so the period it closes is named as a trigger-top period and never as a
/// mandatory recurrence.
#[test]
fn play_trace_names_a_stored_accept_period_trigger_top_not_mandatory() {
    let Some(db) = shared_card_db() else { return };
    let seen = drive_niv(AutoMayChoice::Accept, db);
    assert!(
        seen.remembered_top,
        "a P0 window names a trigger-top span over the remembered answer"
    );
    assert_eq!(seen.mandatory, 0, "no window names a mandatory recurrence");
    assert!(
        seen.ordered,
        "each remembered answer follows the resolution that asked it"
    );
    assert!(
        seen.asked > 0,
        "reach: a remembered answer names the trigger that asked it"
    );
    // CR 733.2a: the remembered answer is P0's choice, so the period is P0's alone.
    assert_eq!(
        seen.foreign,
        Some(Err(OfferRefusal::ForeignSeat { seat: P0 }))
    );
    let own = seen.own.expect("a P0 window's verdict");
    // CR 121.1 + CR 113.6g: the draws are put back, and "This spell can't be countered" functions
    // only on the stack.
    assert!(own.is_ok(), "{own:?}");
    assert!(seen.remembered > 0, "reach: the stored accept answered");
}

/// CR 121.1 + CR 401.2: P0 can't look at its library, so a draw is put back by where it lay, the
/// top: the period confirms with an Island moved from the top of P0's library to its bottom.
#[test]
fn play_trace_confirms_a_draw_period_whatever_order_the_library_holds() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, firemind) = niv_curiosity_board(AutoMayChoice::Accept, db);
    let library = &mut runner.state_mut().players[0].library;
    let top = library.pop_front().expect("a library card");
    library.push_back(top);
    let seen = drive_niv_board(runner, firemind);
    assert!(seen.remembered_top, "reach: a P0 window names the period");
    let own = seen.own.expect("a P0 window's verdict");
    assert!(own.is_ok(), "{own:?}");
}

/// CR 603.5: a stored decline is recorded and the loop stops, so nothing recurs to be named.
#[test]
fn play_trace_records_a_stored_decline_and_names_nothing() {
    let Some(db) = shared_card_db() else { return };
    let seen = drive_niv(AutoMayChoice::Decline, db);
    assert!(seen.remembered > 0, "reach: the stored decline answered");
    assert_eq!(seen.named, 0);
}

/// CR 603.5 + CR 608.2: two Soul's Attendants ("Whenever another creature enters, you may gain 1
/// life.") see Raise the Alarm ("Create two 1/1 white Soldier creature tokens.") make two Soldiers.
/// P0 declines the first trigger and remembers it for the card, so a granted Resolve All resolves
/// the three declined triggers left in one pass, and each remembered decline follows the
/// resolution that asked it.
#[test]
fn play_trace_places_each_remembered_answer_after_its_resolution_in_a_batch() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..2 {
        scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
    }
    let alarm = scenario.add_real_card(P0, "Raise the Alarm", Zone::Hand, db);
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.loop_detection = LoopDetectionMode::Interactive;
    let attendants = [
        place(state, P0, "Soul's Attendant", db),
        place(state, P0, "Soul's Attendant", db),
    ];
    let waiting = |state: &GameState| {
        state
            .stack
            .iter()
            .filter(|entry| attendants.contains(&entry.source_id))
            .count()
    };
    cast(&mut runner, alarm, vec![], CastPaymentMode::Auto);
    for _ in 0..BEAT_CAP {
        match runner.state().waiting_for {
            WaitingFor::OptionalEffectChoice { .. } => break,
            WaitingFor::Priority { .. } => act(&mut runner, GameAction::PassPriority),
            _ => answer(&mut runner, &|_| 0),
        }
    }
    assert_eq!(waiting(runner.state()), 3, "reach: the first trigger asks");
    act(
        &mut runner,
        GameAction::DecideOptionalEffectAndRemember {
            choice: AutoMayChoice::Decline,
            scope: MayTriggerAutoChoiceScope::SameCard,
        },
    );
    assert_eq!(
        waiting(runner.state()),
        3,
        "reach: three declined triggers wait"
    );
    act(
        &mut runner,
        GameAction::BeginResolveAll {
            max_resolutions: 3,
            scope: ResolveAllScope::Shared,
        },
    );
    let WaitingFor::ResolveAllConsent { epoch, .. } = runner.state().waiting_for else {
        panic!("P1 consents: {:?}", runner.state().waiting_for);
    };
    let before = perf_snapshot().stack_inert_noop_entries;
    let start = trace_of(runner.state()).entries.len();
    act(
        &mut runner,
        GameAction::RespondResolveAllConsent {
            epoch,
            decision: ResolveAllConsentDecision::Grant,
        },
    );
    assert_eq!(
        perf_snapshot().stack_inert_noop_entries - before,
        3,
        "reach: one pass resolved the three declined triggers"
    );
    let view = trace_of(runner.state());
    let resolved = entry_steps(&view, start..view.entries.len());
    let Some(&Step::Resolve(node)) = resolved.first() else {
        panic!("a resolution follows the consent: {resolved:?}");
    };
    assert_eq!(
        resolved,
        vec![
            Step::Resolve(node),
            Step::Remembered(P0),
            Step::Resolve(node),
            Step::Remembered(P0),
            Step::Resolve(node),
            Step::Remembered(P0),
        ]
    );
}

/// Battletide Alchemist's prevention ("If a source would deal damage to a player, you
/// may prevent X of that damage, where X is the number of Clerics you control.") is P1's optional
/// choice inside P0's Worldgorger loop, whose Gibbering Fiend ("When this creature enters, it
/// deals 1 damage to each opponent.") re-enters each cycle; P1 answers it once and remembers it.
#[test]
fn play_trace_attributes_a_remembered_prevention_to_its_seat() {
    let Some(db) = shared_card_db() else { return };
    let (mut scenario, dragon, animate) = worldgorger_board(db);
    scenario.add_real_card(P0, "Gibbering Fiend", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Battletide Alchemist", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    cast(&mut runner, animate, vec![dragon], CastPaymentMode::Auto);
    let (mut prompts, mut remembered, mut mandatory) = (0, 0, 0);
    let mut verdicts = Vec::new();
    for _ in 0..80 {
        let state = runner.state();
        match state.waiting_for {
            WaitingFor::GameOver { .. } => break,
            WaitingFor::Priority { .. } if state.stack.is_empty() => break,
            WaitingFor::Priority { player } => {
                let view = trace_of(state);
                remembered = view
                    .entries
                    .iter()
                    .filter(|entry| remembered_by(entry, P1))
                    .count();
                mandatory += view
                    .named
                    .iter()
                    .filter(|span| span.cause == NamingCause::MandatoryRecurrence)
                    .count();
                if player == P0 {
                    verdicts.extend(
                        confirm_for_tests(state)
                            .into_iter()
                            .map(|(span, verdict)| (span.cause, verdict.err())),
                    );
                }
                act(&mut runner, GameAction::PassPriority);
            }
            WaitingFor::LoopShortcut { .. } => act(&mut runner, GameAction::DeclineShortcut),
            // CR 603.3b + CR 405.5: the Fiend's trigger is put on the stack last, so it resolves first.
            WaitingFor::OrderTriggers { ref triggers, .. } => {
                let fiend = |at: &usize| triggers[*at].source_name == "Gibbering Fiend";
                let (last, mut order): (Vec<usize>, Vec<usize>) =
                    (0..triggers.len()).partition(fiend);
                order.extend(last);
                act(&mut runner, GameAction::OrderTriggers { order });
            }
            WaitingFor::ReplacementChoice { .. } => {
                prompts += 1;
                act(
                    &mut runner,
                    GameAction::ChooseReplacementAndRemember {
                        choice: ReplacementAutoChoice::Optional { index: 0 },
                    },
                );
            }
            _ => answer(&mut runner, &names(&[dragon])),
        }
    }
    assert_eq!(prompts, 1, "reach: P1 answered the prevention once");
    assert_eq!(mandatory, 0, "no window names a mandatory recurrence");
    assert!(!verdicts.is_empty(), "reach: P0 windows named spans");
    assert!(
        verdicts
            .iter()
            .all(|(_, refusal)| *refusal == Some(OfferRefusal::ForeignSeat { seat: P1 })),
        "every P0 period holds P1's choices: {verdicts:?}"
    );
    assert!(remembered > 0, "the store answered P1's later preventions");
}

#[test]
fn play_trace_keys_a_delayed_trigger_by_its_creator_across_cycles() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Animate Dead: "... When this Aura leaves the battlefield, that creature's controller
    // sacrifices it." Each cycle's enters trigger creates that delayed ability anew.
    let dragon = scenario.add_real_card(P0, "Worldgorger Dragon", Zone::Graveyard, db);
    let animate = scenario.add_real_card(P0, "Animate Dead", Zone::Hand, db);
    for _ in 0..2 {
        scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db);
    }
    // CR 603.5 + CR 104.4b: Soul's Attendant ("Whenever another creature enters, you may gain 1
    // life.") returns with the Dragon each cycle, and its "may" is an optional action, so the loop
    // is no draw and runs on past one cycle.
    scenario.add_real_card(P0, "Soul's Attendant", Zone::Battlefield, db);
    for seat in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Swamp", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    cast(&mut runner, animate, vec![dragon], CastPaymentMode::Auto);
    // Nodes are keyed per trace, and declining the offer discards the decliner's trace.
    let mut trace = 0;
    let (mut delayed, mut animate_printed) = (Vec::new(), Vec::new());
    for _ in 0..60 {
        let state = runner.state();
        match &state.waiting_for {
            WaitingFor::GameOver { .. } => break,
            WaitingFor::Priority { .. } if state.stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                let top = match state.stack.back().map(|e| &e.kind) {
                    Some(StackEntryKind::TriggeredAbility { ability, .. })
                        if ability.source_id == animate =>
                    {
                        Some(ability.delayed_origin.is_some())
                    }
                    _ => None,
                };
                let before = play_trace_view(state).map_or(0, |view| view.entries.len());
                act(&mut runner, GameAction::PassPriority);
                let resolved = play_trace_view(runner.state()).and_then(|view| {
                    view.entries
                        .get(before..)?
                        .iter()
                        .find_map(|e| match e.kind {
                            EntryKind::Resolution { node } => Some(node),
                            _ => None,
                        })
                });
                match (top, resolved) {
                    (Some(true), Some(node)) => delayed.push((trace, node)),
                    (Some(false), Some(node)) => animate_printed.push((trace, node)),
                    _ => {}
                }
            }
            WaitingFor::LoopShortcut { .. } => {
                trace += 1;
                act(&mut runner, GameAction::DeclineShortcut);
            }
            _ => answer(&mut runner, &names(&[dragon])),
        }
    }
    let in_trace = |nodes: &[(usize, usize)], at: usize| -> Vec<usize> {
        nodes
            .iter()
            .filter(|(of, _)| *of == at)
            .map(|(_, node)| *node)
            .collect()
    };
    assert!(
        (0..=trace).any(|at| in_trace(&delayed, at).len() >= 2) && !animate_printed.is_empty(),
        "reach: one trace saw two cycles of Animate Dead's delayed trigger resolve: \
         {delayed:?} {animate_printed:?}"
    );
    for at in 0..=trace {
        let nodes = in_trace(&delayed, at);
        assert!(
            nodes.iter().all(|&node| node == nodes[0]),
            "CR 603.7a: one creator's delayed ability is one node across cycles: {delayed:?}"
        );
        assert!(
            nodes
                .first()
                .is_none_or(|node| !in_trace(&animate_printed, at).contains(node)),
            "the delayed ability is not its creator's printed trigger: {delayed:?} \
             {animate_printed:?}"
        );
    }
}

/// CR 603.5 + CR 707.10: P0's stored accept of Soul's Attendant's "may" answers its trigger and
/// the copy Strionic Resonator ("{2}, {T}: Copy target triggered ability you control. ...") makes
/// of it, so each gains 1 life.
#[test]
fn a_remembered_accept_answers_the_may_trigger_and_its_copy() {
    let Some(db) = shared_card_db() else { return };
    let choice = AutoMayChoice::Accept;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..6 {
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    }
    let bears = [
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db),
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db),
    ];
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.loop_detection = LoopDetectionMode::Interactive;
    let attendant = place(state, P0, "Soul's Attendant", db);
    let resonator = place(state, P0, "Strionic Resonator", db);
    cast(&mut runner, bears[0], vec![], CastPaymentMode::Auto);
    for _ in 0..BEAT_CAP {
        match runner.state().waiting_for {
            WaitingFor::OptionalEffectChoice { .. } => break,
            WaitingFor::Priority { .. } => act(&mut runner, GameAction::PassPriority),
            _ => answer(&mut runner, &|_| 0),
        }
    }
    act(
        &mut runner,
        GameAction::DecideOptionalEffectAndRemember {
            choice,
            scope: MayTriggerAutoChoiceScope::SameCard,
        },
    );
    settle(&mut runner, &|_| 0);
    let life = runner.state().players[0].life;
    cast(&mut runner, bears[1], vec![], CastPaymentMode::Auto);
    let on_stack = |state: &GameState, source: ObjectId| {
        state.stack.iter().filter(|e| e.source_id == source).count()
    };
    for _ in 0..BEAT_CAP {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } if on_stack(runner.state(), bears[1]) > 0 => {
                act(&mut runner, GameAction::PassPriority)
            }
            WaitingFor::Priority { .. } => break,
            _ => answer(&mut runner, &|_| 0),
        }
    }
    assert_eq!(on_stack(runner.state(), attendant), 1, "{choice:?}");
    let start = trace_of(runner.state()).entries.len();
    let index = ability(runner.state(), resonator, false);
    activate(&mut runner, resonator, index);
    for _ in 0..BEAT_CAP {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } if on_stack(runner.state(), resonator) > 0 => {
                act(&mut runner, GameAction::PassPriority)
            }
            WaitingFor::Priority { .. } => break,
            _ => answer(&mut runner, &names(&[attendant])),
        }
    }
    assert_eq!(
        on_stack(runner.state(), attendant),
        2,
        "{choice:?}: the copy"
    );
    settle(&mut runner, &|_| 0);
    assert_eq!(runner.state().players[0].life - life, 2, "{choice:?}");
    let view = trace_of(runner.state());
    let steps = entry_steps(&view, start..view.entries.len());
    let answered: Vec<&Step> = steps
        .windows(2)
        .filter(|pair| pair[1] == Step::Remembered(P0))
        .map(|pair| &pair[0])
        .collect();
    assert!(
        matches!(answered.as_slice(), [Step::Resolve(a), Step::Resolve(b)] if a == b),
        "{choice:?}: each stored answer follows a resolution of the Attendant's node: {steps:?}"
    );
}

#[test]
fn play_trace_keys_activations_by_definition() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, basalt) = basalt_board(2, 0, db);
    let wastes: Vec<ObjectId> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].name == "Wastes")
        .collect();
    for &land in &wastes {
        let index = ability(runner.state(), land, true);
        activate(&mut runner, land, index);
    }
    let (mana, untap) = (
        ability(runner.state(), basalt, true),
        ability(runner.state(), basalt, false),
    );
    activate(&mut runner, basalt, mana);
    activate(&mut runner, basalt, untap);
    let view = trace_of(runner.state());
    assert_eq!(view.entries.len(), 4, "reach: four plays recorded");
    assert_eq!(
        play_node(&view, activates(wastes[0])),
        play_node(&view, activates(wastes[1])),
        "two Wastes' \"{{T}}: Add {{C}}.\" are one ability"
    );
    assert_ne!(
        play_node(&view, activates_index(basalt, mana)),
        play_node(&view, activates_index(basalt, untap)),
        "Basalt Monolith's two abilities are two nodes on one object"
    );
}

#[test]
fn play_trace_keys_a_copied_trigger_by_its_printed_card() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, kiki, exarch) = kiki_board(LoopDetectionMode::Interactive, db);
    // Declining an offer restarts the trace, so the drive runs until one trace holds two copies.
    for _ in 0..6 {
        kiki_cycle(&mut runner, kiki, exarch);
        let view = trace_of(runner.state());
        let resolved = view
            .entries
            .iter()
            .filter(|entry| matches!(entry.kind, EntryKind::Resolution { .. }))
            .count();
        if resolved >= 2 {
            assert_eq!(
                view.node_count, 2,
                "Kiki-Jiki's ability and Deceiver Exarch's trigger, over {resolved} copies"
            );
            return;
        }
        decline_offer(&mut runner, &|_| 0);
    }
    panic!("reach: no trace held two token copies' enters triggers");
}

#[test]
fn play_trace_window_is_the_step() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, basalt) = basalt_board(1, 0, db);
    let (mana, untap) = (
        ability(runner.state(), basalt, true),
        ability(runner.state(), basalt, false),
    );
    activate(&mut runner, basalt, mana);
    while runner.state().phase == Phase::PreCombatMain {
        act(&mut runner, GameAction::PassPriority);
    }
    assert_eq!(
        runner.state().phase,
        Phase::BeginCombat,
        "reach: the combat step's window"
    );
    let land = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].name == "Wastes")
        .expect("Wastes");
    let index = ability(runner.state(), land, true);
    activate(&mut runner, land, index);
    activate(&mut runner, basalt, untap);
    settle(&mut runner, &|_| 0);
    activate(&mut runner, basalt, mana);

    let view = trace_of(runner.state());
    assert!(
        matches!(&view.entries[0].kind, EntryKind::Play { action, .. } if activates(land)(action)),
        "the step's trace starts at the combat step's first play: {:?}",
        view.entries[0]
    );
    let span = view.named.last().expect("the in-step period is named");
    assert_eq!(
        plays(&view, span),
        [
            play_node(&view, activates_index(basalt, untap)),
            play_node(&view, activates_index(basalt, mana))
        ],
        "the untap, passes, then the tap — all inside the step"
    );
}

#[test]
fn play_trace_records_only_the_outermost_apply() {
    let Some(db) = shared_card_db() else { return };
    let mut state = crate::loop_shortcut_drain_boards::lethal_lifegain_loss_board();
    // A filter land ("{W/U}, {T}: Add {W}{W}, {W}{U}, or {U}{U}.") per seat: the finish's
    // castability check walks producer -> filter-land routes through nested applies.
    let seats: Vec<PlayerId> = state.players.iter().map(|p| p.id).collect();
    for seat in seats {
        place(&mut state, seat, "Mystic Gate", db);
    }
    let before = play_trace_counters();
    crate::loop_shortcut_drain_boards::drive_to_live_declarable_offer(&mut state);
    let run = play_trace_counters().since(before);
    assert!(
        run.nested_applies > 0,
        "reach: the finish re-enters the action boundary: {run:?}"
    );
    // CR 733.2a: the drive's one shortcut decline is a negotiation, which the trace never records.
    assert_eq!(
        run.actions_recorded + 1,
        run.boundary_entries,
        "only outermost applies record: {run:?}"
    );
    assert!(
        run.windows <= run.boundary_entries,
        "only outermost applies name: {run:?}"
    );
}

#[test]
fn play_trace_records_nothing_inside_a_probe() {
    let mut state = restore_dump(include_bytes!(
        "../fixtures/kilo_freed_relic_pentad_4p.json.gz"
    ));
    state.loop_detection = LoopDetectionMode::Interactive;
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "reach: a priority window"
    );
    let before = play_trace_counters();
    legal_actions(&state);
    let run = play_trace_counters().since(before);
    assert!(
        run.probe_entries > 0,
        "reach: legality probes enter the action boundary: {run:?}"
    );
    assert_eq!(
        run.actions_recorded, run.boundary_entries,
        "probe applies record nothing: {run:?}"
    );
}

#[test]
fn play_trace_records_no_clone_drive_resolution() {
    let Some(mut drive) = trigger_drive(TriggerBoard::A) else {
        return;
    };
    let resolved = |state: &GameState| {
        play_trace_view(state).map_or(0, |view| {
            view.entries
                .iter()
                .filter(|entry| matches!(entry.kind, EntryKind::Resolution { .. }))
                .count()
        })
    };
    for _ in 0..BEAT_CAP {
        let action = drive.next_action();
        let (before, entries) = (play_trace_counters(), resolved(drive.runner.state()));
        act(&mut drive.runner, action);
        if is_offer(drive.runner.state()) {
            let run = play_trace_counters().since(before);
            assert!(
                run.resolution_hooks_in_probe > 0,
                "reach: the offer's clone drive resolved triggers: {run:?}"
            );
            let live = resolved(drive.runner.state()) - entries;
            assert_eq!(
                live, 1,
                "reach: the offer's apply resolved one trigger at the live frame"
            );
            assert_eq!(
                run.resolutions_recorded, 1,
                "clone-drive resolutions record nothing: {run:?}"
            );
            return;
        }
    }
    panic!("Board A reached no offer");
}

#[test]
fn play_trace_off_records_nothing() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, kiki, exarch) = kiki_board(LoopDetectionMode::Off, db);
    let index = ability(runner.state(), kiki, false);
    activate(&mut runner, kiki, index);
    let mut saw_trigger = false;
    for _ in 0..BEAT_CAP {
        let state = runner.state();
        saw_trigger |= state
            .stack
            .iter()
            .any(|e| matches!(e.kind, StackEntryKind::TriggeredAbility { .. }));
        match &state.waiting_for {
            WaitingFor::Priority { .. } if state.stack.is_empty() => break,
            WaitingFor::Priority { .. } => act(&mut runner, GameAction::PassPriority),
            _ => answer(&mut runner, &|action| match action {
                GameAction::SelectModes { indices } if indices == &[0] => 2,
                _ => names(&[kiki, exarch])(action),
            }),
        }
    }
    assert!(
        saw_trigger && runner.state().stack.is_empty(),
        "reach: the Exarch copy's trigger resolved"
    );
    assert!(
        play_trace_view(runner.state()).is_none(),
        "Off records nothing"
    );
}

#[test]
fn play_trace_is_not_persisted_shown_or_kept_past_a_take() {
    let Some(db) = shared_card_db() else { return };
    let mut rig = crate::loop_shortcut_mana_engine::setup(true, LoopDetectionMode::Interactive, db);
    let mana = mana_ability_index(rig.runner.state(), rig.basalt).expect("mana");
    let untap = untap_ability_index(rig.runner.state(), rig.basalt).expect("untap");
    drive_one_period(&mut rig, mana, untap);
    let state = rig.runner.state();
    assert!(
        play_trace_view(state).is_some(),
        "reach: the live state carries a trace"
    );

    let json = serde_json::to_string(state).expect("serializes");
    let loaded: GameState = serde_json::from_str(&json).expect("deserializes");
    assert!(
        play_trace_view(&loaded).is_none(),
        "a load starts with no trace"
    );
    for viewer in [P0, P1] {
        let shown = engine::game::visibility::filter_state_for_viewer(state, viewer);
        assert!(
            play_trace_view(&shown).is_none(),
            "{viewer:?}'s view carries no trace"
        );
    }

    act(
        &mut rig.runner,
        GameAction::DeclareShortcut {
            count: engine::analysis::decision_template::IterationCount::Fixed(3),
            template: None,
        },
    );
    while matches!(
        rig.runner.state().waiting_for,
        WaitingFor::RespondToShortcut { .. }
    ) {
        act(
            &mut rig.runner,
            GameAction::RespondToShortcut {
                response: engine::analysis::loop_check::ShortcutResponse::Accept,
            },
        );
    }
    assert!(
        matches!(rig.runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach: the take ended"
    );
    assert!(
        play_trace_view(rig.runner.state()).is_none(),
        "a take clears the trace"
    );
}

// ---------------------------------------------------------------------------------------------
// Row 3 — no whole-state work per play
// ---------------------------------------------------------------------------------------------

#[test]
fn play_trace_cost_is_flat() {
    let Some(db) = shared_card_db() else { return };
    let run = |bears: usize| -> PlayTraceCounters {
        let (mut runner, basalt) = basalt_board(0, bears, db);
        let (mana, untap) = (
            ability(runner.state(), basalt, true),
            ability(runner.state(), basalt, false),
        );
        let before = play_trace_counters();
        activate(&mut runner, basalt, mana);
        settle(&mut runner, &|_| 0);
        activate(&mut runner, basalt, untap);
        settle(&mut runner, &|_| 0);
        assert!(
            is_offer(runner.state()),
            "reach: one period reaches the base offer ({bears} Bears)"
        );
        play_trace_counters().since(before)
    };
    let (small, large) = (run(0), run(60));
    let trace_work = |c: PlayTraceCounters| {
        (
            c.actions_recorded,
            c.resolutions_recorded,
            c.node_map_reads,
            c.node_map_writes,
            c.node_key_compares,
            c.windows,
        )
    };
    assert_eq!(
        small.trace_state_copies, 0,
        "the trace copies no state: {small:?}"
    );
    assert_eq!(
        large.trace_state_copies, 0,
        "the trace copies no state: {large:?}"
    );
    assert_eq!(
        trace_work(small),
        trace_work(large),
        "the trace's per-play work ignores board size"
    );
    assert!(
        small.legality_reads > 0 && small.legality_read_copies > 0,
        "reach: the naming read legality: {small:?}"
    );
    assert_eq!(
        (small.legality_reads, small.legality_read_copies),
        (large.legality_reads, large.legality_read_copies),
        "the naming's reads ignore board size"
    );
}

// ---------------------------------------------------------------------------------------------
// Row 6 — the base-window population is named no later than the base offers
// ---------------------------------------------------------------------------------------------

#[test]
fn play_trace_names_the_base_window_population_basalt() {
    let Some(db) = shared_card_db() else { return };
    let mut rig = crate::loop_shortcut_mana_engine::setup(true, LoopDetectionMode::Interactive, db);
    let mana = mana_ability_index(rig.runner.state(), rig.basalt).expect("mana");
    let untap = untap_ability_index(rig.runner.state(), rig.basalt).expect("untap");
    drive_one_period(&mut rig, mana, untap);
    assert!(is_offer(rig.runner.state()), "reach: the base offers");
    assert!(
        names_the_period(
            rig.runner.state(),
            &[
                PeriodStep::Activate(rig.basalt, Some(mana)),
                PeriodStep::Activate(rig.basalt, Some(untap)),
            ],
            false,
        ),
        "the base's period is named at its offer"
    );
}

#[test]
fn play_trace_names_the_base_window_population_relic_kilo_freed() {
    let mut state = crate::kilo_live_offer_from_real_dump::load_migrated_dump();
    state.loop_detection = LoopDetectionMode::Interactive;
    crate::kilo_live_offer_from_real_dump::drive_one_live_cycle(
        &mut state,
        &crate::kilo_live_offer_from_real_dump::FIXTURE_IDS,
    );
    assert!(is_offer(&state), "reach: the base offers");
    assert!(
        names_the_period(
            &state,
            &[
                PeriodStep::Activate(
                    crate::kilo_live_offer_from_real_dump::RELIC,
                    Some(crate::kilo_live_offer_from_real_dump::RELIC_TAP_MANA),
                ),
                PeriodStep::Activate(
                    crate::kilo_live_offer_from_real_dump::FREED,
                    Some(crate::kilo_live_offer_from_real_dump::FREED_UNTAP),
                ),
            ],
            false,
        ),
        "the base's period is named at its offer"
    );
    // Relic of Legends: "Tap an untapped legendary creature you control: Add one mana of any
    // color." Freed from the Real: "{U}: Untap enchanted creature."
    let view = trace_of(&state);
    let relic = view
        .entries
        .iter()
        .position(|entry| matches!(&entry.kind, EntryKind::Play { action, .. } if activates(crate::kilo_live_offer_from_real_dump::RELIC)(action)))
        .expect("Relic of Legends' activation");
    assert!(
        view.named
            .iter()
            .any(|span| span.start == relic && span.cause == NamingCause::Restored),
        "Relic's mana ability is read legal again once Freed untaps Kilo: {:?}",
        view.named
    );
}

#[test]
fn play_trace_names_the_base_window_population_presence_of_gond() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bears, _) = gond_board(false, db);
    let index = ability(runner.state(), bears, false);
    activate(&mut runner, bears, index);
    settle(&mut runner, &|_| 0);
    assert!(is_offer(runner.state()), "reach: the base offers");
    assert!(
        names_the_period(
            runner.state(),
            &[PeriodStep::Activate(bears, Some(index))],
            false
        ),
        "the base's period is named at its offer"
    );
}

/// Sprout Swarm ("Convoke", "Buyback {3}", "Create a 1/1 green Saproling creature token.") with
/// Bogwater Lumaret ("Whenever this creature or another creature you control enters, you gain 1
/// life.") on a real four-player board.
#[test]
fn play_trace_names_the_base_window_population_sprout_swarm_lumaret() {
    const SPROUT: ObjectId = ObjectId(64);
    const FODDER: ObjectId = ObjectId(421);
    let mut state = restore_dump(include_bytes!(
        "../fixtures/witherbloom_sprout_lumaret_4p.json.gz"
    ));
    state.loop_detection = LoopDetectionMode::Interactive;
    let mut runner = GameRunner::from_state(state);
    let mut named_before = play_trace_view(runner.state()).map_or(0, |view| view.named.len());
    let mut commit = runner
        .cast(SPROUT)
        .accept_optional()
        .convoke_with(&[FODDER])
        .commit();
    let (mut quiet_with_trigger_on_top, mut quiet_with_spell_on_top) = (false, false);
    for _ in 0..BEAT_CAP {
        let state = commit.state();
        let named = play_trace_view(state).map_or(0, |view| view.named.len());
        match &state.waiting_for {
            WaitingFor::LoopShortcut { .. } => break,
            WaitingFor::Priority { .. } if state.stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                match state.stack.back().map(|e| &e.kind) {
                    Some(StackEntryKind::TriggeredAbility { .. }) => {
                        quiet_with_trigger_on_top = true;
                    }
                    Some(StackEntryKind::Spell { .. }) => quiet_with_spell_on_top = true,
                    _ => {}
                }
                assert_eq!(
                    named, named_before,
                    "nothing is named with the stack non-empty"
                );
                named_before = named;
                commit.act(GameAction::PassPriority).expect("pass");
            }
            _ => {
                let action = legal_actions(state)
                    .into_iter()
                    .find(|a| !matches!(a, GameAction::PassPriority))
                    .expect("an answer");
                commit.act(action).expect("answer");
            }
        }
    }
    let state = commit.state();
    assert!(
        quiet_with_trigger_on_top && quiet_with_spell_on_top,
        "reach: windows with Sprout Swarm and with Lumaret's trigger on top"
    );
    assert!(is_offer(state), "reach: the base offers");
    assert!(
        names_the_period(
            state,
            &[PeriodStep::Cast(state.objects[&SPROUT].card_id)],
            false
        ),
        "the base's period is named at its offer"
    );
}

/// The spans named at the current window, by the play each starts at.
fn window_starts(view: &PlayTraceView) -> Vec<usize> {
    view.named
        .iter()
        .filter(|span| span.end == view.entries.len())
        .map(|span| plays(view, span)[0])
        .collect()
}

#[test]
fn play_trace_names_the_base_window_population_in_last_occurrence_order() {
    let Some(db) = shared_card_db() else { return };
    let green = chooses_color(ManaType::Green);
    for retap in [false, true] {
        let (mut runner, bears, extra) = gond_board(true, db);
        let (elves, mobilize) = extra.expect("Llanowar Elves and Mobilize");
        let (tap_elves, make_elf) = (
            ability(runner.state(), elves, true),
            ability(runner.state(), bears, false),
        );
        activate(&mut runner, elves, tap_elves);
        settle(&mut runner, &green);
        cast(&mut runner, mobilize, vec![], CastPaymentMode::Auto);
        settle(&mut runner, &|_| 0);
        activate(&mut runner, bears, make_elf);
        if retap {
            // Llanowar Elves is tapped again while Intruder Alarm's trigger is on top, so its
            // last occurrence follows the Bears' though its first precedes it.
            while !matches!(
                runner.state().stack.back().map(|e| &e.kind),
                Some(StackEntryKind::TriggeredAbility { .. })
            ) {
                act(&mut runner, GameAction::PassPriority);
            }
            assert!(
                !runner.state().objects[&elves].tapped,
                "reach: Mobilize untapped Llanowar Elves"
            );
            activate(&mut runner, elves, tap_elves);
        }
        settle(&mut runner, &green);
        let view = trace_of(runner.state());
        let (bears_node, elves_node) = (
            play_node(&view, activates(bears)),
            play_node(&view, activates(elves)),
        );
        let expected = if retap {
            [bears_node, elves_node]
        } else {
            [elves_node, bears_node]
        };
        assert_eq!(
            window_starts(&view),
            expected,
            "retap {retap}: the window's spans in the order their plays were last made"
        );
    }
}

/// The trigger-wide provenance of a stack ability, for before/after comparison.
fn provenance(ability: &engine::types::ability::ResolvedAbility) -> String {
    format!(
        "{:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?}",
        ability.trigger_definition_ref,
        ability.trigger_source,
        ability.source_incarnation,
        ability.original_controller,
        ability.controller,
        ability.may_trigger_origin,
        ability.scoped_player,
        ability.context.source_transformation_count,
    )
}

/// Every node of the chain carries the root's definition reference.
fn chain_keeps_ref(ability: &engine::types::ability::ResolvedAbility) -> bool {
    let root = &ability.trigger_definition_ref;
    let mut node = Some(ability);
    while let Some(current) = node {
        if &current.trigger_definition_ref != root {
            return false;
        }
        node = current.sub_ability.as_deref();
    }
    true
}

fn top_trigger(
    state: &GameState,
    source: ObjectId,
) -> Option<engine::types::ability::ResolvedAbility> {
    match state.stack.last().map(|entry| &entry.kind) {
        Some(StackEntryKind::TriggeredAbility {
            ability, source_id, ..
        }) if *source_id == source => Some(ability.as_ref().clone()),
        _ => None,
    }
}

/// Answers prompts until `source`'s trigger stands on the stack at priority, taking the
/// first mode; returns the trigger's ability when its mode was asked for and at priority.
fn drive_modal_trigger(
    runner: &mut GameRunner,
    source: impl Fn(&GameState) -> Option<ObjectId>,
) -> (
    Option<engine::types::ability::ResolvedAbility>,
    engine::types::ability::ResolvedAbility,
) {
    let mut at_mode_choice = None;
    for _ in 0..40 {
        let state = runner.state();
        let trigger = source(state).and_then(|id| top_trigger(state, id));
        match &state.waiting_for {
            WaitingFor::Priority { .. } if trigger.is_some() => {
                return (at_mode_choice, trigger.expect("checked"));
            }
            WaitingFor::Priority { .. } => act(runner, GameAction::PassPriority),
            WaitingFor::AbilityModeChoice { .. } => {
                at_mode_choice = trigger;
                act(runner, GameAction::SelectModes { indices: vec![0] });
            }
            _ => {
                runner
                    .choose_first_legal_target()
                    .expect("choose the first legal target");
            }
        }
    }
    panic!("the modal trigger never stood on the stack at priority");
}

/// CR 603.3c: a modal trigger's mode choice is part of putting that ability on the
/// stack, so the chosen modes keep the trigger's identity (Deceiver Exarch, "When this
/// creature enters, choose one — • Untap target permanent you control. • Tap target
/// permanent an opponent controls.", on the card and on a Kiki-Jiki token copy).
#[test]
fn modal_trigger_keeps_its_provenance_through_mode_choice() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kiki = scenario.add_real_card(P0, "Kiki-Jiki, Mirror Breaker", Zone::Battlefield, db);
    let exarch = scenario.add_real_card(P0, "Deceiver Exarch", Zone::Hand, db);
    for _ in 0..3 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    scenario.add_real_card(P1, "Mountain", Zone::Battlefield, db);
    for seat in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(seat, "Mountain", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();

    cast(&mut runner, exarch, vec![], CastPaymentMode::Auto);
    let (asked, card) = drive_modal_trigger(&mut runner, |_| Some(exarch));
    let asked = asked.expect("the card's trigger asked for its mode");
    assert!(
        card.trigger_definition_ref.is_some(),
        "the card's trigger keeps its definition reference"
    );
    assert_eq!(provenance(&card), provenance(&asked), "the card's trigger");
    assert!(chain_keeps_ref(&card));
    settle(&mut runner, &|_| 0);

    let index = ability(runner.state(), kiki, false);
    activate(&mut runner, kiki, index);
    let (asked, copy) = drive_modal_trigger(&mut runner, |state| {
        state
            .battlefield
            .iter()
            .copied()
            .find(|id| *id != exarch && state.objects[id].name == "Deceiver Exarch")
    });
    let asked = asked.expect("the copy's trigger asked for its mode");
    assert!(
        copy.trigger_definition_ref.is_some(),
        "the copy's trigger keeps its definition reference"
    );
    assert_eq!(provenance(&copy), provenance(&asked), "the copy's trigger");
    assert!(chain_keeps_ref(&copy));
}

/// CR 603.3c + CR 700.2b: a mode the game picks at random keeps the trigger's identity
/// too (Summon: Magus Sisters, "I, II, III — Choose one at random —").
#[test]
fn random_modal_trigger_keeps_its_provenance() {
    const MAGUS_SISTERS: &str = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)\nI, II, III \u{2014} Choose one at random \u{2014}\n\u{2022} Combine Powers! \u{2014} Put three +1/+1 counters on target creature.\n\u{2022} Defense! \u{2014} Put a shield counter on target creature. You gain 3 life.\n\u{2022} Fight! \u{2014} This creature fights up to one target creature an opponent controls.\nHaste";
    let mut scenario = GameScenario::new_n_player(2, 0);
    scenario.at_phase(Phase::PreCombatMain);
    let saga = scenario
        .add_creature(P0, "Summon: Magus Sisters", 5, 5)
        .as_enchantment()
        .as_creature()
        .with_subtypes(vec!["Saga", "Faerie"])
        .from_oracle_text(MAGUS_SISTERS)
        .id();
    scenario.add_creature(P0, "Grizzly Bears", 2, 2);
    scenario.add_creature(P1, "Hill Giant", 3, 3);
    scenario.with_library_top(P0, &["Plains"; 10]);
    scenario.with_library_top(P1, &["Plains"; 10]);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.turn_number = 2;
        state.active_player = P0;
        state.phase = Phase::Upkeep;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
    }
    runner.advance_to_phase(Phase::PreCombatMain);

    let (asked, chapter) = drive_modal_trigger(&mut runner, |_| Some(saga));
    assert!(asked.is_none(), "reach: the game chose the mode");
    assert!(
        !chapter.selected_mode_labels.is_empty(),
        "reach: a mode was chosen"
    );
    let definition_ref = chapter
        .trigger_definition_ref
        .as_ref()
        .expect("the chapter keeps its definition reference");
    assert_eq!(definition_ref.source.object_id, saga);
    assert!(chapter.trigger_source.is_some());
    assert!(chain_keeps_ref(&chapter));
}

// ---------------------------------------------------------------------------------------------
// CR 734.1 — a reversed play leaves the trace with its reversal
// ---------------------------------------------------------------------------------------------

/// Grizzly Bears in P0's hand and two Forests, sampled interactively.
fn bears_board(db: &CardDatabase) -> (GameRunner, ObjectId, [ObjectId; 2]) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let forests = [
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db),
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db),
    ];
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    (runner, bears, forests)
}

/// Taps `land` for mana through the selection the engine authors for it at this prompt.
fn tap_for_mana(runner: &mut GameRunner, land: ObjectId) {
    let (_, _, grouped) = engine::ai_support::legal_actions_full(runner.state());
    let tap = grouped
        .get(&land)
        .into_iter()
        .flatten()
        .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
        .cloned()
        .expect("the engine authors the land's mana selection");
    act(runner, tap);
}

fn cancel(runner: &mut GameRunner, bears: ObjectId) {
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach: the cast is in progress"
    );
    act(runner, GameAction::CancelCast);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0)
            && runner.state().objects[&bears].zone == Zone::Hand,
        "reach: the cancelled card is back in hand at priority"
    );
}

#[test]
fn play_trace_drops_a_cancelled_cast() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bears, _) = bears_board(db);
    for _ in 0..2 {
        cast(&mut runner, bears, vec![], CastPaymentMode::Manual);
        cancel(&mut runner, bears);
    }
    let view = trace_of(runner.state());
    assert_eq!(
        view.entries,
        [],
        "neither the cancelled casts nor their cancels"
    );
    assert_eq!(view.named, [], "nothing is named from a reversed play");

    cast(&mut runner, bears, vec![], CastPaymentMode::Auto);
    assert!(
        runner.state().stack.iter().any(|entry| entry.id == bears),
        "reach: the cast completed"
    );
    let view = trace_of(runner.state());
    assert_eq!(
        entry_steps(&view, 0..view.entries.len()),
        [Step::Play(play_node(&view, casts(bears)))],
        "a completed cast after cancelled ones is one play"
    );
}

#[test]
fn play_trace_keeps_the_mana_ability_a_cancelled_cast_did_not_reverse() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, bears, [forest, _]) = bears_board(db);
    cast(&mut runner, bears, vec![], CastPaymentMode::Manual);
    tap_for_mana(&mut runner, forest);
    cancel(&mut runner, bears);
    assert!(
        runner.state().objects[&forest].tapped,
        "reach: the cancel left the Forest's mana ability standing"
    );
    let view = trace_of(runner.state());
    assert!(
        matches!(
            view.entries.as_slice(),
            [TraceEntry { kind: EntryKind::Play { locus: PlayLocus::Mana(source, _), .. }, .. }]
                if *source == forest
        ),
        "only the Forest's mana ability stays: {:?}",
        view.entries
    );
}

#[test]
fn play_trace_drops_an_untapped_lands_mana_ability() {
    let Some(db) = shared_card_db() else { return };
    let (mut runner, _, [first, second]) = bears_board(db);
    tap_for_mana(&mut runner, first);
    tap_for_mana(&mut runner, second);
    act(
        &mut runner,
        GameAction::UntapLandForMana { object_id: first },
    );
    assert!(
        !runner.state().objects[&first].tapped && runner.state().objects[&second].tapped,
        "reach: only the first Forest was untapped"
    );
    let view = trace_of(runner.state());
    assert!(
        matches!(
            view.entries.as_slice(),
            [TraceEntry { kind: EntryKind::Play { locus: PlayLocus::Mana(source, _), .. }, .. }]
                if *source == second
        ),
        "the later tap stays, the reversed one and its untap leave: {:?}",
        view.entries
    );

    act(
        &mut runner,
        GameAction::UntapLandForMana { object_id: second },
    );
    assert!(
        !runner.state().objects[&second].tapped,
        "reach: the second Forest was untapped"
    );
    let view = trace_of(runner.state());
    assert_eq!(view.entries, [], "every tap was reversed");
    assert_eq!(view.named, [], "nothing is named from a reversed play");
}

#[test]
fn play_trace_keeps_what_stood_before_a_cancelled_resolution_cast() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let conduit = scenario.add_real_card(P0, "Conduit of Worlds", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let index = ability(runner.state(), conduit, false);
    activate(&mut runner, conduit, index);
    act(&mut runner, GameAction::PassPriority);
    act(&mut runner, GameAction::PassPriority);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::CastOffer { .. }),
        "reach: the resolved ability offers the cast"
    );
    act(
        &mut runner,
        GameAction::GraveyardPaidCastChoice {
            choice: CastChoice::Cast,
        },
    );
    tap_for_mana(&mut runner, forest);
    act(&mut runner, GameAction::CancelCast);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0)
            && runner.state().objects[&bears].zone == Zone::Graveyard
            && runner.state().objects[&forest].tapped,
        "reach: the cast is cancelled and the Forest's mana ability stands"
    );
    let view = trace_of(runner.state());
    let tap = play_node(&view, |action| {
        matches!(action, GameAction::TapLandForMana { .. })
    });
    assert_eq!(
        entry_steps(&view, 0..view.entries.len()),
        [
            Step::Play(play_node(&view, activates(conduit))),
            Step::Answer(P0, "PassPriority"),
            Step::Answer(P1, "PassPriority"),
            Step::Play(tap),
        ],
        "the passes that resolved the ability stand; the cast's own answer does not"
    );
}

#[test]
fn play_trace_drops_a_cancelled_activation() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let cankerbloom = scenario.add_real_card(P0, "Cankerbloom", Zone::Battlefield, db);
    let copter = scenario.add_real_card(P0, "Smuggler's Copter", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;

    let index = ability(runner.state(), cankerbloom, false);
    activate(&mut runner, cankerbloom, index);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::AbilityModeChoice { .. }
        ),
        "reach: the activation waits on its mode"
    );
    act(&mut runner, GameAction::CancelCast);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach: the activation is cancelled"
    );
    assert_eq!(
        trace_of(runner.state()).entries,
        [],
        "a cancelled activation"
    );

    act(
        &mut runner,
        GameAction::CrewVehicle {
            vehicle_id: copter,
            creature_ids: vec![],
        },
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::CrewVehicle { .. }),
        "reach: crew waits on its creatures"
    );
    act(&mut runner, GameAction::CancelCast);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach: the crew activation is cancelled"
    );
    assert_eq!(trace_of(runner.state()).entries, [], "a cancelled crew");
}

#[test]
fn play_trace_keeps_a_mana_abilitys_choice_through_a_cancel() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Ashnod's Altar", Zone::Battlefield, db);
    let fodder = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    cast(&mut runner, bears, vec![], CastPaymentMode::Manual);
    let index = ability(runner.state(), altar, true);
    activate(&mut runner, altar, index);
    act(
        &mut runner,
        GameAction::SelectCards {
            cards: vec![fodder],
        },
    );
    cancel(&mut runner, bears);
    assert_eq!(
        runner.state().objects[&fodder].zone,
        Zone::Graveyard,
        "reach: the Altar's sacrifice stands"
    );
    let view = trace_of(runner.state());
    assert_eq!(
        entry_steps(&view, 0..view.entries.len()),
        [
            Step::Play(play_node(&view, activates(altar))),
            Step::Answer(P0, "SelectCards"),
        ],
        "the mana ability and its sacrifice choice stand"
    );
}

#[test]
fn play_trace_drops_a_cancelled_spend_after_an_untapped_lands_mana_ability() {
    let Some(db) = shared_card_db() else { return };
    for untap_first in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
        let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
        let mut runner = scenario.build();
        runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
        let index = ability(runner.state(), elves, true);
        activate(&mut runner, elves, index);
        cast(&mut runner, bears, vec![], CastPaymentMode::Manual);
        if untap_first {
            tap_for_mana(&mut runner, forest);
            act(
                &mut runner,
                GameAction::UntapLandForMana { object_id: forest },
            );
            assert!(
                !runner.state().objects[&forest].tapped,
                "reach: the Forest was untapped"
            );
        }
        let pip_id = runner.state().players[0]
            .mana_pool
            .units()
            .next()
            .expect("reach: the Elves' mana is in the pool")
            .pip_id;
        act(&mut runner, GameAction::SpendPoolMana { pip_id });
        let view = trace_of(runner.state());
        assert!(
            view.entries.len() >= 2,
            "reach: the spend was recorded: {:?}",
            view.entries
        );
        cancel(&mut runner, bears);
        let view = trace_of(runner.state());
        assert_eq!(
            entry_steps(&view, 0..view.entries.len()),
            [Step::Play(play_node(&view, activates(elves)))],
            "only the Elves' mana ability stands (untap first: {untap_first})"
        );
    }
}

/// One trace entry as the inner-cancel rows compare it: a play by the object and ability it
/// names, an answer by its action.
#[derive(Debug, PartialEq)]
enum Made {
    Play(PlayLocus),
    Answer(&'static str),
    Remembered,
    Resolution,
}

fn mana(source: ObjectId, index: usize) -> Made {
    Made::Play(PlayLocus::Mana(source, Some(index)))
}

/// The prompt, the mana ability whose payment window stands, and the trace, compared together.
fn standing(state: &GameState) -> (&'static str, Option<ObjectId>, Vec<Made>) {
    let window = match &state.waiting_for {
        WaitingFor::ManaAbilityManaPayment {
            pending_mana_ability,
            ..
        } => Some(pending_mana_ability.source_id),
        _ => None,
    };
    let made = trace_of(state)
        .entries
        .iter()
        .map(|entry| match &entry.kind {
            EntryKind::Play { locus, .. } => Made::Play(*locus),
            EntryKind::Answer { action, .. } => Made::Answer(action.into()),
            EntryKind::Remembered { .. } => Made::Remembered,
            EntryKind::Resolution { .. } => Made::Resolution,
        })
        .collect();
    (state.waiting_for.variant_name(), window, made)
}

const WINDOW: &str = "ManaAbilityManaPayment";

fn mana_alone(cost: &AbilityCost) -> bool {
    matches!(cost, AbilityCost::Mana { .. })
}

struct PrismiteCast {
    runner: GameRunner,
    bears: ObjectId,
    forest: ObjectId,
    prismite: ObjectId,
    /// Prismite's "{2}: Add one mana of any color."
    costed: usize,
}

/// Grizzly Bears in hand; Forest, Grand Architect and Prismite on the battlefield. Grand Architect
/// can tap itself for mana, so Prismite's {2} opens a payment window.
fn prismite_cast_board(db: &CardDatabase) -> PrismiteCast {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Grand Architect", Zone::Battlefield, db);
    let prismite = scenario.add_real_card(P0, "Prismite", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let costed = ability(runner.state(), prismite, true);
    PrismiteCast {
        runner,
        bears,
        forest,
        prismite,
        costed,
    }
}

fn on_stack(state: &GameState, object: ObjectId) -> bool {
    state.stack.iter().any(|entry| entry.id == object)
}

#[test]
fn play_trace_keeps_the_outer_cast_when_an_inner_mana_payment_is_cancelled() {
    let Some(db) = shared_card_db() else { return };
    let PrismiteCast {
        mut runner,
        bears,
        forest,
        prismite,
        costed,
    } = prismite_cast_board(db);
    let cast_of_bears = || Made::Play(PlayLocus::Cast(bears));
    let forest_tap = ability(runner.state(), forest, true);
    cast(&mut runner, bears, vec![], CastPaymentMode::Manual);
    activate(&mut runner, prismite, costed);
    assert_eq!(
        runner.state().waiting_for.variant_name(),
        WINDOW,
        "reach: Prismite's {{2}} opens its payment window"
    );
    tap_for_mana(&mut runner, forest);
    assert_eq!(
        standing(runner.state()),
        (
            WINDOW,
            Some(prismite),
            vec![
                cast_of_bears(),
                mana(prismite, costed),
                mana(forest, forest_tap)
            ]
        ),
        "reach: the Forest was tapped inside Prismite's window"
    );

    act(&mut runner, GameAction::CancelCast);
    assert!(
        on_stack(runner.state(), bears),
        "the cast is still in progress"
    );
    assert_eq!(
        standing(runner.state()),
        (
            "ManaPayment",
            None,
            vec![cast_of_bears(), mana(forest, forest_tap)]
        )
    );

    cancel(&mut runner, bears);
    assert_eq!(
        standing(runner.state()),
        ("Priority", None, vec![mana(forest, forest_tap)])
    );
}

/// Skyshroud Elf: "{T}: Add {G}." and "{1}: Add {R} or {W}."
#[test]
fn play_trace_drops_only_the_cancelled_one_of_two_nested_mana_activations() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let prismite = scenario.add_real_card(P0, "Prismite", Zone::Battlefield, db);
    let elf = scenario.add_real_card(P0, "Skyshroud Elf", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let outer = ability(runner.state(), prismite, true);
    let inner = mana_ability_costing(runner.state(), elf, mana_alone);
    activate(&mut runner, prismite, outer);
    activate(&mut runner, elf, inner);
    assert_eq!(
        standing(runner.state()),
        (
            WINDOW,
            Some(elf),
            vec![mana(prismite, outer), mana(elf, inner)]
        ),
        "reach: the Elf's window stands inside Prismite's"
    );

    act(&mut runner, GameAction::CancelCast);
    assert_eq!(
        standing(runner.state()),
        (WINDOW, Some(prismite), vec![mana(prismite, outer)])
    );

    act(&mut runner, GameAction::CancelCast);
    assert_eq!(standing(runner.state()), ("Priority", None, vec![]));
}

/// Calciform Pools: "{1}, Remove X storage counters from this land: Add X mana in any combination
/// of {W} and/or {U}." Its announced X is the activation's own answer.
#[test]
fn play_trace_drops_a_cancelled_mana_activations_own_answers() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let pools = scenario.add_real_card(P0, "Calciform Pools", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    {
        let pools = runner.state_mut().objects.get_mut(&pools).unwrap();
        pools.tapped = true;
        pools
            .counters_mut(Reader::Outside)
            .insert(CounterType::Generic("storage".to_string()), 2);
    }
    let storage = mana_ability_costing(runner.state(), pools, |cost| {
        matches!(cost, AbilityCost::Composite { .. })
    });
    let cast_of_bears = || Made::Play(PlayLocus::Cast(bears));
    cast(&mut runner, bears, vec![], CastPaymentMode::Manual);
    activate(&mut runner, pools, storage);
    act(&mut runner, GameAction::SubmitPayAmount { amount: 1 });
    assert_eq!(
        standing(runner.state()),
        (
            WINDOW,
            Some(pools),
            vec![
                cast_of_bears(),
                mana(pools, storage),
                Made::Answer("SubmitPayAmount")
            ]
        ),
        "reach: the Pools' window stands with its X announced"
    );

    act(&mut runner, GameAction::CancelCast);
    assert!(
        on_stack(runner.state(), bears),
        "the cast is still in progress"
    );
    assert_eq!(
        standing(runner.state()),
        ("ManaPayment", None, vec![cast_of_bears()])
    );
}

/// Grand Architect: "Tap an untapped blue creature you control: Add {C}{C}. Spend this mana only
/// to cast artifact spells or activate abilities of artifacts."
#[test]
fn play_trace_keeps_the_outer_activation_when_a_second_prismites_payment_is_cancelled() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let architect = scenario.add_real_card(P0, "Grand Architect", Zone::Battlefield, db);
    let first = scenario.add_real_card(P0, "Prismite", Zone::Battlefield, db);
    let second = scenario.add_real_card(P0, "Prismite", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let costed = ability(runner.state(), first, true);
    let tap_blue = ability(runner.state(), architect, true);
    activate(&mut runner, first, costed);
    assert_eq!(
        standing(runner.state()),
        (WINDOW, Some(first), vec![mana(first, costed)]),
        "reach: the first Prismite's window"
    );
    activate(&mut runner, second, costed);
    assert_eq!(
        standing(runner.state()),
        (
            WINDOW,
            Some(second),
            vec![mana(first, costed), mana(second, costed)]
        ),
        "reach: the second Prismite's window stands inside the first's"
    );

    act(&mut runner, GameAction::CancelCast);
    assert_eq!(
        standing(runner.state()),
        (WINDOW, Some(first), vec![mana(first, costed)])
    );

    activate(&mut runner, architect, tap_blue);
    act(
        &mut runner,
        GameAction::SelectCards {
            cards: vec![architect],
        },
    );
    act(
        &mut runner,
        GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Red),
            count: 1,
        },
    );
    assert!(
        runner.state().objects[&architect].tapped
            && runner.state().players[0].mana_pool.total() == 1,
        "the first Prismite's ability resolved on Grand Architect's mana"
    );
    assert_eq!(
        standing(runner.state()),
        (
            "Priority",
            None,
            vec![
                mana(first, costed),
                mana(architect, tap_blue),
                Made::Answer("SelectCards"),
                Made::Answer("ChooseManaColor"),
            ]
        )
    );
}

/// Whether the engine still tracks `land`'s tap as one P0 may take back.
fn tracked(state: &GameState, land: ObjectId) -> bool {
    state
        .lands_tapped_for_mana
        .get(&P0)
        .is_some_and(|lands| lands.contains(&land))
}

/// CR 602.2b + CR 605.3b: withdrawing Prismite's activation at its payment window ends neither
/// the cast it was paying for nor the Forest's resolved mana ability.
#[test]
fn an_inner_cancel_keeps_the_outer_plays_tapped_land_untappable() {
    let Some(db) = shared_card_db() else { return };
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Line {
        TappedForTheCast,
        TappedInsideTheWindow,
        NoCast,
    }
    for line in [
        Line::TappedForTheCast,
        Line::TappedInsideTheWindow,
        Line::NoCast,
    ] {
        let PrismiteCast {
            mut runner,
            bears,
            forest,
            prismite,
            costed,
        } = prismite_cast_board(db);
        let casting = line != Line::NoCast;
        if casting {
            cast(&mut runner, bears, vec![], CastPaymentMode::Manual);
        }
        if line != Line::TappedInsideTheWindow {
            tap_for_mana(&mut runner, forest);
        }
        activate(&mut runner, prismite, costed);
        if line == Line::TappedInsideTheWindow {
            tap_for_mana(&mut runner, forest);
        }
        let state = runner.state();
        assert!(
            state.waiting_for.variant_name() == WINDOW
                && state.objects[&forest].tapped
                && tracked(state, forest),
            "reach ({line:?}): Prismite's window stands over a tracked Forest tap: {:?}",
            state.waiting_for
        );

        act(&mut runner, GameAction::CancelCast);
        let state = runner.state();
        assert_eq!(
            (state.waiting_for.variant_name(), on_stack(state, bears)),
            (if casting { "ManaPayment" } else { "Priority" }, casting),
            "reach ({line:?}): only Prismite's activation was withdrawn"
        );

        let mut outer_cancelled = GameRunner::from_state(state.clone());
        act(
            &mut runner,
            GameAction::UntapLandForMana { object_id: forest },
        );
        let state = runner.state();
        assert!(
            !state.objects[&forest].tapped && state.players[0].mana_pool.total() == 0,
            "{line:?}: the Forest's tap was taken back"
        );
        assert_eq!(on_stack(state, bears), casting, "{line:?}");

        // Cancelling the cast itself still ends the window in which its taps can be taken back.
        if casting {
            cancel(&mut outer_cancelled, bears);
            assert!(
                outer_cancelled
                    .act(GameAction::UntapLandForMana { object_id: forest })
                    .is_err(),
                "{line:?}"
            );
        }
    }
}

/// Marvin, Murderous Mimic: "Marvin has all activated abilities of creatures you control that
/// don't have the same name as this creature." With Skyshroud Elf and Prismite it has "{T}: Add
/// {G}." and "{2}: Add one mana of any color.": two mana abilities of one object, one resolved
/// and one withdrawn.
#[test]
fn play_trace_keeps_a_completed_ability_of_the_cancelled_abilitys_own_object() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let elf = scenario.add_real_card(P0, "Skyshroud Elf", Zone::Battlefield, db);
    let prismite = scenario.add_real_card(P0, "Prismite", Zone::Battlefield, db);
    let marvin = scenario.add_real_card(P0, "Marvin, Murderous Mimic", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    runner.state_mut().objects.get_mut(&elf).unwrap().tapped = true;
    engine::game::layers::evaluate_layers(runner.state_mut());
    let state = runner.state();
    let prismites = state.objects[&prismite].abilities[ability(state, prismite, true)]
        .cost
        .clone();
    let costed = mana_ability_costing(state, marvin, |cost| Some(cost) == prismites.as_ref());
    let tap = mana_ability_costing(state, marvin, |cost| *cost == AbilityCost::Tap);
    activate(&mut runner, marvin, costed);
    assert_eq!(
        standing(runner.state()),
        (WINDOW, Some(marvin), vec![mana(marvin, costed)]),
        "reach: Marvin's {{2}} opens its payment window"
    );
    activate(&mut runner, marvin, tap);
    let green = |state: &GameState| state.players[0].mana_pool.count_color(ManaType::Green);
    assert_eq!(
        (standing(runner.state()), green(runner.state())),
        (
            (
                WINDOW,
                Some(marvin),
                vec![mana(marvin, costed), mana(marvin, tap)]
            ),
            1
        ),
        "reach: Marvin's {{T}} resolved inside its own {{2}} window"
    );

    act(&mut runner, GameAction::CancelCast);
    assert_eq!(
        (standing(runner.state()), green(runner.state())),
        (("Priority", None, vec![mana(marvin, tap)]), 1)
    );
}

#[test]
fn play_trace_names_a_trigger_repeated_across_land_drops() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Scute Swarm", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Exploration", Zone::Battlefield, db);
    let forests = [
        scenario.add_real_card(P0, "Forest", Zone::Hand, db),
        scenario.add_real_card(P0, "Forest", Zone::Hand, db),
    ];
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    for forest in forests {
        let card_id = runner.state().objects[&forest].card_id;
        act(
            &mut runner,
            GameAction::PlayLand {
                object_id: forest,
                card_id,
            },
        );
        act(&mut runner, GameAction::PassPriority);
        act(&mut runner, GameAction::PassPriority);
    }
    let view = trace_of(runner.state());
    let resolved: Vec<usize> = view
        .entries
        .iter()
        .filter_map(|entry| match entry.kind {
            EntryKind::Resolution { node } => Some(node),
            _ => None,
        })
        .collect();
    assert!(
        runner.state().stack.is_empty()
            && forests
                .iter()
                .all(|forest| runner.state().objects[forest].zone == Zone::Battlefield)
            && resolved.len() == 2
            && resolved[0] == resolved[1],
        "reach: both land drops resolved the landfall trigger: {:?}",
        view.entries
    );
    let span = view
        .named
        .iter()
        .find(|span| span.cause == NamingCause::Repeat)
        .expect("the trigger repeated with a land drop between");
    assert_eq!(
        steps(&view, span),
        [
            Step::Resolve(resolved[0]),
            Step::Answer(P0, "PlayLand"),
            Step::Answer(P0, "PassPriority"),
            Step::Answer(P1, "PassPriority"),
        ]
    );
}

/// CR 733.2a + CR 603.3d + CR 601.2c: the recorded Niv-Mizzet loop at a multiplayer table. Each
/// repetition the Firemind's draw triggers both Niv-Mizzets' "deals 1 damage to any target" and
/// Curiosity's "may draw" on the Firemind's ping at an opponent.
mod recorded_niv_table {
    use super::*;
    use engine::analysis::decision_template::{
        AnnouncementSubject, DecisionPointKind, DecisionSlot, DecisionTemplate, IterationCount,
        PinnedDecision, Ranking, ReplayMode, TargetPin, TargetSchedule,
    };
    use engine::analysis::loop_check::ShortcutResponse;
    use engine::types::events::GameEvent;

    const P2: PlayerId = PlayerId(2);
    const P3: PlayerId = PlayerId(3);
    const TABLE: [i32; 4] = [20, 32, 25, 25];

    /// The table at `lives`, P0's Firemind enchanted by Curiosity (stored "may" accepted) beside
    /// Parun and `extras`, `islands_in_hand` Islands in P0's hand, and P3 controlling Leyline of
    /// Sanctity when `leyline`.
    fn table(
        lives: &[i32],
        extras: &[&str],
        islands_in_hand: usize,
        leyline: bool,
        db: &CardDatabase,
    ) -> (GameRunner, ObjectId) {
        let mut scenario = GameScenario::new_n_player(lives.len() as u8, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let firemind =
            scenario.add_real_card(P0, "Niv-Mizzet, the Firemind", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Niv-Mizzet, Parun", Zone::Battlefield, db);
        for name in extras {
            scenario.add_real_card(P0, name, Zone::Battlefield, db);
        }
        for _ in 0..islands_in_hand {
            scenario.add_real_card(P0, "Island", Zone::Hand, db);
        }
        for seat in 0..lives.len() {
            for _ in 0..60 {
                scenario.add_real_card(PlayerId(seat as u8), "Island", Zone::Library, db);
            }
        }
        let mut runner = scenario.build();
        let state = runner.state_mut();
        state.loop_detection = LoopDetectionMode::Interactive;
        for (seat, life) in lives.iter().enumerate() {
            state.players[seat].life = *life;
        }
        if leyline {
            place(state, P3, "Leyline of Sanctity", db);
        }
        let curiosity = place(state, P0, "Curiosity", db);
        attach_to(state, curiosity, firemind);
        let printed_ref = state.objects[&curiosity]
            .printed_ref
            .clone()
            .expect("a printed card");
        state.set_may_trigger_auto_choice_selector(
            MayTriggerAutoChoiceSelector::SameCard {
                player: P0,
                printed_ref,
                printed_occurrence: 0,
            },
            AutoMayChoice::Accept,
        );
        (runner, firemind)
    }

    /// Activates the Firemind and plays each ping at P1 until the loop is offered.
    fn offered(lives: &[i32], extras: &[&str], hand: usize, leyline: bool) -> Option<GameRunner> {
        let db = shared_card_db()?;
        let (mut runner, firemind) = table(lives, extras, hand, leyline, db);
        let index = ability(runner.state(), firemind, false);
        activate(&mut runner, firemind, index);
        for _ in 0..BEAT_CAP {
            match &runner.state().waiting_for {
                WaitingFor::LoopShortcut { .. } => return Some(runner),
                WaitingFor::Priority { .. } => act(&mut runner, GameAction::PassPriority),
                _ => answer(&mut runner, &pings_p1),
            }
        }
        panic!("reach: the loop is offered within the beat budget");
    }

    fn lives(state: &GameState) -> Vec<i32> {
        state.players.iter().map(|p| p.life).collect()
    }

    fn offer_count(state: &GameState) -> IterationCount {
        let WaitingFor::LoopShortcut { schema, .. } = &state.waiting_for else {
            panic!("an offer, got {:?}", state.waiting_for);
        };
        schema.iteration_count.clone()
    }

    fn suggestion(state: &GameState) -> DecisionTemplate {
        let WaitingFor::LoopShortcut {
            schema,
            declaration,
            ..
        } = &state.waiting_for
        else {
            panic!("an offer");
        };
        schema
            .suggestion(declaration.as_ref())
            .cloned()
            .expect("the offer publishes a declaration")
    }

    /// `declaration` with every announced target pinned at `seat` for `count` repetitions.
    fn every_ping_at(
        declaration: &DecisionTemplate,
        seat: PlayerId,
        count: u32,
    ) -> DecisionTemplate {
        let mut declared = declaration.clone();
        for decision in &mut declared.decisions {
            if let PinnedDecision::Targets { targets, .. } = decision {
                *targets = vec![TargetPin::Scheduled(TargetSchedule::Constant(
                    Ranking::one(AnnouncementSubject::Seat(seat)),
                ))];
            }
        }
        declared.replay = ReplayMode::Scheduled {
            count: IterationCount::Fixed(count),
        };
        declared
    }

    /// Declares `template` at `count`, every opponent accepts, and returns the repetitions the
    /// take committed.
    fn take(runner: &mut GameRunner, count: u32, template: DecisionTemplate) -> usize {
        act(
            runner,
            GameAction::DeclareShortcut {
                count: IterationCount::Fixed(count),
                template: Some(template),
            },
        );
        let mut events = Vec::new();
        while matches!(
            runner.state().waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ) {
            let applied = runner
                .act(GameAction::RespondToShortcut {
                    response: ShortcutResponse::Accept,
                })
                .expect("accept");
            events.extend(applied.events);
        }
        last_repetition(&events)
    }

    /// The last committed repetition: the record keeps only the first and last markers.
    fn last_repetition(events: &[GameEvent]) -> usize {
        events
            .iter()
            .filter_map(|event| match event {
                GameEvent::ShortcutRepetition { repetition, .. } => Some(*repetition as usize),
                _ => None,
            })
            .max()
            .unwrap_or(0)
    }

    /// The seats `declared` names at `slot` over `count` repetitions: one flat seat for a fixed
    /// pin, else each `Piecewise` segment's seat with the repetitions it covers.
    fn stated_seats(
        declared: &DecisionTemplate,
        slot: &DecisionSlot,
        count: u32,
    ) -> Vec<(PlayerId, Option<u32>)> {
        let seat_of = |ranking: &Ranking| match ranking.head() {
            AnnouncementSubject::Seat(seat) => *seat,
            AnnouncementSubject::Object(_) => panic!("a seat"),
        };
        let pins = declared
            .decisions
            .iter()
            .find_map(|decision| match decision {
                PinnedDecision::Targets { slot: at, targets } if at == slot => Some(targets),
                _ => None,
            })
            .expect("the declaration pins every published point");
        match pins.as_slice() {
            [TargetPin::Player(seat)] => vec![(*seat, None)],
            [TargetPin::Scheduled(TargetSchedule::Constant(ranking))] => {
                vec![(seat_of(ranking), None)]
            }
            [TargetPin::Scheduled(TargetSchedule::Piecewise(segments))] => segments
                .iter()
                .enumerate()
                .filter_map(|(k, (start, ranking))| {
                    let end = segments.get(k + 1).map_or(count, |(next, _)| *next);
                    let amount = count.min(end).saturating_sub(*start);
                    (amount > 0).then(|| (seat_of(ranking), Some(amount)))
                })
                .collect(),
            other => panic!("an unstated pin {other:?}"),
        }
    }

    fn won_by_p0(state: &GameState) -> bool {
        matches!(
            state.waiting_for,
            WaitingFor::GameOver {
                winner: Some(P0),
                ..
            }
        )
    }

    /// CR 733.2a + CR 120.3a + CR 104.2a: the suggestion is performed before it is published, so
    /// the offer states the count it reaches — every opponent's life over two pings a repetition —
    /// and its take ends the game; the own declaration, performed alike, reaches 15, the repetition
    /// its seat leaves in (CR 800.4a).
    #[test]
    fn a_recorded_niv_table_offers_and_takes_what_its_suggestion_reaches() {
        let Some(mut runner) = offered(&TABLE, &[], 0, false) else {
            return;
        };
        let state = runner.state();
        assert_eq!(lives(state), [20, 29, 25, 25]);
        assert_eq!(offer_count(state), IterationCount::Fixed(40));
        let WaitingFor::LoopShortcut {
            predicted_winner,
            declaration,
            certificate,
            schema,
            ..
        } = &state.waiting_for
        else {
            unreachable!()
        };
        assert_eq!(*predicted_winner, Some(P0));
        assert_eq!(
            declaration.as_ref().map(|own| own.replay.clone()),
            Some(ReplayMode::Scheduled {
                count: IterationCount::Fixed(15)
            })
        );
        // CR 115.4: the published point is the "any target" announcement's own legal set, and
        // the proposer is never a charged victim.
        let targets: Vec<&Vec<TargetRef>> = schema
            .points
            .iter()
            .filter_map(|point| match &point.kind {
                DecisionPointKind::Targets { legal_targets, .. } => Some(legal_targets),
                _ => None,
            })
            .collect();
        assert_eq!(targets.len(), 2);
        for legal in targets {
            for seat in [P0, P1, P2, P3] {
                assert!(legal.contains(&TargetRef::Player(seat)), "{seat:?}");
            }
            assert!(legal.iter().any(|t| matches!(t, TargetRef::Object(_))));
        }
        let periodic = certificate
            .per_cycle
            .as_ref()
            .and_then(engine::analysis::resource::PeriodSignature::every_repetition)
            .expect("an every-repetition signature");
        assert_eq!(periodic.declarable_victims, [P1, P2, P3]);
        let declared = suggestion(state);
        assert_eq!(take(&mut runner, 40, declared), 40);
        assert!(
            won_by_p0(runner.state()),
            "{:?}",
            runner.state().waiting_for
        );
    }

    /// CR 733.2a + CR 120.3a + CR 104.2a: at two seats the suggestion reaches the lone
    /// opponent's 29 life over two pings a repetition, 15, and its take ends the game.
    #[test]
    fn a_two_seat_recorded_niv_table_offers_and_takes_fifteen() {
        let Some(mut runner) = offered(&[20, 32], &[], 0, false) else {
            return;
        };
        let state = runner.state();
        assert_eq!(lives(state), [20, 29]);
        assert_eq!(offer_count(state), IterationCount::Fixed(15));
        let declared = suggestion(state);
        assert_eq!(take(&mut runner, 15, declared), 15);
        assert!(
            won_by_p0(runner.state()),
            "{:?}",
            runner.state().waiting_for
        );
    }

    /// CR 702.11c + CR 104.2a: a hexproof seat is in no legal set, so the suggestion reaches the
    /// two targetable opponents' 29 + 25 life at two pings a repetition and its take ends with
    /// the hexproof seat still in the game.
    #[test]
    fn a_hexproof_seat_bounds_the_recorded_table_to_its_targetable_opponents() {
        let Some(mut runner) = offered(&TABLE, &[], 0, true) else {
            return;
        };
        let state = runner.state();
        assert_eq!(lives(state), [20, 29, 25, 25]);
        assert_eq!(offer_count(state), IterationCount::Fixed(27));
        let declared = suggestion(state);
        assert_eq!(take(&mut runner, 27, declared), 27);
        let state = runner.state();
        assert!(state.players[1].is_eliminated && state.players[2].is_eliminated);
        assert_eq!(
            (state.players[3].is_eliminated, state.players[3].life),
            (false, 25)
        );
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    }

    /// CR 603.3d + CR 601.2c + CR 608.2b: a declaration aiming every ping at P2 reaches 13 when
    /// performed — the ping latched at P1 before the offer still resolves at P1 — so 13 is taken
    /// and 14 is refused at the declaration with nothing driven.
    #[test]
    fn a_re_aimed_declaration_is_admitted_to_the_reach_its_performance_shows() {
        let Some(mut runner) = offered(&TABLE, &[], 0, false) else {
            return;
        };
        let at_offer = lives(runner.state());
        let declared = every_ping_at(&suggestion(runner.state()), P2, 14);
        act(
            &mut runner,
            GameAction::DeclareShortcut {
                count: IterationCount::Fixed(14),
                template: Some(declared),
            },
        );
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(lives(runner.state()), at_offer);

        let Some(mut runner) = offered(&TABLE, &[], 0, false) else {
            return;
        };
        let declared = every_ping_at(&suggestion(runner.state()), P2, 13);
        assert_eq!(take(&mut runner, 13, declared), 13);
        let state = runner.state();
        assert!(state.players[2].is_eliminated);
        assert_eq!(state.players[1].life, at_offer[1] - 1);
        assert_eq!(state.players[3].life, at_offer[3]);
    }

    /// The offer's shortcut interaction: its id and, per published `Targets` point, a pin naming
    /// the seats `seats_at` gives for that point's slot — flat for one seat with no amount, else
    /// sequenced by the amounts.
    fn shortcut_interaction(
        state: &mut GameState,
        seats_at: impl Fn(&DecisionSlot) -> Vec<(PlayerId, Option<u32>)>,
    ) -> (
        engine::types::interaction::InteractionId,
        Vec<engine::types::interaction::InteractionShortcutPin>,
    ) {
        use engine::game::interaction::{bind_interaction_authority, derive_viewer_interaction};
        use engine::game::visibility::filter_state_for_viewer;
        use engine::types::interaction::{
            AmountAssignment, InteractionOpportunityResponse, InteractionResponseSpec,
            InteractionSessionId, InteractionShortcutPin,
        };
        bind_interaction_authority(state, InteractionSessionId("niv-table".to_string()))
            .expect("an interaction authority");
        let filtered = filter_state_for_viewer(state, P0);
        let view = derive_viewer_interaction(state, &filtered, P0);
        let WaitingFor::LoopShortcut { schema, .. } = &state.waiting_for else {
            panic!("an offer");
        };
        view.opportunities
            .iter()
            .find_map(|opportunity| match &opportunity.response {
                InteractionOpportunityResponse::Schema {
                    spec: InteractionResponseSpec::Shortcut { points, .. },
                    ..
                } => Some((
                    opportunity.interaction_id.clone(),
                    points
                        .iter()
                        .zip(&schema.points)
                        .filter_map(|(point, published)| match &published.kind {
                            DecisionPointKind::Targets { legal_targets, .. } => {
                                let named = seats_at(&published.slot)
                                    .into_iter()
                                    .map(|(seat, amount)| {
                                        let at = legal_targets
                                            .iter()
                                            .position(|t| *t == TargetRef::Player(seat))?;
                                        Some((point.candidate_ids[at].clone(), amount))
                                    })
                                    .collect::<Option<Vec<_>>>()?;
                                Some(InteractionShortcutPin {
                                    group: point.group,
                                    choice_ids: named.iter().map(|(id, _)| id.clone()).collect(),
                                    amounts: named
                                        .iter()
                                        .filter_map(|(id, amount)| {
                                            Some(AmountAssignment {
                                                choice_id: id.clone(),
                                                amount: (*amount)?,
                                            })
                                        })
                                        .collect(),
                                })
                            }
                            _ => None,
                        })
                        .collect(),
                )),
                _ => None,
            })
            .expect("reach: the offer is published as a shortcut schema")
    }

    /// CR 733.2a + CR 608.2b: the human ingress answers the declare seam's question, so a
    /// declaration whose performance does not reach its count is this entry's
    /// `ConstraintUnsatisfied`, and one that does is dispatched.
    #[test]
    fn the_ingress_admits_a_re_aimed_declaration_to_its_performed_reach() {
        use engine::game::interaction::submit_interaction;
        use engine::types::interaction::{
            InteractionReasonCode, InteractionResponse, InteractionShortcutDecision,
            InteractionSubmission,
        };
        let Some(mut runner) = offered(&TABLE, &[], 0, false) else {
            return;
        };
        let submit = |runner: &mut GameRunner, iterations: u32| {
            let state = runner.state_mut();
            let (interaction_id, pins) = shortcut_interaction(state, |_| vec![(P2, None)]);
            submit_interaction(
                state,
                P0,
                InteractionSubmission {
                    interaction_id,
                    response: InteractionResponse::Shortcut {
                        decision: InteractionShortcutDecision::Fixed { iterations },
                        pins,
                    },
                },
            )
            .map(drop)
            .map_err(|error| error.code)
        };
        assert_eq!(
            submit(&mut runner, 14),
            Err(InteractionReasonCode::ConstraintUnsatisfied)
        );
        assert_eq!(submit(&mut runner, 13), Ok(()));
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ));
    }

    /// The preview reads only what the offer measured, so a re-aimed declaration it never
    /// recorded is confirmable there without a repetition performed. CR 733.2a + CR 608.2b: its
    /// submission through the ingress performs it, falls short of 14, and is refused before any
    /// state write, so the window stays open and the proposer answers again with 13.
    #[test]
    fn a_re_aimed_declaration_is_previewed_unperformed_and_refused_when_submitted() {
        use engine::game::interaction::{preview_interaction, submit_interaction};
        use engine::types::interaction::{
            InteractionPreviewRequest, InteractionPreviewStatus, InteractionReasonCode,
            InteractionResponse, InteractionShortcutDecision, InteractionSubmission,
            PreviewRequestId,
        };
        let Some(mut runner) = offered(&TABLE, &[], 0, false) else {
            return;
        };
        let state = runner.state_mut();
        let (interaction_id, pins) = shortcut_interaction(state, |_| vec![(P2, None)]);
        let fixed = |iterations| InteractionResponse::Shortcut {
            decision: InteractionShortcutDecision::Fixed { iterations },
            pins: pins.clone(),
        };

        let before = play_trace_counters();
        let preview = preview_interaction(
            state,
            P0,
            &InteractionPreviewRequest {
                request_id: PreviewRequestId("niv-table".to_string()),
                interaction_id: interaction_id.clone(),
                response: fixed(14),
            },
        );
        assert_eq!(play_trace_counters().since(before).probe_entries, 0);
        assert_eq!(preview.status, InteractionPreviewStatus::Confirmable);

        let entry = serde_json::to_value(&*state).expect("the state serializes");
        let entry_position = state.clone();
        let before = play_trace_counters();
        let submitted = submit_interaction(
            state,
            P0,
            InteractionSubmission {
                interaction_id: interaction_id.clone(),
                response: fixed(14),
            },
        )
        .map(drop)
        .map_err(|error| error.code);
        assert!(
            play_trace_counters().since(before).probe_entries > 0,
            "reach: the submission performs the declaration"
        );
        assert_eq!(submitted, Err(InteractionReasonCode::ConstraintUnsatisfied));
        assert_eq!(
            serde_json::to_value(&*state).expect("the state serializes"),
            entry,
            "the refused commit writes nothing"
        );
        assert!(
            *state == entry_position,
            "a receipt is not part of the position"
        );
        assert!(matches!(state.waiting_for, WaitingFor::LoopShortcut { .. }));
        assert!(
            state
                .active_interaction_slots
                .iter()
                .any(|slot| slot.interaction_id == interaction_id),
            "the proposer's interaction slot is still open"
        );

        let before = play_trace_counters();
        let resubmitted = submit_interaction(
            state,
            P0,
            InteractionSubmission {
                interaction_id: interaction_id.clone(),
                response: fixed(14),
            },
        )
        .map(drop)
        .map_err(|error| error.code);
        assert_eq!(
            resubmitted,
            Err(InteractionReasonCode::ConstraintUnsatisfied)
        );
        assert_eq!(play_trace_counters().since(before).probe_entries, 0);

        let before = play_trace_counters();
        submit_interaction(
            state,
            P0,
            InteractionSubmission {
                interaction_id,
                response: fixed(13),
            },
        )
        .expect("the proposer answers again with the count its performance reaches");
        assert_eq!(
            play_trace_counters().since(before).probe_entries,
            0,
            "the performance of 14 already reached 13"
        );
        assert!(matches!(
            state.waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ));
    }

    /// CR 733.2a: one offer window performs novel declarations only within its budget; past it,
    /// a novel declaration is refused unperformed while the suggestion and performed declarations
    /// stay declarable.
    #[test]
    fn distinct_refused_declarations_spend_one_window_budget() {
        use engine::game::interaction::{preview_interaction, submit_interaction};
        use engine::game::period_confirm::leave_declare_budget_for_tests;
        use engine::types::interaction::{
            InteractionPreviewRequest, InteractionPreviewStatus, InteractionReasonCode,
            InteractionResponse, InteractionShortcutDecision, InteractionSubmission,
            PreviewRequestId,
        };
        let Some(runner) = offered(&TABLE, &[], 0, false) else {
            return;
        };
        let window = runner.state().clone();
        let response = |state: &mut GameState, seats: Vec<(PlayerId, Option<u32>)>, n: u32| {
            let (interaction_id, pins) = shortcut_interaction(state, |_| seats.clone());
            (
                interaction_id,
                InteractionResponse::Shortcut {
                    decision: InteractionShortcutDecision::Fixed { iterations: n },
                    pins,
                },
            )
        };
        let submit = |state: &mut GameState, seats: Vec<(PlayerId, Option<u32>)>, n: u32| {
            let (interaction_id, response) = response(state, seats, n);
            let before = play_trace_counters();
            let submitted = submit_interaction(
                state,
                P0,
                InteractionSubmission {
                    interaction_id,
                    response,
                },
            )
            .map(drop)
            .map_err(|error| error.code);
            (submitted, play_trace_counters().since(before).probe_entries)
        };
        let refused = Err(InteractionReasonCode::ConstraintUnsatisfied);
        let novel: Vec<_> = (1..=8)
            .map(|a| vec![(P2, Some(a)), (P3, Some(40 - a))])
            .collect();

        // Every ping at P2 reaches 13, so its performance spends 14.
        for (left, novel_cost) in [(14, false), (15, true)] {
            let mut state = window.clone();
            leave_declare_budget_for_tests(&mut state, left);
            let (first, cost) = submit(&mut state, vec![(P2, None)], 14);
            assert_eq!(first, refused);
            assert!(cost > 0, "reach: the declaration is performed");
            let (next, cost) = submit(&mut state, novel[0].clone(), 40);
            assert_eq!(next, refused);
            assert_eq!(cost > 0, novel_cost, "{left} left");
        }

        let mut spent = window.clone();
        leave_declare_budget_for_tests(&mut spent, 1);
        let costs: Vec<u64> = std::iter::once(submit(&mut spent, vec![(P2, None)], 14))
            .chain(
                novel
                    .iter()
                    .map(|seats| submit(&mut spent, seats.clone(), 40)),
            )
            .map(|(submitted, cost)| {
                assert_eq!(submitted, refused);
                cost
            })
            .collect();
        assert!(costs[0] > 0, "reach: the first declaration is performed");
        assert!(costs[1..].iter().all(|cost| *cost == 0), "{costs:?}");
        assert_eq!(submit(&mut spent, vec![(P2, None)], 14), (refused, 0));
        assert_eq!(submit(&mut spent, novel[0].clone(), 40), (refused, 0));
        assert!(matches!(spent.waiting_for, WaitingFor::LoopShortcut { .. }));

        let (interaction_id, preview_response) = response(&mut spent, vec![(P3, None)], 12);
        let before = play_trace_counters();
        let preview = preview_interaction(
            &spent,
            P0,
            &InteractionPreviewRequest {
                request_id: PreviewRequestId("niv-table".to_string()),
                interaction_id,
                response: preview_response,
            },
        );
        assert_eq!(
            preview.status,
            InteractionPreviewStatus::Rejected {
                reason: InteractionReasonCode::ConstraintUnsatisfied
            }
        );
        let mut legal = spent.clone();
        assert_eq!(submit(&mut legal, vec![(P3, None)], 12), (refused, 0));
        assert_eq!(play_trace_counters().since(before).probe_entries, 0);
        let mut fresh = window.clone();
        let (admitted, cost) = submit(&mut fresh, vec![(P3, None)], 12);
        assert_eq!(admitted, Ok(()));
        assert!(cost > 0);
        assert!(matches!(
            fresh.waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ));

        let before = play_trace_counters();
        let mut direct_runner = GameRunner::from_state(spent.clone());
        direct_runner
            .act(GameAction::DeclareShortcut {
                count: IterationCount::Fixed(12),
                template: Some(every_ping_at(&suggestion(&spent), P3, 12)),
            })
            .expect("the declaration is handed back");
        assert_eq!(play_trace_counters().since(before).probe_entries, 0);
        assert_eq!(
            direct_runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        );

        let mut suggested = spent.clone();
        let IterationCount::Fixed(count) = offer_count(&suggested) else {
            panic!("a fixed count");
        };
        let declared = suggestion(&suggested);
        let (interaction_id, pins) =
            shortcut_interaction(&mut suggested, |slot| stated_seats(&declared, slot, count));
        let before = play_trace_counters();
        submit_interaction(
            &mut suggested,
            P0,
            InteractionSubmission {
                interaction_id,
                response: InteractionResponse::Shortcut {
                    decision: InteractionShortcutDecision::AcceptSuggested,
                    pins,
                },
            },
        )
        .expect("the published suggestion is declarable");
        assert_eq!(play_trace_counters().since(before).probe_entries, 0);
        assert!(matches!(
            suggested.waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ));

        assert_eq!(submit(&mut spent, vec![(P2, None)], 13), (Ok(()), 0));
        assert!(matches!(
            spent.waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ));
    }

    /// CR 733.2a: the suggestion of a period whose drain resolves before its pings is
    /// confirmable at the ingress and taken through it to the count the offer published.
    #[test]
    fn the_ingress_previews_and_takes_the_published_suggestion() {
        use engine::game::interaction::{preview_interaction, submit_interaction};
        use engine::types::interaction::{
            InteractionPreviewRequest, InteractionPreviewStatus, InteractionResponse,
            InteractionShortcutDecision, InteractionSubmission, PreviewRequestId,
        };
        let extras = ["Sheoldred, the Apocalypse", "Marauding Blight-Priest"];
        let Some(mut runner) = offered(&TABLE, &extras, 0, false) else {
            return;
        };
        let IterationCount::Fixed(count) = offer_count(runner.state()) else {
            panic!("a fixed count");
        };
        let suggested = suggestion(runner.state());
        let (interaction_id, pins) = shortcut_interaction(runner.state_mut(), |slot| {
            stated_seats(&suggested, slot, count)
        });
        let response = InteractionResponse::Shortcut {
            decision: InteractionShortcutDecision::AcceptSuggested,
            pins,
        };
        let preview = preview_interaction(
            runner.state(),
            P0,
            &InteractionPreviewRequest {
                request_id: PreviewRequestId("niv-table".to_string()),
                interaction_id: interaction_id.clone(),
                response: response.clone(),
            },
        );
        assert_eq!(preview.status, InteractionPreviewStatus::Confirmable);
        submit_interaction(
            runner.state_mut(),
            P0,
            InteractionSubmission {
                interaction_id,
                response,
            },
        )
        .expect("the suggestion is dispatched");
        let mut events = Vec::new();
        while matches!(
            runner.state().waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ) {
            events.extend(
                runner
                    .act(GameAction::RespondToShortcut {
                        response: ShortcutResponse::Accept,
                    })
                    .expect("accept")
                    .events,
            );
        }
        assert_eq!(last_repetition(&events), 17);
        assert!(
            won_by_p0(runner.state()),
            "{:?}",
            runner.state().waiting_for
        );
    }

    /// CR 119.3 + CR 603.3d: with Sheoldred, the Apocalypse ("Whenever you draw a card, you gain
    /// 2 life.") both pings sit latched at P1 when the loop is offered, and the take reads that
    /// lead to the count the offer published.
    #[test]
    fn two_latched_pings_lead_the_offer_and_its_take() {
        let Some(mut runner) = offered(&TABLE, &["Sheoldred, the Apocalypse"], 0, false) else {
            return;
        };
        let state = runner.state();
        assert_eq!(lives(state), [24, 30, 25, 25]);
        assert_eq!(offer_count(state), IterationCount::Fixed(40));
        let declared = suggestion(state);
        assert_eq!(take(&mut runner, 40, declared), 40);
        assert!(
            won_by_p0(runner.state()),
            "{:?}",
            runner.state().waiting_for
        );
    }

    /// CR 119.3 + CR 704.5a: Marauding Blight-Priest's "each opponent loses 1 life" resolves
    /// before the pings each repetition, so an opponent it takes leaves before the ping aimed at
    /// it; the published schedule aims every ping at a living opponent through repetition 17.
    #[test]
    fn a_drain_resolving_before_the_pings_is_counted_in_the_published_schedule() {
        let extras = ["Sheoldred, the Apocalypse", "Marauding Blight-Priest"];
        let Some(mut runner) = offered(&TABLE, &extras, 0, false) else {
            return;
        };
        let state = runner.state();
        assert_eq!(lives(state), [24, 29, 24, 24]);
        assert_eq!(offer_count(state), IterationCount::Fixed(17));
        let declared = suggestion(state);
        assert_eq!(take(&mut runner, 17, declared), 17);
        assert!(
            won_by_p0(runner.state()),
            "{:?}",
            runner.state().waiting_for
        );
    }

    /// CR 119.3 + CR 704.5a: Psychosis Crawler's "Whenever you draw a card, each opponent loses
    /// 1 life." resolves after both pings each repetition.
    #[test]
    fn a_drain_resolving_after_the_pings_is_counted_in_the_published_schedule() {
        let Some(mut runner) = offered(&TABLE, &["Psychosis Crawler"], 3, false) else {
            return;
        };
        let state = runner.state();
        assert_eq!(lives(state), [20, 28, 23, 23]);
        assert_eq!(offer_count(state), IterationCount::Fixed(17));
        let declared = suggestion(state);
        assert_eq!(take(&mut runner, 17, declared), 17);
        assert!(
            won_by_p0(runner.state()),
            "{:?}",
            runner.state().waiting_for
        );
    }

    /// Submits the declaration aiming every ping at P2 for `iterations` through the ingress and
    /// returns its answer with the probe entries it cost.
    fn submit_at_p2(
        state: &mut GameState,
        iterations: u32,
    ) -> (
        Result<(), engine::types::interaction::InteractionReasonCode>,
        u64,
    ) {
        submit_declaration(state, |_| vec![(P2, None)], iterations)
    }

    /// Submits the declaration naming `seats_at` at each published point for `iterations` through
    /// the ingress and returns its answer with the probe entries it cost.
    fn submit_declaration(
        state: &mut GameState,
        seats_at: impl Fn(&DecisionSlot) -> Vec<(PlayerId, Option<u32>)>,
        iterations: u32,
    ) -> (
        Result<(), engine::types::interaction::InteractionReasonCode>,
        u64,
    ) {
        use engine::game::interaction::submit_interaction;
        use engine::types::interaction::{
            InteractionResponse, InteractionShortcutDecision, InteractionSubmission,
        };
        let (interaction_id, pins) = shortcut_interaction(state, seats_at);
        let before = play_trace_counters();
        let submitted = submit_interaction(
            state,
            P0,
            InteractionSubmission {
                interaction_id,
                response: InteractionResponse::Shortcut {
                    decision: InteractionShortcutDecision::Fixed { iterations },
                    pins,
                },
            },
        )
        .map(drop)
        .map_err(|error| error.code);
        (submitted, play_trace_counters().since(before).probe_entries)
    }

    fn offer_open(state: &GameState) -> bool {
        matches!(state.waiting_for, WaitingFor::LoopShortcut { .. })
    }

    /// `seat`'s `action`, applied through the transport boundary inside the open offer, is accepted
    /// and leaves the offer open.
    fn accepted_in_window(state: &mut GameState, seat: PlayerId, action: GameAction) {
        let revision = state.state_revision;
        engine::game::engine::apply(state, seat, action.clone())
            .unwrap_or_else(|error| panic!("{seat:?} {action:?}: {error:?}"));
        assert_ne!(state.state_revision, revision, "{seat:?} {action:?}");
        assert!(offer_open(state), "{seat:?} {action:?}");
    }

    fn clear_may_choices() -> GameAction {
        GameAction::SetMayTriggerAutoChoice {
            op: engine::types::actions::MayTriggerAutoChoiceOp::ClearAll,
        }
    }

    fn end_stop() -> GameAction {
        GameAction::SetPhaseStops {
            stops: vec![engine::types::phase::PhaseStop {
                phase: Phase::End,
                scope: engine::types::phase::PhaseStopScope::AllTurns,
            }],
        }
    }

    /// CR 733.2a + CR 402.3: P0's reversed hand is no part of the position, so the refused 14
    /// stands at no cost; no performance reads P2's stops, so 14 stands through them too.
    #[test]
    fn a_declared_receipt_survives_a_preference() {
        use engine::types::interaction::InteractionReasonCode::ConstraintUnsatisfied;
        let refused_once = || {
            let mut state = offered(&TABLE, &[], 0, false)?.state().clone();
            let (refused, cost) = submit_at_p2(&mut state, 14);
            assert_eq!(refused, Err(ConstraintUnsatisfied));
            assert!(cost > 0, "reach: the submission performs the declaration");
            Some(state)
        };
        let Some(mut state) = refused_once() else {
            return;
        };
        let hand: Vec<ObjectId> = state.players[0].hand.iter().copied().collect();
        assert!(hand.len() >= 2, "reach: a hand whose order can change");
        let reversed: Vec<ObjectId> = hand.iter().rev().copied().collect();
        engine::game::engine::apply(&mut state, P0, GameAction::ReorderHand { order: reversed })
            .expect("P0 reorders its hand");
        assert_ne!(
            state.players[0].hand.iter().copied().collect::<Vec<_>>(),
            hand
        );
        assert_eq!(
            submit_at_p2(&mut state, 14),
            (Err(ConstraintUnsatisfied), 0)
        );
        assert!(offer_open(&state));

        let Some(mut state) = refused_once() else {
            return;
        };
        accepted_in_window(&mut state, P2, GameAction::SetPhaseStops { stops: vec![] });
        accepted_in_window(&mut state, P2, end_stop());
        assert_eq!(
            submit_at_p2(&mut state, 14),
            (Err(ConstraintUnsatisfied), 0)
        );
    }

    /// CR 733.2a + CR 733.2c + CR 603.5: P0's stored Accept of Curiosity's "may" is its choice in
    /// every repetition of the offer, so a clear made while the offer is open changes no
    /// repetition: the suggestion's take ends the game, and the store stays cleared after it.
    /// Once P0 declines the offer, the same clear is accepted too.
    #[test]
    fn a_stored_answer_answers_the_take_after_it_is_cleared() {
        let Some(runner) = offered(&TABLE, &[], 0, false) else {
            return;
        };
        let mut state = runner.state().clone();
        assert_eq!(state.may_trigger_auto_choices.len(), 1);
        accepted_in_window(&mut state, P0, clear_may_choices());
        assert!(state.may_trigger_auto_choices.is_empty());
        let IterationCount::Fixed(count) = offer_count(&state) else {
            panic!("a fixed count");
        };
        assert_eq!(count, 40);
        let declared = suggestion(&state);
        let (submitted, _) = submit_declaration(
            &mut state,
            |slot| stated_seats(&declared, slot, count),
            count,
        );
        assert_eq!(submitted, Ok(()));
        accept_every_responder(&mut state);
        assert!(won_by_p0(&state), "{:?}", state.waiting_for);
        assert_eq!(lives(&state), [20, 0, 0, 0]);
        assert!(
            state.may_trigger_auto_choices.is_empty(),
            "the window's clear outlives the take"
        );

        let mut closed = runner.state().clone();
        engine::game::engine::apply(&mut closed, P0, GameAction::DeclineShortcut)
            .expect("P0 declines");
        assert_eq!(closed.waiting_for, WaitingFor::Priority { player: P0 });
        engine::game::engine::apply(&mut closed, P0, clear_may_choices())
            .expect("the clear is accepted once the offer closed");
        assert!(closed.may_trigger_auto_choices.is_empty());
    }

    /// Every responder accepts through the interaction ingress until the window closes.
    fn accept_every_responder(state: &mut GameState) {
        use engine::game::interaction::{derive_viewer_interaction, submit_interaction};
        use engine::game::visibility::filter_state_for_viewer;
        use engine::types::interaction::{
            InteractionOpportunityResponse, InteractionResponse, InteractionResponseSpec,
            InteractionShortcutReply, InteractionSubmission,
        };
        while let WaitingFor::RespondToShortcut { player, .. } = state.waiting_for.clone() {
            let filtered = filter_state_for_viewer(state, player);
            let interaction_id = derive_viewer_interaction(state, &filtered, player)
                .opportunities
                .into_iter()
                .find(|opportunity| {
                    matches!(
                        &opportunity.response,
                        InteractionOpportunityResponse::Schema {
                            spec: InteractionResponseSpec::ShortcutReply { .. },
                            ..
                        }
                    )
                })
                .map(|opportunity| opportunity.interaction_id)
                .expect("reach: the responder's window publishes a shortcut reply");
            submit_interaction(
                state,
                player,
                InteractionSubmission {
                    interaction_id,
                    response: InteractionResponse::ShortcutReply {
                        reply: InteractionShortcutReply::Accept,
                    },
                },
            )
            .unwrap_or_else(|error| panic!("{player:?} accepts: {error:?}"));
        }
    }

    /// CR 733.2a: preferences toggled by the proposer, a responder and back change no performance,
    /// so the refused 14 stands at no cost through every toggle and its reach admits 13 unperformed.
    #[test]
    fn refused_declarations_between_preferences_perform_once() {
        use engine::types::interaction::InteractionReasonCode::ConstraintUnsatisfied;
        let Some(runner) = offered(&TABLE, &[], 0, false) else {
            return;
        };
        let mut state = runner.state().clone();
        let (refused, cost) = submit_at_p2(&mut state, 14);
        assert_eq!(refused, Err(ConstraintUnsatisfied));
        assert!(cost > 0, "reach: the submission performs the declaration");
        let toggles = [
            (P0, end_stop()),
            (P0, GameAction::SetPhaseStops { stops: vec![] }),
            (
                P2,
                GameAction::SetPriorityPassingMode {
                    mode: engine::types::game_state::PriorityPassingMode::FullControl,
                    boundary: None,
                },
            ),
            (P0, clear_may_choices()),
        ];
        for (seat, toggle) in toggles.iter().cycle().take(8) {
            accepted_in_window(&mut state, *seat, toggle.clone());
            assert_eq!(
                submit_at_p2(&mut state, 14),
                (Err(ConstraintUnsatisfied), 0),
                "{seat:?} {toggle:?}"
            );
        }
        assert_eq!(submit_at_p2(&mut state, 13), (Ok(()), 0));
        assert!(matches!(
            state.waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ));
    }

    /// CR 733.2a + CR 603.5: P0's stored Accept answers every repetition a declaration performs
    /// (the certificate holds it), so a clear made while the offer is open moves no declaration's
    /// reach, before or after the first refusal: 14 aimed at P2 is refused and 13 admitted. A
    /// preference toggled after the refusal leaves its receipt standing.
    #[test]
    fn a_cleared_stored_answer_leaves_the_declarations_reach() {
        use engine::types::interaction::InteractionReasonCode::ConstraintUnsatisfied;
        let Some(runner) = offered(&TABLE, &[], 0, false) else {
            return;
        };
        let refused = Err(ConstraintUnsatisfied);
        let mut state = runner.state().clone();
        assert_eq!(submit_at_p2(&mut state, 14), (refused, 132));
        for (seat, toggle) in [
            (P0, clear_may_choices()),
            (P2, end_stop()),
            (
                P2,
                GameAction::SetPriorityPassingMode {
                    mode: engine::types::game_state::PriorityPassingMode::FullControl,
                    boundary: None,
                },
            ),
        ] {
            accepted_in_window(&mut state, seat, toggle.clone());
            assert_eq!(submit_at_p2(&mut state, 14), (refused, 0), "{toggle:?}");
        }
        assert_eq!(submit_at_p2(&mut state, 13), (Ok(()), 0));
        assert!(matches!(
            state.waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ));

        let mut toggled_first = runner.state().clone();
        accepted_in_window(&mut toggled_first, P0, clear_may_choices());
        assert!(toggled_first.may_trigger_auto_choices.is_empty());
        assert_eq!(submit_at_p2(&mut toggled_first, 14), (refused, 132));
        assert_eq!(submit_at_p2(&mut toggled_first, 13), (Ok(()), 0));
        assert!(matches!(
            toggled_first.waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ));
    }

    /// CR 733.2a + CR 104.3a: P3's concession moves the position while the offer stays open; the
    /// declarations performed before it still count against the offer's one budget, so a spent
    /// budget refuses 14 and a novel declaration unperformed after it.
    #[test]
    fn a_concession_leaves_the_declare_budget_spent() {
        use engine::game::period_confirm::leave_declare_budget_for_tests;
        use engine::types::interaction::InteractionReasonCode::ConstraintUnsatisfied;
        let Some(runner) = offered(&TABLE, &[], 0, false) else {
            return;
        };
        let refused = Err(ConstraintUnsatisfied);
        let novel = |state: &mut GameState| {
            submit_declaration(state, |_| vec![(P2, Some(1)), (P1, Some(39))], 40)
        };
        let concede = |state: &mut GameState| {
            let revision = state.state_revision;
            engine::game::engine::apply(state, P3, GameAction::Concede { player_id: P3 })
                .expect("P3 concedes");
            assert!(offer_open(state), "the offer survives P3");
            assert_ne!(
                state.state_revision, revision,
                "the concession moves the position"
            );
        };
        let refused_14 = |state: &mut GameState| {
            let (first, cost) = submit_at_p2(state, 14);
            assert_eq!(first, refused);
            assert!(cost > 0, "reach: the submission performs the declaration");
        };

        let mut spent = runner.state().clone();
        leave_declare_budget_for_tests(&mut spent, 14);
        refused_14(&mut spent);
        concede(&mut spent);
        assert_eq!(submit_at_p2(&mut spent, 14), (refused, 0));
        assert_eq!(novel(&mut spent), (refused, 0));

        let mut left = runner.state().clone();
        leave_declare_budget_for_tests(&mut left, 20);
        refused_14(&mut left);
        concede(&mut left);
        let (again, cost) = submit_at_p2(&mut left, 14);
        assert_eq!(again, refused);
        assert!(cost > 0, "the new board is performed again");
        assert_eq!(novel(&mut left), (refused, 0));
        assert_eq!(submit_at_p2(&mut left, 13), (Ok(()), 0));

        let mut full = runner.state().clone();
        concede(&mut full);
        let (submitted, cost) = novel(&mut full);
        assert_eq!(submitted, refused);
        assert!(
            cost > 0,
            "reach: a full budget performs the novel declaration"
        );
    }

    /// CR 733.2a: a debug edit inside the offer is no carrier, so a declaration refused before it is
    /// answered after it as on a fresh offer with the same edit: detaching Curiosity, or turning
    /// P0's infinite mana back off.
    #[test]
    fn a_declared_receipt_dies_with_a_debug_edit() {
        use engine::types::actions::DebugAction;
        use engine::types::interaction::InteractionReasonCode::ConstraintUnsatisfied;
        let Some(runner) = offered(&TABLE, &[], 0, false) else {
            return;
        };
        let mut window = runner.state().clone();
        window.debug_mode = true;
        let debug = |state: &mut GameState, action: DebugAction| {
            let revision = state.state_revision;
            engine::game::engine::apply(state, P0, GameAction::Debug(action))
                .expect("P0's debug edit applies");
            assert_ne!(state.state_revision, revision);
            assert!(offer_open(state));
        };
        let refused_14 = |state: &mut GameState| {
            let (first, cost) = submit_at_p2(state, 14);
            assert_eq!(first, Err(ConstraintUnsatisfied));
            assert!(cost > 0, "reach: the submission performs the declaration");
        };
        let curiosity = window
            .battlefield
            .iter()
            .copied()
            .find(|id| window.objects[id].name == "Curiosity")
            .expect("Curiosity");
        let detach = || DebugAction::Detach {
            object_id: curiosity,
        };
        let infinite = |enabled| DebugAction::SetInfiniteMana {
            player_id: P0,
            enabled,
        };

        let detached_13 = |refuse_first: bool| {
            let mut state = window.clone();
            if refuse_first {
                refused_14(&mut state);
            }
            debug(&mut state, detach());
            assert_eq!(state.objects[&curiosity].attached_to, None);
            submit_at_p2(&mut state, 13)
        };
        let fresh = detached_13(false);
        assert_eq!(fresh.0, Err(ConstraintUnsatisfied));
        assert!(fresh.1 > 0, "reach: 13 is performed on the detached board");
        assert_eq!(detached_13(true), fresh);

        let mana_off_14 = |refuse_first: bool| {
            let mut state = window.clone();
            debug(&mut state, infinite(true));
            assert!(state.unbounded_resources.contains_key(&P0));
            if refuse_first {
                refused_14(&mut state);
            }
            debug(&mut state, infinite(false));
            assert!(!state.unbounded_resources.contains_key(&P0));
            submit_at_p2(&mut state, 14)
        };
        let fresh = mana_off_14(false);
        assert_eq!(fresh.0, Err(ConstraintUnsatisfied));
        assert!(fresh.1 > 0, "reach: 14 is performed with infinite mana off");
        assert_eq!(mana_off_14(true), fresh);
    }

    /// CR 733.2a: a declaration the offer never performed is performed once when submitted, as
    /// often through either ingress entry as when applied directly.
    #[test]
    fn an_unrecorded_declaration_is_performed_once_when_submitted() {
        use engine::game::interaction::submit_interaction_with_rejection;
        use engine::types::interaction::{
            InteractionResponse, InteractionShortcutDecision, InteractionSubmission,
        };
        let Some(mut direct) = offered(&TABLE, &[], 0, false) else {
            return;
        };
        let base = direct.state().clone();

        let before = play_trace_counters();
        act(
            &mut direct,
            GameAction::DeclareShortcut {
                count: IterationCount::Fixed(13),
                template: Some(every_ping_at(&suggestion(&base), P2, 13)),
            },
        );
        let direct_cost = play_trace_counters().since(before).probe_entries;
        assert!(direct_cost > 0);
        assert!(matches!(
            direct.state().waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ));

        let mut wire = base.clone();
        assert_eq!(submit_at_p2(&mut wire, 13), (Ok(()), direct_cost));
        assert!(matches!(
            wire.waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ));

        let mut wire = base;
        let (interaction_id, pins) = shortcut_interaction(&mut wire, |_| vec![(P2, None)]);
        let before = play_trace_counters();
        submit_interaction_with_rejection(
            &mut wire,
            P0,
            InteractionSubmission {
                interaction_id,
                response: InteractionResponse::Shortcut {
                    decision: InteractionShortcutDecision::Fixed { iterations: 13 },
                    pins,
                },
            },
            // A shortcut materialization carries no spoken cost, so the host
            // ingress instant is never consulted; 0 is the conventional stamp.
            0,
        )
        .expect("the declaration is dispatched");
        assert_eq!(
            play_trace_counters().since(before).probe_entries,
            direct_cost
        );
        assert!(matches!(
            wire.waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ));
    }

    /// CR 104.3a + CR 800.4a: P3's concession takes its life and objects out of the game while the
    /// offer stays open, so the performance of 14 taken before it says nothing and 14 is performed
    /// again, once.
    #[test]
    fn a_declared_receipt_dies_with_a_concession() {
        use engine::types::interaction::InteractionReasonCode::ConstraintUnsatisfied;
        let Some(runner) = offered(&TABLE, &[], 0, false) else {
            return;
        };
        let mut state = runner.state().clone();
        let (refused, cost) = submit_at_p2(&mut state, 14);
        assert_eq!(refused, Err(ConstraintUnsatisfied));
        assert!(cost > 0, "reach: the submission performs the declaration");
        engine::game::engine::apply(&mut state, P3, GameAction::Concede { player_id: P3 })
            .expect("P3 concedes");
        assert!(offer_open(&state), "the offer survives P3");
        let (refused, cost) = submit_at_p2(&mut state, 14);
        assert_eq!(refused, Err(ConstraintUnsatisfied));
        assert!(cost > 0, "the new board is performed again");
        assert_eq!(
            submit_at_p2(&mut state, 14),
            (Err(ConstraintUnsatisfied), 0)
        );
    }

    /// CR 733.2a: a count past the offer's capacity or the count cap is handed back before the
    /// declaration is performed, so it performs nothing.
    #[test]
    fn a_declaration_the_commit_refuses_first_performs_nothing() {
        let Some(runner) = offered(&TABLE, &[], 0, false) else {
            return;
        };
        let base = runner.state().clone();
        let WaitingFor::LoopShortcut { schema, .. } = &base.waiting_for else {
            panic!("an offer");
        };
        let declared = suggestion(&base);
        let declare = |n: u32| {
            let mut state = base.clone();
            let before = play_trace_counters();
            let applied = engine::game::engine::apply(
                &mut state,
                P0,
                GameAction::DeclareShortcut {
                    count: IterationCount::Fixed(n),
                    template: Some(every_ping_at(&declared, P2, n)),
                },
            );
            assert!(applied.is_ok(), "n={n}: {applied:?}");
            assert!(
                matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
                "n={n}: handed back, got {:?}",
                state.waiting_for
            );
            play_trace_counters().since(before).probe_entries
        };
        assert!(declare(14) > 0, "reach: 14 is performed and falls short");
        for n in [schema.deliverable_capacity + 1, u32::MAX] {
            assert_eq!(declare(n), 0, "n={n}");
        }
    }

    /// CR 117.3d + CR 733.2c: P2's interruption latch after a take of three is the one the same
    /// three repetitions leave in live play. Curiosity's trigger ("Whenever enchanted creature
    /// deals damage to an opponent, you may draw a card.") is an opponent's stack object, which
    /// stops no seat in `AutoPass`, so P2 is latched in no leg, whether its mode was set before
    /// the drive or at the re-offer. Two pings at P1 a repetition (CR 120.3a).
    #[test]
    fn a_take_leaves_each_auto_pass_seat_latched_as_live_play_does() {
        use engine::types::game_state::PriorityPassingMode;
        use std::collections::BTreeSet;
        let Some(db) = shared_card_db() else {
            return;
        };
        let auto_pass = |runner: &mut GameRunner| {
            let pick = GameAction::pick_priority_passing_mode(
                runner.state(),
                P2,
                PriorityPassingMode::AutoPass,
            );
            engine::game::engine::apply(runner.state_mut(), P2, pick).expect("P2 sets AutoPass");
        };
        let to_offer = |runner: &mut GameRunner| {
            for _ in 0..BEAT_CAP {
                match &runner.state().waiting_for {
                    WaitingFor::LoopShortcut { .. } => return,
                    WaitingFor::Priority { .. } => act(runner, GameAction::PassPriority),
                    _ => answer(runner, &pings_p1),
                }
            }
            panic!("reach: the loop is offered within the beat budget");
        };
        let latched = |seats: &[PlayerId]| seats.iter().copied().collect::<BTreeSet<_>>();
        // (P2 in AutoPass before the activation, P0 declines the first offer, P2 sets AutoPass at
        // the start; the start's latch and lives; the latch and lives after three repetitions)
        for (before, declined, at_start, start, after) in [
            (
                true,
                true,
                false,
                (latched(&[]), [20, 26, 25, 25]),
                (latched(&[]), [20, 20, 25, 25]),
            ),
            (
                false,
                true,
                true,
                (latched(&[]), [20, 26, 25, 25]),
                (latched(&[]), [20, 20, 25, 25]),
            ),
            (
                true,
                false,
                false,
                (latched(&[]), [20, 29, 25, 25]),
                (latched(&[]), [20, 23, 25, 25]),
            ),
        ] {
            let leg = format!("before={before} declined={declined} at_start={at_start}");
            let (mut runner, firemind) = table(&TABLE, &[], 0, false, db);
            let curiosity = runner
                .state()
                .objects
                .values()
                .find(|object| object.name == "Curiosity")
                .expect("Curiosity enchants the Firemind")
                .id;
            if before {
                auto_pass(&mut runner);
            }
            let index = ability(runner.state(), firemind, false);
            activate(&mut runner, firemind, index);
            to_offer(&mut runner);
            if declined {
                act(&mut runner, GameAction::DeclineShortcut);
                to_offer(&mut runner);
            }
            if at_start {
                auto_pass(&mut runner);
            }
            let begun = runner.state().clone();
            let on_stack: Vec<ObjectId> = begun.stack.iter().map(|entry| entry.source_id).collect();
            let pinged_by = if declined { curiosity } else { firemind };
            assert_eq!(on_stack, [pinged_by], "{leg}");
            assert_eq!(
                (begun.priority_passing_interrupted.clone(), lives(&begun)),
                (start.0, start.1.to_vec()),
                "{leg}"
            );

            let declared = every_ping_at(&suggestion(&begun), P1, 3);
            assert_eq!(take(&mut runner, 3, declared), 3, "{leg}");
            let taken = runner.state().clone();

            *runner.state_mut() = begun.clone();
            act(&mut runner, GameAction::DeclineShortcut);
            let goal = begun.players[1].life - 6;
            for beat in 0.. {
                assert!(beat < 2000, "{leg}: reach: three repetitions played live");
                let state = runner.state();
                let p0_holds = matches!(
                    state.waiting_for,
                    WaitingFor::LoopShortcut { .. } | WaitingFor::Priority { player: P0 }
                );
                if p0_holds
                    && state.players[1].life == goal
                    && state.stack.len() == begun.stack.len()
                {
                    break;
                }
                match &state.waiting_for {
                    WaitingFor::LoopShortcut { .. } => {
                        act(&mut runner, GameAction::DeclineShortcut)
                    }
                    WaitingFor::Priority { .. } => act(&mut runner, GameAction::PassPriority),
                    _ => answer(&mut runner, &pings_p1),
                }
            }
            let live = runner.state();
            for (state, played) in [(&taken, "taken"), (live, "live")] {
                assert_eq!(
                    (state.priority_passing_interrupted.clone(), lives(state)),
                    (after.0.clone(), after.1.to_vec()),
                    "{leg} {played}"
                );
                assert_eq!(
                    state.priority_passing_modes.get(&P2),
                    Some(&PriorityPassingMode::AutoPass),
                    "{leg} {played}"
                );
            }
        }
    }
}

/// Relic of Progenitus ("{T}: Target player exiles a card from their graveyard." / "{1}, Exile this
/// artifact: Exile all graveyards. Draw a card.") placed on the battlefield leaves nothing for the
/// next action to settle.
#[test]
fn a_placed_permanent_is_settled_as_an_action_boundary_settles() {
    let db = shared_card_db().expect("card db");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut runner = scenario.build();
    let relic = place(runner.state_mut(), P0, "Relic of Progenitus", db);
    let state = runner.state();
    assert_eq!(state.objects[&relic].zone, Zone::Battlefield);
    assert_eq!(
        state.layers_dirty,
        engine::types::game_state::LayersDirty::Clean
    );
    assert_eq!(
        state.public_state_dirty,
        engine::types::game_state::PublicStateDirty::default()
    );
}

/// CR 613.1d: March of the Machines ("Each noncreature artifact is an artifact creature with power
/// and toughness each equal to its mana value. (Equipment that's a creature can't equip a
/// creature.)") makes Pyrite Spellbomb ("{R}, Sacrifice this artifact: It deals 2 damage to any
/// target. / {1}, Sacrifice this artifact: Draw a card.") a creature in layer 4, so its sacrifice
/// is a creature dying that untaps Salvaging Station ("{T}: Return target noncreature artifact
/// card with mana value 1 or less from your graveyard to the battlefield. / Whenever a creature
/// dies, you may untap this artifact."). The carrying index P0's crossing into combat leaves reads
/// where each object is, the sacrificed Spellbomb in its graveyard, so its graph holds the Station
/// loop.
#[test]
fn a_step_crossing_leaves_the_carrying_index_each_objects_current_face() {
    use engine::analysis::ability_graph::{
        candidate_cycles_from_sources, AbilitySlot, AbilitySource, SourceKey,
    };
    let db = shared_card_db().expect("card db");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island"; 5]);
    scenario.with_library_top(P1, &["Island"; 5]);
    let bomb = scenario.add_real_card(P0, "Pyrite Spellbomb", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Salvaging Station", Zone::Battlefield, db);
    scenario.add_real_card(P0, "March of the Machines", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let draw = (runner.state().objects[&bomb].abilities.iter())
        .rposition(|ability| ability.kind == AbilityKind::Activated)
        .expect("the Spellbomb's draw ability");
    activate(&mut runner, bomb, draw);
    settle(&mut runner, &names(&[]));
    for _ in 0..BEAT_CAP {
        if runner.state().phase == Phase::BeginCombat {
            break;
        }
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("the holding team passes");
            }
            _ => answer(&mut runner, &names(&[])),
        }
    }
    assert_eq!(runner.state().phase, Phase::BeginCombat);

    let view = trace_of(runner.state());
    let (_, faces) = (view.carrying.iter())
        .find(|(seat, _)| *seat == P0)
        .expect("reach-guard: P0 has a carrying index");
    let sources: Vec<AbilitySource<'_>> = faces.iter().map(SourceKey::source).collect();
    let station_loop = [
        ("Pyrite Spellbomb", AbilitySlot::Ability(1)),
        ("Salvaging Station", AbilitySlot::Ability(0)),
        ("Salvaging Station", AbilitySlot::Trigger(0)),
    ];
    assert!(
        candidate_cycles_from_sources(&sources)
            .iter()
            .any(|cycle| station_loop.iter().all(|(name, slot)| {
                (cycle.members.iter())
                    .any(|origin| faces[origin.source].name() == *name && origin.slot == *slot)
            })),
        "{:?}",
        faces.iter().map(SourceKey::name).collect::<Vec<_>>()
    );
}
