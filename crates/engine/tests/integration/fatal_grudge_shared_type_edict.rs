//! Issue #7343: Fatal Grudge couldn't be cast from hand. "Each opponent chooses a
//! permanent they control that shares a card type with the sacrificed permanent and
//! sacrifices it" parsed as a target, whose legality was judged before any cost was
//! paid. The comparison also read the live object instead of last known information
//! (CR 608.2h), so a sacrificed token shared nothing and a crewed Vehicle no
//! longer counted as a creature.

use engine::ai_support::legal_actions_full;
use engine::database::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{AdditionalCostOrigin, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{CastPaymentMode, PayCostKind, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolution::{PublicZoneChoice, PublicZoneObject};
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const FATAL_GRUDGE: &str = "As an additional cost to cast this spell, sacrifice a nonland permanent.\nEach opponent chooses a permanent they control that shares a card type with the sacrificed permanent and sacrifices it.\nDraw a card.";
const DRAGON_FODDER: &str = "Create two 1/1 red Goblin creature tokens.";
const ENDEMIC_PLAGUE: &str = "As an additional cost to cast this spell, sacrifice a creature.\nDestroy all creatures that share a creature type with the sacrificed creature. They can't be regenerated.";
const CRIB_SWAP: &str = "Changeling (This card is every creature type.)\nExile target creature. Its controller creates a 1/1 colorless Shapeshifter creature token with changeling.";
const PYRE_OF_HEROES: &str = "{2}, {T}, Sacrifice a creature: Search your library for a creature card that shares a creature type with the sacrificed creature and has mana value equal to 1 plus that creature's mana value. Put that card onto the battlefield, then shuffle. Activate only as a sorcery.";

const GRUDGE_MANA: [ManaType; 2] = [ManaType::Black, ManaType::Red];

fn db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture must load")
}

/// `players` players in P0's first main phase, each with cards to draw.
fn scenario(players: u8) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in 0..players {
        scenario.with_library_top(PlayerId(player), &["Forest", "Forest", "Forest", "Forest"]);
    }
    scenario
}

fn permanent(scenario: &mut GameScenario, player: PlayerId, name: &str) -> ObjectId {
    scenario.add_real_card(player, name, Zone::Battlefield, db())
}

fn sorcery_in_hand(scenario: &mut GameScenario, name: &str, cost: &str, oracle: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, false, oracle)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id()
}

fn grudge_in_hand(scenario: &mut GameScenario) -> ObjectId {
    sorcery_in_hand(scenario, "Fatal Grudge", "{B}{R}", FATAL_GRUDGE)
}

fn fund(runner: &mut GameRunner, player: PlayerId, mana: &[ManaType]) {
    for &mana_type in mana {
        let _ = runner
            .state_mut()
            .add_mana_to_pool(player, ManaUnit::new(mana_type, ObjectId(0), false, vec![]));
    }
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn hand_size(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[usize::from(player.0)].hand.len()
}

fn can_cast(runner: &GameRunner, spell: ObjectId) -> bool {
    legal_actions_full(runner.state()).0.iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell),
    )
}

fn assert_same_objects(actual: &[ObjectId], expected: &[ObjectId]) {
    let sorted = |ids: &[ObjectId]| {
        let mut ids = ids.to_vec();
        ids.sort();
        ids
    };
    assert_eq!(sorted(actual), sorted(expected));
}

fn begin_cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the cast starts");
}

/// Cast `spell` from P0's hand, sacrificing `fodder` from exactly `offered`.
fn cast_sacrificing(
    runner: &mut GameRunner,
    spell: ObjectId,
    offered: &[ObjectId],
    fodder: ObjectId,
) {
    begin_cast(runner, spell);
    let WaitingFor::PayCost {
        player, choices, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "the sacrifice is asked for: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert_same_objects(&choices, offered);
    runner
        .act(GameAction::SelectCards {
            cards: vec![fodder],
        })
        .expect("pay the sacrifice");
    if matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner.act(GameAction::PassPriority).expect("pay the mana");
    }
    assert_eq!(zone(runner, spell), Zone::Stack);
    assert!(!runner.state().battlefield.contains(&fodder));
}

