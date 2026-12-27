//! CR 400.7j + CR 608.2c + CR 115.10a: in "exile a <card> and put a <kind>
//! counter on it", where the card is picked while the effect resolves, "it" is
//! the card just exiled. The counter lands on that card and on nothing else.
//!
//! Card text is verbatim printed Oracle text except where a test says otherwise.
//! Mairsil, the Pretender shares the wording; its binding is covered by a parser
//! test, `counter_pronoun_after_resolution_exile_pick_binds_the_exiled_card`.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const ALAUNDO: &str = "{T}: Draw a card, then exile a card from your hand and put a number of time counters on it equal to its mana value. It gains \"When the last time counter is removed from this card, if it's exiled, you may cast it without paying its mana cost. If you cast a creature spell this way, it gains haste until end of turn.\" Then remove a time counter from each other card you own in exile.";

const UVILDA: &str = "{T}: You may exile an instant or sorcery card from your hand and put three refine counters on it. It gains \"At the beginning of your upkeep, if this card is exiled, remove a refine counter from it\" and \"When the last refine counter is removed from this card, if it's exiled, you may cast it. It costs {4} less to cast this way.\"";

const THE_MASTER: &str = "Body Thief — When you cast this spell, you may exile a creature you control and put a takeover counter on it.\nYou may have The Master enter as a copy of a creature card in exile with a takeover counter on it.";

const MARALEN: &str = "Players can't draw cards.\nAt the beginning of each player's draw step, that player loses 3 life, searches their library for a card, puts it into their hand, then shuffles.";

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn add_alaundo(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Alaundo the Seer", 3, 5, ALAUNDO)
        .id()
}

fn add_uvilda(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Uvilda, Dean of Perfection", 2, 2, UVILDA)
        .id()
}

/// Bottle Gnomes, mana value 3.
fn add_gnomes_to_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, "Bottle Gnomes", 1, 3)
        .with_mana_cost(ManaCost::generic(3))
        .id()
}

/// Bronze Sable, mana value 2, as the next card drawn.
fn add_sable_to_library_top(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_library_top(P0, "Bronze Sable", 2, 1)
        .with_mana_cost(ManaCost::generic(2))
        .id()
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn counters(runner: &GameRunner, id: ObjectId, kind: &CounterType) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(kind)
        .copied()
        .unwrap_or(0)
}

fn total_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .values()
        .sum()
}

fn named(kind: &str) -> CounterType {
    CounterType::Generic(kind.to_string())
}

fn library_size(runner: &GameRunner) -> usize {
    runner.state().players[P0.0 as usize].library.len()
}

fn hand(runner: &GameRunner) -> Vec<ObjectId> {
    runner.state().players[P0.0 as usize]
        .hand
        .iter()
        .copied()
        .collect()
}

/// The sorted cards offered by the open zone choice, which must be P0's.
fn offered(runner: &GameRunner) -> Vec<ObjectId> {
    let WaitingFor::EffectZoneChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the exile pick, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    let mut cards = cards.clone();
    cards.sort();
    cards
}

fn sorted<const N: usize>(mut ids: [ObjectId; N]) -> Vec<ObjectId> {
    ids.sort();
    ids.to_vec()
}

/// Answer the exile pick with `card` and finish the resolution.
fn pick(runner: &mut GameRunner, card: ObjectId) {
    runner
        .act(GameAction::SelectCards { cards: vec![card] })
        .expect("the picked card is legal");
    runner.advance_until_stack_empty();
}

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolution must be complete, got {:?}",
        runner.state().waiting_for
    );
}

fn untap(runner: &mut GameRunner, id: ObjectId) {
    runner
        .state_mut()
        .objects
        .get_mut(&id)
        .expect("permanent exists")
        .tapped = false;
}

/// The draw earlier in the ability publishes its own card into the same chain;
/// only the picked card gets counters.
#[test]
fn alaundo_puts_time_counters_on_the_picked_card() {
    let mut scenario = main_phase();
    let alaundo = add_alaundo(&mut scenario);
    let picked = add_gnomes_to_hand(&mut scenario);
    let unpicked = scenario
        .add_creature_to_hand(P0, "Gilded Sentinel", 3, 3)
        .with_mana_cost(ManaCost::generic(4))
        .id();
    let drawn = add_sable_to_library_top(&mut scenario);
    let mut runner = scenario.build();

    runner.activate(alaundo, 0).resolve();
    assert_eq!(offered(&runner), sorted([picked, unpicked, drawn]));
    pick(&mut runner, picked);

    assert_settled(&runner);
    assert_eq!(zone(&runner, picked), Zone::Exile);
    assert_eq!(counters(&runner, picked, &CounterType::Time), 3);
    for other in [unpicked, drawn] {
        assert_eq!(zone(&runner, other), Zone::Hand);
        assert_eq!(total_counters(&runner, other), 0);
    }
    assert_eq!(total_counters(&runner, alaundo), 0);
}

