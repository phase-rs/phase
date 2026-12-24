//! A save written before a paused discard recorded its noun.
//!
//! CR 701.9c: "If a card is discarded, but an effect causes it to be put into a
//! hidden zone instead of into its owner's graveyard without being revealed,
//! all values of that card's characteristics are considered to be undefined."
//! Library of Leng ("If an effect causes you to discard a card, discard it, but
//! you may put it on top of your library instead of into your graveyard") puts
//! a discarded card on the library unrevealed. Such a card still counts toward
//! a noun that names no characteristic ("cards"), but nothing establishes it as
//! the card a characteristic noun names ("land cards"), so a continuation that
//! relies on that noun cannot count it.
//!
//! The current writer latches the noun on the `DiscardChoice` prompt and on the
//! parked discard batch. A released save (v0.145.0) has neither, but it still
//! holds the instruction that named the noun: the resolving stack entry holds
//! the resolving ability tree as it was put on the stack, and an interrupted
//! fan-out holds the instruction as its scoped template. Restore rebuilds the
//! noun from that instruction with the writer's own classification, so a
//! released save resumes exactly as the current save does. Only when the save
//! does not hold the instruction is the noun rebuilt from the continuation
//! alone (unrestricted when nothing reads it), and the save refused with
//! `RESTORE_INCOMPATIBLE_DISCARD_NOUN` when the continuation relies on it.
//!
//! The class (a resolving `Effect::Discard` with a characteristic noun and a
//! continuation, from a JSON walk of the generated card data): Nantuko
//! Cultivator, Mind Maggots, Hypothesizzle, Dokuchi Silencer, Tsabo's Decree,
//! Loamcrafter Faun and Citystalker Connoisseur (whose Blood token reads no
//! count) rely on the noun; Borborygmos and Fblthp, Pack Guardian, Disciple of
//! Deceit, Serum-Core Chimera, Draconic Fealty and Brain Pry do not ("this
//! way" heads, "if you do" checks, or a framed discard). Each relying row's pause kind is covered here: the
//! prompt (Cultivator, Faun), the batch parked after an answered prompt
//! (Cultivator, Faun), and the forced batch (Hypothesizzle, Tsabo's Decree).
//! Mind Maggots and Dokuchi Silencer take the same prompt and forced paths
//! through the same restore function; they are not in the integration card
//! fixture. A plain "a card" noun with an unconditional continuation (Archon of
//! Cruelty at the opponent's prompt) and a fan-out batch (Pox) restore from the
//! held instruction too.
//!
//! Every save is a real game paused through public actions, serialized as the
//! engine persists it; the legacy save is that JSON with `noun` removed, the
//! shape the released writer produced. The Faun saves are current-writer
//! fixtures: the released parser did not reach Faun's discard prompt, so they
//! exercise the same missing-`noun` path without being saves a released writer
//! could have produced.

use std::collections::VecDeque;

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    CastPaymentMode, DiscardNoun, GameState, PendingDiscardBatchCompletion, PersistedGameState,
    PersistedRestoreFinalization, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const REFUSAL: &str = "RESTORE_INCOMPATIBLE_DISCARD_NOUN";

fn mana(kinds: &[ManaType]) -> Vec<ManaUnit> {
    kinds
        .iter()
        .map(|kind| ManaUnit::new(*kind, ObjectId(0), false, vec![]))
        .collect()
}

fn cast(runner: &mut GameRunner, object_id: ObjectId) {
    let card_id = runner.state().objects[&object_id].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast the real card");
}

/// How each prompt is answered.
#[derive(Default)]
struct Answers {
    /// Cards picked at a `DiscardChoice`, in offer order.
    picks: Vec<ObjectId>,
    /// Library of Leng answers ("Accept" / "Decline"), in prompt order.
    leng: VecDeque<&'static str>,
    /// Targets for each target prompt, in prompt order.
    targets: VecDeque<Vec<TargetRef>>,
    /// The answer to a `NamedChoice` prompt.
    named: Option<&'static str>,
}

/// Where a drive stops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
    /// At the first `DiscardChoice` prompt, unanswered.
    DiscardChoice,
    /// At the first Library of Leng offer, unanswered.
    Leng,
    /// With P0 holding priority on an empty stack.
    Settled,
}

