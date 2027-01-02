//! CR 702.169b: for a static ability, "Solved — [Ability text]" means "As long
//! as this Case is solved, [ability text]." CR 720.3b: solved is a designation
//! of the permanent, gained through its "To solve" trigger (CR 720.3a) and kept
//! until it leaves the battlefield. CR 720.3c: only then may the static ability
//! affect the game.
//!
//! CR 702.169c: for a triggered ability, "Solved — [Ability text]" means
//! "[Ability text]. This ability triggers only if this Case is solved." The
//! last two tests cover that form.
//!
//! Each test builds a printed Case from its verbatim Oracle text, checks that
//! its Solved ability does nothing while the Case is unsolved, and that the
//! same permanent's ability applies once it is solved. Three Cases are solved
//! through the real path (the synthesized end-step trigger, its intervening
//! "if", `Effect::SolveCase`). Case of the Gateway Express is not: its own
//! "To solve" condition lowers to an unevaluated text condition today, so it
//! never becomes solved through that path; its test sets the designation on the
//! permanent instead, marks the layers as `Effect::SolveCase` does when it sets
//! it, and says so. No other test marks anything: after the real path, a test
//! reads what solving itself caused the engine to re-evaluate.
//!
//! Before the gate existed, Case of the Gateway Express, Case of the Locked
//! Hothouse and Case of the Pilfered Proof applied their Solved ability from
//! the moment they entered, and Case of the Gorgon's Kiss, put onto the
//! battlefield without being cast as it is here, never applied it.

use engine::game::combat::AttackTarget;
use engine::game::derived::derive_display_state;
use engine::game::layers::{flush_layers, mark_layers_full};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::filter_state_for_viewer;
use engine::types::card_type::CoreType;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const CASE_OF_THE_GATEWAY_EXPRESS: &str = "When this Case enters, choose target creature you don't control. Each creature you control deals 1 damage to that creature.\nTo solve \u{2014} Three or more creatures attacked this turn. (If unsolved, solve at the beginning of your end step.)\nSolved \u{2014} Creatures you control get +1/+0.";

const CASE_OF_THE_GORGONS_KISS: &str = "When this Case enters, destroy up to one target creature that was dealt damage this turn.\nTo solve \u{2014} Three or more creature cards were put into graveyards from anywhere this turn. (If unsolved, solve at the beginning of your end step.)\nSolved \u{2014} This Case is a 4/4 Gorgon creature with deathtouch and lifelink in addition to its other types.";

const CASE_OF_THE_LOCKED_HOTHOUSE: &str = "You may play an additional land on each of your turns.\nTo solve \u{2014} You control seven or more lands. (If unsolved, solve at the beginning of your end step.)\nSolved \u{2014} You may look at the top card of your library any time, and you may play lands and cast creature and enchantment spells from the top of your library.";

const CASE_OF_THE_PILFERED_PROOF: &str = "Whenever a Detective you control enters or is turned face up, put a +1/+1 counter on it.\nTo solve \u{2014} You control three or more Detectives. (If unsolved, solve at the beginning of your end step.)\nSolved \u{2014} If one or more tokens would be created under your control, those tokens plus a Clue token are created instead. (It's an artifact with \"{2}, Sacrifice this token: Draw a card.\")";

const DAY_OF_JUDGMENT: &str = "Destroy all creatures.";

const RAISE_THE_ALARM: &str = "Create two 1/1 white Soldier creature tokens.";

/// A Case on the battlefield under P0 with its printed characteristics: an
/// Enchantment — Case, with no power or toughness (CR 208.3). Its abilities are
/// parsed from its Oracle text with the keyword names production passes
/// (MTGJSON's, lowercased). The enchantment is created with no text, the Case
/// subtype is set, and only then is the Oracle text parsed: the solve trigger
/// is synthesized for Case faces.
fn add_case(scenario: &mut GameScenario, name: &str, oracle: &str) -> ObjectId {
    let mut builder = scenario.add_enchantment_from_oracle(P0, name, "");
    builder
        .with_subtypes(vec!["Case"])
        .from_oracle_text_with_keywords(&["solved"], oracle);
    builder.id()
}

fn is_solved(runner: &GameRunner, case: ObjectId) -> bool {
    runner.state().objects[&case]
        .case_state
        .as_ref()
        .is_some_and(|case| case.is_solved)
}

/// Flush the layer re-evaluation the engine has pending and re-derive the
/// display state it marked dirty. This marks nothing itself. On a freshly built
/// scenario, whose characteristics were never derived, the flush is the first
/// full layer pass. After a production action it finds only what that action
/// left pending, so the read that follows is of what the engine re-evaluated.
fn settle(runner: &mut GameRunner) {
    flush_layers(runner.state_mut());
    derive_display_state(runner.state_mut());
}

