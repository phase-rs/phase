//! Luck Bobblehead: "{1}, {T}: Roll X six-sided dice, where X is the number of
//! Bobbleheads you control. Create a tapped Treasure token for each even result.
//! If you rolled 6 exactly seven times, you win the game."
//!
//! - CR 706.1 + CR 107.3 + CR 608.2h: X is the number of Bobbleheads the
//!   activator controls as the ability resolves.
//! - CR 706.4: the ability says how to use the results — one tapped Treasure
//!   per even result, and a win gated on the count of 6s being exactly seven.
//! - CR 706.6: an ignored roll never happened, so it is not a result.
//! - CR 706.2: "result" is the post-modifier result.
//! - CR 608.2c + CR 616.1: the results stay readable by the ability's later
//!   instructions across a replacement-ordering suspension, and never leak into
//!   a later resolution.
//!
//! Circuits Act: "Roll three six-sided dice. For each different result, create a
//! 1/1 white Clown Robot artifact creature token."
//!
//! - CR 706.4: equal results are one different result, so 1, 4 and 4 create two
//!   tokens and a triple creates one.
//! - CR 706.2 + CR 706.6: it reads the same surviving, post-modifier results.
//! - CR 701.7a + CR 614.1a: all its tokens are one creation, which a
//!   replacement effect modifies once.
//!
//! Oracle text is verbatim (Scryfall). Every Bobblehead is a copy of Luck
//! Bobblehead. Dice-dependent rows choose their RNG seed by search and assert
//! against the emitted `DieRolled` results, never a hard-coded value.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{DieRollModifier, Effect, EffectKind, QuantityExpr};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, GameRng, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const LUCK_BOBBLEHEAD: &str = "{T}: Add one mana of any color.\n{1}, {T}: Roll X six-sided dice, where X is the number of Bobbleheads you control. Create a tapped Treasure token for each even result. If you rolled 6 exactly seven times, you win the game.";
const MIND_STONE: &str = "{T}: Add {C}.\n{1}, {T}, Sacrifice this artifact: Draw a card.";
const BARBARIAN_CLASS_L1: &str = "If you would roll one or more dice, instead roll that many dice plus one and ignore the lowest roll.";
const CHATTERFANG: &str = "Forestwalk (This creature can't be blocked as long as defending player controls a Forest.)\nIf one or more tokens would be created under your control, those tokens plus that many 1/1 green Squirrel creature tokens are created instead.\n{B}, Sacrifice X Squirrels: Target creature gets +X/-X until end of turn.";
const PARALLEL_LIVES: &str = "If an effect would create one or more tokens under your control, it creates twice that many of those tokens instead.";
const HALVING_SEASON: &str = "If an opponent would create one or more tokens, they create half that many of each of those kinds of tokens instead, rounded down.\nIf an opponent would put one or more counters on a permanent or player, they put half that many of each of those kinds of counters on that permanent or player instead, rounded down.";
const ATTEMPTED_MURDER: &str = "Choose target creature. Roll X six-sided dice. For each even result, put two -1/-1 counters on that creature. For each odd result, create a 1/2 blue Bird creature token with flying named Storm Crow.";
const CIRCUITS_ACT: &str = "Roll three six-sided dice. For each different result, create a 1/1 white Clown Robot artifact creature token.";

/// Luck Bobblehead's roll ability (index 0 is its mana ability).
const ROLL_ABILITY: usize = 1;

fn add_mana(runner: &mut GameRunner, color: ManaType, count: usize) {
    for _ in 0..count {
        let unit = ManaUnit::new(color, ObjectId(0), false, vec![]);
        runner.state_mut().players[0].mana_pool.add(unit);
    }
}

fn luck(scenario: &mut GameScenario, player: engine::types::player::PlayerId) -> ObjectId {
    let mut builder = scenario.add_artifact_from_oracle(player, "Luck Bobblehead", LUCK_BOBBLEHEAD);
    builder.with_subtypes(vec!["Bobblehead"]);
    builder.id()
}

/// A board with `bobbleheads` copies of Luck Bobblehead under P0's control;
/// returns the runner and the copy that activates. `extra` adds the row's
/// other permanents before the build.
fn board(
    seed: u64,
    bobbleheads: usize,
    extra: impl FnOnce(&mut GameScenario),
) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new_n_player(2, seed);
    scenario.at_phase(Phase::PreCombatMain);
    let source = luck(&mut scenario, P0);
    for _ in 1..bobbleheads {
        luck(&mut scenario, P0);
    }
    extra(&mut scenario);
    let mut runner = scenario.build();
    add_mana(&mut runner, ManaType::Colorless, 1);
    (runner, source)
}