/// Answers every prompt from `answers` until `stop`.
fn drive(runner: &mut GameRunner, answers: &mut Answers, stop: Stop) {
    for _ in 0..100 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                assert_eq!(stop, Stop::Settled, "the game settled before {stop:?}");
                return;
            }
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass priority");
                continue;
            }
            WaitingFor::DiscardChoice { .. } if stop == Stop::DiscardChoice => return,
            WaitingFor::ReplacementChoice { .. } if stop == Stop::Leng => return,
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::DiscardChoice { cards, count, .. } => GameAction::SelectCards {
                cards: answers
                    .picks
                    .iter()
                    .copied()
                    .filter(|card| cards.contains(card))
                    .take(count)
                    .collect(),
            },
            WaitingFor::ReplacementChoice { candidates, .. } => {
                let answer = answers
                    .leng
                    .pop_front()
                    .expect("a Library of Leng answer for every prompt");
                let index = candidates
                    .iter()
                    .position(|candidate| leng_option_matches(&candidate.description, answer))
                    .unwrap_or_else(|| panic!("no {answer:?} option"));
                GameAction::ChooseReplacement { index }
            }
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                GameAction::SelectTargets {
                    targets: answers.targets.pop_front().unwrap_or_default(),
                }
            }
            WaitingFor::NamedChoice { .. } => GameAction::ChooseOption {
                choice: answers
                    .named
                    .expect("an answer for the named choice")
                    .to_string(),
            },
            other => panic!("unexpected prompt {other:?}"),
        };
        runner.act(action).expect("answer the prompt");
    }
    panic!(
        "the drive never reached {stop:?}: {:?}",
        runner.state().waiting_for
    );
}

/// Library of Leng's offer labels its accept option with its own replacement
/// text and its decline option "Decline".
fn leng_option_matches(description: &str, answer: &str) -> bool {
    match answer {
        "Decline" => description == "Decline",
        "Accept" => description != "Decline",
        other => panic!("unknown Library of Leng answer {other:?}"),
    }
}

/// The game as the released server writers persist it: `PersistedGameState::
/// capture`, the trusted envelope (`session.rs` in v0.145.0 and v0.146.0),
/// which decodes through a different path than a bare game state.
fn save(runner: &GameRunner) -> serde_json::Value {
    let save = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("the paused game serializes");
    assert!(
        save.get("state").is_some(),
        "reach: the save is the trusted envelope"
    );
    save
}

/// `save` as the released writer left it: no `noun` on any `DiscardChoice`
/// prompt (the live one and the journal's records of it) or paused discard
/// batch. Returns the stripped copy and how many nouns it removed.
fn legacy(save: &serde_json::Value) -> (serde_json::Value, usize) {
    fn strip(value: &mut serde_json::Value) -> usize {
        match value {
            serde_json::Value::Object(object) => {
                let prompt = if object.get("type").and_then(serde_json::Value::as_str)
                    == Some("DiscardChoice")
                {
                    object
                        .get_mut("data")
                        .and_then(serde_json::Value::as_object_mut)
                        .and_then(|data| data.remove("noun"))
                        .map_or(0, |_| 1)
                } else {
                    0
                };
                let batch = object
                    .get_mut("pending_discard_batch")
                    .and_then(serde_json::Value::as_object_mut)
                    .and_then(|batch| batch.remove("noun"))
                    .map_or(0, |_| 1);
                prompt + batch + object.values_mut().map(strip).sum::<usize>()
            }
            serde_json::Value::Array(values) => values.iter_mut().map(strip).sum(),
            _ => 0,
        }
    }
    let mut legacy = save.clone();
    let removed = strip(&mut legacy);
    (legacy, removed)
}

fn restore(json: &serde_json::Value) -> Result<GameState, String> {
    serde_json::from_value::<PersistedGameState>(json.clone())
        .map_err(|error| error.to_string())?
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .map_err(|error| error.to_string())?
        .finalize_after_rehydration(|_| Ok(()))
        .map_err(|error| error.to_string())
}

/// The noun latched on the paused discard: the parked batch's when there is
/// one, else the `DiscardChoice` prompt's.
fn paused_noun(state: &GameState) -> Option<DiscardNoun> {
    match (&state.pending_discard_batch, &state.waiting_for) {
        (Some(batch), _) => batch.noun.clone(),
        (None, WaitingFor::DiscardChoice { noun, .. }) => noun.clone(),
        (None, other) => panic!("no paused discard: {other:?}"),
    }
}

/// The legacy copy of `save` restores, and the noun the restore rebuilt is
/// the one the current writer latched in `save`. Returns the runners restored
/// from the legacy copy and from `save`.
fn legacy_restores_like_current(save: &serde_json::Value) -> (GameRunner, GameRunner) {
    let (legacy, removed) = legacy(save);
    assert!(removed > 0, "reach: the save carries a noun to strip");
    let current = restore(save).expect("a current save restores");
    let restored = restore(&legacy).expect("a legacy save holding its instruction restores");
    let latched = paused_noun(&current);
    assert!(latched.is_some(), "reach: the current save latched a noun");
    assert_eq!(
        paused_noun(&restored),
        latched,
        "the legacy noun is rebuilt as the writer latched it"
    );
    (
        GameRunner::from_state(restored),
        GameRunner::from_state(current),
    )
}

