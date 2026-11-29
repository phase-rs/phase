//! Ezuri's Predation (phase-rs/phase#913, #7840): "For each creature your
//! opponents control, create a 4/4 green Phyrexian Beast creature token. Each
//! of those tokens fights a different one of those creatures."
//!
//! CR 608.2h: "those creatures" are read once, when the count is, before any
//! Beast exists, so a Beast can never be one of them (even one a control
//! change hands to an opponent, Crafty Cutpurse).
//! CR 701.7a: the Beasts are created by one instruction, as one batch, and
//! "those tokens" are every object that instruction created.
//! CR 608.2d: the controller chooses which Beast fights which creature ("You
//! choose which Beast is fighting which creature an opponent controls."), one
//! counted creature (or Beast) at a time, with no priority in between; the
//! last pair is bound without a prompt. Per the card's ruling, Beasts beyond
//! the number of creatures (a token doubler) fight nothing.
//! CR 701.14a + CR 608.2f: every fight happens at the same time, as one damage
//! batch.
//!
//! Every card is built from its verbatim Oracle text (MTGJSON 5.3.0+20261004)
//! and driven from a public cast through real `apply()` actions to an empty
//! stack with priority. Grizzly Bears, Hill Giant, Rumbling Baloth and Memnite
//! are vanilla.

use engine::ai_support::candidate_actions;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};
use engine::types::ability::{Effect, EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    GameState, PersistedGameState, PersistedRestoreFinalization, ReplacementChoiceKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolution::RESOLUTION_STATE_WIRE_VERSION;
use engine::types::zones::Zone;
use serde_json::Value;

const EZURIS_PREDATION: &str = "For each creature your opponents control, create a 4/4 green Phyrexian Beast creature token. Each of those tokens fights a different one of those creatures.";
const CRAFTY_CUTPURSE: &str = "Flash\nWhen this creature enters, each token that would be created under an opponent's control this turn is created under your control instead.";
const DOUBLING_SEASON: &str = "If an effect would create one or more tokens under your control, it creates twice that many of those tokens instead.\nIf an effect would put one or more counters on a permanent you control, it puts twice that many of those counters on that permanent instead.";
const HALVING_SEASON: &str = "If an opponent would create one or more tokens, they create half that many of each of those kinds of tokens instead, rounded down.
If an opponent would put one or more counters on a permanent or player, they put half that many of each of those kinds of counters on that permanent or player instead, rounded down.";
const MYSTIC_REFLECTION: &str = "Choose target nonlegendary creature. The next time one or more creatures or planeswalkers enter this turn, they enter as copies of the chosen creature.\nForetell {U} (During your turn, you may pay {2} and exile this card from your hand face down. Cast it on a later turn for its foretell cost.)";
const PRIMAL_CLAY: &str = "As this creature enters, it becomes your choice of a 3/3 artifact creature, a 2/2 artifact creature with flying, or a 1/6 Wall artifact creature with defender in addition to its other types. (A creature with defender can't attack.)";
const QUICKSILVER_GARGANTUAN: &str = "You may have this creature enter as a copy of any creature on the battlefield, except it's 7/7.";
const MUTAVAULT: &str = "{T}: Add {C}.\n{1}: This land becomes a 2/2 creature with all creature types until end of turn. It's still a land.";
const VAMPIRE_NIGHTHAWK: &str = "Flying\nDeathtouch (Any amount of damage this deals to a creature is enough to destroy it.)\nLifelink (Damage dealt by this creature also causes you to gain that much life.)";
const SERRA_AVATAR: &str = "Serra Avatar's power and toughness are each equal to your life total.\nWhen Serra Avatar is put into a graveyard from anywhere, shuffle it into its owner's library.";
const FURNACE_OF_RATH: &str = "If a source would deal damage to a permanent or player, it deals double that damage to that permanent or player instead.";
const LASHKNIFE_BARRIER: &str = "When this enchantment enters, draw a card.\nIf a source would deal damage to a creature you control, it deals that much damage minus 1 to that creature instead.";
const NEYITH_OF_THE_DIRE_HUNT: &str = "Whenever one or more creatures you control fight or become blocked, draw a card.\nAt the beginning of combat on your turn, you may pay {2}{R/G}. If you do, double target creature's power until end of turn. That creature must be blocked this combat if able. ({R/G} can be paid with either {R} or {G}.)";
const CATHARS_CRUSADE: &str =
    "Whenever a creature you control enters, put a +1/+1 counter on each creature you control.";

const P2: PlayerId = PlayerId(2);

// The paired-fight record rides resolution wire 18 (phase 1); a v17 reader refuses it.
const _: () = assert!(RESOLUTION_STATE_WIRE_VERSION > 17);

// --- Board and drive helpers -------------------------------------------------

/// The Phyrexian Beast tokens `controller` controls on the battlefield, in id order.
fn beasts(state: &GameState, controller: PlayerId) -> Vec<ObjectId> {
    let mut ids: Vec<ObjectId> = state
        .objects
        .values()
        .filter(|obj| {
            obj.is_token
                && obj.zone == Zone::Battlefield
                && obj.controller == controller
                && obj.name == "Phyrexian Beast"
        })
        .map(|obj| obj.id)
        .collect();
    ids.sort_by_key(|id| id.0);
    ids
}

fn damage(state: &GameState, id: ObjectId) -> u32 {
    state.objects[&id].damage_marked
}

fn zone(state: &GameState, id: ObjectId) -> Zone {
    state.objects[&id].zone
}

/// A token that died ceases to exist (CR 111.7), so it may be gone from the state.
fn on_battlefield(state: &GameState, id: ObjectId) -> bool {
    state
        .objects
        .get(&id)
        .is_some_and(|obj| obj.zone == Zone::Battlefield)
}

fn fought(state: &GameState, id: ObjectId) -> bool {
    state
        .creatures_fought_this_turn
        .iter()
        .any(|fighter| fighter.object_id == id)
}

fn hand_size(state: &GameState, player: PlayerId) -> usize {
    state
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("player exists")
        .hand
        .len()
}

fn sorted(mut ids: Vec<ObjectId>) -> Vec<ObjectId> {
    ids.sort_by_key(|id| id.0);
    ids
}

fn add_predation(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Ezuri's Predation", false, EZURIS_PREDATION)
        .id()
}

/// Fight damage events (`source` → `target`, amount) among the listed objects.
fn fight_hits(events: &[GameEvent], among: &[ObjectId]) -> Vec<(ObjectId, ObjectId, u32)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target: TargetRef::Object(target),
                amount,
                is_combat: false,
                ..
            } if among.contains(source_id) && among.contains(target) => {
                Some((*source_id, *target, *amount))
            }
            _ => None,
        })
        .collect()
}

