//! CR 702.82b: abilities that count what a permanent devoured ("each creature it
//! devoured", "the number of Goblins it devoured").
//!
//! The counted cards are built from verbatim Oracle text; the cards around them come from
//! the integration card fixture. Every devour choice and count runs through the engine
//! pipeline.

use engine::game::effects::attach::attach_to;
use engine::game::game_object::DevourChoice;
use engine::game::object_reads::Reader;
use engine::game::printed_cards::{
    rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::scenario::{CardBuilder, GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    GameState, PersistedGameState, PersistedRestoreFinalization, ReplacementChoiceKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use flate2::read::GzDecoder;

use crate::support::{assert_complete, pass_until_prompt, shared_card_db};

struct Printed {
    name: &'static str,
    cost: &'static str,
    subtypes: &'static [&'static str],
    power: i32,
    toughness: i32,
    keywords: &'static [&'static str],
    text: &'static str,
}

const SKULLMULCHER: Printed = Printed {
    name: "Skullmulcher",
    cost: "{4}{G}",
    subtypes: &["Elemental"],
    power: 3,
    toughness: 3,
    keywords: &["Devour"],
    text: "Devour 1 (As this creature enters, you may sacrifice any number of creatures. It enters with that many +1/+1 counters on it.)\nWhen this creature enters, draw a card for each creature it devoured.",
};
const TAR_FIEND: Printed = Printed {
    name: "Tar Fiend",
    cost: "{5}{B}",
    subtypes: &["Elemental"],
    power: 4,
    toughness: 4,
    keywords: &["Devour"],
    text: "Devour 2 (As this creature enters, you may sacrifice any number of creatures. It enters with twice that many +1/+1 counters on it.)\nWhen this creature enters, target player discards a card for each creature it devoured.",
};
const MARROW_CHOMPER: Printed = Printed {
    name: "Marrow Chomper",
    cost: "{3}{B}{G}",
    subtypes: &["Zombie", "Lizard"],
    power: 3,
    toughness: 3,
    keywords: &["Devour"],
    text: "Devour 2 (As this creature enters, you may sacrifice any number of creatures. It enters with twice that many +1/+1 counters on it.)\nWhen this creature enters, you gain 2 life for each creature it devoured.",
};
const VORACIOUS_DRAGON: Printed = Printed {
    name: "Voracious Dragon",
    cost: "{3}{R}{R}",
    subtypes: &["Dragon"],
    power: 4,
    toughness: 4,
    keywords: &["Flying", "Devour"],
    text: "Flying\nDevour 1 (As this creature enters, you may sacrifice any number of creatures. It enters with that many +1/+1 counters on it.)\nWhen this creature enters, it deals damage to any target equal to twice the number of Goblins it devoured.",
};
fn print<'a>(mut card: CardBuilder<'a>, printed: &Printed) -> ObjectId {
    card.with_subtypes(printed.subtypes.to_vec())
        .with_mana_cost(parse_mtgjson_mana_cost(printed.cost))
        .from_oracle_text_with_keywords(printed.keywords, printed.text)
        .id()
}

fn in_hand(scenario: &mut GameScenario, printed: &Printed) -> ObjectId {
    let card = scenario.add_creature_to_hand(P0, printed.name, printed.power, printed.toughness);
    print(card, printed)
}

fn in_graveyard(scenario: &mut GameScenario, printed: &Printed) -> ObjectId {
    let card =
        scenario.add_creature_to_graveyard(P0, printed.name, printed.power, printed.toughness);
    print(card, printed)
}

fn real(scenario: &mut GameScenario, name: &str, zone: Zone) -> ObjectId {
    let db = shared_card_db().expect("integration card fixture");
    scenario.add_real_card(P0, name, zone, db)
}

fn bears<const N: usize>(scenario: &mut GameScenario) -> [ObjectId; N] {
    std::array::from_fn(|_| real(scenario, "Grizzly Bears", Zone::Battlefield))
}

/// P0's main phase, with mana for several casts and cards to draw.
fn board() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mana = [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
    ]
    .into_iter()
    .flat_map(|color| vec![ManaUnit::new(color, ObjectId(0), false, vec![]); 8])
    .collect();
    scenario.with_mana_pool(P0, mana);
    scenario.with_library_top(P0, &["Forest"; 12]);
    scenario
}