/// `save`'s legacy copy whose resolving stack entry no longer holds the
/// paused instruction: every `Effect::Discard` node in it is attributed to an
/// object that never existed. (The entry itself cannot go: a paused triggered
/// ability's continuation must decode with its resolving carrier.)
fn legacy_without_instruction(save: &serde_json::Value) -> serde_json::Value {
    fn detach(value: &mut serde_json::Value) -> usize {
        match value {
            serde_json::Value::Object(object) => {
                let is_discard = object
                    .get("effect")
                    .and_then(|effect| effect.get("type"))
                    .and_then(serde_json::Value::as_str)
                    == Some("Discard");
                let detached = match object.get_mut("source_id") {
                    Some(source_id) if is_discard => {
                        *source_id = serde_json::json!(u32::MAX);
                        1
                    }
                    _ => 0,
                };
                detached + object.values_mut().map(detach).sum::<usize>()
            }
            serde_json::Value::Array(values) => values.iter_mut().map(detach).sum(),
            _ => 0,
        }
    }
    let (mut legacy, removed) = legacy(save);
    assert!(removed > 0, "reach: the save carries a noun to strip");
    let entry = legacy
        .pointer_mut("/state/resolving_stack_entry")
        .expect("reach: the save held the resolving ability tree");
    assert!(detach(entry) > 0, "reach: the tree held the discard");
    legacy
}

fn latched_noun_of_prompt(runner: &GameRunner) -> Option<DiscardNoun> {
    match &runner.state().waiting_for {
        WaitingFor::DiscardChoice { noun, .. } => noun.clone(),
        other => panic!("expected the discard prompt, got {other:?}"),
    }
}

fn latched_noun_of_batch(runner: &GameRunner) -> Option<DiscardNoun> {
    runner
        .state()
        .pending_discard_batch
        .as_deref()
        .expect("reach: the discard batch is parked behind Library of Leng")
        .noun
        .clone()
}

fn is_characteristic(noun: &Option<DiscardNoun>) -> bool {
    matches!(noun, Some(DiscardNoun::Characteristic { .. }))
}

// --- Nantuko Cultivator: "Put that many +1/+1 counters ... draw that many" ---

struct Cultivator {
    runner: GameRunner,
    cultivator: ObjectId,
    forest: ObjectId,
}