/// Ezuri's Predation's completed `Fight` occurrences.
fn fight_completions(events: &[GameEvent], spell: ObjectId) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::Fight,
                    source_id,
                    ..
                } if *source_id == spell
            )
        })
        .count()
}

/// Everything a drive saw.
#[derive(Default)]
struct Log {
    events: Vec<GameEvent>,
    /// `events.len()` just before each `ReplacementChoice` answer was applied.
    replacement_answers: Vec<usize>,
}

/// Where a drive stopped.
#[derive(Debug, PartialEq, Eq)]
enum Stop {
    /// A paired-fight prompt (`ChooseObjectsSelection` naming its subject).
    Pairing,
    /// Priority with an empty stack.
    Settled,
}

/// Answers no extra decision: a `ReplacementChoice` takes its first candidate.
fn first_candidates(_: &GameState) -> Option<GameAction> {
    None
}

/// Pass priority and answer decisions until the pairing prompt or a settled board.
/// `answer` may answer any decision; a `ReplacementChoice` it leaves takes its first
/// candidate, and any other unanswered decision fails the test.
fn drive(
    runner: &mut GameRunner,
    log: &mut Log,
    answer: &mut dyn FnMut(&GameState) -> Option<GameAction>,
) -> Stop {
    for _ in 0..300 {
        let state = runner.state();
        let (action, replacement) = match &state.waiting_for {
            WaitingFor::ChooseObjectsSelection {
                decision_subject_id: Some(_),
                ..
            } => return Stop::Pairing,
            WaitingFor::Priority { .. } if state.stack.is_empty() => return Stop::Settled,
            WaitingFor::Priority { .. } => (GameAction::PassPriority, false),
            WaitingFor::ReplacementChoice { .. } => (
                answer(state).unwrap_or(GameAction::ChooseReplacement { index: 0 }),
                true,
            ),
            other => (
                answer(state).unwrap_or_else(|| panic!("an unscripted decision: {other:?}")),
                false,
            ),
        };
        if replacement {
            log.replacement_answers.push(log.events.len());
        }
        let result = runner.act(action).expect("the scripted action is legal");
        log.events.extend(result.events);
    }
    panic!("the drive must terminate");
}

/// The open pairing prompt: its chooser, its subject and its eligible objects.
fn pairing_prompt(state: &GameState) -> (PlayerId, ObjectId, Vec<ObjectId>) {
    match &state.waiting_for {
        WaitingFor::ChooseObjectsSelection {
            player,
            decision_subject_id: Some(subject),
            eligible,
            min: 1,
            max: Some(1),
            ..
        } => (
            *player,
            *subject,
            eligible
                .iter()
                .map(|target| match target {
                    TargetRef::Object(id) => *id,
                    TargetRef::Player(player) => panic!("a player is offered: {player:?}"),
                })
                .collect(),
        ),
        other => panic!("expected the pairing prompt, got {other:?}"),
    }
}

/// Answer the pairing prompt with `id`.
fn pick(runner: &mut GameRunner, log: &mut Log, id: ObjectId) {
    let result = runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(id)],
        })
        .expect("the pick is one of the offered partners");
    log.events.extend(result.events);
}

/// The completion boundary: the spell resolved and priority is back with an empty stack.
fn assert_completed(runner: &GameRunner, spell: ObjectId) {
    let state = runner.state();
    assert!(state.stack.is_empty(), "the stack is empty");
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "priority boundary, got {:?}",
        state.waiting_for
    );
    assert_eq!(zone(state, spell), Zone::Graveyard, "the spell resolved");
}

/// Cast Ezuri's Predation and drive it to its first stop.
fn cast_predation(runner: &mut GameRunner, spell: ObjectId, log: &mut Log) -> Stop {
    runner.cast(spell).commit();
    drive(runner, log, &mut first_candidates)
}

/// P0 casts Ezuri's Predation against P1's Grizzly Bears (2/2) and Hill Giant (3/3),
/// placed in that order. Stops at the first pairing prompt.
struct TwoCreatureBoard {
    runner: GameRunner,
    spell: ObjectId,
    bears: ObjectId,
    giant: ObjectId,
    log: Log,
}

fn two_creature_board(setup: impl FnOnce(&mut GameScenario)) -> TwoCreatureBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = add_predation(&mut scenario);
    setup(&mut scenario);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let mut runner = scenario.build();
    let mut log = Log::default();
    assert_eq!(
        cast_predation(&mut runner, spell, &mut log),
        Stop::Pairing,
        "reach: two counted creatures and two Beasts raise the pairing prompt"
    );
    TwoCreatureBoard {
        runner,
        spell,
        bears,
        giant,
        log,
    }
}

// --- F1: the counted creatures are frozen before the creation ----------------

