//! The Miniaturizer (Unknown Event playtest card, no rulings):
//!
//! > When The Miniaturizer enters the battlefield, soospect up to one target
//! > creature. (It gains first strike and can't block. This is different than
//! > suspecting.)
//! > {4}{W}, Exile a creature card from your graveyard: Create a token that's a
//! > copy of the exiled card, except it's an Equipment artifact token instead of a
//! > creature. Its equip cost is equal to its mana cost, and it has "Equipped
//! > creature gets +X/+X, where X is this card's power."
//!
//! Documented readings:
//! - "Soospect" is exactly its reminder text, with no stated duration (CR 611.2a),
//!   and is not the CR 701.60 suspected designation.
//! - The token's named card types replace every copied card type (CR 205.1a).
//! - "This card's power" is the power the token copied. CR 208.3 gives a
//!   noncreature permanent no power, so the copied characteristic is the only value
//!   the words can name.

use engine::game::casting::activated_ability_definitions;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{AbilityCost, AbilityTag};
use engine::types::actions::GameAction;
use engine::types::card_type::{CoreType, Supertype};
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;

const MINIATURIZER: &str = "When The Miniaturizer enters the battlefield, soospect up to one target creature. (It gains first strike and can't block. This is different than suspecting.)\n{4}{W}, Exile a creature card from your graveyard: Create a token that's a copy of the exiled card, except it's an Equipment artifact token instead of a creature. Its equip cost is equal to its mana cost, and it has \"Equipped creature gets +X/+X, where X is this card's power.\"";
const TARMOGOYF: &str = "Tarmogoyf's power is equal to the number of card types among cards in all graveyards and its toughness is equal to that number plus 1.";
const MYR_WELDER: &str = "Imprint — {T}: Exile target artifact card from a graveyard.\nThis creature has all activated abilities of all cards exiled with it.";
const BONESPLITTER: &str = "Equipped creature gets +2/+0.\nEquip {1}";
const SHORT_SWORD: &str = "Equipped creature gets +1/+1.\nEquip {1}";
const SCULPTING_STEEL: &str =
    "You may have this artifact enter as a copy of any artifact on the battlefield.";

fn mana(color: ManaType, count: usize) -> Vec<ManaUnit> {
    vec![ManaUnit::new(color, ObjectId(0), false, vec![]); count]
}

fn pay(runner: &mut GameRunner, color: ManaType, count: usize) {
    let pool = &mut runner.state_mut().players[P0.0 as usize].mana_pool;
    for unit in mana(color, count) {
        pool.add(unit);
    }
}

struct Board {
    runner: GameRunner,
    miniaturizer: ObjectId,
    bear: ObjectId,
}

/// P0 controls The Miniaturizer and a Grizzly Bears; `add_card` puts the creature
/// card to exile in P0's graveyard.
fn board(add_card: impl FnOnce(&mut GameScenario) -> ObjectId) -> (Board, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let miniaturizer = scenario
        .add_creature_from_oracle(P0, "The Miniaturizer", 5, 5, MINIATURIZER)
        .id();
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let card = add_card(&mut scenario);
    let board = Board {
        runner: scenario.build(),
        miniaturizer,
        bear,
    };
    (board, card)
}

/// Activates the copy ability, exiling `card`, and returns the token.
fn create_token(board: &mut Board, card: ObjectId) -> ObjectId {
    pay(&mut board.runner, ManaType::White, 5);
    board
        .runner
        .activate(board.miniaturizer, 0)
        .pay_with(&[card])
        .resolve();
    assert_eq!(board.runner.state().objects[&card].zone, Zone::Exile);
    let tokens: Vec<ObjectId> = board
        .runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| board.runner.state().objects[id].is_token)
        .collect();
    let [token] = tokens[..] else {
        panic!("expected one token, got {tokens:?}");
    };
    token
}

fn equip_indices(runner: &GameRunner, equipment: ObjectId) -> Vec<usize> {
    activated_ability_definitions(runner.state(), equipment)
        .into_iter()
        .filter(|(_, ability)| ability.ability_tag == Some(AbilityTag::Equip))
        .map(|(index, _)| index)
        .collect()
}

fn equip_index(runner: &GameRunner, equipment: ObjectId) -> Option<usize> {
    let indices = equip_indices(runner, equipment);
    assert!(indices.len() <= 1, "one equip ability at most: {indices:?}");
    indices.first().copied()
}

fn equip_cost(runner: &GameRunner, equipment: ObjectId) -> ManaCost {
    cost_at(
        runner,
        equipment,
        equip_index(runner, equipment).expect("the token has equip"),
    )
}