/// The real Nantuko Cultivator cast with one real Forest in hand and a real
/// Library of Leng on P0's battlefield, stopped at `stop`.
fn cultivator(stop: Stop) -> Cultivator {
    let db = shared_card_db().expect("generated card data");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let cultivator = scenario.add_real_card(P0, "Nantuko Cultivator", Zone::Hand, db);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    scenario.add_real_card(P0, "Library of Leng", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Green,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    scenario.with_library_top(P0, &["Library A", "Library B", "Library C"]);
    let mut runner = scenario.build();
    cast(&mut runner, cultivator);
    drive(
        &mut runner,
        &mut Answers {
            picks: vec![forest],
            ..Answers::default()
        },
        stop,
    );
    Cultivator {
        runner,
        cultivator,
        forest,
    }
}

/// CR 701.9c: Library of Leng put the only discarded Forest on the library
/// unrevealed, so no land card was discarded this way: zero +1/+1 counters and
/// zero cards drawn (P0's hand is empty: the Forest left and nothing was drawn).
fn finish_cultivator_with_no_land_counted(board: &mut Cultivator) {
    drive(
        &mut board.runner,
        &mut Answers {
            picks: vec![board.forest],
            leng: VecDeque::from(["Accept"]),
            ..Answers::default()
        },
        Stop::Settled,
    );
    let state = board.runner.state();
    assert_eq!(state.objects[&board.forest].zone, Zone::Library);
    assert_eq!(
        state.objects[&board.cultivator]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        0,
        "no land card was discarded this way"
    );
    assert!(state.players[0].hand.is_empty(), "draw that many = 0");
}

/// Resumes both `runners` (restored from a legacy save and from the current
/// one) through `finish`.
fn finish_both<B>(
    board: &mut B,
    runner_of: fn(&mut B) -> &mut GameRunner,
    runners: (GameRunner, GameRunner),
    finish: fn(&mut B),
) {
    for runner in [runners.0, runners.1] {
        *runner_of(board) = runner;
        finish(board);
    }
}

/// CR 701.9c: a released save at Nantuko Cultivator's discard prompt still
/// holds the triggered ability, whose "land cards" noun "that many" relies on:
/// restore rebuilds the land noun, and the legacy save resumes like the
/// current save, to zero counters and zero draws.
#[test]
fn nantuko_cultivator_legacy_discard_prompt_restores_the_land_noun() {
    let mut board = cultivator(Stop::DiscardChoice);
    assert!(
        is_characteristic(&latched_noun_of_prompt(&board.runner)),
        "reach: the prompt latched the land noun"
    );
    let runners = legacy_restores_like_current(&save(&board.runner));
    finish_both(
        &mut board,
        |board| &mut board.runner,
        runners,
        finish_cultivator_with_no_land_counted,
    );
}

/// CR 701.9c: the fallback. A released save that no longer holds the paused
/// instruction (its resolving stack entry no longer holds the paused
/// discard) cannot tell "land cards"
/// from "cards", and the parked "that many" relies on it: refused.
#[test]
fn nantuko_cultivator_legacy_prompt_without_its_instruction_is_refused() {
    let board = cultivator(Stop::DiscardChoice);
    let refused = restore(&legacy_without_instruction(&save(&board.runner)))
        .expect_err("a legacy save without the instruction whose continuation relies is refused");
    assert!(refused.contains(REFUSAL), "unexpected refusal: {refused}");
}

/// CR 701.9c + CR 614.1: the same after one Forest was selected and Library
/// of Leng's offer parked the selection's batch.
#[test]
fn nantuko_cultivator_legacy_library_of_leng_batch_restores_the_land_noun() {
    let mut board = cultivator(Stop::Leng);
    assert!(matches!(
        board
            .runner
            .state()
            .pending_discard_batch
            .as_deref()
            .map(|b| &b.completion),
        Some(PendingDiscardBatchCompletion::DiscardChoice { .. })
    ));
    assert!(
        is_characteristic(&latched_noun_of_batch(&board.runner)),
        "reach: the batch latched the land noun"
    );
    let runners = legacy_restores_like_current(&save(&board.runner));
    finish_both(
        &mut board,
        |board| &mut board.runner,
        runners,
        finish_cultivator_with_no_land_counted,
    );
}

// --- Loamcrafter Faun: "discard one or more land cards. When you do" --------

struct Faun {
    runner: GameRunner,
    faun: ObjectId,
    forest: ObjectId,
    sol_ring: ObjectId,
}

/// The real Loamcrafter Faun cast with one real Forest in hand, a real Sol
/// Ring in P0's graveyard and a real Library of Leng on P0's battlefield,
/// stopped at `stop`.
fn faun(stop: Stop) -> Faun {
    let db = shared_card_db().expect("generated card data");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let faun = scenario.add_real_card(P0, "Loamcrafter Faun", Zone::Hand, db);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    let sol_ring = scenario.add_real_card(P0, "Sol Ring", Zone::Graveyard, db);
    scenario.add_real_card(P0, "Library of Leng", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        mana(&[ManaType::Green, ManaType::Colorless, ManaType::Colorless]),
    );
    scenario.with_library_top(P0, &["Library A", "Library B"]);
    let mut runner = scenario.build();
    cast(&mut runner, faun);
    drive(
        &mut runner,
        &mut Answers {
            picks: vec![forest],
            ..Answers::default()
        },
        stop,
    );
    Faun {
        runner,
        faun,
        forest,
        sol_ring,
    }
}

/// CR 701.9c + CR 603.12: the unrevealed Forest is no land card discarded this
/// way, so the Faun's "When you do" does not trigger and Sol Ring stays in the
/// graveyard.
fn finish_faun_with_no_reflexive(board: &mut Faun) {
    let mut answers = Answers {
        picks: vec![board.forest],
        leng: VecDeque::from(["Accept"]),
        targets: VecDeque::from([vec![TargetRef::Object(board.sol_ring)]]),
        ..Answers::default()
    };
    // Stop at Library of Leng's offer, answer it, and look at once: settling
    // first would hide a zero-target reflexive that enters and resolves.
    drive(&mut board.runner, &mut answers, Stop::Leng);
    let candidates = match &board.runner.state().waiting_for {
        WaitingFor::ReplacementChoice { candidates, .. } => candidates.clone(),
        other => panic!("expected Library of Leng's offer, got {other:?}"),
    };
    let index = candidates
        .iter()
        .position(|candidate| leng_option_matches(&candidate.description, "Accept"))
        .expect("an accept option");
    board
        .runner
        .act(GameAction::ChooseReplacement { index })
        .expect("accept Library of Leng");
    let state = board.runner.state();
    assert!(
        !matches!(state.waiting_for, WaitingFor::TriggerTargetSelection { .. }),
        "no reflexive target prompt, got {:?}",
        state.waiting_for
    );
    assert!(
        !state
            .stack
            .iter()
            .any(|entry| entry.source_id == board.faun),
        "no Faun reflexive on the stack at the answer"
    );
    assert!(state.deferred_triggers.is_empty(), "no deferred reflexive");
    assert!(state.pending_trigger.is_none(), "no pending reflexive");
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "the trigger finished, got {:?}",
        state.waiting_for
    );
    assert!(
        state.active_ability_continuation().is_none(),
        "the continuation was consumed"
    );
    drive(&mut board.runner, &mut answers, Stop::Settled);
    let state = board.runner.state();
    assert_eq!(state.objects[&board.forest].zone, Zone::Library);
    assert_eq!(
        state.objects[&board.sol_ring].zone,
        Zone::Graveyard,
        "no reflexive returned Sol Ring"
    );
}

#[test]
fn loamcrafter_faun_legacy_discard_prompt_restores_the_land_noun() {
    let mut board = faun(Stop::DiscardChoice);
    assert!(
        is_characteristic(&latched_noun_of_prompt(&board.runner)),
        "reach: the prompt latched the land noun"
    );
    let runners = legacy_restores_like_current(&save(&board.runner));
    finish_both(
        &mut board,
        |board| &mut board.runner,
        runners,
        finish_faun_with_no_reflexive,
    );
}

