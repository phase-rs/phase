//! Casts the AI starts and cannot finish, and what it does after taking one back.
//!
//! Fire Covenant was paid for, undone and cast again up to four times in one turn:
//! the AI read its announced X as 0, refused every creature, announced no target,
//! and was then asked for a division that has no answer. Fireball was undone when
//! the AI chose a second target it could not pay for. Every board here uses real
//! cards and prompts the engine issues.
// The auto-trait (`Send`) proof for the im-backed `GameState` exceeds the default
// recursion limit of 128 (a future-incompatibility error on newer toolchains).
#![recursion_limit = "512"]

use std::sync::Arc;

use engine::ai_support::AiDecisionContract;
use engine::game::perf_counters;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use phase_ai::config::{create_config, AiConfig, AiDifficulty, Platform};
use phase_ai::{
    choose_action, choose_action_with_session, score_candidates, select_from_worker_scores,
    AiSession,
};
use rand::rngs::SmallRng;
use rand::SeedableRng;

const FIRE_COVENANT: &str = "As an additional cost to cast this spell, pay X life.\nFire Covenant deals X damage divided as you choose among any number of target creatures.";
const FIREBALL: &str = "This spell costs {1} more to cast for each target beyond the first.\nFireball deals X damage divided evenly, rounded down, among any number of targets.";
const JACE_BELEREN: &str = "[+2]: Each player draws a card.\n[−1]: Target player draws a card.\n[−10]: Target player mills twenty cards.";
const TWINFLAME: &str = "Strive — This spell costs {2}{R} more to cast for each target beyond the first.\nChoose any number of target creatures you control. For each of them, create a token that's a copy of that creature, except it has haste. Exile those tokens at the beginning of the next end step.";
const DARKSTEEL_MYR: &str = "Indestructible (Damage and effects that say \"destroy\" don't destroy this creature. If its toughness is 0 or less, it still dies.)";
const TOLARIAN_TERROR: &str = "This spell costs {1} less to cast for each instant and sorcery card in your graveyard.\nWard {2} (Whenever this creature becomes the target of a spell or ability an opponent controls, counter it unless that player pays {2}.)";
const POLUKRANOS: &str = "{X}{X}{G}: Monstrosity X. (If this creature isn't monstrous, put X +1/+1 counters on it and it becomes monstrous.)\nWhen Polukranos becomes monstrous, it deals X damage divided as you choose among any number of target creatures your opponents control. Each of those creatures deals damage equal to its power to Polukranos.";
const MURDER: &str = "Destroy target creature.";

const LEVELS: [AiDifficulty; 3] = [
    AiDifficulty::Medium,
    AiDifficulty::Hard,
    AiDifficulty::VeryHard,
];
const SEEDS: std::ops::Range<u64> = 0..12;
/// For the boards that play several turns, or a turn with many divisions to search.
const FEWER_SEEDS: std::ops::Range<u64> = 0..4;

/// `LARGE_BOARD_FAST_PRIORITY_BATTLEFIELD_OBJECTS` in `search.rs`: a main phase with
/// this many permanents is answered without a search.
const LARGE_BOARD: usize = 128;

/// Measurement mode: the search is bounded by nodes, never by wall-clock.
fn config(difficulty: AiDifficulty) -> AiConfig {
    create_config(difficulty, Platform::Native).into_measurement(42)
}

fn cost(generic: u32, shards: &[ManaCostShard]) -> ManaCost {
    ManaCost::Cost {
        generic,
        shards: shards.to_vec(),
    }
}

/// The AI's main phase, with stocked libraries, so no line ends by drawing from an empty one.
fn board(lands: &[ManaColor]) -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Forest"; 30]);
    scenario.with_library_top(P1, &["Forest"; 30]);
    for &color in lands {
        scenario.add_basic_land(P0, color);
    }
    scenario
}

fn cast(state: &GameState, spell: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id: spell,
        card_id: state.objects[&spell].card_id,
        targets: Vec::new(),
        payment_mode: CastPaymentMode::Auto,
    }
}

fn is_cast_of(action: &GameAction, spell: ObjectId) -> bool {
    matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell)
}

/// What the AI did with one spell during its own turn.
#[derive(Debug, Default)]
struct Turn {
    casts: usize,
    cancels: usize,
    announced: Vec<u32>,
}

