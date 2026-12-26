//! Issue #9088 — In Search of Greatness read "1 plus the greatest mana value
//! among other permanents you control" as a bare "1", so it offered only mana
//! value 1 permanents whatever the board held.

use engine::game::scenario::{CardBuilder, GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const IN_SEARCH_OF_GREATNESS: &str = "At the beginning of your upkeep, you may cast a permanent spell from your hand with mana value equal to 1 plus the greatest mana value among other permanents you control without paying its mana cost. If you don't, scry 1.";

/// A printed creature: name, mana cost, power, toughness, Oracle text.
type Creature = (&'static str, &'static str, i32, i32, &'static str);

const ELVISH_MYSTIC: Creature = ("Elvish Mystic", "{G}", 1, 1, "{T}: Add {G}.");
const GRIZZLY_BEARS: Creature = ("Grizzly Bears", "{1}{G}", 2, 2, "");
const CENTAUR_COURSER: Creature = ("Centaur Courser", "{2}{G}", 3, 3, "");
const HILL_GIANT: Creature = ("Hill Giant", "{3}{R}", 3, 3, "");
const SERRA_ANGEL: Creature = (
    "Serra Angel",
    "{3}{W}{W}",
    4,
    4,
    "Flying\nVigilance (Attacking doesn't cause this creature to tap.)",
);
const COLOSSAL_DREADMAW: Creature = (
    "Colossal Dreadmaw",
    "{4}{G}{G}",
    6,
    6,
    "Trample (This creature can deal excess combat damage to the player or planeswalker it's attacking.)",
);
const WALKING_BALLISTA: Creature = (
    "Walking Ballista",
    "{X}{X}",
    0,
    0,
    "This creature enters with X +1/+1 counters on it.\n{4}: Put a +1/+1 counter on this creature.\nRemove a +1/+1 counter from this creature: It deals 1 damage to any target.",
);

/// P0 controls In Search of Greatness (itself mana value 2) as their turn begins.
fn setup() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    scenario
        .add_enchantment_from_oracle(P0, "In Search of Greatness", IN_SEARCH_OF_GREATNESS)
        .with_mana_cost(parse_mtgjson_mana_cost("{G}{G}"));
    scenario.with_library_top(P0, &["Forest", "Island", "Swamp"]);
    scenario
}

fn finish<'a>(mut card: CardBuilder<'a>, creature: Creature) -> CardBuilder<'a> {
    let (_, cost, _, _, text) = creature;
    if !text.is_empty() {
        card.from_oracle_text(text);
    }
    card.with_mana_cost(parse_mtgjson_mana_cost(cost));
    card
}

fn on_battlefield(
    scenario: &mut GameScenario,
    player: PlayerId,
    creature: Creature,
) -> CardBuilder<'_> {
    let (name, _, power, toughness, _) = creature;
    finish(
        scenario.add_creature(player, name, power, toughness),
        creature,
    )
}

fn in_hand(scenario: &mut GameScenario, creature: Creature) -> ObjectId {
    let (name, _, power, toughness, _) = creature;
    finish(
        scenario.add_creature_to_hand(P0, name, power, toughness),
        creature,
    )
    .id()
}

/// CR 503.1a: enter P0's upkeep with exactly the enchantment's trigger on the stack.
fn upkeep_trigger(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    runner.advance_to_upkeep();
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.stack_names(), ["In Search of Greatness"]);
    runner
}

fn assert_optional_cast_prompt(runner: &GameRunner) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "expected P0's optional cast prompt, got {:?}",
        runner.state().waiting_for
    );
}

/// Accept the optional cast and return the cards offered from hand.
fn accept_and_list_castable(runner: &mut GameRunner) -> Vec<ObjectId> {
    assert_optional_cast_prompt(runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the cast");
    match &runner.state().waiting_for {
        WaitingFor::EffectZoneChoice {
            player: P0, cards, ..
        } => cards.clone(),
        other => panic!("expected P0's pick from hand, got {other:?}"),
    }
}

/// Pick `card`, let the free spell resolve, and require a clean end with no scry.
fn cast_from_hand(runner: &mut GameRunner, card: ObjectId) {
    let library = runner.state().players[0].library.clone();
    runner
        .act(GameAction::SelectCards { cards: vec![card] })
        .expect("cast the chosen card");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&card].zone, Zone::Battlefield);
    assert_eq!(runner.state().players[0].library, library, "no scry");
    assert_settled(runner);
}

/// CR 701.22a: require P0's scry 1 over the top card and put that card on the bottom.
fn scry_to_bottom(runner: &mut GameRunner) {
    let top = runner.state().players[0].library[0];
    match &runner.state().waiting_for {
        WaitingFor::ScryChoice { player: P0, cards } => assert_eq!(*cards, [top]),
        other => panic!("expected P0's scry 1, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("bottom the scried card");
    assert_eq!(runner.state().players[0].library.last(), Some(&top));
    assert_settled(runner);
}

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "expected P0 to hold priority, got {:?}",
        runner.state().waiting_for
    );
}

