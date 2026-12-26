//! CR 603.2d: a trigger doubler decides how many times an ability triggers for
//! one event; the ability's own limits then decide which of those firings it
//! admits.
//!
//! * An explicit firing cap ("This ability triggers only twice each turn",
//!   Nadu, Winged Wisdom) counts every firing, including the additional ones a
//!   doubler adds: the cap is spent by the doubled firings and later events
//!   that turn trigger nothing.
//! * A first-event qualifier ("for the first time each turn", Whiskervale
//!   Forerunner) decides whether an event qualifies, not how many times it
//!   triggers: a doubled qualifying event triggers twice, and later events that
//!   turn trigger nothing.
//! * A look-back control-change trigger (Khârn the Betrayer, CR 603.10d) counts
//!   every doubler latched with it, one additional firing each.
//!
//! The cards whose abilities are under test are loaded from the printed card
//! data; the library cards they reveal or draw are staged. Roaming Throne is
//! cast for its printed {4}, and its creature type is chosen at its prompt.

use engine::database::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ChoiceType, ChosenAttribute, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const ROAMING_THRONE: &str = "Roaming Throne";

fn mana(kind: ManaType, count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect()
}

fn db() -> &'static CardDatabase {
    shared_card_db().expect("the printed card data is required")
}

fn add_printed(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(player, name, zone, db())
}

/// CR 205.3m: the game's creature types, as game setup installs them, so the
/// Throne's prompt offers every type.
fn build(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = db().creature_type_vocabulary().to_vec();
    runner
}

fn pool_total(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].mana_pool.total()
}

/// The triggered abilities from `source` waiting on the stack.
fn stack_triggers_from(runner: &GameRunner, source: ObjectId) -> usize {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| {
            entry.source_id == source
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        })
        .count()
}

/// CR 601.2h + CR 614.12a: P0 casts the printed Roaming Throne ({4}) from hand
/// and names `chosen` at its as-enters prompt. Returns once the Throne is on
/// the battlefield and P0 holds priority on an empty stack.
fn cast_printed_throne_naming(runner: &mut GameRunner, throne: ObjectId, chosen: &str) {
    let pool_before = pool_total(runner, P0);
    let card_id = runner.state().objects[&throne].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: throne,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 casts the printed Roaming Throne");
    let mut answered = false;
    for _ in 0..24 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ManaPayment { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("the Throne's mana payment is accepted");
            }
            WaitingFor::NamedChoice {
                player,
                choice_type: ChoiceType::CreatureType { .. },
                ..
            } => {
                assert_eq!(player, P0, "the Throne's controller names the type");
                runner
                    .act(GameAction::ChooseOption {
                        choice: chosen.to_string(),
                    })
                    .expect("the creature-type choice is accepted");
                answered = true;
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority is accepted");
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected prompt while casting Roaming Throne: {other:?}"),
        }
    }
    assert!(
        answered,
        "Roaming Throne asks for a creature type as it enters"
    );
    assert_eq!(
        pool_before - pool_total(runner, P0),
        4,
        "the printed Throne costs {{4}}"
    );
    let throne_object = &runner.state().objects[&throne];
    assert_eq!(throne_object.zone, Zone::Battlefield, "the Throne resolved");
    assert!(
        throne_object.chosen_attributes.iter().any(
            |attribute| matches!(attribute, ChosenAttribute::CreatureType(name) if name == chosen)
        ),
        "the Throne names {chosen}"
    );
    assert!(runner.state().stack.is_empty(), "the stack is settled");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "P0 holds priority after the Throne resolves, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 602.2b + CR 601.2c + CR 603.3: P0 activates Equip {1} of `equipment`
/// targeting `target` and pays for it, stopping at priority with the ability on
/// the stack below any triggers its targeting caused.
fn announce_equip(runner: &mut GameRunner, equipment: ObjectId, target: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: equipment,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 activates Equip");
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(target)),
                    })
                    .expect("Equip targets the creature");
            }
            WaitingFor::ManaPayment { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("Equip's mana payment is accepted");
            }
            WaitingFor::Priority { .. } => return,
            other => panic!("unexpected prompt while announcing Equip: {other:?}"),
        }
    }
    panic!("Equip never reached the stack");
}

fn battlefield_lands(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .battlefield
        .iter()
        .filter(|id| {
            let object = &runner.state().objects[id];
            object.controller == player && object.card_types.core_types.contains(&CoreType::Land)
        })
        .count()
}