fn power_toughness(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let obj = &runner.state().objects[&id];
    (obj.power(Reader::Outside), obj.toughness(Reader::Outside))
}

fn tokens_named(runner: &GameRunner, name: &str) -> usize {
    runner
        .state()
        .objects
        .values()
        .filter(|obj| obj.is_token && obj.zone == Zone::Battlefield && obj.name == name)
        .count()
}

/// Whether `viewer`'s projection of the game shows `card` by name.
fn sees_card(runner: &GameRunner, viewer: PlayerId, card: ObjectId, name: &str) -> bool {
    filter_state_for_viewer(runner.state(), viewer)
        .objects
        .get(&card)
        .is_some_and(|obj| obj.name == name)
}

/// The real solve path: P0's end step begins, the "To solve" trigger is put on
/// the stack if its condition holds, and it resolves.
fn pass_to_p0_end_step_and_resolve(runner: &mut GameRunner) {
    runner.advance_to_end_step();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().phase,
        Phase::End,
        "REACH-GUARD: P0's end step"
    );
}

/// Case of the Gateway Express: "Solved — Creatures you control get +1/+0."
/// Two copies are on the battlefield. Neither is solved: no bonus. Then one has
/// the designation and the other does not: the bonus applies once, from the
/// solved permanent only (CR 720.3b: the designation belongs to the permanent,
/// not to the card text).
///
/// The designation is set on the permanent directly, the one step here that is
/// not the production path: this Case's "To solve — Three or more creatures
/// attacked this turn." lowers to an unevaluated text condition today, so its
/// end-step trigger never solves it. `Effect::SolveCase` marks the layers when
/// it sets the designation; because this test does that effect's write itself,
/// it does that mark itself too. The other three tests leave both to the engine.
#[test]
fn case_of_the_gateway_express_boosts_creatures_only_from_a_solved_case() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let their_bear = scenario.add_creature(P1, "Their Bear", 2, 2).id();
    let first = add_case(
        &mut scenario,
        "Case of the Gateway Express",
        CASE_OF_THE_GATEWAY_EXPRESS,
    );
    let second = add_case(
        &mut scenario,
        "Case of the Gateway Express",
        CASE_OF_THE_GATEWAY_EXPRESS,
    );
    let mut runner = scenario.build();

    settle(&mut runner);
    assert!(!is_solved(&runner, first) && !is_solved(&runner, second));
    assert_eq!(
        power_toughness(&runner, bear),
        (Some(2), Some(2)),
        "CR 702.169b: an unsolved Case's Solved ability does not apply"
    );

    runner
        .state_mut()
        .objects
        .get_mut(&first)
        .and_then(|obj| obj.case_state.as_mut())
        .expect("REACH-GUARD: the Case carries its solve state")
        .is_solved = true;
    // Hand-written designation, hand-written invalidation (see above).
    mark_layers_full(runner.state_mut());
    settle(&mut runner);

    assert!(is_solved(&runner, first) && !is_solved(&runner, second));
    assert_eq!(
        power_toughness(&runner, bear),
        (Some(3), Some(2)),
        "the solved Case, and only it, gives creatures you control +1/+0"
    );
    assert_eq!(
        power_toughness(&runner, their_bear),
        (Some(2), Some(2)),
        "\"creatures you control\": an opponent's creature gets nothing"
    );
}

/// Case of the Locked Hothouse: "Solved — You may look at the top card of your
/// library any time, ..." With seven lands the Case solves at P0's end step.
/// Before that P0 cannot see the top card of their library; after it P0 can,
/// and P1 still cannot.
#[test]
fn case_of_the_locked_hothouse_lets_its_controller_look_only_once_solved() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..7 {
        scenario.add_basic_land(P0, ManaColor::Green);
    }
    let top = scenario.add_card_to_library_top(P0, "Top Card");
    let case = add_case(
        &mut scenario,
        "Case of the Locked Hothouse",
        CASE_OF_THE_LOCKED_HOTHOUSE,
    );
    let mut runner = scenario.build();

    settle(&mut runner);
    assert!(!is_solved(&runner, case));
    assert!(
        !sees_card(&runner, P0, top, "Top Card"),
        "CR 702.169b: an unsolved Case grants no look at the top card"
    );

    pass_to_p0_end_step_and_resolve(&mut runner);
    assert!(
        is_solved(&runner, case),
        "REACH-GUARD: seven lands solve the Case at its controller's end step (CR 720.3a)"
    );
    // Nothing is marked here: P0 sees the card only if solving itself caused
    // the look permission to be re-derived.
    settle(&mut runner);

    assert_eq!(
        runner.state().library_of(P0).front(),
        Some(&top),
        "REACH-GUARD: the same card is still on top"
    );
    assert!(
        sees_card(&runner, P0, top, "Top Card"),
        "the solved Case lets its controller look at the top card of their library"
    );
    assert!(
        !sees_card(&runner, P1, top, "Top Card"),
        "\"your library\": the opponent does not see it"
    );
}

