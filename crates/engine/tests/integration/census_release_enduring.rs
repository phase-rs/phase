//! Runtime witnesses for the Enduring Courage and Enduring Innocence census rows released with
//! this change. Both cards use their verbatim Oracle text, are parsed at runtime, and are driven
//! through public `GameRunner` actions; spells are cast for free and the only synthetic setup is
//! re-seating the active player between sorcery-speed casts.
//!
//! - The dies trigger returns that card, and only that card, as a noncreature enchantment under
//!   its OWNER's control (CR 603.4 + CR 205.1a + CR 400.7).
//! - Courage pumps each OTHER creature entering under its controller.
//! - Innocence draws for its current controller, once each turn.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{TargetFilter, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const COURAGE: &str = "Whenever another creature you control enters, it gets +2/+0 and gains haste until end of turn.\nWhen Enduring Courage dies, if it was a creature, return it to the battlefield under its owner's control. It's an enchantment. (It's not a creature.)";
const INNOCENCE: &str = "Lifelink\nWhenever one or more other creatures you control with power 2 or less enter, draw a card. This ability triggers only once each turn.\nWhen Enduring Innocence dies, if it was a creature, return it to the battlefield under its owner's control. It's an enchantment. (It's not a creature.)";
const MURDER: &str = "Destroy target creature.";
const DEMYSTIFY: &str = "Destroy target enchantment.";
const BOOMERANG: &str = "Return target permanent to its owner's hand.";
const CREMATE: &str = "Exile target card from a graveyard.\nDraw a card.";
const ACT_OF_TREASON: &str = "Gain control of target creature until end of turn. Untap that creature. It gains haste until end of turn. (It can attack and {T} this turn.)";
const RAISE_THE_ALARM: &str = "Create two 1/1 white Soldier creature tokens.";
const PHYREXIAN_METAMORPH: &str = "({U/P} can be paid with either {U} or 2 life.)\nYou may have this creature enter as a copy of any artifact or creature on the battlefield, except it's an artifact in addition to its other types.";
const HONOR_THE_PAST: &str = "Return target creature card with mana value 6 or less from your graveyard to the battlefield. It's an artifact. (It's no longer a creature.)";
const CACKLING_COUNTERPART: &str = "Create a token that's a copy of target creature you control.\nFlashback {5}{U}{U} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";

#[derive(Clone, Copy)]
enum Card {
    Courage,
    Innocence,
}

impl Card {
    fn spec(self) -> (&'static str, i32, i32, &'static str, [&'static str; 2]) {
        match self {
            Card::Courage => ("Enduring Courage", 3, 3, COURAGE, ["Dog", "Glimmer"]),
            Card::Innocence => ("Enduring Innocence", 2, 1, INNOCENCE, ["Sheep", "Glimmer"]),
        }
    }

    fn on_battlefield(self, scenario: &mut GameScenario) -> ObjectId {
        let (name, power, toughness, text, subtypes) = self.spec();
        scenario
            .add_creature_from_oracle(P0, name, power, toughness, text)
            .as_enchantment()
            .as_creature()
            .with_subtypes(subtypes.to_vec())
            .id()
    }

    fn in_hand(self, scenario: &mut GameScenario) -> ObjectId {
        let (name, power, toughness, text, subtypes) = self.spec();
        scenario
            .add_creature_to_hand_from_oracle(P0, name, power, toughness, text)
            .as_enchantment()
            .as_creature()
            .with_subtypes(subtypes.to_vec())
            .id()
    }
}

fn board() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["P0 A", "P0 B", "P0 C", "P0 D", "P0 E", "P0 F"]);
    scenario.with_library_top(P1, &["P1 A", "P1 B", "P1 C", "P1 D", "P1 E", "P1 F"]);
    scenario
}

fn spell(scenario: &mut GameScenario, player: PlayerId, name: &str, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, name != "Act of Treason", text)
        .id()
}

fn creature(scenario: &mut GameScenario, player: PlayerId, power: i32) -> ObjectId {
    scenario
        .add_creature_to_hand(player, "Vanilla Bear", power, 2)
        .with_subtypes(vec!["Bear"])
        .id()
}