/// Plays one turn with the AI in one session; P1 only passes and answers its own prompts.
/// Returns what the AI did and the state in which the next turn begins.
fn play_turn(
    state: &GameState,
    spell: ObjectId,
    difficulty: AiDifficulty,
    seed: u64,
    session: &Arc<AiSession>,
) -> (Turn, GameState) {
    let config = config(difficulty);
    let mut rng = SmallRng::seed_from_u64(seed);
    let mut runner = GameRunner::from_state(state.clone());
    let mut turn = Turn::default();
    let number = state.turn_number;
    for _ in 0..120 {
        let state = runner.state();
        if state.turn_number != number || matches!(state.waiting_for, WaitingFor::GameOver { .. }) {
            return (turn, state.clone());
        }
        let action = match (&state.waiting_for, state.waiting_for.acting_player()) {
            (WaitingFor::Priority { .. }, Some(P1)) => GameAction::PassPriority,
            (_, Some(P0)) => choose_action_with_session(state, P0, &config, &mut rng, session)
                .expect("the AI answers its own prompt"),
            (_, Some(P1)) => choose_action(state, P1, &config, &mut rng).expect("P1 answers"),
            (other, _) => panic!("unexpected prompt {other:?}"),
        };
        turn.casts += usize::from(is_cast_of(&action, spell));
        turn.cancels += usize::from(action == GameAction::CancelCast);
        if let GameAction::ChooseX { value } = action {
            turn.announced.push(value);
        }
        runner.act(action).expect("the engine accepts the action");
    }
    panic!("{difficulty:?} seed {seed}: the turn never ended, {turn:?}");
}

fn play_fresh_turn(
    state: &GameState,
    spell: ObjectId,
    level: AiDifficulty,
    seed: u64,
) -> (Turn, GameState) {
    play_turn(state, spell, level, seed, &AiSession::arc_from_game(state))
}

/// The score of every target answer at the current prompt; `None` for a rejected one.
/// VeryEasy does not search, so its scores are the policy verdicts themselves.
fn target_verdicts(state: &GameState) -> Vec<(Option<TargetRef>, Option<f64>)> {
    assert!(
        matches!(
            state.waiting_for,
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. }
        ),
        "reach guard: a target prompt, got {:?}",
        state.waiting_for
    );
    let config = config(AiDifficulty::VeryEasy);
    assert!(!config.search.enabled, "reach guard: scores are verdicts");
    score_candidates(state, P0, &config)
        .into_iter()
        .filter_map(|(action, score)| match action {
            GameAction::ChooseTarget { target } => {
                Some((target, score.is_finite().then_some(score)))
            }
            _ => None,
        })
        .collect()
}

/// Whether the AI rejects `target`, which the engine must offer.
fn rejects(state: &GameState, target: TargetRef) -> bool {
    let verdicts = target_verdicts(state);
    let (_, verdict) = verdicts
        .iter()
        .find(|(offered, _)| *offered == Some(target.clone()))
        .unwrap_or_else(|| panic!("reach guard: {target:?} must be offered, got {verdicts:?}"));
    verdict.is_none()
}

fn act(runner: &mut GameRunner, action: GameAction) {
    let name = format!("{action:?}");
    runner
        .act(action)
        .unwrap_or_else(|error| panic!("{name}: {error:?}"));
}

/// The opposing creatures of a Fire Covenant board.
#[derive(Clone, Copy)]
enum Victim {
    GrizzlyBears,
    HillGiant,
    DarksteelMyr,
    TolarianTerror,
    Vizzerdrix,
}

fn fire_covenant(life: i32, victims: &[Victim]) -> (GameState, ObjectId, Vec<ObjectId>) {
    fire_covenant_with_spare_lands(life, victims, 0)
}