#[test]
fn loamcrafter_faun_legacy_library_of_leng_batch_restores_the_land_noun() {
    let mut board = faun(Stop::Leng);
    assert!(
        is_characteristic(&latched_noun_of_batch(&board.runner)),
        "reach: the batch latched the land noun"
    );
    let runners = legacy_restores_like_current(&save(&board.runner));
    finish_both(
        &mut board,
        |board| &mut board.runner,
        runners,
        finish_faun_with_no_reflexive,
    );
}

/// CR 701.9c + CR 603.12: the fallback at the parked batch. With the
/// resolving stack entry no longer holding the paused discard the save holds no
/// instruction, and the
/// parked "When you do" relies on the noun: refused.
#[test]
fn loamcrafter_faun_legacy_batch_without_its_instruction_is_refused() {
    let board = faun(Stop::Leng);
    let refused = restore(&legacy_without_instruction(&save(&board.runner)))
        .expect_err("a legacy save without the instruction whose continuation relies is refused");
    assert!(refused.contains(REFUSAL), "unexpected refusal: {refused}");
}

// --- The forced branch: Hypothesizzle, Tsabo's Decree ----------------------

/// CR 701.9c + CR 603.12: Hypothesizzle draws two real Forests, leaving Sol
/// Ring the only nonland card in hand, so "you may discard a nonland card"
/// discards it without a prompt and Library of Leng parks the forced batch. A
/// released save there still holds the spell's ability: restore rebuilds the
/// nonland noun, and both saves resume with no "When you do" and no damage.
#[test]
fn hypothesizzle_legacy_forced_library_of_leng_batch_restores_the_nonland_noun() {
    let db = shared_card_db().expect("generated card data");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Hypothesizzle", Zone::Hand, db);
    let sol_ring = scenario.add_real_card(P0, "Sol Ring", Zone::Hand, db);
    scenario.add_real_card(P0, "Forest", Zone::Library, db);
    scenario.add_real_card(P0, "Forest", Zone::Library, db);
    scenario.add_real_card(P0, "Library of Leng", Zone::Battlefield, db);
    let kami = scenario.add_real_card(P1, "Kami of Old Stone", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Blue,
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    drive(&mut runner, &mut Answers::default(), Stop::Leng);
    assert!(
        matches!(
            runner
                .state()
                .pending_discard_batch
                .as_deref()
                .map(|b| &b.completion),
            Some(PendingDiscardBatchCompletion::DiscardChoice { .. })
        ),
        "reach: the forced branch parked the noun's completion"
    );
    assert!(
        is_characteristic(&latched_noun_of_batch(&runner)),
        "reach: the forced batch latched the nonland noun"
    );

    let (from_legacy, from_current) = legacy_restores_like_current(&save(&runner));
    for mut runner in [from_legacy, from_current] {
        drive(
            &mut runner,
            &mut Answers {
                leng: VecDeque::from(["Accept"]),
                targets: VecDeque::from([vec![TargetRef::Object(kami)]]),
                ..Answers::default()
            },
            Stop::Settled,
        );
        let state = runner.state();
        assert_eq!(state.objects[&sol_ring].zone, Zone::Library);
        assert_eq!(
            state.objects[&kami].damage_marked(Reader::Outside),
            0,
            "no \"When you do\""
        );
    }
}

/// CR 701.9c: Tsabo's Decree's "discards all creature cards of that type" is a
/// forced discard whose noun names a characteristic and whose continuation
/// ("Then destroy all creatures of that type") follows it unconditionally, so
/// the current writer latches the noun on the forced batch. A released save at
/// Library of Leng's offer still holds the spell's ability, so restore
/// rebuilds the same noun and both saves resume alike.
#[test]
fn tsabos_decree_legacy_forced_library_of_leng_batch_restores_the_creature_noun() {
    let db = shared_card_db().expect("generated card data");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Tsabo's Decree", Zone::Hand, db);
    let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Hand, db);
    scenario.add_real_card(P0, "Library of Leng", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Black,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = ["Elf", "Druid", "Goblin"]
        .iter()
        .map(|t| t.to_string())
        .collect();
    runner.cast(spell).target_player(P0).commit();
    let mut answers = Answers {
        named: Some("Elf"),
        ..Answers::default()
    };
    drive(&mut runner, &mut answers, Stop::Leng);
    assert!(
        is_characteristic(&latched_noun_of_batch(&runner)),
        "reach: the forced batch latched the creature-type noun"
    );

    let (from_legacy, from_current) = legacy_restores_like_current(&save(&runner));
    for mut runner in [from_legacy, from_current] {
        answers.leng = VecDeque::from(["Accept"]);
        drive(&mut runner, &mut answers, Stop::Settled);
        assert_eq!(runner.state().objects[&elves].zone, Zone::Library);
    }
}

// --- Non-relying continuations restore ------------------------------------

/// The legacy copy of `save` restores with each noun rebuilt as
/// [`DiscardNoun::Unrestricted`], the noun the current writer latched.
/// Returns the runners restored from the legacy copy and from `save`.
fn legacy_restores(save: &serde_json::Value) -> (GameRunner, GameRunner) {
    let runners = legacy_restores_like_current(save);
    assert_eq!(
        paused_noun(runners.0.state()),
        Some(DiscardNoun::Unrestricted)
    );
    runners
}

/// Borborygmos and Fblthp with two real Forests and Library of Leng, stopped
/// at `stop`. Returns the runner, both Forests and the opposing Kami.
fn borborygmos(stop: Stop) -> (GameRunner, Vec<ObjectId>, ObjectId) {
    let db = shared_card_db().expect("generated card data");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bf = scenario.add_real_card(P0, "Borborygmos and Fblthp", Zone::Hand, db);
    let forests: Vec<ObjectId> = (0..2)
        .map(|_| scenario.add_real_card(P0, "Forest", Zone::Hand, db))
        .collect();
    scenario.add_real_card(P0, "Library of Leng", Zone::Battlefield, db);
    let kami = scenario.add_real_card(P1, "Kami of Old Stone", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Green,
            ManaType::Blue,
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    scenario.with_library_top(P0, &["Library A"]);
    let mut runner = scenario.build();
    cast(&mut runner, bf);
    drive(
        &mut runner,
        &mut Answers {
            picks: forests.clone(),
            ..Answers::default()
        },
        stop,
    );
    (runner, forests, kami)
}

/// CR 701.9c: "When you discard one or more cards this way" names its own
/// noun, so it never relies on "land cards": a released save at the prompt or
/// at the batch restores with the noun rebuilt, and resumes exactly as the
/// current save does (one Forest to the library, one to the graveyard: two
/// cards discarded this way, "twice that much" = 4).
fn borborygmos_legacy_restores_like_the_current_save(stop: Stop) {
    let (runner, forests, kami) = borborygmos(stop);
    let latched = match stop {
        Stop::DiscardChoice => latched_noun_of_prompt(&runner),
        Stop::Leng | Stop::Settled => latched_noun_of_batch(&runner),
    };
    assert_eq!(
        latched,
        Some(DiscardNoun::Unrestricted),
        "the current writer latches no characteristic for a \"this way\" reader"
    );
    let (mut from_legacy, mut from_current) = legacy_restores(&save(&runner));
    for runner in [&mut from_legacy, &mut from_current] {
        drive(
            runner,
            &mut Answers {
                picks: forests.clone(),
                leng: VecDeque::from(["Accept", "Decline"]),
                targets: VecDeque::from([vec![TargetRef::Object(kami)]]),
                ..Answers::default()
            },
            Stop::Settled,
        );
        let state = runner.state();
        assert_eq!(state.objects[&forests[0]].zone, Zone::Library);
        assert_eq!(state.objects[&forests[1]].zone, Zone::Graveyard);
        assert_eq!(state.objects[&kami].damage_marked(Reader::Outside), 4);
    }
}

#[test]
fn borborygmos_and_fblthp_legacy_discard_prompt_restores() {
    borborygmos_legacy_restores_like_the_current_save(Stop::DiscardChoice);
}

#[test]
fn borborygmos_and_fblthp_legacy_library_of_leng_batch_restores() {
    borborygmos_legacy_restores_like_the_current_save(Stop::Leng);
}

/// CR 701.9b: Mind Rot ("Target player discards two cards") has no
/// continuation, so nothing reads its noun: a released save at P1's prompt
/// restores and resumes exactly as the current save does.
#[test]
fn mind_rot_legacy_discard_prompt_without_a_continuation_restores() {
    let db = shared_card_db().expect("generated card data");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Mind Rot", Zone::Hand, db);
    let hand: Vec<ObjectId> = ["Island", "Forest", "Swamp"]
        .iter()
        .map(|name| scenario.add_real_card(P1, name, Zone::Hand, db))
        .collect();
    scenario.with_mana_pool(
        P0,
        mana(&[ManaType::Black, ManaType::Colorless, ManaType::Colorless]),
    );
    let mut runner = scenario.build();
    runner.cast(spell).target_player(P1).commit();
    drive(&mut runner, &mut Answers::default(), Stop::DiscardChoice);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DiscardChoice { player: P1, .. }
    ));
    let (mut from_legacy, mut from_current) = legacy_restores(&save(&runner));
    for runner in [&mut from_legacy, &mut from_current] {
        drive(
            runner,
            &mut Answers {
                picks: vec![hand[0], hand[2]],
                ..Answers::default()
            },
            Stop::Settled,
        );
        let state = runner.state();
        assert_eq!(state.objects[&hand[0]].zone, Zone::Graveyard);
        assert_eq!(state.objects[&hand[1]].zone, Zone::Hand);
        assert_eq!(state.objects[&hand[2]].zone, Zone::Graveyard);
    }
}