/// Cast `spell` at `target` and resolve only the spell, leaving any trigger on the stack.
fn cast_at(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    runner.cast(spell).target_object(target).commit();
    for _ in 0..4 {
        if zone(runner, spell) != Zone::Stack {
            return;
        }
        runner.pass_holding_team().expect("pass priority");
    }
    panic!("the spell never resolved");
}

fn cast_and_settle(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    cast_at(runner, spell, target);
    runner.advance_until_stack_empty();
}

fn enter(runner: &mut GameRunner, card: ObjectId) {
    let _ = runner.cast(card).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(zone(runner, card), Zone::Battlefield);
    assert!(runner.state().stack.is_empty());
}

fn give_turn(runner: &mut GameRunner, seat: PlayerId) {
    let state = runner.state_mut();
    state.active_player = seat;
    state.priority_player = seat;
    state.waiting_for = WaitingFor::Priority { player: seat };
}

/// Hand `seat` priority without changing whose turn it is.
fn give_priority(runner: &mut GameRunner, seat: PlayerId) {
    let state = runner.state_mut();
    state.priority_player = seat;
    state.waiting_for = WaitingFor::Priority { player: seat };
}

fn resolve_instant(runner: &mut GameRunner, spell: ObjectId) {
    let _ = runner.cast(spell).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(zone(runner, spell), Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
}

/// Play the turn structure forward to P0's next precombat main phase.
fn next_p0_turn(runner: &mut GameRunner) {
    let start = runner.state().turn_number;
    for _ in 0..128 {
        let state = runner.state();
        if state.turn_number > start
            && state.active_player == P0
            && state.phase == Phase::PreCombatMain
        {
            return;
        }
        match state.waiting_for {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass priority");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: vec![],
                        bands: vec![],
                    })
                    .expect("declare no attackers");
            }
            ref other => panic!("unexpected prompt while advancing turns: {other:?}"),
        }
    }
    panic!("never reached P0's next turn");
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn hand(runner: &GameRunner, seat: PlayerId) -> usize {
    runner.state().players[seat.0 as usize].hand.len()
}

fn is_creature(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id]
        .card_types
        .core_types
        .contains(&CoreType::Creature)
}

fn power_and_haste(runner: &GameRunner, id: ObjectId) -> (Option<i32>, bool) {
    let obj = &runner.state().objects[&id];
    (obj.power(Reader::Outside), obj.has_keyword(&Keyword::Haste))
}

fn has_effect_on(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().transient_continuous_effects.iter().any(|e| {
        e.source_id == id
            || matches!(e.affected, TargetFilter::SpecificObject { id: hit } if hit == id)
    })
}

fn assert_returned_enchantment(runner: &GameRunner, id: ObjectId) {
    let obj = &runner.state().objects[&id];
    assert_eq!(obj.zone, Zone::Battlefield);
    // CR 205.1a: the new card type replaces every existing card type.
    assert_eq!(obj.card_types.core_types, [CoreType::Enchantment]);
    assert!(
        obj.card_types.subtypes.is_empty(),
        "no creature types after returning: {:?}",
        obj.card_types.subtypes
    );
}

/// Destroy the creature, check its dies trigger is on the stack, then resolve it.
fn die(runner: &mut GameRunner, murder: ObjectId, victim: ObjectId) {
    cast_at(runner, murder, victim);
    assert_eq!(zone(runner, victim), Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1, "the dies trigger is waiting");
    runner.advance_until_stack_empty();
}