/// The game with the creature-type vocabulary that game setup installs (CR 205.3m).
fn build(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = shared_card_db()
        .expect("integration card fixture")
        .creature_type_vocabulary()
        .to_vec();
    runner
}

/// Cast `spell` and resolve down to the first prompt, or to an empty stack.
fn cast(runner: &mut GameRunner, spell: ObjectId, targets: &[ObjectId]) {
    drop(runner.cast(spell).target_objects(targets).commit());
    pass_until_prompt(runner);
}

/// Cast `spell` on top of the stack and resolve only it.
fn cast_in_response(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    let below = runner.state().stack.len();
    drop(runner.cast(spell).target_object(target).commit());
    assert_eq!(runner.state().stack.len(), below + 1);
    runner.pass_both_players();
}

/// The permanent whose sacrifice prompt is open, with the permanents it offers.
fn sacrifice_prompt(runner: &GameRunner) -> (ObjectId, &[ObjectId]) {
    match &runner.state().waiting_for {
        WaitingFor::EffectZoneChoice {
            player: P0,
            cards,
            source_id,
            up_to: true,
            min_count: 0,
            effect_kind: EffectKind::Sacrifice,
            ..
        } => (*source_id, cards),
        other => panic!("expected P0's as-enters sacrifice choice, got {other:?}"),
    }
}

/// The permanent whose sacrifice prompt is open, with the Raging Goblins it offers.
fn goblins_offered(runner: &GameRunner) -> (ObjectId, Vec<ObjectId>) {
    let (source, offered) = sacrifice_prompt(runner);
    let is_goblin = |id: &ObjectId| runner.state().objects[id].name == "Raging Goblin";
    (source, offered.iter().copied().filter(is_goblin).collect())
}

/// Answer the open as-enters sacrifice choice of `source` with `victims`.
fn sacrifice(runner: &mut GameRunner, source: ObjectId, victims: &[ObjectId]) {
    let (prompted, offered) = sacrifice_prompt(runner);
    assert_eq!(prompted, source);
    assert!(
        victims.iter().all(|victim| offered.contains(victim)),
        "{victims:?} not in {offered:?}"
    );
    runner
        .act(GameAction::SelectCards {
            cards: victims.to_vec(),
        })
        .expect("the choice is legal");
}

/// Answer the open target choice of an enters trigger with `player`.
fn target_player(runner: &mut GameRunner, player: PlayerId) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(player)),
        })
        .expect("a player is a legal target");
}

/// Exactly `count` triggered abilities wait on the stack with priority open.
fn assert_triggers_on_stack(runner: &GameRunner, count: usize) {
    assert_eq!(runner.state().stack.len(), count);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
}

fn finish(runner: &mut GameRunner) {
    runner.advance_until_stack_empty();
    assert_complete(runner.state());
}