/// [`board`] for any seed, parsing the cards and building the board only once.
fn seeded_boards(
    bobbleheads: usize,
    extra: impl FnOnce(&mut GameScenario),
) -> impl Fn(u64) -> (GameRunner, ObjectId) {
    let (built, source) = board(0, bobbleheads, extra);
    move |seed| {
        let mut state = built.state().clone();
        state.rng_seed = seed;
        state.rng = GameRng::seed_from_u64(seed);
        (GameRunner::from_state(state), source)
    }
}

/// The post-modifier results of every surviving die, in roll order.
fn die_results(events: &[GameEvent]) -> Vec<u8> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DieRolled {
                result: Some(result),
                ..
            } => Some(*result),
            _ => None,
        })
        .collect()
}

fn ignored_results(events: &[GameEvent]) -> Vec<u8> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DieRollIgnored { result, .. } => Some(*result),
            _ => None,
        })
        .collect()
}

fn evens(results: &[u8]) -> usize {
    results.iter().filter(|r| *r % 2 == 0).count()
}

fn sixes(results: &[u8]) -> usize {
    results.iter().filter(|r| **r == 6).count()
}

/// Treasure tokens on the battlefield: (total, tapped, controlled by P0).
fn treasures(runner: &GameRunner) -> (usize, usize, usize) {
    let state = runner.state();
    let all: Vec<_> = state
        .battlefield
        .iter()
        .map(|id| &state.objects[id])
        .filter(|object| {
            object.is_token
                && object
                    .card_types
                    .subtypes
                    .iter()
                    .any(|subtype| subtype == "Treasure")
        })
        .collect();
    (
        all.len(),
        all.iter().filter(|object| object.tapped).count(),
        all.iter().filter(|object| object.controller == P0).count(),
    )
}

fn p0_won(runner: &GameRunner) -> bool {
    matches!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(winner) } if winner == P0
    )
}

/// Activate the roll ability and return every event it emitted.
fn activate(runner: &mut GameRunner, source: ObjectId) -> Vec<GameEvent> {
    runner
        .activate(source, ROLL_ABILITY)
        .resolve()
        .events()
        .to_vec()
}

/// The first seed in `0..1500` for which `accept` holds.
fn find_seed(what: &str, accept: impl Fn(u64) -> bool) -> u64 {
    (0..1500)
        .find(|seed| accept(*seed))
        .unwrap_or_else(|| panic!("no seed found for {what}"))
}

fn rolled((mut runner, source): (GameRunner, ObjectId)) -> Vec<u8> {
    die_results(&activate(&mut runner, source))
}

/// R1. CR 706.1 + CR 706.4 + CR 111.10 + CR 107.3: X is the number of
/// Bobbleheads P0 controls, and each even result creates one tapped Treasure
/// under P0's control. Before the fix the ability rolled no dice at all.
#[test]
fn rolls_one_die_per_bobblehead_and_creates_a_tapped_treasure_per_even_result() {
    let boards = seeded_boards(3, |_| {});
    for (what, wants_evens) in [("some even result", true), ("no even result", false)] {
        let seed = find_seed(what, |seed| {
            (evens(&rolled(boards(seed))) > 0) == wants_evens
        });
        let (mut runner, source) = boards(seed);
        let events = activate(&mut runner, source);
        let results = die_results(&events);
        assert_eq!(results.len(), 3, "one die per Bobblehead: {results:?}");
        let expected = evens(&results);
        assert_eq!(
            treasures(&runner),
            (expected, expected, expected),
            "one tapped P0 Treasure per even result in {results:?}"
        );
        assert!(!p0_won(&runner));
    }
}

/// R2. CR 109.5: "Bobbleheads you control" counts neither an opponent's
/// Bobblehead nor P0's non-Bobblehead artifact.
#[test]
fn counts_only_bobbleheads_the_activator_controls() {
    let (mut runner, source) = board(7, 1, |scenario| {
        luck(scenario, P1);
        scenario.add_artifact_from_oracle(P0, "Mind Stone", MIND_STONE);
    });
    let events = activate(&mut runner, source);
    let results = die_results(&events);
    assert_eq!(
        results.len(),
        1,
        "only P0's one Bobblehead counts: {results:?}"
    );
    assert_eq!(treasures(&runner).0, evens(&results));
}