/// CR 603.2d: Nadu's granted ability on Nadu (a Bird) triggers twice for the
/// first Equip under a Throne naming Bird, which spends "This ability triggers
/// only twice each turn"; the second Equip that turn triggers nothing.
#[test]
fn roaming_throne_doublings_spend_nadus_twice_each_turn_cap() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Colorless, 6));
    // Library top after setup: Forest, Island, Grizzly Bears, Plains.
    scenario.add_land_to_library_top(P0, "Plains");
    scenario.add_creature_to_library_top(P0, "Grizzly Bears", 2, 2);
    scenario.add_land_to_library_top(P0, "Island");
    scenario.add_land_to_library_top(P0, "Forest");
    let nadu = add_printed(&mut scenario, P0, "Nadu, Winged Wisdom", Zone::Battlefield);
    let boots = add_printed(&mut scenario, P0, "Lavaspur Boots", Zone::Battlefield);
    let throne = add_printed(&mut scenario, P0, ROAMING_THRONE, Zone::Hand);
    let mut runner = build(scenario);

    cast_printed_throne_naming(&mut runner, throne, "Bird");

    announce_equip(&mut runner, boots, nadu);
    assert_eq!(
        stack_triggers_from(&runner, nadu),
        2,
        "the first Equip triggers Nadu's granted ability twice"
    );
    runner.advance_until_stack_empty();
    assert_eq!(
        battlefield_lands(&runner, P0),
        2,
        "both firings revealed a land and put it onto the battlefield"
    );

    announce_equip(&mut runner, boots, nadu);
    assert_eq!(
        stack_triggers_from(&runner, nadu),
        0,
        "the cap is spent: the second Equip triggers nothing"
    );
    runner.advance_until_stack_empty();
    let library_top = runner.state().players[P0.0 as usize].library[0];
    assert_eq!(
        runner.state().objects[&library_top].name,
        "Grizzly Bears",
        "no further reveal: Grizzly Bears stays on top"
    );
    assert_eq!(battlefield_lands(&runner, P0), 2);
}

/// CR 603.2d: Whiskervale Forerunner's valiant ability ("for the first time
/// each turn") triggers twice for the first Equip under a Throne naming Mouse:
/// both firings belong to the one qualifying event. The second Equip that turn
/// is not a first-time event and triggers nothing.
#[test]
fn roaming_throne_doubles_a_first_time_each_turn_trigger() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Colorless, 6));
    for name in ["Plains", "Island", "Swamp", "Mountain", "Forest"] {
        scenario.add_land_to_library_top(P0, name);
    }
    let forerunner = add_printed(
        &mut scenario,
        P0,
        "Whiskervale Forerunner",
        Zone::Battlefield,
    );
    let boots = add_printed(&mut scenario, P0, "Lavaspur Boots", Zone::Battlefield);
    let throne = add_printed(&mut scenario, P0, ROAMING_THRONE, Zone::Hand);
    let mut runner = build(scenario);

    cast_printed_throne_naming(&mut runner, throne, "Mouse");

    announce_equip(&mut runner, boots, forerunner);
    assert_eq!(
        stack_triggers_from(&runner, forerunner),
        2,
        "the first targeting this turn triggers valiant twice"
    );
    // The library holds no creature card: each firing looks at five lands,
    // reveals nothing, and puts the five on the bottom.
    let mut looks = 0;
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DigChoice {
                player,
                selectable_cards,
                ..
            } => {
                assert_eq!(player, P0);
                assert!(selectable_cards.is_empty(), "no creature card to reveal");
                runner
                    .act(GameAction::SelectCards { cards: vec![] })
                    .expect("revealing nothing is accepted");
                looks += 1;
            }
            WaitingFor::EffectZoneChoice { cards, count, .. } => {
                runner
                    .act(GameAction::SelectCards {
                        cards: cards.into_iter().take(count).collect(),
                    })
                    .expect("ordering the rest on the bottom is accepted");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority is accepted");
            }
            _ => break,
        }
    }
    assert_eq!(looks, 2, "each valiant firing resolves its look");
    assert!(
        runner.state().stack.is_empty(),
        "both valiant firings resolved"
    );

    announce_equip(&mut runner, boots, forerunner);
    assert_eq!(
        stack_triggers_from(&runner, forerunner),
        0,
        "a later targeting this turn is not the first: valiant does not trigger"
    );
}

/// CR 603.10d + CR 603.2d: P1's Act of Treason takes Khârn the Betrayer (an
/// Astartes) from P0, who controls two Thrones naming Astartes. Khârn's
/// look-back "When you lose control" ability triggers three times, once plus
/// once per latched Throne, and P0 draws six.
#[test]
fn each_latched_roaming_throne_adds_a_control_change_firing() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Colorless, 8));
    scenario.with_mana_pool(
        P1,
        [mana(ManaType::Red, 1), mana(ManaType::Colorless, 2)].concat(),
    );
    scenario.with_library_top(
        P0,
        &[
            "Card A", "Card B", "Card C", "Card D", "Card E", "Card F", "Card G",
        ],
    );
    let kharn = add_printed(&mut scenario, P0, "Khârn the Betrayer", Zone::Battlefield);
    let first_throne = add_printed(&mut scenario, P0, ROAMING_THRONE, Zone::Hand);
    let second_throne = add_printed(&mut scenario, P0, ROAMING_THRONE, Zone::Hand);
    let treason = add_printed(&mut scenario, P1, "Act of Treason", Zone::Hand);
    let mut runner = build(scenario);

    cast_printed_throne_naming(&mut runner, first_throne, "Astartes");
    cast_printed_throne_naming(&mut runner, second_throne, "Astartes");

    // CR 307.1: Act of Treason is a sorcery, cast in P1's main phase.
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    let hand_before = runner.state().players[P0.0 as usize].hand.len();

    runner.cast(treason).target_object(kharn).commit();
    for _ in 0..8 {
        if runner.state().stack.iter().all(|entry| entry.id != treason) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority is accepted");
    }
    assert_eq!(
        runner.state().objects[&kharn].controller,
        P1,
        "REACH: P1 controls Khârn"
    );
    assert_eq!(
        stack_triggers_from(&runner, kharn),
        3,
        "Khârn's ability triggers once plus once per latched Throne"
    );

    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().players[P0.0 as usize].hand.len() - hand_before,
        6,
        "three firings of \"draw two cards\""
    );
}