/// Case of the Gorgon's Kiss: "Solved — This Case is a 4/4 Gorgon creature with
/// deathtouch and lifelink in addition to its other types." The Case starts as
/// printed: an Enchantment — Case with no power or toughness (CR 208.3). Day of
/// Judgment puts three creature cards into a graveyard, which meets the solve
/// condition; the Case, not a creature, survives it. At P0's end step it
/// becomes solved and is then a 4/4 Gorgon creature that is still an
/// enchantment and a Case.
#[test]
fn case_of_the_gorgons_kiss_is_a_creature_only_once_solved() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let victims = [
        scenario.add_creature(P1, "Victim A", 2, 2).id(),
        scenario.add_creature(P1, "Victim B", 2, 2).id(),
        scenario.add_creature(P1, "Victim C", 2, 2).id(),
    ];
    let case = add_case(
        &mut scenario,
        "Case of the Gorgon's Kiss",
        CASE_OF_THE_GORGONS_KISS,
    );
    let wrath = scenario
        .add_spell_to_hand_from_oracle(P0, "Day of Judgment", false, DAY_OF_JUDGMENT)
        .id();
    let mut runner = scenario.build();

    runner.cast(wrath).resolve();
    for victim in victims {
        assert_eq!(
            runner.state().objects[&victim].zone,
            Zone::Graveyard,
            "REACH-GUARD: three creature cards were put into a graveyard this turn"
        );
    }
    settle(&mut runner);
    assert!(!is_solved(&runner, case));
    assert_eq!(
        runner.state().objects[&case].zone,
        Zone::Battlefield,
        "an unsolved Case is not a creature, so \"destroy all creatures\" leaves it"
    );
    assert!(
        !runner.state().objects[&case]
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "CR 702.169b: an unsolved Case is not a creature"
    );
    assert_eq!(
        power_toughness(&runner, case),
        (None, None),
        "CR 208.3: the unsolved Case, a noncreature permanent, has no power or toughness"
    );

    pass_to_p0_end_step_and_resolve(&mut runner);
    assert!(
        is_solved(&runner, case),
        "REACH-GUARD: the Case solves at its controller's end step (CR 720.3a)"
    );
    // Nothing is marked here: the Case is a creature only if solving itself
    // caused its characteristics to be re-derived.
    settle(&mut runner);

    let solved = &runner.state().objects[&case];
    assert_eq!(solved.zone, Zone::Battlefield);
    for core_type in [CoreType::Creature, CoreType::Enchantment] {
        assert!(
            solved.card_types.core_types.contains(&core_type),
            "\"in addition to its other types\": expected {core_type:?} in {:?}",
            solved.card_types.core_types
        );
    }
    for subtype in ["Gorgon", "Case"] {
        assert!(
            solved.card_types.subtypes.iter().any(|s| s == subtype),
            "expected {subtype} in {:?}",
            solved.card_types.subtypes
        );
    }
    assert_eq!(power_toughness(&runner, case), (Some(4), Some(4)));
    assert!(solved.has_keyword(&Keyword::Deathtouch));
    assert!(solved.has_keyword(&Keyword::Lifelink));
}

/// Case of the Pilfered Proof: "Solved — If one or more tokens would be created
/// under your control, those tokens plus a Clue token are created instead."
/// Raise the Alarm creates two Soldiers and no Clue while the Case is unsolved.
/// With three Detectives the Case solves at P0's end step, and a second Raise
/// the Alarm then creates two Soldiers plus one Clue.
#[test]
fn case_of_the_pilfered_proof_adds_a_clue_only_once_solved() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    for name in ["Detective A", "Detective B", "Detective C"] {
        scenario
            .add_creature(P0, name, 1, 1)
            .with_subtypes(vec!["Detective"]);
    }
    let case = add_case(
        &mut scenario,
        "Case of the Pilfered Proof",
        CASE_OF_THE_PILFERED_PROOF,
    );
    let first_alarm = scenario
        .add_spell_to_hand_from_oracle(P0, "Raise the Alarm", true, RAISE_THE_ALARM)
        .id();
    let second_alarm = scenario
        .add_spell_to_hand_from_oracle(P0, "Raise the Alarm", true, RAISE_THE_ALARM)
        .id();
    let mut runner = scenario.build();

    assert!(!is_solved(&runner, case));
    runner.cast(first_alarm).resolve();
    assert_eq!(
        tokens_named(&runner, "Soldier Token"),
        2,
        "REACH-GUARD: the first Raise the Alarm resolved and created its tokens"
    );
    assert_eq!(
        tokens_named(&runner, "Clue Token"),
        0,
        "CR 702.169b: an unsolved Case replaces no token creation"
    );

    pass_to_p0_end_step_and_resolve(&mut runner);
    assert!(
        is_solved(&runner, case),
        "REACH-GUARD: three Detectives solve the Case at its controller's end step (CR 720.3a)"
    );

    runner.cast(second_alarm).resolve();
    assert_eq!(tokens_named(&runner, "Soldier Token"), 4);
    assert_eq!(
        tokens_named(&runner, "Clue Token"),
        1,
        "the solved Case adds exactly one Clue to the token creation"
    );
}