// --- A current save never needs the rebuild ---------------------------------

/// Miasma Demon ("you may discard any number of cards. When you do, up to that
/// many target creatures each get -2/-2") names no characteristic, so the
/// current writer latches [`DiscardNoun::Unrestricted`] although its "When you
/// do" relies on the noun. That save restores and resumes as before: the card
/// Library of Leng put on the library unrevealed still counts, so the
/// reflexive offers one target. The released copy of the same save holds the
/// triggered ability whose "any number of cards" names no characteristic, so
/// restore rebuilds [`DiscardNoun::Unrestricted`] from it (although the "When
/// you do" relies on the noun) and resumes exactly as the current save does.
#[test]
fn miasma_demon_legacy_save_restores_the_unrestricted_noun_from_its_instruction() {
    let db = shared_card_db().expect("generated card data");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let demon = scenario.add_real_card(P0, "Miasma Demon", Zone::Hand, db);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    scenario.add_real_card(P0, "Library of Leng", Zone::Battlefield, db);
    let kami = scenario.add_real_card(P1, "Kami of Old Stone", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Black,
            ManaType::Black,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    scenario.with_library_top(P0, &["Library A"]);
    let mut runner = scenario.build();
    cast(&mut runner, demon);
    let mut answers = Answers {
        picks: vec![forest],
        leng: VecDeque::from(["Accept"]),
        targets: VecDeque::from([vec![TargetRef::Object(kami)]]),
        ..Answers::default()
    };
    drive(&mut runner, &mut answers, Stop::Leng);
    assert_eq!(
        latched_noun_of_batch(&runner),
        Some(DiscardNoun::Unrestricted),
        "reach: \"any number of cards\" latches no characteristic"
    );

    let (from_legacy, from_current) = legacy_restores(&save(&runner));
    for mut runner in [from_legacy, from_current] {
        let mut answers = Answers {
            picks: vec![forest],
            leng: VecDeque::from(["Accept"]),
            targets: VecDeque::from([vec![TargetRef::Object(kami)]]),
            ..Answers::default()
        };
        drive(&mut runner, &mut answers, Stop::Settled);
        assert_eq!(runner.state().objects[&forest].zone, Zone::Library);
        assert!(
            answers.targets.is_empty(),
            "the reflexive offered its target: the unrevealed card counted"
        );
        assert_eq!(
            runner.state().objects[&kami].damage_marked(Reader::Outside),
            0
        );
    }
}

// --- A plain noun with an unconditional continuation restores ---------------

/// CR 701.9c: Archon of Cruelty ("target opponent sacrifices a creature or
/// planeswalker of their choice, discards a card, and loses 3 life. You draw a
/// card and gain 3 life") names no characteristic, although its continuation
/// ("loses 3 life") follows the discard unconditionally. A released save at
/// the opponent's discard prompt still holds the triggered ability, so restore
/// rebuilds [`DiscardNoun::Unrestricted`] from it, and the legacy save resumes
/// exactly as the current save does.
#[test]
fn archon_of_cruelty_legacy_opponent_discard_prompt_restores() {
    let db = shared_card_db().expect("generated card data");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let archon = scenario.add_real_card(P0, "Archon of Cruelty", Zone::Hand, db);
    let kami = scenario.add_real_card(P1, "Kami of Old Stone", Zone::Battlefield, db);
    let hand: Vec<ObjectId> = ["Island", "Forest"]
        .iter()
        .map(|name| scenario.add_real_card(P1, name, Zone::Hand, db))
        .collect();
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Black,
            ManaType::Black,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    scenario.with_library_top(P0, &["Library A"]);
    let mut runner = scenario.build();
    cast(&mut runner, archon);
    let targets = || VecDeque::from([vec![TargetRef::Player(P1)]]);
    drive(
        &mut runner,
        &mut Answers {
            targets: targets(),
            ..Answers::default()
        },
        Stop::DiscardChoice,
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DiscardChoice { player: P1, .. }
        ),
        "reach: the opponent's discard prompt"
    );
    assert_eq!(
        latched_noun_of_prompt(&runner),
        Some(DiscardNoun::Unrestricted),
        "reach: \"a card\" latches no characteristic"
    );

    let (from_legacy, from_current) = legacy_restores(&save(&runner));
    for mut runner in [from_legacy, from_current] {
        drive(
            &mut runner,
            &mut Answers {
                picks: vec![hand[1]],
                ..Answers::default()
            },
            Stop::Settled,
        );
        let state = runner.state();
        assert_eq!(state.objects[&kami].zone, Zone::Graveyard, "sacrificed");
        assert_eq!(state.objects[&hand[0]].zone, Zone::Hand);
        assert_eq!(state.objects[&hand[1]].zone, Zone::Graveyard, "discarded");
        assert_eq!(state.players[1].life, 17, "loses 3 life");
        assert_eq!(state.players[0].life, 23, "you gain 3 life");
        assert_eq!(state.players[0].hand.len(), 1, "you draw a card");
    }
}