/// Fire Covenant itself uses three lands; the AI also controls `spare` others.
fn fire_covenant_with_spare_lands(
    life: i32,
    victims: &[Victim],
    spare: usize,
) -> (GameState, ObjectId, Vec<ObjectId>) {
    let mut lands = vec![ManaColor::Black, ManaColor::Black, ManaColor::Red];
    lands.extend(vec![ManaColor::Red; spare]);
    let mut scenario = board(&lands);
    scenario.with_life(P0, life);
    let victims = victims
        .iter()
        .map(|victim| match victim {
            Victim::GrizzlyBears => scenario.add_creature(P1, "Grizzly Bears", 2, 2).id(),
            Victim::HillGiant => scenario.add_creature(P1, "Hill Giant", 3, 3).id(),
            Victim::Vizzerdrix => scenario.add_creature(P1, "Vizzerdrix", 6, 6).id(),
            Victim::DarksteelMyr => {
                let mut myr = scenario.add_creature(P1, "Darksteel Myr", 0, 1);
                myr.from_oracle_text_with_keywords(&["Indestructible"], DARKSTEEL_MYR);
                myr.id()
            }
            Victim::TolarianTerror => {
                let mut terror = scenario.add_creature(P1, "Tolarian Terror", 5, 5);
                terror.from_oracle_text_with_keywords(&["Ward"], TOLARIAN_TERROR);
                terror.id()
            }
        })
        .collect();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Fire Covenant", true, FIRE_COVENANT)
        .with_mana_cost(cost(1, &[ManaCostShard::Black, ManaCostShard::Red]))
        .id();
    (scenario.build().state().clone(), spell, victims)
}

fn fire_covenant_at_targets(x: u32) -> (GameState, ObjectId) {
    let (state, spell, victims) = fire_covenant(20, &[Victim::GrizzlyBears]);
    let mut runner = GameRunner::from_state(state);
    let action = cast(runner.state(), spell);
    act(&mut runner, action);
    act(&mut runner, GameAction::ChooseX { value: x });
    (runner.state().clone(), victims[0])
}

/// CR 601.2b: X is announced before targets, so the target prompt knows the damage.
#[test]
fn fire_covenant_targets_the_creature_its_x_kills() {
    let (state, bears) = fire_covenant_at_targets(2);
    assert!(!rejects(&state, TargetRef::Object(bears)));
    for level in LEVELS {
        for seed in SEEDS {
            assert_eq!(
                choose_action(
                    &state,
                    P0,
                    &config(level),
                    &mut SmallRng::seed_from_u64(seed)
                ),
                Some(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(bears))
                }),
                "{level:?} seed {seed}"
            );
        }
    }
}

#[test]
fn fire_covenant_refuses_a_creature_its_x_cannot_kill() {
    let (state, bears) = fire_covenant_at_targets(1);
    assert!(rejects(&state, TargetRef::Object(bears)));
}

/// CR 107.3a + CR 601.2d: the same reading at a triggered ability's target prompt.
#[test]
fn polukranos_targets_the_creature_its_x_kills() {
    for (x, rejected) in [(1, true), (2, false)] {
        let mut scenario = board(&[ManaColor::Green; 5]);
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let polukranos = scenario
            .add_creature_from_oracle(P0, "Polukranos, World Eater", 5, 5, POLUKRANOS)
            .id();
        let mut runner = scenario.build();
        act(
            &mut runner,
            GameAction::ActivateAbility {
                source_id: polukranos,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            },
        );
        act(&mut runner, GameAction::ChooseX { value: x });
        for _ in 0..4 {
            if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                act(&mut runner, GameAction::PassPriority);
            }
        }
        assert_eq!(
            rejects(runner.state(), TargetRef::Object(bears)),
            rejected,
            "X={x}"
        );
    }
}

/// The report: one cast, never taken back, and it kills when its X can.
fn assert_cast_once_and_kills(victims: &[Victim], seeds: std::ops::Range<u64>) {
    let (state, spell, creatures) = fire_covenant(20, victims);
    for level in LEVELS {
        for seed in seeds.clone() {
            let (turn, end) = play_fresh_turn(&state, spell, level, seed);
            let run = format!("{level:?} seed {seed}: {turn:?}");
            assert_eq!((turn.casts, turn.cancels), (1, 0), "{run}");
            let died = creatures.iter().any(|id| !end.battlefield.contains(id));
            // Medium samples its X, so it can announce one too small to kill.
            assert_eq!(died, turn.announced[0] >= 2, "{run}");
            assert!(died || level == AiDifficulty::Medium, "{run}");
        }
    }
}

#[test]
fn fire_covenant_is_cast_once_at_one_creature() {
    assert_cast_once_and_kills(&[Victim::GrizzlyBears], SEEDS);
}