/// Pass priority until a player must choose what to sacrifice; `None` once the
/// stack is empty and a player has priority.
fn next_sacrifice_choice(runner: &mut GameRunner) -> Option<(PlayerId, Vec<ObjectId>)> {
    for _ in 0..60 {
        match runner.state().waiting_for.clone() {
            WaitingFor::EffectZoneChoice { player, cards, .. } => return Some((player, cards)),
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return None,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::CopyRetarget { .. } => {
                runner
                    .act(GameAction::KeepAllCopyTargets)
                    .expect("keep the copy's targets");
            }
            other => panic!("unexpected prompt while resolving: {other:?}"),
        }
    }
    panic!("the stack never settled");
}

fn expect_choice(runner: &mut GameRunner, player: PlayerId, offered: &[ObjectId]) {
    let (chooser, cards) = next_sacrifice_choice(runner).expect("a sacrifice choice");
    assert_eq!(chooser, player);
    assert_same_objects(&cards, offered);
}

fn choose(runner: &mut GameRunner, pick: ObjectId) {
    runner
        .act(GameAction::SelectCards { cards: vec![pick] })
        .expect("choose the permanent");
}

/// The earlier choices `viewer` is shown on the open sacrifice prompt.
fn earlier_choices_shown_to(runner: &GameRunner, viewer: PlayerId) -> Vec<PublicZoneChoice> {
    let view = filter_state_for_viewer(runner.state(), viewer);
    let WaitingFor::EffectZoneChoice {
        player,
        prior_choices,
        ..
    } = &view.waiting_for
    else {
        panic!("a sacrifice choice is open: {:?}", view.waiting_for);
    };
    assert_eq!(*player, viewer);
    serde_json::from_value(serde_json::to_value(prior_choices).expect("serialize the choices"))
        .expect("read the choices")
}

fn public_choice(player: PlayerId, id: ObjectId, public_name: Option<&str>) -> PublicZoneChoice {
    PublicZoneChoice {
        player,
        chosen: Some(PublicZoneObject {
            id,
            public_name: public_name.map(str::to_owned),
        }),
        additional_cards: Vec::new(),
    }
}

fn settle_without_choice(runner: &mut GameRunner) {
    assert_eq!(next_sacrifice_choice(runner), None);
}

/// The reported case.
#[test]
fn fatal_grudge_is_cast_from_hand_and_the_opponent_chooses() {
    let mut scenario = scenario(2);
    let memnite = permanent(&mut scenario, P0, "Memnite");
    let bears = permanent(&mut scenario, P1, "Grizzly Bears");
    let ornithopter = permanent(&mut scenario, P1, "Ornithopter");
    let anthem = permanent(&mut scenario, P1, "Glorious Anthem");
    let forest = scenario.add_basic_land(P1, ManaColor::Green);
    let grudge = grudge_in_hand(&mut scenario);
    let mut runner = scenario.build();
    fund(&mut runner, P0, &GRUDGE_MANA);

    assert!(can_cast(&runner, grudge));
    cast_sacrificing(&mut runner, grudge, &[memnite], memnite);
    expect_choice(&mut runner, P1, &[bears, ornithopter]);
    choose(&mut runner, ornithopter);
    settle_without_choice(&mut runner);

    assert_eq!(zone(&runner, ornithopter), Zone::Graveyard);
    for kept in [bears, anthem, forest] {
        assert_eq!(zone(&runner, kept), Zone::Battlefield);
    }
    assert_eq!(hand_size(&runner, P0), 1);
    assert_eq!(hand_size(&runner, P1), 0);
}

