//! Kallist Rhoka (Unknown Event playtest card, no rulings): "When you cast
//! Kallist Rhoka, you may choose a creature or planeswalker on the battlefield.
//! Kallist Rhoka becomes a copy of that creature or planeswalker, and that
//! creature or planeswalker becomes a copy of Kallist Rhoka."
//!
//! Documented reading (`CopyRecipient::Exchange`): a swap. Both sets of copiable
//! values are read before either copy applies (CR 707.2, CR 707.2b). The choice is
//! untargeted and made on resolution (CR 115.10a, CR 608.2d), and the copy of the
//! spell carries over to the permanent it becomes (CR 400.7a).
//!
//! The printed cards that interact with the swap come from the card database, so
//! the path to each interaction is the one a game takes.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::card_type::{CoreType, Supertype};
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const KALLIST: &str = "Prowess, deathtouch\nWhen you cast Kallist Rhoka, you may choose a creature or planeswalker on the battlefield. Kallist Rhoka becomes a copy of that creature or planeswalker, and that creature or planeswalker becomes a copy of Kallist Rhoka.";
const SLIPPERY_BOGLE: &str =
    "Hexproof (This creature can't be the target of spells or abilities your opponents control.)";
const ELVISH_VISIONARY: &str = "When this creature enters, draw a card.";
const JACE_BELEREN: &str = "[+2]: Each player draws a card.\n[−1]: Target player draws a card.\n[−10]: Target player mills twenty cards.";
const COUNTERSPELL: &str = "Counter target spell.";

fn mana(color: ManaType, count: usize) -> Vec<ManaUnit> {
    vec![ManaUnit::new(color, ObjectId(0), false, vec![]); count]
}

fn add_real_card(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    zone: Zone,
) -> ObjectId {
    let db = shared_card_db().expect("the committed card fixture");
    scenario.add_real_card(player, name, zone, db)
}

/// P0's main phase with Kallist Rhoka in hand.
fn board_without_mana() -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kallist = scenario
        .add_creature_to_hand(P0, "Kallist Rhoka", 2, 2)
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{U}{B}"))
        .with_color(vec![ManaColor::Blue, ManaColor::Black])
        .with_subtypes(vec!["Human", "Wizard"])
        .as_legendary()
        .from_oracle_text_with_keywords(&["Prowess", "Deathtouch"], KALLIST)
        .id();
    (scenario, kallist)
}

/// Kallist Rhoka's {3}{U}{B}.
fn kallist_mana() -> Vec<ManaUnit> {
    [
        mana(ManaType::Blue, 1),
        mana(ManaType::Black, 1),
        mana(ManaType::Colorless, 3),
    ]
    .concat()
}

/// [`board_without_mana`], with Kallist Rhoka's cost in the pool.
fn board() -> (GameScenario, ObjectId) {
    let (mut scenario, kallist) = board_without_mana();
    scenario.with_mana_pool(P0, kallist_mana());
    (scenario, kallist)
}

fn cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert_eq!(
        runner.state().stack.len(),
        2,
        "the spell and its cast trigger: {:?}",
        runner.state().waiting_for
    );
}

fn pass_until_prompt(runner: &mut GameRunner) {
    for _ in 0..8 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            return;
        }
        runner.act(GameAction::PassPriority).unwrap();
    }
    panic!("no prompt: {:?}", runner.state().waiting_for);
}