#[test]
fn fire_covenant_is_cast_once_at_three_creatures() {
    assert_cast_once_and_kills(&[Victim::GrizzlyBears; 3], FEWER_SEEDS);
}

#[test]
fn fire_covenant_is_cast_once_beside_an_indestructible_creature() {
    assert_cast_once_and_kills(&[Victim::GrizzlyBears, Victim::DarksteelMyr], FEWER_SEEDS);
}

/// Life that buys no kill is not paid: the only opposing creature is indestructible, or
/// is too big for the life the AI can spend.
#[test]
fn fire_covenant_pays_no_life_when_it_can_kill_nothing() {
    for (life, victim) in [(20, Victim::DarksteelMyr), (4, Victim::Vizzerdrix)] {
        let (state, spell, _) = fire_covenant(life, &[victim]);
        let mut runner = GameRunner::from_state(state.clone());
        let action = cast(runner.state(), spell);
        act(&mut runner, action);
        let scores = score_candidates(runner.state(), P0, &config(AiDifficulty::VeryEasy));
        for (action, score) in &scores {
            let GameAction::ChooseX { value } = action else {
                panic!("reach guard: an X prompt, got {action:?}");
            };
            assert_eq!(score.is_finite(), *value == 0, "X={value} at {life} life");
        }
        assert_eq!(
            scores.len() as i32,
            life + 1,
            "reach guard: every X is judged"
        );
        for level in LEVELS {
            for seed in SEEDS {
                let (turn, end) = play_fresh_turn(&state, spell, level, seed);
                assert!(
                    turn.announced.iter().all(|&x| x == 0) && turn.cancels == 0,
                    "{level:?} seed {seed} at {life} life: {turn:?}"
                );
                assert_eq!(end.players[0].life, life);
            }
        }
    }
}

/// At 20 life, every X up to `most` stays allowed, and none above it is ever paid.
fn assert_pays_at_most(victims: &[Victim], spare_lands: usize, most: u32) {
    let (state, spell, _) = fire_covenant_with_spare_lands(20, victims, spare_lands);
    let mut runner = GameRunner::from_state(state);
    let action = cast(runner.state(), spell);
    act(&mut runner, action);
    let state = runner.state();
    let scores = score_candidates(state, P0, &config(AiDifficulty::VeryEasy));
    assert_eq!(scores.len(), 21, "reach guard: every X is judged");
    let allowed: Vec<u32> = scores
        .into_iter()
        .filter(|(_, score)| score.is_finite())
        .map(|(action, _)| match action {
            GameAction::ChooseX { value } => value,
            other => panic!("reach guard: an X prompt, got {other:?}"),
        })
        .collect();
    assert_eq!(allowed, (0..=most).collect::<Vec<_>>());
    for level in LEVELS {
        for seed in 0..24 {
            let mut rng = SmallRng::seed_from_u64(seed);
            let Some(GameAction::ChooseX { value }) =
                choose_action(state, P0, &config(level), &mut rng)
            else {
                panic!("{level:?} seed {seed}: expected an X");
            };
            assert!(value <= most, "{level:?} seed {seed} paid {value}");
        }
    }
}

/// CR 601.2d: life beyond what kills every creature buys no further kill.
#[test]
fn fire_covenant_pays_no_more_life_than_its_kills_need() {
    assert_pays_at_most(&[Victim::GrizzlyBears], 0, 2);
    assert_pays_at_most(&[Victim::GrizzlyBears, Victim::HillGiant], 0, 5);
}

/// CR 702.21a: Fire Covenant would be countered for targeting the Terror, so it kills the
/// 2/2 only.
#[test]
fn fire_covenant_pays_no_life_for_a_ward_it_cannot_pay() {
    assert_pays_at_most(&[Victim::GrizzlyBears, Victim::TolarianTerror], 0, 2);
}

#[test]
fn fire_covenant_pays_no_life_when_its_only_target_has_a_ward_it_cannot_pay() {
    assert_pays_at_most(&[Victim::TolarianTerror], 0, 0);
}

/// Three of the five lands pay for Fire Covenant, and the other two for the ward.
#[test]
fn fire_covenant_pays_life_for_a_ward_it_can_pay() {
    assert_pays_at_most(&[Victim::GrizzlyBears, Victim::TolarianTerror], 1, 2);
    assert_pays_at_most(&[Victim::GrizzlyBears, Victim::TolarianTerror], 2, 7);
}