fn hand(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].hand.len()
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn p1p1(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn devoured_ids(runner: &GameRunner, id: ObjectId) -> Vec<ObjectId> {
    let devour = &runner.state().objects[&id].devour;
    assert_eq!(devour.choice, DevourChoice::Settled);
    devour.devoured.iter().map(|one| one.object_id).collect()
}

/// Skullmulcher draws one card for each of two devoured creatures.
#[test]
fn skullmulcher_draws_for_each_creature_devoured() {
    let mut scenario = board();
    let skullmulcher = in_hand(&mut scenario, &SKULLMULCHER);
    let victims = bears::<2>(&mut scenario);
    let mut runner = build(scenario);

    cast(&mut runner, skullmulcher, &[]);
    sacrifice(&mut runner, skullmulcher, &victims);
    assert_triggers_on_stack(&runner, 1);
    assert_eq!(p1p1(&runner, skullmulcher), 2);
    let before = hand(&runner, P0);
    finish(&mut runner);
    assert_eq!(hand(&runner, P0), before + 2);
}

/// CR 702.82a: "you may sacrifice any number of creatures" allows none. The trigger still
/// resolves and draws nothing.
#[test]
fn skullmulcher_that_devoured_nothing_draws_nothing() {
    let mut scenario = board();
    let skullmulcher = in_hand(&mut scenario, &SKULLMULCHER);
    let [bear] = bears(&mut scenario);
    let mut runner = build(scenario);

    cast(&mut runner, skullmulcher, &[]);
    assert_eq!(sacrifice_prompt(&runner).1, [bear]);
    sacrifice(&mut runner, skullmulcher, &[]);
    assert_triggers_on_stack(&runner, 1);
    let before = hand(&runner, P0);
    finish(&mut runner);
    assert_eq!(hand(&runner, P0), before);
    assert_eq!(p1p1(&runner, skullmulcher), 0);
    assert_eq!(zone(&runner, bear), Zone::Battlefield);
    assert!(devoured_ids(&runner, skullmulcher).is_empty());
}

/// Tar Fiend's target discards one card for each devoured creature; its controller
/// discards none.
#[test]
fn tar_fiend_target_discards_for_each_creature_devoured() {
    let mut scenario = board();
    let tar_fiend = in_hand(&mut scenario, &TAR_FIEND);
    scenario.with_cards_in_hand(P0, &["Swamp", "Swamp"]);
    scenario.with_cards_in_hand(P1, &["Island", "Island", "Island", "Island"]);
    let victims = bears::<2>(&mut scenario);
    let mut runner = build(scenario);

    cast(&mut runner, tar_fiend, &[]);
    sacrifice(&mut runner, tar_fiend, &victims);
    target_player(&mut runner, P1);
    assert_eq!(p1p1(&runner, tar_fiend), 4);
    pass_until_prompt(&mut runner);
    let WaitingFor::DiscardChoice {
        player,
        count,
        cards,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!("{:?}", runner.state().waiting_for);
    };
    assert_eq!((player, count), (P1, 2));
    runner
        .act(GameAction::SelectCards {
            cards: cards[..2].to_vec(),
        })
        .expect("P1 discards two");
    finish(&mut runner);
    assert_eq!(hand(&runner, P1), 2);
    assert_eq!(hand(&runner, P0), 2);
}

/// Marrow Chomper's controller gains 2 life for each of three devoured creatures.
#[test]
fn marrow_chomper_gains_two_life_for_each_creature_devoured() {
    let mut scenario = board();
    let chomper = in_hand(&mut scenario, &MARROW_CHOMPER);
    let victims = bears::<3>(&mut scenario);
    let mut runner = build(scenario);
    let life = runner.life(P0);

    cast(&mut runner, chomper, &[]);
    sacrifice(&mut runner, chomper, &victims);
    finish(&mut runner);
    assert_eq!(p1p1(&runner, chomper), 6);
    assert_eq!(runner.life(P0), life + 6);
}

/// CR 608.2h + CR 113.7a: the trigger of a Skullmulcher that has died still counts what
/// that Skullmulcher devoured.
#[test]
fn a_departed_devourer_is_still_counted() {
    let mut scenario = board();
    let skullmulcher = in_hand(&mut scenario, &SKULLMULCHER);
    let murder = real(&mut scenario, "Murder", Zone::Hand);
    let victims = bears::<2>(&mut scenario);
    let mut runner = build(scenario);

    cast(&mut runner, skullmulcher, &[]);
    sacrifice(&mut runner, skullmulcher, &victims);
    assert_triggers_on_stack(&runner, 1);
    cast_in_response(&mut runner, murder, skullmulcher);
    assert_eq!(zone(&runner, skullmulcher), Zone::Graveyard);
    assert_triggers_on_stack(&runner, 1);
    let before = hand(&runner, P0);
    finish(&mut runner);
    assert_eq!(hand(&runner, P0), before + 2);
    assert!(devoured_ids(&runner, skullmulcher).is_empty());
}

/// CR 701.21a + CR 614.6: a creature that Rest in Peace exiles instead was still
/// sacrificed, so it was devoured.
#[test]
fn a_creature_exiled_as_it_is_sacrificed_was_devoured() {
    let mut scenario = board();
    let chomper = in_hand(&mut scenario, &MARROW_CHOMPER);
    real(&mut scenario, "Rest in Peace", Zone::Battlefield);
    let victims = bears::<2>(&mut scenario);
    let mut runner = build(scenario);
    let life = runner.life(P0);

    cast(&mut runner, chomper, &[]);
    sacrifice(&mut runner, chomper, &victims);
    finish(&mut runner);
    for victim in victims {
        assert_eq!(zone(&runner, victim), Zone::Exile);
    }
    assert_eq!(runner.life(P0), life + 4);
}

/// CR 616.1: two Rest in Peace make each sacrifice pause for a replacement choice. Each
/// devoured creature is counted once.
#[test]
fn a_devour_paused_for_replacement_choices_counts_each_creature_once() {
    let mut scenario = board();
    let chomper = in_hand(&mut scenario, &MARROW_CHOMPER);
    real(&mut scenario, "Rest in Peace", Zone::Battlefield);
    real(&mut scenario, "Rest in Peace", Zone::Battlefield);
    let victims = bears::<2>(&mut scenario);
    let mut runner = build(scenario);
    let life = runner.life(P0);

    cast(&mut runner, chomper, &[]);
    sacrifice(&mut runner, chomper, &victims);
    let mut pauses = 0;
    while matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ) {
        pauses += 1;
        assert!(pauses <= victims.len(), "one choice for each creature");
        runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .expect("either Rest in Peace may apply");
    }
    assert_eq!(pauses, victims.len());
    assert_triggers_on_stack(&runner, 1);
    assert_eq!(devoured_ids(&runner, chomper), victims);
    finish(&mut runner);
    assert_eq!(p1p1(&runner, chomper), 4);
    assert_eq!(runner.life(P0), life + 4);
}