/// Resolves the cast trigger, taking the "may", and chooses `chosen`. Returns the
/// objects the choice offered; a single legal object is chosen without a prompt.
fn swap_with(runner: &mut GameRunner, chosen: ObjectId) -> Vec<ObjectId> {
    pass_until_prompt(runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    let mut offered = vec![chosen];
    if let WaitingFor::ChooseFromZoneChoice {
        player: P0,
        cards,
        count: 1,
        up_to: false,
        ..
    } = &runner.state().waiting_for
    {
        offered = cards.clone();
        runner
            .act(GameAction::SelectCards {
                cards: vec![chosen],
            })
            .unwrap();
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    offered
}

#[track_caller]
fn assert_is_kallist(runner: &GameRunner, id: ObjectId, controller: PlayerId) {
    let object = &runner.state().objects[&id];
    assert_eq!(object.name, "Kallist Rhoka");
    assert_eq!(object.controller, controller);
    assert_eq!(object.mana_cost, parse_mtgjson_mana_cost("{3}{U}{B}"));
    assert_eq!(object.card_types.core_types, vec![CoreType::Creature]);
    assert_eq!(object.card_types.supertypes, vec![Supertype::Legendary]);
    assert_eq!(object.card_types.subtypes, vec!["Human", "Wizard"]);
    assert_eq!(object.color, vec![ManaColor::Blue, ManaColor::Black]);
    assert_eq!(object.power(Reader::Outside), Some(2));
    assert_eq!(object.toughness(Reader::Outside), Some(2));
    assert!(object.has_keyword(&Keyword::Deathtouch));
    assert!(object.has_keyword(&Keyword::Prowess));
}

#[test]
fn spell_and_chosen_creature_become_copies_of_each_other() {
    let (mut scenario, kallist) = board();
    let bogle = scenario
        .add_creature(P1, "Slippery Bogle", 1, 1)
        .with_mana_cost(parse_mtgjson_mana_cost("{G/U}"))
        .with_subtypes(vec!["Beast"])
        .from_oracle_text_with_keywords(&["Hexproof"], SLIPPERY_BOGLE)
        .id();
    let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let land = scenario.add_basic_land(P1, ManaColor::Green);
    let mut runner = scenario.build();
    cast(&mut runner, kallist);

    // CR 115.10a: chosen, not targeted, so an opponent's hexproof doesn't stop it.
    let offered = swap_with(&mut runner, bogle);
    assert_eq!(offered.len(), 2);
    assert!(offered.contains(&bogle) && offered.contains(&giant));
    assert!(!offered.contains(&land));

    let spell = &runner.state().objects[&kallist];
    assert_eq!(spell.zone, Zone::Stack);
    assert_eq!(spell.name, "Slippery Bogle");
    assert_is_kallist(&runner, bogle, P1);
    assert!(!runner.state().objects[&bogle].has_keyword(&Keyword::Hexproof));

    // CR 400.7a: the permanent the spell becomes is still the copy.
    runner.advance_until_stack_empty();
    let assert_swapped = |runner: &GameRunner| {
        let permanent = &runner.state().objects[&kallist];
        assert_eq!(permanent.zone, Zone::Battlefield);
        assert_eq!(permanent.controller, P0);
        assert_eq!(permanent.name, "Slippery Bogle");
        assert_eq!(permanent.power(Reader::Outside), Some(1));
        assert_eq!(permanent.toughness(Reader::Outside), Some(1));
        assert_eq!(permanent.card_types.subtypes, vec!["Beast"]);
        assert!(permanent.card_types.supertypes.is_empty());
        assert!(permanent.has_keyword(&Keyword::Hexproof));
        assert!(!permanent.has_keyword(&Keyword::Deathtouch));
        assert_is_kallist(runner, bogle, P1);
        assert_eq!(runner.state().objects[&giant].name, "Hill Giant");
    };
    assert_swapped(&runner);

    // CR 611.2a: no duration is stated, so cleanup ends neither copy.
    runner.advance_to_end_step();
    runner.advance_to_upkeep();
    assert_swapped(&runner);
}

/// CR 608.2d: declining leaves both objects alone.
#[test]
fn declining_the_choice_copies_nothing() {
    let (mut scenario, kallist) = board();
    let bogle = scenario.add_creature(P1, "Slippery Bogle", 1, 1).id();
    let mut runner = scenario.build();
    cast(&mut runner, kallist);
    pass_until_prompt(&mut runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .unwrap();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&kallist].zone, Zone::Battlefield);
    assert_is_kallist(&runner, kallist, P0);
    assert_eq!(runner.state().objects[&bogle].name, "Slippery Bogle");
}

/// CR 306.5b: the spell resolves as the planeswalker it copied, with that card's
/// printed loyalty. The chosen planeswalker is a creature and no longer one that
/// dies for having no loyalty.
#[test]
fn swapping_with_a_planeswalker_enters_with_its_printed_loyalty() {
    let (mut scenario, kallist) = board();
    let jace = scenario
        .add_planeswalker_from_oracle(P1, "Jace Beleren", "Jace", 3, JACE_BELEREN)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{U}{U}"))
        .as_planeswalker_with_loyalty("Jace", 3)
        .as_legendary()
        .id();
    let mut runner = scenario.build();
    cast(&mut runner, kallist);
    swap_with(&mut runner, jace);
    runner.advance_until_stack_empty();

    let permanent = &runner.state().objects[&kallist];
    assert_eq!(permanent.zone, Zone::Battlefield);
    assert_eq!(permanent.name, "Jace Beleren");
    assert_eq!(
        permanent.card_types.core_types,
        vec![CoreType::Planeswalker]
    );
    assert_eq!(permanent.loyalty(Reader::Outside), Some(3));
    assert_eq!(runner.state().objects[&jace].zone, Zone::Battlefield);
    assert_is_kallist(&runner, jace, P1);
}

/// CR 603.6a: the permanent enters as the copy, so the copied enters trigger is its
/// own. CR 707.4: the chosen permanent didn't enter, so nothing triggers for it.
#[test]
fn the_copied_enters_ability_triggers_for_the_resolving_spell() {
    let (mut scenario, kallist) = board();
    scenario.with_library_top(P0, &["Hill Giant", "Hill Giant"]);
    scenario.with_library_top(P1, &["Hill Giant", "Hill Giant"]);
    let visionary = scenario
        .add_creature_from_oracle(P1, "Elvish Visionary", 1, 1, ELVISH_VISIONARY)
        .id();
    let mut runner = scenario.build();
    cast(&mut runner, kallist);
    let hands =
        |runner: &GameRunner| [P0, P1].map(|p| runner.state().players[p.0 as usize].hand.len());
    assert_eq!(hands(&runner), [0, 0]);
    swap_with(&mut runner, visionary);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&kallist].name, "Elvish Visionary");
    assert_eq!(hands(&runner), [1, 0]);
}