/// R3. CR 706.4 + CR 104.2b: exactly seven 6s wins the game.
#[test]
fn rolling_exactly_seven_sixes_wins_the_game() {
    let boards = seeded_boards(20, |_| {});
    let seed = find_seed("exactly seven 6s", |seed| sixes(&rolled(boards(seed))) == 7);
    let (mut runner, source) = boards(seed);
    let events = activate(&mut runner, source);
    let results = die_results(&events);
    assert_eq!(results.len(), 20);
    assert_eq!(sixes(&results), 7);
    assert!(
        p0_won(&runner),
        "seven 6s win, got {:?}",
        runner.state().waiting_for
    );
}

/// R4. CR 706.4: six or eight 6s do not win (the eight-6s row rejects an
/// "at least seven" reading); the Treasures are still created. Before the fix
/// the win was unconditional once the roll parsed.
#[test]
fn rolling_six_or_eight_sixes_does_not_win() {
    let boards = seeded_boards(20, |_| {});
    for count in [6, 8] {
        let seed = find_seed("six or eight 6s", |seed| {
            sixes(&rolled(boards(seed))) == count
        });
        let (mut runner, source) = boards(seed);
        let events = activate(&mut runner, source);
        let results = die_results(&events);
        assert_eq!(results.len(), 20);
        assert_eq!(sixes(&results), count);
        assert!(
            !p0_won(&runner),
            "{count} 6s must not win, got {:?}",
            runner.state().waiting_for
        );
        let expected = evens(&results);
        assert_eq!(treasures(&runner), (expected, expected, expected));
    }
}

/// Answer every replacement-ordering prompt with its first candidate.
fn answer_replacement_prompts(runner: &mut GameRunner) -> usize {
    let mut answered = 0;
    while matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ) {
        runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .expect("ChooseReplacement must be accepted");
        answered += 1;
        assert!(answered < 16, "replacement prompts did not settle");
    }
    answered
}

/// Three token-creation replacements whose order matters (two alone commute,
/// so the engine orders them without asking): Chatterfang and Parallel Lives
/// under P0, Halving Season under P1.
fn token_replacements(scenario: &mut GameScenario) {
    scenario.add_creature_from_oracle(P0, "Chatterfang, Squirrel General", 3, 3, CHATTERFANG);
    scenario.add_enchantment_from_oracle(P0, "Parallel Lives", PARALLEL_LIVES);
    scenario.add_enchantment_from_oracle(P1, "Halving Season", HALVING_SEASON);
}

/// R5. CR 616.1 + CR 608.2c: the Treasure creation suspends on a replacement
/// ordering choice (Chatterfang, Parallel Lives, Halving Season); the win gate
/// after it still reads this roll's results.
#[test]
fn win_gate_reads_the_results_across_a_replacement_ordering_choice() {
    let boards = seeded_boards(20, |_| {});
    let replaced = seeded_boards(20, token_replacements);
    for wants_win in [true, false] {
        let seed = find_seed("a replacement-ordered roll", |seed| {
            let results = rolled(boards(seed));
            // An odd Treasure count makes Halving Season's rounding depend on
            // the order, so the engine asks instead of ordering silently.
            (sixes(&results) == 7) == wants_win && evens(&results) % 2 == 1
        });
        let (mut runner, source) = replaced(seed);
        let events = activate(&mut runner, source);
        let results = die_results(&events);
        assert_eq!((sixes(&results) == 7), wants_win, "{results:?}");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { .. }
            ),
            "reach guard: the Treasure creation pauses for ordering, got {:?}",
            runner.state().waiting_for
        );
        assert!(answer_replacement_prompts(&mut runner) >= 1);
        assert_eq!(
            p0_won(&runner),
            wants_win,
            "after ordering, got {:?}",
            runner.state().waiting_for
        );
    }
}