/// Voracious Dragon counts only the Goblins among what it devoured.
#[test]
fn voracious_dragon_counts_only_goblins() {
    let mut scenario = board();
    let dragon = in_hand(&mut scenario, &VORACIOUS_DRAGON);
    let goblin = real(&mut scenario, "Raging Goblin", Zone::Battlefield);
    let [bear] = bears(&mut scenario);
    let mut runner = build(scenario);
    let life = runner.life(P1);

    cast(&mut runner, dragon, &[]);
    sacrifice(&mut runner, dragon, &[goblin, bear]);
    target_player(&mut runner, P1);
    assert_eq!(p1p1(&runner, dragon), 2);
    finish(&mut runner);
    assert_eq!(runner.life(P1), life - 2);
}

/// Voracious Dragon ruling: "this ability checks its creature type as it last existed on
/// the battlefield to see if it was a Goblin at that time." A Bear that was every
/// creature type counts, though the card in the graveyard is no Goblin.
#[test]
fn a_creature_that_was_a_goblin_as_it_left_counts() {
    let mut scenario = board();
    let dragon = in_hand(&mut scenario, &VORACIOUS_DRAGON);
    let changeling = real(&mut scenario, "Amoeboid Changeling", Zone::Battlefield);
    let [bear] = bears(&mut scenario);
    let mut runner = build(scenario);
    let life = runner.life(P1);

    runner.activate(changeling, 0).target_object(bear).resolve();
    let is_goblin = |runner: &GameRunner| {
        runner.state().objects[&bear]
            .card_types
            .subtypes
            .iter()
            .any(|subtype| subtype == "Goblin")
    };
    assert!(is_goblin(&runner));
    cast(&mut runner, dragon, &[]);
    sacrifice(&mut runner, dragon, &[bear]);
    target_player(&mut runner, P1);
    assert_eq!(zone(&runner, bear), Zone::Graveyard);
    assert!(!is_goblin(&runner));
    finish(&mut runner);
    assert_eq!(runner.life(P1), life - 2);
}

/// The converse of the same ruling: a Goblin card that was only a Frog as it left does
/// not count.
#[test]
fn a_goblin_card_that_was_a_frog_as_it_left_does_not_count() {
    let mut scenario = board();
    let dragon = in_hand(&mut scenario, &VORACIOUS_DRAGON);
    let turn_to_frog = real(&mut scenario, "Turn to Frog", Zone::Hand);
    let goblin = real(&mut scenario, "Raging Goblin", Zone::Battlefield);
    let mut runner = build(scenario);
    let life = runner.life(P1);

    cast(&mut runner, turn_to_frog, &[goblin]);
    assert_eq!(
        runner.state().objects[&goblin].card_types.subtypes,
        ["Frog"]
    );
    cast(&mut runner, dragon, &[]);
    sacrifice(&mut runner, dragon, &[goblin]);
    target_player(&mut runner, P1);
    assert_eq!(p1p1(&runner, dragon), 1);
    assert_triggers_on_stack(&runner, 1);
    finish(&mut runner);
    assert_eq!(runner.life(P1), life);
}