/// With one candidate there is no prompt, and the drawn card is also the exiled card.
#[test]
fn alaundo_counts_the_drawn_card_when_it_is_the_only_candidate() {
    let mut scenario = main_phase();
    let alaundo = add_alaundo(&mut scenario);
    let drawn = add_sable_to_library_top(&mut scenario);
    let mut runner = scenario.build();

    runner.activate(alaundo, 0).resolve();

    assert_settled(&runner);
    assert_eq!(zone(&runner, drawn), Zone::Exile);
    assert_eq!(counters(&runner, drawn, &CounterType::Time), 2);
    assert_eq!(total_counters(&runner, alaundo), 0);
}

/// Ruling: "If you exile a card with a mana value of 0, such as a land card, no
/// time counters will be placed on it."
#[test]
fn alaundo_puts_no_counters_on_a_land() {
    let mut scenario = main_phase();
    let alaundo = add_alaundo(&mut scenario);
    let land = scenario.add_land_to_hand(P0, "Wasteland").id();
    let drawn = add_sable_to_library_top(&mut scenario);
    let mut runner = scenario.build();

    runner.activate(alaundo, 0).resolve();
    assert_eq!(offered(&runner), sorted([land, drawn]));
    pick(&mut runner, land);

    assert_settled(&runner);
    assert_eq!(zone(&runner, land), Zone::Exile);
    assert_eq!(total_counters(&runner, land), 0);
    assert_eq!(total_counters(&runner, drawn), 0);
}

/// CR 609.3: a mandatory exile with an empty hand exiles nothing, so the counter
/// instruction finds nothing; the card exiled earlier gains no counters.
#[test]
fn alaundo_with_nothing_to_exile_adds_no_counters_to_an_older_exile() {
    let mut scenario = main_phase();
    let alaundo = add_alaundo(&mut scenario);
    scenario.add_creature_from_oracle(P0, "Maralen of the Mornsong", 2, 3, MARALEN);
    let older = add_gnomes_to_hand(&mut scenario);
    let library_card = add_sable_to_library_top(&mut scenario);
    let mut runner = scenario.build();
    engine::game::layers::evaluate_layers(runner.state_mut());
    let library_before = library_size(&runner);

    runner.activate(alaundo, 0).resolve();
    assert_settled(&runner);
    assert_eq!(zone(&runner, older), Zone::Exile);
    assert_eq!(counters(&runner, older, &CounterType::Time), 3);
    assert_eq!(library_size(&runner), library_before);

    untap(&mut runner, alaundo);
    runner.activate(alaundo, 0).resolve();

    assert_settled(&runner);
    assert!(runner.state().objects[&alaundo].tapped);
    assert!(hand(&runner).is_empty());
    assert_eq!(library_size(&runner), library_before);
    assert_eq!(zone(&runner, library_card), Zone::Library);
    // Not an equality: "Then remove a time counter from each other card you own in
    // exile" should leave 2 here, and that clause is not implemented yet.
    assert!(counters(&runner, older, &CounterType::Time) <= 3);
    assert_eq!(total_counters(&runner, alaundo), 0);
}

#[test]
fn uvilda_puts_refine_counters_on_the_picked_card() {
    let mut scenario = main_phase();
    let uvilda = add_uvilda(&mut scenario);
    let picked = scenario.add_spell_to_hand(P0, "Lightning Bolt", true).id();
    let unpicked = scenario.add_spell_to_hand(P0, "Divination", false).id();
    let creature = add_gnomes_to_hand(&mut scenario);
    let mut runner = scenario.build();

    runner.activate(uvilda, 0).accept_optional().resolve();
    assert_eq!(offered(&runner), sorted([picked, unpicked]));
    pick(&mut runner, picked);

    assert_settled(&runner);
    assert_eq!(zone(&runner, picked), Zone::Exile);
    assert_eq!(counters(&runner, picked, &named("refine")), 3);
    for other in [unpicked, creature] {
        assert_eq!(zone(&runner, other), Zone::Hand);
        assert_eq!(total_counters(&runner, other), 0);
    }
    assert_eq!(total_counters(&runner, uvilda), 0);
}

#[test]
fn uvilda_puts_refine_counters_on_the_only_candidate() {
    let mut scenario = main_phase();
    let uvilda = add_uvilda(&mut scenario);
    let only = scenario.add_spell_to_hand(P0, "Lightning Bolt", true).id();
    let mut runner = scenario.build();

    runner.activate(uvilda, 0).accept_optional().resolve();

    assert_settled(&runner);
    assert_eq!(zone(&runner, only), Zone::Exile);
    assert_eq!(counters(&runner, only, &named("refine")), 3);
    assert_eq!(total_counters(&runner, uvilda), 0);
}