fn cost_at(runner: &GameRunner, equipment: ObjectId, index: usize) -> ManaCost {
    let ability = activated_ability_definitions(runner.state(), equipment)
        .into_iter()
        .find_map(|(i, ability)| (i == index).then_some(ability));
    match ability.and_then(|ability| ability.cost) {
        Some(AbilityCost::Mana { cost }) => cost,
        other => panic!("expected a mana cost, got {other:?}"),
    }
}

fn equip(runner: &mut GameRunner, equipment: ObjectId, creature: ObjectId) {
    let index = equip_index(runner, equipment).expect("equip is offered");
    runner
        .activate(equipment, index)
        .target_object(creature)
        .resolve();
    assert_eq!(
        runner.state().objects[&equipment].attached_to,
        Some(creature.into())
    );
}

fn power_toughness(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside),
        object.toughness(Reader::Outside),
    )
}

fn isamaru(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_graveyard(P0, "Isamaru, Hound of Konda", 2, 2)
        .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
        .with_subtypes(vec!["Dog"])
        .as_legendary()
        .id()
}

#[test]
fn token_is_an_equipment_with_the_copied_mana_cost_and_power() {
    let (mut board, card) = board(|scenario| {
        scenario
            .add_creature_to_graveyard(P0, "Hill Giant", 3, 3)
            .with_mana_cost(parse_mtgjson_mana_cost("{3}{R}"))
            .with_subtypes(vec!["Giant"])
            .id()
    });
    let token = create_token(&mut board, card);
    let runner = &mut board.runner;

    let object = &runner.state().objects[&token];
    assert_eq!(object.name, "Hill Giant");
    assert_eq!(object.mana_cost, parse_mtgjson_mana_cost("{3}{R}"));
    assert_eq!(object.card_types.core_types, vec![CoreType::Artifact]);
    assert_eq!(object.card_types.subtypes, vec!["Equipment"]);
    assert_eq!(equip_cost(runner, token), parse_mtgjson_mana_cost("{3}{R}"));

    // Unequipped, the ability affects nothing.
    assert_eq!(power_toughness(runner, board.bear), (Some(2), Some(2)));
    pay(runner, ManaType::Red, 4);
    equip(runner, token, board.bear);
    assert_eq!(power_toughness(runner, board.bear), (Some(5), Some(5)));
    let pool = &runner.state().players[P0.0 as usize].mana_pool;
    assert_eq!(pool.total(), 0, "the equip cost was paid");
}

/// CR 702.6a: the equip cost has to be paid.
#[test]
fn equip_is_not_free() {
    let (mut board, card) = board(isamaru);
    let token = create_token(&mut board, card);
    let index = equip_index(&board.runner, token).unwrap();
    assert_eq!(
        equip_cost(&board.runner, token),
        parse_mtgjson_mana_cost("{W}")
    );
    let runner = &mut board.runner;
    // CR 601.2c + CR 602.2b: targets are chosen before the cost is paid, so the
    // attempt fails no later than the payment.
    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: token,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .and_then(|_| runner.choose_first_legal_target());
    assert!(
        result.is_err(),
        "an empty mana pool can't pay {{W}}: {result:?}"
    );
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&token].attached_to, None);
}

/// CR 205.1a: card types and their subtypes are replaced, supertypes aren't, and a
/// copied artifact type gives way to Equipment.
#[test]
fn named_types_replace_the_copied_card_types_and_artifact_types() {
    let (mut board, card) = board(isamaru);
    let token = create_token(&mut board, card);
    let types = &board.runner.state().objects[&token].card_types;
    assert_eq!(types.supertypes, vec![Supertype::Legendary]);
    assert_eq!(types.core_types, vec![CoreType::Artifact]);
    assert_eq!(types.subtypes, vec!["Equipment"]);

    // Nyxborn Marauder is an enchantment creature.
    let (mut board, card) = self::board(|scenario| {
        scenario
            .add_creature_to_graveyard(P0, "Nyxborn Marauder", 4, 3)
            .with_mana_cost(parse_mtgjson_mana_cost("{2}{B}{B}"))
            .with_subtypes(vec!["Minotaur"])
            .id()
    });
    let marauder = board.runner.state_mut().objects.get_mut(&card).unwrap();
    marauder.card_types.core_types = vec![CoreType::Enchantment, CoreType::Creature];
    marauder.base_card_types = marauder.card_types.clone();
    let token = create_token(&mut board, card);
    let types = &board.runner.state().objects[&token].card_types;
    assert_eq!(types.core_types, vec![CoreType::Artifact]);
    assert_eq!(types.subtypes, vec!["Equipment"]);

    // Gingerbrute is a Food Golem artifact creature: an artifact type and a
    // creature type both give way.
    let (mut board, card) = self::board(|scenario| {
        scenario
            .add_creature_to_graveyard(P0, "Gingerbrute", 1, 1)
            .with_mana_cost(parse_mtgjson_mana_cost("{1}"))
            .with_subtypes(vec!["Food", "Golem"])
            .as_artifact_creature()
            .id()
    });
    let token = create_token(&mut board, card);
    let types = &board.runner.state().objects[&token].card_types;
    assert_eq!(types.core_types, vec![CoreType::Artifact]);
    assert_eq!(types.subtypes, vec!["Equipment"]);
}