/// R6. CR 706.6: with Barbarian Class one extra die is rolled and the lowest
/// ignored; the ignored roll is not a result, even when it is even.
#[test]
fn an_ignored_roll_creates_no_treasure() {
    let boards = seeded_boards(3, |scenario| {
        scenario.add_enchantment_from_oracle(P0, "Barbarian Class", BARBARIAN_CLASS_L1);
    });
    let seed = find_seed("an even ignored roll", |seed| {
        let (mut runner, source) = boards(seed);
        let events = activate(&mut runner, source);
        ignored_results(&events).first().is_some_and(|r| r % 2 == 0)
    });
    let (mut runner, source) = boards(seed);
    let events = activate(&mut runner, source);
    let results = die_results(&events);
    let ignored = ignored_results(&events);
    assert_eq!(results.len(), 3, "{results:?}");
    assert_eq!(ignored.len(), 1, "reach guard: one roll ignored");
    assert_eq!(ignored[0] % 2, 0, "the ignored roll is even");
    assert_eq!(
        treasures(&runner).0,
        evens(&results),
        "survivors {results:?}, ignored {ignored:?}"
    );
}

/// The open CR 706.6 tie prompt, if any: (tied results, ignorable indices).
fn tie_prompt(runner: &GameRunner) -> Option<(Vec<u8>, Vec<usize>)> {
    match &runner.state().waiting_for {
        WaitingFor::DieKeepChoice {
            player,
            results,
            ignorable_indices,
            ignore_count: 1,
        } if *player == P0 && ignorable_indices.len() >= 2 => {
            Some((results.clone(), ignorable_indices.clone()))
        }
        _ => None,
    }
}

/// Activate the roll ability through the real actions and pass priority until
/// it resolves or stops on a prompt, returning every event emitted. Unlike
/// `activate`, this answers no prompt, so a CR 706.6 tie prompt stays open.
fn activate_to_prompt(runner: &mut GameRunner, source: ObjectId) -> Vec<GameEvent> {
    let mut events = runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: ROLL_ABILITY,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the roll ability can be activated")
        .events;
    for _ in 0..8 {
        if runner.state().stack.is_empty()
            || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("priority can be passed")
                .events,
        );
    }
    events
}

/// R6 (tie path). CR 706.6 + CR 608.2c: with Barbarian Class, a tie for the
/// lowest roll asks P0 which tied roll to ignore. After the answer resumes the
/// roll, the Treasures still count only the surviving results; the tied
/// lowest roll is even, so counting the ignored roll would add a Treasure.
#[test]
fn an_ignored_roll_chosen_at_a_tie_prompt_creates_no_treasure() {
    let boards = seeded_boards(3, |scenario| {
        scenario.add_enchantment_from_oracle(P0, "Barbarian Class", BARBARIAN_CLASS_L1);
    });
    let seed = find_seed("an even tied-lowest roll", |seed| {
        let (mut runner, source) = boards(seed);
        activate_to_prompt(&mut runner, source);
        tie_prompt(&runner).is_some_and(|(results, tied)| results[tied[0]] % 2 == 0)
    });
    let (mut runner, source) = boards(seed);
    let mut events = activate_to_prompt(&mut runner, source);
    let (naturals, tied) = tie_prompt(&runner).expect("reach guard: the tie prompt opens");
    assert_eq!(
        naturals.len(),
        4,
        "one die per Bobblehead plus one: {naturals:?}"
    );
    assert!(
        die_results(&events).is_empty(),
        "no result is emitted while the tie prompt is open"
    );
    // Ignore the last tied roll, so the ignored index is not simply the first.
    let pick = *tied.last().unwrap();
    let result = runner
        .act(GameAction::SelectDieRolls {
            ignore_indices: vec![pick],
        })
        .expect("P0 may ignore a tied-lowest roll");
    events.extend(result.events.iter().cloned());
    let results = die_results(&events);
    let ignored = ignored_results(&events);
    assert_eq!(results.len(), 3, "{results:?}");
    assert_eq!(ignored, vec![naturals[pick]], "the chosen roll is ignored");
    assert_eq!(ignored[0] % 2, 0, "the ignored roll is even");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the roll finishes after the answer, got {:?}",
        runner.state().waiting_for
    );
    let expected = evens(&results);
    assert_eq!(
        treasures(&runner),
        (expected, expected, expected),
        "survivors {results:?}, ignored {ignored:?}"
    );
    assert!(!p0_won(&runner));
}