// T1 + T3
fn returns_once_as_enchantment(card: Card) {
    let mut scenario = board();
    let enduring = card.on_battlefield(&mut scenario);
    let bystander = scenario
        .add_creature(P0, "Bystander", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let murder = spell(&mut scenario, P0, "Murder", MURDER);
    let demystify = spell(&mut scenario, P0, "Demystify", DEMYSTIFY);
    let mut runner = scenario.build();

    die(&mut runner, murder, enduring);

    assert_returned_enchantment(&runner, enduring);
    assert!(has_effect_on(&runner, enduring));
    // The rider names the returning card only.
    assert!(is_creature(&runner, bystander));
    assert_eq!(
        runner.state().objects[&bystander].card_types.subtypes,
        ["Bear"]
    );
    assert!(!has_effect_on(&runner, bystander));

    // CR 603.4: it was not a creature this time, so it stays dead.
    // Only Demystify resolves, so a wrongly queued return trigger would still be on the stack.
    cast_at(&mut runner, demystify, enduring);
    assert!(runner.state().stack.is_empty(), "no return trigger");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(zone(&runner, enduring), Zone::Graveyard);
}

#[test]
fn courage_returns_once_as_a_noncreature_enchantment() {
    returns_once_as_enchantment(Card::Courage);
}

#[test]
fn innocence_returns_once_as_a_noncreature_enchantment() {
    returns_once_as_enchantment(Card::Innocence);
}

// T2: CR 110.2 + CR 400.7, a stolen card returns under its owner.
fn stolen_returns_to_owner(card: Card) {
    let mut scenario = board();
    let enduring = card.on_battlefield(&mut scenario);
    let treason = spell(&mut scenario, P1, "Act of Treason", ACT_OF_TREASON);
    let murder = spell(&mut scenario, P1, "Murder", MURDER);
    let mut runner = scenario.build();

    give_turn(&mut runner, P1);
    cast_and_settle(&mut runner, treason, enduring);
    assert_eq!(runner.state().objects[&enduring].controller, P1);

    die(&mut runner, murder, enduring);

    assert_returned_enchantment(&runner, enduring);
    let obj = &runner.state().objects[&enduring];
    assert_eq!((obj.owner, obj.controller), (P0, P0));
}

#[test]
fn stolen_courage_returns_under_its_owner() {
    stolen_returns_to_owner(Card::Courage);
}

#[test]
fn stolen_innocence_returns_under_its_owner() {
    stolen_returns_to_owner(Card::Innocence);
}

// T4: CR 400.7, the enchantment-only effect does not follow the card to a new object.
fn recast_is_a_creature_again(card: Card) {
    let mut scenario = board();
    let enduring = card.on_battlefield(&mut scenario);
    let murder = spell(&mut scenario, P0, "Murder", MURDER);
    let boomerang = spell(&mut scenario, P0, "Boomerang", BOOMERANG);
    let mut runner = scenario.build();

    die(&mut runner, murder, enduring);
    assert!(!is_creature(&runner, enduring));
    cast_and_settle(&mut runner, boomerang, enduring);
    assert_eq!(zone(&runner, enduring), Zone::Hand);
    enter(&mut runner, enduring);

    assert!(is_creature(&runner, enduring));
    assert_eq!(
        runner.state().objects[&enduring].card_types.subtypes,
        card.spec().4
    );
}

#[test]
fn recast_courage_is_a_creature_again() {
    recast_is_a_creature_again(Card::Courage);
}

#[test]
fn recast_innocence_is_a_creature_again() {
    recast_is_a_creature_again(Card::Innocence);
}

// T5: the card leaves the graveyard before the trigger resolves.
fn exiled_in_response_stays_exiled(card: Card) {
    let mut scenario = board();
    let enduring = card.on_battlefield(&mut scenario);
    let murder = spell(&mut scenario, P0, "Murder", MURDER);
    let cremate = spell(&mut scenario, P0, "Cremate", CREMATE);
    let mut runner = scenario.build();

    cast_at(&mut runner, murder, enduring);
    assert_eq!(runner.state().stack.len(), 1, "the dies trigger is waiting");
    cast_at(&mut runner, cremate, enduring);
    assert_eq!(zone(&runner, enduring), Zone::Exile);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the dies trigger still waits"
    );
    runner.advance_until_stack_empty();

    assert_eq!(zone(&runner, enduring), Zone::Exile);
    assert!(runner.state().stack.is_empty());
    assert!(!has_effect_on(&runner, enduring));
}

#[test]
fn courage_exiled_from_graveyard_in_response_stays_exiled() {
    exiled_in_response_stays_exiled(Card::Courage);
}