/// V-F1 — CR 608.2h + CR 616.1b + CR 111.2: P1 flashes in Crafty Cutpurse in response, so
/// the Beast is created under P1's control and P1's Doubling Season doubles it. "Those
/// creatures" were read before the creation: only Cutpurse. P0 (Ezuri's controller) chooses
/// which of P1's two Beasts fights Cutpurse; the other fights nothing.
#[test]
fn beasts_a_control_change_hands_the_opponent_are_never_counted() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = add_predation(&mut scenario);
    let cutpurse = scenario
        .add_creature_to_hand_from_oracle(P1, "Crafty Cutpurse", 2, 2, CRAFTY_CUTPURSE)
        .with_mana_cost(ManaCost::zero())
        .id();
    scenario.add_enchantment_from_oracle(P1, "Doubling Season", DOUBLING_SEASON);
    let mut runner = scenario.build();

    runner.cast(spell).commit();
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes with Ezuri's Predation on the stack");
    runner.cast(cutpurse).commit();
    let mut log = Log::default();
    assert_eq!(
        drive(&mut runner, &mut log, &mut first_candidates),
        Stop::Pairing
    );

    let state = runner.state();
    let theirs = beasts(state, P1);
    assert_eq!(
        theirs.len(),
        2,
        "reach: Cutpurse took the Beast and Doubling Season doubled it"
    );
    assert!(beasts(state, P0).is_empty(), "no Beast is P0's");
    let (chooser, subject, eligible) = pairing_prompt(state);
    assert_eq!(chooser, P0, "Ezuri's controller chooses");
    assert_eq!(subject, cutpurse, "the only counted creature");
    assert_eq!(
        sorted(eligible),
        theirs,
        "both Beasts are offered, and neither is counted"
    );

    let (b1, b2) = (theirs[0], theirs[1]);
    pick(&mut runner, &mut log, b2);
    assert_eq!(
        drive(&mut runner, &mut log, &mut first_candidates),
        Stop::Settled
    );
    assert_completed(&runner, spell);
    let state = runner.state();
    assert_eq!(zone(state, cutpurse), Zone::Graveyard, "a 4/4 fought it");
    assert_eq!(damage(state, b2), 2);
    assert!(fought(state, b2));
    assert_eq!(damage(state, b1), 0, "the extra Beast fought nothing");
    assert!(!fought(state, b1));
    assert_eq!(fight_completions(&log.events, spell), 1, "one fight");
}

/// V-F1p — CR 616.1 + CR 616.1f + CR 608.2h: P0's Doubling Season and P1's Halving Season
/// both modify P0's creation of three Beasts, and their order matters (3 → 6 → 3, or
/// 3 → 1 → 2), so the creation pauses on an order choice; Doubling Season is applied first.
/// The frozen members and the fight's record ride the pause: after it, the matching runs over
/// the three counted creatures.
#[test]
fn the_frozen_members_survive_a_pause_during_the_creation() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = add_predation(&mut scenario);
    scenario.add_enchantment_from_oracle(P0, "Doubling Season", DOUBLING_SEASON);
    scenario.add_enchantment_from_oracle(P1, "Halving Season", HALVING_SEASON);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let memnite = scenario.add_creature(P1, "Memnite", 1, 1).id();
    let mut runner = scenario.build();
    runner.cast(spell).commit();
    let mut log = Log::default();
    let doubler_first = |state: &GameState| match &state.waiting_for {
        WaitingFor::ReplacementChoice { candidates, .. } => Some(GameAction::ChooseReplacement {
            index: candidates
                .iter()
                .position(|candidate| candidate.source_name == "Doubling Season")
                .expect("Doubling Season is offered"),
        }),
        _ => None,
    };
    assert_eq!(
        drive(&mut runner, &mut log, &mut |state| doubler_first(state)),
        Stop::Pairing
    );
    assert!(
        !log.replacement_answers.is_empty(),
        "reach: the creation paused on a replacement order choice"
    );

    let state = runner.state();
    let mine = beasts(state, P0);
    assert_eq!(mine.len(), 3, "3 → 6 → 3 Beasts");
    let (b1, b2, b3) = (mine[0], mine[1], mine[2]);
    let (chooser, subject, eligible) = pairing_prompt(state);
    assert_eq!((chooser, subject), (P0, bears));
    assert_eq!(sorted(eligible), mine);
    pick(&mut runner, &mut log, b3);
    assert_eq!(
        drive(&mut runner, &mut log, &mut first_candidates),
        Stop::Pairing
    );
    let (_, subject, eligible) = pairing_prompt(runner.state());
    assert_eq!(subject, giant);
    assert_eq!(sorted(eligible), vec![b1, b2]);
    pick(&mut runner, &mut log, b1);
    assert_eq!(
        drive(&mut runner, &mut log, &mut first_candidates),
        Stop::Settled
    );
    assert_completed(&runner, spell);
    let state = runner.state();
    assert_eq!(
        (damage(state, b3), damage(state, b1), damage(state, b2)),
        (2, 3, 1)
    );
    for creature in [bears, giant, memnite] {
        assert_eq!(zone(state, creature), Zone::Graveyard);
    }
    assert_eq!(fight_completions(&log.events, spell), 3);
}

/// V-R5 — ruling: "If Ezuri's Predation creates more than one token for any given creature
/// (due to an effect such as the one Doubling Season creates), the extra tokens won't fight
/// any creature." P0 chooses which Beast fights.
#[test]
fn a_doubled_beast_beyond_the_creature_count_fights_nothing() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = add_predation(&mut scenario);
    scenario.add_enchantment_from_oracle(P0, "Doubling Season", DOUBLING_SEASON);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    let mut log = Log::default();
    assert_eq!(cast_predation(&mut runner, spell, &mut log), Stop::Pairing);

    let mine = beasts(runner.state(), P0);
    assert_eq!(mine.len(), 2, "reach: Doubling Season doubled the Beast");
    let (chooser, subject, eligible) = pairing_prompt(runner.state());
    assert_eq!((chooser, subject), (P0, bears));
    assert_eq!(sorted(eligible), mine);

    let (b1, b2) = (mine[0], mine[1]);
    pick(&mut runner, &mut log, b2);
    assert_eq!(
        drive(&mut runner, &mut log, &mut first_candidates),
        Stop::Settled
    );
    assert_completed(&runner, spell);
    let state = runner.state();
    assert_eq!(zone(state, bears), Zone::Graveyard);
    assert_eq!(damage(state, b2), 2, "the chosen Beast fought");
    assert!(fought(state, b2));
    assert_eq!(damage(state, b1), 0, "the extra Beast fought nothing");
    assert!(!fought(state, b1));
    assert_eq!(fight_completions(&log.events, spell), 1);
}

// --- F2: the controller chooses the matching ---------------------------------