/// CR 101.4 + CR 101.4b: every opponent chooses in turn order, knowing the earlier
/// choices, then the permanents leave together. A face-down permanent has no name to
/// show (CR 708.2); Cyber Conversion turned P2's face down.
#[test]
fn fatal_grudge_opponents_choose_in_turn_order_before_any_sacrifice() {
    let mut scenario = scenario(4);
    let memnite = permanent(&mut scenario, P0, "Memnite");
    let p1_bears = permanent(&mut scenario, P1, "Grizzly Bears");
    let p1_ornithopter = permanent(&mut scenario, P1, "Ornithopter");
    let p2_bears = permanent(&mut scenario, P2, "Grizzly Bears");
    let p2_goblin = permanent(&mut scenario, P2, "Raging Goblin");
    let p3_isamaru = permanent(&mut scenario, P3, "Isamaru, Hound of Konda");
    let p3_ornithopter = permanent(&mut scenario, P3, "Ornithopter");
    let p3_anthem = permanent(&mut scenario, P3, "Glorious Anthem");
    let p3_forest = scenario.add_basic_land(P3, ManaColor::Green);
    let conversion = scenario.add_real_card(P0, "Cyber Conversion", Zone::Hand, db());
    let grudge = grudge_in_hand(&mut scenario);
    let mut runner = scenario.build();
    fund(&mut runner, P0, &[ManaType::Blue, ManaType::Blue]);
    runner.cast(conversion).target_object(p2_goblin).resolve();
    assert!(runner.state().objects[&p2_goblin].face_down);
    fund(&mut runner, P0, &GRUDGE_MANA);

    cast_sacrificing(&mut runner, grudge, &[memnite], memnite);
    expect_choice(&mut runner, P1, &[p1_bears, p1_ornithopter]);
    assert_eq!(earlier_choices_shown_to(&runner, P1), []);
    choose(&mut runner, p1_bears);
    expect_choice(&mut runner, P2, &[p2_bears, p2_goblin]);
    let mut earlier = vec![public_choice(P1, p1_bears, Some("Grizzly Bears"))];
    assert_eq!(earlier_choices_shown_to(&runner, P2), earlier);
    choose(&mut runner, p2_goblin);
    expect_choice(&mut runner, P3, &[p3_isamaru, p3_ornithopter]);
    earlier.push(public_choice(P2, p2_goblin, None));
    assert_eq!(earlier_choices_shown_to(&runner, P3), earlier);
    for chosen in [p1_bears, p2_goblin] {
        assert_eq!(zone(&runner, chosen), Zone::Battlefield);
    }
    assert_eq!(hand_size(&runner, P0), 0);
    choose(&mut runner, p3_ornithopter);
    settle_without_choice(&mut runner);

    for sacrificed in [p1_bears, p2_goblin, p3_ornithopter] {
        assert_eq!(zone(&runner, sacrificed), Zone::Graveyard);
    }
    for kept in [p1_ornithopter, p2_bears, p3_isamaru, p3_anthem, p3_forest] {
        assert_eq!(zone(&runner, kept), Zone::Battlefield);
    }
    assert_eq!(hand_size(&runner, P0), 1);
}

/// CR 101.4b: P1's only match is taken without a prompt, and P2 still learns of it.
#[test]
fn fatal_grudge_shows_an_earlier_forced_pick() {
    let mut scenario = scenario(3);
    let memnite = permanent(&mut scenario, P0, "Memnite");
    let p1_bears = permanent(&mut scenario, P1, "Grizzly Bears");
    let p2_bears = permanent(&mut scenario, P2, "Grizzly Bears");
    let p2_goblin = permanent(&mut scenario, P2, "Raging Goblin");
    let grudge = grudge_in_hand(&mut scenario);
    let mut runner = scenario.build();
    fund(&mut runner, P0, &GRUDGE_MANA);

    cast_sacrificing(&mut runner, grudge, &[memnite], memnite);
    expect_choice(&mut runner, P2, &[p2_bears, p2_goblin]);
    assert_eq!(zone(&runner, p1_bears), Zone::Battlefield);
    assert_eq!(
        earlier_choices_shown_to(&runner, P2),
        [public_choice(P1, p1_bears, Some("Grizzly Bears"))]
    );
    choose(&mut runner, p2_goblin);
    settle_without_choice(&mut runner);

    for sacrificed in [p1_bears, p2_goblin] {
        assert_eq!(zone(&runner, sacrificed), Zone::Graveyard);
    }
    assert_eq!(zone(&runner, p2_bears), Zone::Battlefield);
}

#[test]
fn fatal_grudge_takes_the_only_match_or_nothing_and_still_draws() {
    for has_match in [true, false] {
        let mut scenario = scenario(2);
        let memnite = permanent(&mut scenario, P0, "Memnite");
        let bears = has_match.then(|| permanent(&mut scenario, P1, "Grizzly Bears"));
        let anthem = permanent(&mut scenario, P1, "Glorious Anthem");
        let forest = scenario.add_basic_land(P1, ManaColor::Green);
        let grudge = grudge_in_hand(&mut scenario);
        let mut runner = scenario.build();
        fund(&mut runner, P0, &GRUDGE_MANA);

        cast_sacrificing(&mut runner, grudge, &[memnite], memnite);
        settle_without_choice(&mut runner);

        if let Some(bears) = bears {
            assert_eq!(zone(&runner, bears), Zone::Graveyard);
        }
        for kept in [anthem, forest] {
            assert_eq!(zone(&runner, kept), Zone::Battlefield);
        }
        assert_eq!(hand_size(&runner, P0), 1);
    }
}