#[test]
fn innocence_exiled_from_graveyard_in_response_stays_exiled() {
    exiled_in_response_stays_exiled(Card::Innocence);
}

// T6: CR 111.8, a dead token copy does not come back.
fn token_copy_does_not_return(card: Card) {
    let mut scenario = board();
    let enduring = card.on_battlefield(&mut scenario);
    let copy = spell(
        &mut scenario,
        P0,
        "Cackling Counterpart",
        CACKLING_COUNTERPART,
    );
    let murder = spell(&mut scenario, P0, "Murder", MURDER);
    let mut runner = scenario.build();

    cast_and_settle(&mut runner, copy, enduring);
    let name = card.spec().0;
    let tokens = |runner: &GameRunner| -> Vec<ObjectId> {
        runner
            .state()
            .objects
            .iter()
            .filter(|(_, o)| o.is_token && o.name == name && o.zone == Zone::Battlefield)
            .map(|(&id, _)| id)
            .collect()
    };
    let [token] = tokens(&runner)[..] else {
        panic!("expected one token copy");
    };
    assert!(is_creature(&runner, token));

    cast_at(&mut runner, murder, token);
    assert_eq!(runner.state().stack.len(), 1, "the token's dies trigger");
    runner.advance_until_stack_empty();

    assert!(tokens(&runner).is_empty());
    assert!(is_creature(&runner, enduring));
    assert_eq!(zone(&runner, enduring), Zone::Battlefield);
}

#[test]
fn courage_token_copy_does_not_return() {
    token_copy_does_not_return(Card::Courage);
}

#[test]
fn innocence_token_copy_does_not_return() {
    token_copy_does_not_return(Card::Innocence);
}

// T7: only the other creature entering under Courage's controller is pumped.
#[test]
fn courage_pumps_only_your_entering_creature_until_end_of_turn() {
    let mut scenario = board();
    let courage = Card::Courage.on_battlefield(&mut scenario);
    let prior = scenario.add_creature(P0, "Prior Bear", 2, 2).id();
    let mine = creature(&mut scenario, P0, 2);
    let theirs = creature(&mut scenario, P1, 2);
    let mut runner = scenario.build();

    give_turn(&mut runner, P1);
    enter(&mut runner, theirs);
    assert_eq!(power_and_haste(&runner, theirs), (Some(2), false));

    give_turn(&mut runner, P0);
    enter(&mut runner, mine);
    assert_eq!(power_and_haste(&runner, mine), (Some(4), true));
    assert_eq!(power_and_haste(&runner, courage), (Some(3), false));
    assert_eq!(power_and_haste(&runner, prior), (Some(2), false));
    assert_eq!(power_and_haste(&runner, theirs), (Some(2), false));

    next_p0_turn(&mut runner);
    assert_eq!(power_and_haste(&runner, mine), (Some(2), false));
}

#[test]
fn courage_does_not_pump_itself_as_it_enters() {
    let mut scenario = board();
    let courage = Card::Courage.in_hand(&mut scenario);
    let later = creature(&mut scenario, P0, 2);
    let mut runner = scenario.build();

    let _ = runner.cast(courage).resolve();
    assert!(runner.state().stack.is_empty(), "no trigger for itself");
    assert_eq!(power_and_haste(&runner, courage), (Some(3), false));

    enter(&mut runner, later);
    assert_eq!(power_and_haste(&runner, later), (Some(4), true));
}

// T8
#[test]
fn returned_courage_still_pumps() {
    let mut scenario = board();
    let courage = Card::Courage.on_battlefield(&mut scenario);
    let later = creature(&mut scenario, P0, 2);
    let murder = spell(&mut scenario, P0, "Murder", MURDER);
    let mut runner = scenario.build();

    die(&mut runner, murder, courage);
    assert_returned_enchantment(&runner, courage);

    enter(&mut runner, later);
    assert_eq!(power_and_haste(&runner, later), (Some(4), true));
}