/// R8. CR 706.1 + CR 608.2c: an earlier resolution's results never reach a
/// later resolution's roll of zero dice. This is a cross-resolution check: any
/// one of the ledger's clears (as Luck's ability finishes resolving, as the
/// spell starts resolving, or on rolling zero dice) is enough for it to pass.
#[test]
fn a_later_zero_dice_roll_reads_no_earlier_results() {
    let boards = seeded_boards(1, |_| {});
    let seed = find_seed("some even result", |seed| evens(&rolled(boards(seed))) > 0);
    let mut victim = ObjectId(0);
    let mut murder = ObjectId(0);
    let (mut runner, source) = board(seed, 1, |scenario| {
        victim = scenario.add_creature(P1, "Victim", 9, 9).id();
        let mut builder =
            scenario.add_spell_to_hand_from_oracle(P0, "Attempted Murder", false, ATTEMPTED_MURDER);
        builder.with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::Black, ManaCostShard::Black],
            generic: 0,
        });
        murder = builder.id();
    });
    let events = activate(&mut runner, source);
    assert!(
        evens(&die_results(&events)) > 0,
        "reach guard: Luck rolled an even result"
    );
    assert_eq!(treasures(&runner).0, 1);

    add_mana(&mut runner, ManaType::Black, 2);
    let outcome = runner.cast(murder).x(0).target_object(victim).resolve();
    assert!(
        outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::RollDie,
                ..
            }
        )),
        "reach guard: Attempted Murder's roll instruction resolved"
    );
    assert_eq!(outcome.zone_of(murder), Zone::Graveyard);
    assert!(
        die_results(outcome.events()).is_empty(),
        "X = 0 rolls no dice"
    );
    assert_eq!(outcome.counters(victim, CounterType::Minus1Minus1), 0);
    let state = outcome.state();
    assert!(
        !state
            .battlefield
            .iter()
            .any(|id| state.objects[id].name == "Storm Crow"),
        "no Storm Crow from an earlier resolution's results"
    );
}

/// R9. CR 706.2 (Attempted Murder ruling 2022-10-07: anything that references
/// the "result" of a die roll looks at the result after modifications): the
/// Treasures count the post-modifier even results. No engine-supported printed
/// card modifies Luck's roll (Scooch is the nearest), so the modifier is
/// installed directly.
#[test]
fn even_results_are_read_after_modification() {
    let with_plus_one = |seed: u64| {
        let (mut runner, source) = board(seed, 3, |_| {});
        let object = runner.state_mut().objects.get_mut(&source).unwrap();
        for abilities in [&mut object.abilities, &mut object.base_abilities] {
            let roll = &mut std::sync::Arc::make_mut(abilities)[ROLL_ABILITY];
            let Effect::RollDie { modifier, .. } = &mut *roll.effect else {
                panic!("Luck's second ability is the roll: {:?}", roll.effect);
            };
            *modifier = Some(DieRollModifier::Add {
                value: QuantityExpr::Fixed { value: 1 },
            });
        }
        (runner, source)
    };
    let (mut runner, source) = with_plus_one(3);
    let events = activate(&mut runner, source);
    let results = die_results(&events);
    assert_eq!(results.len(), 3);
    let naturals: Vec<u8> = results.iter().map(|r| r - 1).collect();
    assert_ne!(
        evens(&results),
        evens(&naturals),
        "the two readings differ on this seed"
    );
    assert_eq!(treasures(&runner).0, evens(&results));
}

/// Circuits Act in P0's hand with {R}{R}{R} in pool; `extra` adds the row's
/// permanents before the build.
fn circuits_board(seed: u64, extra: impl FnOnce(&mut GameScenario)) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new_n_player(2, seed);
    scenario.at_phase(Phase::PreCombatMain);
    let mut builder =
        scenario.add_spell_to_hand_from_oracle(P0, "Circuits Act", false, CIRCUITS_ACT);
    builder.with_mana_cost(ManaCost::Cost {
        shards: vec![ManaCostShard::Red],
        generic: 2,
    });
    let spell = builder.id();
    extra(&mut scenario);
    let mut runner = scenario.build();
    add_mana(&mut runner, ManaType::Red, 3);
    (runner, spell)
}

/// Cast Circuits Act and return every event emitted, for the seed searches.
fn cast_circuits(runner: &mut GameRunner, spell: ObjectId) -> Vec<GameEvent> {
    runner.cast(spell).resolve().events().to_vec()
}

/// Cast Circuits Act, assert it finished resolving, and return its events.
fn resolve_circuits(runner: &mut GameRunner, spell: ObjectId) -> Vec<GameEvent> {
    let events = cast_circuits(runner, spell);
    let state = runner.state();
    assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
    assert!(state.stack.is_empty(), "the stack is empty");
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "the resolution finished, got {:?}",
        state.waiting_for
    );
    events
}