fn give_opponent_a_counterspell(scenario: &mut GameScenario) -> ObjectId {
    scenario.with_mana_pool(P1, mana(ManaType::Blue, 2));
    scenario
        .add_spell_to_hand_from_oracle(P1, "Counterspell", true, COUNTERSPELL)
        .with_mana_cost(parse_mtgjson_mana_cost("{U}{U}"))
        .id()
}

/// CR 400.7: the copy ends with the spell. The countered card is Kallist Rhoka in
/// its owner's graveyard, and the chosen permanent keeps its copy (CR 707.2b).
#[test]
fn a_countered_copy_is_its_printed_card_in_the_graveyard() {
    let (mut scenario, kallist) = board();
    let counterspell = give_opponent_a_counterspell(&mut scenario);
    let bogle = scenario.add_creature(P1, "Slippery Bogle", 1, 1).id();
    let mut runner = scenario.build();
    cast(&mut runner, kallist);
    swap_with(&mut runner, bogle);
    assert_eq!(runner.state().objects[&kallist].name, "Slippery Bogle");

    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(counterspell).target_object(kallist).resolve();
    // P1's instant gave the copy of Kallist Rhoka +1/+1 through prowess; let it end.
    runner.advance_to_end_step();
    runner.advance_to_upkeep();
    assert_eq!(runner.state().objects[&kallist].zone, Zone::Graveyard);
    assert_is_kallist(&runner, kallist, P0);
    assert_is_kallist(&runner, bogle, P1);
}

/// CR 707.2: a copy replaces copiable values, not other effects. A spell that can't
/// be countered because Cavern of Souls' mana was spent on it still can't be after
/// it becomes a copy.
#[test]
fn the_copy_keeps_a_cast_bound_counter_prohibition() {
    let (mut scenario, kallist) = board_without_mana();
    let cavern = add_real_card(&mut scenario, P0, "Cavern of Souls", Zone::Hand);
    // Everything but the blue, which only Cavern of Souls can make.
    scenario.with_mana_pool(
        P0,
        [mana(ManaType::Black, 1), mana(ManaType::Colorless, 3)].concat(),
    );
    let counterspell = give_opponent_a_counterspell(&mut scenario);
    let bogle = scenario.add_creature(P1, "Slippery Bogle", 1, 1).id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&cavern].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: cavern,
            card_id,
        })
        .unwrap();
    runner
        .act(GameAction::ChooseOption {
            choice: "Wizard".to_string(),
        })
        .unwrap();
    cast(&mut runner, kallist);
    assert!(runner.state().objects[&cavern].tapped);
    swap_with(&mut runner, bogle);
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(counterspell).target_object(kallist).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&counterspell].zone, Zone::Graveyard);
    let permanent = &runner.state().objects[&kallist];
    assert_eq!(permanent.zone, Zone::Battlefield);
    assert_eq!(permanent.name, "Slippery Bogle");
    // CR 400.7: the prohibition was the spell's, not the permanent's.
    assert!(permanent.static_definitions.iter_all().next().is_none());
}

/// CR 608.2h: with Kallist Rhoka countered before its trigger resolves, only the
/// chosen permanent can still become a copy, using the spell's last-known values.
#[test]
fn a_spell_countered_first_still_gives_its_values_to_the_chosen_permanent() {
    let (mut scenario, kallist) = board();
    let counterspell = give_opponent_a_counterspell(&mut scenario);
    let bogle = scenario.add_creature(P1, "Slippery Bogle", 1, 1).id();
    let mut runner = scenario.build();
    cast(&mut runner, kallist);
    runner.act(GameAction::PassPriority).unwrap();
    let card_id = runner.state().objects[&counterspell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: counterspell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        runner.choose_first_legal_target().unwrap();
    }
    runner.resolve_top();
    assert_eq!(runner.state().objects[&kallist].zone, Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1, "the cast trigger remains");

    swap_with(&mut runner, bogle);
    assert_is_kallist(&runner, bogle, P1);
    assert_is_kallist(&runner, kallist, P0);
    assert_eq!(runner.state().objects[&kallist].zone, Zone::Graveyard);
}