/// CR 702.6d: each equip ability may be activated. The token's own stays when it
/// gains another (Myr Welder's "all activated abilities of all cards exiled").
#[test]
fn a_token_that_gains_an_equip_ability_keeps_its_own() {
    let mut splitter = ObjectId(0);
    let (mut board, card) = board(|scenario| {
        splitter = scenario
            .add_artifact_to_graveyard(P0, "Bonesplitter")
            .with_mana_cost(parse_mtgjson_mana_cost("{1}"))
            .with_subtypes(vec!["Equipment"])
            .from_oracle_text_with_keywords(&["Equip"], BONESPLITTER)
            .id();
        scenario
            .add_creature_to_graveyard(P0, "Myr Welder", 1, 4)
            .with_mana_cost(parse_mtgjson_mana_cost("{3}"))
            .with_subtypes(vec!["Myr"])
            .as_artifact_creature()
            .from_oracle_text(MYR_WELDER)
            .id()
    });
    let token = create_token(&mut board, card);
    let runner = &mut board.runner;
    assert_eq!(equip_cost(runner, token), parse_mtgjson_mana_cost("{3}"));

    let imprint = activated_ability_definitions(runner.state(), token)
        .into_iter()
        .find_map(|(index, ability)| (ability.ability_tag.is_none()).then_some(index))
        .expect("the copied imprint ability");
    runner
        .activate(token, imprint)
        .target_object(splitter)
        .resolve();
    assert_eq!(runner.state().objects[&splitter].zone, Zone::Exile);

    // Recording a linked exile doesn't mark the layers dirty by itself, with a
    // printed Myr Welder too; derive the grant before reading it.
    evaluate_layers(runner.state_mut());

    let indices = equip_indices(runner, token);
    let mut costs: Vec<ManaCost> = indices
        .iter()
        .map(|&index| cost_at(runner, token, index))
        .collect();
    costs.sort_by_key(ManaCost::mana_value);
    assert_eq!(
        costs,
        [
            parse_mtgjson_mana_cost("{1}"),
            parse_mtgjson_mana_cost("{3}")
        ]
    );
    // Both can be activated.
    for (index, creature) in indices.into_iter().zip([board.bear, board.miniaturizer]) {
        let cost = cost_at(runner, token, index).mana_value() as usize;
        pay(runner, ManaType::Colorless, cost);
        runner
            .activate(token, index)
            .target_object(creature)
            .resolve();
        assert_eq!(
            runner.state().objects[&token].attached_to,
            Some(creature.into())
        );
    }
}

/// CR 707.2: a copy of a printed Equipment copies its equip ability with its
/// keyword, so it has one equip ability, not two.
#[test]
fn a_copy_of_an_equipment_offers_its_equip_ability_once() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sword = scenario
        .add_artifact_from_oracle(P0, "Short Sword", "")
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text_with_keywords(&["Equip"], SHORT_SWORD)
        // Card data gives a printed Equipment the keyword and the ability.
        .with_keyword(Keyword::Equip(parse_mtgjson_mana_cost("{1}")))
        .id();
    let steel = scenario
        .add_artifact_to_hand_from_oracle(P0, "Sculpting Steel", SCULPTING_STEEL)
        .with_mana_cost(parse_mtgjson_mana_cost("{3}"))
        .id();
    scenario.with_mana_pool(P0, mana(ManaType::Colorless, 3));
    let mut runner = scenario.build();
    runner
        .cast(steel)
        .replacement_choice(0)
        .copy_target(sword)
        .resolve();
    assert_eq!(runner.state().objects[&steel].name, "Short Sword");
    assert!(runner.state().objects[&steel]
        .keywords
        .iter()
        .any(|keyword| matches!(keyword, Keyword::Equip(_))));
    assert_eq!(equip_indices(&runner, sword).len(), 1);
    assert_eq!(equip_indices(&runner, steel).len(), 1);
}