/// V-F2a + V-FOUGHT — CR 608.2d: P0 chooses Bears' Beast; an answer outside the offer, a
/// player, or two picks is refused and leaves the prompt as it was; the last pair (Giant and
/// the other Beast) is bound without a second prompt. Boxing Ring ruling: every creature that
/// fought, fought.
#[test]
fn the_controller_chooses_each_pair_and_the_last_one_is_forced() {
    let TwoCreatureBoard {
        mut runner,
        spell,
        bears,
        giant,
        mut log,
    } = two_creature_board(|_| {});
    let mine = beasts(runner.state(), P0);
    assert_eq!(mine.len(), 2);
    let (b1, b2) = (mine[0], mine[1]);
    let (chooser, subject, eligible) = pairing_prompt(runner.state());
    assert_eq!(chooser, P0);
    assert_eq!(subject, bears, "the first counted creature anchors");
    assert_eq!(sorted(eligible), mine);

    let prompt = runner.state().waiting_for.clone();
    for (case, targets) in [
        ("not offered", vec![TargetRef::Object(giant)]),
        ("a player", vec![TargetRef::Player(P1)]),
        (
            "two picks",
            vec![TargetRef::Object(b1), TargetRef::Object(b2)],
        ),
    ] {
        assert!(
            runner.act(GameAction::SelectTargets { targets }).is_err(),
            "{case} is refused"
        );
        assert_eq!(
            runner.state().waiting_for,
            prompt,
            "{case}: the prompt is unchanged"
        );
    }

    pick(&mut runner, &mut log, b2);
    assert_eq!(
        drive(&mut runner, &mut log, &mut first_candidates),
        Stop::Settled,
        "the last pair is forced: no second prompt"
    );
    assert_completed(&runner, spell);
    let state = runner.state();
    assert_eq!(zone(state, bears), Zone::Graveyard);
    assert_eq!(zone(state, giant), Zone::Graveyard);
    assert_eq!(damage(state, b2), 2, "the chosen Beast fought Bears");
    assert_eq!(damage(state, b1), 3, "the other Beast fought Giant");
    assert_eq!(fight_completions(&log.events, spell), 2);

    // V-FOUGHT: exactly the four fighters, as their fighting incarnations.
    let mut fighters: Vec<ObjectId> = state
        .creatures_fought_this_turn
        .iter()
        .map(|fighter| fighter.object_id)
        .collect();
    fighters.sort_by_key(|id| id.0);
    assert_eq!(fighters, sorted(vec![bears, giant, b1, b2]));
}

/// V-AI3: the AI's candidates at the pairing prompt are exactly one pick per offered Beast,
/// and the engine accepts each.
#[test]
fn ai_candidates_offer_each_pairing_pick() {
    let board = two_creature_board(|_| {});
    let state = board.runner.state();
    let (_, _, eligible) = pairing_prompt(state);
    let mut picks: Vec<ObjectId> = candidate_actions(state)
        .into_iter()
        .filter_map(|candidate| match candidate.action {
            GameAction::SelectTargets { targets } => match targets.as_slice() {
                [TargetRef::Object(id)] => Some(*id),
                other => panic!("a pick of exactly one object, got {other:?}"),
            },
            _ => None,
        })
        .collect();
    picks.sort_by_key(|id| id.0);
    assert_eq!(picks, sorted(eligible.clone()), "one candidate per Beast");
    assert_eq!(picks.len(), 2);
    for id in picks {
        let mut probe = GameRunner::from_state(state.clone());
        assert!(
            probe
                .act(GameAction::SelectTargets {
                    targets: vec![TargetRef::Object(id)],
                })
                .is_ok(),
            "the candidate pick is legal"
        );
    }
}

/// V-F2b — CR 707.2 + CR 614.1c: the Beasts enter as copies of P0's Primal Clay (Mystic
/// Reflection), each making its own as-enters choice: a 3/3 and a 1/6 Wall. The tokens are
/// not interchangeable: P0 sends the Wall to Rumbling Baloth, so both tokens survive.
#[test]
#[ignore = "known limitation, tracked in phase-rs/phase#11451: a copy-entry token batch resumes its parent before its later entrants are created (CR 608.2c)"]
fn the_choice_matters_when_the_created_tokens_differ() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = add_predation(&mut scenario);
    let clay = scenario
        .add_creature_from_oracle(P0, "Primal Clay", 3, 3, PRIMAL_CLAY)
        .id();
    let mystic = scenario
        .add_spell_to_hand_from_oracle(P0, "Mystic Reflection", true, MYSTIC_REFLECTION)
        .id();
    let baloth = scenario.add_creature(P1, "Rumbling Baloth", 4, 4).id();
    let memnite = scenario.add_creature(P1, "Memnite", 1, 1).id();
    let mut runner = scenario.build();
    runner.cast(mystic).target_object(clay).resolve();

    runner.cast(spell).commit();
    let mut shapes = ["3/3", "1/6"].into_iter();
    let mut log = Log::default();
    let stop = drive(
        &mut runner,
        &mut log,
        &mut |state| match &state.waiting_for {
            WaitingFor::NamedChoice { options, .. } => {
                let shape = shapes.next().expect("one as-enters choice per token");
                let choice = options
                    .iter()
                    .find(|option| option.starts_with(shape))
                    .unwrap_or_else(|| panic!("a {shape} mode is offered: {options:?}"))
                    .clone();
                Some(GameAction::ChooseOption { choice })
            }
            _ => None,
        },
    );
    assert_eq!(stop, Stop::Pairing);

    let state = runner.state();
    let tokens = sorted(state.last_created_token_ids.clone());
    assert_eq!(tokens.len(), 2);
    let pt = |id: ObjectId| (state.objects[&id].power, state.objects[&id].toughness);
    let wall = *tokens
        .iter()
        .find(|&&id| pt(id) == (Some(1), Some(6)))
        .expect("reach: one token is the 1/6 Wall");
    let three = *tokens
        .iter()
        .find(|&&id| pt(id) == (Some(3), Some(3)))
        .expect("reach: one token is the 3/3");
    let (chooser, subject, eligible) = pairing_prompt(state);
    assert_eq!((chooser, subject), (P0, baloth));
    assert_eq!(sorted(eligible), tokens);

    pick(&mut runner, &mut log, wall);
    assert_eq!(
        drive(&mut runner, &mut log, &mut first_candidates),
        Stop::Settled
    );
    assert_completed(&runner, spell);
    let state = runner.state();
    assert_eq!(zone(state, wall), Zone::Battlefield, "the Wall survives 4");
    assert_eq!(damage(state, wall), 4);
    assert_eq!(damage(state, baloth), 1, "Baloth was fought by the Wall");
    assert_eq!(zone(state, three), Zone::Battlefield, "the 3/3 survives 1");
    assert_eq!(damage(state, three), 1);
    assert_eq!(zone(state, memnite), Zone::Graveyard);
}