/// The one token on the battlefield, which must be a Hill Giant.
#[track_caller]
fn assert_one_hill_giant_token(runner: &GameRunner) {
    let state = runner.state();
    let tokens: Vec<ObjectId> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| state.objects[id].is_token)
        .collect();
    let [token] = tokens[..] else {
        panic!("expected one token, got {tokens:?}");
    };
    let object = &state.objects[&token];
    assert_eq!(object.name, "Hill Giant");
    assert_eq!(object.mana_cost, parse_mtgjson_mana_cost("{3}{R}"));
    assert_eq!(object.card_types.subtypes, vec!["Giant"]);
    assert!(object.card_types.supertypes.is_empty());
    assert_eq!(object.power(Reader::Outside), Some(3));
    assert_eq!(object.toughness(Reader::Outside), Some(3));
    assert!(!object.has_keyword(&Keyword::Deathtouch));
    assert!(!object.has_keyword(&Keyword::Prowess));
}

fn opposing_hill_giant(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P1, "Hill Giant", 3, 3)
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{R}"))
        .with_subtypes(vec!["Giant"])
        .id()
}

/// CR 707.10 + CR 707.2: a copy of the spell copies the values it has as a copy,
/// not the printed card.
#[test]
fn a_copy_of_the_swapped_spell_is_a_copy_of_what_it_became() {
    let (mut scenario, kallist) = board();
    let giant = opposing_hill_giant(&mut scenario);
    let engine = add_real_card(&mut scenario, P0, "Lithoform Engine", Zone::Battlefield);
    let mut runner = scenario.build();
    cast(&mut runner, kallist);
    swap_with(&mut runner, giant);
    for unit in mana(ManaType::Colorless, 4) {
        runner.state_mut().players[0].mana_pool.add(unit);
    }
    // Its third ability copies a permanent spell.
    runner.activate(engine, 2).target_object(kallist).resolve();
    runner.advance_until_stack_empty();

    assert_one_hill_giant_token(&runner);
    let original = &runner.state().objects[&kallist];
    assert_eq!(original.zone, Zone::Battlefield);
    assert_eq!(original.name, "Hill Giant");
    assert_is_kallist(&runner, giant, P1);
}

/// CR 608.2h: a spell countered before it is copied is copied as it last existed
/// on the stack, which was as a copy.
#[test]
fn a_copy_of_a_departed_swapped_spell_uses_its_last_known_copy_values() {
    let (mut scenario, kallist) = board_without_mana();
    let reflections = add_real_card(&mut scenario, P0, "Reflections of Littjara", Zone::Hand);
    let giant = opposing_hill_giant(&mut scenario);
    let counterspell = give_opponent_a_counterspell(&mut scenario);
    // Reflections of Littjara's {4}{U}, then Kallist Rhoka.
    scenario.with_mana_pool(
        P0,
        [
            mana(ManaType::Blue, 1),
            mana(ManaType::Colorless, 4),
            kallist_mana(),
        ]
        .concat(),
    );
    let mut runner = scenario.build();

    // Kallist Rhoka is a Human Wizard.
    runner.cast(reflections).resolve();
    runner
        .act(GameAction::ChooseOption {
            choice: "Human".to_string(),
        })
        .unwrap();
    runner.advance_until_stack_empty();

    let card_id = runner.state().objects[&kallist].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: kallist,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    // Order the two cast triggers so that the swap resolves above the copy.
    let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for else {
        panic!("{:?}", runner.state().waiting_for);
    };
    let swap = triggers
        .iter()
        .position(|trigger| trigger.source_id == kallist)
        .expect("Kallist's cast trigger");
    runner
        .act(GameAction::OrderTriggers {
            order: vec![1 - swap, swap],
        })
        .unwrap();
    assert_eq!(runner.state().stack.len(), 3);

    swap_with(&mut runner, giant);
    assert_eq!(runner.state().objects[&kallist].name, "Hill Giant");
    assert_eq!(runner.state().stack.len(), 2, "the copy trigger remains");
    runner.act(GameAction::PassPriority).unwrap();
    let card_id = runner.state().objects[&counterspell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: counterspell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        runner.choose_first_legal_target().unwrap();
    }
    // The chosen creature is now P1's Kallist Rhoka, so its prowess is on top.
    runner.resolve_top();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&kallist].zone, Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1, "the copy trigger remains");
    runner.advance_until_stack_empty();

    assert_one_hill_giant_token(&runner);
    assert_is_kallist(&runner, kallist, P0);
}