/// The number of Clown Robot tokens on the battlefield, each checked against
/// the printed token: 1/1 white Clown Robot artifact creature under P0.
fn clown_robots(runner: &GameRunner) -> usize {
    let state = runner.state();
    let tokens: Vec<_> = state
        .battlefield
        .iter()
        .map(|id| &state.objects[id])
        .filter(|object| object.is_token)
        .collect();
    for token in &tokens {
        assert_eq!(token.name, "Clown Robot Token");
        assert_eq!(token.controller, P0);
        assert_eq!(token.power(Reader::Outside), Some(1));
        assert_eq!(token.toughness(Reader::Outside), Some(1));
        assert_eq!(token.color, vec![ManaColor::White]);
        for core_type in [CoreType::Artifact, CoreType::Creature] {
            assert!(token.card_types.core_types.contains(&core_type));
        }
        assert_eq!(token.card_types.core_types.len(), 2);
        assert_eq!(token.card_types.subtypes, ["Clown", "Robot"]);
    }
    tokens.len()
}

fn sorted(mut results: Vec<u8>) -> Vec<u8> {
    results.sort_unstable();
    results
}

/// C1. CR 706.4 (Circuits Act ruling: "if you rolled 1, 4, and 4, you'd create
/// two Clown Robots. If you rolled triples, you'd create one Clown Robot"):
/// one token per different result, not one per die.
#[test]
fn circuits_act_creates_one_clown_robot_per_different_result() {
    type Accept = fn(&[u8]) -> bool;
    let rows: [(&str, Accept, usize); 3] = [
        ("1, 4 and 4", |r| r == [1, 4, 4], 2),
        ("a triple", |r| r.len() == 3 && r[0] == r[2], 1),
        (
            "three different results",
            |r| r.len() == 3 && r[0] < r[1] && r[1] < r[2],
            3,
        ),
    ];
    for (what, accept, expected) in rows {
        let seed = find_seed(what, |seed| {
            let (mut runner, spell) = circuits_board(seed, |_| {});
            accept(&sorted(die_results(&cast_circuits(&mut runner, spell))))
        });
        let (mut runner, spell) = circuits_board(seed, |_| {});
        let results = sorted(die_results(&resolve_circuits(&mut runner, spell)));
        assert_eq!(results.len(), 3, "reach guard: three dice: {results:?}");
        assert!(accept(&results), "{what}: {results:?}");
        assert_eq!(clown_robots(&runner), expected, "{what}: {results:?}");
    }
}

/// C2. CR 701.7a + CR 614.1a: the tokens are one creation, so P1's Halving
/// Season replaces two tokens with one. Two separate creations of one token
/// each would both round down to none.
#[test]
fn circuits_act_tokens_are_one_creation() {
    let halving = |scenario: &mut GameScenario| {
        scenario.add_enchantment_from_oracle(P1, "Halving Season", HALVING_SEASON);
    };
    // Exactly two of the three results are equal.
    let one_pair = |r: &[u8]| r.len() == 3 && (r[0] == r[1]) != (r[1] == r[2]);
    let seed = find_seed("exactly two different results", |seed| {
        let (mut runner, spell) = circuits_board(seed, halving);
        one_pair(&sorted(die_results(&cast_circuits(&mut runner, spell))))
    });
    let (mut runner, spell) = circuits_board(seed, halving);
    let results = sorted(die_results(&resolve_circuits(&mut runner, spell)));
    assert!(one_pair(&results), "{results:?}");
    assert_eq!(clown_robots(&runner), 1, "half of two tokens: {results:?}");
}

/// C3. CR 706.6: with Barbarian Class a fourth die is rolled and the lowest
/// ignored. The ignored value is on no surviving die, so counting it would
/// create one more token.
#[test]
fn circuits_act_ignores_an_ignored_roll() {
    let barbarian = |scenario: &mut GameScenario| {
        scenario.add_enchantment_from_oracle(P0, "Barbarian Class", BARBARIAN_CLASS_L1);
    };
    // Survivors 5, 5 and 6 with a lower ignored roll: two different results
    // among the survivors, three among all four dice.
    let wanted = |events: &[GameEvent]| {
        sorted(die_results(events)) == [5, 5, 6]
            && matches!(ignored_results(events)[..], [ignored] if ignored < 5)
    };
    let seed = find_seed("survivors 5, 5, 6 and a lower ignored roll", |seed| {
        let (mut runner, spell) = circuits_board(seed, barbarian);
        wanted(&cast_circuits(&mut runner, spell))
    });
    let (mut runner, spell) = circuits_board(seed, barbarian);
    let events = resolve_circuits(&mut runner, spell);
    assert!(
        wanted(&events),
        "reach guard: survivors {:?}, ignored {:?}",
        die_results(&events),
        ignored_results(&events)
    );
    assert_eq!(clown_robots(&runner), 2);
}