fn fireball(lands: usize) -> (GameState, ObjectId, ObjectId) {
    let mut scenario = board(&vec![ManaColor::Red; lands]);
    let wall = scenario.add_creature(P1, "Horned Turtle", 1, 4).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Fireball", false, FIREBALL)
        .with_mana_cost(cost(0, &[ManaCostShard::X, ManaCostShard::Red]))
        .id();
    (scenario.build().state().clone(), spell, wall)
}

/// CR 601.2f: Fireball for 2 costs {2}{R}, and {1} more with a second target.
#[test]
fn fireball_rejects_a_second_target_it_cannot_pay_for() {
    for (lands, rejected) in [(3, true), (4, false)] {
        let (state, spell, turtle) = fireball(lands);
        let mut runner = GameRunner::from_state(state);
        let action = cast(runner.state(), spell);
        act(&mut runner, action);
        act(&mut runner, GameAction::ChooseX { value: 2 });
        assert!(!rejects(runner.state(), TargetRef::Player(P1)));
        act(
            &mut runner,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(turtle)),
            },
        );
        assert_eq!(
            rejects(runner.state(), TargetRef::Player(P1)),
            rejected,
            "{lands} lands"
        );
        assert!(
            target_verdicts(runner.state())
                .iter()
                .any(|(target, verdict)| target.is_none() && verdict.is_some()),
            "stopping at one target stays available"
        );
    }
}

/// P0's Fireball for `x`, with `first` chosen and any further target still to be.
fn fireball_aimed_at(mut scenario: GameScenario, x: u32, first: TargetRef) -> GameRunner {
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Fireball", false, FIREBALL)
        .with_mana_cost(cost(0, &[ManaCostShard::X, ManaCostShard::Red]))
        .id();
    let mut runner = scenario.build();
    let action = cast(runner.state(), spell);
    act(&mut runner, action);
    act(&mut runner, GameAction::ChooseX { value: x });
    let target = Some(first);
    act(&mut runner, GameAction::ChooseTarget { target });
    runner
}

/// Fireball's damage is divided evenly, so each further target shrinks every share. The
/// AI refuses one that spares a creature already targeted, that survives its own share, or
/// that leaves nobody any damage.
#[test]
fn fireball_rejects_a_target_that_wastes_its_damage() {
    for (x, first, second, rejected) in [
        (4, (4, 4), (2, 2), true),
        (4, (2, 2), (3, 3), true),
        (1, (1, 1), (1, 1), true),
        (4, (2, 2), (2, 2), false),
    ] {
        let mut scenario = board(&[ManaColor::Red; 6]);
        let [first_id, second_id] = [first, second]
            .map(|(power, toughness)| scenario.add_vanilla(P1, power, toughness))
            .map(TargetRef::Object);
        let runner = fireball_aimed_at(scenario, x, first_id);
        assert_eq!(
            rejects(runner.state(), second_id),
            rejected,
            "X = {x}, a {first:?} and then a {second:?}"
        );
        assert!(
            target_verdicts(runner.state())
                .iter()
                .any(|(target, verdict)| target.is_none() && verdict.is_some()),
            "stopping at one target stays available"
        );
    }
}

/// CR 120.3c + CR 704.5i: with X = 4, a second target cuts the share of a targeted
/// planeswalker from 4 to 2. The AI refuses a Grizzly Bears that spares one with 4 loyalty,
/// and takes it when the planeswalker dies or survives either way. Loyalty lost is worth
/// damage that doesn't kill, unless it spares the creature already targeted.
#[test]
fn fireball_does_not_spare_a_targeted_planeswalker() {
    for (loyalty, creature, planeswalker_first, rejected) in [
        (4, (2, 2), true, true),
        (2, (2, 2), true, false),
        (5, (2, 2), true, false),
        (4, (2, 2), false, false),
        (4, (3, 3), false, true),
    ] {
        let mut scenario = board(&[ManaColor::Red; 6]);
        let jace = scenario
            .add_planeswalker_from_oracle(P1, "Jace Beleren", "Jace", loyalty, JACE_BELEREN)
            .id();
        let creature_id = scenario.add_vanilla(P1, creature.0, creature.1);
        let mut targets = [jace, creature_id].map(TargetRef::Object);
        if !planeswalker_first {
            targets.reverse();
        }
        let [first, second] = targets;
        let runner = fireball_aimed_at(scenario, 4, first);
        assert_eq!(
            rejects(runner.state(), second),
            rejected,
            "Jace at {loyalty} and a {creature:?}, Jace first: {planeswalker_first}"
        );
    }
}