#[test]
fn fatal_grudge_needs_a_nonland_permanent_to_sacrifice() {
    for has_memnite in [false, true] {
        let mut scenario = scenario(2);
        scenario.add_basic_land(P0, ManaColor::Black);
        scenario.add_basic_land(P0, ManaColor::Red);
        if has_memnite {
            permanent(&mut scenario, P0, "Memnite");
        }
        let grudge = grudge_in_hand(&mut scenario);
        let mut runner = scenario.build();
        fund(&mut runner, P0, &GRUDGE_MANA);
        assert_eq!(can_cast(&runner, grudge), has_memnite);
    }
}

/// Cast and resolve Dragon Fodder; returns its two Goblin tokens.
fn cast_dragon_fodder(runner: &mut GameRunner, fodder: ObjectId) -> Vec<ObjectId> {
    fund(runner, P0, &[ManaType::Red, ManaType::Red]);
    begin_cast(runner, fodder);
    if matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner.act(GameAction::PassPriority).expect("pay the mana");
    }
    settle_without_choice(runner);
    let tokens: Vec<ObjectId> = runner
        .state()
        .objects
        .values()
        .filter(|object| {
            object.is_token && object.controller == P0 && object.zone == Zone::Battlefield
        })
        .map(|object| object.id)
        .collect();
    assert_eq!(tokens.len(), 2);
    tokens
}

/// CR 111.7: the sacrificed token has ceased to exist when the spell resolves.
#[test]
fn fatal_grudge_compares_with_a_sacrificed_token() {
    let mut scenario = scenario(2);
    let bears = permanent(&mut scenario, P1, "Grizzly Bears");
    let fodder = sorcery_in_hand(&mut scenario, "Dragon Fodder", "{1}{R}", DRAGON_FODDER);
    let grudge = grudge_in_hand(&mut scenario);
    let mut runner = scenario.build();
    let tokens = cast_dragon_fodder(&mut runner, fodder);
    fund(&mut runner, P0, &GRUDGE_MANA);

    cast_sacrificing(&mut runner, grudge, &tokens, tokens[0]);
    assert!(!runner.state().objects.contains_key(&tokens[0]));
    settle_without_choice(&mut runner);

    assert_eq!(zone(&runner, bears), Zone::Graveyard);
    assert_eq!(hand_size(&runner, P0), 1);
}

/// CR 608.2h: a crewed Vehicle was an artifact creature when it was sacrificed.
#[test]
fn fatal_grudge_compares_with_a_vehicle_as_it_was_sacrificed() {
    let mut scenario = scenario(2);
    let copter = permanent(&mut scenario, P0, "Smuggler's Copter");
    let isamaru = permanent(&mut scenario, P0, "Isamaru, Hound of Konda");
    let bears = permanent(&mut scenario, P1, "Grizzly Bears");
    let anthem = permanent(&mut scenario, P1, "Glorious Anthem");
    let grudge = grudge_in_hand(&mut scenario);
    let mut runner = scenario.build();
    for creature_ids in [vec![], vec![isamaru]] {
        runner
            .act(GameAction::CrewVehicle {
                vehicle_id: copter,
                creature_ids,
            })
            .expect("crew the Copter");
    }
    settle_without_choice(&mut runner);
    let is_creature = |runner: &GameRunner| {
        runner.state().objects[&copter]
            .card_types
            .core_types
            .contains(&CoreType::Creature)
    };
    assert!(is_creature(&runner));
    fund(&mut runner, P0, &GRUDGE_MANA);

    cast_sacrificing(&mut runner, grudge, &[copter, isamaru], copter);
    assert_eq!(zone(&runner, copter), Zone::Graveyard);
    assert!(!is_creature(&runner));
    settle_without_choice(&mut runner);

    assert_eq!(zone(&runner, bears), Zone::Graveyard);
    assert_eq!(zone(&runner, anthem), Zone::Battlefield);
    assert_eq!(zone(&runner, isamaru), Zone::Battlefield);
}

