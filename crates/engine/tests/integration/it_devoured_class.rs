//! CR 702.82b: abilities that count what a permanent devoured ("each creature it
//! devoured", "the number of Goblins it devoured").
//!
//! The counted cards are built from verbatim Oracle text; the cards around them come from
//! the integration card fixture. Every devour choice and count runs through the engine
//! pipeline.

use engine::game::effects::attach::attach_to;
use engine::game::game_object::DevourChoice;
use engine::game::object_reads::Reader;
use engine::game::scenario::{CardBuilder, GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_state_for_viewer, HIDDEN_CARD_NAME};
use engine::types::ability::{CostPaidObjectSnapshot, EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::{json, Value};

use crate::support::{assert_complete, pass_until_prompt, restore, save, shared_card_db};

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

/// Tar Fiend ruling: "You may choose not to sacrifice any creatures for the Devour
/// ability." The trigger still resolves and draws nothing.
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

/// The devoured entries on `source` and in its enters trigger's latched source.
fn devoured_carriers(state: &GameState, source: ObjectId) -> [Vec<CostPaidObjectSnapshot>; 2] {
    let [entry] = state
        .stack
        .iter()
        .filter(|entry| entry.source_id == source)
        .collect::<Vec<_>>()[..]
    else {
        panic!("one trigger of {source:?} on the stack");
    };
    let latched = entry
        .ability()
        .and_then(|ability| ability.trigger_source.as_ref())
        .expect("a triggered ability latches its source");
    [
        state.objects[&source].devour.devoured.clone(),
        latched.devoured.clone(),
    ]
}

/// CR 400.2: a devoured card shuffled into a library is hidden, so no viewer's
/// projection names it. The count keeps it.
#[test]
fn a_devoured_card_in_a_hidden_zone_is_not_named() {
    let mut scenario = board();
    let skullmulcher = in_hand(&mut scenario, &SKULLMULCHER);
    let elixir = real(&mut scenario, "Elixir of Immortality", Zone::Battlefield);
    let [bear] = bears(&mut scenario);
    let mut runner = build(scenario);

    let assert_named = |state: &GameState, name: &str| {
        for devoured in devoured_carriers(state, skullmulcher) {
            let entries: Vec<_> = devoured
                .iter()
                .map(|one| (one.object_id, one.lki.name.as_str()))
                .collect();
            assert_eq!(entries, [(bear, name)]);
        }
    };

    cast(&mut runner, skullmulcher, &[]);
    sacrifice(&mut runner, skullmulcher, &[bear]);
    assert_triggers_on_stack(&runner, 1);
    runner
        .act(GameAction::ActivateAbility {
            source_id: elixir,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Elixir of Immortality can be activated");
    assert_triggers_on_stack(&runner, 2);
    assert_named(
        &filter_state_for_viewer(runner.state(), P1),
        "Grizzly Bears",
    );

    runner.pass_both_players();
    assert_triggers_on_stack(&runner, 1);
    assert_eq!(zone(&runner, bear), Zone::Library);
    assert_named(
        &filter_state_for_viewer(runner.state(), P1),
        HIDDEN_CARD_NAME,
    );
    assert_named(runner.state(), "Grizzly Bears");

    let before = hand(&runner, P0);
    finish(&mut runner);
    assert_eq!(hand(&runner, P0), before + 1);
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

/// The game a save restores to when a version that recorded neither devour's origin nor
/// its open choice wrote it. Every saved definition's origin and the open mark must come
/// back.
fn restored_from_older_save(runner: &GameRunner) -> GameRunner {
    /// Removes both, and counts the definitions' origins and the marks removed.
    fn strip(value: &mut Value, removed: &mut [usize; 2]) {
        match value {
            Value::Object(object) => {
                if object.get("ability_tag") == Some(&json!({ "type": "Devour" })) {
                    object.remove("ability_tag");
                    removed[0] += usize::from(object.contains_key("effect"));
                }
                if object.get("devour") == Some(&json!({ "choice": "Open" })) {
                    object.remove("devour");
                    removed[1] += 1;
                }
                for value in object.values_mut() {
                    strip(value, removed);
                }
            }
            Value::Array(values) => {
                for value in values {
                    strip(value, removed);
                }
            }
            _ => {}
        }
    }
    let stripped = |runner: &GameRunner| {
        let mut older = save(runner);
        let mut removed = [0; 2];
        strip(&mut older, &mut removed);
        (older, removed)
    };
    let (older, removed) = stripped(runner);
    assert!(removed[0] > 0 && removed[1] == 1, "{removed:?}");
    let restored = GameRunner::from_state(restore(&older).expect("an older save restores"));
    assert_eq!(stripped(&restored).1, removed);
    restored
}

/// A save written at Skullmulcher's devour choice before devour recorded anything still
/// draws for each creature sacrificed after it is loaded.
#[test]
fn an_older_save_at_the_devour_choice_counts_what_is_devoured() {
    let mut scenario = board();
    let skullmulcher = in_hand(&mut scenario, &SKULLMULCHER);
    let victims = bears::<2>(&mut scenario);
    let mut runner = build(scenario);

    cast(&mut runner, skullmulcher, &[]);
    assert_eq!(sacrifice_prompt(&runner).0, skullmulcher);
    let mut runner = restored_from_older_save(&runner);
    sacrifice(&mut runner, skullmulcher, &victims);
    assert_triggers_on_stack(&runner, 1);
    assert_eq!(p1p1(&runner, skullmulcher), 2);
    let before = hand(&runner, P0);
    finish(&mut runner);
    assert_eq!(hand(&runner, P0), before + 2);
}

/// The same for two devourers that enter together: the second one's choice has not been
/// offered when the save is written, so its sacrifice is still a saved definition.
#[test]
fn an_older_save_counts_a_devour_choice_not_yet_offered() {
    let mut scenario = board();
    let skullmulcher = in_graveyard(&mut scenario, &SKULLMULCHER);
    let chomper = in_graveyard(&mut scenario, &MARROW_CHOMPER);
    let twilights_call = real(&mut scenario, "Twilight's Call", Zone::Hand);
    let [one, two, three] = bears(&mut scenario);
    let mut runner = build(scenario);
    let life = runner.life(P0);

    cast(&mut runner, twilights_call, &[]);
    let mut runner = restored_from_older_save(&runner);
    let first = sacrifice_prompt(&runner).0;
    sacrifice(&mut runner, first, &[one]);
    let second = sacrifice_prompt(&runner).0;
    assert_ne!(first, second);
    sacrifice(&mut runner, second, &[two, three]);
    let before = hand(&runner, P0);
    finish(&mut runner);
    let by_skullmulcher = devoured_ids(&runner, skullmulcher).len();
    let by_chomper = devoured_ids(&runner, chomper).len();
    assert_eq!(by_skullmulcher + by_chomper, 3);
    assert_eq!(hand(&runner, P0), before + by_skullmulcher);
    assert_eq!(runner.life(P0), life + 2 * by_chomper as i32);
}