/// V-F2c — CR 614.12 + CR 616.1c + CR 707.2 + CR 701.14b: the Beasts enter as copies of P0's
/// Quicksilver Gargantuan (Mystic Reflection), and each makes the Gargantuan's own copy
/// choice: one copies the animated Mutavault (a land, not a creature; the animation isn't
/// copied), the other copies nothing (a 7/7). The land token is still one of "those tokens":
/// P0 may send it to Grizzly Bears, which is then not fought, and the 7/7 is forced onto Hill
/// Giant.
#[test]
#[ignore = "known limitation, tracked in phase-rs/phase#11451: a copy-entry token batch resumes its parent before its later entrants are created (CR 608.2c)"]
fn a_noncreature_created_token_is_still_a_partner_the_controller_may_choose() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = add_predation(&mut scenario);
    let gargantuan = scenario
        .add_creature_from_oracle(P0, "Quicksilver Gargantuan", 7, 7, QUICKSILVER_GARGANTUAN)
        .id();
    let mutavault = scenario
        .add_land_from_oracle(P0, "Mutavault", MUTAVAULT)
        .id();
    let mystic = scenario
        .add_spell_to_hand_from_oracle(P0, "Mystic Reflection", true, MYSTIC_REFLECTION)
        .id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(
            ManaType::Colorless,
            ObjectId(9_900),
            false,
            vec![],
        )],
    );
    let mut runner = scenario.build();

    let animate = runner.state().objects[&mutavault]
        .abilities
        .iter()
        .position(|ability| !matches!(&*ability.effect, Effect::Mana { .. }))
        .expect("Mutavault's animation ability");
    runner.activate(mutavault, animate).resolve();
    assert!(
        runner.state().objects[&mutavault]
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "reach: Mutavault is a creature"
    );
    runner.cast(mystic).target_object(gargantuan).resolve();

    runner.cast(spell).commit();
    let mut offers = 0;
    let mut log = Log::default();
    let stop = drive(
        &mut runner,
        &mut log,
        &mut |state| match &state.waiting_for {
            WaitingFor::ReplacementChoice {
                kind: ReplacementChoiceKind::OptionalBranch,
                ..
            } => {
                offers += 1;
                // The first token copies; the second copies nothing.
                Some(GameAction::ChooseReplacement {
                    index: usize::from(offers > 1),
                })
            }
            WaitingFor::CopyTargetChoice { valid_targets, .. } => {
                assert!(
                    valid_targets.contains(&mutavault),
                    "the animated Mutavault can be copied: {valid_targets:?}"
                );
                Some(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(mutavault)),
                })
            }
            _ => None,
        },
    );
    assert_eq!(stop, Stop::Pairing);

    let state = runner.state();
    let tokens = sorted(state.last_created_token_ids.clone());
    assert_eq!(tokens.len(), 2);
    let is_creature = |id: ObjectId| {
        state.objects[&id]
            .card_types
            .core_types
            .contains(&CoreType::Creature)
    };
    let land = *tokens
        .iter()
        .find(|&&id| !is_creature(id))
        .expect("reach: one token copied the animated Mutavault and is not a creature");
    let seven = *tokens
        .iter()
        .find(|&&id| is_creature(id))
        .expect("reach: one token copied nothing");
    assert!(
        state.objects[&land]
            .card_types
            .core_types
            .contains(&CoreType::Land),
        "the copy is a land"
    );
    assert_eq!(
        (state.objects[&seven].power, state.objects[&seven].toughness),
        (Some(7), Some(7))
    );
    let (chooser, subject, eligible) = pairing_prompt(state);
    assert_eq!((chooser, subject), (P0, bears));
    assert_eq!(sorted(eligible), tokens, "the noncreature token is offered");

    pick(&mut runner, &mut log, land);
    assert_eq!(
        drive(&mut runner, &mut log, &mut first_candidates),
        Stop::Settled,
        "the 7/7 is forced onto Giant"
    );
    assert_completed(&runner, spell);
    let state = runner.state();
    assert_eq!(damage(state, bears), 0, "the land's pair deals no damage");
    assert!(!fought(state, bears));
    assert_eq!(damage(state, land), 0);
    assert_eq!(zone(state, giant), Zone::Graveyard, "the 7/7 fought Giant");
    assert_eq!(damage(state, seven), 3);
    assert_eq!(zone(state, seven), Zone::Battlefield);
}

/// V-R2: one counted creature and one Beast: the pair is forced, with no prompt.
#[test]
fn a_single_opponent_creature_fights_the_single_beast_without_a_prompt() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = add_predation(&mut scenario);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    let mut log = Log::default();
    assert_eq!(cast_predation(&mut runner, spell, &mut log), Stop::Settled);
    assert_completed(&runner, spell);

    let state = runner.state();
    let mine = beasts(state, P0);
    assert_eq!(mine.len(), 1);
    assert!(fight_hits(&log.events, &[mine[0], bears]).contains(&(mine[0], bears, 4)));
    assert_eq!(zone(state, bears), Zone::Graveyard);
    assert_eq!(damage(state, mine[0]), 2);
}