/// CR 118.6 + CR 202.1b: Dryad Arbor has no mana cost, so its token's equip cost
/// can't be paid. It is not a free equip.
#[test]
fn equip_cost_of_a_card_without_a_mana_cost_is_unpayable() {
    let (mut board, card) = board(|scenario| {
        let mut builder = scenario.add_creature_to_graveyard(P0, "Dryad Arbor", 1, 1);
        builder
            .with_mana_cost(ManaCost::NoCost)
            .with_subtypes(vec!["Forest", "Dryad"]);
        builder.id()
    });
    let token = create_token(&mut board, card);
    let object = &board.runner.state().objects[&token];
    assert_eq!(object.mana_cost, ManaCost::NoCost);
    assert_eq!(object.card_types.subtypes, vec!["Equipment"]);
    assert!(object
        .keywords
        .iter()
        .any(|keyword| matches!(keyword, Keyword::Equip(_))));
    assert_eq!(equip_index(&board.runner, token), None);
}

/// CR 604.3: a copied characteristic-defining ability still defines the power the
/// token copied, so X follows it.
#[test]
fn x_follows_a_copied_characteristic_defining_ability() {
    let (mut board, card) = board(|scenario| {
        // One creature card stays in a graveyard: power 1.
        scenario.add_creature_to_graveyard(P1, "Hill Giant", 3, 3);
        scenario
            .add_creature_to_graveyard(P0, "Tarmogoyf", 0, 1)
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
            .from_oracle_text(TARMOGOYF)
            .id()
    });
    let token = create_token(&mut board, card);
    pay(&mut board.runner, ManaType::Green, 2);
    equip(&mut board.runner, token, board.bear);
    assert_eq!(
        power_toughness(&board.runner, board.bear),
        (Some(3), Some(3))
    );
}

/// CR 707.9a + CR 707.3: the equip ability and the quoted ability are copiable
/// values of the token, so a copy of the token has both.
#[test]
fn a_copy_of_the_token_has_equip_and_the_bonus() {
    let mut steel = ObjectId(0);
    let (mut board, card) = board(|scenario| {
        steel = scenario
            .add_artifact_to_hand_from_oracle(P0, "Sculpting Steel", SCULPTING_STEEL)
            .with_mana_cost(parse_mtgjson_mana_cost("{3}"))
            .id();
        scenario
            .add_creature_to_graveyard(P0, "Hill Giant", 3, 3)
            .with_mana_cost(parse_mtgjson_mana_cost("{3}{R}"))
            .id()
    });
    let token = create_token(&mut board, card);
    let runner = &mut board.runner;
    pay(runner, ManaType::Colorless, 3);
    runner
        .cast(steel)
        .replacement_choice(0)
        .copy_target(token)
        .resolve();
    assert_eq!(runner.state().objects[&steel].name, "Hill Giant");
    assert_eq!(equip_cost(runner, steel), parse_mtgjson_mana_cost("{3}{R}"));
    pay(runner, ManaType::Red, 4);
    equip(runner, steel, board.bear);
    assert_eq!(power_toughness(runner, board.bear), (Some(5), Some(5)));
}

/// Casts The Miniaturizer and stops at its enters trigger's target choice.
fn enter_with_soospect(target: Option<ObjectId>, mut scenario: GameScenario) -> GameRunner {
    let miniaturizer = scenario
        .add_creature_to_hand_from_oracle(P0, "The Miniaturizer", 5, 5, MINIATURIZER)
        .with_mana_cost(parse_mtgjson_mana_cost("{4}{W}"))
        .id();
    scenario.with_mana_pool(P0, mana(ManaType::White, 5));
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&miniaturizer].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: miniaturizer,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    runner.resolve_top();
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
            target: target.map(engine::types::ability::TargetRef::Object),
        })
        .unwrap();
    runner.advance_until_stack_empty();
    runner
}

#[test]
fn soospect_gives_first_strike_and_cant_block_without_suspecting() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P1, &["Hill Giant", "Hill Giant"]);
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let other = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = enter_with_soospect(Some(giant), scenario);

    let assert_soospected = |runner: &GameRunner| {
        let object = &runner.state().objects[&giant];
        assert!(object.has_keyword(&Keyword::FirstStrike));
        assert!(object
            .static_definitions
            .iter_all()
            .any(|def| def.mode == StaticMode::CantBlock));
        assert!(!object.is_suspected);
        assert!(!object.has_keyword(&Keyword::Menace));
        assert!(!runner.state().objects[&other].has_keyword(&Keyword::FirstStrike));
    };
    assert_soospected(&runner);
    // CR 611.2a: no duration is stated, so it outlasts the turn.
    runner.advance_to_end_step();
    runner.advance_to_upkeep();
    assert_soospected(&runner);
}

/// CR 115.6: "up to one" allows no target.
#[test]
fn soospect_may_choose_no_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let runner = enter_with_soospect(None, scenario);
    assert!(!runner.state().objects[&giant].has_keyword(&Keyword::FirstStrike));
}