// --- A fan-out batch restores from its scoped instruction --------------------

/// CR 608.2f + CR 701.9c: Pox's "then discards a third of the cards in their
/// hand" fans out over each player. P0's only card is discarded without a
/// prompt and Library of Leng's offer parks the batch with P1 still to come.
/// The parked fan-out holds the instruction as its scoped template, whose
/// "cards" names no characteristic, so a released save there restores with
/// [`DiscardNoun::Unrestricted`] although the sacrifices follow it, and
/// resumes exactly as the current save does.
#[test]
fn pox_legacy_fan_out_library_of_leng_batch_restores() {
    let db = shared_card_db().expect("generated card data");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let pox = scenario.add_real_card(P0, "Pox", Zone::Hand, db);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    scenario.add_real_card(P0, "Library of Leng", Zone::Battlefield, db);
    let hand: Vec<ObjectId> = ["Island", "Forest", "Swamp"]
        .iter()
        .map(|name| scenario.add_real_card(P1, name, Zone::Hand, db))
        .collect();
    scenario.with_mana_pool(
        P0,
        mana(&[ManaType::Black, ManaType::Black, ManaType::Black]),
    );
    let mut runner = scenario.build();
    cast(&mut runner, pox);
    drive(&mut runner, &mut Answers::default(), Stop::Leng);
    let batch = runner
        .state()
        .pending_discard_batch
        .as_deref()
        .expect("reach: Library of Leng parked P0's discard");
    assert_eq!(batch.player, P0);
    assert!(
        batch
            .fan_out
            .as_deref()
            .is_some_and(|fan_out| fan_out.remaining_players == vec![P1]),
        "reach: the batch interrupted the fan-out before P1"
    );
    assert_eq!(
        latched_noun_of_batch(&runner),
        Some(DiscardNoun::Unrestricted),
        "reach: \"a third of the cards\" latches no characteristic"
    );

    let (from_legacy, from_current) = legacy_restores(&save(&runner));
    for mut runner in [from_legacy, from_current] {
        drive(
            &mut runner,
            &mut Answers {
                picks: vec![hand[2]],
                leng: VecDeque::from(["Accept"]),
                ..Answers::default()
            },
            Stop::Settled,
        );
        let state = runner.state();
        assert_eq!(state.objects[&forest].zone, Zone::Library, "Leng");
        assert_eq!(state.objects[&hand[0]].zone, Zone::Hand);
        assert_eq!(state.objects[&hand[1]].zone, Zone::Hand);
        assert_eq!(state.objects[&hand[2]].zone, Zone::Graveyard);
        assert_eq!(state.players[0].life, 13, "a third of 20, rounded up");
        assert_eq!(state.players[1].life, 13, "a third of 20, rounded up");
    }
}