/// The bound is 1 + 2 = 3: exactly 3, permanent spells only (CR 110.4b), and an
/// opponent's larger permanent doesn't raise it.
#[test]
fn offers_exactly_one_more_than_greatest_other_mana_value() {
    let mut scenario = setup();
    on_battlefield(&mut scenario, P0, GRIZZLY_BEARS);
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    on_battlefield(&mut scenario, P1, COLOSSAL_DREADMAW);
    let courser = in_hand(&mut scenario, CENTAUR_COURSER);
    in_hand(&mut scenario, ELVISH_MYSTIC);
    in_hand(&mut scenario, HILL_GIANT);
    scenario
        .add_spell_to_hand_from_oracle(P0, "Divination", false, "Draw two cards.")
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}"));
    scenario.add_land_to_hand(P0, "Forest").as_basic();

    let mut runner = upkeep_trigger(scenario);
    runner.advance_until_stack_empty();
    assert_eq!(accept_and_list_castable(&mut runner), [courser]);
    // CR 608.2g: the spell is cast as the ability resolves, for free.
    cast_from_hand(&mut runner, courser);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert!(!runner.state().objects[&forest].tapped);
}

/// CR 202.3a + CR 202.3e: a land and a battlefield {X}{X} are both mana value 0,
/// and "other" excludes the enchantment's own 2, so the bound is 1.
#[test]
fn source_lands_and_battlefield_x_do_not_raise_the_bound() {
    let mut scenario = setup();
    scenario.add_basic_land(P0, ManaColor::Green);
    let ballista = on_battlefield(&mut scenario, P0, WALKING_BALLISTA)
        .with_plus_counters(2)
        .id();
    let mystic = in_hand(&mut scenario, ELVISH_MYSTIC);
    in_hand(&mut scenario, CENTAUR_COURSER);

    let mut runner = upkeep_trigger(scenario);
    runner
        .state_mut()
        .objects
        .get_mut(&ballista)
        .unwrap()
        .cost_x_paid = Some(2);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&ballista].zone, Zone::Battlefield);
    assert_eq!(accept_and_list_castable(&mut runner), [mystic]);
    cast_from_hand(&mut runner, mystic);
}

/// Ruling: with no other permanents, a mana value 1 permanent spell may be cast.
#[test]
fn no_other_permanents_allows_mana_value_one() {
    let mut scenario = setup();
    let mystic = in_hand(&mut scenario, ELVISH_MYSTIC);
    in_hand(&mut scenario, CENTAUR_COURSER);

    let mut runner = upkeep_trigger(scenario);
    runner.advance_until_stack_empty();
    assert_eq!(accept_and_list_castable(&mut runner), [mystic]);
    cast_from_hand(&mut runner, mystic);
}

#[test]
fn declining_scries_one() {
    let mut scenario = setup();
    on_battlefield(&mut scenario, P0, GRIZZLY_BEARS);
    let courser = in_hand(&mut scenario, CENTAUR_COURSER);

    let mut runner = upkeep_trigger(scenario);
    runner.advance_until_stack_empty();
    assert_optional_cast_prompt(&runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline the cast");
    scry_to_bottom(&mut runner);
    assert_eq!(runner.state().objects[&courser].zone, Zone::Hand);
}

/// CR 608.2c: "If you don't" asks whether a spell was cast, not whether the
/// prompt was accepted.
#[test]
fn accepting_then_casting_nothing_scries_one() {
    let mut scenario = setup();
    on_battlefield(&mut scenario, P0, GRIZZLY_BEARS);
    let courser = in_hand(&mut scenario, CENTAUR_COURSER);

    let mut runner = upkeep_trigger(scenario);
    runner.advance_until_stack_empty();
    assert_eq!(accept_and_list_castable(&mut runner), [courser]);
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("choose no card");
    scry_to_bottom(&mut runner);
    assert_eq!(runner.state().objects[&courser].zone, Zone::Hand);
}

/// CR 608.2h: the bound is read as the trigger resolves. Hill Giant (4) dies in
/// response, leaving Grizzly Bears (2) as the greatest.
#[test]
fn bound_is_read_as_the_trigger_resolves() {
    let mut scenario = setup();
    on_battlefield(&mut scenario, P0, GRIZZLY_BEARS);
    let giant = on_battlefield(&mut scenario, P0, HILL_GIANT).id();
    let courser = in_hand(&mut scenario, CENTAUR_COURSER);
    in_hand(&mut scenario, SERRA_ANGEL);
    let bolt = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Lightning Bolt",
            true,
            "Lightning Bolt deals 3 damage to any target.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
        .id();

    let mut runner = upkeep_trigger(scenario);
    runner
        .state_mut()
        .add_mana_to_pool(P0, ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]));
    runner
        .cast(bolt)
        .target_object(giant)
        .commit()
        .stop_at_optional()
        .resolve()
        .assert_zone(&[giant], Zone::Graveyard);
    assert_eq!(accept_and_list_castable(&mut runner), [courser]);
}

/// CR 608.2d: with nothing castable at the bound (3), the cast isn't offered.
#[test]
fn no_castable_spell_scries_without_a_cast_prompt() {
    let mut scenario = setup();
    on_battlefield(&mut scenario, P0, GRIZZLY_BEARS);
    in_hand(&mut scenario, ELVISH_MYSTIC);
    in_hand(&mut scenario, HILL_GIANT);

    let mut runner = upkeep_trigger(scenario);
    runner.advance_until_stack_empty();
    scry_to_bottom(&mut runner);
}