/// CR 707.10: the copy reads the original's payment, and its opponents are those of
/// the player who controls the copy.
#[test]
fn fatal_grudge_copied_by_an_opponent_reads_the_original_sacrifice() {
    let mut scenario = scenario(2);
    let memnite = permanent(&mut scenario, P0, "Memnite");
    let relic = permanent(&mut scenario, P0, "Darksteel Relic");
    let p0_anthem = permanent(&mut scenario, P0, "Glorious Anthem");
    let bears = permanent(&mut scenario, P1, "Grizzly Bears");
    let ornithopter = permanent(&mut scenario, P1, "Ornithopter");
    let forest = scenario.add_basic_land(P1, ManaColor::Green);
    let reverberate = scenario.add_real_card(P1, "Reverberate", Zone::Hand, db());
    let grudge = grudge_in_hand(&mut scenario);
    let mut runner = scenario.build();
    fund(&mut runner, P0, &GRUDGE_MANA);
    fund(&mut runner, P1, &[ManaType::Red, ManaType::Red]);

    cast_sacrificing(&mut runner, grudge, &[memnite, relic, p0_anthem], memnite);
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    begin_cast(&mut runner, reverberate);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(grudge)],
            })
            .expect("target Fatal Grudge");
    }
    if matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner.act(GameAction::PassPriority).expect("pay the mana");
    }
    assert_eq!(zone(&runner, reverberate), Zone::Stack);

    // The copy resolves first and takes P0's only artifact or creature.
    expect_choice(&mut runner, P1, &[bears, ornithopter]);
    assert_eq!(zone(&runner, relic), Zone::Graveyard);
    assert_eq!((hand_size(&runner, P0), hand_size(&runner, P1)), (0, 1));
    choose(&mut runner, bears);
    settle_without_choice(&mut runner);

    assert_eq!(zone(&runner, bears), Zone::Graveyard);
    assert_eq!(zone(&runner, p0_anthem), Zone::Battlefield);
    for kept in [ornithopter, forest] {
        assert_eq!(zone(&runner, kept), Zone::Battlefield);
    }
    assert_eq!((hand_size(&runner, P0), hand_size(&runner, P1)), (1, 1));
}

/// CR 118.9d: casting it for free with Omniscience still takes the sacrifice.
#[test]
fn fatal_grudge_cast_without_its_mana_cost_still_sacrifices() {
    let mut scenario = scenario(2);
    let memnite = permanent(&mut scenario, P0, "Memnite");
    let omniscience = permanent(&mut scenario, P0, "Omniscience");
    let bears = permanent(&mut scenario, P1, "Grizzly Bears");
    let grudge = grudge_in_hand(&mut scenario);
    let mut runner = scenario.build();

    assert!(can_cast(&runner, grudge));
    cast_sacrificing(&mut runner, grudge, &[memnite, omniscience], memnite);
    settle_without_choice(&mut runner);

    assert_eq!(zone(&runner, bears), Zone::Graveyard);
    assert_eq!(hand_size(&runner, P0), 1);
}

#[test]
fn endemic_plague_compares_with_a_sacrificed_token() {
    let mut scenario = scenario(2);
    let goblin = permanent(&mut scenario, P1, "Raging Goblin");
    let bears = permanent(&mut scenario, P1, "Grizzly Bears");
    let fodder = sorcery_in_hand(&mut scenario, "Dragon Fodder", "{1}{R}", DRAGON_FODDER);
    let plague = sorcery_in_hand(&mut scenario, "Endemic Plague", "{3}{B}", ENDEMIC_PLAGUE);
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types =
        vec!["Goblin".into(), "Berserker".into(), "Bear".into()];
    let tokens = cast_dragon_fodder(&mut runner, fodder);
    fund(&mut runner, P0, &[ManaType::Black; 4]);

    cast_sacrificing(&mut runner, plague, &tokens, tokens[0]);
    assert!(!runner.state().objects.contains_key(&tokens[0]));
    settle_without_choice(&mut runner);

    assert_eq!(zone(&runner, goblin), Zone::Graveyard);
    assert_eq!(zone(&runner, bears), Zone::Battlefield);
}

