//! CR 118.12 + CR 608.2c: "If you do" asks about the step just before it. When that
//! step is a "you may" whose own condition was false, it was never offered, so an
//! earlier accepted "you may" must not answer for it.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const MUDBUTTON_CLANGER: &str = "Kinship — At the beginning of your upkeep, you may look at the top card of your library. If it shares a creature type with this creature, you may reveal it. If you do, this creature gets +1/+1 until end of turn.";
const WINNOWER_PATROL: &str = "Kinship — At the beginning of your upkeep, you may look at the top card of your library. If it shares a creature type with this creature, you may reveal it. If you do, put a +1/+1 counter on this creature.";
const PLANE_MERGE_ELF: &str = "Landship — At the beginning of your upkeep, you may look at the top card of your library. If it's a land, you may reveal it. If you do, create a 1/1 green Elf Warrior creature token.\nKinfall — Whenever a creature enters the battlefield under your control, if it shares a creature type with Plane-Merge Elf, creatures you control get +1/+1 until end of turn.";
const GARGANTUAN_GORILLA: &str = "At the beginning of your upkeep, you may sacrifice a Forest. If you sacrifice a snow Forest this way, this creature gains trample until end of turn. If you don't sacrifice a Forest, sacrifice this creature and it deals 7 damage to you.\n{T}: This creature deals damage equal to its power to another target creature. That creature deals damage equal to its power to this creature.";
const JOURNEY_TO_THE_ORACLE: &str = "You may put any number of land cards from your hand onto the battlefield. Then if you control eight or more lands, you may discard a card. If you do, return Journey to the Oracle to its owner's hand.";