/// Tar Fiend ruling: "If multiple creatures with devour are entering under your control
/// at the same time, you may use each one's devour ability." Each counts its own.
#[test]
fn devourers_that_enter_together_count_their_own() {
    // How many creatures the first and the second prompted devourer take.
    for taken in [[1, 2], [0, 2]] {
        let mut scenario = board();
        let skullmulcher = in_graveyard(&mut scenario, &SKULLMULCHER);
        let chomper = in_graveyard(&mut scenario, &MARROW_CHOMPER);
        let twilights_call = real(&mut scenario, "Twilight's Call", Zone::Hand);
        let victims = bears::<3>(&mut scenario);
        let mut runner = build(scenario);
        let life = runner.life(P0);

        cast(&mut runner, twilights_call, &[]);
        let first = sacrifice_prompt(&runner).0;
        let second = if first == skullmulcher {
            chomper
        } else {
            assert_eq!(first, chomper);
            skullmulcher
        };
        let (for_first, rest) = victims.split_at(taken[0]);
        let for_second = &rest[..taken[1]];
        sacrifice(&mut runner, first, for_first);
        sacrifice(&mut runner, second, for_second);

        assert_eq!(devoured_ids(&runner, first), for_first);
        assert_eq!(devoured_ids(&runner, second), for_second);
        let before = hand(&runner, P0);
        finish(&mut runner);
        let by_skullmulcher = devoured_ids(&runner, skullmulcher).len();
        let by_chomper = devoured_ids(&runner, chomper).len();
        assert_eq!(hand(&runner, P0), before + by_skullmulcher, "{taken:?}");
        assert_eq!(runner.life(P0), life + 2 * by_chomper as i32, "{taken:?}");
        assert_eq!(p1p1(&runner, skullmulcher), by_skullmulcher as u32);
        assert_eq!(p1p1(&runner, chomper), 2 * by_chomper as u32);
    }
}

/// CR 707.2: a token that Helm of the Host creates as a copy of Skullmulcher devours for
/// itself as it enters.
#[test]
fn a_token_copy_counts_what_the_token_devoured() {
    let mut scenario = board();
    let skullmulcher = {
        let card = scenario.add_creature(
            P0,
            SKULLMULCHER.name,
            SKULLMULCHER.power,
            SKULLMULCHER.toughness,
        );
        print(card, &SKULLMULCHER)
    };
    let helm = real(&mut scenario, "Helm of the Host", Zone::Battlefield);
    let [bear] = bears(&mut scenario);
    let mut runner = build(scenario);
    attach_to(runner.state_mut(), helm, skullmulcher);

    runner.advance_to_phase(Phase::BeginCombat);
    pass_until_prompt(&mut runner);
    let token = sacrifice_prompt(&runner).0;
    assert_ne!(token, skullmulcher);
    sacrifice(&mut runner, token, &[bear]);
    assert!(runner.state().objects[&token].is_token);
    assert_triggers_on_stack(&runner, 1);
    assert_eq!(p1p1(&runner, token), 1);
    let before = hand(&runner, P0);
    finish(&mut runner);
    assert_eq!(hand(&runner, P0), before + 1);
    assert_eq!(devoured_ids(&runner, token), [bear]);
}

/// CR 400.7: a Skullmulcher that Cloudshift returns is a new object. Its trigger counts
/// what it devoured, and the first trigger still counts what the first object did.
#[test]
fn a_returned_devourer_counts_apart_from_its_earlier_object() {
    let mut scenario = board();
    let skullmulcher = in_hand(&mut scenario, &SKULLMULCHER);
    let cloudshift = real(&mut scenario, "Cloudshift", Zone::Hand);
    let [first, second, third] = bears(&mut scenario);
    let mut runner = build(scenario);

    cast(&mut runner, skullmulcher, &[]);
    sacrifice(&mut runner, skullmulcher, &[first, second]);
    assert_triggers_on_stack(&runner, 1);
    cast_in_response(&mut runner, cloudshift, skullmulcher);
    sacrifice(&mut runner, skullmulcher, &[third]);
    assert_triggers_on_stack(&runner, 2);
    assert_eq!(p1p1(&runner, skullmulcher), 1);

    let before = hand(&runner, P0);
    runner.pass_both_players();
    assert_triggers_on_stack(&runner, 1);
    assert_eq!(hand(&runner, P0), before + 1);
    finish(&mut runner);
    assert_eq!(hand(&runner, P0), before + 3);
}