/// V-R3 — no counted creature: no Beast, no fight, and Neyith of the Dire Hunt draws
/// nothing (the positive control is V-NEY).
#[test]
fn no_opponent_creatures_creates_and_fights_nothing() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = add_predation(&mut scenario);
    scenario.add_creature_from_oracle(P0, "Neyith of the Dire Hunt", 3, 3, NEYITH_OF_THE_DIRE_HUNT);
    scenario.with_library_top(P0, &["Library One", "Library Two"]);
    let mut runner = scenario.build();
    runner.cast(spell).commit();
    let hand_after_cast = hand_size(runner.state(), P0);
    let mut log = Log::default();
    assert_eq!(
        drive(&mut runner, &mut log, &mut first_candidates),
        Stop::Settled
    );
    assert_completed(&runner, spell);

    let state = runner.state();
    assert!(beasts(state, P0).is_empty());
    assert_eq!(fight_completions(&log.events, spell), 0);
    assert!(state.creatures_fought_this_turn.is_empty());
    assert_eq!(hand_size(state, P0), hand_after_cast, "Neyith did not draw");
}

/// V-R4: the caster's own creatures are neither counted nor fought.
#[test]
fn own_creatures_are_not_counted_or_fought() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = add_predation(&mut scenario);
    let mine = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let mut runner = scenario.build();
    let mut log = Log::default();
    assert_eq!(cast_predation(&mut runner, spell, &mut log), Stop::Settled);
    assert_completed(&runner, spell);

    let state = runner.state();
    let beasts = beasts(state, P0);
    assert_eq!(beasts.len(), 1, "only the opponent's creature is counted");
    assert_eq!(zone(state, giant), Zone::Graveyard, "reach: Giant fought");
    assert!(fought(state, giant));
    assert_eq!(damage(state, beasts[0]), 3);
    assert_eq!(damage(state, mine), 0);
    assert!(!fought(state, mine));
}

/// V-MP: the counted creatures span two opponents; the third player, Ezuri's controller,
/// chooses.
#[test]
fn the_caster_matches_creatures_across_two_opponents() {
    let mut scenario = GameScenario::new_n_player(3, 913);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = add_predation(&mut scenario);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let giant = scenario.add_creature(P2, "Hill Giant", 3, 3).id();
    let mut runner = scenario.build();
    let mut log = Log::default();
    assert_eq!(cast_predation(&mut runner, spell, &mut log), Stop::Pairing);

    let mine = beasts(runner.state(), P0);
    assert_eq!(mine.len(), 2);
    let (chooser, subject, eligible) = pairing_prompt(runner.state());
    assert_eq!((chooser, subject), (P0, bears));
    assert_eq!(sorted(eligible), mine);

    let (b1, b2) = (mine[0], mine[1]);
    pick(&mut runner, &mut log, b1);
    assert_eq!(
        drive(&mut runner, &mut log, &mut first_candidates),
        Stop::Settled
    );
    assert_completed(&runner, spell);
    let state = runner.state();
    assert_eq!(damage(state, b1), 2);
    assert_eq!(damage(state, b2), 3);
    assert_eq!(zone(state, bears), Zone::Graveyard);
    assert_eq!(zone(state, giant), Zone::Graveyard);
}

// --- F3: every fight happens at the same time --------------------------------

/// Answers an ordering prompt by applying Lashknife Barrier first.
fn lashknife_first(state: &GameState) -> Option<GameAction> {
    match &state.waiting_for {
        WaitingFor::ReplacementChoice { candidates, .. } => Some(GameAction::ChooseReplacement {
            index: candidates
                .iter()
                .position(|candidate| candidate.source_name == "Lashknife Barrier")
                .unwrap_or(0),
        }),
        _ => None,
    }
}

/// V-F3a — CR 608.2f + CR 616.1: damage to P1's creatures meets Furnace of Rath and
/// Lashknife Barrier. Every order choice of the one batch is made before any fight damage is
/// dealt, and every fight completes after the last damage.
#[test]
fn every_fight_damage_choice_is_settled_before_any_fight_damage() {
    let TwoCreatureBoard {
        mut runner,
        spell,
        bears,
        giant,
        mut log,
    } = two_creature_board(|scenario| {
        scenario.add_enchantment_from_oracle(P1, "Furnace of Rath", FURNACE_OF_RATH);
        scenario.add_enchantment_from_oracle(P1, "Lashknife Barrier", LASHKNIFE_BARRIER);
    });
    let mine = beasts(runner.state(), P0);
    let (b1, b2) = (mine[0], mine[1]);
    assert_eq!(pairing_prompt(runner.state()).1, bears);
    let before_batch = log.events.len();
    pick(&mut runner, &mut log, b2);
    assert_eq!(
        drive(&mut runner, &mut log, &mut lashknife_first),
        Stop::Settled
    );
    assert_completed(&runner, spell);

    let among = [bears, giant, b1, b2];
    let damage_at: Vec<usize> = log
        .events
        .iter()
        .enumerate()
        .skip(before_batch)
        .filter(|(_, event)| !fight_hits(std::slice::from_ref(event), &among).is_empty())
        .map(|(index, _)| index)
        .collect();
    let answers: Vec<usize> = log
        .replacement_answers
        .iter()
        .copied()
        .filter(|&at| at >= before_batch)
        .collect();
    assert!(
        !answers.is_empty() && !damage_at.is_empty(),
        "reach: the batch asked an order choice and dealt fight damage"
    );
    let last_answer = *answers.last().expect("an answer");
    assert!(
        damage_at.iter().all(|&at| at >= last_answer),
        "(a) no fight damage precedes the last order answer"
    );
    let last_damage = *damage_at.last().expect("fight damage");
    let completions: Vec<usize> = log
        .events
        .iter()
        .enumerate()
        .filter(|(_, event)| fight_completions(std::slice::from_ref(event), spell) == 1)
        .map(|(index, _)| index)
        .collect();
    assert_eq!(completions.len(), 2);
    assert!(
        completions.iter().all(|&at| at > last_damage),
        "(b) every fight completes after the last fight damage"
    );

    // Lashknife then Furnace: (4 − 1) × 2 = 6 to each of P1's creatures.
    let hits = fight_hits(&log.events, &among);
    assert!(hits.contains(&(b2, bears, 6)), "{hits:?}");
    assert!(hits.contains(&(b1, giant, 6)), "{hits:?}");
    let state = runner.state();
    assert_eq!(zone(state, bears), Zone::Graveyard);
    assert_eq!(zone(state, giant), Zone::Graveyard);
}