/// CR 608.2f + CR 701.9c: the same clause paused at P0's own selection prompt
/// (three cards in hand, a third rounded up is one). The resolving spell still
/// holds the instruction, whose "cards" names no characteristic, so a released
/// save at the prompt restores with [`DiscardNoun::Unrestricted`] although the
/// sacrifices follow, and resumes exactly as the current save does.
#[test]
fn pox_legacy_fan_out_discard_prompt_restores() {
    let db = shared_card_db().expect("generated card data");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let pox = scenario.add_real_card(P0, "Pox", Zone::Hand, db);
    let ours: Vec<ObjectId> = ["Island", "Forest", "Swamp"]
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Hand, db))
        .collect();
    let theirs: Vec<ObjectId> = ["Island", "Forest", "Swamp"]
        .iter()
        .map(|name| scenario.add_real_card(P1, name, Zone::Hand, db))
        .collect();
    scenario.with_mana_pool(
        P0,
        mana(&[ManaType::Black, ManaType::Black, ManaType::Black]),
    );
    let mut runner = scenario.build();
    cast(&mut runner, pox);
    drive(&mut runner, &mut Answers::default(), Stop::DiscardChoice);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DiscardChoice { player: P0, .. }
        ),
        "reach: P0's prompt in the fan-out"
    );
    assert_eq!(
        latched_noun_of_prompt(&runner),
        Some(DiscardNoun::Unrestricted),
        "reach: \"a third of the cards\" latches no characteristic"
    );

    let (from_legacy, from_current) = legacy_restores(&save(&runner));
    for mut runner in [from_legacy, from_current] {
        drive(
            &mut runner,
            &mut Answers {
                picks: vec![ours[1], theirs[2]],
                ..Answers::default()
            },
            Stop::Settled,
        );
        let state = runner.state();
        for (cards, discarded) in [(&ours, 1), (&theirs, 2)] {
            for (index, card) in cards.iter().enumerate() {
                let expected = if index == discarded {
                    Zone::Graveyard
                } else {
                    Zone::Hand
                };
                assert_eq!(state.objects[card].zone, expected);
            }
        }
        assert_eq!(state.players[0].life, 13, "a third of 20, rounded up");
        assert_eq!(state.players[1].life, 13, "a third of 20, rounded up");
    }
}