/// CR 704.5a: with X = 4, a second target cuts the share of a targeted Centaur Courser
/// from a lethal 4 to 2, but those 2 eliminate an opponent at 2 life. The AI takes the win.
#[test]
fn fireball_adds_the_opponent_its_smaller_share_eliminates() {
    for (life, rejected) in [(2, false), (3, true)] {
        let mut scenario = board(&[ManaColor::Red; 6]);
        scenario.with_life(P1, life);
        let courser = scenario.add_creature(P1, "Centaur Courser", 3, 3).id();
        let runner = fireball_aimed_at(scenario, 4, TargetRef::Object(courser));
        let opponent = TargetRef::Player(P1);
        assert_eq!(rejects(runner.state(), opponent.clone()), rejected);
        for difficulty in LEVELS {
            for seed in FEWER_SEEDS {
                let mut rng = SmallRng::seed_from_u64(seed);
                let action = choose_action(runner.state(), P0, &config(difficulty), &mut rng);
                let target = (!rejected).then(|| opponent.clone());
                assert_eq!(
                    action,
                    Some(GameAction::ChooseTarget { target }),
                    "{difficulty:?}, seed {seed}, opponent at {life}"
                );
            }
        }
    }
}

/// With X = 4, adding an opponent at 2 life would spare the targeted one at 4 life.
#[test]
fn fireball_does_not_trade_one_opponent_for_another() {
    let other = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..6 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    scenario.with_life(P1, 4);
    scenario.with_life(other, 2);
    let runner = fireball_aimed_at(scenario, 4, TargetRef::Player(P1));
    assert!(rejects(runner.state(), TargetRef::Player(other)));
}

/// Every further target raises Fireball to the same cost, so whether the AI can pay
/// it is not simulated again for each target.
#[test]
fn a_wide_board_adds_no_payment_simulations_for_a_second_target() {
    let probes = |creatures: usize| {
        let mut scenario = board(&[ManaColor::Red; 3]);
        let bears: Vec<_> = (0..creatures)
            .map(|_| scenario.add_creature(P1, "Grizzly Bears", 2, 2).id())
            .collect();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Fireball", false, FIREBALL)
            .with_mana_cost(cost(0, &[ManaCostShard::X, ManaCostShard::Red]))
            .id();
        let mut runner = scenario.build();
        let action = cast(runner.state(), spell);
        act(&mut runner, action);
        act(&mut runner, GameAction::ChooseX { value: 2 });
        let target = Some(TargetRef::Object(bears[0]));
        act(&mut runner, GameAction::ChooseTarget { target });
        perf_counters::reset();
        let verdicts = target_verdicts(runner.state());
        let probes = perf_counters::snapshot().auto_payment_borrowed_wrapper_calls;
        let refused = verdicts.iter().filter(|(_, score)| score.is_none()).count();
        assert!(refused >= creatures - 1, "reach guard: {verdicts:?}");
        probes
    };
    let narrow = probes(3);
    assert!(narrow > 0, "reach guard: the payment is simulated");
    assert_eq!(probes(20), narrow);
}

#[test]
fn fireball_is_never_taken_back() {
    let (state, spell, _) = fireball(3);
    let mut casts = 0;
    for level in LEVELS {
        for seed in SEEDS {
            let (turn, _) = play_fresh_turn(&state, spell, level, seed);
            assert_eq!(turn.cancels, 0, "{level:?} seed {seed}: {turn:?}");
            casts += turn.casts;
        }
    }
    assert!(casts > 0, "reach guard: Fireball is cast");
}