/// CR 608.2h: Pyre of Heroes compares both the creature type and the mana value (0,
/// CR 202.3a) of a Goblin token that no longer exists when the search happens.
#[test]
fn pyre_of_heroes_searches_with_a_sacrificed_token() {
    let mut scenario = scenario(2);
    let pyre = scenario
        .add_artifact_from_oracle(P0, "Pyre of Heroes", PYRE_OF_HEROES)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}"))
        .id();
    let raging_goblin = scenario.add_real_card(P0, "Raging Goblin", Zone::Library, db());
    // A Goblin with mana value 2, and a mana value 1 creature that is no Goblin.
    let goblin_piker = scenario.add_real_card(P0, "Goblin Piker", Zone::Library, db());
    let llanowar_elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Library, db());
    let fodder = sorcery_in_hand(&mut scenario, "Dragon Fodder", "{1}{R}", DRAGON_FODDER);
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = db().creature_type_vocabulary().to_vec();
    let tokens = cast_dragon_fodder(&mut runner, fodder);
    fund(&mut runner, P0, &[ManaType::Colorless; 2]);

    runner
        .act(GameAction::ActivateAbility {
            source_id: pyre,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Pyre of Heroes");
    let WaitingFor::PayCost {
        player,
        kind: PayCostKind::Sacrifice,
        choices,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "the sacrifice is asked for: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert_same_objects(&choices, &tokens);
    choose(&mut runner, tokens[0]);
    assert!(!runner.state().objects.contains_key(&tokens[0]));
    assert!(runner.state().objects[&pyre].tapped);
    assert_eq!(runner.state().stack.len(), 1);

    for _ in 0..2 {
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    let offered = match runner.state().waiting_for.clone() {
        WaitingFor::SearchChoice { player, cards, .. } => {
            assert_eq!(player, P0);
            cards
        }
        // A search that finds no match asks for nothing.
        WaitingFor::Priority { .. } => vec![],
        other => panic!("unexpected prompt while searching: {other:?}"),
    };
    assert_same_objects(&offered, &[raging_goblin]);
    choose(&mut runner, raging_goblin);
    settle_without_choice(&mut runner);

    assert_eq!(zone(&runner, raging_goblin), Zone::Battlefield);
    for decoy in [goblin_piker, llanowar_elves] {
        assert_eq!(zone(&runner, decoy), Zone::Library);
    }
}

/// CR 205.1a + CR 613.3 + CR 608.2h: Crib Swap's token has changeling, but once
/// Amoeboid Changeling makes it lose all creature types it had none to share when it
/// was sacrificed. Without that activation it was every creature type.
#[test]
fn endemic_plague_compares_with_the_creature_types_at_sacrifice() {
    for loses_types in [true, false] {
        let mut scenario = scenario(2);
        let swapped = permanent(&mut scenario, P0, "Raging Goblin");
        let amoeboid = permanent(&mut scenario, P0, "Amoeboid Changeling");
        let bears = permanent(&mut scenario, P1, "Grizzly Bears");
        let crib_swap = scenario
            .add_spell_to_hand_from_oracle(P0, "Crib Swap", true, CRIB_SWAP)
            .with_mana_cost(parse_mtgjson_mana_cost("{2}{W}"))
            .from_oracle_text_with_keywords(&["Changeling"], CRIB_SWAP)
            .id();
        let plague = sorcery_in_hand(&mut scenario, "Endemic Plague", "{3}{B}", ENDEMIC_PLAGUE);
        let mut runner = scenario.build();
        runner.state_mut().all_creature_types =
            vec!["Goblin".into(), "Shapeshifter".into(), "Bear".into()];
        fund(&mut runner, P0, &[ManaType::White; 3]);
        runner.cast(crib_swap).target_object(swapped).resolve();
        assert_eq!(zone(&runner, swapped), Zone::Exile);
        let token = runner
            .state()
            .objects
            .values()
            .find(|object| object.is_token && object.controller == P0)
            .expect("Crib Swap's token")
            .id;
        if loses_types {
            runner.activate(amoeboid, 1).target_object(token).resolve();
        }
        let sacrificed = &runner.state().objects[&token];
        assert!(sacrificed.has_keyword(&Keyword::Changeling));
        assert_eq!(sacrificed.card_types.subtypes.is_empty(), loses_types);
        fund(&mut runner, P0, &[ManaType::Black; 4]);

        cast_sacrificing(&mut runner, plague, &[amoeboid, token], token);
        assert!(!runner.state().objects.contains_key(&token));
        settle_without_choice(&mut runner);

        assert_eq!(zone(&runner, plague), Zone::Graveyard);
        let expected = if loses_types {
            Zone::Battlefield
        } else {
            Zone::Graveyard
        };
        assert_eq!(zone(&runner, bears), expected, "loses_types: {loses_types}");
    }
}

/// CR 205.2a: kindred is a card type; subtypes and supertypes are not. P1 has one
/// permanent sharing a card type and one sharing only a subtype or supertype.
#[test]
fn fatal_grudge_shares_card_types_only() {
    for (fodder, shares, other) in [
        ("Bitterblossom", "Obsidian Battle-Axe", "Faerie Miscreant"),
        (
            "Isamaru, Hound of Konda",
            "Grizzly Bears",
            "Bident of Thassa",
        ),
    ] {
        let mut scenario = scenario(2);
        let fodder = permanent(&mut scenario, P0, fodder);
        let shares = permanent(&mut scenario, P1, shares);
        let other = permanent(&mut scenario, P1, other);
        let grudge = grudge_in_hand(&mut scenario);
        let mut runner = scenario.build();
        fund(&mut runner, P0, &GRUDGE_MANA);

        cast_sacrificing(&mut runner, grudge, &[fodder], fodder);
        settle_without_choice(&mut runner);

        assert_eq!(zone(&runner, shares), Zone::Graveyard);
        assert_eq!(zone(&runner, other), Zone::Battlefield);
    }
}

/// Anhelo, the Painter gives Fatal Grudge casualty 2. "The sacrificed permanent" is
/// the one its own cost took, for the original and the copy (CR 707.10).
#[test]
fn fatal_grudge_reads_its_own_sacrifice_beside_casualty() {
    let mut scenario = scenario(2);
    let anhelo = permanent(&mut scenario, P0, "Anhelo, the Painter");
    let bears = permanent(&mut scenario, P0, "Grizzly Bears");
    let p0_relic = permanent(&mut scenario, P0, "Darksteel Relic");
    let p1_relic = permanent(&mut scenario, P1, "Darksteel Relic");
    let battle_axe = permanent(&mut scenario, P1, "Obsidian Battle-Axe");
    let goblin = permanent(&mut scenario, P1, "Raging Goblin");
    let grudge = grudge_in_hand(&mut scenario);
    let mut runner = scenario.build();
    fund(&mut runner, P0, &GRUDGE_MANA);

    begin_cast(&mut runner, grudge);
    let mut paid = Vec::new();
    for _ in 0..10 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalCostChoice { origin, .. } => {
                assert_eq!(origin, AdditionalCostOrigin::Casualty);
                runner
                    .act(GameAction::DecideOptionalCost { index: 0 })
                    .expect("accept casualty");
            }
            WaitingFor::PayCost { choices, .. } => {
                let pick = if choices.contains(&p0_relic) {
                    p0_relic
                } else {
                    bears
                };
                paid.push(pick);
                runner
                    .act(GameAction::SelectCards { cards: vec![pick] })
                    .expect("pay a sacrifice");
            }
            WaitingFor::ManaPayment { .. } => {
                runner.act(GameAction::PassPriority).expect("pay the mana");
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected prompt while casting: {other:?}"),
        }
    }
    assert_same_objects(&paid, &[bears, p0_relic]);
    for sacrificed in [bears, p0_relic] {
        assert_eq!(zone(&runner, sacrificed), Zone::Graveyard);
    }

    // The casualty trigger resolves and leaves the copy above the original.
    let spells_on_stack = |runner: &GameRunner| {
        runner
            .state()
            .stack
            .iter()
            .filter(|entry| matches!(entry.kind, StackEntryKind::Spell { .. }))
            .count()
    };
    assert_eq!(spells_on_stack(&runner), 1);
    for _ in 0..2 {
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert_eq!(spells_on_stack(&runner), 2);

    expect_choice(&mut runner, P1, &[p1_relic, battle_axe]);
    choose(&mut runner, p1_relic);
    settle_without_choice(&mut runner);

    for sacrificed in [p1_relic, battle_axe] {
        assert_eq!(zone(&runner, sacrificed), Zone::Graveyard);
    }
    for kept in [goblin, anhelo] {
        assert_eq!(zone(&runner, kept), Zone::Battlefield);
    }
    assert_eq!(hand_size(&runner, P0), 2);
}