// T9
#[test]
fn innocence_draws_once_each_turn_for_small_creatures() {
    let mut scenario = board();
    Card::Innocence.on_battlefield(&mut scenario);
    let big = creature(&mut scenario, P0, 3);
    let opposing = creature(&mut scenario, P1, 2);
    let first = creature(&mut scenario, P0, 2);
    let second = creature(&mut scenario, P0, 2);
    let next_turn = creature(&mut scenario, P0, 2);
    let mut runner = scenario.build();

    let (mine, theirs) = (hand(&runner, P0), hand(&runner, P1));
    // Each cast takes one card out of P0's hand.
    enter(&mut runner, big);
    assert_eq!(hand(&runner, P0), mine - 1, "power 3 draws nothing");
    give_turn(&mut runner, P1);
    enter(&mut runner, opposing);
    assert_eq!(hand(&runner, P0), mine - 1, "not under your control");
    assert_eq!(hand(&runner, P1), theirs - 1, "only the card cast");
    give_turn(&mut runner, P0);
    enter(&mut runner, first);
    assert_eq!(hand(&runner, P0), mine - 1, "one out, one drawn");
    assert_eq!(hand(&runner, P1), theirs - 1);
    enter(&mut runner, second);
    assert_eq!(hand(&runner, P0), mine - 2, "once each turn");

    next_p0_turn(&mut runner);
    let before = hand(&runner, P0);
    enter(&mut runner, next_turn);
    assert_eq!(hand(&runner, P0), before, "one out, one drawn");
}

#[test]
fn innocence_does_not_draw_for_itself() {
    let mut scenario = board();
    let innocence = Card::Innocence.in_hand(&mut scenario);
    let later = creature(&mut scenario, P0, 2);
    let mut runner = scenario.build();

    let start = hand(&runner, P0);
    enter(&mut runner, innocence);
    assert_eq!(hand(&runner, P0), start - 1, "no card for itself");

    enter(&mut runner, later);
    assert_eq!(hand(&runner, P0), start - 1, "one out, one drawn");
}

// T10: the draw follows Innocence's current controller.
#[test]
fn stolen_innocence_draws_for_its_controller_then_for_its_owner_after_returning() {
    let mut scenario = board();
    let innocence = Card::Innocence.on_battlefield(&mut scenario);
    let treason = spell(&mut scenario, P1, "Act of Treason", ACT_OF_TREASON);
    let murder = spell(&mut scenario, P1, "Murder", MURDER);
    let their_alarm = spell(&mut scenario, P1, "Raise the Alarm", RAISE_THE_ALARM);
    let my_alarm = spell(&mut scenario, P0, "Raise the Alarm", RAISE_THE_ALARM);
    let mut runner = scenario.build();

    give_turn(&mut runner, P1);
    cast_and_settle(&mut runner, treason, innocence);
    // CR 109.5: the drawer is the trigger's controller, not the active player.
    give_turn(&mut runner, P0);
    give_priority(&mut runner, P1);
    let (p0, p1) = (hand(&runner, P0), hand(&runner, P1));
    resolve_instant(&mut runner, their_alarm);
    assert_eq!(hand(&runner, P1), p1, "one out, one drawn");
    assert_eq!(hand(&runner, P0), p0);

    give_turn(&mut runner, P1);
    die(&mut runner, murder, innocence);
    assert_eq!(runner.state().objects[&innocence].controller, P0);

    give_priority(&mut runner, P0);
    assert_eq!(runner.state().active_player, P1);
    let (p0, p1) = (hand(&runner, P0), hand(&runner, P1));
    resolve_instant(&mut runner, my_alarm);
    assert_eq!(hand(&runner, P0), p0, "one out, one drawn");
    assert_eq!(hand(&runner, P1), p1);
}

// Each card on the battlefield ignores the other one returning from the graveyard.
#[test]
fn courage_ignores_innocence_returning_as_an_enchantment() {
    let mut scenario = board();
    Card::Courage.on_battlefield(&mut scenario);
    let innocence = Card::Innocence.on_battlefield(&mut scenario);
    let later = creature(&mut scenario, P0, 2);
    let murder = spell(&mut scenario, P0, "Murder", MURDER);
    let mut runner = scenario.build();

    die(&mut runner, murder, innocence);
    assert_returned_enchantment(&runner, innocence);
    let (power, haste) = power_and_haste(&runner, innocence);
    assert_ne!(power, Some(4));
    assert!(!haste);

    enter(&mut runner, later);
    assert_eq!(power_and_haste(&runner, later), (Some(4), true));
}