const CASE_OF_THE_RANSACKED_LAB: &str = "Instant and sorcery spells you cast cost {1} less to cast.\nTo solve \u{2014} You've cast four or more instant and sorcery spells this turn. (If unsolved, solve at the beginning of your end step.)\nSolved \u{2014} Whenever you cast an instant or sorcery spell, draw a card.";

const CASE_OF_THE_TRAMPLED_GARDEN: &str = "When this Case enters, distribute two +1/+1 counters among one or two target creatures you control.\nTo solve \u{2014} Creatures you control have total power 8 or greater. (If unsolved, solve at the beginning of your end step.)\nSolved \u{2014} Whenever you attack, put a +1/+1 counter on target attacking creature. It gains trample until end of turn.";

/// Case of the Ransacked Lab: "Solved — Whenever you cast an instant or sorcery
/// spell, draw a card." Four instants cast while the Case is unsolved draw
/// nothing, including the fourth, which meets the solve condition before the
/// end step solves the Case. A fifth, cast after it solves, draws one card.
#[test]
fn case_of_the_ransacked_lab_draws_only_once_solved() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let second_card = scenario.add_card_to_library_top(P0, "Second Card");
    let top_card = scenario.add_card_to_library_top(P0, "Top Card");
    let case = add_case(
        &mut scenario,
        "Case of the Ransacked Lab",
        CASE_OF_THE_RANSACKED_LAB,
    );
    let alarms: Vec<ObjectId> = (0..5)
        .map(|_| {
            scenario
                .add_spell_to_hand_from_oracle(P0, "Raise the Alarm", true, RAISE_THE_ALARM)
                .id()
        })
        .collect();
    let mut runner = scenario.build();

    for &alarm in &alarms[..4] {
        runner.cast(alarm).resolve();
        runner.advance_until_stack_empty();
    }
    assert_eq!(
        tokens_named(&runner, "Soldier Token"),
        8,
        "REACH-GUARD: four instants were cast and resolved"
    );
    assert!(!is_solved(&runner, case));
    assert_eq!(
        runner.state().objects[&top_card].zone,
        Zone::Library,
        "CR 702.169c: an unsolved Case's Solved ability does not trigger"
    );

    pass_to_p0_end_step_and_resolve(&mut runner);
    assert!(
        is_solved(&runner, case),
        "REACH-GUARD: the Case solves at its controller's end step (CR 720.3a)"
    );

    runner.cast(alarms[4]).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&top_card].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&second_card].zone, Zone::Library);
}

/// Case of the Trampled Garden: "Solved — Whenever you attack, put a +1/+1
/// counter on target attacking creature. It gains trample until end of turn."
/// The same attack is made with the Case unsolved and solved. The designation
/// is set on the permanent directly: the test above covers the real solve path.
#[test]
fn case_of_the_trampled_garden_triggers_on_attack_only_once_solved() {
    for solved in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
        let case = add_case(
            &mut scenario,
            "Case of the Trampled Garden",
            CASE_OF_THE_TRAMPLED_GARDEN,
        );
        let mut runner = scenario.build();
        runner
            .state_mut()
            .objects
            .get_mut(&case)
            .and_then(|obj| obj.case_state.as_mut())
            .expect("REACH-GUARD: the Case carries its solve state")
            .is_solved = solved;

        runner.advance_to_combat();
        runner
            .declare_attackers(&[(bear, AttackTarget::Player(P1))])
            .expect("REACH-GUARD: the Bear attacks");
        runner.advance_until_stack_empty();
        settle(&mut runner);

        let expected = if solved { 3 } else { 2 };
        assert_eq!(
            power_toughness(&runner, bear),
            (Some(expected), Some(expected)),
            "CR 702.169c: solved = {solved}"
        );
        assert_eq!(
            runner.state().objects[&bear].has_keyword(&Keyword::Trample),
            solved
        );
    }
}