/// CR 601.2f: strive adds {2}{R} for the second target of a {1}{R} spell. The third
/// creature keeps a slot open after it, because the engine itself does not offer a last
/// target that leaves the cast unpayable.
#[test]
fn twinflame_rejects_a_second_target_it_cannot_pay_for() {
    for (lands, rejected) in [(2, true), (5, false)] {
        let mut scenario = board(&vec![ManaColor::Red; lands]);
        let [first, second, _] =
            [(); 3].map(|()| scenario.add_creature(P0, "Hill Giant", 3, 3).id());
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Twinflame", false, TWINFLAME)
            .with_mana_cost(cost(1, &[ManaCostShard::Red]))
            .id();
        let mut runner = scenario.build();
        let action = cast(runner.state(), spell);
        act(&mut runner, action);
        assert!(!rejects(runner.state(), TargetRef::Object(first)));
        act(
            &mut runner,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(first)),
            },
        );
        assert_eq!(
            rejects(runner.state(), TargetRef::Object(second)),
            rejected,
            "{lands} lands"
        );
    }
}

/// Copies of Murder in hand with the mana for all of them, two creatures to kill, and a
/// Mountain to play.
fn murders(copies: usize) -> (GameScenario, Vec<ObjectId>) {
    let mut scenario = board(&vec![ManaColor::Black; 3 * copies]);
    for _ in 0..2 {
        scenario.add_creature(P1, "Vizzerdrix", 6, 6);
    }
    let spells = (0..copies)
        .map(|_| {
            scenario
                .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
                .with_mana_cost(cost(1, &[ManaCostShard::Black, ManaCostShard::Black]))
                .id()
        })
        .collect();
    (scenario, spells)
}

/// `state` after `spell` was announced and taken back at its target prompt.
fn taken_back(state: &GameState, spell: ObjectId) -> GameState {
    let mut runner = GameRunner::from_state(state.clone());
    let action = cast(runner.state(), spell);
    act(&mut runner, action);
    act(&mut runner, GameAction::CancelCast);
    assert_eq!(runner.state().cancelled_casts, [spell], "reach guard");
    runner.state().clone()
}

/// A cast that was taken back once is not tried again in a later phase of the same turn,
/// and is available again on the next one.
#[test]
fn a_cast_taken_back_waits_for_the_next_turn() {
    let (scenario, spells) = murders(1);
    let state = scenario.build().state().clone();
    let cancelled = taken_back(&state, spells[0]);
    for level in LEVELS {
        for seed in FEWER_SEEDS {
            assert!(
                play_fresh_turn(&state, spells[0], level, seed).0.casts > 0,
                "reach guard: {level:?} seed {seed} casts Murder here"
            );
            let session = AiSession::arc_from_game(&cancelled);
            let (turn, mut later) = play_turn(&cancelled, spells[0], level, seed, &session);
            assert_eq!(turn.casts, 0, "{level:?} seed {seed}");
            let mut casts = 0;
            for _ in 0..2 {
                let (next, end) = play_turn(&later, spells[0], level, seed, &session);
                casts += next.casts;
                later = end;
            }
            assert!(casts > 0, "{level:?} seed {seed}: the next turn allows it");
        }
    }
}

#[test]
fn a_second_copy_is_still_cast() {
    let (scenario, spells) = murders(2);
    let cancelled = taken_back(scenario.build().state(), spells[0]);
    for level in LEVELS {
        for seed in FEWER_SEEDS {
            let session = AiSession::arc_from_game(&cancelled);
            let (turn, _) = play_turn(&cancelled, spells[1], level, seed, &session);
            assert_eq!(turn.casts, 1, "{level:?} seed {seed}");
        }
    }
}

/// `state` moved to P0's second main phase by passing, after one AI decision of `session`.
fn second_main(state: &GameState, session: &Arc<AiSession>) -> GameRunner {
    let mut rng = SmallRng::seed_from_u64(0);
    let config = config(AiDifficulty::VeryEasy);
    choose_action_with_session(state, P0, &config, &mut rng, session).expect("an action");
    let mut runner = GameRunner::from_state(state.clone());
    for _ in 0..20 {
        let state = runner.state();
        if state.phase == Phase::PostCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
        {
            assert!(
                state.cancelled_casts.is_empty(),
                "reach guard: a pass clears the list"
            );
            return runner;
        }
        match state.waiting_for {
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("no attack");
            }
            _ => act(&mut runner, GameAction::PassPriority),
        }
    }
    panic!("the second main phase was never reached");
}