#[test]
fn innocence_ignores_another_innocence_returning_as_an_enchantment() {
    let mut scenario = board();
    Card::Innocence.on_battlefield(&mut scenario);
    let dying = Card::Innocence.on_battlefield(&mut scenario);
    let later = creature(&mut scenario, P0, 2);
    let murder = spell(&mut scenario, P0, "Murder", MURDER);
    let mut runner = scenario.build();

    // Murder leaves P0's hand; nothing is drawn.
    let start = hand(&runner, P0);
    die(&mut runner, murder, dying);
    assert_returned_enchantment(&runner, dying);
    assert_eq!(hand(&runner, P0), start - 1);

    enter(&mut runner, later);
    assert_eq!(hand(&runner, P0), start, "one out, one drawn by each");
}

/// Cast Phyrexian Metamorph and have it enter as a copy of `donor`.
fn enter_as_copy(runner: &mut GameRunner, metamorph: ObjectId, donor: ObjectId) {
    runner.cast(metamorph).commit();
    runner.advance_until_stack_empty();
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("accept the copy replacement");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(donor)),
        })
        .expect("choose the copy source");
    runner.advance_until_stack_empty();
}

// CR 205.1a: a copy carries a second card type, which the returned enchantment loses.
fn metamorph_copy_returns_as_only_an_enchantment(card: Card) {
    let mut scenario = board();
    let enduring = card.on_battlefield(&mut scenario);
    let metamorph = scenario
        .add_creature_to_hand_from_oracle(P0, "Phyrexian Metamorph", 0, 0, PHYREXIAN_METAMORPH)
        .as_artifact_creature()
        .with_subtypes(vec!["Phyrexian", "Shapeshifter"])
        .id();
    let murder = spell(&mut scenario, P0, "Murder", MURDER);
    let mut runner = scenario.build();

    enter_as_copy(&mut runner, metamorph, enduring);
    let copy = &runner.state().objects[&metamorph];
    assert_eq!(copy.name, card.spec().0);
    assert!(copy.card_types.core_types.contains(&CoreType::Artifact));
    assert!(is_creature(&runner, metamorph));

    cast_at(&mut runner, murder, metamorph);
    assert_eq!(runner.state().stack.len(), 1, "the copy's dies trigger");
    runner.advance_until_stack_empty();
    // The returning Metamorph offers its copy replacement again; decline it.
    runner
        .act(GameAction::ChooseReplacement { index: 1 })
        .expect("decline the copy replacement");
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&metamorph].name,
        "Phyrexian Metamorph"
    );
    assert_returned_enchantment(&runner, metamorph);
    assert!(is_creature(&runner, enduring));
}

#[test]
fn metamorph_copy_of_courage_returns_as_only_an_enchantment() {
    metamorph_copy_returns_as_only_an_enchantment(Card::Courage);
}

#[test]
fn metamorph_copy_of_innocence_returns_as_only_an_enchantment() {
    metamorph_copy_returns_as_only_an_enchantment(Card::Innocence);
}

// CR 205.1a: Honor the Past's returned card ends as an artifact and nothing else.
// Known gap (CR 611.2e): the type applies after the move, not as it enters.
#[test]
fn honor_the_past_returns_the_creature_card_as_only_an_artifact() {
    let mut scenario = board();
    let bears = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let honor = scenario
        .add_spell_to_hand_from_oracle(P0, "Honor the Past", false, HONOR_THE_PAST)
        .id();
    let mut runner = scenario.build();

    cast_and_settle(&mut runner, honor, bears);

    let obj = &runner.state().objects[&bears];
    assert_eq!(obj.zone, Zone::Battlefield);
    assert_eq!(obj.card_types.core_types, [CoreType::Artifact]);
    assert!(obj.card_types.subtypes.is_empty(), "{:?}", obj.card_types);
}