/// V-F3b — CR 608.2h + CR 702.15b + CR 702.2b: amounts are read once (ruling: "The power of
/// the creatures when the effect resolves is used"). Serra Avatar deals 20 even though
/// Nighthawk's lifelink raises P1's life in the same batch; Nighthawk's deathtouch destroys
/// its Beast.
#[test]
fn simultaneous_fights_read_power_once_beside_lifelink() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = add_predation(&mut scenario);
    let nighthawk = scenario
        .add_creature_from_oracle(P1, "Vampire Nighthawk", 2, 3, VAMPIRE_NIGHTHAWK)
        .id();
    let avatar = scenario
        .add_creature_from_oracle(P1, "Serra Avatar", 0, 0, SERRA_AVATAR)
        .id();
    scenario.with_life(P1, 20);
    let mut runner = scenario.build();
    let mut log = Log::default();
    assert_eq!(cast_predation(&mut runner, spell, &mut log), Stop::Pairing);
    let mine = beasts(runner.state(), P0);
    let (b1, b2) = (mine[0], mine[1]);
    assert_eq!(pairing_prompt(runner.state()).1, nighthawk);

    pick(&mut runner, &mut log, b2);
    assert_eq!(
        drive(&mut runner, &mut log, &mut first_candidates),
        Stop::Settled
    );
    assert_completed(&runner, spell);
    let state = runner.state();
    let life = state.players.iter().find(|p| p.id == P1).expect("P1").life;
    assert_eq!(life, 22, "reach: Nighthawk's lifelink");
    let hits = fight_hits(&log.events, &[nighthawk, avatar, b1, b2]);
    assert!(hits.contains(&(avatar, b1, 20)), "{hits:?}");
    assert!(!on_battlefield(state, b1), "B1 was dealt 20");
    assert!(!on_battlefield(state, b2), "deathtouch");
    assert_eq!(zone(state, avatar), Zone::Battlefield);
    assert_eq!(damage(state, avatar), 4);
}

/// V-NEY — ruling: "You draw just one card as Neyith's first ability resolves, no matter how
/// many creatures you control fought or became blocked."
#[test]
fn two_fights_in_one_batch_draw_one_card_with_neyith() {
    let TwoCreatureBoard {
        mut runner,
        spell,
        mut log,
        ..
    } = two_creature_board(|scenario| {
        scenario.add_creature_from_oracle(
            P0,
            "Neyith of the Dire Hunt",
            3,
            3,
            NEYITH_OF_THE_DIRE_HUNT,
        );
        scenario.with_library_top(P0, &["Library One", "Library Two"]);
    });
    let hand_at_prompt = hand_size(runner.state(), P0);
    let mine = beasts(runner.state(), P0);
    pick(&mut runner, &mut log, mine[0]);
    assert_eq!(
        drive(&mut runner, &mut log, &mut first_candidates),
        Stop::Settled
    );
    assert_completed(&runner, spell);
    assert_eq!(
        fight_completions(&log.events, spell),
        2,
        "reach: two fights"
    );
    assert_eq!(
        hand_size(runner.state(), P0),
        hand_at_prompt + 1,
        "one draw"
    );
}

/// V-PRI — ruling: "Players can't cast spells or activate any abilities in between the Beasts
/// entering the battlefield and fighting the other creatures." CR 603.3: Cathars' Crusade's
/// triggers wait until a player would receive priority, after the fights.
#[test]
fn enter_triggers_wait_until_the_fights_are_done() {
    let TwoCreatureBoard {
        mut runner,
        spell,
        bears,
        giant,
        mut log,
    } = two_creature_board(|scenario| {
        scenario.add_enchantment_from_oracle(P0, "Cathars' Crusade", CATHARS_CRUSADE);
    });
    let mine = beasts(runner.state(), P0);
    let counters = |state: &GameState, id: ObjectId| {
        state.objects[&id]
            .counters
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0)
    };
    let state = runner.state();
    assert!(
        state.stack.iter().all(|entry| entry.source_id == spell),
        "no trigger is on the stack at the pairing prompt"
    );
    assert!(mine.iter().all(|&b| counters(state, b) == 0));

    pick(&mut runner, &mut log, mine[0]);
    let hits = fight_hits(&log.events, &[bears, giant, mine[0], mine[1]]);
    assert!(hits.contains(&(mine[0], bears, 4)), "{hits:?}");
    assert!(hits.contains(&(mine[1], giant, 4)), "{hits:?}");
    let mut ordered = 0;
    assert_eq!(
        drive(
            &mut runner,
            &mut log,
            &mut |state| match &state.waiting_for {
                WaitingFor::OrderTriggers { triggers, .. } => {
                    ordered += 1;
                    Some(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                }
                _ => None,
            }
        ),
        Stop::Settled
    );
    assert_eq!(
        ordered, 1,
        "reach: P0 ordered the two Crusade triggers after the fights"
    );
    assert_completed(&runner, spell);
    let state = runner.state();
    for &beast in &mine {
        assert_eq!(
            counters(state, beast),
            2,
            "reach: each Crusade trigger resolved after the fights"
        );
    }
}

// --- F4: the pairing record persists ----------------------------------------

fn find_key(value: &Value, key: &str) -> bool {
    match value {
        Value::Object(map) => map
            .iter()
            .any(|(name, child)| name == key || find_key(child, key)),
        Value::Array(items) => items.iter().any(|item| find_key(item, key)),
        _ => false,
    }
}

fn find_string(value: &Value, needle: &str) -> bool {
    match value {
        Value::String(text) => text == needle,
        Value::Object(map) => map
            .iter()
            .any(|(name, child)| name == needle || find_string(child, needle)),
        Value::Array(items) => items.iter().any(|item| find_string(item, needle)),
        _ => false,
    }
}

fn strip_key(value: &mut Value, key: &str) {
    match value {
        Value::Object(map) => {
            map.remove(key);
            map.values_mut().for_each(|child| strip_key(child, key));
        }
        Value::Array(items) => items.iter_mut().for_each(|item| strip_key(item, key)),
        _ => {}
    }
}