/// The main worker's selection between casting `spell` at `cast_score` and passing at 0.
fn select_cast(
    state: &GameState,
    spell: ObjectId,
    session: &Arc<AiSession>,
    cast_score: f64,
) -> Option<GameAction> {
    select_from_worker_scores(
        state,
        session,
        &AiDecisionContract::issue(state, P0),
        vec![
            (cast(state, spell), cast_score),
            (GameAction::PassPriority, 0.0),
        ],
        0.1,
        &mut SmallRng::seed_from_u64(0),
        false,
    )
    .action
}

/// A land is the usual reason a cast becomes payable, so playing one ends the wait.
#[test]
fn a_land_played_after_the_cast_was_taken_back_allows_it_again() {
    let (mut scenario, spells) = murders(1);
    let land = scenario.add_land_to_hand(P0, "Swamp").id();
    let cancelled = taken_back(scenario.build().state(), spells[0]);
    let session = AiSession::arc_from_game(&cancelled);
    let before = second_main(&cancelled, &session);
    let mut after = GameRunner::from_state(before.state().clone());
    let card_id = after.state().objects[&land].card_id;
    act(
        &mut after,
        GameAction::PlayLand {
            object_id: land,
            card_id,
        },
    );
    // The AI would play the Swamp first, so it chooses between the cast and a pass only.
    assert_eq!(
        select_cast(before.state(), spells[0], &session, 50.0),
        Some(GameAction::PassPriority)
    );
    assert_eq!(
        select_cast(after.state(), spells[0], &session, 50.0),
        Some(cast(after.state(), spells[0]))
    );
    for level in LEVELS {
        for seed in FEWER_SEEDS {
            let (turn, _) = play_turn(after.state(), spells[0], level, seed, &session);
            assert_eq!(turn.casts, 1, "{level:?} seed {seed}");
        }
    }
}

/// A large board's main phase is answered without a search. The cast that was taken back
/// stays out there too, and the next best play is made instead.
#[test]
fn a_large_board_does_not_repeat_the_cast_that_was_taken_back() {
    let (mut scenario, spells) = murders(2);
    for _ in 0..LARGE_BOARD {
        scenario.add_creature(P1, "Grizzly Bears", 2, 2);
    }
    let cancelled = taken_back(scenario.build().state(), spells[0]);
    let session = AiSession::arc_from_game(&cancelled);
    let runner = second_main(&cancelled, &session);
    let state = runner.state();
    assert!(state.battlefield.len() >= LARGE_BOARD, "reach guard");
    for level in LEVELS {
        let config = config(level);
        for seed in SEEDS {
            let choose = |session: &Arc<AiSession>| {
                let mut rng = SmallRng::seed_from_u64(seed);
                choose_action_with_session(state, P0, &config, &mut rng, session)
                    .expect("an action")
            };
            let fresh = choose(&AiSession::arc_from_game(state));
            assert!(
                is_cast_of(&fresh, spells[0]),
                "reach guard: {level:?} seed {seed} casts the first Murder, got {fresh:?}"
            );
            let next = choose(&session);
            assert!(
                is_cast_of(&next, spells[1]),
                "{level:?} seed {seed}: {next:?}"
            );
        }
    }
}

/// The browser's VeryHard route: pool workers score with no memory of the cast that was
/// taken back, and the main worker selects.
#[test]
fn worker_scores_do_not_repeat_the_cast_that_was_taken_back() {
    let (scenario, spells) = murders(1);
    let cancelled = taken_back(scenario.build().state(), spells[0]);
    let session = AiSession::arc_from_game(&cancelled);
    assert_eq!(
        select_cast(&cancelled, spells[0], &session, -50.0),
        Some(GameAction::PassPriority)
    );
    let mut runner = GameRunner::from_state(cancelled.clone());
    act(&mut runner, GameAction::PassPriority);
    act(&mut runner, GameAction::PassPriority);
    let state = runner.state();
    assert_eq!(state.turn_number, cancelled.turn_number, "reach guard");
    assert_eq!(
        select_cast(state, spells[0], &AiSession::arc_from_game(state), 50.0),
        Some(cast(state, spells[0])),
        "reach guard: another session takes the higher score"
    );
    assert_eq!(
        select_cast(state, spells[0], &session, 50.0),
        Some(GameAction::PassPriority)
    );
}