/// CR 400.2 + CR 708.5: a devoured card may later be hidden in a library or face down on
/// the battlefield, where its entry would name it. No player's view carries the entries,
/// on the devourer, in its latched trigger or in a record of its death.
#[test]
fn no_view_carries_what_was_devoured() {
    let mut scenario = board();
    let skullmulcher = in_hand(&mut scenario, &SKULLMULCHER);
    let murder = real(&mut scenario, "Murder", Zone::Hand);
    let victims = bears::<2>(&mut scenario);
    let mut runner = build(scenario);
    let entries = |state: &GameState| {
        serde_json::to_string(state)
            .expect("a game state serializes")
            .matches(r#""devoured":"#)
            .count()
    };
    let assert_only_the_engine_knows = |runner: &GameRunner, carriers: usize| {
        assert!(entries(runner.state()) >= carriers);
        for viewer in [P0, P1] {
            assert_eq!(entries(&filter_state_for_viewer(runner.state(), viewer)), 0);
        }
    };

    cast(&mut runner, skullmulcher, &[]);
    sacrifice(&mut runner, skullmulcher, &victims);
    assert_triggers_on_stack(&runner, 1);
    // The permanent and its trigger.
    assert_only_the_engine_knows(&runner, 2);

    cast_in_response(&mut runner, murder, skullmulcher);
    assert_eq!(zone(&runner, skullmulcher), Zone::Graveyard);
    // The trigger and the record of the death.
    assert_only_the_engine_knows(&runner, 2);

    let before = hand(&runner, P0);
    finish(&mut runner);
    assert_eq!(hand(&runner, P0), before + 2);
}

/// CR 702.82b: only what the devour ability sacrifices is devoured. Korvold's own
/// enters trigger ("sacrifice another permanent") devours nothing.
#[test]
fn a_sacrifice_that_is_not_for_devour_devours_nothing() {
    let mut scenario = board();
    let korvold = real(&mut scenario, "Korvold, Fae-Cursed King", Zone::Hand);
    let [first, second] = bears(&mut scenario);
    let mut runner = build(scenario);

    cast(&mut runner, korvold, &[]);
    pass_until_prompt(&mut runner);
    let WaitingFor::EffectZoneChoice {
        source_id,
        effect_kind: EffectKind::Sacrifice,
        ..
    } = runner.state().waiting_for
    else {
        panic!("{:?}", runner.state().waiting_for);
    };
    assert_eq!(source_id, korvold);
    runner
        .act(GameAction::SelectCards { cards: vec![first] })
        .expect("a Bear can be sacrificed");
    finish(&mut runner);
    assert_eq!(zone(&runner, first), Zone::Graveyard);
    assert_eq!(zone(&runner, second), Zone::Battlefield);
    assert!(devoured_ids(&runner, korvold).is_empty());
}

/// A save written by v0.153.0, which did not record what a permanent devours
/// (`fixtures/legacy_saves/v0_153_0.provenance`), loaded the way a host loads it.
fn restore_v0_153_0(save: &[u8]) -> GameRunner {
    let db = shared_card_db().expect("integration card fixture");
    let saved: PersistedGameState =
        serde_json::from_reader(GzDecoder::new(save)).expect("the released save decodes");
    let state = saved
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .and_then(|prepared| {
            prepared.finalize_after_rehydration(|state| {
                rehydrate_game_from_card_db_with_finalization(
                    state,
                    db,
                    CardDbRehydrationFinalization::Defer,
                );
                Ok(())
            })
        })
        .expect("the released save restores");
    GameRunner::from_state(state)
}

/// CR 707.2 + CR 702.82b: a v0.153.0 save at the devour choice of a Helm of the Host copy of
/// Voracious Dragon. That version could not read the enters trigger it copied. The Goblin
/// sacrificed after loading counts, so the copy deals 2 damage.
#[test]
fn a_v0_153_0_save_at_a_copys_devour_choice_deals_damage() {
    let mut runner = restore_v0_153_0(include_bytes!(
        "../fixtures/legacy_saves/v0_153_0/voracious_dragon_helm_token_devour.json.gz"
    ));
    let (dragon, copy) = (ObjectId(5), ObjectId(9));
    let goblin = ObjectId(7);
    assert_eq!(sacrifice_prompt(&runner), (copy, &[dragon, goblin][..]));
    sacrifice(&mut runner, copy, &[goblin]);
    assert!(runner.state().objects[&copy].is_token);
    assert_eq!(devoured_ids(&runner, copy), [goblin]);
    let life = runner.life(P1);
    target_player(&mut runner, P1);
    assert_triggers_on_stack(&runner, 1);
    finish(&mut runner);
    assert_eq!(runner.life(P1), life - 2);
}

/// CR 702.82b: a v0.153.0 save at Voracious Dragon's devour choice. The Goblin sacrificed
/// after loading counts, so the enters trigger deals 2 damage.
#[test]
fn a_v0_153_0_save_at_the_devour_choice_counts_what_is_devoured() {
    let mut runner = restore_v0_153_0(include_bytes!(
        "../fixtures/legacy_saves/v0_153_0/voracious_dragon_devour.json.gz"
    ));
    let life = runner.life(P1);

    let (dragon, goblins) = sacrifice_prompt(&runner);
    let [goblin] = goblins[..] else {
        panic!("one Raging Goblin to devour: {goblins:?}");
    };
    sacrifice(&mut runner, dragon, &[goblin]);
    target_player(&mut runner, P1);
    assert_eq!(p1p1(&runner, dragon), 1);
    finish(&mut runner);
    assert_eq!(runner.life(P1), life - 2);
}

/// Two Voracious Dragons that enter together, each devouring one Goblin after the load.
/// The second one's choice had not been offered when the save was written, so its
/// sacrifice is still a saved definition. The tokens that Saw in Half makes of one Dragon and
/// Twinflame of two carry the saved text of its trigger as well (CR 707.2).
#[test]
fn a_v0_153_0_save_counts_a_devour_choice_not_yet_offered() {
    for save in [
        &include_bytes!("../fixtures/legacy_saves/v0_153_0/two_voracious_dragons_devour.json.gz")[..],
        &include_bytes!(
            "../fixtures/legacy_saves/v0_153_0/voracious_dragon_saw_in_half_devour.json.gz"
        )[..],
        &include_bytes!(
            "../fixtures/legacy_saves/v0_153_0/voracious_dragon_twinflame_devour.json.gz"
        )[..],
    ] {
        let mut runner = restore_v0_153_0(save);
        let (first, goblins) = goblins_offered(&runner);
        let [one, two] = goblins[..] else {
            panic!("two Raging Goblins to devour: {goblins:?}");
        };
        sacrifice(&mut runner, first, &[one]);
        let second = sacrifice_prompt(&runner).0;
        assert_ne!(first, second);
        sacrifice(&mut runner, second, &[two]);
        dragons_deal_damage(runner, [(first, &[one]), (second, &[two])]);
    }
}

/// The same game saved at the second Dragon's choice, after the first one devoured its
/// Goblin. With P1's Kalitas, Traitor of Ghet the first one devoured two Goblins, and a
/// Zombie token entered after each. The copies that Saw in Half makes devour before they
/// enter, and the first one's Goblin had left the battlefield before (Cloudshift).
#[test]
fn a_v0_153_0_save_counts_what_another_entrant_already_devoured() {
    for (save, first, devoured) in [
        (
            &include_bytes!(
                "../fixtures/legacy_saves/v0_153_0/second_voracious_dragon_devour.json.gz"
            )[..],
            ObjectId(6),
            &[ObjectId(8)][..],
        ),
        (
            &include_bytes!(
                "../fixtures/legacy_saves/v0_153_0/second_voracious_dragon_devour_kalitas.json.gz"
            )[..],
            ObjectId(6),
            &[ObjectId(8), ObjectId(9)][..],
        ),
        (
            &include_bytes!(
                "../fixtures/legacy_saves/v0_153_0/second_voracious_dragon_saw_in_half_devour.json.gz"
            )[..],
            ObjectId(11),
            &[ObjectId(7)][..],
        ),
    ] {
        let mut runner = restore_v0_153_0(save);
        let (second, goblins) = goblins_offered(&runner);
        let [last] = goblins[..] else {
            panic!("one Raging Goblin left to devour: {goblins:?}");
        };
        sacrifice(&mut runner, second, &[last]);
        dragons_deal_damage(runner, [(first, devoured), (second, &[last])]);
    }
}

/// Each of two Voracious Dragons devoured the given Goblins, and its enters trigger deals
/// 2 damage for each.
fn dragons_deal_damage(mut runner: GameRunner, devoured: [(ObjectId, &[ObjectId]); 2]) {
    let life = runner.life(P1);
    runner
        .act(GameAction::OrderTriggers { order: vec![0, 1] })
        .expect("P0 orders the two enters triggers");
    target_player(&mut runner, P1);
    target_player(&mut runner, P1);
    let mut damage = 0;
    for (dragon, goblins) in devoured {
        assert_eq!(devoured_ids(&runner, dragon), goblins);
        assert_eq!(p1p1(&runner, dragon), goblins.len() as u32);
        damage += 2 * goblins.len() as i32;
    }
    finish(&mut runner);
    assert_eq!(runner.life(P1), life - damage);
}

/// The open replacement prompt: who answers it, its kind, and each candidate as
/// "source: description".
fn replacement_prompt(runner: &GameRunner) -> (PlayerId, ReplacementChoiceKind, Vec<String>) {
    let WaitingFor::ReplacementChoice {
        player,
        kind,
        candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("{:?}", runner.state().waiting_for);
    };
    let candidates = candidates
        .iter()
        .map(|candidate| format!("{}: {}", candidate.source_name, candidate.description))
        .collect();
    (*player, *kind, candidates)
}

/// A v0.153.0 save after Zombify's Voracious Dragon devoured a Goblin, while P0 orders
/// Hardened Scales and Branching Evolution for its counters. Either order counts the
/// Goblin.
#[test]
fn a_v0_153_0_save_at_the_devour_counters_counts_what_was_devoured() {
    let mut counters = Vec::new();
    for index in 0..2 {
        let mut runner = restore_v0_153_0(include_bytes!(
            "../fixtures/legacy_saves/v0_153_0/voracious_dragon_devour_counters.json.gz"
        ));
        let life = runner.life(P1);
        let (player, kind, candidates) = replacement_prompt(&runner);
        assert_eq!((player, kind), (P0, ReplacementChoiceKind::Order));
        let expected = [
            ("Hardened Scales: ", (1 + 1) * 2),
            ("Branching Evolution: ", 2 + 1),
        ]
        .into_iter()
        .find_map(|(source, count)| candidates[index].starts_with(source).then_some(count))
        .unwrap_or_else(|| panic!("{candidates:?}"));
        assert_eq!(candidates.len(), 2);

        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("P0 orders the two effects");
        target_player(&mut runner, P1);
        assert_eq!(devoured_ids(&runner, ObjectId(6)), [ObjectId(7)]);
        assert_eq!(p1p1(&runner, ObjectId(6)), expected);
        finish(&mut runner);
        assert_eq!(runner.life(P1), life - 2);
        counters.push(expected);
    }
    counters.sort();
    assert_eq!(counters, [3, 4]);
}

/// A v0.153.0 save in the middle of Voracious Dragon's devour sacrifice of two Goblins:
/// both count. It is paused before either has left, by two Rest in Peace, or after the
/// first has, by Jinnie Fay replacing the Zombie that Kalitas makes for it.
#[test]
fn a_v0_153_0_save_in_the_middle_of_a_devour_sacrifice_counts_it() {
    for (save, player, kind, candidates) in [
        (
            &include_bytes!(
                "../fixtures/legacy_saves/v0_153_0/voracious_dragon_devour_replacement.json.gz"
            )[..],
            P0,
            ReplacementChoiceKind::Order,
            ["Rest in Peace: If a card", "Rest in Peace: If a card"],
        ),
        (
            &include_bytes!(
                "../fixtures/legacy_saves/v0_153_0/voracious_dragon_devour_jinnie_fay.json.gz"
            )[..],
            P1,
            ReplacementChoiceKind::OptionalBranch,
            [
                "Jinnie Fay, Jetmir's Second: If you",
                "Jinnie Fay, Jetmir's Second: Decline",
            ],
        ),
    ] {
        let mut runner = restore_v0_153_0(save);
        let life = runner.life(P1);
        let prompt = replacement_prompt(&runner);
        assert_eq!((prompt.0, prompt.1), (player, kind));
        assert_eq!(prompt.2.len(), 2);
        for (offered, expected) in prompt.2.iter().zip(candidates) {
            assert!(offered.starts_with(expected), "{offered}");
        }

        // The last candidate is a Rest in Peace, or declining Jinnie Fay.
        while let WaitingFor::ReplacementChoice {
            candidate_count, ..
        } = runner.state().waiting_for
        {
            runner
                .act(GameAction::ChooseReplacement {
                    index: candidate_count - 1,
                })
                .expect("the replacement choice is answered");
        }
        target_player(&mut runner, P1);
        assert_eq!(
            devoured_ids(&runner, ObjectId(5)),
            [ObjectId(6), ObjectId(7)]
        );
        finish(&mut runner);
        assert_eq!(runner.life(P1), life - 4);
    }
}