fn restore(saved: Value) -> Result<GameRunner, String> {
    let restored = serde_json::from_value::<PersistedGameState>(saved)
        .map_err(|error| error.to_string())?
        .prepare_for_restore(PersistedRestoreFinalization::Immediate)
        .map_err(|error| format!("{error:?}"))?
        .finalize_immediately()
        .map_err(|error| format!("{error:?}"))?;
    Ok(GameRunner::from_state(restored))
}

/// V-F4c: a matching paused at its second prompt is saved and restored with its record, and
/// finishes as the unsaved one would. Stripping the record from the save changes the outcome,
/// so the record is what persists the matching.
#[test]
fn a_matching_paused_between_picks_survives_a_save_and_restore() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = add_predation(&mut scenario);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let memnite = scenario.add_creature(P1, "Memnite", 1, 1).id();
    let mut runner = scenario.build();
    let mut log = Log::default();
    assert_eq!(cast_predation(&mut runner, spell, &mut log), Stop::Pairing);
    let mine = beasts(runner.state(), P0);
    assert_eq!(mine.len(), 3);
    let (b1, b2, b3) = (mine[0], mine[1], mine[2]);
    assert_eq!(pairing_prompt(runner.state()).1, bears);
    pick(&mut runner, &mut log, b3);
    assert_eq!(
        drive(&mut runner, &mut log, &mut first_candidates),
        Stop::Pairing
    );
    let (_, subject, eligible) = pairing_prompt(runner.state());
    assert_eq!(subject, giant);
    assert_eq!(sorted(eligible), vec![b1, b2]);

    let saved = serde_json::to_value(PersistedGameState::Raw(Box::new(runner.state().clone())))
        .expect("the paused matching serializes");
    assert_eq!(
        saved["resolution_state_version"],
        RESOLUTION_STATE_WIRE_VERSION
    );
    assert!(
        find_key(&saved, "fight_pairing"),
        "reach: the record is saved"
    );
    let record = |state: &GameState| {
        state
            .active_ability_continuation()
            .and_then(|continuation| continuation.chain.context.fight_pairing.clone())
    };
    let before = record(runner.state());
    assert!(before.is_some(), "the parked Fight node holds the record");

    let finish = |mut runner: GameRunner| -> Result<(u32, u32, u32, GameRunner), String> {
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(b1)],
            })
            .map_err(|error| format!("{error:?}"))?;
        let mut log = Log::default();
        let stop = drive(&mut runner, &mut log, &mut first_candidates);
        if stop != Stop::Settled {
            return Err(format!("stopped at {stop:?}"));
        }
        let state = runner.state();
        Ok((
            damage(state, b3),
            damage(state, b1),
            damage(state, b2),
            runner,
        ))
    };

    let restored = restore(saved.clone()).expect("the save restores");
    assert_eq!(restored.state().waiting_for, runner.state().waiting_for);
    assert_eq!(record(restored.state()), before, "the record round-trips");
    let (d3, d1, d2, restored) = finish(restored).expect("the restored matching finishes");
    assert_eq!((d3, d1, d2), (2, 3, 1));
    assert_completed(&restored, spell);
    for creature in [bears, giant, memnite] {
        assert_eq!(zone(restored.state(), creature), Zone::Graveyard);
    }

    // Hostile: the same save without the record.
    let mut stripped = saved;
    strip_key(&mut stripped, "fight_pairing");
    assert!(!find_key(&stripped, "fight_pairing"));
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        restore(stripped).and_then(finish)
    }));
    match outcome {
        Ok(Ok((d3, d1, d2, _))) => assert_ne!(
            (d3, d1, d2),
            (2, 3, 1),
            "without the record the matching cannot finish as chosen"
        ),
        Ok(Err(error)) => eprintln!("V-F4c hostile: the stripped save fails: {error}"),
        Err(_) => eprintln!("V-F4c hostile: the stripped save panics"),
    }
}

/// V-P3: no viewer projection carries the parked matching record or a parked damage batch,
/// while the persisted state does; the pairing prompt's subject reaches the chooser.
#[test]
fn viewer_projections_carry_neither_the_record_nor_the_parked_batch() {
    let projections = |state: &GameState| -> Vec<Value> {
        [
            filter_state_for_viewer(state, P0),
            filter_state_for_viewer(state, P1),
            filter_state_for_unseated_viewer(state),
        ]
        .iter()
        .map(|projected| serde_json::to_value(projected).expect("a projection serializes"))
        .collect()
    };

    // At the pairing prompt.
    let board = two_creature_board(|_| {});
    let state = board.runner.state();
    let raw = serde_json::to_value(PersistedGameState::Raw(Box::new(state.clone())))
        .expect("the state serializes");
    assert!(
        find_key(&raw, "fight_pairing"),
        "reach: the record is parked"
    );
    for projected in projections(state) {
        assert!(!find_key(&projected, "fight_pairing"));
        assert!(!find_string(&projected, "ResumeDamageBatch"));
    }
    match filter_state_for_viewer(state, P0).waiting_for {
        WaitingFor::ChooseObjectsSelection {
            decision_subject_id,
            ..
        } => assert_eq!(decision_subject_id, Some(board.bears)),
        other => panic!("the chooser sees the pairing prompt, got {other:?}"),
    }

    // At a mid-batch order choice.
    let TwoCreatureBoard {
        mut runner,
        mut log,
        ..
    } = two_creature_board(|scenario| {
        scenario.add_enchantment_from_oracle(P1, "Furnace of Rath", FURNACE_OF_RATH);
        scenario.add_enchantment_from_oracle(P1, "Lashknife Barrier", LASHKNIFE_BARRIER);
    });
    let mine = beasts(runner.state(), P0);
    pick(&mut runner, &mut log, mine[1]);
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }),
        "reach: the batch paused, got {:?}",
        state.waiting_for
    );
    let raw = serde_json::to_value(PersistedGameState::Raw(Box::new(state.clone())))
        .expect("the state serializes");
    assert!(
        find_string(&raw, "ResumeDamageBatch") && find_key(&raw, "occurrences"),
        "reach: the parked batch and its two occurrences are persisted"
    );
    for projected in projections(state) {
        assert!(!find_key(&projected, "fight_pairing"));
        assert!(!find_string(&projected, "ResumeDamageBatch"));
    }
}