/// Name, printed power, subtypes, Oracle text.
type Card = (&'static str, i32, &'static [&'static str], &'static str);
const CLANGER: Card = (
    "Mudbutton Clanger",
    1,
    &["Goblin", "Warrior"],
    MUDBUTTON_CLANGER,
);
const PATROL: Card = ("Winnower Patrol", 3, &["Elf", "Warrior"], WINNOWER_PATROL);
const ELF: Card = ("Plane-Merge Elf", 3, &["Elf", "Warrior"], PLANE_MERGE_ELF);

fn build(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    // An empty list would make every "shares a creature type" false.
    runner.state_mut().all_creature_types = ["Ape", "Bear", "Elf", "Goblin", "Scout", "Warrior"]
        .map(String::from)
        .to_vec();
    runner
}

/// Passes priority until the stack is empty, giving `answers` to the "you may"
/// prompts in order. Fails on a prompt too many or too few.
fn resolve(runner: &mut GameRunner, answers: &[bool]) {
    let mut answers = answers.iter();
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { .. } => {
                let accept = *answers.next().expect("one \"you may\" prompt too many");
                runner
                    .act(GameAction::DecideOptionalEffect { accept })
                    .expect("answer the prompt");
            }
            WaitingFor::EffectZoneChoice { cards, count, .. } => {
                let cards = cards.into_iter().take(count).collect();
                runner
                    .act(GameAction::SelectCards { cards })
                    .expect("choose the cards");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                assert_eq!(answers.len(), 0, "a \"you may\" was not offered");
                return;
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    panic!("the stack did not empty");
}

/// Starts P0's upkeep and resolves the one trigger it puts on the stack.
fn resolve_upkeep(runner: &mut GameRunner, answers: &[bool]) {
    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(runner.state().stack.len(), 1, "the upkeep trigger");
    resolve(runner, answers);
}

#[derive(Clone, Copy, Debug)]
enum Top {
    Bear,
    Goblin,
    Elf,
    Instant,
    Land,
}

/// P0's upkeep with one creature in play and `top` on the library. Returns the runner
/// and the creature.
fn upkeep_with(
    (name, power, subtypes, oracle): Card,
    top: Top,
    answers: &[bool],
) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    let creature = scenario
        .add_creature(P0, name, power, power)
        .with_subtypes(subtypes.to_vec())
        .from_oracle_text(oracle)
        .id();
    let card = match top {
        Top::Bear => scenario
            .add_creature_to_library_top(P0, "Runeclaw Bear", 2, 2)
            .with_subtypes(vec!["Bear"])
            .id(),
        Top::Goblin => scenario
            .add_creature_to_library_top(P0, "Goblin Guide", 2, 2)
            .with_subtypes(vec!["Goblin", "Scout"])
            .id(),
        Top::Elf => scenario
            .add_creature_to_library_top(P0, "Llanowar Elves", 1, 1)
            .with_subtypes(vec!["Elf"])
            .id(),
        Top::Instant => scenario
            .add_spell_to_library_top(P0, "Lightning Bolt", true)
            .id(),
        Top::Land => scenario
            .add_land_to_library_top(P0, "Forest")
            .with_subtypes(vec!["Forest"])
            .id(),
    };
    let mut runner = build(scenario);
    resolve_upkeep(&mut runner, answers);
    assert_eq!(
        runner.state().players[0].library[0],
        card,
        "the card stays on top"
    );
    (runner, creature)
}

fn power(runner: &GameRunner, id: ObjectId) -> Option<i32> {
    runner.state().objects[&id].power(Reader::Outside)
}

#[test]
fn kinship_bonus_needs_the_reveal() {
    let look_only: &[bool] = &[true];
    for (card, top, answers, expected) in [
        // No shared type: the reveal is never offered.
        (CLANGER, Top::Bear, look_only, 1),
        (CLANGER, Top::Instant, look_only, 1),
        (PATROL, Top::Bear, look_only, 3),
        // Shared type: the bonus follows the answer to the reveal.
        (CLANGER, Top::Goblin, &[true, true], 2),
        (CLANGER, Top::Goblin, &[true, false], 1),
        (PATROL, Top::Elf, &[true, true], 4),
        // Declined look.
        (CLANGER, Top::Bear, &[false], 1),
    ] {
        let (runner, creature) = upkeep_with(card, top, answers);
        assert_eq!(
            power(&runner, creature),
            Some(expected),
            "{} with {top:?} on top, answers {answers:?}",
            card.0
        );
    }
}

#[test]
fn plane_merge_elf_makes_a_token_only_for_a_revealed_land() {
    let look_only: &[bool] = &[true];
    for (top, answers, creatures) in [(Top::Bear, look_only, 1), (Top::Land, &[true, true], 2)] {
        let (runner, _) = upkeep_with(ELF, top, answers);
        assert_eq!(runner.battlefield_count(P0), creatures, "{top:?} on top");
    }
}

/// The skipped trample step is mandatory, so "If you don't sacrifice a Forest" still
/// reads the accepted sacrifice.
#[test]
fn a_skipped_mandatory_step_keeps_the_earlier_answer() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    let gorilla = scenario
        .add_creature(P0, "Gargantuan Gorilla", 7, 7)
        .with_subtypes(vec!["Ape"])
        .from_oracle_text(GARGANTUAN_GORILLA)
        .id();
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = build(scenario);
    resolve_upkeep(&mut runner, &[true]);

    let state = runner.state();
    assert_eq!(state.objects[&forest].zone, Zone::Graveyard);
    assert_eq!(state.objects[&gorilla].zone, Zone::Battlefield);
    assert!(!state.objects[&gorilla].has_keyword(&Keyword::Trample));
    assert_eq!(runner.life(P0), 20);
}

/// The land choice pauses the spell, so its tail resumes on another path than kinship.
#[test]
fn journey_to_the_oracle_returns_only_after_the_discard() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let journey = scenario
        .add_spell_to_hand_from_oracle(P0, "Journey to the Oracle", false, JOURNEY_TO_THE_ORACLE)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let land = scenario
        .add_land_to_hand(P0, "Forest")
        .with_subtypes(vec!["Forest"])
        .id();
    let held = scenario.add_card_to_hand(P0, "Lightning Bolt");
    let mut runner = build(scenario);
    runner.cast(journey).commit();
    resolve(&mut runner, &[true]);

    let zone = |id: ObjectId| runner.state().objects[&id].zone;
    assert_eq!(zone(land), Zone::Battlefield);
    assert_eq!(zone(held), Zone::Hand);
    assert_eq!(zone(journey), Zone::Graveyard);
}

/// With no land in hand the first choice ends without a pause.
#[test]
fn journey_to_the_oracle_with_an_empty_hand_goes_to_the_graveyard() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let journey = scenario
        .add_spell_to_hand_from_oracle(P0, "Journey to the Oracle", false, JOURNEY_TO_THE_ORACLE)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = build(scenario);
    runner.cast(journey).commit();
    resolve(&mut runner, &[true]);

    assert_eq!(runner.state().objects[&journey].zone, Zone::Graveyard);
}