/// `circuits_board` with `modifier` installed directly on Circuits Act's roll.
fn modified_circuits_board(seed: u64, modifier: DieRollModifier) -> (GameRunner, ObjectId) {
    let (mut runner, spell) = circuits_board(seed, |_| {});
    let object = runner.state_mut().objects.get_mut(&spell).unwrap();
    for abilities in [&mut object.abilities, &mut object.base_abilities] {
        let roll = &mut std::sync::Arc::make_mut(abilities)[0];
        let Effect::RollDie { modifier: slot, .. } = &mut *roll.effect else {
            panic!("Circuits Act starts with the roll: {:?}", roll.effect);
        };
        *slot = Some(modifier.clone());
    }
    (runner, spell)
}

/// C4. CR 706.2 (Circuits Act rulings: "Results can be numbers not ordinarily
/// possible on a six-sided die"; anything that references the "result" looks at
/// the result after modifications): two 7s and one lower result are two
/// different results. No supported card modifies this roll (the nearest is
/// Squirrel-Powered Scheme: "Increase the result of each die you roll by 2."),
/// so that modification is installed directly.
#[test]
fn circuits_act_counts_results_above_six() {
    let with_plus_two = |seed: u64| {
        let value = QuantityExpr::Fixed { value: 2 };
        modified_circuits_board(seed, DieRollModifier::Add { value })
    };
    let wanted = |r: &[u8]| matches!(r, [3..=6, 7, 7]);
    let seed = find_seed("two 7s and a lower result", |seed| {
        let (mut runner, spell) = with_plus_two(seed);
        wanted(&sorted(die_results(&cast_circuits(&mut runner, spell))))
    });
    let (mut runner, spell) = with_plus_two(seed);
    let results = sorted(die_results(&resolve_circuits(&mut runner, spell)));
    assert!(wanted(&results), "{results:?}");
    assert_eq!(clown_robots(&runner), 2, "{results:?}");
}

/// C5. CR 706.2 + CR 706.4: the tokens count the modified results, not the
/// natural ones. Subtracting 2 from natural results 1, 2 and 4 gives 0, 0 and 2
/// (the engine keeps a result from going below 0): two different results where
/// the natural results are three. The same seed is first cast without the
/// modifier to show those natural results, because 1, 1 and 4 would also give
/// 0, 0 and 2. No supported card modifies this roll (the nearest that can lower
/// it is Xenosquirrels: "After you roll a die, you may remove a +1/+1 counter
/// from this creature. If you do, increase or decrease the result by 1."), so
/// the modifier is installed directly.
#[test]
fn circuits_act_counts_modified_results_not_natural_results() {
    let seed = find_seed("natural results 1, 2 and 4", |seed| {
        let (mut runner, spell) = circuits_board(seed, |_| {});
        sorted(die_results(&cast_circuits(&mut runner, spell))) == [1, 2, 4]
    });
    let (mut runner, spell) = circuits_board(seed, |_| {});
    let naturals = die_results(&resolve_circuits(&mut runner, spell));
    assert_eq!(sorted(naturals.clone()), [1, 2, 4], "the natural results");
    assert_eq!(clown_robots(&runner), 3, "unmodified: {naturals:?}");

    let value = QuantityExpr::Fixed { value: 2 };
    let (mut runner, spell) = modified_circuits_board(seed, DieRollModifier::Subtract { value });
    let results = die_results(&resolve_circuits(&mut runner, spell));
    let lowered: Vec<u8> = naturals.iter().map(|r| r.saturating_sub(2)).collect();
    assert_eq!(results, lowered, "the same dice, each lowered by 2");
    assert_eq!(sorted(results.clone()), [0, 0, 2]);
    assert_eq!(
        clown_robots(&runner),
        2,
        "results {results:?}, natural results {naturals:?}"
    );
}