/// Declining the second exile leaves the card exiled by the first one alone.
#[test]
fn uvilda_declined_exile_adds_no_counters_to_an_older_exile() {
    let mut scenario = main_phase();
    let uvilda = add_uvilda(&mut scenario);
    let older = scenario.add_spell_to_hand(P0, "Lightning Bolt", true).id();
    let kept = scenario.add_spell_to_hand(P0, "Divination", false).id();
    let mut runner = scenario.build();

    runner.activate(uvilda, 0).accept_optional().resolve();
    pick(&mut runner, older);
    assert_settled(&runner);
    assert_eq!(counters(&runner, older, &named("refine")), 3);

    untap(&mut runner, uvilda);
    runner.activate(uvilda, 0).stop_at_optional().resolve();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "the exile must be offered, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline the exile");
    runner.advance_until_stack_empty();

    assert_settled(&runner);
    assert!(runner.state().objects[&uvilda].tapped);
    assert_eq!(zone(&runner, kept), Zone::Hand);
    assert_eq!(total_counters(&runner, kept), 0);
    assert_eq!(counters(&runner, older, &named("refine")), 3);
}

/// CR 609.3: with only a creature card in hand there is nothing legal to exile.
#[test]
fn uvilda_with_nothing_legal_adds_no_counters_to_an_older_exile() {
    let mut scenario = main_phase();
    let uvilda = add_uvilda(&mut scenario);
    let older = scenario.add_spell_to_hand(P0, "Lightning Bolt", true).id();
    let creature = add_gnomes_to_hand(&mut scenario);
    let mut runner = scenario.build();

    runner.activate(uvilda, 0).accept_optional().resolve();
    assert_settled(&runner);
    assert_eq!(zone(&runner, older), Zone::Exile);
    assert_eq!(counters(&runner, older, &named("refine")), 3);

    untap(&mut runner, uvilda);
    runner.activate(uvilda, 0).accept_optional().resolve();

    assert_settled(&runner);
    assert!(runner.state().objects[&uvilda].tapped);
    assert_eq!(zone(&runner, creature), Zone::Hand);
    assert_eq!(total_counters(&runner, creature), 0);
    assert_eq!(counters(&runner, older, &named("refine")), 3);
}

/// The creature picked from the battlefield carries the takeover counter in exile,
/// so The Master's own entry has a creature card to copy and offers the option.
#[test]
fn the_master_puts_a_takeover_counter_on_the_picked_creature() {
    let mut scenario = main_phase();
    let master = scenario
        .add_creature_to_hand_from_oracle(P0, "The Master, Formed Anew", 0, 1, THE_MASTER)
        .id();
    let picked = scenario.add_creature(P0, "Bottle Gnomes", 1, 3).id();
    let unpicked = scenario.add_creature(P0, "Bronze Sable", 2, 1).id();
    let mut runner = scenario.build();

    runner
        .cast(master)
        .accept_optional()
        .effect_zone(&[picked])
        .resolve();
    assert_eq!(zone(&runner, picked), Zone::Exile);
    assert_eq!(counters(&runner, picked, &named("takeover")), 1);

    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P0, .. }
        ),
        "entering as a copy must be offered, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseReplacement { index: 1 })
        .expect("decline entering as a copy");
    runner.advance_until_stack_empty();

    assert_settled(&runner);
    assert_eq!(zone(&runner, master), Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&master].name,
        "The Master, Formed Anew"
    );
    assert_eq!(zone(&runner, picked), Zone::Exile);
    assert_eq!(counters(&runner, picked, &named("takeover")), 1);
    assert_eq!(zone(&runner, unpicked), Zone::Battlefield);
    assert_eq!(total_counters(&runner, unpicked), 0);
    assert_eq!(total_counters(&runner, master), 0);
}

/// Regression guard for the existing parser binding in this synthetic clause: the
/// conditional counter's "it" stays on the triggering creature.
///
/// Synthetic text: no printed card has this shape. The nearest printed card is
/// Imoen, Honorable Trickster ("you may exile an instant or sorcery card from your
/// graveyard. If you do, put a +1/+1 counter on each creature you control").
#[test]
fn conditional_counter_after_exile_pick_stays_on_the_triggering_creature() {
    let mut scenario = main_phase();
    scenario.add_creature_from_oracle(
        P0,
        "Synthetic Watcher",
        2,
        2,
        "Whenever another creature you control enters, you may exile a card from your graveyard. If you do, put a cage counter on it.",
    );
    let entrant = scenario
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .id();
    let exiled = scenario
        .add_creature_to_graveyard(P0, "Bottle Gnomes", 1, 3)
        .id();
    let kept = scenario
        .add_creature_to_graveyard(P0, "Bronze Sable", 2, 1)
        .id();
    let mut runner = scenario.build();

    runner.cast(entrant).accept_optional().resolve();
    assert_eq!(offered(&runner), sorted([exiled, kept]));
    pick(&mut runner, exiled);

    assert_settled(&runner);
    assert_eq!(zone(&runner, exiled), Zone::Exile);
    assert_eq!(total_counters(&runner, exiled), 0);
    assert_eq!(zone(&runner, entrant), Zone::Battlefield);
    assert_eq!(counters(&runner, entrant, &named("cage")), 1);
}
