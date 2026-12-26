//! Full output from one any-one-color activation through public payment.
//! CR 106.3 + CR 106.4: produce the instructed amount and retain unspent units.
//! CR 107.4b: remaining units may pay generic costs; CR 106.6 preserves restrictions.

use engine::ai_support::{legal_actions, legal_actions_full};
use engine::game::casting::activated_ability_definitions;
use engine::game::game_object::{AttachTarget, ObjectIncarnationRefExt};
use engine::game::layers::evaluate_layers;
use engine::game::mana_payment::{
    can_pay_for_spell, compute_phyrexian_shards, pay_cost_with_demand_and_choices, pay_from_pool,
};
use engine::game::mana_sources::{
    activatable_land_mana_options, activatable_mana_options, activatable_mana_source_selections,
};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{
    AbilityCost, ActivationManaPaymentRestriction, ActivationRestriction, ChosenAttribute, Effect,
    ManaProduction, ManaSpendPermission,
};
use engine::types::actions::GameAction;
use engine::types::card_type::Supertype;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    CastPaymentMode, ManaChoice, ManaChoicePrompt, PayCostKind, ShardChoice, ShardOptions,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{
    parse_mtgjson_mana_cost, ActivationManaColorConstraint, CostPermissionContext,
    CouldProduceMeasure, LifePaymentColors, ManaColor, ManaCost, ManaPipId, ManaPool,
    ManaRestriction, ManaSourceOutput, ManaSourceQuantity, ManaSupertype, ManaType, ManaUnit,
    PaymentContext, SpellMeta,
};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const LOTUS: &str = "{T}: Add three mana of any one color.";
const LUTE: &str = "Lands you control have \"{T}: Add two mana of any one color. Spend this mana only to cast instant and sorcery spells.\"\n{T}: Draw a card. Activate only if you have seven or more cards in your hand.";
const GOLDSPAN: &str = "Flying, haste\nWhenever this creature attacks or becomes the target of a spell, create a Treasure token.\nTreasures you control have \"{T}, Sacrifice this artifact: Add two mana of any one color.\"";
const ASTRAL: &str = "This artifact enters with X charge counters on it.\n{T}: Choose a color. Add one mana of that color for each charge counter on this artifact.";
const NYX: &str = "Nyx Lotus enters tapped.\n{T}: Choose a color. Add an amount of mana of that color equal to your devotion to that color. (Your devotion to a color is the number of mana symbols of that color in the mana costs of permanents you control.)";
const BAKU: &str = "Whenever you cast a Spirit or Arcane spell, you may put a ki counter on this creature.\n{1}, Remove X ki counters from this creature: Add X mana of any one color.";
const CHARM: &str = "Choose one —\n• Counter target spell.\n• Target player draws two cards.\n• Gain control of target nonland permanent with mana value 1 or less.";
const MIND_STONE: &str = "{T}: Add {C}.\n{1}, {T}, Sacrifice this artifact: Draw a card.";
const KING: &str = "({2/W} can be paid with any two mana or with {W}. This card's mana value is 10.)\nOther Scarecrow creatures you control get +1/+1.\nWhenever another Scarecrow you control enters, destroy target permanent.";
const SPATIAL: &str =
    "({C} represents colorless mana.)\nTarget creature gets +3/-3 until end of turn.";
const LOTUS_FIELD: &str = "Hexproof\nThis land enters tapped.\nWhen this land enters, sacrifice two lands.\n{T}: Add three mana of any one color.";
const WILD_GROWTH: &str = "Enchant land\nWhenever enchanted land is tapped for mana, its controller adds an additional {G}.";
const OVERGROWTH: &str = "Enchant land\nWhenever enchanted land is tapped for mana, its controller adds an additional {G}{G}.";
const MAZE: &str = "{T}: Untap target attacking creature. Prevent all combat damage that would be dealt to and dealt by that creature this turn.";
const UNTAIDAKE: &str = "Untaidake enters tapped.\n{T}, Pay 2 life: Add {C}{C}. Spend this mana only to cast legendary spells.";
const FERTILE_GROUND: &str = "Enchant land\nWhenever enchanted land is tapped for mana, its controller adds an additional one mana of any color.";
const OWL: &str = "Flying\nRimefeather Owl's power and toughness are each equal to the number of snow permanents on the battlefield.\n{1}{S}: Put an ice counter on target permanent.\nPermanents with ice counters on them are snow.";
const WOWZER: &str = "Whenever Wowzer, the Aspirational attacks, if you have an {E}, control a Blood, a Clue, a Food, a Map, a Powerstone, and a Treasure, are the monarch, and have the city's blessing and the initiative, you win the game.";
const RAPTOR: &str = "Flying\n{S}{S}: This creature gains shroud until end of turn. ({S} can be paid with one mana from a snow source. A creature with shroud can't be the target of spells or abilities.)";
const NYKTHOS: &str = "{T}: Add {C}.\n{2}, {T}: Choose a color. Add an amount of mana of that color equal to your devotion to that color. (Your devotion to a color is the number of mana symbols of that color in the mana costs of permanents you control.)";
const SPIRAL: &str = "Draw a card. You may put a land card from your hand onto the battlefield.";
const QUARRY: &str = "{T}: Add {C}.\n{T}, Sacrifice a creature: Add one mana of any color.\n{X}{2}, {T}, Sacrifice a Desert: Exile target creature card with mana value X from your graveyard. Create a token that's a copy of it, except it's a 4/4 black Zombie. Activate only as a sorcery.";
const BASAL_THRULL: &str = "{T}, Sacrifice this creature: Add {B}{B}.";
const REST_IN_PEACE: &str = "When this enchantment enters, exile all graveyards.\nIf a card or token would be put into a graveyard from anywhere, exile it instead.";
const LEYLINE_VOID: &str = "If this card is in your opening hand, you may begin the game with it on the battlefield.\nIf a card would be put into an opponent's graveyard from anywhere, exile it instead.";
const EXPERIMENT_FIVE: &str = "{1}{Z}: Put a +1/+2 counter on Experiment Five. ({Z} is paid with one mana from any source that could produce two or more colors of mana.)";

const HEARTBEAT: &str = "Whenever a player taps a land for mana, that player adds one mana of any type that land produced.";
const DICTATE: &str = "Flash\nWhenever a player taps a land for mana, that player adds one mana of any type that land produced.";
const ASTROLABE: &str = "({S} can be paid with one mana from a snow source.)\nWhen this artifact enters, draw a card.\n{1}, {T}: Add one mana of any color.";
const CHAMBER: &str = "This land enters tapped.\nWhen this land enters, return a land you control to its owner's hand.\n{T}: Add {G}{U}.";
const EMERALD_CHARM: &str = "Choose one —\n• Untap target permanent.\n• Destroy target non-Aura enchantment.\n• Target creature loses flying until end of turn.";

fn snow_mana_echo_initial_metadata(r: &mut GameRunner, owl: ObjectId, basics: &[ObjectId]) {
    let object = r.state_mut().objects.get_mut(&owl).unwrap();
    object.set_copiable_base_power(None);
    object.set_copiable_base_toughness(None);
    for id in basics {
        let object = r.state_mut().objects.get_mut(id).unwrap();
        object.card_types.supertypes.push(Supertype::Basic);
        object.base_card_types.supertypes.push(Supertype::Basic);
    }
}

fn snow_mana_echo_fixture(
    name: &str,
    text: &str,
    cost: &str,
    controller: engine::types::player::PlayerId,
    mixed: bool,
    snow_echo: bool,
) -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let mut s = board();
    let owl = owl(&mut s);
    let echo = s
        .add_enchantment_from_oracle(controller, name, text)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id();
    let island = s
        .add_land_from_oracle(P0, "Snow-Covered Island", "({T}: Add {U}.)")
        .as_snow()
        .with_subtypes(vec!["Island"])
        .id();
    let land = if mixed {
        s.add_land_from_oracle(P0, "Simic Growth Chamber", CHAMBER)
            .id()
    } else {
        s.add_land_from_oracle(P0, "Forest", "({T}: Add {G}.)")
            .with_subtypes(vec!["Forest"])
            .id()
    };
    let astrolabe = s
        .add_artifact_to_hand_from_oracle(P0, "Arcum's Astrolabe", ASTROLABE)
        .as_snow()
        .with_mana_cost(parse_mtgjson_mana_cost("{S}"))
        .id();
    let charm = spell(&mut s, "Emerald Charm", true, EMERALD_CHARM, "{G}");
    let mut r = s.build();
    // Initial fixture metadata: Owl is printed */*, with its full real CDA;
    // Chamber is an established permanent after its entry/bounce work.
    let basics = [island, land];
    snow_mana_echo_initial_metadata(&mut r, owl, &basics[..if mixed { 1 } else { 2 }]);
    r.state_mut().objects.get_mut(&land).unwrap().tapped = false;
    evaluate_layers(r.state_mut());
    assert_eq!(r.state().objects[&owl].power(Reader::Outside), Some(2));
    assert!(!r.state().objects[&echo]
        .card_types
        .supertypes
        .contains(&Supertype::Snow));
    let floated = float_land(&mut r, island, ManaType::Blue);
    assert_eq!(production_count(&floated, island, ManaType::Blue), 1);
    assert_eq!(production_count(&floated, echo, ManaType::Blue), 1);
    let units: Vec<_> = r.state().players[0].mana_pool.units().collect();
    assert_eq!(units.len(), 2);
    assert_eq!(
        units
            .iter()
            .filter(|unit| unit.source_id == island && unit.supertype == Some(ManaSupertype::Snow))
            .count(),
        1
    );
    assert_eq!(
        units
            .iter()
            .filter(|unit| unit.source_id == echo && unit.supertype.is_none())
            .count(),
        1
    );
    // CR 107.4h: the base Snow U pays S and the ordinary echo U pays 1.
    r.activate(owl, 0)
        .target_object(if snow_echo { echo } else { owl })
        .resolve();
    let target = if snow_echo { echo } else { owl };
    assert_eq!(
        r.state().objects[&target]
            .counters(Reader::Outside)
            .get(&CounterType::Generic("ice".into())),
        Some(&1)
    );
    // CR 205.4g: only the real ice-counter effect changes the enchantment.
    assert_eq!(
        r.state().objects[&echo]
            .card_types
            .supertypes
            .contains(&Supertype::Snow),
        snow_echo
    );
    assert!(r.state().objects[&island].tapped);
    assert!(!r.state().objects[&land].tapped);
    assert!(!r.state().objects[&land]
        .card_types
        .supertypes
        .contains(&Supertype::Snow));
    assert!(activatable_land_mana_options(r.state(), land, P0)
        .iter()
        .any(|row| row.object_id == land && row.mana_type == ManaType::Green));
    assert!(activatable_mana_source_selections(r.state(), P0)
        .iter()
        .all(|selection| selection.source.object_id == land));
    assert_complete(&r, 0);
    (r, echo, land, astrolabe, charm)
}

fn snow_mana_echo_assert_paid(r: &GameRunner, echo: ObjectId, astrolabe: ObjectId) {
    // CR 106.3 + CR 107.4h: the exact spent pip came from the Snow
    // enchantment, not the ordinary land or the already spent Snow Island.
    assert_eq!(r.state().objects[&astrolabe].mana_spent_to_cast_amount, 1);
    let snapshots = &r.state().objects[&astrolabe].mana_spent_source_snapshots;
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].source_id, echo);
    let spent: Vec<_> = r
        .state()
        .resolved_rules_journal
        .spent_mana()
        .iter()
        .filter(|spent| {
            spent.unit.source_id == echo && spent.unit.supertype == Some(ManaSupertype::Snow)
        })
        .collect();
    assert_eq!(spent.len(), 1);
    assert!(r
        .state()
        .resolved_rules_journal
        .produced_mana()
        .iter()
        .any(|produced| produced.unit.pip_id == spent[0].unit.pip_id
            && produced.unit.source_id == echo
            && produced.unit.supertype == Some(ManaSupertype::Snow)));
}

fn snow_mana_echo_auto(name: &str, text: &str, cost: &str) {
    for controller in [P0, P1] {
        let (mut r, echo, forest, astrolabe, _) =
            snow_mana_echo_fixture(name, text, cost, controller, false, true);
        let paid = r.cast(astrolabe).commit();
        assert_eq!(production_count(paid.events(), forest, ManaType::Green), 1);
        assert_eq!(production_count(paid.events(), echo, ManaType::Green), 1);
        assert_eq!(paid.state().objects[&astrolabe].zone, Zone::Stack);
        paid.resolve().assert_hand_drawn(P0, 1);
        assert_eq!(r.state().objects[&astrolabe].zone, Zone::Battlefield);
        assert!(r.state().objects[&forest].tapped);
        snow_mana_echo_assert_paid(&r, echo, astrolabe);
        assert_complete(&r, 1);
        assert!(r.state().players[0]
            .mana_pool
            .units()
            .all(|unit| unit.source_id == forest
                && unit.color == ManaType::Green
                && unit.supertype.is_none()));
    }
}

#[test]
fn snow_mana_echo_heartbeat_pays_printed_astrolabe() {
    snow_mana_echo_auto("Heartbeat of Spring", HEARTBEAT, "{2}{G}");
}

#[test]
fn snow_mana_echo_dictate_pays_printed_astrolabe() {
    snow_mana_echo_auto("Dictate of Karametra", DICTATE, "{3}{G}{G}");
}

#[test]
fn snow_mana_echo_nonsnow_bonus_cannot_pay_printed_astrolabe() {
    for (name, text, cost) in [
        ("Heartbeat of Spring", HEARTBEAT, "{2}{G}"),
        ("Dictate of Karametra", DICTATE, "{3}{G}{G}"),
    ] {
        let (mut r, echo, forest, astrolabe, _) =
            snow_mana_echo_fixture(name, text, cost, P0, false, false);
        let events = float_land(&mut r, forest, ManaType::Green);
        assert_eq!(production_count(&events, forest, ManaType::Green), 1);
        assert_eq!(production_count(&events, echo, ManaType::Green), 1);
        assert_eq!(r.state().players[0].mana_pool.total(), 2);
        assert!(r.state().players[0]
            .mana_pool
            .units()
            .all(|unit| unit.supertype.is_none()));
        // CR 107.4h: real ordinary bonus mana is present but cannot pay S.
        assert!(r.cast(astrolabe).try_resolve().is_err());
        assert_eq!(r.state().objects[&astrolabe].zone, Zone::Hand);
        assert_complete(&r, 2);
    }
}

#[test]
fn snow_mana_echo_selected_mixed_output_pays_once_in_fresh_journal_clone() {
    for (name, text, cost) in [
        ("Heartbeat of Spring", HEARTBEAT, "{2}{G}"),
        ("Dictate of Karametra", DICTATE, "{3}{G}{G}"),
    ] {
        let (r, echo, chamber, astrolabe, _) =
            snow_mana_echo_fixture(name, text, cost, P0, true, true);
        // A disposable caller-owned state need not retain any earlier journal.
        // Fresh production must establish all provenance it needs itself.
        let mut cloned = r.state().clone();
        cloned.resolved_rules_journal = Default::default();
        let mut r = GameRunner::from_state(cloned);
        let paid = r.cast(astrolabe).commit();
        assert_eq!(paid.state().objects[&astrolabe].zone, Zone::Stack);
        assert_eq!(production_count(paid.events(), chamber, ManaType::Green), 1);
        assert_eq!(production_count(paid.events(), chamber, ManaType::Blue), 1);
        assert_eq!(
            production_count(paid.events(), echo, ManaType::Green)
                + production_count(paid.events(), echo, ManaType::Blue),
            1
        );
        assert!(matches!(
            paid.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        paid.resolve().assert_hand_drawn(P0, 1);
        snow_mana_echo_assert_paid(&r, echo, astrolabe);
        assert_complete(&r, 2);
        assert!(r.state().players[0]
            .mana_pool
            .units()
            .all(|unit| unit.source_id == chamber && unit.supertype.is_none()));
    }
}

#[test]
fn snow_mana_echo_unselected_mixed_output_prompts_and_repeated_source_resolves_once() {
    for chosen in [ManaType::Green, ManaType::Blue] {
        let (mut r, echo, chamber, astrolabe, charm) =
            snow_mana_echo_fixture("Heartbeat of Spring", HEARTBEAT, "{2}{G}", P1, true, true);
        for round in 0..2 {
            let index = r.state().objects[&chamber]
                .abilities
                .iter()
                .position(|ability| matches!(&*ability.effect, Effect::Mana { .. }))
                .unwrap();
            let tap = r
                .act(GameAction::ActivateAbility {
                    source_id: chamber,
                    ability_index: index,
                    payment_mode: CastPaymentMode::Auto,
                })
                .unwrap();
            assert_eq!(production_count(&tap.events, chamber, ManaType::Green), 1);
            assert_eq!(production_count(&tap.events, chamber, ManaType::Blue), 1);
            assert_eq!(production_count(&tap.events, echo, chosen), 0);
            let WaitingFor::ChooseManaColor {
                player,
                choice: ManaChoicePrompt::SingleColor { options },
                ..
            } = &r.state().waiting_for
            else {
                panic!("the unselected mixed echo must owe its real type choice");
            };
            assert_eq!(*player, P0);
            assert_eq!(options.len(), 2);
            assert!(options.contains(&ManaType::Green) && options.contains(&ManaType::Blue));
            let saved = serde_json::to_string(r.state()).unwrap();
            r = GameRunner::from_state(serde_json::from_str(&saved).unwrap());
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::ChooseManaColor { player: P0, .. }
            ));
            let answered = r
                .act(GameAction::ChooseManaColor {
                    choice: ManaChoice::SingleColor(chosen),
                    count: 1,
                })
                .unwrap();
            assert_eq!(production_count(&answered.events, echo, chosen), 1);
            assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
            assert!(r.state().stack.is_empty());
            if round == 0 {
                r.cast(astrolabe).resolve().assert_hand_drawn(P0, 1);
                snow_mana_echo_assert_paid(&r, echo, astrolabe);
                assert_complete(&r, 2);
                r.cast(charm).modes(&[0]).target_object(chamber).resolve();
                assert!(!r.state().objects[&chamber].tapped);
                assert_complete(&r, 1);
            } else {
                assert_complete(&r, 4);
                assert_eq!(
                    r.state().players[0]
                        .mana_pool
                        .units()
                        .filter(|unit| unit.source_id == echo
                            && unit.color == chosen
                            && unit.supertype == Some(ManaSupertype::Snow))
                        .count(),
                    1
                );
            }
        }
    }
}

#[test]
fn snow_mana_echo_zero_output_cannot_supply_a_snow_bonus() {
    let mut s = board();
    let owl = owl(&mut s);
    let echo = s
        .add_enchantment_from_oracle(P0, "Heartbeat of Spring", HEARTBEAT)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{G}"))
        .id();
    let island = s
        .add_land_from_oracle(P0, "Snow-Covered Island", "({T}: Add {U}.)")
        .as_snow()
        .with_subtypes(vec!["Island"])
        .id();
    let academy = s
        .add_land_from_oracle(
            P0,
            "Tolarian Academy",
            "{T}: Add {U} for each artifact you control.",
        )
        .as_legendary()
        .id();
    let astrolabe = s
        .add_artifact_to_hand_from_oracle(P0, "Arcum's Astrolabe", ASTROLABE)
        .as_snow()
        .with_mana_cost(parse_mtgjson_mana_cost("{S}"))
        .id();
    let mut r = s.build();
    snow_mana_echo_initial_metadata(&mut r, owl, &[island]);
    evaluate_layers(r.state_mut());
    let setup = float_land(&mut r, island, ManaType::Blue);
    assert_eq!(production_count(&setup, echo, ManaType::Blue), 1);
    assert_eq!(r.state().players[0].mana_pool.total(), 2);
    r.activate(owl, 0).target_object(echo).resolve();
    assert!(r.state().objects[&echo]
        .card_types
        .supertypes
        .contains(&Supertype::Snow));
    assert_complete(&r, 0);
    assert!(r.cast(astrolabe).try_resolve().is_err());
    assert!(!r.state().objects[&academy].tapped);
    let activated = r
        .act(GameAction::ActivateAbility {
            source_id: academy,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("zero output does not prohibit the printed tap activation");
    assert!(r.state().objects[&academy].tapped);
    assert!(activated.events.iter().any(|event| matches!(event,
        engine::types::events::GameEvent::AbilityActivated { source_id, .. } if *source_id == academy)));
    // CR 106.12a: zero base mana cannot earn even a Snow echo unit.
    assert_eq!(
        production_count(&activated.events, academy, ManaType::Blue),
        0
    );
    assert_eq!(production_count(&activated.events, echo, ManaType::Blue), 0);
    assert_eq!(r.state().objects[&astrolabe].zone, Zone::Hand);
    assert_complete(&r, 0);
}

#[test]
fn snow_mana_echo_nonland_kinnan_keeps_its_own_producer() {
    snow_mana_echo_kinnan(false);
    snow_mana_echo_kinnan(true);
}

#[test]
fn selected_fixed_mixed_gyre_engineer_kinnan_echo_keeps_delney_additional_occurrence() {
    const GYRE: &str = "{T}: Add {G}{U}.";
    const KINNAN: &str = "Whenever you tap a nonland permanent for mana, add one mana of any type that permanent produced.\n{5}{G}{U}: Look at the top five cards of your library. You may put a non-Human creature card from among them onto the battlefield. Put the rest on the bottom of your library in a random order.";
    const DELNEY: &str = "Creatures you control with power 2 or less can't be blocked by creatures with power 3 or greater.\nIf a triggered ability of a creature you control with power 2 or less triggers, that ability triggers an additional time.";
    let mut s = board();
    let engineer = s
        .add_creature_from_oracle(P0, "Gyre Engineer", 1, 1, GYRE)
        .with_subtypes(vec!["Vedalken", "Wizard"])
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}{U}"))
        .id();
    let kinnan = s
        .add_creature_from_oracle(P0, "Kinnan, Bonder Prodigy", 2, 2, KINNAN)
        .as_legendary()
        .with_subtypes(vec!["Human", "Druid"])
        .with_mana_cost(parse_mtgjson_mana_cost("{G}{U}"))
        .id();
    let delney = s
        .add_creature_from_oracle(P0, "Delney, Streetwise Lookout", 2, 2, DELNEY)
        .as_legendary()
        .with_subtypes(vec!["Human", "Scout"])
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{W}"))
        .id();
    let mut r = s.build();
    evaluate_layers(r.state_mut());
    // CR 302.6: this pre-existing, untapped creature can pay its tap cost.
    assert!(!r.state().objects[&engineer].summoning_sick);
    assert!(!r.state().objects[&engineer].tapped);
    assert_eq!(r.state().objects[&kinnan].power(Reader::Outside), Some(2));
    assert!(r.state().players[0].mana_pool.is_empty());
    assert!(r.state().resolved_rules_journal.produced_mana().is_empty());
    let selection = activatable_mana_source_selections(r.state(), P0)
        .into_iter()
        .find(|selection| {
            selection.source.object_id == engineer
                && matches!(selection.output, ManaSourceOutput::Concrete(_))
                && selection.taps_for_mana.len() == 1
                && selection.taps_for_mana[0].source.object_id == kinnan
                && selection.taps_for_mana[0].production_override
                    == engine::types::game_state::ProductionOverride::SingleColor(ManaType::Green)
        })
        .expect("the real provider offers Gyre Engineer with Kinnan's selected green echo");
    let mut events = r
        .act(GameAction::ActivateManaSource { selection })
        .expect("the offered pre-existing Gyre Engineer must activate")
        .events;
    assert!(r.state().objects[&engineer].tapped);
    // CR 106.3 + CR 605.3b: fixed GU resolves without a base-production prompt.
    assert_eq!(production_count(&events, engineer, ManaType::Green), 1);
    assert_eq!(production_count(&events, engineer, ManaType::Blue), 1);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event,
                engine::types::events::GameEvent::AbilityActivated { source_id, .. }
                    if *source_id == engineer
            ))
            .count(),
        1
    );
    let produced = r.state().resolved_rules_journal.produced_mana();
    assert_eq!(produced.len(), 3);
    assert_eq!(
        produced
            .iter()
            .filter(|record| record.unit.source_id == kinnan && record.unit.color == ManaType::Green)
            .count(),
        1
    );
    assert_eq!(r.state().players[0].mana_pool.total(), 3);
    // CR 603.2d + CR 605.4a: only the original settles with the selected G;
    // Delney's additional occurrence still chooses its own actual GU type.
    let WaitingFor::ChooseManaColor {
        player,
        choice: ManaChoicePrompt::SingleColor { options },
        ..
    } = &r.state().waiting_for
    else {
        panic!("Delney's additional Kinnan occurrence must offer its independent GU choice");
    };
    assert_eq!(*player, P0);
    assert_eq!(options.len(), 2);
    assert!(options.contains(&ManaType::Green) && options.contains(&ManaType::Blue));
    events.extend(
        r.act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Blue),
            count: 1,
        })
        .expect("the additional Kinnan occurrence may choose blue independently")
        .events,
    );
    // CR 106.3 + CR 603.2d: exactly two distinct bonus units retain Kinnan
    // as producer; neither the original nor the base activation is replayed.
    let journal = &r.state().resolved_rules_journal;
    assert_eq!(journal.produced_mana().len(), 4);
    let bonuses: Vec<_> = journal
        .produced_mana()
        .iter()
        .filter(|record| record.unit.source_id == kinnan)
        .collect();
    assert_eq!(bonuses.len(), 2);
    assert_ne!(bonuses[0].producer, bonuses[1].producer);
    assert_ne!(bonuses[0].unit.pip_id, bonuses[1].unit.pip_id);
    for color in [ManaType::Green, ManaType::Blue] {
        assert_eq!(
            bonuses
                .iter()
                .filter(|record| record.unit.color == color)
                .count(),
            1
        );
        assert_eq!(
            journal
                .produced_mana()
                .iter()
                .filter(|record| record.unit.source_id == engineer && record.unit.color == color)
                .count(),
            1
        );
        let pool = &r.state().players[0].mana_pool;
        assert_eq!(pool.count_color(color), 2);
        for source in [engineer, kinnan] {
            assert_eq!(
                pool.units()
                    .filter(|unit| unit.source_id == source
                        && unit.color == color
                        && unit.restrictions.is_empty())
                    .count(),
                1
            );
        }
    }
    assert_eq!(
        journal
            .nodes()
            .iter()
            .filter(|node| matches!(
                &node.kind,
                engine::types::resolved_commands::RulesExecutionNodeKind::ActivatedMana { source }
                    if source.object_id == engineer
            ))
            .count(),
        1
    );
    let bonus_nodes: Vec<_> = journal.nodes().iter().filter(|node| matches!(
        &node.kind,
        engine::types::resolved_commands::RulesExecutionNodeKind::TriggeredMana { source, .. }
            if source.object_id == kinnan
    )).collect();
    assert_eq!(bonus_nodes.len(), 2);
    assert!(bonus_nodes.iter().all(|node| node.produced_pips.len() == 1));
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event,
                engine::types::events::GameEvent::AbilityActivated { source_id, .. }
                    if *source_id == engineer
            ))
            .count(),
        1
    );
    assert!(r.state().objects[&engineer].tapped);
    assert!(!r.state().objects[&kinnan].tapped);
    assert!(!r.state().objects[&delney].tapped);
    // CR 605.4a: the additional mana ability finishes without a stack entry.
    assert_complete(&r, 4);
}

#[test]
fn selected_mixed_kinnan_echo_keeps_delney_additional_occurrence() {
    kinnan_echo_occurrences(true, true, [ManaType::Green, ManaType::Blue]);
}

#[test]
fn selected_mixed_kinnan_echo_without_doubler_resolves_once() {
    kinnan_echo_occurrences(true, false, [ManaType::Green, ManaType::Blue]);
}

#[test]
fn unselected_mixed_kinnan_echo_keeps_each_independent_choice() {
    kinnan_echo_occurrences(false, true, [ManaType::Green, ManaType::Blue]);
    kinnan_echo_occurrences(false, false, [ManaType::Green, ManaType::Blue]);
}

#[test]
fn same_type_kinnan_inline_echo_keeps_delney_additional_occurrence() {
    for selected in [true, false] {
        for with_delney in [true, false] {
            kinnan_echo_occurrences(selected, with_delney, [ManaType::Green; 2]);
        }
    }
}

fn kinnan_echo_occurrences(selected: bool, with_delney: bool, base_types: [ManaType; 2]) {
    const KINNAN: &str = "Whenever you tap a nonland permanent for mana, add one mana of any type that permanent produced.\n{5}{G}{U}: Look at the top five cards of your library. You may put a non-Human creature card from among them onto the battlefield. Put the rest on the bottom of your library in a random order.";
    const DELNEY: &str = "Creatures you control with power 2 or less can't be blocked by creatures with power 3 or greater.\nIf a triggered ability of a creature you control with power 2 or less triggers, that ability triggers an additional time.";
    const SHAMAN: &str = "{T}: Add two mana in any combination of colors. Spend this mana only to cast creature spells.\nFormidable — {9}{G}{G}, {T}: Each player's life total becomes the number of creatures they control. Activate only if creatures you control have total power 8 or greater.";
    let mut s = board();
    let kinnan = s
        .add_creature_from_oracle(P0, "Kinnan, Bonder Prodigy", 2, 2, KINNAN)
        .as_legendary()
        .with_subtypes(vec!["Human", "Druid"])
        .with_mana_cost(parse_mtgjson_mana_cost("{G}{U}"))
        .id();
    let shaman = s
        .add_creature_from_oracle(P0, "Shaman of Forgotten Ways", 2, 3, SHAMAN)
        .with_subtypes(vec!["Human", "Shaman"])
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{G}"))
        .id();
    if with_delney {
        s.add_creature_from_oracle(P0, "Delney, Streetwise Lookout", 2, 2, DELNEY)
            .as_legendary()
            .with_subtypes(vec!["Human", "Scout"])
            .with_mana_cost(parse_mtgjson_mana_cost("{2}{W}"));
    }
    let mut r = s.build();
    let mixed = base_types[0] != base_types[1];
    evaluate_layers(r.state_mut());
    assert_eq!(r.state().objects[&kinnan].power(Reader::Outside), Some(2));
    let action = if selected {
        let selection = activatable_mana_source_selections(r.state(), P0)
            .into_iter()
            .find(|selection| {
                selection.source.object_id == shaman
                    && matches!(
                        selection.output,
                        ManaSourceOutput::DeferredColorChoice {
                            quantity: ManaSourceQuantity::Fixed(2)
                        }
                    )
                    && selection.taps_for_mana.iter().any(|choice| {
                        choice.source.object_id == kinnan
                            && choice.production_override
                                == engine::types::game_state::ProductionOverride::SingleColor(
                                    ManaType::Green,
                                )
                    })
            })
            .expect("the real source provider offers Shaman with Kinnan's selected green echo");
        GameAction::ActivateManaSource { selection }
    } else {
        GameAction::ActivateAbility {
            source_id: shaman,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        }
    };
    let mut events = r.act(action).unwrap().events;
    let WaitingFor::ChooseManaColor {
        player,
        choice: ManaChoicePrompt::AnyCombination { count, options },
        ..
    } = &r.state().waiting_for
    else {
        panic!("Shaman's actual base production must choose two colors");
    };
    assert_eq!(*player, P0);
    assert_eq!(*count, 2);
    assert!(options.contains(&ManaType::Green) && options.contains(&ManaType::Blue));
    events.extend(
        r.act(GameAction::ChooseManaColor {
            choice: ManaChoice::Combination(base_types.to_vec()),
            count: 1,
        })
        .unwrap()
        .events,
    );
    assert!(r.state().objects[&shaman].tapped);
    assert_eq!(
        production_count(&events, shaman, ManaType::Green),
        if mixed { 1 } else { 2 }
    );
    assert_eq!(
        production_count(&events, shaman, ManaType::Blue),
        usize::from(mixed)
    );
    // CR 605.4a + CR 608.2d: the selected original settles inline. An
    // unselected original and every additional occurrence choose separately.
    // Choice-free fixed-point emissions are frame-local, so count actual
    // journaled production rather than requiring those events to be republished.
    let kinnan_count = |runner: &GameRunner, color| {
        runner
            .state()
            .resolved_rules_journal
            .produced_mana()
            .iter()
            .filter(|record| record.unit.source_id == kinnan && record.unit.color == color)
            .count()
    };
    assert_eq!(
        kinnan_count(&r, ManaType::Green),
        if mixed {
            usize::from(selected)
        } else {
            1 + usize::from(with_delney)
        }
    );
    let choices = if !mixed {
        vec![]
    } else if selected {
        if with_delney {
            vec![ManaType::Blue]
        } else {
            vec![]
        }
    } else if with_delney {
        vec![ManaType::Green, ManaType::Blue]
    } else {
        vec![ManaType::Green]
    };
    for color in choices {
        let WaitingFor::ChooseManaColor {
            player,
            choice: ManaChoicePrompt::SingleColor { options },
            ..
        } = &r.state().waiting_for
        else {
            panic!("each unresolved Kinnan occurrence must offer its real echo choice");
        };
        assert_eq!(*player, P0);
        assert_eq!(options.len(), 2);
        assert!(options.contains(&ManaType::Green) && options.contains(&ManaType::Blue));
        events.extend(
            r.act(GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(color),
                count: 1,
            })
            .unwrap()
            .events,
        );
    }
    // CR 603.2d: Delney adds one occurrence, rather than replaying the
    // already resolved original or copying that occurrence's selected color.
    assert_eq!(
        kinnan_count(&r, ManaType::Green),
        if mixed {
            1
        } else {
            1 + usize::from(with_delney)
        }
    );
    assert_eq!(
        kinnan_count(&r, ManaType::Blue),
        usize::from(mixed && with_delney)
    );
    assert_eq!(r.state().resolved_rules_journal.nodes().iter().filter(|node| matches!(
        &node.kind,
        engine::types::resolved_commands::RulesExecutionNodeKind::TriggeredMana { source, .. }
            if source.object_id == kinnan
    )).count(), 1 + usize::from(with_delney));
    let pool = &r.state().players[0].mana_pool;
    assert_eq!(
        pool.units()
            .filter(|unit| unit.source_id == shaman && !unit.restrictions.is_empty())
            .count(),
        2
    );
    assert_eq!(
        pool.units()
            .filter(|unit| unit.source_id == kinnan && unit.restrictions.is_empty())
            .count(),
        1 + usize::from(with_delney)
    );
    assert_complete(&r, 3 + usize::from(with_delney));
}

fn snow_mana_echo_kinnan(manual: bool) {
    const KINNAN: &str = "Whenever you tap a nonland permanent for mana, add one mana of any type that permanent produced.\n{5}{G}{U}: Look at the top five cards of your library. You may put a non-Human creature card from among them onto the battlefield. Put the rest on the bottom of your library in a random order.";
    let mut s = board();
    let owl = owl(&mut s);
    let kinnan = s
        .add_creature_from_oracle(P0, "Kinnan, Bonder Prodigy", 2, 2, KINNAN)
        .as_legendary()
        .with_subtypes(vec!["Human", "Druid"])
        .with_mana_cost(parse_mtgjson_mana_cost("{G}{U}"))
        .id();
    let island = s
        .add_land_from_oracle(P0, "Snow-Covered Island", "({T}: Add {U}.)")
        .as_snow()
        .with_subtypes(vec!["Island"])
        .id();
    let wastes = s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id();
    let lotus = s
        .add_artifact_from_oracle(P0, "Gilded Lotus", LOTUS)
        .with_mana_cost(parse_mtgjson_mana_cost("{5}"))
        .id();
    let astrolabe = s
        .add_artifact_to_hand_from_oracle(P0, "Arcum's Astrolabe", ASTROLABE)
        .as_snow()
        .with_mana_cost(parse_mtgjson_mana_cost("{S}"))
        .id();
    let mut r = s.build();
    snow_mana_echo_initial_metadata(&mut r, owl, &[island, wastes]);
    evaluate_layers(r.state_mut());
    float_land(&mut r, island, ManaType::Blue);
    float_land(&mut r, wastes, ManaType::Colorless);
    assert_eq!(r.state().players[0].mana_pool.total(), 2);
    r.activate(owl, 0).target_object(kinnan).resolve();
    assert_eq!(
        r.state().objects[&kinnan]
            .counters(Reader::Outside)
            .get(&CounterType::Generic("ice".into())),
        Some(&1)
    );
    assert!(r.state().objects[&kinnan]
        .card_types
        .supertypes
        .contains(&Supertype::Snow));
    assert_complete(&r, 0);
    assert_any_one(&r, lotus);
    assert!(activatable_mana_options(r.state(), lotus, P0)
        .iter()
        .any(|row| row
            .atomic_combination
            .as_ref()
            .is_some_and(|units| units.len() == 3)));
    let mut manual_events = Vec::new();
    if manual {
        let selection = activatable_mana_source_selections(r.state(), P0)
            .into_iter()
            .find(|selection| {
                selection.source.object_id == lotus
                    && matches!(
                        selection.output,
                        ManaSourceOutput::DeferredColorChoice { .. }
                    )
                    && selection.taps_for_mana.iter().any(|choice| {
                        choice.source.object_id == kinnan
                            && choice.production_override
                                == engine::types::game_state::ProductionOverride::SingleColor(
                                    ManaType::White,
                                )
                    })
            })
            .expect("the semantic capability defers the base choice and retains its selected echo");
        r.act(GameAction::ActivateManaSource { selection }).unwrap();
        let WaitingFor::ChooseManaColor {
            player,
            choice: ManaChoicePrompt::SingleColor { options },
            ..
        } = &r.state().waiting_for
        else {
            panic!("the manually deferred Lotus must ask for its actual base color");
        };
        assert_eq!(*player, P0);
        assert!(options.contains(&ManaType::Blue));
        let saved = serde_json::to_string(r.state()).unwrap();
        r = GameRunner::from_state(serde_json::from_str(&saved).unwrap());
        manual_events = r
            .act(GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Blue),
                count: 1,
            })
            .unwrap()
            .events;
        // CR 106.12a: choosing base U invalidates the earlier echo W.
        // The actual single-type event supplies U; W must not be manufactured.
        assert_eq!(production_count(&manual_events, lotus, ManaType::Blue), 3);
        assert_eq!(production_count(&manual_events, kinnan, ManaType::Blue), 1);
        assert_eq!(production_count(&manual_events, kinnan, ManaType::White), 0);
    }
    let paid = r.cast(astrolabe).commit();
    let production_events = if manual {
        manual_events.as_slice()
    } else {
        paid.events()
    };
    let produced = [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
    ];
    let color = produced
        .into_iter()
        .find(|color| production_count(production_events, lotus, *color) > 0)
        .unwrap();
    assert_eq!(production_count(production_events, lotus, color), 3);
    assert_eq!(production_count(production_events, kinnan, color), 1);
    paid.resolve().assert_hand_drawn(P0, 1);
    snow_mana_echo_assert_paid(&r, kinnan, astrolabe);
    assert_complete(&r, 3);
    assert!(r.state().players[0]
        .mana_pool
        .units()
        .all(|unit| unit.source_id == lotus
            && unit.color == color
            && unit.supertype.is_none()
            && unit.source_could_produce_two_or_more_colors));
}

#[test]
fn snow_mana_echo_multiple_occurrences_keep_selected_aura_and_ordinary_observer() {
    let mut s = board();
    let owl = owl(&mut s);
    let heartbeat = s
        .add_enchantment_from_oracle(P0, "Heartbeat of Spring", HEARTBEAT)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{G}"))
        .id();
    let dictate = s
        .add_enchantment_from_oracle(P1, "Dictate of Karametra", DICTATE)
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{G}{G}"))
        .id();
    let island = s
        .add_land_from_oracle(P0, "Snow-Covered Island", "({T}: Add {U}.)")
        .as_snow()
        .with_subtypes(vec!["Island"])
        .id();
    let chamber = s
        .add_land_from_oracle(P0, "Simic Growth Chamber", CHAMBER)
        .id();
    let fertile = s
        .add_enchantment_from_oracle(P1, "Fertile Ground", FERTILE_GROUND)
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
        .id();
    let barbs = s.add_enchantment_from_oracle(P0, "Manabarbs",
        "Whenever a player taps a land for mana, this enchantment deals 1 damage to that player.")
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{R}")).id();
    let opt = spell(&mut s, "Opt", true,
        "Scry 1. (Look at the top card of your library. You may put that card on the bottom.)\nDraw a card.", "{U}");
    let astrolabe = s
        .add_artifact_to_hand_from_oracle(P0, "Arcum's Astrolabe", ASTROLABE)
        .as_snow()
        .with_mana_cost(parse_mtgjson_mana_cost("{S}"))
        .id();
    let mut r = s.build();
    snow_mana_echo_initial_metadata(&mut r, owl, &[island]);
    r.state_mut().objects.get_mut(&chamber).unwrap().tapped = false;
    engine::game::effects::attach::attach_to(r.state_mut(), fertile, chamber);
    evaluate_layers(r.state_mut());
    let setup = float_land(&mut r, island, ManaType::Blue);
    assert_eq!(production_count(&setup, heartbeat, ManaType::Blue), 1);
    assert_eq!(production_count(&setup, dictate, ManaType::Blue), 1);
    assert_eq!(r.state().players[0].mana_pool.total(), 3);
    r.advance_until_stack_empty();
    r.activate(owl, 0).target_object(heartbeat).resolve();
    assert!(r.state().objects[&heartbeat]
        .card_types
        .supertypes
        .contains(&Supertype::Snow));
    assert!(!r.state().objects[&dictate]
        .card_types
        .supertypes
        .contains(&Supertype::Snow));
    r.cast(opt).resolve().assert_hand_drawn(P0, 1);
    assert_complete(&r, 0);
    assert_eq!(r.state().players[0].life, 19);
    let (_, _, grouped) = legal_actions_full(r.state());
    let selected = grouped[&chamber]
        .iter()
        .find(|action| {
            matches!(action,
        GameAction::TapLandForMana { selection, .. } if [
            (heartbeat, ManaType::Blue), (dictate, ManaType::Green), (fertile, ManaType::Red)
        ].iter().all(|(source, color)| selection.taps_for_mana.iter().any(|choice|
            choice.source.object_id == *source && choice.production_override ==
                engine::types::game_state::ProductionOverride::SingleColor(*color))))
        })
        .expect("the live row retains each independent selected producer")
        .clone();
    let actual = r.act(selected).unwrap();
    assert!(
        !actual.events.iter().any(|event| matches!(
            event,
            engine::types::events::GameEvent::StackResolved { .. }
        )),
        "tapping the land and resolving its triggered mana abilities creates no stack receipt"
    );
    // CR 106.3 + CR 608.2d: two echoes choose different actual base types;
    // the Aura independently chooses R, which the base did not produce.
    for (source, color) in [
        (chamber, ManaType::Green),
        (chamber, ManaType::Blue),
        (heartbeat, ManaType::Blue),
        (dictate, ManaType::Green),
        (fertile, ManaType::Red),
    ] {
        assert_eq!(production_count(&actual.events, source, color), 1);
    }
    assert_eq!(r.state().players[0].mana_pool.total(), 5);
    assert_eq!(
        r.state().players[0]
            .mana_pool
            .units()
            .filter(
                |unit| unit.supertype == Some(ManaSupertype::Snow) && unit.source_id == heartbeat
            )
            .count(),
        1
    );
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].source_id, barbs);
    r.advance_until_stack_empty();
    assert_eq!(r.state().players[0].life, 18);
    r.cast(astrolabe).resolve().assert_hand_drawn(P0, 1);
    snow_mana_echo_assert_paid(&r, heartbeat, astrolabe);
    assert_complete(&r, 4);
}

fn pay_glint_eye_with_an_enchanted_land(land_name: &str, land_text: &str, count: usize) {
    for (aura_name, aura_text) in [
        ("Wild Growth", "Enchant land\nWhenever enchanted land is tapped for mana, its controller adds an additional {G}."),
        ("Fertile Ground", "Enchant land\nWhenever enchanted land is tapped for mana, its controller adds an additional one mana of any color."),
    ] {
        let mut s = board();
        let land = s.add_land_from_oracle(P0, land_name, land_text).id();
        let wastes = s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id();
        let aura = s.add_enchantment_from_oracle(P0, aura_name, aura_text)
            .with_subtypes(vec!["Aura"]).id();
        let signet = s.add_artifact_from_oracle(P0, "Dimir Signet", "{1}, {T}: Add {U}{B}.").id();
        let nephilim = s.add_creature_to_hand_from_oracle(P0, "Glint-Eye Nephilim", 2, 2,
            "Whenever this creature deals combat damage to a player, draw that many cards.\n{1}, Discard a card: This creature gets +1/+1 until end of turn.")
            .with_mana_cost(parse_mtgjson_mana_cost("{U}{B}{R}{G}")).id();
        let mut r = s.build();
        // These are established permanents after any enters-tapped/sacrifice
        // work; the public payment starts with an untapped enchanted land.
        r.state_mut().objects.get_mut(&land).unwrap().tapped = false;
        engine::game::effects::attach::attach_to(r.state_mut(), aura, land);
        evaluate_layers(r.state_mut());
        // Manual choices intentionally defer the color and omit concrete
        // combinations. The auto-pay input retains the land and Aura units.
        let rows = activatable_land_mana_options(r.state(), land, P0);
        assert!(rows.iter().any(|row| {
            row.object_id == land
                && row.atomic_combination.as_ref().is_some_and(|combo| combo.len() == count + 1)
                && row.taps_for_mana_overrides.len() == 1
        }), "the printed land and Aura expose their separate full outputs");
        let (_, _, grouped) = legal_actions_full(r.state());
        let float = grouped[&wastes].iter().find(|action| matches!(action,
            GameAction::TapLandForMana { selection, .. } if selection.mana_type == ManaType::Colorless))
            .expect("Wastes offers its printed mana ability").clone();
        r.act(float).unwrap();
        assert_eq!(r.state().players[0].mana_pool.count_color(ManaType::Colorless), 1);
        r.cast(nephilim).resolve().assert_zone(&[nephilim], Zone::Battlefield);
        assert!([land, wastes, signet].iter().all(|id| r.state().objects[id].tapped));
        assert_eq!(r.state().objects[&aura].attached_to, Some(AttachTarget::Object(land)));
        assert!(r.state().players[0].mana_pool.units().all(|unit| unit.source_id == land));
        assert_complete(&r, count - 1);
    }
}

/// CR 106.3 + CR 118.10: floating C funds the Signet; the land's R and
/// its Aura's G remain separate outputs for the printed four-color spell.
#[test]
fn floating_mana_keeps_a_city_of_brass_aura_bonus() {
    pay_glint_eye_with_an_enchanted_land("City of Brass",
        "Whenever this land becomes tapped, it deals 1 damage to you.\n{T}: Add one mana of any color.", 1);
}

/// CR 106.3: scalar planning keeps the Aura bonus while replay still adds
/// all three mana from Lotus Field; two units remain after the real cast.
#[test]
fn floating_mana_keeps_a_counted_lands_aura_bonus() {
    pay_glint_eye_with_an_enchanted_land("Lotus Field",
        "Hexproof\nThis land enters tapped.\nWhen this land enters, sacrifice two lands.\n{T}: Add three mana of any one color.", 3);
}

#[test]
fn snow_hybrid_payment_preserves_a_quality_eligible_alternative() {
    // Supplemental combined costs: no printing combines S and these hybrid
    // symbols. Arcum's Astrolabe supplies S, Judge's Familiar W/U, and Ulalek
    // C/U. CR 107.4e/h: ordinary mana pays the hybrid; Snow remains for S.
    for (symbol, a, b) in [
        ("{W/U}", ManaType::White, ManaType::Blue),
        ("{C/U}", ManaType::Colorless, ManaType::Blue),
    ] {
        for (snow_color, plain_color) in [(a, b), (b, a)] {
            for snow_first in [true, false] {
                for phyrexian in [false, true] {
                    let text = if snow_first {
                        format!("{{S}}{symbol}")
                    } else {
                        format!("{symbol}{{S}}")
                    };
                    let text = if phyrexian {
                        format!("{text}{{R/P}}")
                    } else {
                        text
                    };
                    let cost = parse_mtgjson_mana_cost(&text);
                    let mut units = vec![
                        hybrid_reserve_unit(snow_color, 1, true, false),
                        snow_regression_unit(plain_color, 2),
                    ];
                    if phyrexian {
                        units.push(snow_regression_unit(ManaType::Red, 3));
                    }
                    let mut pool = ManaPool::from_units(units);
                    assert!(
                        can_pay_for_spell(&pool, &cost, None, CostPermissionContext::default()),
                        "{text}"
                    );
                    if phyrexian {
                        let preview = compute_phyrexian_shards(
                            &pool,
                            &cost,
                            None,
                            CostPermissionContext {
                                max_life: 1,
                                ..Default::default()
                            },
                        );
                        assert_eq!(preview.len(), 1);
                        assert_eq!(preview[0].shard_index, 2);
                        assert_eq!(preview[0].options, ShardOptions::ManaOrLife);
                    }
                    let choices = [ShardChoice::PayMana];
                    let (spent, life) = pay_cost_with_demand_and_choices(
                        &mut pool,
                        &cost,
                        None,
                        None,
                        None,
                        phyrexian.then_some(choices.as_slice()),
                        LifePaymentColors::EMPTY,
                        &[],
                    )
                    .unwrap();
                    assert_eq!(spent.len(), if phyrexian { 3 } else { 2 });
                    assert!(life.is_empty());
                    assert!(pool.is_empty());
                }
            }
        }
    }
    // CR 106.6: a restricted ordinary alternative cannot rescue the hybrid.
    let cost = parse_mtgjson_mana_cost("{S}{W/U}");
    let mut pool = ManaPool::from_units(vec![
        hybrid_reserve_unit(ManaType::White, 1, true, false),
        ManaUnit {
            restrictions: vec![ManaRestriction::OnlyForActivation],
            ..snow_regression_unit(ManaType::Blue, 2)
        },
    ]);
    let original = pool.clone();
    assert!(!can_pay_for_spell(
        &pool,
        &cost,
        Some(&PaymentContext::Effect),
        CostPermissionContext::default()
    ));
    assert!(pay_cost_with_demand_and_choices(
        &mut pool,
        &cost,
        None,
        Some(&PaymentContext::Effect),
        None,
        None,
        LifePaymentColors::EMPTY,
        &[]
    )
    .is_err());
    assert_eq!(pool, original);

    // CR 107.4e + CR 118.3a: a pin prefers that unit, not its assignment to
    // a particular shard. Snow W pays S while ordinary U pays W/U.
    let mut pinned = ManaPool::from_units(vec![
        hybrid_reserve_unit(ManaType::White, 1, true, false),
        snow_regression_unit(ManaType::Blue, 2),
    ]);
    let (spent, life) = pay_cost_with_demand_and_choices(
        &mut pinned,
        &cost,
        None,
        None,
        None,
        None,
        LifePaymentColors::EMPTY,
        &[ManaPipId(1)],
    )
    .expect("the pinned Snow unit remains spendable on the Snow shard");
    assert!(life.is_empty());
    assert_eq!(spent.len(), 2);
    assert!(spent.iter().any(|unit| unit.pip_id == ManaPipId(1)));
    assert_eq!(pinned.total(), 0);

    // The remaining U/P can use life. It must not force Snow W into W/U;
    // mana-only residual planning's conservative future demand is not a
    // requirement of the completed payment (CR 107.4f).
    let cost = parse_mtgjson_mana_cost("{S}{W/U}{U/P}");
    let mut pool = ManaPool::from_units(vec![
        hybrid_reserve_unit(ManaType::White, 1, true, false),
        snow_regression_unit(ManaType::Blue, 2),
    ]);
    let permission = CostPermissionContext {
        max_life: 1,
        ..Default::default()
    };
    assert!(can_pay_for_spell(&pool, &cost, None, permission));
    let preview = compute_phyrexian_shards(&pool, &cost, None, permission);
    assert_eq!(preview.len(), 1);
    assert_eq!(preview[0].shard_index, 2);
    assert_eq!(preview[0].options, ShardOptions::LifeOnly);
    let (spent, life) = pay_cost_with_demand_and_choices(
        &mut pool,
        &cost,
        None,
        None,
        None,
        Some(&[ShardChoice::PayLife]),
        LifePaymentColors::EMPTY,
        &[],
    )
    .unwrap();
    assert_eq!(spent.len(), 2);
    assert_eq!(life.len(), 1);
    assert!(pool.is_empty());
}

#[test]
fn fully_floated_snow_hybrid_cast_keeps_the_only_snow_unit() {
    // Supplemental costs: no printing combines Snow and these hybrids.
    // Astrolabe supplies S; Opt supplies U, Judge's Familiar W/U, Ulalek C/U.
    // CR 107.4e/h: the ordinary Island unit pays the hybrid, preserving
    // the Snow source's unit for S. Every source is exhausted before casting.
    for (symbol, snow_name, snow_text, snow_color) in [
        ("{W/U}", "Snow-Covered Plains", "({T}: Add {W}.)", ManaType::White),
        ("{C/U}", "Faceless Haven", "{T}: Add {C}.\n{S}{S}{S}: This land becomes a 4/3 creature with vigilance and all creature types until end of turn. It's still a land. ({S} can be paid with one mana from a snow source.)", ManaType::Colorless),
        ("{U}", "Snow-Covered Island", "({T}: Add {U}.)", ManaType::Blue),
        ("{W/U}", "Snow-Covered Island", "({T}: Add {U}.)", ManaType::Blue),
    ] {
        for (snow_first, pin_snow, any_color) in [
            (true, false, false),
            (false, false, false),
            (true, true, false),
            (false, true, false),
            (true, true, true),
            (false, true, true),
        ] {
            let mut s = board();
            if any_color {
                s.add_artifact_from_oracle(P0, "Mycosynth Lattice",
                    "All permanents are artifacts in addition to their other types.\nAll cards that aren't on the battlefield, spells, and permanents are colorless.\nPlayers may spend mana as though it were mana of any color.")
                    .with_mana_cost(parse_mtgjson_mana_cost("{6}"));
            }
            let snow = if snow_color == ManaType::White {
                s.add_land_from_oracle(P0, snow_name, snow_text).as_snow()
                    .with_subtypes(vec!["Plains"]).id()
            } else if snow_color == ManaType::Blue {
                s.add_land_from_oracle(P0, snow_name, snow_text).as_snow()
                    .with_subtypes(vec!["Island"]).id()
            } else {
                s.add_land_from_oracle(P0, snow_name, snow_text).as_snow().id()
            };
            let island = s.add_basic_land(P0, ManaColor::Blue);
            let cost = if snow_first { format!("{{S}}{symbol}") } else { format!("{symbol}{{S}}") };
            let astrolabe = s.add_artifact_to_hand_from_oracle(P0, "Arcum's Astrolabe",
                "({S} can be paid with one mana from a snow source.)\nWhen this artifact enters, draw a card.\n{1}, {T}: Add one mana of any color.")
                .as_snow().with_mana_cost(parse_mtgjson_mana_cost(&cost)).id();
            let mut r = s.build();
            if snow_color != ManaType::Colorless {
                finish_snow_forest(&mut r, snow);
            }
            evaluate_layers(r.state_mut());
            assert_eq!(engine::game::static_abilities::player_mana_spend_permission_for_spell_object(r.state(), P0, astrolabe),
                any_color.then_some(ManaSpendPermission::AnyColor));
            for (source, color) in [(snow, snow_color), (island, ManaType::Blue)] {
                let (_, _, grouped) = legal_actions_full(r.state());
                let action = grouped[&source].iter().find(|action| matches!(action,
                    GameAction::TapLandForMana { selection, .. } if selection.mana_type == color))
                    .expect("the real land offers its chosen mana action").clone();
                r.act(action).unwrap();
            }
            assert!([snow, island].iter().all(|id| r.state().objects[id].tapped));
            assert!(activatable_mana_source_selections(r.state(), P0).is_empty());
            let pool = &r.state().players[0].mana_pool;
            assert_eq!(pool.total(), 2);
            assert_eq!(pool.units().filter(|unit| unit.source_id == snow
                && unit.color == snow_color && unit.supertype == Some(ManaSupertype::Snow)).count(), 1);
            assert_eq!(pool.units().filter(|unit| unit.source_id == island
                && unit.color == ManaType::Blue && unit.supertype.is_none()).count(), 1);
            if pin_snow {
                let pip_id = pool.units().find(|unit| unit.source_id == snow).unwrap().pip_id;
                r.act(GameAction::CastSpell {
                    object_id: astrolabe,
                    card_id: r.state().objects[&astrolabe].card_id,
                    targets: Vec::new(),
                    payment_mode: CastPaymentMode::Manual,
                }).unwrap();
                assert!(matches!(r.state().waiting_for, WaitingFor::ManaPayment { player: P0, .. }));
                r.act(GameAction::SpendPoolMana { pip_id }).unwrap();
                assert_eq!(r.state().pending_cast.as_ref().unwrap().pinned_pool_units, vec![pip_id]);
                r.act(GameAction::PassPriority).unwrap_or_else(|error| panic!(
                    "{symbol}, snow_first={snow_first}, lattice={any_color}: pinned Snow payment failed: {error:?}"));
                assert_eq!(r.state().objects[&astrolabe].zone, Zone::Stack);
                assert_eq!(r.state().objects[&astrolabe].mana_spent_to_cast_amount, 2);
                assert!(!r.state().players[0].mana_pool.units().any(|unit| unit.pip_id == pip_id));
                r.advance_until_stack_empty();
                assert_eq!(r.state().objects[&astrolabe].zone, Zone::Battlefield);
            } else {
                r.cast(astrolabe).resolve().assert_zone(&[astrolabe], Zone::Battlefield);
            }
            assert_complete(&r, 0);
        }
    }
}

#[test]
fn snow_hybrid_partial_pool_keeps_the_later_strict_color() {
    // Supplemental S + W/U + U cost on the real Astrolabe fixture; no
    // printing has this combined cost. The old partial path spends Snow W
    // on W/U, keeps U for strict U, then taps Haven for S. Switching to U
    // merely to reserve Snow would strand the later U requirement.
    let mut s = board();
    let plains = s
        .add_land_from_oracle(P0, "Snow-Covered Plains", "({T}: Add {W}.)")
        .as_snow()
        .with_subtypes(vec!["Plains"])
        .id();
    let island = s.add_basic_land(P0, ManaColor::Blue);
    let haven = s.add_land_from_oracle(P0, "Faceless Haven",
        "{T}: Add {C}.\n{S}{S}{S}: This land becomes a 4/3 creature with vigilance and all creature types until end of turn. It's still a land. ({S} can be paid with one mana from a snow source.)")
        .as_snow().id();
    let astrolabe = s.add_artifact_to_hand_from_oracle(P0, "Arcum's Astrolabe",
        "({S} can be paid with one mana from a snow source.)\nWhen this artifact enters, draw a card.\n{1}, {T}: Add one mana of any color.")
        .as_snow().with_mana_cost(parse_mtgjson_mana_cost("{W/U}{S}{U}")).id();
    let mut r = s.build();
    finish_snow_forest(&mut r, plains);
    evaluate_layers(r.state_mut());
    for (source, color) in [(plains, ManaType::White), (island, ManaType::Blue)] {
        let (_, _, grouped) = legal_actions_full(r.state());
        let action = grouped[&source]
            .iter()
            .find(|action| {
                matches!(action,
            GameAction::TapLandForMana { selection, .. } if selection.mana_type == color)
            })
            .expect("the real basic land offers its mana action")
            .clone();
        r.act(action).unwrap();
    }
    assert!(!r.state().objects[&haven].tapped);
    assert_eq!(r.state().players[0].mana_pool.total(), 2);
    r.cast(astrolabe)
        .resolve()
        .assert_zone(&[astrolabe], Zone::Battlefield);
    assert!([plains, island, haven]
        .iter()
        .all(|id| r.state().objects[id].tapped));
    assert_complete(&r, 0);
}

#[test]
fn snow_hybrid_partial_pool_counts_surplus_blue_before_tapping_generic() {
    // Supplemental S + hybrid + U: no printing has this complete cost.
    // Astrolabe, Judge's Familiar and Ulalek supply the printed primitives;
    // Sphere of Resistance adds the real generic tax (CR 601.2f).
    // With two ordinary U units, one can pay the hybrid while preserving
    // the Snow unit. With only one usable U, keep it for the strict U and
    // pay S from the spare Haven. Lute's restricted U is not usable surplus
    // for this artifact (CR 106.6 + CR 107.4e/h).
    const HAVEN: &str = "{T}: Add {C}.\n{S}{S}{S}: This land becomes a 4/3 creature with vigilance and all creature types until end of turn. It's still a land. ({S} can be paid with one mana from a snow source.)";
    for (symbol, snow_name, snow_text, snow_color) in [
        (
            "{W/U}",
            "Snow-Covered Plains",
            "({T}: Add {W}.)",
            ManaType::White,
        ),
        ("{C/U}", "Faceless Haven", HAVEN, ManaType::Colorless),
    ] {
        for (blue_count, restricted_extra) in [(1, false), (2, false), (1, true)] {
            let mut s = board();
            let snow = if snow_color == ManaType::White {
                s.add_land_from_oracle(P0, snow_name, snow_text)
                    .as_snow()
                    .with_subtypes(vec!["Plains"])
                    .id()
            } else {
                s.add_land_from_oracle(P0, snow_name, snow_text)
                    .as_snow()
                    .id()
            };
            let islands: Vec<_> = (0..blue_count)
                .map(|_| s.add_basic_land(P0, ManaColor::Blue))
                .collect();
            let wastes = s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id();
            let spare_snow = (blue_count == 1).then(|| {
                s.add_land_from_oracle(P0, "Faceless Haven", HAVEN)
                    .as_snow()
                    .id()
            });
            let restricted_land = if restricted_extra {
                s.add_artifact_from_oracle(P0, "Resonating Lute", LUTE);
                Some(s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id())
            } else {
                None
            };
            s.add_artifact_from_oracle(P0, "Sphere of Resistance", "Spells cost {1} more to cast.");
            let astrolabe = s.add_artifact_to_hand_from_oracle(P0, "Arcum's Astrolabe",
                "({S} can be paid with one mana from a snow source.)\nWhen this artifact enters, draw a card.\n{1}, {T}: Add one mana of any color.")
                .as_snow().with_mana_cost(parse_mtgjson_mana_cost(&format!("{{S}}{symbol}{{U}}"))).id();
            let mut r = s.build();
            if snow_color == ManaType::White {
                finish_snow_forest(&mut r, snow);
            }
            evaluate_layers(r.state_mut());
            for (source, color) in std::iter::once((snow, snow_color))
                .chain(islands.iter().map(|&id| (id, ManaType::Blue)))
            {
                let (_, _, grouped) = legal_actions_full(r.state());
                let action = grouped[&source]
                    .iter()
                    .find(|action| {
                        matches!(action,
                    GameAction::TapLandForMana { selection, .. }
                        if selection.mana_type == color && selection.restrictions.is_empty())
                    })
                    .expect("the real land offers unrestricted printed mana")
                    .clone();
                r.act(action).unwrap();
            }
            if let Some(source) = restricted_land {
                let (_, _, grouped) = legal_actions_full(r.state());
                let action = grouped[&source].iter().find(|action| matches!(action,
                    GameAction::TapLandForMana { selection, .. }
                        if selection.mana_type == ManaType::Blue
                            && !selection.restrictions.is_empty()
                            && selection.atomic_combination.as_ref().is_some_and(|units| units.len() == 2)))
                    .expect("Lute offers two restricted blue units on this land").clone();
                r.act(action).unwrap();
                assert_eq!(
                    r.state().players[0]
                        .mana_pool
                        .units()
                        .filter(|unit| unit.source_id == source && !unit.restrictions.is_empty())
                        .count(),
                    2
                );
            }
            assert!(r.state().objects[&snow].tapped);
            assert!(islands.iter().all(|id| r.state().objects[id].tapped));
            assert!(!r.state().objects[&wastes].tapped);
            assert!(spare_snow.is_none_or(|id| !r.state().objects[&id].tapped));
            assert_eq!(
                r.state().players[0].mana_pool.total(),
                1 + blue_count + if restricted_extra { 2 } else { 0 }
            );
            assert_eq!(
                r.state().players[0]
                    .mana_pool
                    .units()
                    .filter(|unit| unit.source_id == snow
                        && unit.supertype == Some(ManaSupertype::Snow))
                    .count(),
                1
            );
            assert!(activatable_mana_source_selections(r.state(), P0)
                .iter()
                .all(|selection| selection.source.object_id == wastes
                    || Some(selection.source.object_id) == spare_snow));
            eprintln!("partial hybrid {symbol}: ordinary blue={blue_count}, restricted extra={restricted_extra}");
            r.cast(astrolabe)
                .resolve()
                .assert_zone(&[astrolabe], Zone::Battlefield);
            assert!(r.state().objects[&wastes].tapped);
            assert!(spare_snow.is_none_or(|id| r.state().objects[&id].tapped));
            assert_complete(&r, if restricted_extra { 2 } else { 0 });
        }
    }
}

fn board() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Island", "Island", "Island", "Island"]);
    }
    scenario
}

/// CR 106.12a + CR 605.4a + CR 608.2d: equivalent echo permutations share
/// a bounded output row, but the retained mixed row must still execute every
/// exact producer choice. The legal 24-Wake board is reachable with four
/// originals, Opalescence, kicked Rite of Replication and both token doublers.
#[test]
fn echo_option_expansion_is_bounded_before_materializing_selected_witnesses() {
    use engine::game::mana_sources::with_echo_option_work_limit;
    use engine::types::game_state::ProductionOverride;
    const WAKE: &str = "Creatures you control get +1/+1.\nWhenever you tap a land for mana, add one mana of any type that land produced.";
    let mut s = board();
    let echoes: Vec<_> = (0..24)
        .map(|_| {
            s.add_enchantment_from_oracle(P0, "Mirari's Wake", WAKE)
                .id()
        })
        .collect();
    let chamber = s
        .add_land_from_oracle(P0, "Simic Growth Chamber", CHAMBER)
        .id();
    let mut r = s.build();
    r.state_mut().objects.get_mut(&chamber).unwrap().tapped = false;

    // Count the actual visits/clones, including reducer revalidation. Limits
    // apply to each expansion, so repeated consumers cannot hide a wide layer.
    let (_, work) = with_echo_option_work_limit((600, 324), || {
        let rows = activatable_land_mana_options(r.state(), chamber, P0);
        assert_eq!(rows.len(), 25, "24 equivalent GU firings have 25 outcomes");
        assert_eq!(
            rows,
            activatable_land_mana_options(r.state(), chamber, P0),
            "first-witness order must be deterministic"
        );
        let selected = rows
            .into_iter()
            .find(|row| {
                row.taps_for_mana_overrides
                    .iter()
                    .filter(|(_, choice)| {
                        *choice == ProductionOverride::SingleColor(ManaType::Blue)
                    })
                    .count()
                    == 12
            })
            .expect("an interior mixed assignment must survive aggregation");
        assert_eq!(selected.taps_for_mana_overrides.len(), 24);
        let witness = selected.taps_for_mana_overrides.clone();
        let selection = selected.semantic_selection(r.state()).unwrap();
        let result = r
            .act(GameAction::TapLandForMana {
                selection,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("the bounded row must be executable through public revalidation");
        assert_eq!(
            production_count(&result.events, chamber, ManaType::Green),
            1
        );
        assert_eq!(production_count(&result.events, chamber, ManaType::Blue), 1);
        for echo in &echoes {
            let matching: Vec<_> = witness
                .iter()
                .filter(|(definition, _)| definition.source.object_id == *echo)
                .collect();
            assert_eq!(matching.len(), 1, "each occurrence retains its own witness");
            let ProductionOverride::SingleColor(color) = &matching[0].1 else {
                panic!("an echo selects exactly one actual type");
            };
            assert_eq!(production_count(&result.events, *echo, *color), 1);
            assert_eq!(
                production_count(
                    &result.events,
                    *echo,
                    if *color == ManaType::Blue {
                        ManaType::Green
                    } else {
                        ManaType::Blue
                    }
                ),
                0
            );
        }
        assert_complete(&r, 26);
        assert_eq!(
            r.state().players[0].mana_pool.count_color(ManaType::Blue),
            13
        );
        assert_eq!(
            r.state().players[0].mana_pool.count_color(ManaType::Green),
            13
        );
    });
    assert_eq!(
        work,
        (600, 324),
        "the observer must reach the real expansion sites"
    );
}

fn spell(s: &mut GameScenario, name: &str, instant: bool, text: &str, cost: &str) -> ObjectId {
    s.add_spell_to_hand_from_oracle(P0, name, instant, text)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id()
}

fn assert_complete(r: &GameRunner, pool: usize) {
    assert!(r.state().stack.is_empty());
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(r.state().players[0].mana_pool.total(), pool);
}

#[test]
fn ashenmoor_liege_krrik_public_payment_preserves_total_life_budget() {
    const KRRIK: &str = "({B/P} can be paid with either {B} or 2 life.)\nLifelink\nFor each {B} in a cost, you may pay 2 life rather than pay that mana.\nWhenever you cast a black spell, put a +1/+1 counter on K'rrik.";
    const LIEGE: &str = "Other black creatures you control get +1/+1.\nOther red creatures you control get +1/+1.\nWhenever this creature becomes the target of a spell or ability an opponent controls, that player loses 4 life.";
    let mut s = board();
    s.with_life(P0, 3);
    s.add_creature_from_oracle(P0, "K'rrik, Son of Yawgmoth", 2, 2, KRRIK)
        .as_legendary()
        .with_subtypes(vec!["Phyrexian", "Horror", "Minion"])
        .with_mana_cost(parse_mtgjson_mana_cost("{4}{B/P}{B/P}{B/P}"));
    let liege = s
        .add_creature_to_hand_from_oracle(P0, "Ashenmoor Liege", 4, 1, LIEGE)
        .with_subtypes(vec!["Elemental", "Knight"])
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{B/R}{B/R}{B/R}"))
        .id();
    let wastes = s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id();
    let red_a = s.add_basic_land(P0, ManaColor::Red);
    let red_b = s.add_basic_land(P0, ManaColor::Red);
    let mut r = s.build();
    evaluate_layers(r.state_mut());
    for (source, color) in [
        (wastes, ManaType::Colorless),
        (red_a, ManaType::Red),
        (red_b, ManaType::Red),
    ] {
        float_land(&mut r, source, color);
    }
    assert_complete(&r, 3);
    assert_eq!(
        engine::game::life_costs::max_phyrexian_life_payments(r.state(), P0),
        1
    );
    assert!(
        engine::game::static_abilities::player_life_payment_colors(r.state(), P0)
            .contains(ManaColor::Black)
    );
    r.act(GameAction::CastSpell {
        object_id: liege,
        card_id: r.state().objects[&liege].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    let WaitingFor::PhyrexianPayment {
        player,
        spell_object,
        shards,
    } = &r.state().waiting_for
    else {
        panic!("K'rrik must offer all three printed hybrid symbols as mana-or-life");
    };
    assert_eq!((*player, *spell_object), (P0, liege));
    assert_eq!(shards.len(), 3);
    assert!(shards
        .iter()
        .all(|shard| shard.options == ShardOptions::ManaOrLife));
    let before = r.state().players[0].mana_pool.clone();
    // CR 107.4f + CR 118.3: the real public guard refuses two life payments
    // with only three life. This is a preservation control; the lower-level
    // payer regression separately discriminates its early-return budget check.
    assert!(r
        .act(GameAction::SubmitPhyrexianChoices {
            choices: vec![
                ShardChoice::PayLife,
                ShardChoice::PayLife,
                ShardChoice::PayMana
            ],
        })
        .is_err());
    assert_eq!(r.state().players[0].mana_pool, before);
    assert_eq!(r.state().players[0].life, 3);
    assert_eq!(r.state().objects[&liege].zone, Zone::Hand);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::PhyrexianPayment { player: P0, .. }
    ));
    r.act(GameAction::SubmitPhyrexianChoices {
        choices: vec![
            ShardChoice::PayLife,
            ShardChoice::PayMana,
            ShardChoice::PayMana,
        ],
    })
    .expect("one life payment and both red units pay the full printed cost");
    assert_eq!(r.state().objects[&liege].zone, Zone::Stack);
    assert_eq!(r.state().objects[&liege].mana_spent_to_cast_amount, 3);
    assert_eq!(r.state().players[0].life, 1);
    r.advance_until_stack_empty();
    assert_eq!(r.state().objects[&liege].zone, Zone::Battlefield);
    assert_complete(&r, 0);
}

#[test]
fn toluz_keeps_a_payable_hybrid_suffix_with_ineligible_mana() {
    // CR 106.6 + CR 107.4e + CR 601.2h: W/U, U, U/B can use W/U/U.
    // The Lute's spell-only mana cannot pay for this creature. Eligible U=2
    // must not make the first hybrid strand the later strict U and U/B.
    const TOLUZ: &str = "When Toluz enters, it connives. (Draw a card, then discard a card. If you discarded a nonland card, put a +1/+1 counter on this creature.)\nWhenever you discard one or more cards, exile them from your graveyard.\nWhen Toluz dies, put the cards exiled with it into their owner's hand.";
    for (extra, krrik, pinned) in [
        (Some(ManaType::White), false, false),
        (Some(ManaType::Blue), false, false),
        (None, false, false),
        (Some(ManaType::White), true, false),
        (None, false, true),
        (Some(ManaType::Blue), false, true),
    ] {
        let mut s = board();
        if krrik {
            s.with_life(P0, 1);
            s.add_creature_from_oracle(P0, "K'rrik, Son of Yawgmoth", 2, 2,
                "({B/P} can be paid with either {B} or 2 life.)\nLifelink\nFor each {B} in a cost, you may pay 2 life rather than pay that mana.\nWhenever you cast a black spell, put a +1/+1 counter on K'rrik.")
                .as_legendary()
                .with_subtypes(vec!["Phyrexian", "Horror", "Minion"])
                .with_mana_cost(parse_mtgjson_mana_cost("{4}{B/P}{B/P}{B/P}"));
        }
        s.add_artifact_from_oracle(P0, "Resonating Lute", LUTE)
            .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}{R}"));
        let plains = s.add_basic_land(P0, ManaColor::White);
        let island_a = s.add_basic_land(P0, ManaColor::Blue);
        let island_b = s.add_basic_land(P0, ManaColor::Blue);
        let restricted_land =
            extra.map(|_| s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id());
        let toluz = s
            .add_creature_to_hand_from_oracle(P0, "Toluz, Clever Conductor", 3, 1, TOLUZ)
            .as_legendary()
            .with_subtypes(vec!["Human", "Rogue"])
            .with_mana_cost(parse_mtgjson_mana_cost("{W/U}{U}{U/B}"))
            .id();
        let mut r = s.build();
        evaluate_layers(r.state_mut());
        if krrik {
            assert!(
                engine::game::static_abilities::player_life_payment_colors(r.state(), P0)
                    .contains(ManaColor::Black)
            );
            assert_eq!(
                engine::game::life_costs::max_phyrexian_life_payments(r.state(), P0),
                0
            );
        }
        for (source, color) in [
            (plains, ManaType::White),
            (island_a, ManaType::Blue),
            (island_b, ManaType::Blue),
        ] {
            let (_, _, grouped) = legal_actions_full(r.state());
            let action = grouped[&source]
                .iter()
                .find(|action| {
                    matches!(action,
                    GameAction::TapLandForMana { selection, .. }
                        if selection.mana_type == color && selection.restrictions.is_empty())
                })
                .expect("the printed basic-land ability offers unrestricted mana")
                .clone();
            r.act(action).unwrap();
        }
        if let (Some(source), Some(color)) = (restricted_land, extra) {
            let (_, _, grouped) = legal_actions_full(r.state());
            let action = grouped[&source]
                .iter()
                .find(|action| {
                    matches!(action,
                    GameAction::TapLandForMana { selection, .. }
                        if selection.mana_type == color
                            && !selection.restrictions.is_empty()
                            && selection.atomic_combination.as_ref()
                                .is_some_and(|units| units.len() == 2))
                })
                .expect("the real Lute ability offers two restricted units")
                .clone();
            r.act(action).unwrap();
        }
        assert!([plains, island_a, island_b]
            .iter()
            .all(|id| r.state().objects[id].tapped));
        assert!(restricted_land.is_none_or(|id| r.state().objects[&id].tapped));
        assert!(activatable_mana_source_selections(r.state(), P0).is_empty());
        let before: Vec<_> = r.state().players[0].mana_pool.units().collect();
        assert_eq!(before.len(), 3 + 2 * usize::from(extra.is_some()));
        assert_eq!(
            before
                .iter()
                .filter(|unit| unit.restrictions.is_empty() && unit.color == ManaType::White)
                .count(),
            1
        );
        assert_eq!(
            before
                .iter()
                .filter(|unit| unit.restrictions.is_empty() && unit.color == ManaType::Blue)
                .count(),
            2
        );

        if pinned {
            let pip_id = before
                .iter()
                .find(|unit| unit.source_id == island_a)
                .unwrap()
                .pip_id;
            r.act(GameAction::CastSpell {
                object_id: toluz,
                card_id: r.state().objects[&toluz].card_id,
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Manual,
            })
            .unwrap();
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::ManaPayment { player: P0, .. }
            ));
            r.act(GameAction::SpendPoolMana { pip_id }).unwrap();
            assert!(r
                .state()
                .pending_cast
                .as_ref()
                .unwrap()
                .pinned_pool_units
                .contains(&pip_id));
            r.act(GameAction::PassPriority).unwrap();
            assert!(!r.state().players[0]
                .mana_pool
                .units()
                .any(|unit| unit.pip_id == pip_id));
        } else {
            r.cast(toluz).commit();
        }
        // Deliberately stop at the fully paid casting boundary; Toluz's
        // enters/connive resolution is not the behavior under test.
        assert_eq!(r.state().objects[&toluz].zone, Zone::Stack);
        // K'rrik's printed black-spell trigger is also on the stack.
        assert_eq!(r.state().stack.len(), 1 + usize::from(krrik));
        if krrik {
            assert_eq!(r.state().players[0].life, 1);
        }
        assert_eq!(r.state().objects[&toluz].mana_spent_to_cast_amount, 3);
        assert_eq!(
            r.state().objects[&toluz].mana_spent_source_snapshots.len(),
            3
        );
        let remaining: Vec<_> = r.state().players[0].mana_pool.units().collect();
        assert_eq!(remaining.len(), 2 * usize::from(extra.is_some()));
        assert!(remaining
            .iter()
            .all(|unit| Some(unit.source_id) == restricted_land
                && Some(unit.color) == extra
                && !unit.restrictions.is_empty()));
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    }
}

#[test]
fn zero_yield_counted_activation_refills_from_the_unplanned_lotus_blossom() {
    // CR 605.3b + CR 608.2h: Arbor's other creature disappears during Farm's
    // resolution. Its completed activation adds zero; Blossom must fund UU.
    for (depletion, with_blossom) in [(1, true), (2, true), (1, false)] {
        let mut s = board();
        let arbor = s.add_creature_from_oracle(P0, "Arbor Adherent", 2, 4,
            "{T}: Add one mana of any color.\n{T}: Add X mana of any one color, where X is the greatest toughness among other creatures you control.")
            .with_subtypes(vec!["Dog", "Druid"])
            .with_mana_cost(parse_mtgjson_mana_cost("{3}{G}")).id();
        let farm = s.add_land_from_oracle(P0, "Remote Farm",
            "This land enters tapped with two depletion counters on it.\n{T}, Remove a depletion counter from this land: Add {W}{W}. If there are no depletion counters on this land, sacrifice it.").id();
        s.with_counter(
            farm,
            CounterType::Generic("depletion".to_owned()),
            depletion,
        );
        let blossom = with_blossom.then(|| {
            let id = s.add_artifact_from_oracle(P0, "Lotus Blossom",
                "At the beginning of your upkeep, you may put a petal counter on this artifact.\n{T}, Sacrifice this artifact: Add X mana of any one color, where X is the number of petal counters on this artifact.")
                .with_mana_cost(parse_mtgjson_mana_cost("{2}")).id();
            s.with_counter(id, CounterType::Generic("petal".to_owned()), 2);
            id
        });
        let forests: Vec<_> = (0..5)
            .map(|_| s.add_basic_land(P0, ManaColor::Green))
            .collect();
        let awakening = spell(&mut s, "Awakening of Vitu-Ghazi", true,
            "Put nine +1/+1 counters on target land you control. It becomes a legendary 0/0 Elemental creature with haste named Vitu-Ghazi. It's still a land.", "{3}{G}{G}");
        let absorb = spell(
            &mut s,
            "Absorb",
            true,
            "Counter target spell. You gain 3 life.",
            "{W}{U}{U}",
        );
        let opt = s.add_spell_to_hand_from_oracle(P1, "Opt", true,
            "Scry 1. (Look at the top card of your library. You may put that card on the bottom.)\nDraw a card.")
            .with_mana_cost(parse_mtgjson_mana_cost("{U}")).id();
        s.add_basic_land(P1, ManaColor::Blue);
        let mut r = s.build();
        // This established Farm has untapped since entry. Only the dedicated
        // Forests fund the real animation spell, leaving the payment sources.
        r.state_mut().objects.get_mut(&farm).unwrap().tapped = false;
        for &forest in &forests {
            float_land(&mut r, forest, ManaType::Green);
        }
        r.cast(awakening)
            .target_object(farm)
            .resolve()
            .assert_zone(&[farm], Zone::Battlefield);
        assert_complete(&r, 0);
        assert!(forests.iter().all(|id| r.state().objects[id].tapped));
        assert!(r.state().objects[&farm]
            .card_types
            .core_types
            .contains(&engine::types::card_type::CoreType::Creature));
        assert_eq!(
            r.state().objects[&farm]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1),
            Some(&9)
        );
        let rows = activatable_mana_options(r.state(), arbor, P0);
        assert!(rows.iter().any(|row| row.mana_type == ManaType::Blue
            && row.ability_index == Some(1)
            && row
                .atomic_combination
                .as_ref()
                .is_some_and(|units| units == &vec![ManaType::Blue; 9])));
        if let Some(blossom) = blossom {
            assert!(activatable_mana_options(r.state(), blossom, P0)
                .iter()
                .any(|row| row.mana_type == ManaType::Blue
                    && row
                        .atomic_combination
                        .as_ref()
                        .is_some_and(|units| units == &[ManaType::Blue, ManaType::Blue])));
        }
        r.act(GameAction::PassPriority).unwrap();
        let mut target = r.cast(opt).commit();
        target.act(GameAction::PassPriority).unwrap();
        assert_eq!(target.state().objects[&opt].zone, Zone::Stack);
        assert!(matches!(
            target.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        if blossom.is_none() {
            // CR 601.2h: Farm's WW plus Arbor's eventual zero cannot pay WUU.
            assert!(target
                .cast(absorb)
                .target_object(opt)
                .try_resolve()
                .is_err());
            assert_eq!(target.state().objects[&absorb].zone, Zone::Hand);
            assert!(!target.state().objects[&farm].tapped);
            assert!(!target.state().objects[&arbor].tapped);
            assert!(target.state().players[0].mana_pool.is_empty());
            continue;
        }
        let blossom = blossom.unwrap();
        let payment = target.cast(absorb).target_object(opt).commit();
        assert_eq!(production_count(payment.events(), farm, ManaType::White), 2);
        assert_eq!(
            production_count(payment.events(), arbor, ManaType::Blue),
            if depletion == 1 { 0 } else { 9 }
        );
        assert_eq!(payment.events().iter().filter(|event| matches!(event,
            engine::types::events::GameEvent::AbilityActivated { source_id, .. } if *source_id == arbor)).count(), 1);
        assert!(payment.state().objects[&arbor].tapped);
        assert_eq!(
            production_count(payment.events(), blossom, ManaType::Blue),
            if depletion == 1 { 2 } else { 0 }
        );
        assert_eq!(
            payment.state().objects[&farm].zone,
            if depletion == 1 {
                Zone::Graveyard
            } else {
                Zone::Battlefield
            }
        );
        assert_eq!(
            payment.state().objects[&blossom].zone,
            if depletion == 1 {
                Zone::Graveyard
            } else {
                Zone::Battlefield
            }
        );
        // CR 601.2h: the real cast spends exactly three units after refresh.
        assert_eq!(
            payment.state().objects[&absorb].mana_spent_to_cast_amount,
            3
        );
        assert_eq!(
            payment.state().objects[&absorb]
                .mana_spent_source_snapshots
                .len(),
            3
        );
        assert_eq!(
            payment.state().players[0].mana_pool.total(),
            if depletion == 1 { 1 } else { 8 }
        );
        let resolved = payment.resolve();
        resolved.assert_zone(&[absorb, opt], Zone::Graveyard);
        resolved.assert_life_delta(P0, 3);
        drop(target);
        assert_complete(&r, if depletion == 1 { 1 } else { 8 });
    }
}

#[test]
fn printed_ulalek_uses_the_complete_colorless_hybrid_allocation() {
    // CR 107.4e + CR 601.2h: W/U/C/R/G pays all five printed hybrids.
    // Spending the sole C on C/W would strand the otherwise payable C/B.
    for (manual, last_color) in [
        (false, ManaColor::Green),
        (true, ManaColor::Green),
        (false, ManaColor::Red),
    ] {
        let mut s = board();
        let sources = [
            (
                s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id(),
                ManaType::Colorless,
            ),
            (s.add_basic_land(P0, ManaColor::White), ManaType::White),
            (s.add_basic_land(P0, ManaColor::Blue), ManaType::Blue),
            (s.add_basic_land(P0, ManaColor::Red), ManaType::Red),
            (s.add_basic_land(P0, last_color), ManaType::from(last_color)),
        ];
        let ulalek = s.add_creature_to_hand_from_oracle(P0, "Ulalek, Fused Atrocity", 2, 5,
            "Devoid (This card has no color.)\nWhenever you cast an Eldrazi spell, you may pay {C}{C}. If you do, copy all spells you control, then copy all other activated and triggered abilities you control. You may choose new targets for the copies. (Mana abilities can't be copied.)")
            .as_legendary().with_subtypes(vec!["Eldrazi"])
            .with_mana_cost(parse_mtgjson_mana_cost("{C/W}{C/U}{C/B}{C/R}{C/G}")).id();
        let mut r = s.build();
        for (source, color) in sources {
            float_land(&mut r, source, color);
        }
        assert!(sources.iter().all(|(id, _)| r.state().objects[id].tapped));
        assert_eq!(r.state().players[0].mana_pool.total(), 5);
        let colorless = r.state().players[0]
            .mana_pool
            .units()
            .find(|unit| unit.color == ManaType::Colorless)
            .unwrap()
            .pip_id;
        if last_color == ManaColor::Red {
            // There is still five mana, but C/B and C/G cannot share the sole C.
            let before = r.state().players[0].mana_pool.clone();
            assert!(r.cast(ulalek).try_resolve().is_err());
            assert_eq!(r.state().objects[&ulalek].zone, Zone::Hand);
            assert_eq!(r.state().players[0].mana_pool, before);
            assert_complete(&r, 5);
            continue;
        }
        if manual {
            r.act(GameAction::CastSpell {
                object_id: ulalek,
                card_id: r.state().objects[&ulalek].card_id,
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Manual,
            })
            .unwrap();
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::ManaPayment { player: P0, .. }
            ));
            // The pinned C is a unit preference. A complete assignment spends
            // it on C/B instead of the first hybrid (CR 107.4e).
            r.act(GameAction::SpendPoolMana { pip_id: colorless })
                .unwrap();
            r.act(GameAction::PassPriority).unwrap();
            assert_eq!(r.state().objects[&ulalek].zone, Zone::Stack);
            r.advance_until_stack_empty();
        } else {
            r.cast(ulalek)
                .resolve()
                .assert_zone(&[ulalek], Zone::Battlefield);
        }
        assert_eq!(r.state().objects[&ulalek].zone, Zone::Battlefield);
        assert_eq!(r.state().objects[&ulalek].mana_spent_to_cast_amount, 5);
        assert_eq!(
            r.state().objects[&ulalek].mana_spent_source_snapshots.len(),
            5
        );
        assert_complete(&r, 0);
    }
}

#[test]
fn printed_ulalek_auto_pays_with_karoo_and_dual_lands() {
    let mut s = board();
    let karoo = s
        .add_land_from_oracle(
            P0,
            "Karoo",
            "This land enters tapped.\nWhen this land enters, sacrifice it unless you return an untapped Plains you control to its owner's hand.\n{T}: Add {C}{W}.",
        )
        .id();
    let swamp = s.add_basic_land(P0, ManaColor::Black);
    let steam_vents = s
        .add_land(P0, "Steam Vents")
        .with_subtypes(vec!["Island", "Mountain"])
        .from_oracle_text("({T}: Add {U} or {R}.)\nAs this land enters, you may pay 2 life. If you don't, it enters tapped.")
        .id();
    let breeding_pool = s
        .add_land(P0, "Breeding Pool")
        .with_subtypes(vec!["Forest", "Island"])
        .from_oracle_text("({T}: Add {G} or {U}.)\nAs this land enters, you may pay 2 life. If you don't, it enters tapped.")
        .id();
    let ulalek = s.add_creature_to_hand_from_oracle(P0, "Ulalek, Fused Atrocity", 2, 5,
        "Devoid (This card has no color.)\nWhenever you cast an Eldrazi spell, you may pay {C}{C}. If you do, copy all spells you control, then copy all other activated and triggered abilities you control. You may choose new targets for the copies. (Mana abilities can't be copied.)")
        .as_legendary().with_subtypes(vec!["Eldrazi"])
        .with_mana_cost(parse_mtgjson_mana_cost("{C/W}{C/U}{C/B}{C/R}{C/G}")).id();
    let mut r = s.build();
    let lands = [karoo, swamp, steam_vents, breeding_pool];
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    assert!(lands.iter().all(|id| !r.state().objects[id].tapped));

    // CR 107.4e + CR 601.2g + CR 601.2h: the four lands can supply all
    // five hybrids by spending Karoo's colorless mana on the missing color.
    let (_, _, grouped) = legal_actions_full(r.state());
    let cast = grouped
        .get(&ulalek)
        .into_iter()
        .flatten()
        .find(|action| {
            matches!(action, GameAction::CastSpell {
            object_id,
            payment_mode: CastPaymentMode::Auto,
            ..
        } if *object_id == ulalek)
        })
        .expect("Auto should offer Ulalek with Karoo, Swamp, Steam Vents, and Breeding Pool");
    r.act(cast.clone()).unwrap();
    assert_eq!(r.state().objects[&ulalek].zone, Zone::Stack);
    r.advance_until_stack_empty();

    assert_eq!(r.state().objects[&ulalek].zone, Zone::Battlefield);
    assert!(lands.iter().all(|id| r.state().objects[id].tapped));
    assert_eq!(r.state().objects[&ulalek].mana_spent_to_cast_amount, 5);
    assert_complete(&r, 0);
}

#[test]
fn printed_ulalek_auto_pays_with_commons_basilica_and_triome() {
    assert_ulalek_auto_pays_with_commons_basilica_and_triome(false);
}

#[test]
fn printed_ulalek_auto_ignores_wild_growth_on_opponents_forest() {
    assert_ulalek_auto_pays_with_commons_basilica_and_triome(true);
}

fn assert_ulalek_auto_pays_with_commons_basilica_and_triome(opponent_wild_growth: bool) {
    let mut s = board();
    let enchanted_forest = opponent_wild_growth.then(|| {
        let forest = s.add_basic_land(P1, ManaColor::Green);
        let growth = s
            .add_enchantment_from_oracle(P1, "Wild Growth", WILD_GROWTH)
            .with_subtypes(vec!["Aura"])
            .with_mana_cost(parse_mtgjson_mana_cost("{G}"))
            .id();
        (forest, growth)
    });
    s.with_library_top(P0, &["Island"; 10]);
    s.with_library_top(P1, &["Island"; 10]);
    let island = s.add_basic_land(P0, ManaColor::Blue);
    let commons = s
        .add_land_to_hand(P0, "Guildless Commons")
        .from_oracle_text("This land enters tapped.\nWhen this land enters, return a land you control to its owner's hand.\n{T}: Add {C}{C}.")
        .id();
    let basilica = s
        .add_land_to_hand(P0, "Orzhov Basilica")
        .from_oracle_text("This land enters tapped.\nWhen this land enters, return a land you control to its owner's hand.\n{T}: Add {W}{B}.")
        .id();
    let triome = s
        .add_land_to_hand(P0, "Ketria Triome")
        .with_subtypes(vec!["Forest", "Island", "Mountain"])
        .from_oracle_text("({T}: Add {G}, {U}, or {R}.)\nThis land enters tapped.\nCycling {3} ({3}, Discard this card: Draw a card.)")
        .id();
    let ulalek = s.add_creature_to_hand_from_oracle(P0, "Ulalek, Fused Atrocity", 2, 5,
        "Devoid (This card has no color.)\nWhenever you cast an Eldrazi spell, you may pay {C}{C}. If you do, copy all spells you control, then copy all other activated and triggered abilities you control. You may choose new targets for the copies. (Mana abilities can't be copied.)")
        .as_legendary().with_subtypes(vec!["Eldrazi"])
        .with_mana_cost(parse_mtgjson_mana_cost("{C/W}{C/U}{C/B}{C/R}{C/G}")).id();
    let mut r = s.build();
    if let Some((forest, growth)) = enchanted_forest {
        engine::game::effects::attach::attach_to(r.state_mut(), growth, forest);
    }
    for land in [commons, island, basilica, island, triome] {
        r.act(GameAction::PlayLand {
            object_id: land,
            card_id: r.state().objects[&land].card_id,
        })
        .unwrap();
        assert_eq!(r.state().objects[&land].zone, Zone::Battlefield);
        if [commons, basilica].contains(&land) {
            assert!(r.state().objects[&land].tapped);
            assert_eq!(r.state().stack.len(), 1);
            r.advance_until_stack_empty();
            let WaitingFor::EffectZoneChoice {
                player: P0,
                zone: Zone::Battlefield,
                cards,
                count: 1,
                min_count: 1,
                ..
            } = &r.state().waiting_for
            else {
                panic!("expected a land to return, got {:?}", r.state().waiting_for);
            };
            assert!(cards.contains(&island));
            r.act(GameAction::SelectCards {
                cards: vec![island],
            })
            .unwrap();
            assert_eq!(r.state().objects[&island].zone, Zone::Hand);
        }
        let next_turn = r.state().turn_number + 1;
        let next_own_main = |r: &GameRunner| {
            r.state().turn_number >= next_turn
                && r.state().active_player == P0
                && r.state().phase == Phase::PreCombatMain
                && matches!(r.state().waiting_for, WaitingFor::Priority { player: P0 })
        };
        for _ in 0..100 {
            if next_own_main(&r) {
                break;
            }
            let action = match &r.state().waiting_for {
                WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                    attacks: Vec::new(),
                    bands: Vec::new(),
                },
                WaitingFor::DiscardToHandSize { count, cards, .. } => {
                    let filler: Vec<_> = cards
                        .iter()
                        .copied()
                        .filter(|id| ![commons, basilica, island, triome, ulalek].contains(id))
                        .take(*count)
                        .collect();
                    assert_eq!(filler.len(), *count);
                    GameAction::SelectCards { cards: filler }
                }
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                other => {
                    panic!("unexpected prompt while advancing to the next land play: {other:?}")
                }
            };
            r.act(action).unwrap();
        }
        assert!(next_own_main(&r));
    }
    let lands = [commons, basilica, island, triome];
    assert!(lands.iter().all(|id| {
        let land = &r.state().objects[id];
        land.zone == Zone::Battlefield && !land.tapped
    }));
    assert_eq!(r.state().players[0].mana_pool.total(), 0);

    if let Some((forest, growth)) = enchanted_forest {
        assert_eq!(r.state().objects[&growth].zone, Zone::Battlefield);
        assert_eq!(
            r.state().objects[&growth].attached_to,
            Some(AttachTarget::Object(forest))
        );
    }

    // CR 107.4e + CR 601.2g + CR 601.2h: match Commons' two colorless
    // mana to the blue and green hybrids, with Basilica supplying W/B.
    let (_, _, grouped) = legal_actions_full(r.state());
    let cast = grouped
        .get(&ulalek)
        .into_iter()
        .flatten()
        .find(|action| {
            matches!(action, GameAction::CastSpell {
            object_id,
            payment_mode: CastPaymentMode::Auto,
            ..
        } if *object_id == ulalek)
        })
        .expect("Auto should offer Ulalek using Commons, Basilica, and Triome");
    r.act(cast.clone()).unwrap();
    assert_eq!(r.state().objects[&ulalek].zone, Zone::Stack);
    r.advance_until_stack_empty();

    assert_eq!(r.state().objects[&ulalek].zone, Zone::Battlefield);
    assert!([commons, basilica, triome]
        .iter()
        .all(|id| r.state().objects[id].tapped));
    assert!(!r.state().objects[&island].tapped);
    assert_eq!(r.state().objects[&ulalek].mana_spent_to_cast_amount, 5);
    assert_complete(&r, 0);
}

#[test]
fn colorless_hybrid_preview_preserves_life_choices_raw_indices_and_snow() {
    // Supplemental cost, not a claimed printing: Astrolabe supplies S, Ulalek
    // the five hybrids, K'rrik B/P, and Birthing Pod G/P.
    // CR 107.4e + CR 107.4f + CR 107.4h:
    // preserve B for its mana choice and the sole Snow pip for S; G/P pays life.
    for life in [3, 1] {
        let mut s = board();
        s.with_life(P0, life);
        let snow = s.add_land_from_oracle(P0, "Faceless Haven",
            "{T}: Add {C}.\n{S}{S}{S}: This land becomes a 4/3 creature with vigilance and all creature types until end of turn. It's still a land. ({S} can be paid with one mana from a snow source.)")
            .as_snow().id();
        let sources = [
            (
                s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id(),
                ManaType::Colorless,
            ),
            (s.add_basic_land(P0, ManaColor::White), ManaType::White),
            (s.add_basic_land(P0, ManaColor::Blue), ManaType::Blue),
            (s.add_basic_land(P0, ManaColor::Red), ManaType::Red),
            (s.add_basic_land(P0, ManaColor::Green), ManaType::Green),
            (s.add_basic_land(P0, ManaColor::Black), ManaType::Black),
            (snow, ManaType::Colorless),
        ];
        let cost = parse_mtgjson_mana_cost("{C/W}{C/U}{C/B}{C/R}{C/G}{B/P}{G/P}{S}");
        let astrolabe = s.add_artifact_to_hand_from_oracle(P0, "Arcum's Astrolabe",
            "({S} can be paid with one mana from a snow source.)\nWhen this artifact enters, draw a card.\n{1}, {T}: Add one mana of any color.")
            .as_snow().with_mana_cost(cost.clone()).id();
        let mut r = s.build();
        for (source, color) in sources {
            float_land(&mut r, source, color);
        }
        assert!(sources.iter().all(|(id, _)| r.state().objects[id].tapped));
        assert_eq!(r.state().players[0].mana_pool.total(), 7);
        assert_eq!(r.state().players[0].mana_pool.units()
            .filter(|unit| unit.supertype == Some(ManaSupertype::Snow) && unit.source_id == snow).count(), 1);
        let pool = r.state().players[0].mana_pool.clone();
        let result = r.act(GameAction::CastSpell {
            object_id: astrolabe,
            card_id: r.state().objects[&astrolabe].card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        });
        if life == 1 {
            // CR 601.2h: eight symbols cannot consume the seven units without
            // an allowed life payment; rejection preserves the actual pool.
            assert!(result.is_err());
            assert_eq!(r.state().objects[&astrolabe].zone, Zone::Hand);
            assert_eq!(r.state().players[0].mana_pool, pool);
            assert_eq!(r.state().players[0].life, 1);
            assert_complete(&r, 7);
            continue;
        }
        result.unwrap();
        let WaitingFor::PhyrexianPayment {
            player,
            spell_object,
            shards,
        } = &r.state().waiting_for
        else {
            panic!("the real cast must offer the suffix's Phyrexian choices");
        };
        assert_eq!(*player, P0);
        assert_eq!(*spell_object, astrolabe);
        assert_eq!(shards.len(), 2);
        assert_eq!(
            (shards[0].shard_index, shards[0].options),
            (5, ShardOptions::ManaOrLife)
        );
        assert_eq!(
            (shards[1].shard_index, shards[1].options),
            (6, ShardOptions::LifeOnly)
        );
        r.act(GameAction::SubmitPhyrexianChoices {
            choices: vec![ShardChoice::PayMana, ShardChoice::PayLife],
        })
        .unwrap();
        assert_eq!(r.state().objects[&astrolabe].zone, Zone::Stack);
        assert_eq!(r.state().objects[&astrolabe].mana_spent_to_cast_amount, 7);
        assert_eq!(r.state().players[0].life, 1);
        assert!(r.state().players[0].mana_pool.is_empty());
        let library_before = r.state().players[0].library.len();
        r.advance_until_stack_empty();
        assert_eq!(r.state().objects[&astrolabe].zone, Zone::Battlefield);
        assert_eq!(r.state().players[0].library.len(), library_before - 1);
        assert_complete(&r, 0);
    }
}

#[test]
fn fixed_one_lantern_grants_pay_the_printed_mixed_hybrid_spell() {
    let mut s = board();
    let lantern = s.add_artifact_from_oracle(P0, "Chromatic Lantern",
        "Lands you control have \"{T}: Add one mana of any color.\"\n{T}: Add one mana of any color.")
        .with_mana_cost(parse_mtgjson_mana_cost("{3}")).id();
    let forests: Vec<_> = (0..5)
        .map(|_| s.add_basic_land(P0, ManaColor::Green))
        .collect();
    let ulalek = s.add_creature_to_hand_from_oracle(P0, "Ulalek, Fused Atrocity", 2, 5,
        "Devoid (This card has no color.)\nWhenever you cast an Eldrazi spell, you may pay {C}{C}. If you do, copy all spells you control, then copy all other activated and triggered abilities you control. You may choose new targets for the copies. (Mana abilities can't be copied.)")
        .as_legendary().with_subtypes(vec!["Eldrazi"])
        .with_mana_cost(parse_mtgjson_mana_cost("{C/W}{C/U}{C/B}{C/R}{C/G}")).id();
    let mut r = s.build();
    // Lantern is an established, already tapped permanent; only the Forests
    // are available to fund this cast.
    r.state_mut().objects.get_mut(&lantern).unwrap().tapped = true;
    evaluate_layers(r.state_mut());
    for &forest in &forests {
        assert!(activatable_land_mana_options(r.state(), forest, P0)
            .iter()
            .any(|row| row.mana_type == ManaType::Blue
                && row.atomic_combination.is_none()
                && row.ability_index.is_some()));
    }
    // CR 106.3 + CR 107.4e: the grant supplies the Forest-produced W/U/B/R.
    // CR 305.6: the fifth Forest may supply G natively or through the grant.
    let payment = r.cast(ulalek).commit();
    assert!(forests.iter().all(|id| payment.state().objects[id].tapped));
    assert!(payment.state().objects[&lantern].tapped);
    for color in [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
    ] {
        assert_eq!(
            forests
                .iter()
                .map(|&forest| production_count(payment.events(), forest, color))
                .sum::<usize>(),
            1
        );
    }
    for &forest in &forests {
        assert_eq!(
            payment
                .events()
                .iter()
                .filter(|event| matches!(event,
            engine::types::events::GameEvent::ManaAdded { source_id, .. } if *source_id == forest))
                .count(),
            1
        );
        // CR 601.2h: each Forest's one produced unit is actually spent.
        assert_eq!(
            payment.state().objects[&ulalek]
                .mana_spent_source_snapshots
                .iter()
                .filter(|snapshot| snapshot.source_id == forest)
                .count(),
            1
        );
    }
    assert_eq!(payment.state().objects[&ulalek].zone, Zone::Stack);
    assert_eq!(
        payment.state().objects[&ulalek].mana_spent_to_cast_amount,
        5
    );
    assert!(payment.state().players[0].mana_pool.is_empty());
    payment.resolve().assert_zone(&[ulalek], Zone::Battlefield);
    assert_complete(&r, 0);
}

#[test]
fn conditional_counted_bundle_refills_after_its_power_condition_disappears() {
    // CR 605.3b + CR 608.2h: Remote Farm's complete resolution sacrifices
    // the animated land before Caryatid reads its four-power condition.
    for depletion in [1, 2] {
        let mut s = board();
        let caryatid = s.add_creature_from_oracle(P0, "Ilysian Caryatid", 1, 1,
            "{T}: Add one mana of any color. If you control a creature with power 4 or greater, add two mana of any one color instead.")
            .with_subtypes(vec!["Plant"]).with_mana_cost(parse_mtgjson_mana_cost("{1}{G}")).id();
        let farm = s.add_land_from_oracle(P0, "Remote Farm",
            "This land enters tapped with two depletion counters on it.\n{T}, Remove a depletion counter from this land: Add {W}{W}. If there are no depletion counters on this land, sacrifice it.").id();
        s.with_counter(
            farm,
            CounterType::Generic("depletion".to_owned()),
            depletion,
        );
        let island = s.add_basic_land(P0, ManaColor::Blue);
        let forests: Vec<_> = (0..5)
            .map(|_| s.add_basic_land(P0, ManaColor::Green))
            .collect();
        let awakening = spell(&mut s, "Awakening of Vitu-Ghazi", true,
            "Put nine +1/+1 counters on target land you control. It becomes a legendary 0/0 Elemental creature with haste named Vitu-Ghazi. It's still a land.", "{3}{G}{G}");
        let absorb = spell(
            &mut s,
            "Absorb",
            true,
            "Counter target spell. You gain 3 life.",
            "{W}{U}{U}",
        );
        let opt = s.add_spell_to_hand_from_oracle(P1, "Opt", true,
            "Scry 1. (Look at the top card of your library. You may put that card on the bottom.)\nDraw a card.")
            .with_mana_cost(parse_mtgjson_mana_cost("{U}")).id();
        s.add_basic_land(P1, ManaColor::Blue);
        let mut r = s.build();
        // An established Farm has untapped on a later turn; its remaining
        // depletion counters above describe either side of the last-use case.
        r.state_mut().objects.get_mut(&farm).unwrap().tapped = false;
        // Float only these printed Forest abilities so the setup spell cannot
        // consume Remote Farm, Caryatid or the Island needed by the payment.
        for forest in &forests {
            let (_, _, grouped) = legal_actions_full(r.state());
            let action = grouped[forest]
                .iter()
                .find(|action| {
                    matches!(action,
                GameAction::TapLandForMana { selection, .. } if selection.mana_type == ManaType::Green)
                })
                .unwrap()
                .clone();
            r.act(action).unwrap();
        }
        r.cast(awakening)
            .target_object(farm)
            .resolve()
            .assert_zone(&[farm], Zone::Battlefield);
        assert_complete(&r, 0);
        assert!(forests.iter().all(|id| r.state().objects[id].tapped));
        assert!(r.state().objects[&farm]
            .card_types
            .core_types
            .contains(&engine::types::card_type::CoreType::Creature));
        assert_eq!(
            r.state().objects[&farm]
                .counters(Reader::Outside)
                .get(&CounterType::Generic("depletion".to_owned())),
            Some(&depletion)
        );
        assert!(activatable_mana_options(r.state(), caryatid, P0)
            .iter()
            .any(|row| row.object_id == caryatid
                && row.mana_type == ManaType::Blue
                && row
                    .atomic_combination
                    .as_ref()
                    .is_some_and(|units| units == &[ManaType::Blue, ManaType::Blue])));
        assert!(activatable_land_mana_options(r.state(), farm, P0)
            .iter()
            .any(|row| row.mana_type == ManaType::White
                && row
                    .atomic_combination
                    .as_ref()
                    .is_some_and(|units| units == &[ManaType::White, ManaType::White])));
        assert!(!r.state().objects[&island].tapped);
        r.act(GameAction::PassPriority).unwrap();
        let mut target = r.cast(opt).commit();
        target.act(GameAction::PassPriority).unwrap();
        let payment = target.cast(absorb).target_object(opt).commit();
        assert_eq!(production_count(payment.events(), farm, ManaType::White), 2);
        assert_eq!(
            production_count(payment.events(), caryatid, ManaType::Blue),
            if depletion == 1 { 1 } else { 2 }
        );
        assert_eq!(
            production_count(payment.events(), island, ManaType::Blue),
            usize::from(depletion == 1)
        );
        assert_eq!(payment.state().objects[&island].tapped, depletion == 1);
        assert_eq!(
            payment.state().objects[&farm].zone,
            if depletion == 1 {
                Zone::Graveyard
            } else {
                Zone::Battlefield
            }
        );
        assert_eq!(
            payment.state().objects[&absorb].mana_spent_to_cast_amount,
            3
        );
        assert_eq!(payment.state().players[0].mana_pool.total(), 1);
        let resolved = payment.resolve();
        resolved.assert_zone(&[absorb, opt], Zone::Graveyard);
        resolved.assert_life_delta(P0, 3);
        assert_complete(&r, 1);
    }
}

#[test]
fn restricted_lute_alternatives_preserve_native_mountain_activation_rows() {
    // Preservation control for mixed projected/scalar snapshots. CR 106.6:
    // Lute's instant/sorcery-only mana cannot pay Shivan Dragon's ability.
    let mut s = board();
    s.add_artifact_from_oracle(P0, "Resonating Lute", LUTE)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}{R}"));
    let mountains: Vec<_> = (0..16)
        .map(|_| s.add_basic_land(P0, ManaColor::Red))
        .collect();
    let dragon = s
        .add_creature_from_oracle(
            P0,
            "Shivan Dragon",
            5,
            5,
            "Flying\n{R}: This creature gets +1/+0 until end of turn.",
        )
        .with_subtypes(vec!["Dragon"])
        .with_mana_cost(parse_mtgjson_mana_cost("{4}{R}{R}"))
        .id();
    let mut r = s.build();
    evaluate_layers(r.state_mut());
    let rows = activatable_land_mana_options(r.state(), mountains[0], P0);
    let native = rows
        .iter()
        .find(|row| {
            row.mana_type == ManaType::Red
                && row.atomic_combination.is_none()
                && row.restrictions.is_empty()
        })
        .unwrap();
    let granted = rows
        .iter()
        .find(|row| {
            row.mana_type == ManaType::Red
                && row
                    .atomic_combination
                    .as_ref()
                    .is_some_and(|units| units.len() == 2)
                && !row.restrictions.is_empty()
        })
        .unwrap();
    assert_ne!(native.ability_index, granted.ability_index);
    let abilities = activated_ability_definitions(r.state(), dragon);
    assert_eq!(abilities.len(), 1);
    let index = abilities[0].0;
    for paid in 1..=4 {
        let outcome = r.activate(dragon, index).resolve();
        assert_eq!(
            mountains
                .iter()
                .map(|source| production_count(outcome.events(), *source, ManaType::Red))
                .sum::<usize>(),
            1
        );
        assert_eq!(
            mountains
                .iter()
                .filter(|id| r.state().objects[id].tapped)
                .count(),
            paid
        );
        assert_complete(&r, 0);
    }
}

#[test]
fn live_life_total_bundle_refills_only_the_actual_absorb_shortfall() {
    for life in [2, 3] {
        let mut s = board();
        s.with_life(P0, life);
        let wastes = s
            .add_land_from_oracle(
                P0,
                "Adarkar Wastes",
                "{T}: Add {C}.\n{T}: Add {W} or {U}. This land deals 1 damage to you.",
            )
            .id();
        let sanctum = s.add_land_from_oracle(P0, "Sanctum of the Sun",
            "(Transforms from Azor's Gateway.)\n{T}: Add X mana of any one color, where X is your life total.").as_legendary().id();
        let island = s.add_basic_land(P0, ManaColor::Blue);
        let opponent_island = s.add_basic_land(P1, ManaColor::Blue);
        let opt = s.add_spell_to_hand_from_oracle(P1, "Opt", true,
            "Scry 1. (Look at the top card of your library. You may put that card on the bottom.)\nDraw a card.")
            .with_mana_cost(parse_mtgjson_mana_cost("{U}")).id();
        let absorb = spell(
            &mut s,
            "Absorb",
            true,
            "Counter target spell. You gain 3 life.",
            "{W}{U}{U}",
        );
        let mut r = s.build();
        assert!(activatable_land_mana_options(r.state(), sanctum, P0)
            .iter()
            .any(|row| row.mana_type == ManaType::Blue
                && row
                    .atomic_combination
                    .as_ref()
                    .is_some_and(|units| units.len() == life as usize)));
        r.act(GameAction::PassPriority).unwrap();
        let mut opt_cast = r.cast(opt).commit();
        assert_eq!(opt_cast.state().stack.len(), 1);
        opt_cast.act(GameAction::PassPriority).unwrap();
        assert!(matches!(
            opt_cast.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        let payment = opt_cast.cast(absorb).target_object(opt).commit();
        // CR 120.3a + CR 608.2h: Wastes deals its damage before Sanctum
        // reads life. A completed live bundle triggers one residual refresh.
        assert_eq!(payment.state().players[0].life, life - 1);
        assert_eq!(
            production_count(payment.events(), wastes, ManaType::White),
            1
        );
        assert_eq!(
            production_count(payment.events(), sanctum, ManaType::Blue),
            (life - 1) as usize
        );
        assert_eq!(
            production_count(payment.events(), island, ManaType::Blue),
            usize::from(life == 2)
        );
        assert_eq!(
            production_count(payment.events(), opponent_island, ManaType::Blue),
            0
        );
        assert_eq!(payment.state().objects[&island].tapped, life == 2);
        // CR 601.2h: the printed W/U/U cost is fully spent at commitment.
        assert_eq!(
            payment.state().objects[&absorb].mana_spent_to_cast_amount,
            3
        );
        assert_eq!(
            payment.state().objects[&absorb]
                .mana_spent_source_snapshots
                .len(),
            3
        );
        assert_eq!(payment.state().players[0].mana_pool.total(), 0);
        payment
            .resolve()
            .assert_zone(&[absorb, opt], Zone::Graveyard);
        assert_eq!(opt_cast.state().players[0].life, life + 2);
        drop(opt_cast);
        assert_complete(&r, 0);
    }
}

#[test]
fn absorb_without_a_source_for_both_colors_is_refused_before_payment() {
    let mut s = board();
    s.with_life(P0, 2);
    let sanctum = s.add_land_from_oracle(P0, "Sanctum of the Sun",
        "(Transforms from Azor's Gateway.)\n{T}: Add X mana of any one color, where X is your life total.").as_legendary().id();
    let island = s.add_basic_land(P0, ManaColor::Blue);
    s.add_basic_land(P1, ManaColor::Blue);
    let opt = s.add_spell_to_hand_from_oracle(P1, "Opt", true,
        "Scry 1. (Look at the top card of your library. You may put that card on the bottom.)\nDraw a card.")
        .with_mana_cost(parse_mtgjson_mana_cost("{U}")).id();
    let absorb = spell(
        &mut s,
        "Absorb",
        true,
        "Counter target spell. You gain 3 life.",
        "{W}{U}{U}",
    );
    let mut r = s.build();
    let rows = activatable_land_mana_options(r.state(), sanctum, P0);
    assert!([ManaType::White, ManaType::Blue]
        .iter()
        .all(|color| rows.iter().any(|row| row.mana_type == *color
            && row
                .atomic_combination
                .as_ref()
                .is_some_and(|units| units.len() == 2))));
    r.act(GameAction::PassPriority).unwrap();
    let mut opt_cast = r.cast(opt).commit();
    opt_cast.act(GameAction::PassPriority).unwrap();
    let result = opt_cast.cast(absorb).target_object(opt).try_resolve();
    // CR 601.2h: two same-color Sanctum units plus one U cannot pay W/U/U.
    assert!(result.is_err());
    assert_eq!(opt_cast.state().stack.len(), 1);
    assert_eq!(opt_cast.state().objects[&absorb].zone, Zone::Hand);
    assert!([sanctum, island]
        .iter()
        .all(|id| !opt_cast.state().objects[id].tapped));
    assert!(opt_cast.state().players[0].mana_pool.is_empty());
}

#[test]
fn manual_sanctum_first_preserves_the_live_color_prompt_and_payment() {
    let mut s = board();
    s.with_life(P0, 2);
    let sanctum = s.add_land_from_oracle(P0, "Sanctum of the Sun",
        "(Transforms from Azor's Gateway.)\n{T}: Add X mana of any one color, where X is your life total.").as_legendary().id();
    let wastes = s
        .add_land_from_oracle(
            P0,
            "Adarkar Wastes",
            "{T}: Add {C}.\n{T}: Add {W} or {U}. This land deals 1 damage to you.",
        )
        .id();
    s.add_basic_land(P1, ManaColor::Blue);
    let opt = s.add_spell_to_hand_from_oracle(P1, "Opt", true,
        "Scry 1. (Look at the top card of your library. You may put that card on the bottom.)\nDraw a card.")
        .with_mana_cost(parse_mtgjson_mana_cost("{U}")).id();
    let absorb = spell(
        &mut s,
        "Absorb",
        true,
        "Counter target spell. You gain 3 life.",
        "{W}{U}{U}",
    );
    let mut r = s.build();
    r.act(GameAction::PassPriority).unwrap();
    r.cast(opt).commit();
    r.act(GameAction::PassPriority).unwrap();
    let index = assert_any_one(&r, sanctum);
    r.act(GameAction::ActivateAbility {
        source_id: sanctum,
        ability_index: index,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    choose_color(&mut r, ManaType::Blue);
    // CR 608.2d + CR 608.2h: manual Sanctum-first measures two life
    // before Wastes deals its damage. It remains a legal independent order.
    assert_eq!(
        r.state().players[0].mana_pool.count_color(ManaType::Blue),
        2
    );
    assert_eq!(r.state().players[0].life, 2);
    float_land(&mut r, wastes, ManaType::White);
    assert_eq!(r.state().players[0].life, 1);
    r.cast(absorb)
        .target_object(opt)
        .resolve()
        .assert_zone(&[opt, absorb], Zone::Graveyard);
    assert_eq!(r.state().players[0].life, 4);
    assert_complete(&r, 0);
}

#[test]
fn partial_snow_hybrid_pool_chooses_the_residual_the_board_can_fund() {
    // Supplemental component-composition costs: Astrolabe's S, Familiar's
    // W/U and Ulalek's C/U; no printing combines these with the strict U.
    for colorless_hybrid in [false, true] {
        for spare_kind in [0, 1, 2] {
            for snow_first in [false, true] {
                let mut s = board();
                let snow = if colorless_hybrid {
                    s.add_land_from_oracle(P0, "Faceless Haven", "{T}: Add {C}.\n{S}{S}{S}: This land becomes a 4/3 creature with vigilance and all creature types until end of turn. It's still a land. ({S} can be paid with one mana from a snow source.)").as_snow().id()
                } else {
                    s.add_land_from_oracle(P0, "Snow-Covered Plains", "({T}: Add {W}.)")
                        .as_snow()
                        .with_subtypes(vec!["Plains"])
                        .id()
                };
                let island = s.add_basic_land(P0, ManaColor::Blue);
                let spare = match spare_kind {
                    0 => None,
                    1 => Some(s.add_basic_land(P0, ManaColor::Blue)),
                    _ => Some(s.add_land_from_oracle(P0, "Faceless Haven", "{T}: Add {C}.\n{S}{S}{S}: This land becomes a 4/3 creature with vigilance and all creature types until end of turn. It's still a land. ({S} can be paid with one mana from a snow source.)").as_snow().id()),
                };
                let symbol = if colorless_hybrid { "{C/U}" } else { "{W/U}" };
                let cost = if snow_first {
                    format!("{{S}}{symbol}{{U}}")
                } else {
                    format!("{symbol}{{S}}{{U}}")
                };
                let astrolabe = s.add_artifact_to_hand_from_oracle(P0, "Arcum's Astrolabe",
                    "({S} can be paid with one mana from a snow source.)\nWhen this artifact enters, draw a card.\n{1}, {T}: Add one mana of any color.")
                    .as_snow().with_mana_cost(parse_mtgjson_mana_cost(&cost)).id();
                let mut r = s.build();
                finish_snow_forest(&mut r, snow);
                if spare_kind == 2 {
                    finish_snow_forest(&mut r, spare.unwrap());
                }
                evaluate_layers(r.state_mut());
                float_land(
                    &mut r,
                    snow,
                    if colorless_hybrid {
                        ManaType::Colorless
                    } else {
                        ManaType::White
                    },
                );
                float_land(&mut r, island, ManaType::Blue);
                let pool = &r.state().players[0].mana_pool;
                assert_eq!(pool.total(), 2);
                assert_eq!(
                    pool.units()
                        .filter(|unit| unit.source_id == snow
                            && unit.supertype == Some(ManaSupertype::Snow))
                        .count(),
                    1
                );
                if let Some(spare) = spare {
                    assert!(!r.state().objects[&spare].tapped);
                }
                // CR 107.4e + CR 107.4h: the legal allocation depends on
                // the remaining source; both complementary boards must pay.
                if let Some(spare) = spare {
                    r.cast(astrolabe).resolve().assert_hand_drawn(P0, 1);
                    assert_eq!(r.state().objects[&astrolabe].zone, Zone::Battlefield);
                    assert!(r.state().objects[&spare].tapped);
                    assert_complete(&r, 0);
                } else {
                    // CR 601.2h: the reached pool has only two units for
                    // three symbols when there is no complementary source.
                    assert!(r.cast(astrolabe).try_resolve().is_err());
                    assert_eq!(r.state().objects[&astrolabe].zone, Zone::Hand);
                    assert_complete(&r, 2);
                }
            }
        }
    }
}

fn float_land(
    r: &mut GameRunner,
    source: ObjectId,
    color: ManaType,
) -> Vec<engine::types::events::GameEvent> {
    let (_, _, grouped) = legal_actions_full(r.state());
    let action = grouped[&source]
        .iter()
        .find(|action| {
            matches!(action,
        GameAction::TapLandForMana { selection, .. } if selection.mana_type == color)
        })
        .expect("the printed land offers its selected public mana action")
        .clone();
    r.act(action).unwrap().events
}

fn production_count(
    events: &[engine::types::events::GameEvent],
    source: ObjectId,
    color: ManaType,
) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(event,
        engine::types::events::GameEvent::ManaAdded { source_id, mana_type, .. }
        if *source_id == source && *mana_type == color)
        })
        .count()
}

#[test]
fn scalar_counted_output_keeps_the_separate_same_color_snow_producer() {
    for ice_land in [None, Some(false), Some(true)] {
        let mut s = board();
        let owl = owl(&mut s);
        let setup_snow = s
            .add_land_from_oracle(P0, "Snow-Covered Island", "({T}: Add {U}.)")
            .as_snow()
            .with_subtypes(vec!["Island"])
            .id();
        let setup_c = s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id();
        let floating = [
            s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id(),
            s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id(),
            s.add_basic_land(P0, ManaColor::White),
            s.add_basic_land(P0, ManaColor::Red),
        ];
        let signet = s
            .add_artifact_from_oracle(P0, "Dimir Signet", "{1}, {T}: Add {U}{B}.")
            .with_mana_cost(parse_mtgjson_mana_cost("{2}"))
            .id();
        let land = s.add_land_from_oracle(P0, "Lotus Field", LOTUS_FIELD).id();
        let aura = s
            .add_enchantment_from_oracle(P0, "Wild Growth", WILD_GROWTH)
            .with_subtypes(vec!["Aura"])
            .with_mana_cost(parse_mtgjson_mana_cost("{G}"))
            .id();
        let wurm = s
            .add_creature_to_hand_from_oracle(P0, "Wowzer, the Aspirational", 10, 10, WOWZER)
            .as_legendary()
            .as_snow()
            .with_subtypes(vec!["Wurm"])
            .with_mana_cost(parse_mtgjson_mana_cost("{C}{W}{U}{B}{R}{G}{S}"))
            .id();
        let mut r = s.build();
        r.state_mut().objects.get_mut(&land).unwrap().tapped = false;
        engine::game::effects::attach::attach_to(r.state_mut(), aura, land);
        let target = ice_land.map_or(owl, |land_is_snow| if land_is_snow { land } else { aura });
        ice_permanent(&mut r, owl, target, setup_snow, setup_c);
        for (source, color) in floating.into_iter().zip([
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::White,
            ManaType::Red,
        ]) {
            float_land(&mut r, source, color);
        }
        assert_eq!(r.state().players[0].mana_pool.total(), 4);
        assert!(r.state().players[0]
            .mana_pool
            .units()
            .all(|unit| unit.supertype.is_none()));
        assert!([land, signet]
            .iter()
            .all(|id| !r.state().objects[id].tapped));
        let rows = activatable_land_mana_options(r.state(), land, P0);
        assert!(rows.iter().any(|row| row.mana_type == ManaType::Green
            && row
                .atomic_combination
                .as_ref()
                .is_some_and(|units| units == &vec![ManaType::Green; 4])
            && row.taps_for_mana_overrides.len() == 1
            && row.taps_for_mana_overrides[0].0.source.object_id == aura));
        if let Some(land_is_snow) = ice_land {
            let paid = r.cast(wurm).commit();
            // CR 106.3 + CR 107.4h: scalar credit limits only the base
            // output. Equal-colored Aura and Lotus mana retain their sources.
            let base_colors: Vec<_> = [
                ManaType::White,
                ManaType::Blue,
                ManaType::Black,
                ManaType::Red,
                ManaType::Green,
            ]
            .into_iter()
            .filter(|&color| production_count(paid.events(), land, color) > 0)
            .collect();
            assert_eq!(base_colors.len(), 1);
            let base_color = base_colors[0];
            assert_eq!(production_count(paid.events(), land, base_color), 3);
            if !land_is_snow {
                // Only the Aura is Snow: Lotus must provide the printed G.
                assert_eq!(base_color, ManaType::Green);
            }
            assert_eq!(production_count(paid.events(), aura, ManaType::Green), 1);
            assert_eq!(production_count(paid.events(), signet, ManaType::Blue), 1);
            assert_eq!(production_count(paid.events(), signet, ManaType::Black), 1);
            assert_eq!(paid.state().objects[&wurm].mana_spent_to_cast_amount, 7);
            assert_eq!(paid.state().players[0].mana_pool.total(), 2);
            assert!(paid.state().players[0]
                .mana_pool
                .units()
                .all(|unit| unit.source_id == land
                    && unit.color == base_color
                    && unit.supertype == land_is_snow.then_some(ManaSupertype::Snow)));
            paid.resolve().assert_zone(&[wurm], Zone::Battlefield);
            assert!([land, signet].iter().all(|id| r.state().objects[id].tapped));
            assert_complete(&r, 2);
        } else {
            // CR 107.4h + CR 601.2h: the paired board has every printed
            // color and enough total mana, but neither available producer is Snow.
            assert!(r.cast(wurm).try_resolve().is_err());
            assert!([land, signet]
                .iter()
                .all(|id| !r.state().objects[id].tapped));
            assert_eq!(r.state().objects[&wurm].zone, Zone::Hand);
            assert_complete(&r, 4);
        }
    }
}

#[test]
fn overgrowth_keeps_both_snow_units_without_tapping_the_spare() {
    for snow_aura in [false, true] {
        let mut s = board();
        let owl = owl(&mut s);
        let setup_snow = s
            .add_land_from_oracle(P0, "Snow-Covered Island", "({T}: Add {U}.)")
            .as_snow()
            .with_subtypes(vec!["Island"])
            .id();
        let setup_c = s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id();
        let land = s.add_land_from_oracle(P0, "Lotus Field", LOTUS_FIELD).id();
        let aura = s
            .add_enchantment_from_oracle(P0, "Overgrowth", OVERGROWTH)
            .with_subtypes(vec!["Aura"])
            .with_mana_cost(parse_mtgjson_mana_cost("{2}{G}"))
            .id();
        let spare = s
            .add_land_from_oracle(P0, "Snow-Covered Island", "({T}: Add {U}.)")
            .as_snow()
            .with_subtypes(vec!["Island"])
            .id();
        let raptor = s
            .add_creature_from_oracle(P0, "Frost Raptor", 2, 2, RAPTOR)
            .as_snow()
            .with_subtypes(vec!["Bird"])
            .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}"))
            .id();
        let mut r = s.build();
        r.state_mut().objects.get_mut(&land).unwrap().tapped = false;
        engine::game::effects::attach::attach_to(r.state_mut(), aura, land);
        finish_snow_forest(&mut r, spare);
        ice_permanent(
            &mut r,
            owl,
            if snow_aura { aura } else { owl },
            setup_snow,
            setup_c,
        );
        let rows = activatable_land_mana_options(r.state(), land, P0);
        assert!(rows.iter().any(|row| row.taps_for_mana_overrides.len() == 1
            && row.taps_for_mana_overrides[0].0.source.object_id == aura));
        let result = r.act(GameAction::ActivateAbility {
            source_id: raptor,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        });
        if snow_aura {
            let result = result.expect("one Overgrowth producer pays both Snow symbols");
            // CR 106.3 + CR 107.4h: one trigger has two Snow units; it
            // must not be reduced to the one color-selection marker.
            assert_eq!(production_count(&result.events, aura, ManaType::Green), 2);
            assert!(!r.state().objects[&spare].tapped);
            assert!(r.state().objects[&land].tapped);
            assert_eq!(r.state().stack.len(), 1);
            r.advance_until_stack_empty();
            // CR 702.18a: the paid printed Raptor ability actually resolves.
            assert!(
                r.state().objects[&raptor].has_keyword(&engine::types::keywords::Keyword::Shroud)
            );
            assert!(r.state().players[0]
                .mana_pool
                .units()
                .all(|unit| unit.source_id == land && unit.supertype.is_none()));
            assert_complete(&r, 3);
        } else {
            // CR 107.4h: the lone Snow Island cannot pay two S while
            // Overgrowth and Lotus remain ordinary producers.
            assert!(result.is_err());
            assert!([land, spare].iter().all(|id| !r.state().objects[id].tapped));
            assert_complete(&r, 0);
        }
    }
}

fn pay_raptor_with_restricted_base_and_overgrowth(fixed_base: bool) {
    for ice_land in [None, Some(true), Some(false)] {
        let mut s = board();
        let owl = owl(&mut s);
        let setup_snow = s
            .add_land_from_oracle(P0, "Snow-Covered Island", "({T}: Add {U}.)")
            .as_snow()
            .with_subtypes(vec!["Island"])
            .id();
        let setup_c = s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id();
        let land = if fixed_base {
            s.add_land_from_oracle(P0, "Untaidake, the Cloud Keeper", UNTAIDAKE)
                .as_legendary()
                .id()
        } else {
            s.add_artifact_from_oracle(P0, "Resonating Lute", LUTE)
                .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}{R}"));
            s.add_land_from_oracle(P0, "Maze of Ith", MAZE).id()
        };
        let aura = s
            .add_enchantment_from_oracle(P0, "Overgrowth", OVERGROWTH)
            .with_subtypes(vec!["Aura"])
            .with_mana_cost(parse_mtgjson_mana_cost("{2}{G}"))
            .id();
        let spare = s
            .add_land_from_oracle(P0, "Snow-Covered Island", "({T}: Add {U}.)")
            .as_snow()
            .with_subtypes(vec!["Island"])
            .id();
        let raptor = s
            .add_creature_from_oracle(P0, "Frost Raptor", 2, 2, RAPTOR)
            .as_snow()
            .with_subtypes(vec!["Bird"])
            .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}"))
            .id();
        let mut r = s.build();
        r.state_mut().objects.get_mut(&land).unwrap().tapped = false;
        engine::game::effects::attach::attach_to(r.state_mut(), aura, land);
        finish_snow_forest(&mut r, spare);
        let target = ice_land.map_or(owl, |is_land| if is_land { land } else { aura });
        ice_permanent(&mut r, owl, target, setup_snow, setup_c);
        assert!([setup_snow, setup_c]
            .iter()
            .all(|id| r.state().objects[id].tapped));
        assert_eq!(
            r.state().objects[&aura].attached_to,
            Some(AttachTarget::Object(land))
        );
        let rows = activatable_land_mana_options(r.state(), land, P0);
        assert!(
            !rows.is_empty(),
            "reach: the actual restricted ability offers rows"
        );
        // The canonical row has two base units and one Aura choice marker;
        // live grouped output supplies both of Overgrowth's actual G units.
        assert!(rows.iter().all(|row| !row.restrictions.is_empty()
            && row
                .atomic_combination
                .as_ref()
                .is_some_and(|units| units.len() == 3)
            && row.taps_for_mana_overrides.len() == 1
            && row.taps_for_mana_overrides[0].0.source.object_id == aura));
        if fixed_base {
            assert!(rows.iter().all(|row| row.mana_type == ManaType::Colorless));
        } else {
            let granted = assert_any_one(&r, land);
            assert!(
                rows.iter().all(|row| row.ability_index == Some(granted)),
                "Maze has no native unrestricted mana row"
            );
        }
        let restrictions = rows[0].restrictions.clone();
        let before_life = r.state().players[0].life;
        let result = r.act(GameAction::ActivateAbility {
            source_id: raptor,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        });
        if ice_land == Some(false) {
            let result = result.expect("the independent Snow Aura pays both S symbols");
            // CR 106.3 + CR 106.6 + CR 107.4h: the Aura supplies two
            // eligible Snow G; restricted base units stay in the pool.
            assert_eq!(production_count(&result.events, aura, ManaType::Green), 2);
            assert_eq!(result.events.iter().filter(|event| matches!(event,
                engine::types::events::GameEvent::ManaAdded { source_id, .. } if *source_id == land)).count(), 2);
            assert!(r.state().objects[&land].tapped);
            assert!(!r.state().objects[&spare].tapped);
            assert_eq!(
                r.state().players[0].life,
                before_life - if fixed_base { 2 } else { 0 }
            );
            assert_eq!(r.state().stack.len(), 1);
            r.advance_until_stack_empty();
            // CR 702.18a: payment reaches the printed shroud effect.
            assert!(
                r.state().objects[&raptor].has_keyword(&engine::types::keywords::Keyword::Shroud)
            );
            assert!(r.state().players[0]
                .mana_pool
                .units()
                .all(|unit| unit.source_id == land
                    && unit.supertype.is_none()
                    && unit.restrictions == restrictions
                    && (!fixed_base || unit.color == ManaType::Colorless)));
            assert_complete(&r, 2);
        } else {
            // CR 106.6 + CR 107.4h: Snow on restricted base output cannot
            // make it payable, and one spare Snow unit cannot pay both S.
            assert!(result.is_err());
            assert!([land, spare].iter().all(|id| !r.state().objects[id].tapped));
            assert_eq!(r.state().players[0].life, before_life);
            assert!(
                !r.state().objects[&raptor].has_keyword(&engine::types::keywords::Keyword::Shroud)
            );
            assert_complete(&r, 0);
        }
    }
}

#[test]
fn restricted_lute_base_does_not_hide_snow_aura_payment() {
    pay_raptor_with_restricted_base_and_overgrowth(false);
}

#[test]
fn restricted_fixed_base_does_not_hide_snow_aura_payment() {
    pay_raptor_with_restricted_base_and_overgrowth(true);

    // CR 106.6 + CR 601.2h: without the Aura, Untaidake's real fixed C/C
    // cannot fund Mind Stone's generic activation. Nothing is spent.
    let mut s = board();
    let land = s
        .add_land_from_oracle(P0, "Untaidake, the Cloud Keeper", UNTAIDAKE)
        .as_legendary()
        .id();
    let stone = s
        .add_artifact_from_oracle(P0, "Mind Stone", MIND_STONE)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}"))
        .id();
    let mut r = s.build();
    r.state_mut().objects.get_mut(&land).unwrap().tapped = false;
    evaluate_layers(r.state_mut());
    let rows = activatable_land_mana_options(r.state(), land, P0);
    assert!(rows.iter().any(|row| row.atomic_combination.as_deref()
        == Some([ManaType::Colorless; 2].as_slice())
        && !row.restrictions.is_empty()
        && row.taps_for_mana_overrides.is_empty()));
    let index = activated_ability_definitions(r.state(), stone)
        .iter()
        .find(|(_, ability)| matches!(&*ability.effect, Effect::Draw { .. }))
        .unwrap()
        .0;
    let before = (
        r.state().players[0].life,
        r.state().players[0].hand.clone(),
        r.state().players[0].library.clone(),
    );
    assert!(r
        .act(GameAction::ActivateAbility {
            source_id: stone,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto
        })
        .is_err());
    assert_eq!(
        before,
        (
            r.state().players[0].life,
            r.state().players[0].hand.clone(),
            r.state().players[0].library.clone()
        )
    );
    assert!([land, stone].iter().all(|id| !r.state().objects[id].tapped));
    assert_eq!(r.state().objects[&stone].zone, Zone::Battlefield);
    assert_complete(&r, 0);

    let mut s = board();
    let land = s
        .add_land_from_oracle(P0, "Untaidake, the Cloud Keeper", UNTAIDAKE)
        .as_legendary()
        .id();
    let mountains: Vec<_> = (0..2)
        .map(|_| s.add_basic_land(P0, ManaColor::Red))
        .collect();
    let lotus = s
        .add_artifact_to_hand_from_oracle(P0, "Nyx Lotus", NYX)
        .as_legendary()
        .with_mana_cost(parse_mtgjson_mana_cost("{4}"))
        .id();
    let mut r = s.build();
    r.state_mut().objects.get_mut(&land).unwrap().tapped = false;
    let before_life = r.state().players[0].life;
    r.cast(lotus)
        .resolve()
        .assert_zone(&[lotus], Zone::Battlefield);
    // CR 106.6: the same C/C is allowed for this real legendary spell.
    assert_eq!(r.state().players[0].life, before_life - 2);
    assert!(mountains
        .iter()
        .chain([&land, &lotus])
        .all(|id| r.state().objects[id].tapped));
    assert_complete(&r, 0);
}

fn experiment_five(s: &mut GameScenario) -> ObjectId {
    s.add_creature_from_oracle(P0, "Experiment Five", 1, 1, EXPERIMENT_FIVE)
        .with_subtypes(vec!["Bear", "Snake", "Mutant"])
        .with_mana_cost(parse_mtgjson_mana_cost("{G}"))
        .id()
}

fn experiment_five_activation_index(r: &GameRunner, source: ObjectId) -> usize {
    assert_eq!(r.state().objects[&source].power(Reader::Outside), Some(1));
    assert_eq!(
        r.state().objects[&source].toughness(Reader::Outside),
        Some(1)
    );
    assert!(r.state().objects[&source]
        .counters(Reader::Outside)
        .is_empty());
    let abilities = activated_ability_definitions(r.state(), source);
    assert_eq!(abilities.len(), 1, "reach the real printed activation");
    let (index, ability) = &abilities[0];
    assert_eq!(
        ability.cost,
        Some(AbilityCost::Mana {
            cost: parse_mtgjson_mana_cost("{1}{Z}")
        })
    );
    assert!(matches!(
        &*ability.effect,
        Effect::PutCounter {
            counter_type: CounterType::PowerToughness {
                power: 1,
                toughness: 2
            },
            ..
        }
    ));
    *index
}

fn assert_experiment_five_counter(r: &GameRunner, source: ObjectId) {
    // CR 122.1a + CR 613.4c: one real +1/+2 counter changes 1/1 to 2/3.
    let object = &r.state().objects[&source];
    assert_eq!(object.counters(Reader::Outside).len(), 1);
    assert_eq!(
        object
            .counters(Reader::Outside)
            .get(&CounterType::PowerToughness {
                power: 1,
                toughness: 2
            }),
        Some(&1)
    );
    assert_eq!(object.power(Reader::Outside), Some(2));
    assert_eq!(object.toughness(Reader::Outside), Some(3));
    assert!(r.state().stack.is_empty());
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

fn restricted_experiment_five_board(
    with_lotus: bool,
) -> (
    GameRunner,
    ObjectId,
    ObjectId,
    Option<ObjectId>,
    ObjectId,
    ObjectId,
) {
    let mut s = board();
    s.add_artifact_from_oracle(P0, "Resonating Lute", LUTE)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}{R}"));
    let maze = s.add_land_from_oracle(P0, "Maze of Ith", MAZE).id();
    let aura = s
        .add_enchantment_from_oracle(P0, "Overgrowth", OVERGROWTH)
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{G}"))
        .id();
    let lotus = with_lotus.then(|| {
        s.add_artifact_from_oracle(P0, "Gilded Lotus", LOTUS)
            .with_mana_cost(parse_mtgjson_mana_cost("{5}"))
            .id()
    });
    let stone = s
        .add_artifact_from_oracle(P0, "Mind Stone", MIND_STONE)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}"))
        .id();
    let experiment = experiment_five(&mut s);
    let mut r = s.build();
    engine::game::effects::attach::attach_to(r.state_mut(), aura, maze);
    evaluate_layers(r.state_mut());
    assert_eq!(
        r.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(maze))
    );
    assert!(r.state().players[0].mana_pool.is_empty());
    assert!(r.state().players[1].mana_pool.is_empty());
    let granted = assert_any_one(&r, maze);
    let rows = activatable_land_mana_options(r.state(), maze, P0);
    assert_eq!(rows.len(), 5, "Maze has only the five Lute color rows");
    let triggers: Vec<_> = engine::game::functioning_abilities::active_trigger_definitions(
        r.state(),
        &r.state().objects[&aura],
    )
    .map(|active| active.definition_ref)
    .collect();
    assert_eq!(triggers.len(), 1);
    assert!(rows.iter().all(|row| row.ability_index == Some(granted)
        && !row.restrictions.is_empty()
        && row.source_could_produce_two_or_more_colors
        && row
            .atomic_combination
            .as_ref()
            .is_some_and(|units| units.len() == 3)
        && row.taps_for_mana_overrides.len() == 1
        && row.taps_for_mana_overrides[0].0 == triggers[0]));
    assert_eq!(activatable_mana_options(r.state(), stone, P0).len(), 1);
    assert!(activatable_mana_options(r.state(), stone, P0)
        .iter()
        .all(|row| row.mana_type == ManaType::Colorless
            && !row.source_could_produce_two_or_more_colors));
    if let Some(lotus) = lotus {
        let rows = activatable_mana_options(r.state(), lotus, P0);
        assert_eq!(rows.len(), 5);
        assert!(rows
            .iter()
            .all(|row| row.source_could_produce_two_or_more_colors
                && row.restrictions.is_empty()
                && row
                    .atomic_combination
                    .as_ref()
                    .is_some_and(|units| units.len() == 3)));
    }
    experiment_five_activation_index(&r, experiment);
    (r, maze, aura, lotus, stone, experiment)
}

#[test]
fn projected_z_payment_uses_lotus_instead_of_restricted_lute_or_fixed_aura() {
    for with_lotus in [true, false] {
        let (mut r, maze, aura, lotus, stone, experiment) =
            restricted_experiment_five_board(with_lotus);
        let index = experiment_five_activation_index(&r, experiment);
        let original_pool = r.state().players[0].mana_pool.clone();
        let result = r.act(GameAction::ActivateAbility {
            source_id: experiment,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        });
        if let Some(lotus) = lotus {
            let result = result.expect("the real Lotus supplies Experiment Five's printed Z");
            assert_eq!(r.state().stack.len(), 1);
            assert!(r.state().objects[&lotus].tapped);
            let produced = result
                .events
                .iter()
                .filter(|event| {
                    matches!(
                        event,
                        engine::types::events::GameEvent::ManaAdded { player_id: P0, .. }
                    )
                })
                .count();
            let produced_by = |source| {
                result.events.iter().filter(|event| matches!(event,
                engine::types::events::GameEvent::ManaAdded { source_id, .. } if *source_id == source)).count()
            };
            assert_eq!(produced_by(lotus), 3);
            assert_eq!(
                production_count(&result.events, aura, ManaType::Green),
                if r.state().objects[&maze].tapped {
                    2
                } else {
                    0
                }
            );
            // CR 106.3 + CR 106.6 + CR 106.7: only Lotus's unrestricted
            // output can satisfy this printed Z; fixed G/G is not multicolor.
            let remaining_lotus = r.state().players[0]
                .mana_pool
                .units()
                .filter(|unit| unit.source_id == lotus)
                .count();
            assert!(
                remaining_lotus < 3,
                "at least one actual Lotus unit is spent"
            );
            assert_eq!(
                r.state().players[0]
                    .mana_pool
                    .units()
                    .filter(|unit| unit.source_id == maze)
                    .count(),
                produced_by(maze),
                "both restricted Lute units remain unspent"
            );
            assert!(r.state().players[0].mana_pool.units().all(|unit| {
                unit.pip_id != ManaPipId(0)
                    && unit.supertype.is_none()
                    && if unit.source_id == lotus {
                        unit.restrictions.is_empty() && unit.source_could_produce_two_or_more_colors
                    } else if unit.source_id == maze {
                        !unit.restrictions.is_empty()
                            && unit.source_could_produce_two_or_more_colors
                    } else if unit.source_id == aura {
                        unit.color == ManaType::Green
                            && unit.restrictions.is_empty()
                            && !unit.source_could_produce_two_or_more_colors
                    } else {
                        unit.source_id == stone
                            && unit.color == ManaType::Colorless
                            && unit.restrictions.is_empty()
                            && !unit.source_could_produce_two_or_more_colors
                    }
            }));
            r.advance_until_stack_empty();
            assert_experiment_five_counter(&r, experiment);
            // CR 106.4 + CR 118.3a: the complete two-unit cost is removed.
            assert_complete(&r, produced - 2);
        } else {
            // CR 118.3 + CR 601.2h + CR 602.2b: generic quantity cannot
            // replace the source capability required by the real Z symbol.
            assert!(result.is_err());
            assert_eq!(r.state().players[0].mana_pool, original_pool);
            assert!([maze, stone, aura, experiment]
                .iter()
                .all(|id| !r.state().objects[id].tapped));
            assert!(r.state().objects[&experiment]
                .counters(Reader::Outside)
                .is_empty());
            assert_eq!(
                r.state().objects[&experiment].power(Reader::Outside),
                Some(1)
            );
            assert_eq!(
                r.state().objects[&experiment].toughness(Reader::Outside),
                Some(1)
            );
            assert_complete(&r, 0);
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::Priority { player: P0 }
            ));
        }
    }
}

#[test]
fn explicit_lotus_production_pays_experiment_fives_printed_z() {
    let (mut r, maze, aura, lotus, stone, experiment) = restricted_experiment_five_board(true);
    let lotus = lotus.unwrap();
    let selection = activatable_mana_source_selections(r.state(), P0)
        .into_iter()
        .find(|selection| selection.source.object_id == lotus)
        .expect("the printed Lotus has a public mana selection");
    assert!(matches!(
        selection.output,
        ManaSourceOutput::DeferredColorChoice {
            quantity: ManaSourceQuantity::Fixed(3)
        }
    ));
    r.act(GameAction::ActivateManaSource { selection }).unwrap();
    match &r.state().waiting_for {
        WaitingFor::ChooseManaColor {
            player: P0,
            choice: ManaChoicePrompt::SingleColor { options },
            ..
        } => {
            assert_eq!(options.len(), 5);
            assert!([
                ManaType::White,
                ManaType::Blue,
                ManaType::Black,
                ManaType::Red,
                ManaType::Green
            ]
            .iter()
            .all(|color| options.contains(color)));
        }
        other => panic!("expected Lotus's mandatory five-color prompt, got {other:?}"),
    }
    choose_color(&mut r, ManaType::Green);
    let units: Vec<_> = r.state().players[0].mana_pool.units().collect();
    assert_eq!(units.len(), 3);
    assert!(units.iter().all(|unit| unit.source_id == lotus
        && unit.color == ManaType::Green
        && unit.restrictions.is_empty()
        && unit.source_could_produce_two_or_more_colors
        && unit.pip_id != ManaPipId(0)));
    assert_eq!(
        units
            .iter()
            .map(|unit| unit.pip_id)
            .collect::<std::collections::HashSet<_>>()
            .len(),
        3
    );
    let index = experiment_five_activation_index(&r, experiment);
    let result = r
        .act(GameAction::ActivateAbility {
            source_id: experiment,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert_eq!(r.state().stack.len(), 1);
    assert!(!result
        .events
        .iter()
        .any(|event| matches!(event, engine::types::events::GameEvent::ManaAdded { .. })));
    r.advance_until_stack_empty();
    assert_experiment_five_counter(&r, experiment);
    assert!([maze, aura, stone]
        .iter()
        .all(|id| !r.state().objects[id].tapped));
    assert!(r.state().players[0]
        .mana_pool
        .units()
        .all(|unit| units.contains(&unit)));
    assert_complete(&r, 1);
}

#[test]
fn flexible_aura_z_quality_survives_fixed_land_and_other_aura_controller() {
    for (with_fertile, with_overgrowth) in [(true, false), (false, true), (true, true)] {
        let mut s = board();
        let wastes = s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id();
        let overgrowth = with_overgrowth.then(|| {
            s.add_enchantment_from_oracle(P0, "Overgrowth", OVERGROWTH)
                .with_subtypes(vec!["Aura"])
                .with_mana_cost(parse_mtgjson_mana_cost("{2}{G}"))
                .id()
        });
        let fertile = with_fertile.then(|| {
            s.add_enchantment_from_oracle(
                if with_overgrowth { P1 } else { P0 },
                "Fertile Ground",
                FERTILE_GROUND,
            )
            .with_subtypes(vec!["Aura"])
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
            .id()
        });
        let experiment = experiment_five(&mut s);
        let mut r = s.build();
        {
            let land = r.state_mut().objects.get_mut(&wastes).unwrap();
            land.card_types.supertypes.push(Supertype::Basic);
            land.base_card_types.supertypes.push(Supertype::Basic);
        }
        for aura in overgrowth.into_iter().chain(fertile) {
            engine::game::effects::attach::attach_to(r.state_mut(), aura, wastes);
        }
        evaluate_layers(r.state_mut());
        let index = experiment_five_activation_index(&r, experiment);
        let rows = activatable_land_mana_options(r.state(), wastes, P0);
        assert_eq!(rows.len(), if with_fertile { 5 } else { 1 });
        assert!(rows.iter().all(|row| row.mana_type == ManaType::Colorless
            && row.restrictions.is_empty()
            && row
                .atomic_combination
                .as_ref()
                .is_some_and(|units| units.len()
                    == 1 + usize::from(with_fertile) + usize::from(with_overgrowth))));
        assert!(
            rows.iter()
                .any(|row| !row.source_could_produce_two_or_more_colors
                    && row.taps_for_mana_overrides.iter().all(|(_, value)| *value
                        == engine::types::game_state::ProductionOverride::SingleColor(
                            ManaType::Green
                        ))),
            "the concrete all-green row cannot confer the Aura's quality on Wastes"
        );
        for aura in overgrowth.into_iter().chain(fertile) {
            assert_eq!(
                r.state().objects[&aura].attached_to,
                Some(AttachTarget::Object(wastes))
            );
            let triggers: Vec<_> = engine::game::functioning_abilities::active_trigger_definitions(
                r.state(),
                &r.state().objects[&aura],
            )
            .map(|active| active.definition_ref)
            .collect();
            assert_eq!(triggers.len(), 1);
            assert!(rows.iter().all(|row| row
                .taps_for_mana_overrides
                .iter()
                .filter(|(reference, _)| *reference == triggers[0])
                .count()
                == 1));
        }
        assert!(r.state().players[0].mana_pool.is_empty());
        assert!(r.state().players[1].mana_pool.is_empty());
        let result = r.act(GameAction::ActivateAbility {
            source_id: experiment,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        });
        if let Some(fertile) = fertile {
            let result = result.expect("Fertile Ground's own flexible unit pays Z");
            assert_eq!(
                production_count(&result.events, wastes, ManaType::Colorless),
                1
            );
            assert_eq!(
                result
                    .events
                    .iter()
                    .filter(|event| matches!(event,
                engine::types::events::GameEvent::ManaAdded { player_id: P0, source_id, .. }
                if *source_id == fertile))
                    .count(),
                1
            );
            if let Some(overgrowth) = overgrowth {
                assert_eq!(
                    production_count(&result.events, overgrowth, ManaType::Green),
                    2
                );
                assert_eq!(r.state().objects[&fertile].controller, P1);
            }
            assert_eq!(r.state().stack.len(), 1);
            assert!(r.state().objects[&wastes].tapped);
            assert!(r.state().players[1].mana_pool.is_empty());
            // CR 106.3 + CR 106.7: the sole flexible producer's unit must
            // pay Z after its output choice narrows the actual mana to one color.
            assert!(!r.state().players[0]
                .mana_pool
                .units()
                .any(|unit| unit.source_id == fertile));
            assert!(r.state().players[0].mana_pool.units().all(|unit| !unit
                .source_could_produce_two_or_more_colors
                && unit.restrictions.is_empty()
                && unit.pip_id != ManaPipId(0)
                && ((unit.source_id == wastes && unit.color == ManaType::Colorless)
                    || (Some(unit.source_id) == overgrowth && unit.color == ManaType::Green))));
            r.advance_until_stack_empty();
            assert_experiment_five_counter(&r, experiment);
            assert_complete(&r, if with_overgrowth { 2 } else { 0 });
        } else {
            // CR 118.3 + CR 601.2h: Wastes plus fixed G/G has three generic
            // units but no producer that meets Experiment Five's printed Z.
            assert!(result.is_err());
            assert!(!r.state().objects[&wastes].tapped);
            assert!(r.state().objects[&experiment]
                .counters(Reader::Outside)
                .is_empty());
            assert!(r.state().players[1].mana_pool.is_empty());
            assert_complete(&r, 0);
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::Priority { player: P0 }
            ));
        }
    }
}

#[test]
fn restricted_base_does_not_hide_unrestricted_aura_generic_payment() {
    for with_aura in [false, true] {
        let mut s = board();
        s.add_artifact_from_oracle(P0, "Resonating Lute", LUTE)
            .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}{R}"));
        let land = s.add_land_from_oracle(P0, "Maze of Ith", MAZE).id();
        let aura = with_aura.then(|| {
            s.add_enchantment_from_oracle(P0, "Overgrowth", OVERGROWTH)
                .with_subtypes(vec!["Aura"])
                .with_mana_cost(parse_mtgjson_mana_cost("{2}{G}"))
                .id()
        });
        let stone = s
            .add_artifact_from_oracle(P0, "Mind Stone", MIND_STONE)
            .with_mana_cost(parse_mtgjson_mana_cost("{2}"))
            .id();
        let mut r = s.build();
        if let Some(aura) = aura {
            engine::game::effects::attach::attach_to(r.state_mut(), aura, land);
        }
        evaluate_layers(r.state_mut());
        let granted = assert_any_one(&r, land);
        let rows = activatable_land_mana_options(r.state(), land, P0);
        assert!(!rows.is_empty());
        // Overgrowth adds one canonical choice marker to the two base units;
        // its full G/G production is checked after the public payment below.
        assert!(rows.iter().all(|row| row.ability_index == Some(granted)
            && !row.restrictions.is_empty()
            && row
                .atomic_combination
                .as_ref()
                .is_some_and(|units| units.len() == if with_aura { 3 } else { 2 })));
        let restrictions = rows[0].restrictions.clone();
        let index = activated_ability_definitions(r.state(), stone)
            .iter()
            .find(|(_, ability)| matches!(&*ability.effect, Effect::Draw { .. }))
            .unwrap()
            .0;
        let before = (
            r.state().players[0].hand.len(),
            r.state().players[0].library.len(),
        );
        let result = r.act(GameAction::ActivateAbility {
            source_id: stone,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        });
        if let Some(aura) = aura {
            let result = result.expect("one unrestricted Aura unit pays the generic activation");
            assert_eq!(production_count(&result.events, aura, ManaType::Green), 2);
            assert_eq!(r.state().stack.len(), 1);
            r.advance_until_stack_empty();
            // CR 106.3 + CR 106.6 + CR 107.4b: only one Aura G is spent;
            // both land-produced restricted units and the other G remain.
            assert_eq!(r.state().objects[&stone].zone, Zone::Graveyard);
            assert!(r.state().objects[&land].tapped);
            assert_eq!(r.state().players[0].hand.len(), before.0 + 1);
            assert_eq!(r.state().players[0].library.len(), before.1 - 1);
            assert_eq!(
                r.state().players[0]
                    .mana_pool
                    .units()
                    .filter(|unit| unit.source_id == land && unit.restrictions == restrictions)
                    .count(),
                2
            );
            assert_eq!(
                r.state().players[0]
                    .mana_pool
                    .units()
                    .filter(|unit| unit.source_id == aura
                        && unit.color == ManaType::Green
                        && unit.restrictions.is_empty())
                    .count(),
                1
            );
            assert_complete(&r, 3);
        } else {
            assert!(result.is_err());
            assert_eq!(r.state().objects[&stone].zone, Zone::Battlefield);
            assert!([land, stone].iter().all(|id| !r.state().objects[id].tapped));
            assert_eq!(
                before,
                (
                    r.state().players[0].hand.len(),
                    r.state().players[0].library.len()
                )
            );
            assert_complete(&r, 0);
        }
    }
}

#[test]
fn distinct_same_color_aura_sources_keep_their_own_controller_and_snow_quality() {
    let mut s = board();
    let owl = owl(&mut s);
    let setup_snow = s
        .add_land_from_oracle(P0, "Snow-Covered Island", "({T}: Add {U}.)")
        .as_snow()
        .with_subtypes(vec!["Island"])
        .id();
    let setup_c = s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id();
    let land = s.add_land_from_oracle(P0, "Lotus Field", LOTUS_FIELD).id();
    let first = s
        .add_enchantment_from_oracle(P0, "Wild Growth", WILD_GROWTH)
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(parse_mtgjson_mana_cost("{G}"))
        .id();
    let second = s
        .add_enchantment_from_oracle(P1, "Wild Growth", WILD_GROWTH)
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(parse_mtgjson_mana_cost("{G}"))
        .id();
    let spare = s
        .add_land_from_oracle(P0, "Snow-Covered Island", "({T}: Add {U}.)")
        .as_snow()
        .with_subtypes(vec!["Island"])
        .id();
    let raptor = s
        .add_creature_from_oracle(P0, "Frost Raptor", 2, 2, RAPTOR)
        .as_snow()
        .with_subtypes(vec!["Bird"])
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}"))
        .id();
    let mut r = s.build();
    r.state_mut().objects.get_mut(&land).unwrap().tapped = false;
    for aura in [first, second] {
        engine::game::effects::attach::attach_to(r.state_mut(), aura, land);
    }
    finish_snow_forest(&mut r, spare);
    ice_permanent(&mut r, owl, second, setup_snow, setup_c);
    let result = r
        .act(GameAction::ActivateAbility {
            source_id: raptor,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    // CR 106.3 + CR 107.4h: the opponent's Snow Aura produces for the
    // tapped land's controller, but its own source supplies the quality.
    assert_eq!(production_count(&result.events, first, ManaType::Green), 1);
    assert_eq!(production_count(&result.events, second, ManaType::Green), 1);
    assert!(r.state().players[1].mana_pool.is_empty());
    assert!(r.state().objects[&spare].tapped);
    r.advance_until_stack_empty();
    // CR 702.18a: the paid printed Raptor ability actually resolves.
    assert!(r.state().objects[&raptor].has_keyword(&engine::types::keywords::Keyword::Shroud));
    assert_eq!(
        r.state().players[0]
            .mana_pool
            .units()
            .filter(|unit| unit.source_id == first)
            .count(),
        1
    );
    assert!(r.state().players[0]
        .mana_pool
        .units()
        .all(|unit| unit.supertype.is_none()));
    assert_complete(&r, 4);
}

fn nykthos_aura_board(
    paused: bool,
    wastes_count: usize,
) -> (GameRunner, ObjectId, ObjectId, ObjectId, Vec<ObjectId>) {
    let mut s = board();
    owl(&mut s);
    let nykthos = s
        .add_land_from_oracle(P0, "Nykthos, Shrine to Nyx", NYKTHOS)
        .as_legendary()
        .id();
    let aura = s
        .add_enchantment_from_oracle(P0, "Fertile Ground", FERTILE_GROUND)
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
        .id();
    let funders = if paused {
        s.add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE)
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}"));
        s.add_enchantment_from_oracle(P1, "Leyline of the Void", LEYLINE_VOID)
            .with_mana_cost(parse_mtgjson_mana_cost("{2}{B}{B}"));
        vec![s
            .add_creature_from_oracle(P0, "Basal Thrull", 1, 2, BASAL_THRULL)
            .with_subtypes(vec!["Thrull"])
            .with_mana_cost(parse_mtgjson_mana_cost("{B}{B}"))
            .id()]
    } else {
        (0..wastes_count)
            .map(|_| s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id())
            .collect()
    };
    let spiral = spell(&mut s, "Growth Spiral", true, SPIRAL, "{G}{U}");
    let mut r = s.build();
    for source in &funders {
        r.state_mut().objects.get_mut(source).unwrap().tapped = false;
    }
    engine::game::effects::attach::attach_to(r.state_mut(), aura, nykthos);
    evaluate_layers(r.state_mut());
    // CR 700.5 + CR 608.2h: the printed Owl's two U symbols supply
    // devotion two; Fertile Ground supplies one G. Opponent costs do not count.
    assert!(r.state().players[0].mana_pool.is_empty());
    assert_eq!(
        engine::game::devotion::count_devotion(r.state(), P0, &[ManaColor::Blue]),
        2
    );
    let (_, ability) = activated_ability_definitions(r.state(), nykthos)
        .into_iter()
        .find(|(_, ability)| {
            matches!(
                &*ability.effect,
                Effect::Mana {
                    produced: ManaProduction::AnyOneColor { .. },
                    ..
                }
            )
        })
        .expect("the printed chosen-color devotion ability is present");
    assert!(
        matches!(&ability.cost, Some(AbilityCost::Composite { costs })
        if costs.len() == 2
            && costs.iter().any(|cost| matches!(cost, AbilityCost::Tap))
            && costs.iter().any(|cost| matches!(cost,
                AbilityCost::Mana { cost } if *cost == parse_mtgjson_mana_cost("{2}"))))
    );
    let rows = activatable_land_mana_options(r.state(), nykthos, P0);
    assert!(rows
        .iter()
        .any(|row| row.mana_type == ManaType::Colorless && row.taps_for_mana_overrides.len() == 1));
    if !paused && wastes_count >= 2 {
        assert!(
            rows.iter().any(|row| row.mana_type == ManaType::Blue
                && row.atomic_combination.as_ref() == Some(&vec![ManaType::Blue, ManaType::Green])
                && row.taps_for_mana_overrides.len() == 1
                && row.taps_for_mana_overrides[0].0.source.object_id == aura
                && row.taps_for_mana_overrides[0].1
                    == engine::types::game_state::ProductionOverride::SingleColor(ManaType::Green)),
            "currently payable choices: {rows:?}"
        );
    } else if !paused {
        assert!(!rows.iter().any(|row| row.mana_type == ManaType::Blue));
        assert_eq!(funders.len(), 1);
        assert!(activatable_land_mana_options(r.state(), funders[0], P0)
            .iter()
            .any(|row| row.mana_type == ManaType::Colorless));
    }
    (r, nykthos, aura, spiral, funders)
}

fn assert_replacement_pair(r: &GameRunner) {
    let WaitingFor::ReplacementChoice {
        player,
        candidate_count,
        candidates,
        ..
    } = &r.state().waiting_for
    else {
        panic!(
            "the real sacrifice/finish must reach a replacement-order choice, got {:?}",
            r.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*candidate_count, 2);
    assert_eq!(candidates.len(), 2);
    assert!(candidates
        .iter()
        .any(|candidate| candidate.source_name == "Rest in Peace"));
    assert!(candidates
        .iter()
        .any(|candidate| candidate.source_name == "Leyline of the Void"));
}

fn finish_growth_spiral(r: &mut GameRunner, spiral: ObjectId, exiled: bool, remaining: usize) {
    let library_before = r.state().players[0].library.len();
    assert_eq!(r.state().objects[&spiral].zone, Zone::Stack);
    r.resolve_top();
    // Growth Spiral may offer its optional land-put after the real draw.
    // Handle each observed continuation explicitly, including the independent
    // post-resolution graveyard replacement under RIP/Leyline.
    for _ in 0..4 {
        match &r.state().waiting_for {
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(*player, P0);
                r.act(GameAction::DecideOptionalEffect { accept: false })
                    .unwrap();
            }
            WaitingFor::EffectZoneChoice {
                player, min_count, ..
            } => {
                assert_eq!(*player, P0);
                assert_eq!(*min_count, 0);
                r.act(GameAction::SelectCards { cards: vec![] }).unwrap();
            }
            WaitingFor::ReplacementChoice { .. } => {
                assert_replacement_pair(r);
                r.act(GameAction::ChooseReplacement { index: 1 }).unwrap();
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unanswered Growth Spiral continuation: {other:?}"),
        }
    }
    // CR 608.2n + CR 614.1a + CR 616.1: RIP/Leyline also replace
    // the resolved instant's graveyard move; one draw happens before that move.
    assert_eq!(r.state().players[0].library.len(), library_before - 1);
    assert_eq!(
        r.state().objects[&spiral].zone,
        if exiled { Zone::Exile } else { Zone::Graveyard }
    );
    assert_complete(r, remaining);
}

#[test]
fn costed_counted_source_keeps_nondefault_aura_through_actual_payment() {
    let (mut r, nykthos, aura, spiral, funders) = nykthos_aura_board(false, 2);
    let paid = r.cast(spiral).commit();
    // CR 118.10 + CR 605.4a: independent C/C pays the activation once,
    // then Nykthos produces UU and its independently chosen Aura produces G.
    for source in &funders {
        assert_eq!(
            production_count(paid.events(), *source, ManaType::Colorless),
            1
        );
        assert!(paid.state().objects[source].tapped);
    }
    assert_eq!(production_count(paid.events(), nykthos, ManaType::Blue), 2);
    assert_eq!(production_count(paid.events(), aura, ManaType::Green), 1);
    assert_eq!(production_count(paid.events(), aura, ManaType::White), 0);
    assert!(paid.state().objects[&nykthos].tapped);
    assert_eq!(
        paid.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(nykthos))
    );
    // CR 601.2h: the spell spent G/U, leaving exactly one Nykthos U.
    assert_eq!(paid.state().objects[&spiral].mana_spent_to_cast_amount, 2);
    assert_eq!(
        paid.state().objects[&spiral]
            .mana_spent_source_snapshots
            .iter()
            .filter(|snapshot| snapshot.source_id == aura)
            .count(),
        1
    );
    assert!(paid.state().players[0]
        .mana_pool
        .units()
        .all(|unit| unit.source_id == nykthos && unit.color == ManaType::Blue));
    drop(paid);
    finish_growth_spiral(&mut r, spiral, false, 1);
}

#[test]
fn costed_counted_source_cannot_fund_itself_from_future_aura_output() {
    let (mut r, nykthos, _aura, spiral, funders) = nykthos_aura_board(false, 1);
    let (_, _, grouped) = legal_actions_full(r.state());
    assert!(grouped[&funders[0]].iter().any(
        |action| matches!(action, GameAction::TapLandForMana { selection, .. }
        if selection.mana_type == ManaType::Colorless)
    ));
    // CR 118.10 + CR 601.2h: one independently available C cannot pay
    // the two-mana activation, even though its future output could pay G/U.
    assert!(r.cast(spiral).try_resolve().is_err());
    assert!(!r.state().objects[&nykthos].tapped);
    assert!(!r.state().objects[&funders[0]].tapped);
    assert_eq!(r.state().objects[&spiral].zone, Zone::Hand);
    assert_complete(&r, 0);
}

fn quarry_aura_consent(
    paused: bool,
    aura_color: ManaType,
) -> (
    GameRunner,
    ObjectId,
    ObjectId,
    ObjectId,
    engine::types::mana::ManaSourceSelection,
) {
    let mut s = board();
    let quarry = s.add_land_from_oracle(P0, "Lazotep Quarry", QUARRY).id();
    s.add_creature(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"));
    let aura = s
        .add_enchantment_from_oracle(P0, "Fertile Ground", FERTILE_GROUND)
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
        .id();
    if paused {
        s.add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE)
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}"));
        s.add_enchantment_from_oracle(P1, "Leyline of the Void", LEYLINE_VOID)
            .with_mana_cost(parse_mtgjson_mana_cost("{2}{B}{B}"));
    }
    let spiral = spell(&mut s, "Growth Spiral", true, SPIRAL, "{G}{U}");
    let mut r = s.build();
    engine::game::effects::attach::attach_to(r.state_mut(), aura, quarry);
    evaluate_layers(r.state_mut());
    let card_id = r.state().objects[&spiral].card_id;
    r.act(GameAction::CastSpell {
        object_id: spiral,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::AutoExceptSacrificialMana,
    })
    .unwrap();
    let WaitingFor::ManaSourceSelection {
        player, options, ..
    } = &r.state().waiting_for
    else {
        panic!(
            "Quarry's printed sacrifice must require consent, got {:?}",
            r.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    let selection = options
        .iter()
        .find(|selection| {
            selection.source.object_id == quarry
                && matches!(
                    selection.output,
                    ManaSourceOutput::DeferredColorChoice {
                        quantity: ManaSourceQuantity::Fixed(1)
                    }
                )
                && selection.taps_for_mana.iter().any(|selected| {
                    selected.source.object_id == aura
                        && selected.production_override
                            == engine::types::game_state::ProductionOverride::SingleColor(
                                aura_color,
                            )
                })
        })
        .expect("the offered consent retains the independent Aura choice")
        .clone();
    assert!(!r.state().objects[&quarry].tapped);
    assert!(r.state().players[0].mana_pool.is_empty());
    (r, quarry, aura, spiral, selection)
}

fn pay_quarry_creature(r: &mut GameRunner) -> Vec<engine::types::events::GameEvent> {
    let WaitingFor::PayCost {
        player,
        kind: PayCostKind::Sacrifice,
        count,
        choices,
        ..
    } = &r.state().waiting_for
    else {
        panic!("the selected Quarry activation must ask for its real creature cost");
    };
    assert_eq!(*player, P0);
    assert_eq!(*count, 1);
    assert_eq!(choices.len(), 1);
    let creature = choices[0];
    assert_eq!(r.state().objects[&creature].name, "Grizzly Bears");
    r.act(GameAction::SelectCards {
        cards: vec![creature],
    })
    .unwrap()
    .events
}

#[test]
fn manual_sacrificial_source_keeps_its_independent_aura_and_base_choices() {
    for (base_color, aura_color) in [
        (ManaType::Blue, ManaType::Green),
        (ManaType::Green, ManaType::Blue),
    ] {
        let (mut r, quarry, aura, spiral, selection) = quarry_aura_consent(false, aura_color);
        let mut events = r
            .act(GameAction::ActivateManaSource { selection })
            .unwrap()
            .events;
        events.extend(pay_quarry_creature(&mut r));
        let WaitingFor::ChooseManaColor {
            player,
            choice: ManaChoicePrompt::SingleColor { options },
            context: engine::types::game_state::ManaChoiceContext::ManaAbility(pending),
        } = &r.state().waiting_for
        else {
            panic!("the base choice remains mandatory after actual cost payment");
        };
        assert_eq!(*player, P0);
        assert!(options.contains(&base_color));
        assert_eq!(pending.selected_taps_for_mana.len(), 1);
        assert_eq!(
            pending.selected_taps_for_mana[0].production_override,
            engine::types::game_state::ProductionOverride::SingleColor(aura_color)
        );
        assert_eq!(r.state().objects[&quarry].zone, Zone::Battlefield);
        assert!(r.state().objects[&quarry].tapped);
        assert!(r.state().players[0].mana_pool.is_empty());
        events.extend(
            r.act(GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(base_color),
                count: 1,
            })
            .unwrap()
            .events,
        );
        // CR 608.2d + CR 605.4a: the real manual choice consumer retains
        // the separately selected producer after sacrificing the selected creature.
        assert_eq!(production_count(&events, quarry, base_color), 1);
        assert_eq!(production_count(&events, aura, aura_color), 1);
        assert_eq!(production_count(&events, aura, ManaType::White), 0);
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ManaPayment { .. }
        ));
        r.act(GameAction::PassPriority).unwrap();
        assert_eq!(r.state().objects[&spiral].mana_spent_to_cast_amount, 2);
        finish_growth_spiral(&mut r, spiral, false, 0);
    }
}

#[test]
fn selected_aura_survives_prefunding_pause_roundtrip_and_terminal_siblings() {
    use engine::types::game_state::{GameState, PendingCostMoveResume, ProductionOverride};
    let (mut r, nykthos, aura, spiral, funders) = nykthos_aura_board(true, 0);
    let thrull = funders[0];
    let selected = activatable_land_mana_options(r.state(), nykthos, P0)
        .into_iter()
        .find(|row| {
            row.mana_type == ManaType::Colorless
                && row.taps_for_mana_overrides.iter().any(|(trigger, value)| {
                    trigger.source.object_id == aura
                        && *value == ProductionOverride::SingleColor(ManaType::Green)
                })
        })
        .unwrap()
        .semantic_selection(r.state())
        .unwrap()
        .taps_for_mana;
    let card_id = r.state().objects[&spiral].card_id;
    let mut events = r
        .act(GameAction::CastSpell {
            object_id: spiral,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap()
        .events;
    assert_replacement_pair(&r);
    assert!(r.state().objects[&thrull].tapped);
    assert!(!r.state().objects[&nykthos].tapped);
    assert_eq!(production_count(&events, nykthos, ManaType::Blue), 0);
    assert_eq!(production_count(&events, aura, ManaType::Green), 0);
    assert!(r.state().pending_taps_for_mana_overrides.is_empty());
    let Some(PendingCostMoveResume::ManaAbilityPayment { pending, cursor }) =
        &r.state().pending_cost_move_resume
    else {
        panic!("the Basal Thrull child must park the existing mana-cost cursor");
    };
    assert_eq!(pending.source_id, thrull);
    let parent = cursor
        .parent
        .as_ref()
        .expect("prepared Nykthos exists before prefunding pauses");
    assert_eq!(parent.pending.source_id, nykthos);
    assert_eq!(
        parent.pending.color_override,
        Some(ProductionOverride::SingleColor(ManaType::Blue))
    );
    assert_eq!(parent.pending.selected_taps_for_mana, selected);
    assert_eq!(
        parent.pending.announced_source_incarnation,
        Some(r.state().objects[&nykthos].incarnation)
    );
    assert!(
        !parent.cursor.remaining.is_empty(),
        "prefunding has not paid the prepared activation's costs"
    );
    let wire = serde_json::to_vec(r.state()).unwrap();
    let restored: GameState = serde_json::from_slice(&wire).unwrap();
    assert_eq!(
        serde_json::to_value(&restored.pending_cost_move_resume).unwrap(),
        serde_json::to_value(&r.state().pending_cost_move_resume).unwrap()
    );
    let mut retired = GameRunner::from_state(restored.clone());
    let prior = serde_json::to_value(&retired.state().pending_cost_move_resume).unwrap();
    assert!(retired.act(GameAction::CancelCast).is_err());
    assert!(retired
        .act(GameAction::ChooseReplacement { index: usize::MAX })
        .is_err());
    assert_eq!(
        serde_json::to_value(&retired.state().pending_cost_move_resume).unwrap(),
        prior
    );
    // CR 104.1 + CR 104.3a + CR 800.4a: terminal ownership cannot
    // resume an unproduced selected activation after the player concedes.
    let terminal = retired.act(GameAction::Concede { player_id: P0 }).unwrap();
    assert!(matches!(
        retired.state().waiting_for,
        WaitingFor::GameOver { .. }
    ));
    assert_eq!(
        production_count(&terminal.events, nykthos, ManaType::Blue),
        0
    );
    assert_eq!(production_count(&terminal.events, aura, ManaType::Green), 0);
    assert!(retired
        .act(GameAction::ChooseReplacement { index: 1 })
        .is_err());
    r = GameRunner::from_state(restored);
    assert_replacement_pair(&r);
    events.extend(
        r.act(GameAction::ChooseReplacement { index: 1 })
            .unwrap()
            .events,
    );
    // CR 616.1 + CR 118.10 + CR 605.4a: Basal Thrull's BB funds the
    // activation before its UU and exact Aura G exist, once after restore.
    assert_eq!(r.state().objects[&thrull].zone, Zone::Exile);
    assert_eq!(production_count(&events, thrull, ManaType::Black), 2);
    assert_eq!(production_count(&events, nykthos, ManaType::Blue), 2);
    assert_eq!(production_count(&events, aura, ManaType::Green), 1);
    assert_eq!(production_count(&events, aura, ManaType::White), 0);
    assert_eq!(r.state().objects[&spiral].mana_spent_to_cast_amount, 2);
    assert!(r.state().players[0]
        .mana_pool
        .units()
        .all(|unit| unit.source_id == nykthos && unit.color == ManaType::Blue));
    assert!(r.state().pending_taps_for_mana_overrides.is_empty());
    finish_growth_spiral(&mut r, spiral, true, 1);
}

#[test]
fn manual_selected_aura_survives_actual_cost_pause_and_color_response() {
    let (mut r, quarry, aura, spiral, selection) = quarry_aura_consent(true, ManaType::Green);
    let mut events = r
        .act(GameAction::ActivateManaSource { selection })
        .unwrap()
        .events;
    events.extend(pay_quarry_creature(&mut r));
    assert_replacement_pair(&r);
    assert_eq!(production_count(&events, quarry, ManaType::Blue), 0);
    assert_eq!(production_count(&events, aura, ManaType::Green), 0);
    assert!(r.state().pending_taps_for_mana_overrides.is_empty());
    let restored = serde_json::from_slice(&serde_json::to_vec(r.state()).unwrap()).unwrap();
    r = GameRunner::from_state(restored);
    events.extend(
        r.act(GameAction::ChooseReplacement { index: 1 })
            .unwrap()
            .events,
    );
    let WaitingFor::ChooseManaColor {
        context: engine::types::game_state::ManaChoiceContext::ManaAbility(pending),
        player,
        choice: ManaChoicePrompt::SingleColor { options },
    } = &r.state().waiting_for
    else {
        panic!("resumed actual cost payment must retain the mandatory base choice");
    };
    assert_eq!(*player, P0);
    assert!(options.contains(&ManaType::Blue));
    assert_eq!(pending.selected_taps_for_mana.len(), 1);
    assert_eq!(pending.selected_taps_for_mana[0].source.object_id, aura);
    assert_eq!(
        pending.selected_taps_for_mana[0].production_override,
        engine::types::game_state::ProductionOverride::SingleColor(ManaType::Green)
    );
    assert_eq!(r.state().objects[&quarry].zone, Zone::Battlefield);
    assert!(r.state().objects[&quarry].tapped);
    events.extend(
        r.act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Blue),
            count: 1,
        })
        .unwrap()
        .events,
    );
    // CR 608.2d + CR 605.4a + CR 616.1: the resumed manual color
    // consumer preserves the exact selected trigger after replacement.
    assert_eq!(production_count(&events, quarry, ManaType::Blue), 1);
    assert_eq!(production_count(&events, aura, ManaType::Green), 1);
    assert_eq!(production_count(&events, aura, ManaType::White), 0);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    r.act(GameAction::PassPriority).unwrap();
    finish_growth_spiral(&mut r, spiral, true, 0);
}

fn owl(s: &mut GameScenario) -> ObjectId {
    s.add_creature_from_oracle(P0, "Rimefeather Owl", 1, 1, OWL)
        .as_snow()
        .with_subtypes(vec!["Bird"])
        .with_mana_cost(parse_mtgjson_mana_cost("{5}{U}{U}"))
        .id()
}

fn ice_permanent(
    r: &mut GameRunner,
    owl: ObjectId,
    target: ObjectId,
    snow: ObjectId,
    ordinary: ObjectId,
) {
    finish_snow_forest(r, snow);
    evaluate_layers(r.state_mut());
    float_land(r, snow, ManaType::Blue);
    float_land(r, ordinary, ManaType::Colorless);
    assert_eq!(r.state().players[0].mana_pool.total(), 2);
    r.activate(owl, 0).target_object(target).resolve();
    // CR 205.4g + CR 608.2h: Owl's real ice-counter effect makes this
    // permanent Snow; the other producer does not inherit that quality.
    assert_eq!(
        r.state().objects[&target]
            .counters(Reader::Outside)
            .get(&CounterType::Generic("ice".into())),
        Some(&1)
    );
    assert!(r.state().objects[&target]
        .card_types
        .supertypes
        .contains(&Supertype::Snow));
    assert_complete(r, 0);
}

fn assert_any_one(r: &GameRunner, source: ObjectId) -> usize {
    r.state().objects[&source]
        .abilities
        .iter()
        .position(|a| {
            matches!(
                &*a.effect,
                Effect::Mana {
                    produced: ManaProduction::AnyOneColor { .. },
                    ..
                }
            )
        })
        .expect("real Oracle ability must reach AnyOneColor")
}

#[test]
fn activation_color_rider_filters_type_agnostic_source_rows() {
    // CR 106.6: Throne's printed activation permits only its chosen color.
    // The Z variant is supplemental: combine that real rider with Experiment
    // Five's source-quality shard to exercise the empty acceptable-type list.
    // This does not claim that Throne has a printed Z activation.
    const THRONE: &str = "As Throne of Eldraine enters, choose a color.\n{T}: Add four mana of the chosen color. Spend this mana only to cast monocolored spells of that color.\n{3}, {T}: Draw two cards. Spend only mana of the chosen color to activate this ability.";
    for cost in ["{3}", "{Z}"] {
        for with_lotus in [true, false] {
            let mut s = board();
            let throne = s
                .add_creature_from_oracle(
                    P0,
                    "Throne of Eldraine",
                    0,
                    1,
                    &THRONE.replace("{3}", cost),
                )
                .as_artifact()
                .id();
            let boilerworks = s.add_land_from_oracle(P0, "Izzet Boilerworks",
                "This land enters tapped.\nWhen this land enters, return a land you control to its owner's hand.\n{T}: Add {U}{R}.").id();
            let lotus = with_lotus.then(|| {
                s.add_creature_from_oracle(P0, "Gilded Lotus", 0, 1, LOTUS)
                    .as_artifact()
                    .id()
            });
            let mut r = s.build();
            r.state_mut()
                .objects
                .get_mut(&throne)
                .unwrap()
                .chosen_attributes
                .push(ChosenAttribute::Color(ManaColor::Green));
            // Scenario construction places permanents directly; this fixture
            // starts on a later turn with Boilerworks available for tapping.
            r.state_mut().objects.get_mut(&boilerworks).unwrap().tapped = false;
            let (index, ability) = activated_ability_definitions(r.state(), throne)
                .into_iter()
                .find(|(_, ability)| matches!(ability.effect.as_ref(), Effect::Draw { .. }))
                .expect("the actual Throne draw rider must parse");
            assert_eq!(
                ability.activation_mana_payment_restriction,
                Some(ActivationManaPaymentRestriction::OnlySourceChosenColor)
            );
            let rows = activatable_mana_source_selections(r.state(), P0);
            assert!(
                rows.iter().any(|row| row.source.object_id == boilerworks),
                "the off-color multicolor source must reach source selection"
            );
            let result = r.act(GameAction::ActivateAbility {
                source_id: throne,
                ability_index: index,
                payment_mode: CastPaymentMode::Auto,
            });
            assert!(
                !r.state().objects[&boilerworks].tapped,
                "off-color mana cannot pay the chosen-green activation"
            );
            if let Some(lotus) = lotus {
                result.expect("Lotus's green row pays despite earlier off-color rows");
                assert!(r.state().objects[&lotus].tapped);
                assert!(r.state().objects[&throne].tapped);
                assert_eq!(r.state().stack.len(), 1);
                let expected_surplus = if cost == "{Z}" { 2 } else { 0 };
                assert_eq!(r.state().players[0].mana_pool.total(), expected_surplus);
                assert!(r.state().players[0]
                    .mana_pool
                    .units()
                    .all(|unit| unit.source_id == lotus && unit.color == ManaType::Green));
                r.pass_both_players();
                assert_eq!(r.state().players[0].hand.len(), 2);
                assert_complete(&r, expected_surplus);
            } else {
                assert!(result.is_err(), "off-color sources alone must fail payment");
                assert!(!r.state().objects[&throne].tapped);
                assert!(r.state().players[0].hand.is_empty());
                assert_complete(&r, 0);
            }
        }
    }
}

// CR 205.4g: preserve the printed Snow supertype through layer rebuilds.
fn snow_forest(s: &mut GameScenario) -> ObjectId {
    s.add_land_from_oracle(P0, "Snow-Covered Forest", "({T}: Add {G}.)")
        .as_snow()
        .with_subtypes(vec!["Forest"])
        .id()
}

// The Oracle constructor supplies Land and Forest; complete the printed Basic
// supertype as well, so this fixture follows the real source preference tier.
fn finish_snow_forest(r: &mut GameRunner, forest: ObjectId) {
    let object = r.state_mut().objects.get_mut(&forest).unwrap();
    object.base_card_types.supertypes.push(Supertype::Basic);
    object.card_types.supertypes.push(Supertype::Basic);
}

#[test]
fn counted_druid_generic_surplus_does_not_replace_snow_payment() {
    // CR 107.4h: Sphere makes the actual Astrolabe cost {1}{S}; the Druid's
    // three ordinary units can pay the generic unit, never the snow symbol.
    let mut s = board();
    let druid = s.add_creature_from_oracle(P0, "Incubation Druid", 0, 2,
        "{T}: Add one mana of any type that a land you control could produce. If this creature has a +1/+1 counter on it, add three mana of that type instead.\n{3}{G}{G}: Adapt 3. (If this creature has no +1/+1 counters on it, put three +1/+1 counters on it.)")
        .with_plus_counters(1).with_subtypes(vec!["Elf", "Druid"]).id();
    let wastes = s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id();
    let forest = snow_forest(&mut s);
    s.add_artifact_from_oracle(P0, "Sphere of Resistance", "Spells cost {1} more to cast.");
    let astrolabe = s.add_artifact_to_hand_from_oracle(P0, "Arcum's Astrolabe",
        "({S} can be paid with one mana from a snow source.)\nWhen this artifact enters, draw a card.\n{1}, {T}: Add one mana of any color.")
        .as_snow().with_mana_cost(parse_mtgjson_mana_cost("{S}")).id();
    let mut r = s.build();
    finish_snow_forest(&mut r, forest);
    r.state_mut().objects.get_mut(&wastes).unwrap().tapped = true;
    // Tapped Wastes still supplies the Druid's legal colorless production type.
    assert!(activatable_mana_source_selections(r.state(), P0)
        .iter()
        .any(|selection| selection.source.object_id == druid));
    r.cast(astrolabe)
        .resolve()
        .assert_zone(&[astrolabe], Zone::Battlefield);
    assert!(r.state().objects[&druid].tapped);
    assert!(r.state().objects[&forest].tapped);
    assert!(r.state().objects[&wastes].tapped);
    assert_complete(&r, 2);
    assert!(r.state().players[0]
        .mana_pool
        .units()
        .all(|unit| unit.supertype != Some(engine::types::mana::ManaSupertype::Snow)));
}

#[test]
fn snow_land_and_nonsnow_aura_reserve_distinct_units() {
    // CR 106.3 + CR 107.4h: Wild Growth's G pays G; the land's G pays S.
    // Both are green, but only one came from a snow source.
    for (float_first, life_permission, use_birds) in [
        (false, false, false),
        (true, false, false),
        (true, true, false),
        (false, false, true),
    ] {
        let mut s = board();
        let forest = snow_forest(&mut s);
        let (growth, birds) = if use_birds {
            let birds = s
                .add_creature_from_oracle(
                    P0,
                    "Birds of Paradise",
                    0,
                    1,
                    "Flying\n{T}: Add one mana of any color.",
                )
                .with_subtypes(vec!["Bird"])
                .id();
            (None, Some(birds))
        } else {
            let growth = s.add_enchantment_from_oracle(P0, "Wild Growth",
                "Enchant land\nWhenever enchanted land is tapped for mana, its controller adds an additional {G}.")
                .with_subtypes(vec!["Aura"]).id();
            (Some(growth), None)
        };
        s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.");
        let snow_swamp = if life_permission {
            s.add_creature_from_oracle(P0, "K'rrik, Son of Yawgmoth", 2, 2,
                "({B/P} can be paid with either {B} or 2 life.)\nLifelink\nFor each {B} in a cost, you may pay 2 life rather than pay that mana.\nWhenever you cast a black spell, put a +1/+1 counter on K'rrik.")
                .as_legendary().with_subtypes(vec!["Phyrexian", "Horror", "Minion"]);
            Some(
                s.add_land_from_oracle(P0, "Snow-Covered Swamp", "({T}: Add {B}.)")
                    .as_snow()
                    .with_subtypes(vec!["Swamp"])
                    .id(),
            )
        } else {
            s.add_basic_land(P0, ManaColor::Black);
            None
        };
        for color in [ManaColor::White, ManaColor::Blue, ManaColor::Red] {
            s.add_basic_land(P0, color);
        }
        let wurm = s.add_creature_to_hand_from_oracle(P0, "Wowzer, the Aspirational", 10, 10,
        "Whenever Wowzer, the Aspirational attacks, if you have an {E}, control a Blood, a Clue, a Food, a Map, a Powerstone, and a Treasure, are the monarch, and have the city's blessing and the initiative, you win the game.")
        .as_legendary().as_snow().with_subtypes(vec!["Wurm"])
        .with_mana_cost(parse_mtgjson_mana_cost("{C}{W}{U}{B}{R}{G}{S}")).id();
        let mut r = s.build();
        finish_snow_forest(&mut r, forest);
        if let Some(swamp) = snow_swamp {
            finish_snow_forest(&mut r, swamp);
        }
        if let Some(growth) = growth {
            engine::game::effects::attach::attach_to(r.state_mut(), growth, forest);
        }
        evaluate_layers(r.state_mut());
        if float_first {
            let (_, _, grouped) = legal_actions_full(r.state());
            let action = grouped[&forest]
                .iter()
                .find(|action| {
                    matches!(action, GameAction::TapLandForMana { selection, .. }
                if selection.mana_type == ManaType::Green)
                })
                .expect("snow Forest exposes its green mana action")
                .clone();
            r.act(action).unwrap();
            assert_complete(&r, 2);
            assert_eq!(
                r.state().players[0]
                    .mana_pool
                    .units()
                    .filter(|unit| unit.supertype == Some(engine::types::mana::ManaSupertype::Snow))
                    .count(),
                1,
                "the existing pool has one snow and one ordinary green unit"
            );
        }
        if life_permission {
            let card_id = r.state().objects[&wurm].card_id;
            r.act(GameAction::CastSpell {
                object_id: wurm,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("announce Wowzer with K'rrik's live permission");
            let WaitingFor::PhyrexianPayment { shards, .. } = &r.state().waiting_for else {
                panic!("K'rrik must offer the deferred black payment");
            };
            assert_eq!(shards.len(), 1);
            assert_eq!(
                shards[0].shard_index, 3,
                "the printed black index survives deferral"
            );
            assert_eq!(
                shards[0].options,
                ShardOptions::ManaOrLife,
                "the snow preview preserves black by paying G with Wild Growth and S with Forest"
            );
            r.act(GameAction::SubmitPhyrexianChoices {
                choices: vec![ShardChoice::PayMana],
            })
            .expect("pay black mana after the snow requirement");
            r.advance_until_stack_empty();
            assert_eq!(r.state().objects[&wurm].zone, Zone::Battlefield);
        } else {
            r.cast(wurm)
                .resolve()
                .assert_zone(&[wurm], Zone::Battlefield);
        }
        assert!(r.state().objects[&forest].tapped);
        if let Some(birds) = birds {
            assert!(
                r.state().objects[&birds].tapped,
                "ordinary green from the multicolor source must pay G while Forest pays S"
            );
        }
        assert_complete(&r, 0);
    }
}

#[test]
fn snow_pool_payment_preserves_strict_and_source_constrained_demand() {
    // Supplemental pool invariants, not invented printed cards: Wowzer covers
    // mixed colored/Snow payment above; Experiment Five's printed {1}{Z}
    // activation is the real source-constrained symbol, without a Snow symbol.
    // CR 601.2h + CR 107.4h: USU, SZ and ZUS must admit complete payment.
    let snow_blue = engine::types::mana::ManaUnit {
        supertype: Some(ManaSupertype::Snow),
        ..snow_regression_unit(ManaType::Blue, 1)
    };
    for (cost, units, expected_pips) in [
        (
            "{U}{S}{U}",
            vec![
                snow_blue.clone(),
                snow_regression_unit(ManaType::Blue, 2),
                engine::types::mana::ManaUnit {
                    supertype: Some(ManaSupertype::Snow),
                    ..snow_regression_unit(ManaType::Green, 3)
                },
            ],
            vec![2, 1, 3],
        ),
        (
            "{S}{Z}",
            vec![
                engine::types::mana::ManaUnit {
                    source_could_produce_two_or_more_colors: true,
                    ..snow_blue
                },
                engine::types::mana::ManaUnit {
                    source_could_produce_two_or_more_colors: true,
                    ..snow_regression_unit(ManaType::Blue, 2)
                },
            ],
            vec![2, 1],
        ),
        (
            "{Z}{U}{S}",
            vec![
                engine::types::mana::ManaUnit {
                    supertype: Some(ManaSupertype::Snow),
                    source_could_produce_two_or_more_colors: true,
                    ..snow_regression_unit(ManaType::Green, 1)
                },
                engine::types::mana::ManaUnit {
                    source_could_produce_two_or_more_colors: true,
                    ..snow_regression_unit(ManaType::Blue, 2)
                },
                engine::types::mana::ManaUnit {
                    supertype: Some(ManaSupertype::Snow),
                    ..snow_regression_unit(ManaType::Green, 3)
                },
            ],
            vec![1, 2, 3],
        ),
    ] {
        let mut pool = ManaPool::from_units(units);
        let cost = parse_mtgjson_mana_cost(cost);
        assert!(can_pay_for_spell(
            &pool,
            &cost,
            None,
            CostPermissionContext::default()
        ));
        let (spent, life) = pay_from_pool(&mut pool, &cost).unwrap();
        assert!(life.is_empty());
        assert_eq!(pool.total(), 0);
        assert_eq!(
            spent.iter().map(|unit| unit.pip_id.0).collect::<Vec<_>>(),
            expected_pips
        );
    }
}

#[test]
fn snow_pool_payment_preserves_permitted_off_color_mana() {
    // These are supplemental pool shapes, not printed cards. Mycosynth Lattice
    // plus printed Wowzer exercises the permission through public casting below;
    // Experiment Five establishes Z's real source-quality requirement.
    let snow = |color, id, multicolor| ManaUnit {
        supertype: Some(ManaSupertype::Snow),
        source_could_produce_two_or_more_colors: multicolor,
        ..snow_regression_unit(color, id)
    };
    for permission in [
        ManaSpendPermission::AnyColor,
        ManaSpendPermission::AnyTypeOrColor,
    ] {
        for (cost, units, expected) in [
            (
                "{S}{U}",
                vec![
                    snow(ManaType::Blue, 1, false),
                    snow_regression_unit(ManaType::Red, 2),
                ],
                vec![2, 1],
            ),
            // Both remaining quality counts individually stay at one if U
            // consumes pip 1, but a single dual-quality pip cannot pay Z AND S.
            (
                "{U}{Z}{S}",
                vec![
                    snow(ManaType::Blue, 1, true),
                    snow(ManaType::Green, 2, true),
                    snow_regression_unit(ManaType::Red, 3),
                ],
                vec![3, 1, 2],
            ),
        ] {
            let cost = parse_mtgjson_mana_cost(cost);
            let mut pool = ManaPool::from_units(units);
            assert!(can_pay_for_spell(
                &pool,
                &cost,
                None,
                CostPermissionContext {
                    mana_spend_permission: Some(permission.into()),
                    ..Default::default()
                }
            ));
            let (spent, life) = pay_cost_with_demand_and_choices(
                &mut pool,
                &cost,
                None,
                None,
                Some(permission.into()),
                None,
                LifePaymentColors::EMPTY,
                &[],
            )
            .unwrap();
            assert_eq!(
                spent.iter().map(|u| u.pip_id.0).collect::<Vec<_>>(),
                expected
            );
            assert!(life.is_empty());
            assert!(pool.is_empty());
        }
    }
    // CR 106.6: an otherwise useful off-color unit remains unusable under
    // its attached restriction; rejecting the payment must remain atomic.
    let cost = parse_mtgjson_mana_cost("{S}{U}");
    for permission in [None, Some(ManaSpendPermission::AnyColor.into())] {
        let mut pool = ManaPool::from_units(vec![
            snow(ManaType::Blue, 1, false),
            ManaUnit {
                restrictions: vec![ManaRestriction::OnlyForActivation],
                ..snow_regression_unit(ManaType::Red, 2)
            },
        ]);
        assert!(!can_pay_for_spell(
            &pool,
            &cost,
            Some(&PaymentContext::Effect),
            CostPermissionContext {
                mana_spend_permission: permission,
                ..Default::default()
            }
        ));
        assert!(pay_cost_with_demand_and_choices(
            &mut pool,
            &cost,
            None,
            Some(&PaymentContext::Effect),
            permission,
            None,
            LifePaymentColors::EMPTY,
            &[]
        )
        .is_err());
        assert_eq!(pool.total(), 2);
    }
    // The spend-as permission cannot erase a colorless or Snow requirement.
    for (permission, payable) in [
        (ManaSpendPermission::AnyColor, false),
        (ManaSpendPermission::AnyTypeOrColor, true),
    ] {
        let pool = ManaPool::from_units(vec![
            snow(ManaType::Colorless, 1, false),
            snow_regression_unit(ManaType::Red, 2),
        ]);
        assert_eq!(
            can_pay_for_spell(
                &pool,
                &parse_mtgjson_mana_cost("{C}{S}"),
                None,
                CostPermissionContext {
                    mana_spend_permission: Some(permission.into()),
                    ..Default::default()
                }
            ),
            payable
        );
    }

    // CR 118.3a: an eligible explicit pin still wins. This pool has spare snow,
    // so honoring that pin completes payment rather than stranding S.
    let mut pool = ManaPool::from_units(vec![
        snow(ManaType::Blue, 1, false),
        snow_regression_unit(ManaType::Blue, 2),
        snow(ManaType::Green, 3, false),
    ]);
    let (spent, _) = pay_cost_with_demand_and_choices(
        &mut pool,
        &cost,
        None,
        None,
        None,
        None,
        LifePaymentColors::EMPTY,
        &[ManaPipId(1)],
    )
    .unwrap();
    assert_eq!(
        spent.iter().map(|u| u.pip_id.0).collect::<Vec<_>>(),
        vec![1, 3]
    );
    assert_eq!(pool.units().next().unwrap().pip_id, ManaPipId(2));
}

#[test]
fn snow_pool_payment_preserves_later_z_mana() {
    // Supplemental U/Z/S permutations, not printed-card claims. Wowzer supplies
    // mixed colored/Snow requirements; Experiment Five supplies printed Z.
    let snow = |color, id, multicolor| ManaUnit {
        supertype: Some(ManaSupertype::Snow),
        source_could_produce_two_or_more_colors: multicolor,
        ..snow_regression_unit(color, id)
    };
    let z = |color, id| ManaUnit {
        source_could_produce_two_or_more_colors: true,
        ..snow_regression_unit(color, id)
    };
    for cost in ["{U}{Z}{S}", "{S}{U}{Z}"] {
        let cost = parse_mtgjson_mana_cost(cost);
        let mut pool = ManaPool::from_units(vec![
            snow(ManaType::Blue, 1, false),
            z(ManaType::Blue, 2),
            snow(ManaType::Green, 3, false),
        ]);
        assert!(can_pay_for_spell(
            &pool,
            &cost,
            None,
            CostPermissionContext::default()
        ));
        let (spent, life) = pay_cost_with_demand_and_choices(
            &mut pool,
            &cost,
            None,
            None,
            None,
            None,
            LifePaymentColors::EMPTY,
            &[],
        )
        .unwrap();
        assert_eq!(
            spent.iter().map(|u| u.pip_id.0).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert!(life.is_empty());
        assert!(pool.is_empty());
    }

    // Restricted quality-bearing decoys cannot make the sole usable Z unit
    // appear spare. The matching unrestricted unit is already covered above.
    let mut pool = ManaPool::from_units(vec![
        snow(ManaType::Blue, 1, false),
        z(ManaType::Blue, 2),
        snow(ManaType::Green, 3, false),
        ManaUnit {
            restrictions: vec![ManaRestriction::OnlyForActivation],
            ..z(ManaType::Red, 4)
        },
    ]);
    let (spent, _) = pay_cost_with_demand_and_choices(
        &mut pool,
        &parse_mtgjson_mana_cost("{U}{Z}{S}"),
        None,
        Some(&PaymentContext::Effect),
        None,
        None,
        LifePaymentColors::EMPTY,
        &[],
    )
    .unwrap();
    assert_eq!(
        spent.iter().map(|u| u.pip_id.0).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert_eq!(pool.units().next().unwrap().pip_id, ManaPipId(4));

    // With no Snow requirement the old non-Z preference remains unchanged.
    let mut pool = ManaPool::from_units(vec![z(ManaType::Blue, 1), snow(ManaType::Blue, 2, false)]);
    let (spent, _) = pay_cost_with_demand_and_choices(
        &mut pool,
        &parse_mtgjson_mana_cost("{U}"),
        None,
        None,
        None,
        None,
        LifePaymentColors::EMPTY,
        &[],
    )
    .unwrap();
    assert_eq!(spent[0].pip_id, ManaPipId(2));

    // The preview must preserve the same quality allocation before offering
    // a later Phyrexian mana option, using its original printed index.
    let cost = parse_mtgjson_mana_cost("{U}{Z}{S}{B/P}");
    let mut pool = ManaPool::from_units(vec![
        snow(ManaType::Blue, 1, false),
        z(ManaType::Blue, 2),
        snow(ManaType::Green, 3, false),
        snow_regression_unit(ManaType::Black, 4),
    ]);
    let preview = compute_phyrexian_shards(
        &pool,
        &cost,
        None,
        CostPermissionContext {
            max_life: 1,
            ..Default::default()
        },
    );
    assert_eq!(preview.len(), 1);
    assert_eq!(preview[0].shard_index, 3);
    assert_eq!(preview[0].options, ShardOptions::ManaOrLife);
    let (spent, life) = pay_cost_with_demand_and_choices(
        &mut pool,
        &cost,
        None,
        None,
        None,
        Some(&[ShardChoice::PayMana]),
        LifePaymentColors::EMPTY,
        &[],
    )
    .unwrap();
    assert_eq!(
        spent.iter().map(|u| u.pip_id.0).collect::<Vec<_>>(),
        vec![1, 2, 3, 4]
    );
    assert!(life.is_empty());
    assert!(pool.is_empty());
}

#[test]
fn snow_pool_z_fallback_preserves_snow_before_phyrexian_life() {
    // Supplemental combined shape, not a printed-card claim: Experiment Five
    // supplies Z, Wowzer supplies Snow, and Gitaxian Probe supplies U/P.
    // No printed card combines these requirements. CR 107.4f + CR 107.4h:
    // spend ordinary U on Z, snow G on S, and two life on U/P.
    let pool = ManaPool::from_units(vec![
        ManaUnit {
            supertype: Some(ManaSupertype::Snow),
            source_could_produce_two_or_more_colors: true,
            ..snow_regression_unit(ManaType::Green, 1)
        },
        ManaUnit {
            source_could_produce_two_or_more_colors: true,
            ..snow_regression_unit(ManaType::Blue, 2)
        },
    ]);
    for context in [None, Some(PaymentContext::Effect)] {
        for (text, phyrexian_index) in [("{Z}{U/P}{S}", 1), ("{S}{Z}{U/P}", 2), ("{U/P}{S}{Z}", 0)]
        {
            let cost = parse_mtgjson_mana_cost(text);
            let permissions = CostPermissionContext {
                max_life: 1,
                ..Default::default()
            };
            assert!(can_pay_for_spell(
                &pool,
                &cost,
                context.as_ref(),
                permissions
            ));
            // CR 118.3: the same pool cannot pay the cost without two life.
            assert!(!can_pay_for_spell(
                &pool,
                &cost,
                context.as_ref(),
                CostPermissionContext::default(),
            ));
            let preview = compute_phyrexian_shards(&pool, &cost, context.as_ref(), permissions);
            assert_eq!(preview.len(), 1);
            assert_eq!(preview[0].shard_index, phyrexian_index);
            assert_eq!(preview[0].options, ShardOptions::LifeOnly);
            let mut mana_only_pool = pool.clone();
            assert!(pay_cost_with_demand_and_choices(
                &mut mana_only_pool,
                &cost,
                None,
                context.as_ref(),
                None,
                Some(&[ShardChoice::PayMana]),
                LifePaymentColors::EMPTY,
                &[],
            )
            .is_err());
            assert_eq!(
                mana_only_pool, pool,
                "forced mana cannot consume a partial payment"
            );
            for choices in [None, Some([ShardChoice::PayLife])] {
                let mut payment_pool = pool.clone();
                let (spent, life) = pay_cost_with_demand_and_choices(
                    &mut payment_pool,
                    &cost,
                    None,
                    context.as_ref(),
                    None,
                    choices.as_ref().map(|choices| choices.as_slice()),
                    LifePaymentColors::EMPTY,
                    &[],
                )
                .unwrap();
                assert_eq!(
                    spent.iter().map(|unit| unit.pip_id.0).collect::<Vec<_>>(),
                    vec![2, 1]
                );
                assert_eq!(life.len(), 1);
                assert_eq!(life[0].amount, 2);
                assert!(payment_pool.is_empty());
            }
        }

        // With no Snow cost, retain the first Z source and pay U/P with mana.
        // An explicit pin still selects that source when spare Snow makes the
        // full cost payable. Both controls preserve the original source order.
        for (text, pins, extra_snow, expected_pips) in [
            ("{Z}{U/P}", vec![], false, vec![1, 2]),
            ("{Z}{U/P}{S}", vec![ManaPipId(1)], true, vec![1, 3, 2]),
        ] {
            let mut payment_pool = pool.clone();
            if extra_snow {
                payment_pool.add(ManaUnit {
                    supertype: Some(ManaSupertype::Snow),
                    ..snow_regression_unit(ManaType::Red, 3)
                });
            }
            let (spent, life) = pay_cost_with_demand_and_choices(
                &mut payment_pool,
                &parse_mtgjson_mana_cost(text),
                None,
                context.as_ref(),
                None,
                None,
                LifePaymentColors::EMPTY,
                &pins,
            )
            .unwrap();
            assert_eq!(
                spent.iter().map(|unit| unit.pip_id.0).collect::<Vec<_>>(),
                expected_pips
            );
            assert!(life.is_empty());
            assert!(payment_pool.is_empty());
        }
    }
}

// Supplemental combinations of Experiment Five's Z, Ulalek's C/color,
// Edge of the Divinity's W/B, Arcum's Astrolabe's S and Gut Shot's R/P.
// No printed card is claimed to have these complete costs. The real land
// Oracle below supplies every unit through public actions (CR 601.2g).
fn float_hybrid_reserve_sources(
    cost: &str,
    sources: &[(&str, ManaType)],
    life_after_activations: i32,
) -> (GameRunner, ObjectId) {
    float_hybrid_reserve_sources_with_extra(cost, sources, life_after_activations, None)
}

fn float_hybrid_reserve_sources_with_extra(
    cost: &str,
    sources: &[(&str, ManaType)],
    life_after_activations: i32,
    extra_land: Option<ManaColor>,
) -> (GameRunner, ObjectId) {
    let mut s = board();
    let mut ids = Vec::new();
    for &(name, color) in sources {
        let (text, subtypes, snow, multicolor) = match name {
            "Highland Forest" => (
                "({T}: Add {R} or {G}.)\nThis land enters tapped.",
                vec!["Mountain", "Forest"],
                true,
                true,
            ),
            "Adarkar Wastes" => (
                "{T}: Add {C}.\n{T}: Add {W} or {U}. This land deals 1 damage to you.",
                vec![],
                false,
                true,
            ),
            "Caves of Koilos" => (
                "{T}: Add {C}.\n{T}: Add {W} or {B}. This land deals 1 damage to you.",
                vec![],
                false,
                true,
            ),
            "Island" => ("({T}: Add {U}.)", vec!["Island"], false, false),
            "Swamp" => ("({T}: Add {B}.)", vec!["Swamp"], false, false),
            "Plains" => ("({T}: Add {W}.)", vec!["Plains"], false, false),
            "Mountain" | "Snow-Covered Mountain" => (
                "({T}: Add {R}.)",
                vec!["Mountain"],
                name == "Snow-Covered Mountain",
                false,
            ),
            _ => panic!("unlisted real mana source {name}"),
        };
        let mut source = s.add_land_from_oracle(P0, name, text);
        source.with_subtypes(subtypes);
        let id = if snow {
            source.as_snow().id()
        } else {
            source.id()
        };
        let damage = i32::from(
            matches!(name, "Adarkar Wastes" | "Caves of Koilos") && color != ManaType::Colorless,
        );
        ids.push((id, color, snow, multicolor, damage));
    }
    if let Some(color) = extra_land {
        s.add_basic_land(P0, color);
    }
    let creature = s
        .add_creature_to_hand_from_oracle(P0, "Supplemental hybrid/Z/S payment", 1, 1, "")
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id();
    let mut r = s.build();
    let activation_damage: i32 = ids.iter().map(|(_, _, _, _, damage)| damage).sum();
    r.state_mut().players[0].life = life_after_activations + activation_damage;
    for ((id, _, _, _, _), (name, _)) in ids.iter().zip(sources) {
        // All lands have been controlled since an earlier turn. Finish the
        // printed Basic supertype, then let the ordinary layer pass run.
        r.state_mut().objects.get_mut(id).unwrap().tapped = false;
        if !matches!(
            *name,
            "Highland Forest" | "Adarkar Wastes" | "Caves of Koilos"
        ) {
            finish_snow_forest(&mut r, *id);
        }
    }
    evaluate_layers(r.state_mut());
    for &(source, color, _, _, damage) in &ids {
        let life_before = r.state().players[0].life;
        let (_, _, grouped) = legal_actions_full(r.state());
        let action = grouped[&source]
            .iter()
            .find(|action| {
                matches!(action,
            GameAction::TapLandForMana { selection, .. } if selection.mana_type == color)
            })
            .expect("real source offers its required mana action")
            .clone();
        r.act(action).unwrap();
        assert_eq!(
            r.state().players[0].life,
            life_before - damage,
            "source damage is separate from Phyrexian life"
        );
    }
    let units: Vec<_> = r.state().players[0].mana_pool.units().collect();
    assert_eq!(units.len(), ids.len());
    for (unit, &(source, color, snow, multicolor, _)) in units.iter().zip(&ids) {
        assert_eq!(unit.source_id, source);
        assert_eq!(unit.color, color);
        assert_eq!(unit.supertype == Some(ManaSupertype::Snow), snow);
        assert_eq!(unit.source_could_produce_two_or_more_colors, multicolor);
        assert!(r.state().objects[&source].tapped);
    }
    assert_eq!(r.state().players[0].life, life_after_activations);
    assert_complete(&r, sources.len());
    (r, creature)
}

fn cast_floated_hybrid_reserve(
    mut r: GameRunner,
    creature: ObjectId,
    succeeds: bool,
    phyrexian: Option<(usize, ShardOptions, ShardChoice)>,
    life_paid: i32,
) {
    let pool = r.state().players[0].mana_pool.clone();
    let pips: Vec<_> = pool.units().map(|unit| unit.pip_id).collect();
    let life = r.state().players[0].life;
    let result = r.act(GameAction::CastSpell {
        object_id: creature,
        card_id: r.state().objects[&creature].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    });
    if !succeeds {
        // CR 601.2h: rejection must leave the entire payment uncommitted.
        assert!(result.is_err());
        assert_eq!(r.state().objects[&creature].zone, Zone::Hand);
        assert_eq!(r.state().players[0].life, life);
        assert_eq!(r.state().players[0].mana_pool, pool);
        assert_eq!(
            r.state().players[0]
                .mana_pool
                .units()
                .map(|unit| unit.pip_id)
                .collect::<Vec<_>>(),
            pips
        );
        assert_complete(&r, pool.total());
        return;
    }
    result.expect("all-floating hybrid alternative must pay the complete cost");
    if let Some((index, options, choice)) = phyrexian {
        let WaitingFor::PhyrexianPayment {
            player,
            spell_object,
            shards,
        } = &r.state().waiting_for
        else {
            panic!("expected the public Phyrexian choice before committing life");
        };
        assert_eq!(*player, P0);
        assert_eq!(*spell_object, creature);
        assert_eq!(shards.len(), 1);
        assert_eq!(shards[0].shard_index, index);
        assert_eq!(shards[0].options, options);
        r.act(GameAction::SubmitPhyrexianChoices {
            choices: vec![choice],
        })
        .unwrap();
    }
    assert_eq!(r.state().stack.len(), 1);
    assert!(r.state().players[0].mana_pool.is_empty());
    assert_eq!(r.state().players[0].life, life - life_paid);
    r.advance_until_stack_empty();
    assert_eq!(r.state().objects[&creature].zone, Zone::Battlefield);
    assert_complete(&r, 0);
}

#[test]
fn snow_pool_z_hybrid_fully_floated_public_casts() {
    // H1/H2: CR 107.4e + CR 107.4h. Both alternative halves are available,
    // but each Snow/Z/hybrid payment must consume a distinct physical unit.
    for (cost, sources) in [
        (
            "{Z}{C/U}{S}",
            vec![
                ("Highland Forest", ManaType::Green),
                ("Adarkar Wastes", ManaType::Colorless),
                ("Island", ManaType::Blue),
            ],
        ),
        (
            "{Z}{W/B}{S}",
            vec![
                ("Highland Forest", ManaType::Green),
                ("Caves of Koilos", ManaType::White),
                ("Swamp", ManaType::Black),
            ],
        ),
        (
            "{Z}{Z}{C/U}{W/B}{S}",
            vec![
                ("Highland Forest", ManaType::Green),
                ("Adarkar Wastes", ManaType::Colorless),
                ("Caves of Koilos", ManaType::White),
                ("Island", ManaType::Blue),
                ("Swamp", ManaType::Black),
            ],
        ),
    ] {
        let (r, creature) = float_hybrid_reserve_sources(cost, &sources, 20);
        cast_floated_hybrid_reserve(r, creature, true, None, 0);
        // Removing the ordinary alternative cannot be rescued by an untapped land.
        let (r, creature) = float_hybrid_reserve_sources(cost, &sources[..sources.len() - 1], 20);
        cast_floated_hybrid_reserve(r, creature, false, None, 0);
    }
    let (r, creature) = float_hybrid_reserve_sources(
        "{Z}{Z}{C/U}{W/B}{S}",
        &[
            ("Highland Forest", ManaType::Green),
            ("Adarkar Wastes", ManaType::Colorless),
            ("Plains", ManaType::White),
            ("Island", ManaType::Blue),
            ("Swamp", ManaType::Black),
        ],
        20,
    );
    cast_floated_hybrid_reserve(r, creature, false, None, 0);
}

#[test]
fn snow_pool_z_hybrid_phyrexian_public_mana_life_and_budget() {
    // H3/H4: CR 107.4f. At one life, the full-pool check must choose the
    // zero-life route even when the old conservative tier selected snow G.
    for (cost, index) in [("{Z}{C/U}{S}{R/P}", 3), ("{R/P}{Z}{C/U}{S}", 0)] {
        for red_source in [None, Some("Mountain"), Some("Snow-Covered Mountain")] {
            for life in [1, 3] {
                let mut sources = vec![
                    ("Highland Forest", ManaType::Green),
                    ("Adarkar Wastes", ManaType::Colorless),
                    ("Island", ManaType::Blue),
                ];
                if let Some(name) = red_source {
                    sources.push((name, ManaType::Red));
                }
                let (r, creature) = float_hybrid_reserve_sources(cost, &sources, life);
                let succeeds = red_source.is_some() || life == 3;
                let prompt = (life == 3).then_some((
                    index,
                    if red_source.is_some() {
                        ShardOptions::ManaOrLife
                    } else {
                        ShardOptions::LifeOnly
                    },
                    if red_source.is_some() {
                        ShardChoice::PayMana
                    } else {
                        ShardChoice::PayLife
                    },
                ));
                cast_floated_hybrid_reserve(
                    r,
                    creature,
                    succeeds,
                    prompt,
                    if red_source.is_none() && succeeds {
                        2
                    } else {
                        0
                    },
                );
            }
        }
    }
}

fn hybrid_reserve_unit(color: ManaType, id: u64, snow: bool, multicolor: bool) -> ManaUnit {
    ManaUnit {
        supertype: snow.then_some(ManaSupertype::Snow),
        source_could_produce_two_or_more_colors: multicolor,
        ..snow_regression_unit(color, id)
    }
}

#[test]
fn snow_pool_z_hybrid_all_pairs_and_recursive_units() {
    // H1/H2/H7: cover every printed two-way color pairing and C/color axis.
    // Repeated Z controls have independently sufficient units, not duplicated
    // pip identities. Runtime growth is measured by the parent, not a test timer.
    let colors = [
        ("W", ManaType::White),
        ("U", ManaType::Blue),
        ("B", ManaType::Black),
        ("R", ManaType::Red),
        ("G", ManaType::Green),
    ];
    for (i, &(a_text, a)) in colors.iter().enumerate() {
        for &(b_text, b) in &colors[i + 1..] {
            let (first, second) = match (a_text, b_text) {
                ("W", "R") | ("W", "G") | ("U", "G") => (b_text, a_text),
                _ => (a_text, b_text),
            };
            let cost = parse_mtgjson_mana_cost(&format!("{{Z}}{{{first}/{second}}}{{S}}"));
            assert!(matches!(&cost, ManaCost::Cost { shards, generic: 0 } if shards.len() == 3));
            for (z, ordinary) in [(a, b), (b, a)] {
                let pool = ManaPool::from_units(vec![
                    hybrid_reserve_unit(ManaType::Colorless, 1, true, true),
                    hybrid_reserve_unit(z, 2, false, true),
                    hybrid_reserve_unit(ordinary, 3, false, false),
                ]);
                let mut payment = pool.clone();
                let (spent, life) = pay_cost_with_demand_and_choices(
                    &mut payment,
                    &cost,
                    None,
                    None,
                    None,
                    None,
                    LifePaymentColors::EMPTY,
                    &[],
                )
                .unwrap();
                assert_eq!(
                    spent.iter().map(|u| u.pip_id.0).collect::<Vec<_>>(),
                    [2, 3, 1]
                );
                assert!(life.is_empty());
                assert!(payment.is_empty());
            }
        }
        for count in [1, 2, 4, 8] {
            let mut units = vec![hybrid_reserve_unit(ManaType::Green, 1, true, true)];
            units.extend(
                (0..count).map(|n| hybrid_reserve_unit(ManaType::Colorless, 2 + n, false, true)),
            );
            units.extend((0..count).map(|n| hybrid_reserve_unit(a, 20 + n, false, false)));
            let mut pool = ManaPool::from_units(units);
            let cost = format!(
                "{}{}{{S}}",
                "{Z}".repeat(count as usize),
                format!("{{C/{a_text}}}").repeat(count as usize)
            );
            let (spent, life) = pay_cost_with_demand_and_choices(
                &mut pool,
                &parse_mtgjson_mana_cost(&cost),
                None,
                None,
                None,
                None,
                LifePaymentColors::EMPTY,
                &[],
            )
            .unwrap();
            assert!(spent[..count as usize].iter().all(
                |u| u.color == ManaType::Colorless && u.supertype != Some(ManaSupertype::Snow)
            ));
            assert!(life.is_empty());
            assert!(pool.is_empty());
        }
    }
}

#[test]
fn snow_pool_z_hybrid_unpayable_and_forced_life_suffixes() {
    // Supplemental repeated Experiment Five {Z} / Astrolabe {S} / Gut Shot
    // {R/P} composition: CR 601.2h and 107.4f. Missing mandatory mana must
    // reject atomically, and unavoidable life must not invite permutation search.
    for count in [4, 6, 8] {
        for snow_color in [ManaType::Green, ManaType::Red] {
            let mut units: Vec<_> = (0..count)
                .map(|n| hybrid_reserve_unit(ManaType::Colorless, n + 1, false, true))
                .collect();
            units.push(hybrid_reserve_unit(snow_color, 20, true, true));
            let funded = ManaPool::from_units(units);
            let z = "{Z}".repeat(count as usize);
            for choices in [None, Some([ShardChoice::PayLife])] {
                let mut pool = funded.clone();
                let (spent, life) = pay_cost_with_demand_and_choices(
                    &mut pool,
                    &parse_mtgjson_mana_cost(&format!("{z}{{S}}{{R/P}}")),
                    None,
                    None,
                    None,
                    choices.as_ref().map(|v| v.as_slice()),
                    LifePaymentColors::EMPTY,
                    &[],
                )
                .unwrap();
                assert_eq!(spent.len(), count as usize + 1);
                assert_eq!(life.len(), 1);
                assert!(pool.is_empty());
            }
            for suffix in ["{U}{S}", "{2}{S}"] {
                let mut pool = funded.clone();
                pool.add(hybrid_reserve_unit(ManaType::Red, 21, false, false));
                let before = pool.clone();
                assert!(pay_cost_with_demand_and_choices(
                    &mut pool,
                    &parse_mtgjson_mana_cost(&format!("{z}{suffix}")),
                    None,
                    None,
                    None,
                    None,
                    LifePaymentColors::EMPTY,
                    &[],
                )
                .is_err());
                assert_eq!(pool, before);
            }
        }
        for hybrid in ["{C/U}", "{W/U}"] {
            for ordinary in [ManaType::Black, ManaType::Blue] {
                let mut units: Vec<_> = (0..count)
                    .map(|n| hybrid_reserve_unit(ManaType::Red, n + 1, false, true))
                    .collect();
                units.push(hybrid_reserve_unit(ManaType::Green, 20, true, true));
                units.push(hybrid_reserve_unit(ordinary, 21, false, false));
                let mut pool = ManaPool::from_units(units);
                let before = pool.clone();
                let cost = parse_mtgjson_mana_cost(&format!(
                    "{}{hybrid}{{S}}",
                    "{Z}".repeat(count as usize)
                ));
                let result = pay_cost_with_demand_and_choices(
                    &mut pool,
                    &cost,
                    None,
                    None,
                    None,
                    None,
                    LifePaymentColors::EMPTY,
                    &[],
                );
                if ordinary == ManaType::Blue {
                    let (spent, life) = result.unwrap();
                    assert_eq!(spent.len(), count as usize + 2);
                    assert!(life.is_empty());
                    assert!(pool.is_empty());
                } else {
                    assert!(result.is_err());
                    assert_eq!(pool, before);
                }
            }
        }
    }
}

#[test]
fn snow_pool_z_hybrid_repeated_partial_phyrexian_auto_tap() {
    // Supplemental Experiment Five / Astrolabe / Gut Shot cost (CR 601.2g/h).
    // The floating pool cannot pay R/P with mana. At one life the only legal
    // completion is to retain its Z/S units and auto-tap the ordinary Mountain.
    for count in [4, 8] {
        let cost = format!("{}{{S}}{{R/P}}", "{Z}".repeat(count));
        let mut sources = vec![("Adarkar Wastes", ManaType::Colorless); count];
        sources.push(("Highland Forest", ManaType::Green));
        for extra in [ManaColor::Red, ManaColor::Blue] {
            let (r, creature) =
                float_hybrid_reserve_sources_with_extra(&cost, &sources, 1, Some(extra));
            cast_floated_hybrid_reserve(r, creature, extra == ManaColor::Red, None, 0);
        }
    }
}

#[test]
fn snow_pool_z_hybrid_life_choices_indices_and_memo() {
    // H3/H4/H6: all explicit choices keep their original raw positions, even
    // when the Phyrexian symbols precede Z and payment defers them.
    for (cost, life_colors, indices) in [
        (
            "{R/P}{Z}{C/U}{S}{B/P}",
            LifePaymentColors::EMPTY,
            vec![0, 4],
        ),
        (
            "{B}{Z}{C/U}{S}{R/P}",
            [ManaColor::Black].into_iter().collect(),
            vec![0, 4],
        ),
    ] {
        let pool = ManaPool::from_units(vec![
            hybrid_reserve_unit(ManaType::Green, 1, true, true),
            hybrid_reserve_unit(ManaType::Colorless, 2, false, true),
            hybrid_reserve_unit(ManaType::Blue, 3, false, false),
            hybrid_reserve_unit(ManaType::Red, 4, true, false),
        ]);
        let cost = parse_mtgjson_mana_cost(cost);
        let preview = compute_phyrexian_shards(
            &pool,
            &cost,
            None,
            CostPermissionContext {
                max_life: 1,
                life_colors,
                ..Default::default()
            },
        );
        assert_eq!(
            preview.iter().map(|s| s.shard_index).collect::<Vec<_>>(),
            indices
        );
        let choices = if life_colors == LifePaymentColors::EMPTY {
            [ShardChoice::PayMana, ShardChoice::PayLife]
        } else {
            [ShardChoice::PayLife, ShardChoice::PayMana]
        };
        let mut payment = pool.clone();
        let (spent, life) = pay_cost_with_demand_and_choices(
            &mut payment,
            &cost,
            None,
            None,
            None,
            Some(&choices),
            life_colors,
            &[],
        )
        .unwrap();
        assert_eq!(
            spent.iter().map(|u| u.pip_id.0).collect::<Vec<_>>(),
            [2, 3, 1, 4]
        );
        assert_eq!(life.len(), 1);
        assert!(payment.is_empty());
        let mut failure = pool.clone();
        assert!(pay_cost_with_demand_and_choices(
            &mut failure,
            &cost,
            None,
            None,
            None,
            Some(&[ShardChoice::PayMana, ShardChoice::PayMana]),
            life_colors,
            &[]
        )
        .is_err());
        assert_eq!(failure, pool);
        assert_eq!(
            failure.units().map(|u| u.pip_id).collect::<Vec<_>>(),
            pool.units().map(|u| u.pip_id).collect::<Vec<_>>()
        );
    }

    for (text, index) in [
        ("{W/B}{Z}{C/U}{S}{W/B/P}", 4),
        ("{W/B/P}{W/B}{Z}{C/U}{S}", 0),
    ] {
        let mut pool = ManaPool::from_units(vec![
            hybrid_reserve_unit(ManaType::Green, 1, true, true),
            hybrid_reserve_unit(ManaType::Colorless, 2, false, true),
            hybrid_reserve_unit(ManaType::Blue, 3, false, false),
            hybrid_reserve_unit(ManaType::White, 4, false, false),
            hybrid_reserve_unit(ManaType::White, 5, false, false),
            hybrid_reserve_unit(ManaType::Black, 6, false, false),
            hybrid_reserve_unit(ManaType::Black, 7, false, false),
        ]);
        let cost = parse_mtgjson_mana_cost(text);
        let preview = compute_phyrexian_shards(
            &pool,
            &cost,
            None,
            CostPermissionContext {
                max_life: 1,
                ..Default::default()
            },
        );
        assert_eq!(preview.len(), 1);
        assert_eq!(preview[0].shard_index, index);
        assert_eq!(preview[0].options, ShardOptions::ManaOrLife);
        let (spent, life) = pay_cost_with_demand_and_choices(
            &mut pool,
            &cost,
            None,
            None,
            None,
            Some(&[ShardChoice::PayMana]),
            LifePaymentColors::EMPTY,
            &[],
        )
        .unwrap();
        assert_eq!(
            spent.iter().map(|u| u.pip_id.0).collect::<Vec<_>>(),
            [4, 2, 3, 1, 5],
            "the earlier W preference survives the Z proof although more B remains"
        );
        assert!(life.is_empty());
        assert!(pool.units().all(|u| u.color == ManaType::Black));
    }
}

#[test]
fn snow_pool_z_hybrid_keeps_executable_baseline_and_pins() {
    // H6: CR 107.4e + CR 107.4f + CR 107.4h: with R/P, C2 pays Z,
    // U4 pays C/U, C3 pays strict C, Snow G1 pays S, and R5 pays R/P.
    // This complete zero-life route beats the baseline that pays life.
    for phyrexian in [false, true] {
        let cost = parse_mtgjson_mana_cost(if phyrexian {
            "{Z}{C/U}{C}{S}{R/P}"
        } else {
            "{Z}{C/U}{C}{S}"
        });
        let mut pool = ManaPool::from_units(vec![
            hybrid_reserve_unit(ManaType::Green, 1, true, true),
            hybrid_reserve_unit(ManaType::Colorless, 2, false, true),
            hybrid_reserve_unit(ManaType::Colorless, 3, false, false),
            hybrid_reserve_unit(ManaType::Blue, 4, false, false),
            hybrid_reserve_unit(ManaType::Red, 5, true, false),
        ]);
        let (spent, life) = pay_cost_with_demand_and_choices(
            &mut pool,
            &cost,
            None,
            None,
            None,
            None,
            LifePaymentColors::EMPTY,
            &[],
        )
        .unwrap();
        if phyrexian {
            assert_eq!(
                spent.iter().map(|u| u.pip_id.0).collect::<Vec<_>>(),
                [2, 4, 3, 1, 5]
            );
            assert!(pool.is_empty());
        } else {
            assert_eq!(
                spent.iter().map(|u| u.pip_id.0).collect::<Vec<_>>(),
                [1, 3, 2, 5]
            );
            assert_eq!(pool.units().map(|u| u.pip_id.0).collect::<Vec<_>>(), [4]);
        }
        assert!(life.is_empty());
    }
    let cost = parse_mtgjson_mana_cost("{Z}{C/U}{S}");
    for spare_snow in [false, true] {
        let mut units = vec![
            hybrid_reserve_unit(ManaType::Green, 1, true, true),
            hybrid_reserve_unit(ManaType::Colorless, 2, false, true),
            hybrid_reserve_unit(ManaType::Blue, 3, false, false),
        ];
        if spare_snow {
            units.push(hybrid_reserve_unit(ManaType::Red, 4, true, false));
        }
        let original = ManaPool::from_units(units);
        let mut pool = original.clone();
        let result = pay_cost_with_demand_and_choices(
            &mut pool,
            &cost,
            None,
            None,
            None,
            None,
            LifePaymentColors::EMPTY,
            &[ManaPipId(1)],
        );
        if spare_snow {
            let (spent, life) = result.unwrap();
            assert_eq!(
                spent.iter().map(|u| u.pip_id.0).collect::<Vec<_>>(),
                [1, 2, 4]
            );
            assert!(life.is_empty());
        } else {
            let (spent, life) = result.expect("a pin is a priority hint, not a shard assignment");
            assert_eq!(
                spent.iter().map(|u| u.pip_id.0).collect::<Vec<_>>(),
                [2, 3, 1]
            );
            assert!(life.is_empty());
            assert!(pool.is_empty());
        }
    }
}

#[test]
fn snow_pool_z_hybrid_ranks_life_after_failed_baseline_and_keeps_ties() {
    // H4: baseline snow G cannot complete; the first alternative (R/Z)
    // needs life, while the later C/Z leaves R for the Phyrexian payment.
    let mut pool = ManaPool::from_units(vec![
        hybrid_reserve_unit(ManaType::Green, 1, true, true),
        hybrid_reserve_unit(ManaType::Red, 2, false, true),
        hybrid_reserve_unit(ManaType::Colorless, 3, false, true),
        hybrid_reserve_unit(ManaType::Blue, 4, false, false),
        hybrid_reserve_unit(ManaType::Black, 5, false, false),
        hybrid_reserve_unit(ManaType::Black, 6, false, false),
    ]);
    let cost = parse_mtgjson_mana_cost("{Z}{C/U}{B/R}{S}{R/P}");
    assert!(can_pay_for_spell(
        &pool,
        &cost,
        None,
        CostPermissionContext::default()
    ));
    let (spent, life) = pay_cost_with_demand_and_choices(
        &mut pool,
        &cost,
        None,
        None,
        None,
        None,
        LifePaymentColors::EMPTY,
        &[],
    )
    .unwrap();
    assert_eq!(
        spent.iter().map(|u| u.pip_id.0).collect::<Vec<_>>(),
        [3, 4, 6, 1, 2]
    );
    assert!(life.is_empty());
    assert_eq!(pool.units().map(|u| u.pip_id.0).collect::<Vec<_>>(), [5]);

    // A binding PayLife choice makes both complete routes cost one life
    // payment. Preserve the full old baseline, including its second tier.
    let mut pool = ManaPool::from_units(vec![
        hybrid_reserve_unit(ManaType::Green, 1, true, true),
        hybrid_reserve_unit(ManaType::Colorless, 2, false, true),
        hybrid_reserve_unit(ManaType::Blue, 3, false, false),
        hybrid_reserve_unit(ManaType::Red, 4, true, false),
    ]);
    let (spent, life) = pay_cost_with_demand_and_choices(
        &mut pool,
        &parse_mtgjson_mana_cost("{Z}{C/U}{S}{R/P}"),
        None,
        None,
        None,
        Some(&[ShardChoice::PayLife]),
        LifePaymentColors::EMPTY,
        &[],
    )
    .unwrap();
    assert_eq!(
        spent.iter().map(|u| u.pip_id.0).collect::<Vec<_>>(),
        [1, 2, 4]
    );
    assert_eq!(life.len(), 1);
    assert_eq!(pool.units().next().unwrap().pip_id, ManaPipId(3));
}

#[test]
fn snow_pool_z_hybrid_context_generic_and_quality_controls() {
    // H7: CR 106.6. Restrict each distinct role in turn; neither quality
    // counts nor the suffix proof may treat an ineligible decoy as mana.
    let meta = SpellMeta {
        types: vec!["Creature".to_owned()],
        ..Default::default()
    };
    let contexts = [
        PaymentContext::Spell(&meta),
        PaymentContext::Activation {
            source_types: &[],
            source_subtypes: &[],
            ability_tag: None,
            granted_mana_spending: None,
            mana_color_constraint: ActivationManaColorConstraint::Unrestricted,
        },
    ];
    for restricted in [None, Some(0), Some(1), Some(2)] {
        let mut units = vec![
            hybrid_reserve_unit(ManaType::Green, 1, true, true),
            hybrid_reserve_unit(ManaType::Colorless, 2, false, true),
            hybrid_reserve_unit(ManaType::Blue, 3, false, false),
        ];
        if let Some(index) = restricted {
            units[index]
                .restrictions
                .push(ManaRestriction::OnlyForActivation);
        }
        let original = ManaPool::from_units(units);
        for (index, context) in contexts.iter().enumerate() {
            let mut pool = original.clone();
            let result = pay_cost_with_demand_and_choices(
                &mut pool,
                &parse_mtgjson_mana_cost("{Z}{C/U}{S}"),
                None,
                Some(context),
                None,
                None,
                LifePaymentColors::EMPTY,
                &[],
            );
            if restricted.is_none() || index == 1 {
                let (spent, life) = result.unwrap();
                assert_eq!(
                    spent.iter().map(|u| u.pip_id.0).collect::<Vec<_>>(),
                    [2, 3, 1]
                );
                assert!(life.is_empty());
                assert!(pool.is_empty());
            } else {
                assert!(result.is_err());
                assert_eq!(pool, original);
                assert_eq!(
                    pool.units().map(|u| u.pip_id).collect::<Vec<_>>(),
                    original.units().map(|u| u.pip_id).collect::<Vec<_>>()
                );
            }
        }
    }
    // Generic and restricted-X payment remain after the exact suffix. No
    // already-paid prefix shard may reappear as a residual requirement.
    for restricted_x in [false, true] {
        for extra in [None, Some(ManaType::White), Some(ManaType::Red)] {
            let mut units = vec![
                hybrid_reserve_unit(ManaType::Green, 1, true, true),
                hybrid_reserve_unit(ManaType::Colorless, 2, false, true),
                hybrid_reserve_unit(ManaType::Blue, 3, false, false),
            ];
            if let Some(color) = extra {
                units.push(hybrid_reserve_unit(color, 4, false, false));
            }
            let original = ManaPool::from_units(units);
            let meta = SpellMeta {
                spend_only_on_x_colors: restricted_x.then_some(vec![ManaColor::White]),
                spend_only_on_x_generic_count: u32::from(restricted_x),
                ..Default::default()
            };
            let mut pool = original.clone();
            let result = pay_cost_with_demand_and_choices(
                &mut pool,
                &parse_mtgjson_mana_cost("{1}{Z}{C/U}{S}"),
                None,
                Some(&PaymentContext::Spell(&meta)),
                None,
                None,
                LifePaymentColors::EMPTY,
                &[],
            );
            if extra.is_some() && (!restricted_x || extra == Some(ManaType::White)) {
                let (spent, life) = result.unwrap();
                assert_eq!(
                    spent.iter().map(|u| u.pip_id.0).collect::<Vec<_>>(),
                    [2, 3, 1, 4]
                );
                assert!(life.is_empty());
                assert!(pool.is_empty());
            } else {
                assert!(result.is_err());
                assert_eq!(pool, original);
            }
        }
    }
    // CR 107.4c: AnyColor still cannot substitute blue for strict C.
    for permission in [
        ManaSpendPermission::AnyColor,
        ManaSpendPermission::AnyTypeOrColor,
    ] {
        let original = ManaPool::from_units(vec![
            hybrid_reserve_unit(ManaType::Green, 1, true, true),
            hybrid_reserve_unit(ManaType::Colorless, 2, false, true),
            hybrid_reserve_unit(ManaType::Blue, 3, false, false),
            hybrid_reserve_unit(ManaType::Blue, 4, false, false),
        ]);
        let mut pool = original.clone();
        let result = pay_cost_with_demand_and_choices(
            &mut pool,
            &parse_mtgjson_mana_cost("{Z}{C/U}{C}{S}"),
            None,
            None,
            Some(permission.into()),
            None,
            LifePaymentColors::EMPTY,
            &[],
        );
        if permission == ManaSpendPermission::AnyTypeOrColor {
            let (spent, life) = result.unwrap();
            assert_eq!(spent[0].pip_id, ManaPipId(2));
            assert!(life.is_empty());
            assert!(pool.is_empty());
        } else {
            assert!(result.is_err());
            assert_eq!(pool, original);
        }
    }
    for ordinary_alternative in [false, true] {
        let mut units = vec![
            hybrid_reserve_unit(ManaType::Green, 1, true, true),
            hybrid_reserve_unit(ManaType::Colorless, 2, false, true),
            hybrid_reserve_unit(ManaType::Blue, 3, true, false),
            hybrid_reserve_unit(ManaType::Red, 4, false, false),
        ];
        if ordinary_alternative {
            units.push(hybrid_reserve_unit(ManaType::Blue, 5, false, false));
        }
        let original = ManaPool::from_units(units);
        let mut pool = original.clone();
        let result = pay_cost_with_demand_and_choices(
            &mut pool,
            &parse_mtgjson_mana_cost("{Z}{C/U}{S}{S}"),
            None,
            None,
            None,
            None,
            LifePaymentColors::EMPTY,
            &[],
        );
        if ordinary_alternative {
            let (spent, life) = result.unwrap();
            assert_eq!(
                spent.iter().map(|u| u.pip_id.0).collect::<Vec<_>>(),
                [2, 5, 1, 3]
            );
            assert!(life.is_empty());
            assert_eq!(pool.units().next().unwrap().pip_id, ManaPipId(4));
        } else {
            assert!(result.is_err());
            assert_eq!(pool, original);
        }
    }
}

#[test]
fn snow_pool_z_partial_payment_leaves_snow_for_auto_tap() {
    // Supplemental Z/S composition: no printed card combines Experiment
    // Five's Z with Wowzer's S. Highland Forest supplies a real Snow/Z unit.
    // CR 601.2g + CR 107.4h: reserve that floating unit for Z and auto-tap
    // Snow-Covered Forest for S. An ordinary Forest cannot supply the deficit.
    // Supplemental strict-U variants combine those axes with colored costs
    // (CR 107.4a): Tropical Island's blue must remain available for each U.
    // CR 107.4c: Spatial Contortion's strict C axis also needs its own mana;
    // Adarkar Wastes supplies C while its W/U ability makes that source Z-eligible.
    // Ulalek, Fused Atrocity supplies all five C/color hybrid axes (CR 107.4e).
    // No printed card is claimed to combine these Z/strict/S requirements.
    for (cost, blue_sources, colorless_sources) in [
        ("{Z}{S}", 0, 0),
        ("{Z}{U}{S}", 1, 0),
        ("{Z}{U}{U}{S}", 2, 0),
        ("{S}{U}{Z}", 1, 0),
        ("{Z}{C}{S}", 0, 1),
        ("{Z}{C}{C}{S}", 0, 2),
        ("{Z}{C/W}{S}", 0, 1),
        ("{Z}{C/U}{S}", 0, 1),
        ("{Z}{C/B}{S}", 0, 1),
        ("{Z}{C/R}{S}", 0, 1),
        ("{Z}{C/G}{S}", 0, 1),
        ("{Z}{C/U}{C/U}{S}", 0, 2),
    ] {
        for with_snow_forest in [true, false] {
            let mut s = board();
            let highland = s
                .add_land_from_oracle(
                    P0,
                    "Highland Forest",
                    "({T}: Add {R} or {G}.)\nThis land enters tapped.",
                )
                .as_snow()
                .with_subtypes(vec!["Mountain", "Forest"])
                .id();
            let forest = with_snow_forest.then(|| snow_forest(&mut s));
            let ordinary_forest = s.add_basic_land(P0, ManaColor::Green);
            let mut reserved_sources: Vec<_> = (0..blue_sources)
                .map(|_| {
                    (
                        s.add_land_from_oracle(P0, "Tropical Island", "({T}: Add {G} or {U}.)")
                            .with_subtypes(vec!["Forest", "Island"])
                            .id(),
                        ManaType::Blue,
                    )
                })
                .collect();
            reserved_sources.extend((0..colorless_sources).map(|_| {
                (
                    s.add_land_from_oracle(
                        P0,
                        "Adarkar Wastes",
                        "{T}: Add {C}.\n{T}: Add {W} or {U}. This land deals 1 damage to you.",
                    )
                    .id(),
                    ManaType::Colorless,
                )
            }));
            let creature = s
                .add_creature_to_hand_from_oracle(P0, "Supplemental Z/strict/S payment", 1, 1, "")
                .with_mana_cost(parse_mtgjson_mana_cost(cost))
                .id();
            let mut r = s.build();
            if let Some(forest) = forest {
                finish_snow_forest(&mut r, forest);
            }
            // Start on a later turn, after Highland Forest has untapped.
            r.state_mut().objects.get_mut(&highland).unwrap().tapped = false;
            evaluate_layers(r.state_mut());
            let (_, _, grouped) = legal_actions_full(r.state());
            let action = grouped[&highland]
                .iter()
                .find(|action| {
                    matches!(action, GameAction::TapLandForMana { selection, .. }
                    if selection.mana_type == ManaType::Green)
                })
                .expect("Highland Forest exposes its green mana action")
                .clone();
            r.act(action).unwrap();
            assert_complete(&r, 1);
            assert!(r.state().objects[&highland].tapped);
            let floating = r.state().players[0].mana_pool.units().next().unwrap();
            assert_eq!(floating.source_id, highland);
            assert_eq!(floating.supertype, Some(ManaSupertype::Snow));
            assert!(floating.source_could_produce_two_or_more_colors);
            // Append ordinary strict-type mana after the snow green, using actual mana actions.
            // Each source can produce two colors, so either pip could pay Z.
            for (source, mana_type) in &reserved_sources {
                let (_, _, grouped) = legal_actions_full(r.state());
                let action = grouped[source]
                    .iter()
                    .find(|action| {
                        matches!(action, GameAction::TapLandForMana { selection, .. }
                        if selection.mana_type == *mana_type)
                    })
                    .expect("source exposes its strict-type mana action")
                    .clone();
                r.act(action).unwrap();
                assert!(r.state().objects[source].tapped);
            }
            let floated: Vec<_> = r.state().players[0].mana_pool.units().collect();
            assert_eq!(floated.len(), 1 + reserved_sources.len());
            assert_eq!(floated[0].source_id, highland);
            for (unit, (source, mana_type)) in floated[1..].iter().zip(&reserved_sources) {
                assert_eq!(unit.source_id, *source);
                assert_eq!(unit.color, *mana_type);
                assert_eq!(unit.supertype, None);
                assert!(unit.source_could_produce_two_or_more_colors);
            }

            let card_id = r.state().objects[&creature].card_id;
            let result = r.act(GameAction::CastSpell {
                object_id: creature,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            });
            assert!(
                !r.state().objects[&ordinary_forest].tapped,
                "ordinary green cannot fill the Snow or Z deficit"
            );
            if let Some(forest) = forest {
                result.expect("floating Z plus auto-tapped Snow pays the full cost");
                assert!(r.state().objects[&forest].tapped);
                assert_eq!(r.state().stack.len(), 1);
                assert!(r.state().players[0].mana_pool.is_empty());
                r.advance_until_stack_empty();
                assert_eq!(r.state().objects[&creature].zone, Zone::Battlefield);
                assert_complete(&r, 0);
            } else {
                assert!(
                    result.is_err(),
                    "ordinary Forest cannot replace the Snow source"
                );
                assert_eq!(r.state().objects[&creature].zone, Zone::Hand);
                assert_eq!(
                    r.state().players[0]
                        .mana_pool
                        .units()
                        .next()
                        .unwrap()
                        .pip_id,
                    floated[0].pip_id,
                    "failed payment preserves the pre-floated unit"
                );
                assert_eq!(
                    r.state().players[0].mana_pool.units().collect::<Vec<_>>(),
                    floated
                );
                assert_complete(&r, 1 + reserved_sources.len());
            }
        }
    }
}

#[test]
fn mycosynth_lattice_preserves_snow_for_printed_wowzer() {
    // CR 609.4b + CR 107.4h: Lattice lets ordinary R pay U, but cannot turn
    // that R into snow mana. Keep the snow Island's U for Wowzer's printed S.
    for krrik in [false, true] {
        let mut s = board();
        s.add_artifact_from_oracle(P0, "Mycosynth Lattice",
            "All permanents are artifacts in addition to their other types.\nAll cards that aren't on the battlefield, spells, and permanents are colorless.\nPlayers may spend mana as though it were mana of any color.");
        let island = s
            .add_land_from_oracle(P0, "Snow-Covered Island", "({T}: Add {U}.)")
            .as_snow()
            .with_subtypes(vec!["Island"])
            .id();
        let wastes = s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id();
        let plains = s.add_basic_land(P0, ManaColor::White);
        let swamp = s.add_basic_land(P0, ManaColor::Black);
        let mountain = s.add_basic_land(P0, ManaColor::Red);
        let forest = s.add_basic_land(P0, ManaColor::Green);
        let second_mountain = s.add_basic_land(P0, ManaColor::Red);
        if krrik {
            s.add_creature_from_oracle(P0, "K'rrik, Son of Yawgmoth", 2, 2,
                "({B/P} can be paid with either {B} or 2 life.)\nLifelink\nFor each {B} in a cost, you may pay 2 life rather than pay that mana.\nWhenever you cast a black spell, put a +1/+1 counter on K'rrik.")
                .as_legendary().with_subtypes(vec!["Phyrexian", "Horror", "Minion"]);
        }
        let wurm = s.add_creature_to_hand_from_oracle(P0, "Wowzer, the Aspirational", 10, 10,
            "Whenever Wowzer, the Aspirational attacks, if you have an {E}, control a Blood, a Clue, a Food, a Map, a Powerstone, and a Treasure, are the monarch, and have the city's blessing and the initiative, you win the game.")
            .as_legendary().as_snow().with_subtypes(vec!["Wurm"])
            .with_mana_cost(parse_mtgjson_mana_cost("{C}{W}{U}{B}{R}{G}{S}")).id();
        let mut r = s.build();
        finish_snow_forest(&mut r, island);
        evaluate_layers(r.state_mut());
        // Place a spare R before B/G so a permitted substitution cannot be
        // confused with the separate future-colored-demand invariant.
        let sources = [
            (island, ManaType::Blue),
            (wastes, ManaType::Colorless),
            (plains, ManaType::White),
            (second_mountain, ManaType::Red),
            (swamp, ManaType::Black),
            (mountain, ManaType::Red),
            (forest, ManaType::Green),
        ];
        for (source, color) in sources {
            let (_, _, grouped) = legal_actions_full(r.state());
            let action = grouped[&source]
                .iter()
                .find(|action| {
                    matches!(action,
                GameAction::TapLandForMana { selection, .. } if selection.mana_type == color)
                })
                .expect("real land exposes its mana action")
                .clone();
            r.act(action).unwrap();
        }
        assert_complete(&r, 7);
        assert_eq!(
            r.state().players[0]
                .mana_pool
                .units()
                .filter(|u| u.supertype == Some(engine::types::mana::ManaSupertype::Snow))
                .count(),
            1
        );
        if krrik {
            r.act(GameAction::CastSpell {
                object_id: wurm,
                card_id: r.state().objects[&wurm].card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap();
            let WaitingFor::PhyrexianPayment { shards, .. } = &r.state().waiting_for else {
                panic!("K'rrik must expose the deferred black choice");
            };
            assert_eq!(shards.len(), 1);
            assert_eq!(shards[0].shard_index, 3);
            assert_eq!(shards[0].options, ShardOptions::ManaOrLife);
            r.act(GameAction::SubmitPhyrexianChoices {
                choices: vec![ShardChoice::PayMana],
            })
            .unwrap();
            r.advance_until_stack_empty();
            assert_eq!(r.state().objects[&wurm].zone, Zone::Battlefield);
        } else {
            r.cast(wurm)
                .resolve()
                .assert_zone(&[wurm], Zone::Battlefield);
        }
        assert!(sources.iter().all(|(id, _)| r.state().objects[id].tapped));
        assert_complete(&r, 0);
    }
}

#[test]
fn snow_pool_payment_precedes_two_generic_hybrid_fallback() {
    // Supplemental combined shape: no printing combines Snow and two-brid.
    // Wowzer supplies the printed Snow requirement; Reaper King's printed
    // {2/W}{2/U}{2/B}{2/R}{2/G} supplies two-brid. CR 107.4e + CR 107.4h:
    // reserve Snow before spending two ordinary units for the hybrid symbol.
    for (text, phyrexian_index) in [
        ("{S}{2/U}", None),
        ("{2/U}{S}", None),
        ("{S}{2/U}{R/P}", Some(2)),
    ] {
        let mut units = vec![
            ManaUnit {
                supertype: Some(ManaSupertype::Snow),
                ..snow_regression_unit(ManaType::Green, 1)
            },
            snow_regression_unit(ManaType::Red, 2),
            snow_regression_unit(ManaType::Red, 3),
        ];
        if phyrexian_index.is_some() {
            units.push(snow_regression_unit(ManaType::Red, 4));
        }
        let mut pool = ManaPool::from_units(units);
        let cost = parse_mtgjson_mana_cost(text);
        assert!(
            can_pay_for_spell(&pool, &cost, None, CostPermissionContext::default()),
            "{text}"
        );
        let choices = [ShardChoice::PayMana];
        if let Some(index) = phyrexian_index {
            let preview = compute_phyrexian_shards(
                &pool,
                &cost,
                None,
                CostPermissionContext {
                    max_life: 1,
                    ..Default::default()
                },
            );
            assert_eq!(preview.len(), 1);
            assert_eq!(preview[0].shard_index, index);
            assert_eq!(preview[0].options, ShardOptions::ManaOrLife);
        }
        let (spent, life) = pay_cost_with_demand_and_choices(
            &mut pool,
            &cost,
            None,
            None,
            None,
            phyrexian_index.map(|_| choices.as_slice()),
            LifePaymentColors::EMPTY,
            &[],
        )
        .unwrap();
        assert_eq!(
            spent[0].pip_id.0, 1,
            "Snow is reserved before the generic fallback"
        );
        assert!(life.is_empty());
        assert!(pool.is_empty());
    }
}

fn snow_regression_unit(color: ManaType, id: u64) -> engine::types::mana::ManaUnit {
    engine::types::mana::ManaUnit {
        color,
        source_id: ObjectId(id),
        pip_id: engine::types::mana::ManaPipId(id),
        supertype: None,
        source_could_produce_two_or_more_colors: false,
        restrictions: vec![],
        grants: vec![],
        expiry: None,
    }
}

#[test]
fn snow_pool_payment_preserves_future_phyrexian_mana_and_explicit_life() {
    // Supplemental U/S/U-P shape, not a printed-card claim. The real printed
    // Wowzer + K'rrik case below covers the same future-mana reservation.
    // CR 107.4f + CR 107.4h: S can use G, leaving U/P payable with U or life.
    let pool = ManaPool::from_units(vec![
        ManaUnit {
            supertype: Some(ManaSupertype::Snow),
            ..snow_regression_unit(ManaType::Blue, 1)
        },
        snow_regression_unit(ManaType::Blue, 2),
        ManaUnit {
            supertype: Some(ManaSupertype::Snow),
            ..snow_regression_unit(ManaType::Green, 3)
        },
    ]);
    let cost = parse_mtgjson_mana_cost("{U}{S}{U/P}");
    let preview = compute_phyrexian_shards(
        &pool,
        &cost,
        None,
        CostPermissionContext {
            max_life: 1,
            ..Default::default()
        },
    );
    assert_eq!(preview.len(), 1);
    assert_eq!(preview[0].shard_index, 2);
    assert_eq!(preview[0].options, ShardOptions::ManaOrLife);
    for choice in [None, Some(ShardChoice::PayMana), Some(ShardChoice::PayLife)] {
        let mut payment_pool = pool.clone();
        let choices = choice.map(|choice| [choice]);
        let (spent, life) = pay_cost_with_demand_and_choices(
            &mut payment_pool,
            &cost,
            None,
            None,
            None,
            choices.as_ref().map(|choices| choices.as_slice()),
            LifePaymentColors::EMPTY,
            &[],
        )
        .unwrap();
        if choice == Some(ShardChoice::PayLife) {
            assert_eq!(life.len(), 1);
            assert_eq!(life[0].amount, 2);
            assert_eq!(
                spent.iter().map(|unit| unit.pip_id.0).collect::<Vec<_>>(),
                vec![2, 1]
            );
            assert_eq!(
                payment_pool
                    .units()
                    .map(|unit| unit.pip_id.0)
                    .collect::<Vec<_>>(),
                vec![3]
            );
        } else {
            assert!(life.is_empty());
            assert_eq!(payment_pool.total(), 0);
            assert_eq!(
                spent.iter().map(|unit| unit.pip_id.0).collect::<Vec<_>>(),
                vec![2, 3, 1]
            );
        }
    }
}

#[test]
fn wowzer_snow_payment_is_invariant_to_cost_symbol_order() {
    // CR 601.2h + CR 107.4h: payment order is not prescribed by symbol order.
    // Wowzer is printed {C}{W}{U}{B}{R}{G}{S}. The second representation below
    // deliberately permutes that same multiset; it is not another printed cost.
    // Floating snow G before snow U makes an early S steal the only G unless
    // the spender reserves future strict requirements before choosing snow.
    for (cost, black_index) in [("{C}{W}{U}{B}{R}{G}{S}", 3), ("{C}{W}{U}{S}{B}{R}{G}", 4)] {
        for (life_permission, reserve_black) in [(false, false), (true, false), (true, true)] {
            let mut s = board();
            let forest = snow_forest(&mut s);
            let (snow_name, snow_text, snow_subtype, snow_color, ordinary_color, other_color) =
                if reserve_black {
                    (
                        "Snow-Covered Swamp",
                        "({T}: Add {B}.)",
                        "Swamp",
                        ManaType::Black,
                        ManaColor::Green,
                        ManaColor::Blue,
                    )
                } else {
                    (
                        "Snow-Covered Island",
                        "({T}: Add {U}.)",
                        "Island",
                        ManaType::Blue,
                        ManaColor::Blue,
                        ManaColor::Black,
                    )
                };
            let snow_land = s
                .add_land_from_oracle(P0, snow_name, snow_text)
                .as_snow()
                .with_subtypes(vec![snow_subtype])
                .id();
            let ordinary_land = s.add_basic_land(P0, ordinary_color);
            let wastes = s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id();
            let plains = s.add_basic_land(P0, ManaColor::White);
            let other_basic = s.add_basic_land(P0, other_color);
            let mountain = s.add_basic_land(P0, ManaColor::Red);
            if life_permission {
                s.add_creature_from_oracle(P0, "K'rrik, Son of Yawgmoth", 2, 2,
                    "({B/P} can be paid with either {B} or 2 life.)\nLifelink\nFor each {B} in a cost, you may pay 2 life rather than pay that mana.\nWhenever you cast a black spell, put a +1/+1 counter on K'rrik.")
                    .as_legendary().with_subtypes(vec!["Phyrexian", "Horror", "Minion"]);
            }
            let wurm = s.add_creature_to_hand_from_oracle(P0, "Wowzer, the Aspirational", 10, 10,
                "Whenever Wowzer, the Aspirational attacks, if you have an {E}, control a Blood, a Clue, a Food, a Map, a Powerstone, and a Treasure, are the monarch, and have the city's blessing and the initiative, you win the game.")
                .as_legendary().as_snow().with_subtypes(vec!["Wurm"])
                .with_mana_cost(parse_mtgjson_mana_cost(cost)).id();
            let mut r = s.build();
            finish_snow_forest(&mut r, forest);
            finish_snow_forest(&mut r, snow_land);
            // Settle the assembled fixture's intrinsic land abilities before
            // requesting selections from the public action projection.
            evaluate_layers(r.state_mut());
            let mut sources = [
                (forest, ManaType::Green),
                (snow_land, snow_color),
                (ordinary_land, ManaType::from(ordinary_color)),
                (wastes, ManaType::Colorless),
                (plains, ManaType::White),
                (other_basic, ManaType::from(other_color)),
                (mountain, ManaType::Red),
            ];
            if reserve_black {
                // Printed Wowzer with K'rrik: G uses ordinary G, S must skip
                // the first snow B and use snow G so B can still pay with mana.
                sources.swap(0, 1);
            }
            for (source, color) in sources {
                let (_, _, grouped) = legal_actions_full(r.state());
                let action = grouped[&source]
                    .iter()
                    .find(|action| {
                        matches!(action,
                        GameAction::TapLandForMana { selection, .. }
                            if selection.mana_type == color)
                    })
                    .expect("each real land exposes the required mana action")
                    .clone();
                r.act(action).unwrap();
            }
            assert_complete(&r, 7);
            assert_eq!(
                r.state().players[0]
                    .mana_pool
                    .units()
                    .map(|unit| unit.source_id)
                    .collect::<Vec<_>>(),
                sources.map(|(source, _)| source),
                "public activations preserve the hostile pool insertion order"
            );
            if life_permission {
                r.act(GameAction::CastSpell {
                    object_id: wurm,
                    card_id: r.state().objects[&wurm].card_id,
                    targets: vec![],
                    payment_mode: CastPaymentMode::Auto,
                })
                .expect("announce the equivalent cost with K'rrik's live permission");
                let WaitingFor::PhyrexianPayment { shards, .. } = &r.state().waiting_for else {
                    panic!("K'rrik must offer the deferred black payment");
                };
                assert_eq!(shards.len(), 1);
                assert_eq!(shards[0].shard_index, black_index);
                assert_eq!(shards[0].options, ShardOptions::ManaOrLife);
                r.act(GameAction::SubmitPhyrexianChoices {
                    choices: vec![ShardChoice::PayMana],
                })
                .expect("the preview's black-mana option completes payment");
                r.advance_until_stack_empty();
                assert_eq!(r.state().objects[&wurm].zone, Zone::Battlefield);
            } else {
                r.cast(wurm)
                    .resolve()
                    .assert_zone(&[wurm], Zone::Battlefield);
            }
            assert!(sources
                .iter()
                .all(|(source, _)| r.state().objects[source].tapped));
            assert_complete(&r, 0);
        }
    }
}

#[test]
fn snow_aura_output_uses_the_aura_provenance() {
    // CR 106.3 + CR 107.4h: Fertile Ground's unit is not snow just because
    // its enchanted land is snow. Glittering Frost's own Snow supertype does
    // make its additional unit eligible for Frost Raptor's second S.
    for snow_aura in [false, true] {
        let mut s = board();
        let forest = snow_forest(&mut s);
        let aura = if snow_aura {
            s.add_enchantment_from_oracle(P0, "Glittering Frost",
                "Enchant land\nEnchanted land is snow.\nWhenever enchanted land is tapped for mana, its controller adds an additional one mana of any color.")
                .as_snow().with_subtypes(vec!["Aura"]).id()
        } else {
            s.add_enchantment_from_oracle(P0, "Fertile Ground",
                "Enchant land\nWhenever enchanted land is tapped for mana, its controller adds an additional one mana of any color.")
                .with_subtypes(vec!["Aura"]).id()
        };
        let raptor = s.add_creature_from_oracle(P0, "Frost Raptor", 2, 2,
            "Flying\n{S}{S}: This creature gains shroud until end of turn. ({S} can be paid with one mana from a snow source. A creature with shroud can't be the target of spells or abilities.)")
            .as_snow().with_subtypes(vec!["Bird"]).id();
        let mut r = s.build();
        finish_snow_forest(&mut r, forest);
        engine::game::effects::attach::attach_to(r.state_mut(), aura, forest);
        evaluate_layers(r.state_mut());
        let result = r.act(GameAction::ActivateAbility {
            source_id: raptor,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        });
        if snow_aura {
            result.expect("two independently snow sources produce two snow units");
            assert_eq!(r.state().stack.len(), 1);
            r.pass_both_players();
            assert!(r.state().objects[&forest].tapped);
        } else {
            assert!(
                result.is_err(),
                "the ordinary Aura cannot supply the second S"
            );
            assert!(!r.state().objects[&forest].tapped);
        }
        assert_complete(&r, 0);
    }
}

#[test]
fn food_chain_retains_explicit_fodder_choice_during_manual_payment() {
    // CR 601.2g + CR 605.3b: Llanowar Elves may add G before Food Chain exiles
    // it for two more. Food Chain's non-self exile is a player choice, not an
    // automatic source activation: even Auto activation must ask for the Elf.
    for elf_count in [1, 2] {
        let mut s = board();
        let chain = s.add_enchantment_from_oracle(P0, "Food Chain",
            "Exile a creature you control: Add X mana of any one color, where X is 1 plus the exiled creature's mana value. Spend this mana only to cast creature spells.").id();
        let elves: Vec<_> = (0..elf_count)
            .map(|_| {
                s.add_creature_from_oracle(P0, "Llanowar Elves", 1, 1, "{T}: Add {G}.")
                    .with_mana_cost(parse_mtgjson_mana_cost("{G}"))
                    .id()
            })
            .collect();
        let selected_elf = *elves.last().unwrap();
        let forests = [
            s.add_basic_land(P0, ManaColor::Green),
            s.add_basic_land(P0, ManaColor::Green),
        ];
        let dinosaur = s
            .add_creature_to_hand_from_oracle(P0, "Gigantosaurus", 10, 10, "")
            .with_mana_cost(parse_mtgjson_mana_cost("{G}{G}{G}{G}{G}"))
            .id();
        let mut r = s.build();
        let chain_index = assert_any_one(&r, chain);
        let chain_options: Vec<_> = activatable_mana_source_selections(r.state(), P0)
            .into_iter()
            .filter(|selection| selection.source.object_id == chain)
            .collect();
        assert_eq!(
            chain_options.len(),
            1,
            "interactive capability keeps color deferred"
        );
        assert!(matches!(
            chain_options[0].output,
            ManaSourceOutput::DeferredColorChoice {
                quantity: ManaSourceQuantity::Variable
            }
        ));
        assert!(chain_options[0].atomic_combination.is_none());

        r.act(GameAction::CastSpell {
            object_id: dinosaur,
            card_id: r.state().objects[&dinosaur].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .unwrap();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ManaPayment { player: P0, .. }
        ));
        assert_eq!(r.state().players[0].mana_pool.total(), 0);
        assert!(elves
            .iter()
            .all(|id| r.state().objects[id].zone == Zone::Battlefield
                && !r.state().objects[id].tapped));
        r.act(GameAction::ActivateAbility {
            source_id: selected_elf,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ManaPayment { player: P0, .. }
        ));
        assert!(r.state().objects[&selected_elf].tapped);
        assert_eq!(
            r.state().players[0].mana_pool.count_color(ManaType::Green),
            1
        );

        r.act(GameAction::ActivateAbility {
            source_id: chain,
            ability_index: chain_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
        match &r.state().waiting_for {
            WaitingFor::PayCost {
                player,
                kind: PayCostKind::ExileFromManaZone { zone },
                choices,
                count,
                ..
            } => {
                assert_eq!(*player, P0);
                assert_eq!(*zone, Zone::Battlefield);
                assert_eq!(*count, 1);
                assert_eq!(choices.len(), elves.len());
                assert!(elves.iter().all(|elf| choices.contains(elf)));
            }
            other => panic!("Food Chain must ask which creature to exile, got {other:?}"),
        }
        assert!(elves
            .iter()
            .all(|id| r.state().objects[id].zone == Zone::Battlefield));
        assert_eq!(r.state().players[0].mana_pool.total(), 1);
        r.act(GameAction::SelectCards {
            cards: vec![selected_elf],
        })
        .unwrap();
        choose_color(&mut r, ManaType::Green);
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ManaPayment { player: P0, .. }
        ));
        assert_eq!(r.state().objects[&selected_elf].zone, Zone::Exile);
        let units: Vec<_> = r.state().players[0].mana_pool.units().collect();
        assert_eq!(units.len(), 3);
        assert!(units.iter().all(|unit| unit.color == ManaType::Green));
        assert_eq!(
            units
                .iter()
                .filter(|unit| unit.source_id == chain && !unit.restrictions.is_empty())
                .count(),
            2
        );
        assert!(forests.iter().all(|id| !r.state().objects[id].tapped));

        r.act(GameAction::PassPriority).unwrap();
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(r.state().stack.len(), 1);
        assert!(forests.iter().all(|id| r.state().objects[id].tapped));
        r.pass_both_players();
        assert_eq!(r.state().objects[&dinosaur].zone, Zone::Battlefield);
        for elf in elves.into_iter().filter(|elf| *elf != selected_elf) {
            assert_eq!(r.state().objects[&elf].zone, Zone::Battlefield);
            assert!(!r.state().objects[&elf].tapped);
        }
        assert_complete(&r, 0);
    }
}

fn choose_color(r: &mut GameRunner, color: ManaType) {
    match &r.state().waiting_for {
        WaitingFor::ChooseManaColor {
            player,
            choice: ManaChoicePrompt::SingleColor { options },
            ..
        } => {
            assert_eq!(*player, P0);
            assert_eq!(options.len(), 5);
        }
        other => panic!("expected mandatory single-color prompt, got {other:?}"),
    }
    r.act(GameAction::ChooseManaColor {
        choice: ManaChoice::SingleColor(color),
        count: 1,
    })
    .unwrap();
}

#[test]
fn loot_bundle_avoids_optional_costs_without_starving_required_mana() {
    // CR 702.177a: the mana ability is usable only once. Auto must not spend
    // that activation and its green sub-cost merely for greater bundle coverage.
    for (island_count, birds_funds_green) in
        [(3, false), (2, false), (1, false), (0, false), (0, true)]
    {
        let spare_islands = island_count == 3;
        let mut s = board();
        let loot = s.add_creature(P0, "Loot, the Pathfinder", 2, 4)
            .from_oracle_text_with_keywords(&["Double strike", "Vigilance", "Haste"],
                "Double strike, vigilance, haste\nExhaust — {G}, {T}: Add three mana of any one color. (Activate each exhaust ability only once.)\nExhaust — {U}, {T}: Draw three cards.\nExhaust — {R}, {T}: Loot deals 3 damage to any target.")
            .id();
        let green_source = if birds_funds_green {
            s.add_creature(P0, "Birds of Paradise", 0, 1)
                .from_oracle_text_with_keywords(
                    &["Flying"],
                    "Flying\n{T}: Add one mana of any color.",
                )
                .id()
        } else {
            s.add_basic_land(P0, ManaColor::Green)
        };
        let islands: Vec<_> = (0..island_count)
            .map(|_| s.add_basic_land(P0, ManaColor::Blue))
            .collect();
        let charm = spell(&mut s, "Archmage's Charm", true, CHARM, "{U}{U}{U}");
        let mut r = s.build();
        let ability = assert_any_one(&r, loot);
        assert!(r.state().objects[&loot].abilities[ability]
            .activation_restrictions
            .contains(&ActivationRestriction::OnlyOnce));
        r.cast(charm)
            .modes(&[1])
            .target_player(P0)
            .resolve()
            .assert_hand_drawn(P0, 2);
        assert_eq!(r.state().objects[&loot].tapped, !spare_islands);
        assert_eq!(r.state().objects[&green_source].tapped, !spare_islands);
        assert!(islands
            .iter()
            .all(|id| r.state().objects[id].tapped == spare_islands));
        // This witness covers auto-payment source selection. The automatic
        // resolver's separate once-only activation ledger is not asserted here.
        assert_complete(&r, 0);
    }
}

#[test]
fn equal_output_prefers_city_of_brass_to_birds_as_a_blocker() {
    let mut s = board();
    // Add the creature first so object order cannot stand in for card tiers.
    let birds = s
        .add_creature(P0, "Birds of Paradise", 0, 1)
        .from_oracle_text_with_keywords(&["Flying"], "Flying\n{T}: Add one mana of any color.")
        .id();
    let city = s.add_land_from_oracle(P0, "City of Brass",
        "Whenever this land becomes tapped, it deals 1 damage to you.\n{T}: Add one mana of any color.").id();
    let reach = spell(&mut s, "Reach Through Mists", true, "Draw a card.", "{U}");
    let mut r = s.build();
    let outcome = r.cast(reach).resolve();
    outcome.assert_hand_drawn(P0, 1);
    outcome.assert_life_delta(P0, -1);
    assert!(r.state().objects[&city].tapped);
    assert!(!r.state().objects[&birds].tapped);
    assert_complete(&r, 0);
}

#[test]
fn equal_output_same_card_tier_keeps_within_tier_penalty_order() {
    let mut s = board();
    // The established policy prefers damage-on-resolution to pay-life-on-activation.
    let confluence = s
        .add_land_from_oracle(
            P0,
            "Mana Confluence",
            "{T}, Pay 1 life: Add one mana of any color.",
        )
        .id();
    let city = s.add_land_from_oracle(P0, "City of Brass",
        "Whenever this land becomes tapped, it deals 1 damage to you.\n{T}: Add one mana of any color.").id();
    let reach = spell(&mut s, "Reach Through Mists", true, "Draw a card.", "{U}");
    let mut r = s.build();
    let outcome = r.cast(reach).resolve();
    outcome.assert_hand_drawn(P0, 1);
    outcome.assert_life_delta(P0, -1);
    assert!(r.state().objects[&city].tapped);
    assert!(!r.state().objects[&confluence].tapped);
    assert_complete(&r, 0);
}

#[test]
fn two_blue_pips_preserve_goldspan_treasure_when_islands_can_pay() {
    let mut s = board();
    s.add_creature(P0, "Goldspan Dragon", 4, 4)
        .from_oracle_text_with_keywords(&["Flying", "Haste"], GOLDSPAN);
    let treasure = s
        .add_artifact_from_oracle(
            P0,
            "Treasure",
            "{T}, Sacrifice this token: Add one mana of any color.",
        )
        .with_subtypes(vec!["Treasure"])
        .id();
    let islands = [
        s.add_basic_land(P0, ManaColor::Blue),
        s.add_basic_land(P0, ManaColor::Blue),
    ];
    let ideas = spell(
        &mut s,
        "Ideas Unbound",
        false,
        "Draw three cards. Discard three cards at the beginning of the next end step.",
        "{U}{U}",
    );
    let mut r = s.build();
    r.state_mut().objects.get_mut(&treasure).unwrap().is_token = true;
    evaluate_layers(r.state_mut());
    assert_any_one(&r, treasure);
    r.cast(ideas).resolve().assert_hand_drawn(P0, 3);
    assert!(islands.iter().all(|id| r.state().objects[id].tapped));
    assert_eq!(r.state().objects[&treasure].zone, Zone::Battlefield);
    assert!(!r.state().objects[&treasure].tapped);
    assert_complete(&r, 0);
}

#[test]
fn bundle_leftovers_preserve_the_scarcer_hybrid_for_jinnie_fay() {
    let mut s = board();
    let astral = s
        .add_artifact_from_oracle(P0, "Astral Cornucopia", ASTRAL)
        .id();
    s.with_counter(astral, CounterType::Generic("charge".into()), 2);
    // Two red units keep this source-planning regression focused on bundle
    // leftovers; complete mixed-hybrid pool payments are covered separately above.
    let alena = s.add_creature(P0, "Alena, Kessig Trapper", 4, 3)
        .from_oracle_text_with_keywords(&["First strike"], "First strike\n{T}: Add an amount of {R} equal to the greatest power among creatures you control that entered this turn.\nPartner (You can have two commanders if both have partner.)")
        .id();
    s.add_creature(P0, "Grizzly Bears", 2, 2)
        .with_summoning_sickness();
    let jinnie = s.add_creature_to_hand_from_oracle(
        P0,
        "Jinnie Fay, Jetmir's Second",
        3,
        3,
        "If you would create one or more tokens, you may instead create that many 2/2 green Cat creature tokens with haste or that many 3/1 green Dog creature tokens with vigilance.",
    ).with_mana_cost(parse_mtgjson_mana_cost("{R/G}{G}{G/W}")).id();
    let mut r = s.build();
    assert_any_one(&r, astral);
    r.cast(jinnie)
        .resolve()
        .assert_zone(&[jinnie], Zone::Battlefield);
    assert!(r.state().objects[&astral].tapped);
    assert!(r.state().objects[&alena].tapped);
    assert_eq!(r.state().players[0].mana_pool.count_color(ManaType::Red), 1);
    assert_complete(&r, 1);
}

#[test]
fn incubation_druid_counts_all_three_of_its_selected_type() {
    let mut s = board();
    let druid = s.add_creature(P0, "Incubation Druid", 0, 2)
        .from_oracle_text("{T}: Add one mana of any type that a land you control could produce. If this creature has a +1/+1 counter on it, add three mana of that type instead.\n{3}{G}{G}: Adapt 3. (If this creature has no +1/+1 counters on it, put three +1/+1 counters on it.)").id();
    s.with_counter(druid, CounterType::Plus1Plus1, 1);
    let islands = [
        s.add_basic_land(P0, ManaColor::Blue),
        s.add_basic_land(P0, ManaColor::Blue),
    ];
    let charm = spell(&mut s, "Archmage's Charm", true, CHARM, "{U}{U}{U}");
    let mut r = s.build();
    assert!(r.state().objects[&druid]
        .abilities
        .iter()
        .any(|ability| matches!(
            &*ability.effect,
            Effect::Mana {
                produced: ManaProduction::AnyProduceableBy {
                    measure: CouldProduceMeasure::Types,
                    ..
                },
                ..
            }
        )));
    r.cast(charm)
        .modes(&[1])
        .target_player(P0)
        .resolve()
        .assert_hand_drawn(P0, 2);
    assert!(r.state().objects[&druid].tapped);
    assert!(islands.iter().all(|id| !r.state().objects[id].tapped));
    assert_complete(&r, 0);
}

#[test]
fn counted_color_sets_preserve_one_unit_and_empty_choice_controls() {
    for (name, oracle) in [
        ("Mox Amber", "{T}: Add one mana of any color among legendary creatures and planeswalkers you control."),
        ("Exotic Orchard", "{T}: Add one mana of any color that a land an opponent controls could produce."),
        ("Arcane Signet", "{T}: Add one mana of any color in your commander's color identity."),
    ] {
        for available in [false, true] {
            let mut s = board();
            let source = if name == "Exotic Orchard" {
                s.add_land_from_oracle(P0, name, oracle).id()
            } else {
                s.add_artifact_from_oracle(P0, name, oracle).id()
            };
            if available {
                if name == "Exotic Orchard" {
                    s.add_basic_land(P1, ManaColor::White);
                } else {
                    // Vanilla legendary Isamaru supplies white, either on the
                    // battlefield for Amber or as Signet's commander identity.
                    let isamaru = s.add_creature(P0, "Isamaru, Hound of Konda", 2, 2)
                        .as_legendary().with_mana_cost(parse_mtgjson_mana_cost("{W}")).id();
                    if name == "Arcane Signet" { s.with_commander(isamaru); }
                }
            }
            let lions = s.add_creature_to_hand_from_oracle(P0, "Savannah Lions", 2, 1, "")
                .with_mana_cost(parse_mtgjson_mana_cost("{W}")).id();
            let mut r = s.build();
            let produced = match &*r.state().objects[&source].abilities[0].effect {
                Effect::Mana { produced, .. } => produced,
                other => panic!("expected parsed mana ability for {name}: {other:?}"),
            };
            assert!(match name {
                "Mox Amber" => matches!(produced, ManaProduction::AnyOneColorAmongPermanents { .. }),
                "Exotic Orchard" => matches!(
                    produced,
                    ManaProduction::AnyProduceableBy { measure: CouldProduceMeasure::Colors, .. }
                ),
                "Arcane Signet" => matches!(produced, ManaProduction::AnyInCommandersColorIdentity { .. }),
                _ => unreachable!(),
            });
            assert!(activatable_mana_source_selections(r.state(), P0).iter()
                .any(|selection| selection.source.object_id == source), "{name}");
            if available {
                r.cast(lions).resolve().assert_zone(&[lions], Zone::Battlefield);
                assert!(r.state().objects[&source].tapped);
            } else {
                assert!(!r.state().objects[&source].tapped);
            }
            assert_complete(&r, 0);
        }
    }
}

#[test]
fn generic_source_with_mana_cost_revokes_earlier_surplus_credit() {
    let mut s = board();
    let lotus = s.add_artifact_from_oracle(P0, "Gilded Lotus", LOTUS).id();
    let signet = s
        .add_artifact_from_oracle(P0, "Gruul Signet", "{1}, {T}: Add {R}{G}.")
        .id();
    let wastes = s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id();
    let black_lotus = s
        .add_artifact_from_oracle(
            P0,
            "Black Lotus",
            "{T}, Sacrifice this artifact: Add three mana of any one color.",
        )
        .id();
    let opportunity = spell(
        &mut s,
        "Opportunity",
        true,
        "Target player draws four cards.",
        "{4}{U}{U}",
    );
    let mut r = s.build();
    assert_any_one(&r, lotus);
    assert_any_one(&r, black_lotus);
    r.cast(opportunity)
        .target_player(P0)
        .resolve()
        .assert_hand_drawn(P0, 4);
    assert!([lotus, signet, wastes]
        .iter()
        .all(|id| r.state().objects[id].tapped));
    assert_eq!(r.state().objects[&black_lotus].zone, Zone::Graveyard);
    assert_complete(&r, 2);
}

#[test]
fn free_bundle_surplus_cannot_also_fund_another_sources_activation() {
    let mut s = board();
    let lotus = s.add_artifact_from_oracle(P0, "Gilded Lotus", LOTUS).id();
    let signet = s
        .add_artifact_from_oracle(P0, "Dimir Signet", "{1}, {T}: Add {U}{B}.")
        .id();
    let wastes = [
        s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id(),
        s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id(),
    ];
    let muldrotha = s.add_creature_to_hand_from_oracle(P0, "Muldrotha, the Gravetide", 6, 6,
        "During each of your turns, you may play a land and cast a permanent spell of each permanent type from your graveyard. (If a card has multiple permanent types, choose one as you play it.)")
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{B}{G}{U}")).id();
    let mut r = s.build();
    assert_any_one(&r, lotus);
    r.cast(muldrotha)
        .resolve()
        .assert_zone(&[muldrotha], Zone::Battlefield);
    assert!([lotus, signet, wastes[0], wastes[1]]
        .iter()
        .all(|id| r.state().objects[id].tapped));
    assert_complete(&r, 0);
}

#[test]
fn counted_bundle_fallback_preserves_nested_filter_funding() {
    let mut s = board();
    let loot = s.add_creature(P0, "Loot, the Pathfinder", 2, 4)
        .from_oracle_text_with_keywords(&["Double strike", "Vigilance", "Haste"],
            "Double strike, vigilance, haste\nExhaust — {G}, {T}: Add three mana of any one color. (Activate each exhaust ability only once.)\nExhaust — {U}, {T}: Draw three cards.\nExhaust — {R}, {T}: Loot deals 3 damage to any target.")
        .id();
    let signet = s
        .add_artifact_from_oracle(P0, "Gruul Signet", "{1}, {T}: Add {R}{G}.")
        .id();
    let wastes = s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id();
    let charm = spell(&mut s, "Archmage's Charm", true, CHARM, "{U}{U}{U}");
    let mut r = s.build();
    assert_any_one(&r, loot);
    r.cast(charm)
        .modes(&[1])
        .target_player(P0)
        .resolve()
        .assert_hand_drawn(P0, 2);
    assert!([loot, signet, wastes]
        .iter()
        .all(|id| r.state().objects[id].tapped));
    assert_eq!(r.state().players[0].mana_pool.count_color(ManaType::Red), 1);
    assert_complete(&r, 1);
}

#[test]
fn counted_bundle_with_multiple_mana_sub_costs_keeps_scalar_fallback_payable() {
    let mut s = board();
    let lotus = s.add_artifact_from_oracle(P0, "Gilded Lotus", LOTUS).id();
    let dimir = s
        .add_artifact_from_oracle(P0, "Dimir Signet", "{1}, {T}: Add {U}{B}.")
        .id();
    let gruul = s
        .add_artifact_from_oracle(P0, "Gruul Signet", "{1}, {T}: Add {R}{G}.")
        .id();
    let wastes = [
        s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id(),
        s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id(),
    ];
    let muldrotha = s.add_creature_to_hand_from_oracle(P0, "Muldrotha, the Gravetide", 6, 6,
        "During each of your turns, you may play a land and cast a permanent spell of each permanent type from your graveyard. (If a card has multiple permanent types, choose one as you play it.)")
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{B}{G}{U}")).id();
    let mut r = s.build();
    assert_any_one(&r, lotus);
    r.cast(muldrotha)
        .resolve()
        .assert_zone(&[muldrotha], Zone::Battlefield);
    assert!([lotus, dimir, gruul, wastes[0], wastes[1]]
        .iter()
        .all(|id| r.state().objects[id].tapped));
    assert_complete(&r, 1);
}

#[test]
fn generic_counted_bundle_keeps_its_activation_funding() {
    let mut s = board();
    let loot = s.add_creature(P0, "Loot, the Pathfinder", 2, 4)
        .from_oracle_text_with_keywords(&["Double strike", "Vigilance", "Haste"],
            "Double strike, vigilance, haste\nExhaust — {G}, {T}: Add three mana of any one color. (Activate each exhaust ability only once.)\nExhaust — {U}, {T}: Draw three cards.\nExhaust — {R}, {T}: Loot deals 3 damage to any target.")
        .id();
    let forests = [
        s.add_basic_land(P0, ManaColor::Green),
        s.add_basic_land(P0, ManaColor::Green),
    ];
    let black_lotus = s
        .add_artifact_from_oracle(
            P0,
            "Black Lotus",
            "{T}, Sacrifice this artifact: Add three mana of any one color.",
        )
        .id();
    let eye = s
        .add_artifact_to_hand_from_oracle(
            P0,
            "Mind's Eye",
            "Whenever an opponent draws a card, you may pay {1}. If you do, draw a card.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{5}"))
        .id();
    let mut r = s.build();
    assert_any_one(&r, loot);
    assert_any_one(&r, black_lotus);
    r.cast(eye).resolve().assert_zone(&[eye], Zone::Battlefield);
    assert!(r.state().objects[&loot].tapped);
    assert!(forests.iter().all(|id| r.state().objects[id].tapped));
    assert_eq!(r.state().objects[&black_lotus].zone, Zone::Graveyard);
    assert_complete(&r, 2);
}

#[test]
fn colored_counted_bundle_pays_activation_before_floating_generic_funding() {
    // CR 118.10: all three blue units are committed to Teferi, so the green
    // activation cost must not consume either of the two outer generic units.
    for (island_count, float_green) in [(0, false), (1, false), (2, false), (2, true)] {
        let mut s = board();
        let loot = s.add_creature(P0, "Loot, the Pathfinder", 2, 4)
            .from_oracle_text_with_keywords(&["Double strike", "Vigilance", "Haste"],
                "Double strike, vigilance, haste\nExhaust — {G}, {T}: Add three mana of any one color. (Activate each exhaust ability only once.)\nExhaust — {U}, {T}: Draw three cards.\nExhaust — {R}, {T}: Loot deals 3 damage to any target.")
            .id();
        let islands: Vec<_> = (0..island_count)
            .map(|_| s.add_basic_land(P0, ManaColor::Blue))
            .collect();
        let forests: Vec<_> = (0..3 - island_count)
            .map(|_| s.add_basic_land(P0, ManaColor::Green))
            .collect();
        let teferi = s.add_creature_to_hand_from_oracle(P0, "Teferi, Mage of Zhalfir", 3, 4,
            "Flash\nCreature cards you own that aren't on the battlefield have flash.\nEach opponent can cast spells only any time they could cast a sorcery.")
            .as_legendary().with_mana_cost(parse_mtgjson_mana_cost("{2}{U}{U}{U}")).id();
        let mut r = s.build();
        assert_any_one(&r, loot);
        if float_green {
            // An existing pool rejects the empty-pool proof. The scalar
            // fallback must still replay Loot's actual three-unit output.
            let (_, _, grouped) = legal_actions_full(r.state());
            let action = grouped[&forests[0]]
                .iter()
                .find(|action| {
                    matches!(action, GameAction::TapLandForMana { selection, .. }
                    if selection.mana_type == ManaType::Green)
                })
                .expect("Forest exposes its green mana action")
                .clone();
            r.act(action).unwrap();
            assert_complete(&r, 1);
        }
        r.cast(teferi)
            .resolve()
            .assert_zone(&[teferi], Zone::Battlefield);
        assert!(r.state().objects[&loot].tapped);
        assert!(islands
            .iter()
            .chain(&forests)
            .all(|id| r.state().objects[id].tapped));
        assert_complete(&r, 0);
    }
}

#[test]
fn counted_bundle_funds_its_cost_before_outer_generic_mana() {
    for forest_count in [2, 3] {
        let mut s = board();
        let loot = s.add_creature(P0, "Loot, the Pathfinder", 2, 4)
            .from_oracle_text_with_keywords(&["Double strike", "Vigilance", "Haste"],
                "Double strike, vigilance, haste\nExhaust — {G}, {T}: Add three mana of any one color. (Activate each exhaust ability only once.)\nExhaust — {U}, {T}: Draw three cards.\nExhaust — {R}, {T}: Loot deals 3 damage to any target.")
            .id();
        let forests: Vec<_> = (0..forest_count)
            .map(|_| s.add_basic_land(P0, ManaColor::Green))
            .collect();
        let concentrate = spell(
            &mut s,
            "Concentrate",
            false,
            "Draw three cards.",
            "{2}{U}{U}",
        );
        let mut r = s.build();
        assert_any_one(&r, loot);
        r.cast(concentrate).resolve().assert_hand_drawn(P0, 3);
        assert!(r.state().objects[&loot].tapped);
        assert_eq!(
            forests
                .iter()
                .filter(|id| r.state().objects[id].tapped)
                .count(),
            2
        );
        assert_complete(&r, 0);
    }
}

#[test]
fn costed_bundle_surplus_does_not_spend_the_spells_generic_funding() {
    for signet_count in [1, 2] {
        for include_lotus in [false, true] {
            let mut s = board();
            let signets: Vec<_> = (0..signet_count)
                .map(|_| {
                    s.add_artifact_from_oracle(P0, "Dimir Signet", "{1}, {T}: Add {U}{B}.")
                        .id()
                })
                .collect();
            let forests = [
                s.add_basic_land(P0, ManaColor::Green),
                s.add_basic_land(P0, ManaColor::Green),
            ];
            let lotus =
                include_lotus.then(|| s.add_artifact_from_oracle(P0, "Gilded Lotus", LOTUS).id());
            let (name, text, cost, drawn) = if signet_count == 1 {
                ("Divination", "Draw two cards.", "{2}{U}", 2)
            } else {
                ("Concentrate", "Draw three cards.", "{2}{U}{U}", 3)
            };
            let draw = spell(&mut s, name, false, text, cost);
            let mut r = s.build();
            r.cast(draw).resolve().assert_hand_drawn(P0, drawn);
            assert!(signets.iter().all(|id| r.state().objects[id].tapped));
            assert!(forests.iter().all(|id| r.state().objects[id].tapped));
            if let Some(lotus) = lotus {
                assert!(!r.state().objects[&lotus].tapped);
            }
            assert_complete(&r, 0);
        }
    }
}

#[test]
fn ordinary_two_island_payment_preserves_lotus_for_a_later_green_spell() {
    let mut s = board();
    let lotus = s.add_artifact_from_oracle(P0, "Gilded Lotus", LOTUS).id();
    let islands = [
        s.add_basic_land(P0, ManaColor::Blue),
        s.add_basic_land(P0, ManaColor::Blue),
    ];
    let ideas = spell(
        &mut s,
        "Ideas Unbound",
        false,
        "Draw three cards. Discard three cards at the beginning of the next end step.",
        "{U}{U}",
    );
    let elves = s
        .add_creature_to_hand_from_oracle(P0, "Llanowar Elves", 1, 1, "{T}: Add {G}.")
        .with_mana_cost(parse_mtgjson_mana_cost("{G}"))
        .id();
    let mut r = s.build();
    assert_any_one(&r, lotus);
    r.cast(ideas).resolve().assert_hand_drawn(P0, 3);
    assert!(islands.iter().all(|id| r.state().objects[id].tapped));
    assert!(!r.state().objects[&lotus].tapped);
    assert_complete(&r, 0);
    r.cast(elves)
        .resolve()
        .assert_zone(&[elves], Zone::Battlefield);
    assert!(r.state().objects[&lotus].tapped);
    assert_eq!(
        r.state().players[0].mana_pool.count_color(ManaType::Green),
        2
    );
    assert_complete(&r, 2);
}

#[test]
fn one_blue_pip_preserves_lotus_when_island_can_pay() {
    let mut s = board();
    let lotus = s.add_artifact_from_oracle(P0, "Gilded Lotus", LOTUS).id();
    let island = s.add_basic_land(P0, ManaColor::Blue);
    let mists = spell(&mut s, "Reach Through Mists", true, "Draw a card.", "{U}");
    let mut r = s.build();
    assert_any_one(&r, lotus);
    r.cast(mists).resolve().assert_hand_drawn(P0, 1);
    assert!(r.state().objects[&island].tapped);
    assert!(!r.state().objects[&lotus].tapped);
    assert_complete(&r, 0);
}

#[test]
fn one_blue_pip_preserves_goldspan_treasure_when_island_can_pay() {
    let mut s = board();
    s.add_creature(P0, "Goldspan Dragon", 4, 4)
        .from_oracle_text_with_keywords(&["Flying", "Haste"], GOLDSPAN);
    let treasure = s
        .add_artifact_from_oracle(
            P0,
            "Treasure",
            "{T}, Sacrifice this token: Add one mana of any color.",
        )
        .with_subtypes(vec!["Treasure"])
        .id();
    let island = s.add_basic_land(P0, ManaColor::Blue);
    let mists = spell(&mut s, "Reach Through Mists", true, "Draw a card.", "{U}");
    let mut r = s.build();
    r.state_mut().objects.get_mut(&treasure).unwrap().is_token = true;
    evaluate_layers(r.state_mut());
    assert_any_one(&r, treasure);
    r.cast(mists).resolve().assert_hand_drawn(P0, 1);
    assert!(r.state().objects[&island].tapped);
    assert_eq!(r.state().objects[&treasure].zone, Zone::Battlefield);
    assert!(!r.state().objects[&treasure].tapped);
    assert_complete(&r, 0);
}

#[test]
fn lotus_chooses_growth_spiral_color_missing_from_basic_land() {
    for basic_color in [ManaColor::Blue, ManaColor::Green] {
        let mut s = board();
        let lotus = s.add_artifact_from_oracle(P0, "Gilded Lotus", LOTUS).id();
        let land = s.add_basic_land(P0, basic_color);
        let spiral = spell(
            &mut s,
            "Growth Spiral",
            true,
            "Draw a card. You may put a land card from your hand onto the battlefield.",
            "{G}{U}",
        );
        let mut r = s.build();
        assert_any_one(&r, lotus);
        r.cast(spiral)
            .resolve()
            .assert_zone(&[spiral], Zone::Graveyard);
        assert!(r.state().objects[&lotus].tapped);
        assert!(r.state().objects[&land].tapped);
        assert_complete(&r, 2);
    }
}

#[test]
fn lotus_pays_all_colored_shards_without_spare_islands() {
    let mut s = board();
    let lotus = s.add_artifact_from_oracle(P0, "Gilded Lotus", LOTUS).id();
    let islands = [
        s.add_basic_land(P0, ManaColor::Blue),
        s.add_basic_land(P0, ManaColor::Blue),
    ];
    let charm = spell(&mut s, "Archmage's Charm", true, CHARM, "{U}{U}{U}");
    let mut r = s.build();
    assert_any_one(&r, lotus);
    assert_complete(&r, 0);
    assert!(islands.iter().all(|id| !r.state().objects[id].tapped));
    let out = r.cast(charm).modes(&[1]).target_player(P0).resolve();
    out.assert_hand_drawn(P0, 2);
    out.assert_zone(&[charm], Zone::Graveyard);
    assert!(r.state().objects[&lotus].tapped);
    assert!(islands.iter().all(|id| !r.state().objects[id].tapped));
    assert_complete(&r, 0);
}

#[test]
fn lotus_surplus_pays_divination_generic_without_spare_forests() {
    let mut s = board();
    let lotus = s.add_artifact_from_oracle(P0, "Gilded Lotus", LOTUS).id();
    let forests = [
        s.add_basic_land(P0, ManaColor::Green),
        s.add_basic_land(P0, ManaColor::Green),
    ];
    let divination = spell(&mut s, "Divination", false, "Draw two cards.", "{2}{U}");
    let mut r = s.build();
    assert_complete(&r, 0);
    let out = r.cast(divination).resolve();
    out.assert_hand_drawn(P0, 2);
    out.assert_zone(&[divination], Zone::Graveyard);
    assert!(r.state().objects[&lotus].tapped);
    assert!(forests.iter().all(|id| !r.state().objects[id].tapped));
    assert_complete(&r, 0);
}

#[test]
fn pure_generic_preserves_source_ranking_and_full_lotus_output() {
    for spare_islands in [false, true] {
        let mut s = board();
        let lotus = s.add_artifact_from_oracle(P0, "Gilded Lotus", LOTUS).id();
        let islands: Vec<_> = (0..if spare_islands { 2 } else { 0 })
            .map(|_| s.add_basic_land(P0, ManaColor::Blue))
            .collect();
        let stone = s
            .add_artifact_to_hand_from_oracle(P0, "Mind Stone", MIND_STONE)
            .with_mana_cost(parse_mtgjson_mana_cost("{2}"))
            .id();
        let mut r = s.build();
        r.cast(stone)
            .resolve()
            .assert_zone(&[stone], Zone::Battlefield);
        assert_eq!(r.state().objects[&lotus].tapped, !spare_islands);
        assert!(islands.iter().all(|id| r.state().objects[id].tapped));
        assert_complete(&r, if spare_islands { 0 } else { 1 });
    }
}

#[test]
fn lotus_surplus_pays_two_brid_fallback_after_colored_assignment() {
    let mut s = board();
    let lotus = s.add_artifact_from_oracle(P0, "Gilded Lotus", LOTUS).id();
    let wastes: Vec<_> = (0..7)
        .map(|_| s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id())
        .collect();
    let king = s
        .add_creature_to_hand_from_oracle(P0, "Reaper King", 6, 6, KING)
        .as_artifact_creature()
        .with_subtypes(vec!["Scarecrow"])
        .with_mana_cost(parse_mtgjson_mana_cost("{2/W}{2/U}{2/B}{2/R}{2/G}"))
        .id();
    let mut r = s.build();
    assert_complete(&r, 0);
    r.cast(king)
        .resolve()
        .assert_zone(&[king], Zone::Battlefield);
    assert!(r.state().objects[&lotus].tapped);
    assert_eq!(
        wastes
            .iter()
            .filter(|id| r.state().objects[id].tapped)
            .count(),
        6
    );
    assert_complete(&r, 0);
}

#[test]
fn fixed_colorless_bundle_surplus_pays_spatial_contortion() {
    let mut s = board();
    let ring = s
        .add_artifact_from_oracle(P0, "Sol Ring", "{T}: Add {C}{C}.")
        .id();
    let island = s.add_basic_land(P0, ManaColor::Blue);
    let baloth = s
        .add_creature_from_oracle(P0, "Leatherback Baloth", 4, 5, "")
        .with_mana_cost(parse_mtgjson_mana_cost("{G}{G}{G}"))
        .id();
    let spatial = spell(&mut s, "Spatial Contortion", true, SPATIAL, "{1}{C}");
    let mut r = s.build();
    let out = r.cast(spatial).target_object(baloth).resolve();
    out.assert_zone(&[spatial], Zone::Graveyard);
    assert_eq!(
        (
            r.state().objects[&baloth].power(Reader::Outside),
            r.state().objects[&baloth].toughness(Reader::Outside)
        ),
        (Some(7), Some(2))
    );
    assert!(r.state().objects[&ring].tapped);
    assert!(!r.state().objects[&island].tapped);
    assert_complete(&r, 0);
}

#[test]
fn astral_known_counts_include_zero_one_and_three() {
    for count in [0, 1, 3] {
        let mut s = board();
        let astral = s
            .add_artifact_from_oracle(P0, "Astral Cornucopia", ASTRAL)
            .id();
        let charge = CounterType::Generic("charge".into());
        s.with_counter(astral, charge.clone(), count);
        let islands: Vec<_> = (0..if count == 1 { 0 } else { 2 })
            .map(|_| s.add_basic_land(P0, ManaColor::Blue))
            .collect();
        let card = if count == 3 {
            spell(&mut s, "Archmage's Charm", true, CHARM, "{U}{U}{U}")
        } else {
            spell(&mut s, "Reach Through Mists", true, "Draw a card.", "{U}")
        };
        let mut r = s.build();
        assert_any_one(&r, astral);
        let selections = activatable_mana_source_selections(r.state(), P0);
        // CR 605.2: zero output removes funding credit, not the activation.
        assert!(selections.iter().any(|x| x.source.object_id == astral));
        if count == 3 {
            r.cast(card)
                .modes(&[1])
                .target_player(P0)
                .resolve()
                .assert_hand_drawn(P0, 2);
            assert!(islands.iter().all(|id| !r.state().objects[id].tapped));
            assert!(r.state().objects[&astral].tapped);
        } else {
            r.cast(card).resolve().assert_hand_drawn(P0, 1);
            if count == 0 {
                assert!(!r.state().objects[&astral].tapped);
            }
        }
        assert_eq!(
            r.state().objects[&astral]
                .counters(Reader::Outside)
                .get(&charge)
                .copied()
                .unwrap_or(0),
            count
        );
        assert_eq!(r.state().objects[&card].zone, Zone::Graveyard);
        assert_complete(&r, 0);
    }
}

#[test]
fn known_zero_counted_source_remains_explicitly_activatable() {
    for (name, text, cost) in [
        ("Astral Cornucopia", ASTRAL, "{X}{X}{X}"),
        ("Nyx Lotus", NYX, "{4}"),
    ] {
        let mut s = board();
        let mut builder = s.add_artifact_from_oracle(P0, name, text);
        builder.with_mana_cost(parse_mtgjson_mana_cost(cost));
        let source = if name == "Nyx Lotus" {
            builder.as_legendary().id()
        } else {
            builder.id()
        };
        let opponent = s
            .add_artifact_from_oracle(P1, "Astral Cornucopia", ASTRAL)
            .with_mana_cost(parse_mtgjson_mana_cost("{X}{X}{X}"))
            .id();
        let mut r = s.build();
        // The Lotus is an established untapped permanent, with zero devotion.
        r.state_mut().objects.get_mut(&source).unwrap().tapped = false;
        evaluate_layers(r.state_mut());
        let index = assert_any_one(&r, source);
        assert_eq!(
            engine::game::mana_sources::max_mana_yield(r.state(), source, P0),
            0
        );
        let selections = activatable_mana_source_selections(r.state(), P0);
        assert!(!selections
            .iter()
            .any(|selection| selection.source.object_id == opponent));
        let selected = selections
            .into_iter()
            .find(|selection| selection.source.object_id == source)
            .expect("CR 605.2 preserves the legal zero-output selection");
        assert_eq!(selected.ability_index, Some(index));
        assert!(matches!(
            selected.output,
            ManaSourceOutput::DeferredColorChoice { .. }
        ));
        let result = r
            .act(GameAction::ActivateManaSource {
                selection: selected.clone(),
            })
            .unwrap();
        // CR 605.2 + CR 605.3b: pay T, add zero and complete immediately.
        assert!(r.state().objects[&source].tapped);
        assert!(!r.state().objects[&opponent].tapped);
        assert!(
            !result.events.iter().any(|event| matches!(event,
            engine::types::events::GameEvent::ManaAdded { source_id, .. } if *source_id == source))
        );
        assert_complete(&r, 0);
        assert!(r
            .act(GameAction::ActivateManaSource {
                selection: selected
            })
            .is_err());
        assert_complete(&r, 0);
    }

    // CR 601.2h: a zero-counter source cannot cover the printed U cost.
    let mut s = board();
    let zero = s
        .add_artifact_from_oracle(P0, "Astral Cornucopia", ASTRAL)
        .id();
    let mists = spell(&mut s, "Reach Through Mists", true, "Draw a card.", "{U}");
    let mut r = s.build();
    assert!(activatable_mana_source_selections(r.state(), P0)
        .iter()
        .any(|selection| selection.source.object_id == zero));
    assert!(r.cast(mists).try_resolve().is_err());
    assert!(!r.state().objects[&zero].tapped);
    assert_eq!(r.state().objects[&mists].zone, Zone::Hand);
    assert_complete(&r, 0);

    let mut s = board();
    let one = s
        .add_artifact_from_oracle(P0, "Astral Cornucopia", ASTRAL)
        .id();
    s.with_counter(one, CounterType::Generic("charge".into()), 1);
    let mut r = s.build();
    let selected = activatable_mana_source_selections(r.state(), P0)
        .into_iter()
        .find(|selection| selection.source.object_id == one)
        .unwrap();
    r.act(GameAction::ActivateManaSource {
        selection: selected,
    })
    .unwrap();
    choose_color(&mut r, ManaType::Blue);
    assert!(r.state().objects[&one].tapped);
    assert_eq!(
        r.state().players[0].mana_pool.count_color(ManaType::Blue),
        1
    );
    assert_complete(&r, 1);
}

#[test]
fn unannounced_x_baku_remains_selectable_and_produces_chosen_amount() {
    let mut s = board();
    let baku = s
        .add_creature_from_oracle(P0, "Petalmane Baku", 1, 2, BAKU)
        .id();
    let ki = CounterType::Generic("ki".into());
    s.with_counter(baku, ki.clone(), 2);
    s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.");
    let mut r = s.build();
    assert_any_one(&r, baku);
    let selections: Vec<_> = activatable_mana_source_selections(r.state(), P0)
        .into_iter()
        .filter(|x| x.source.object_id == baku)
        .collect();
    assert_eq!(selections.len(), 1);
    assert!(matches!(
        selections[0].output,
        ManaSourceOutput::DeferredColorChoice {
            quantity: ManaSourceQuantity::Variable
        }
    ));
    r.act(GameAction::ActivateManaSource {
        selection: selections[0].clone(),
    })
    .unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::PayAmountChoice {
            player: P0,
            max: 2,
            ..
        }
    ));
    r.act(GameAction::SubmitPayAmount { amount: 2 }).unwrap();
    choose_color(&mut r, ManaType::Blue);
    assert_eq!(
        r.state().objects[&baku]
            .counters(Reader::Outside)
            .get(&ki)
            .copied()
            .unwrap_or(0),
        0
    );
    assert_eq!(
        r.state().players[0].mana_pool.count_color(ManaType::Blue),
        2
    );
    assert_complete(&r, 2);
}

#[test]
fn lute_grant_pays_instants_sorceries_and_generic_remainders() {
    for (name, instant, text, cost, lands, used, excess) in [
        (
            "Vision Skeins",
            true,
            "Each player draws two cards.",
            "{1}{U}",
            1,
            1,
            0,
        ),
        (
            "Sign in Blood",
            false,
            "Target player draws two cards and loses 2 life.",
            "{B}{B}",
            1,
            1,
            0,
        ),
        // Generic ranking uses one remaining land's native C after the granted UU.
        ("Divination", false, "Draw two cards.", "{2}{U}", 3, 2, 0),
    ] {
        let mut s = board();
        s.add_artifact_from_oracle(P0, "Resonating Lute", LUTE);
        // Stolen land: the grant follows controller, not owner.
        let sources: Vec<_> = (0..lands)
            .map(|_| {
                s.add_land_from_oracle(P1, "Wastes", "{T}: Add {C}.")
                    .controlled_by(P0)
                    .id()
            })
            .collect();
        let enemy_land = s
            .add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.")
            .controlled_by(P1)
            .id();
        let card = spell(&mut s, name, instant, text, cost);
        let mut r = s.build();
        evaluate_layers(r.state_mut());
        for &source in &sources {
            assert_any_one(&r, source);
        }
        assert!(r.state().objects[&enemy_land]
            .abilities
            .iter()
            .all(|a| !matches!(
                &*a.effect,
                Effect::Mana {
                    produced: ManaProduction::AnyOneColor { .. },
                    ..
                }
            )));
        let out = if name == "Sign in Blood" {
            r.cast(card).target_player(P0).resolve()
        } else {
            r.cast(card).resolve()
        };
        out.assert_hand_drawn(P0, 2);
        if name == "Vision Skeins" {
            out.assert_hand_drawn(P1, 2);
        }
        if name == "Sign in Blood" {
            out.assert_life_delta(P0, -2);
        }
        out.assert_zone(&[card], Zone::Graveyard);
        assert_eq!(
            sources
                .iter()
                .filter(|id| r.state().objects[id].tapped)
                .count(),
            used
        );
        assert!(r.state().players[0]
            .mana_pool
            .units()
            .all(|u| !u.restrictions.is_empty()));
        assert_complete(&r, excess);
    }
}

#[test]
fn concrete_lute_land_action_retains_restrictions_and_rejects_stale_reuse() {
    for reject_creature in [false, true] {
        let mut s = board();
        s.add_artifact_from_oracle(P0, "Resonating Lute", LUTE);
        let land = s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id();
        let skeins = spell(
            &mut s,
            "Vision Skeins",
            true,
            "Each player draws two cards.",
            "{1}{U}",
        );
        let bears = s
            .add_creature_to_hand_from_oracle(P0, "Grizzly Bears", 2, 2, "")
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
            .id();
        let mut r = s.build();
        evaluate_layers(r.state_mut());
        let index = assert_any_one(&r, land);
        let color = if reject_creature {
            ManaType::Green
        } else {
            ManaType::Blue
        };
        let (_, _, grouped) = legal_actions_full(r.state());
        let action = grouped
            .get(&land)
            .expect("land has public grouped actions")
            .iter()
            .find(|a| {
                matches!(a,
                    GameAction::TapLandForMana { selection, .. } if selection.source.object_id == land
                        && selection.ability_index == Some(index) && selection.mana_type == color
                )
            })
            .expect("public concrete action for granted two-unit ability")
            .clone();
        r.act(action.clone()).unwrap();
        assert!(r.state().objects[&land].tapped);
        assert_complete(&r, 2);
        assert_eq!(r.state().players[0].mana_pool.count_color(color), 2);
        assert!(r.state().players[0]
            .mana_pool
            .units()
            .all(|u| u.source_id == land && !u.restrictions.is_empty()));
        assert!(
            r.act(action).is_err(),
            "a tapped incarnation cannot activate again"
        );
        if reject_creature {
            let error = r
                .cast(bears)
                .try_resolve()
                .err()
                .expect("restricted mana cannot pay for a creature");
            assert!(error.to_string().contains("mana"), "{error}");
            assert_eq!(r.state().objects[&bears].zone, Zone::Hand);
            assert_eq!(r.state().players[0].mana_pool.total(), 2);
            assert_complete(&r, 2);
        } else {
            let out = r.cast(skeins).resolve();
            out.assert_hand_drawn(P0, 2);
            out.assert_hand_drawn(P1, 2);
            out.assert_zone(&[skeins], Zone::Graveyard);
            assert_complete(&r, 0);
        }
    }
}

#[test]
fn lute_mana_cannot_pay_mind_stone_draw_but_unrestricted_mana_can() {
    // CR 106.6: Lute's "only to cast instant and sorcery spells" excludes
    // Mind Stone's "{1}, {T}, Sacrifice this artifact: Draw a card."
    for color in [ManaType::Blue, ManaType::Colorless] {
        let mut s = board();
        s.add_artifact_from_oracle(P0, "Resonating Lute", LUTE);
        let land = s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id();
        let stone = s
            .add_artifact_from_oracle(P0, "Mind Stone", MIND_STONE)
            .id();
        let mut r = s.build();
        evaluate_layers(r.state_mut());
        let granted_index = assert_any_one(&r, land);
        let (_, _, grouped) = legal_actions_full(r.state());
        let action = grouped[&land]
            .iter()
            .find(|action| {
                matches!(action,
                    GameAction::TapLandForMana { selection, .. }
                        if selection.mana_type == color
                            && (selection.ability_index == Some(granted_index))
                                == (color == ManaType::Blue)
                )
            })
            .expect("both the native and Lute-granted mana actions must be offered")
            .clone();
        r.act(action).unwrap();
        let units: Vec<_> = r.state().players[0].mana_pool.units().collect();
        assert_eq!(units.len(), if color == ManaType::Blue { 2 } else { 1 });
        assert!(units
            .iter()
            .all(|unit| unit.source_id == land && unit.color == color));
        assert!(r.state().objects[&land].tapped);
        assert!(!r.state().objects[&stone].tapped);
        assert_eq!(r.state().objects[&stone].zone, Zone::Battlefield);
        if color == ManaType::Blue {
            assert!(units.iter().all(|unit| !unit.restrictions.is_empty()));
            let hand_before = r.state().players[0].hand.clone();
            let error = r
                .act(GameAction::ActivateAbility {
                    source_id: stone,
                    ability_index: 1,
                    payment_mode: CastPaymentMode::Auto,
                })
                .expect_err("spell-only mana cannot pay an activated ability cost");
            assert!(error.to_string().contains("mana"), "{error}");
            assert_eq!(
                r.state().players[0].mana_pool.units().collect::<Vec<_>>(),
                units
            );
            assert_eq!(r.state().players[0].hand, hand_before);
            assert_eq!(r.state().objects[&stone].zone, Zone::Battlefield);
            assert!(!r.state().objects[&stone].tapped);
            assert!(r.state().objects[&land].tapped);
            assert_complete(&r, 2);
        } else {
            assert!(units.iter().all(|unit| unit.restrictions.is_empty()));
            let out = r.activate(stone, 1).resolve();
            out.assert_hand_drawn(P0, 1);
            out.assert_zone(&[stone], Zone::Graveyard);
            assert_complete(&r, 0);
        }
    }
}

#[test]
fn one_lotus_cannot_split_its_output_between_helix_colors() {
    for independent_sources in [false, true] {
        let mut s = board();
        let lotus = s.add_artifact_from_oracle(P0, "Gilded Lotus", LOTUS).id();
        if independent_sources {
            s.add_basic_land(P0, ManaColor::Red);
            s.add_basic_land(P0, ManaColor::White);
        }
        let helix = spell(
            &mut s,
            "Lightning Helix",
            true,
            "Lightning Helix deals 3 damage to any target and you gain 3 life.",
            "{R}{W}",
        );
        let skeins = spell(
            &mut s,
            "Vision Skeins",
            true,
            "Each player draws two cards.",
            "{1}{U}",
        );
        let mut r = s.build();
        assert_any_one(&r, lotus);
        if independent_sources {
            let out = r.cast(helix).target_player(P1).resolve();
            out.assert_life_delta(P1, -3);
            out.assert_life_delta(P0, 3);
            out.assert_zone(&[helix], Zone::Graveyard);
            assert!(r.state().stack.is_empty());
            assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        } else {
            let error = r
                .cast(helix)
                .target_player(P1)
                .try_resolve()
                .err()
                .expect("one same-color bundle cannot pay RW");
            assert!(error.to_string().contains("mana"), "{error}");
            assert_eq!(r.state().objects[&helix].zone, Zone::Hand);
            assert!(!r.state().objects[&lotus].tapped);
            assert!(legal_actions(r.state()).contains(&GameAction::CancelCast));
            r.act(GameAction::CancelCast).unwrap();
            assert_complete(&r, 0);
            let out = r.cast(skeins).resolve();
            out.assert_hand_drawn(P0, 2);
            out.assert_hand_drawn(P1, 2);
            assert_complete(&r, 1);
        }
    }
}

#[test]
fn goldspan_deferred_grant_chooses_once_and_completes_sacrificial_payment() {
    for back_first in [false, true] {
        let mut s = board();
        s.add_creature(P0, "Goldspan Dragon", 4, 4)
            .from_oracle_text_with_keywords(&["Flying", "Haste"], GOLDSPAN);
        // CR 111.10a: standard Treasure subtype and its printed token ability.
        let treasures: Vec<_> = (0..2)
            .map(|_| {
                s.add_artifact_from_oracle(
                    P0,
                    "Treasure",
                    "{T}, Sacrifice this token: Add one mana of any color.",
                )
                .with_subtypes(vec!["Treasure"])
                .id()
            })
            .collect();
        let skeins = spell(
            &mut s,
            "Vision Skeins",
            true,
            "Each player draws two cards.",
            "{1}{U}",
        );
        let mut r = s.build();
        for id in &treasures {
            r.state_mut().objects.get_mut(id).unwrap().is_token = true;
        }
        evaluate_layers(r.state_mut());
        let card_id = r.state().objects[&skeins].card_id;
        r.act(GameAction::CastSpell {
            object_id: skeins,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::AutoExceptSacrificialMana,
        })
        .unwrap();
        let options = match &r.state().waiting_for {
            WaitingFor::ManaSourceSelection {
                player, options, ..
            } => {
                assert_eq!(*player, P0);
                options.clone()
            }
            other => panic!("expected sacrifice consent, got {other:?}"),
        };
        let selected: Vec<_> = options
            .iter()
            .filter(|x| {
                x.source.object_id == treasures[0]
                    && matches!(
                        x.output,
                        ManaSourceOutput::DeferredColorChoice {
                            quantity: ManaSourceQuantity::Fixed(2)
                        }
                    )
            })
            .collect();
        assert_eq!(
            selected.len(),
            1,
            "one deferred capability, not five color rows"
        );
        let selection = (*selected[0]).clone();
        assert!(selection.atomic_combination.is_none());
        let native = options
            .iter()
            .find(|x| {
                x.source.object_id == treasures[0]
                    && matches!(
                        x.output,
                        ManaSourceOutput::DeferredColorChoice {
                            quantity: ManaSourceQuantity::Fixed(1)
                        }
                    )
            })
            .expect("native ability is still distinct");
        assert_ne!(native.ability_index, selection.ability_index);
        if back_first {
            r.act(GameAction::BackToManaPayment).unwrap();
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::ManaPayment { .. }
            ));
            assert_eq!(r.state().players[0].mana_pool.total(), 0);
            assert!(treasures
                .iter()
                .all(|id| r.state().objects[id].zone == Zone::Battlefield));
            // The restored payment window exposes ActivateAbility, not the
            // consent-window-only ActivateManaSource action.
            let action = legal_actions(r.state()).into_iter().find(|action| matches!(action,
                GameAction::ActivateAbility { source_id, ability_index, .. }
                    if *source_id == treasures[0] && Some(*ability_index) == selection.ability_index
            )).expect("restored payment offers the same granted ability");
            r.act(action).unwrap();
        } else {
            r.act(GameAction::ActivateManaSource { selection }).unwrap();
        }
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ChooseManaColor { .. }
        ));
        assert!(r
            .act(GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Colorless),
                count: 1
            })
            .is_err());
        choose_color(&mut r, ManaType::Blue);
        if matches!(r.state().waiting_for, WaitingFor::ManaPayment { .. }) {
            r.act(GameAction::PassPriority).unwrap();
        }
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(r.state().stack.len(), 1);
        let hand_before = [
            r.state().players[0].hand.len(),
            r.state().players[1].hand.len(),
        ];
        r.pass_both_players();
        for (i, before) in hand_before.into_iter().enumerate() {
            assert_eq!(r.state().players[i].hand.len(), before + 2);
        }
        assert_eq!(r.state().objects[&skeins].zone, Zone::Graveyard);
        assert!(r
            .state()
            .objects
            .get(&treasures[0])
            .is_none_or(|o| o.zone != Zone::Battlefield));
        assert_eq!(r.state().objects[&treasures[1]].zone, Zone::Battlefield);
        assert_complete(&r, 0);
    }
}

#[test]
fn nyx_choice_dependent_count_uses_this_activation_color() {
    // CR 700.5 + CR 608.2d: devotion reads this activation's chosen color.
    for (color, expected) in [
        (ManaType::Green, 3),
        (ManaType::Blue, 1),
        (ManaType::Red, 0),
    ] {
        let mut s = board();
        let lotus = s.add_artifact_from_oracle(P0, "Nyx Lotus", NYX).id();
        s.add_creature_from_oracle(P0, "Leatherback Baloth", 4, 5, "")
            .with_mana_cost(parse_mtgjson_mana_cost("{G}{G}{G}"));
        s.add_creature_from_oracle(P0, "Merfolk of the Pearl Trident", 1, 1, "")
            .with_mana_cost(parse_mtgjson_mana_cost("{U}"));
        let mut r = s.build();
        r.state_mut()
            .objects
            .get_mut(&lotus)
            .unwrap()
            .chosen_attributes
            .push(ChosenAttribute::Color(ManaColor::Blue));
        let index = assert_any_one(&r, lotus);
        r.act(GameAction::ActivateAbility {
            source_id: lotus,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
        choose_color(&mut r, color);
        assert_eq!(r.state().players[0].mana_pool.count_color(color), expected);
        assert_eq!(
            r.state().objects[&lotus].chosen_color(),
            Some(ManaColor::Blue)
        );
        assert!(r.state().objects[&lotus].tapped);
        assert_complete(&r, expected);
    }
}

#[test]
fn manual_mana_ability_payment_keeps_selected_counted_source_output() {
    let mut s = board();
    let signet = s
        .add_artifact_from_oracle(P0, "Rakdos Signet", "{1}, {T}: Add {B}{R}.")
        .with_mana_cost(parse_mtgjson_mana_cost("{2}"))
        .id();
    let nykthos = s
        .add_land_from_oracle(P0, "Nykthos, Shrine to Nyx", NYKTHOS)
        .as_legendary()
        .id();
    s.add_creature_from_oracle(P0, "Leatherback Baloth", 4, 5, "")
        .with_mana_cost(parse_mtgjson_mana_cost("{G}{G}{G}"));
    let aura = s
        .add_enchantment_from_oracle(P0, "Fertile Ground", FERTILE_GROUND)
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
        .id();
    let funders: Vec<_> = (0..2)
        .map(|_| s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id())
        .collect();
    let mut r = s.build();
    engine::game::effects::attach::attach_to(r.state_mut(), aura, nykthos);
    evaluate_layers(r.state_mut());
    // CR 700.5: Baloth contributes three G symbols and Fertile Ground one.
    assert_eq!(
        engine::game::devotion::count_devotion(r.state(), P0, &[ManaColor::Green]),
        4
    );
    let index = r.state().objects[&signet]
        .abilities
        .iter()
        .position(engine::game::mana_abilities::is_mana_ability)
        .unwrap();
    r.act(GameAction::ActivateAbility {
        source_id: signet,
        ability_index: index,
        payment_mode: CastPaymentMode::Manual,
    })
    .unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ManaAbilityManaPayment { .. }
    ));
    assert!(r.state().players[0].mana_pool.is_empty());
    assert!(!r.state().objects[&signet].tapped);
    assert!(funders.iter().all(|id| !r.state().objects[id].tapped));

    let (_, _, grouped) = legal_actions_full(r.state());
    let action = grouped[&nykthos]
        .iter()
        .find(|action| matches!(action,
            GameAction::TapLandForMana { selection, .. }
            if selection.mana_type == ManaType::Green
                && selection.taps_for_mana.iter().any(|selected|
                    selected.source.object_id == aura
                        && selected.production_override
                            == engine::types::game_state::ProductionOverride::SingleColor(ManaType::Blue))))
        .expect("the inner activation offers independent Nykthos G and Aura U")
        .clone();
    let events = r.act(action).unwrap().events;
    // CR 601.2g-h + CR 605.4a: Wastes pays the inner activation before its
    // four G and the selected Aura U return to the outer manual payment.
    for source in &funders {
        assert_eq!(production_count(&events, *source, ManaType::Colorless), 1);
        assert!(r.state().objects[source].tapped);
    }
    assert_eq!(production_count(&events, nykthos, ManaType::Green), 4);
    assert_eq!(production_count(&events, aura, ManaType::Blue), 1);
    assert_eq!(production_count(&events, aura, ManaType::White), 0);
    let WaitingFor::ManaAbilityManaPayment {
        player,
        pending_mana_ability,
    } = &r.state().waiting_for
    else {
        panic!("the selected inner source must return to the manual outer window");
    };
    assert_eq!(*player, P0);
    assert_eq!(pending_mana_ability.source_id, signet);
    assert_eq!(pending_mana_ability.payment_mode, CastPaymentMode::Manual);
    assert!(!r.state().objects[&signet].tapped);
    assert_eq!(r.state().players[0].mana_pool.total(), 5);
    let aura_pip = r.state().players[0]
        .mana_pool
        .units()
        .find(|unit| unit.source_id == aura && unit.color == ManaType::Blue)
        .expect("pin the independently selected producer's actual unit")
        .pip_id;
    r.act(GameAction::SpendPoolMana { pip_id: aura_pip })
        .unwrap();
    r.act(GameAction::PassPriority).unwrap();
    // CR 118.3a + CR 601.2h: that U pays the Signet's generic cost; all four
    // Nykthos units remain, alongside the Signet's own B/R production.
    assert!(r.state().objects[&signet].tapped);
    assert!(r.state().objects[&nykthos].tapped);
    assert_eq!(
        r.state().players[0].mana_pool.count_color(ManaType::Green),
        4
    );
    assert_eq!(
        r.state().players[0].mana_pool.count_color(ManaType::Blue),
        0
    );
    assert_eq!(
        r.state().players[0].mana_pool.count_color(ManaType::Black),
        1
    );
    assert_eq!(r.state().players[0].mana_pool.count_color(ManaType::Red), 1);
    assert!(!r.state().players[0]
        .mana_pool
        .units()
        .any(|unit| unit.pip_id == aura_pip));
    assert_complete(&r, 6);
}

const LIVE_GUIDANCE: &str = "Enchant land\nWhenever enchanted land is tapped for mana, its controller adds an additional {G} for each Elf on the battlefield.";
const LIVE_NEXUS: &str = "Creatures you control are every creature type. The same is true for creature spells you control and creature cards you own that aren't on the battlefield.\n{3}, {T}: Create a 2/2 blue Shapeshifter creature token with changeling. (It is every creature type.)";
const LIVE_FINDBROKER: &str =
    "When this creature enters, return target permanent card from your graveyard to your hand.";
const LIVE_GATE: &str = "This land enters tapped.\n{T}: Add {G} or {U}.";
const LIVE_BLOOM: &str =
    "Whenever a Forest is tapped for mana, its controller adds an additional {G}.";
const LIVE_TORQUE: &str = "{T}: Add {C}.\n{T}: Target nonland permanent becomes an artifact in addition to its other types until end of turn.";
const LIVE_IRONWORKS: &str = "Sacrifice an artifact: Add {C}{C}.";

#[derive(Clone, Copy)]
struct LiveGuidanceSources {
    land: ObjectId,
    aura: ObjectId,
    nexus: ObjectId,
    thrull: ObjectId,
    spare: ObjectId,
    opponent: ObjectId,
}

fn live_guidance_sources(
    s: &mut GameScenario,
    land: ObjectId,
    aura_controller: engine::types::player::PlayerId,
    aura_name: &str,
    aura_text: &str,
    aura_cost: &str,
) -> LiveGuidanceSources {
    let aura = s
        .add_enchantment_from_oracle(aura_controller, aura_name, aura_text)
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(parse_mtgjson_mana_cost(aura_cost))
        .id();
    let nexus = s
        .add_artifact_from_oracle(P0, "Maskwood Nexus", LIVE_NEXUS)
        .with_mana_cost(parse_mtgjson_mana_cost("{4}"))
        .id();
    let thrull = s
        .add_creature_from_oracle(P0, "Basal Thrull", 1, 2, BASAL_THRULL)
        .with_subtypes(vec!["Thrull"])
        .with_mana_cost(parse_mtgjson_mana_cost("{B}{B}"))
        .id();
    let spare = s
        .add_land_from_oracle(P0, "Forest", "({T}: Add {G}.)")
        .with_subtypes(vec!["Forest"])
        .id();
    let opponent = s
        .add_land_from_oracle(P1, "Forest", "({T}: Add {G}.)")
        .with_subtypes(vec!["Forest"])
        .id();
    LiveGuidanceSources {
        land,
        aura,
        nexus,
        thrull,
        spare,
        opponent,
    }
}

fn live_guidance_finish(s: GameScenario, ids: LiveGuidanceSources) -> GameRunner {
    let mut r = s.build();
    let basics: Vec<_> = r
        .state()
        .objects
        .values()
        .filter(|object| {
            object
                .card_types
                .subtypes
                .iter()
                .any(|subtype| matches!(subtype.as_str(), "Forest" | "Mountain"))
        })
        .map(|object| object.id)
        .collect();
    for basic in basics {
        finish_snow_forest(&mut r, basic);
    }
    // CR 205.3m + CR 613.1d: supply the deck-loading catalog before Nexus's
    // continuous type effect. Nexus is the printed Artifact, never another Elf.
    r.state_mut().all_creature_types = ["Elf", "Thrull", "Shaman", "Shapeshifter"]
        .into_iter()
        .map(str::to_string)
        .collect();
    // These are established permanents; Guildgate's enters-tapped event is past.
    r.state_mut().objects.get_mut(&ids.land).unwrap().tapped = false;
    engine::game::effects::attach::attach_to(r.state_mut(), ids.aura, ids.land);
    evaluate_layers(r.state_mut());
    assert_eq!(r.state().phase, Phase::PreCombatMain);
    assert_eq!(r.state().active_player, P0);
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == P0));
    assert!(r.state().stack.is_empty());
    assert!(r.state().players.iter().all(|p| p.mana_pool.is_empty()));
    for id in [ids.land, ids.thrull, ids.spare, ids.opponent] {
        assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
        assert!(!r.state().objects[&id].tapped);
    }
    assert!(!r.state().objects[&ids.thrull].summoning_sick);
    assert_eq!(
        r.state().objects[&ids.nexus].card_types.core_types,
        vec![engine::types::card_type::CoreType::Artifact]
    );
    assert!(r.state().objects[&ids.thrull]
        .card_types
        .subtypes
        .iter()
        .any(|i| i == "Elf"));
    assert_eq!(
        r.state()
            .objects
            .values()
            .filter(|o| o.zone == Zone::Battlefield
                && o.card_types
                    .core_types
                    .contains(&engine::types::card_type::CoreType::Creature))
            .map(|o| o.id)
            .collect::<Vec<_>>(),
        vec![ids.thrull]
    );
    assert_eq!(
        r.state()
            .objects
            .values()
            .filter(|o| o.zone == Zone::Battlefield
                && o.card_types.subtypes.iter().any(|i: &String| i == "Elf"))
            .count(),
        1
    );
    assert!(!r.state().objects[&ids.nexus].static_definitions.is_empty());
    for id in [ids.land, ids.nexus, ids.thrull] {
        assert!(r.state().objects[&id]
            .abilities
            .iter()
            .all(|a| !matches!(&*a.effect, Effect::Unimplemented { .. })));
    }
    assert_eq!(r.state().objects[&ids.aura].trigger_definitions.len(), 1);
    let trigger = &r.state().objects[&ids.aura].trigger_definitions[0].definition;
    assert!(matches!(
        trigger.execute.as_deref().map(|a| &*a.effect),
        Some(Effect::Mana { .. })
    ));
    assert_eq!(
        trigger.valid_target, None,
        "the passive tap condition imposes no Aura-controller restriction"
    );
    assert_eq!(
        trigger.execute.as_ref().unwrap().player_scope,
        Some(engine::types::ability::PlayerFilter::TriggeringPlayer)
    );
    let rows = activatable_land_mana_options(r.state(), ids.land, P0);
    assert!(rows.iter().any(|row| row.mana_type == ManaType::Green
        && row.taps_for_mana_overrides.len() == 1
        && row.taps_for_mana_overrides[0].0.source
            == engine::types::identifiers::ObjectIncarnationRef::from_object(
                &r.state().objects[&ids.aura]
            )
        && row.taps_for_mana_overrides[0].0.occurrence
            == r.state().objects[&ids.aura].trigger_definitions[0].occurrence
        && row.taps_for_mana_overrides[0].1
            == engine::types::game_state::ProductionOverride::SingleColor(ManaType::Green)));
    assert!(activatable_mana_options(r.state(), ids.thrull, P0)
        .iter()
        .any(|row| row.atomic_combination.as_deref() == Some(&[ManaType::Black, ManaType::Black])));
    r
}

fn live_guidance_findbroker_board(
    aura_controller: engine::types::player::PlayerId,
) -> (GameRunner, LiveGuidanceSources, ObjectId) {
    let mut s = board();
    let land = s
        .add_land_from_oracle(P0, "Simic Guildgate", LIVE_GATE)
        .with_subtypes(vec!["Gate"])
        .id();
    let ids = live_guidance_sources(
        &mut s,
        land,
        aura_controller,
        "Elvish Guidance",
        LIVE_GUIDANCE,
        "{2}{G}",
    );
    let findbroker = s
        .add_creature_to_hand_from_oracle(P0, "Golgari Findbroker", 3, 4, LIVE_FINDBROKER)
        .with_subtypes(vec!["Elf", "Shaman"])
        .with_mana_cost(parse_mtgjson_mana_cost("{B}{B}{G}{G}"))
        .id();
    let r = live_guidance_finish(s, ids);
    assert!(activatable_land_mana_options(r.state(), land, P0)
        .iter()
        .any(|row| row.mana_type == ManaType::Blue && !row.taps_for_mana_overrides.is_empty()));
    assert!(matches!(
        r.state().objects[&findbroker].trigger_definitions[0]
            .definition
            .execute
            .as_deref()
            .map(|a| &*a.effect),
        Some(Effect::ChangeZone { .. })
    ));
    (r, ids, findbroker)
}

fn live_guidance_gate_action(r: &GameRunner, ids: LiveGuidanceSources) -> GameAction {
    let (_, _, grouped) = legal_actions_full(r.state());
    let action = grouped[&ids.land].iter().find(|action| matches!(action,
        GameAction::TapLandForMana { selection, .. }
        if selection.mana_type == ManaType::Green && selection.taps_for_mana.len() == 1
            && selection.taps_for_mana[0].source
                == engine::types::identifiers::ObjectIncarnationRef::from_object(&r.state().objects[&ids.aura])
            && selection.taps_for_mana[0].production_override
                == engine::types::game_state::ProductionOverride::SingleColor(ManaType::Green)))
        .expect("the engine offers concrete Gate G with the exact live Guidance occurrence").clone();
    let GameAction::TapLandForMana { selection, .. } = &action else {
        unreachable!()
    };
    let rows = activatable_land_mana_options(r.state(), ids.land, P0);
    assert!(
        rows.iter()
            .filter_map(|row| row.semantic_selection(r.state()))
            .any(|live| live == *selection),
        "the complete occurrence/output selection is engine-authored"
    );
    action
}

fn assert_live_paid_four(
    state: &engine::types::game_state::GameState,
    events: &[engine::types::events::GameEvent],
    spell: ObjectId,
) {
    // CR 601.2h + CR 601.2i: require committed complete payment, not only a
    // successful action return or a preparatory projected affordability result.
    assert_eq!(state.objects[&spell].zone, Zone::Stack);
    assert_eq!(state.objects[&spell].mana_spent_to_cast_amount, 4);
    assert_eq!(state.objects[&spell].mana_spent_source_snapshots.len(), 4);
    assert_eq!(state.stack.len(), 1);
    assert!(matches!(
        &state.stack[0].kind,
        engine::types::game_state::StackEntryKind::Spell { .. }
    ));
    assert_eq!(state.stack[0].source_id, spell);
    assert!(matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0));
    assert!(state.pending_cast.is_none());
    assert!(!state.waiting_for.is_mana_ability_continuation());
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event,
        engine::types::events::GameEvent::SpellCast { object_id, controller, .. }
            if *object_id == spell && *controller == P0))
            .count(),
        1
    );
    assert!(state.players.iter().all(|p| p.mana_pool.is_empty()));
}

fn assert_live_findbroker_sources(
    state: &engine::types::game_state::GameState,
    events: &[engine::types::events::GameEvent],
    ids: LiveGuidanceSources,
    findbroker: ObjectId,
) {
    // CR 106.3 + CR 608.2h: the Aura's actual amount is live at its own
    // resolution. Either legal activation chronology must fund printed BBGG.
    assert_eq!(production_count(events, ids.thrull, ManaType::Black), 2);
    assert_eq!(production_count(events, ids.land, ManaType::Green), 1);
    let guidance = production_count(events, ids.aura, ManaType::Green);
    let forest = production_count(events, ids.spare, ManaType::Green);
    assert!(matches!((guidance, forest), (0, 1) | (1, 0)));
    assert!(state.objects[&ids.land].tapped);
    assert_eq!(state.objects[&ids.spare].tapped, forest == 1);
    for source in [ids.thrull, ids.land] {
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event,
            engine::types::events::GameEvent::AbilityActivated { source_id, .. }
                if *source_id == source))
                .count(),
            1
        );
    }
    for (source, amount) in [
        (ids.thrull, 2),
        (ids.land, 1),
        (ids.aura, guidance),
        (ids.spare, forest),
    ] {
        assert_eq!(
            state.objects[&findbroker]
                .mana_spent_source_snapshots
                .iter()
                .filter(|snapshot| snapshot.source_id == source)
                .count(),
            amount
        );
    }
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, engine::types::events::GameEvent::ManaAdded { .. }))
            .count(),
        4
    );
    assert!(!events.iter().any(|event| matches!(event,
        engine::types::events::GameEvent::ManaAdded { player_id, source_id, .. }
            if *player_id == P1 || *source_id == ids.opponent)));
    assert!(!state.objects[&ids.opponent].tapped);
    assert!(state.players.iter().all(|p| p.mana_pool.is_empty()));
}

/// CR 605.4a + CR 608.2h: sacrificed Thrull stops contributing an Elf to
/// Guidance even though the selected Guildgate's own one-unit yield is fixed.
#[test]
fn live_guidance_auto_findbroker_uses_settled_output() {
    for aura_controller in [P0, P1] {
        let (mut r, ids, findbroker) = live_guidance_findbroker_board(aura_controller);
        let paid = r
            .cast(findbroker)
            .payment_mode(CastPaymentMode::Auto)
            .target_object(ids.thrull)
            .commit();
        assert_live_paid_four(paid.state(), paid.events(), findbroker);
        assert_eq!(paid.state().objects[&ids.thrull].zone, Zone::Graveyard);
        assert_live_findbroker_sources(paid.state(), paid.events(), ids, findbroker);
        let outcome = paid.resolve();
        // CR 701.21a + CR 400.7: the commit proves the sacrifice; the later
        // printed ETB returns that permanent card without retroactive mana.
        outcome.assert_zone(&[findbroker], Zone::Battlefield);
        outcome.assert_zone(&[ids.thrull], Zone::Hand);
        assert_live_findbroker_sources(outcome.state(), outcome.events(), ids, findbroker);
        assert_complete(&r, 0);
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == P0));
    }
}

/// CR 601.2g + CR 605.4a: an engine-authored concrete selection settles
/// base G and Guidance G before returning to the same public payment window.
#[test]
fn live_guidance_gate_first_and_manual_window_keep_real_mana() {
    let (mut r, ids, findbroker) = live_guidance_findbroker_board(P0);
    let mut events = r.act(live_guidance_gate_action(&r, ids)).unwrap().events;
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == P0));
    assert!(!matches!(
        r.state().waiting_for,
        WaitingFor::ChooseManaColor { .. }
    ));
    assert_eq!(production_count(&events, ids.land, ManaType::Green), 1);
    assert_eq!(production_count(&events, ids.aura, ManaType::Green), 1);
    assert_eq!(
        r.state().players[0].mana_pool.count_color(ManaType::Green),
        2
    );
    assert_eq!(r.state().objects[&ids.thrull].zone, Zone::Battlefield);
    assert!(!r.state().objects[&ids.thrull].tapped);
    assert!(!r.state().objects[&ids.spare].tapped);
    let paid = r.cast(findbroker).target_object(ids.thrull).commit();
    let cast_event_count = paid.events().len();
    events.extend_from_slice(paid.events());
    assert_live_paid_four(paid.state(), &events, findbroker);
    assert_live_findbroker_sources(paid.state(), &events, ids, findbroker);
    let outcome = paid.resolve();
    outcome.assert_zone(&[findbroker], Zone::Battlefield);
    outcome.assert_zone(&[ids.thrull], Zone::Hand);
    events.extend_from_slice(&outcome.events()[cast_event_count..]);
    assert_live_findbroker_sources(outcome.state(), &events, ids, findbroker);
    assert!(!r.state().objects[&ids.spare].tapped);
    assert_complete(&r, 0);

    let (mut r, ids, findbroker) = live_guidance_findbroker_board(P0);
    let card_id = r.state().objects[&findbroker].card_id;
    let mut events = r
        .act(GameAction::CastSpell {
            object_id: findbroker,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .unwrap()
        .events;
    assert!(
        matches!(r.state().waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0)
    );
    let pending = r.state().pending_cast.as_ref().unwrap();
    assert_eq!(pending.object_id, findbroker);
    assert_eq!(pending.cost, parse_mtgjson_mana_cost("{B}{B}{G}{G}"));
    assert_eq!(pending.payment_mode, CastPaymentMode::Manual);
    events.extend(r.act(live_guidance_gate_action(&r, ids)).unwrap().events);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0)
    );
    assert!(!matches!(
        r.state().waiting_for,
        WaitingFor::ChooseManaColor { .. }
    ));
    assert_eq!(
        r.state().players[0].mana_pool.count_color(ManaType::Green),
        2
    );
    assert_eq!(production_count(&events, ids.aura, ManaType::Green), 1);
    events.extend(r.act(GameAction::PassPriority).unwrap().events);
    assert_live_paid_four(r.state(), &events, findbroker);
    assert_live_findbroker_sources(r.state(), &events, ids, findbroker);
}

/// CR 601.2g + CR 701.21a: excluded sacrifices remain a deliberate public
/// choice after the nonsacrificial coupled source completes and replans.
#[test]
fn live_guidance_sacrificial_exclusion_keeps_consent() {
    for back_first in [false, true] {
        let (mut r, ids, findbroker) = live_guidance_findbroker_board(P0);
        let card_id = r.state().objects[&findbroker].card_id;
        let mut events = r
            .act(GameAction::CastSpell {
                object_id: findbroker,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::AutoExceptSacrificialMana,
            })
            .unwrap()
            .events;
        let WaitingFor::ManaSourceSelection {
            player, options, ..
        } = &r.state().waiting_for
        else {
            panic!("Thrull's sacrifice requires consent");
        };
        assert_eq!(*player, P0);
        let selection = options
            .iter()
            .find(|selection| {
                selection.source.object_id == ids.thrull
                    && selection.atomic_combination.as_deref()
                        == Some(&[ManaType::Black, ManaType::Black])
            })
            .expect("the engine offers Thrull's complete BB capability")
            .clone();
        let pending = r.state().pending_cast.as_ref().unwrap();
        assert_eq!(pending.object_id, findbroker);
        assert_eq!(pending.cost, parse_mtgjson_mana_cost("{B}{B}{G}{G}"));
        assert_eq!(
            pending.payment_mode,
            CastPaymentMode::AutoExceptSacrificialMana
        );
        assert_eq!(production_count(&events, ids.aura, ManaType::Green), 1);
        assert_eq!(
            r.state().players[0].mana_pool.count_color(ManaType::Green),
            2
        );
        assert_eq!(r.state().objects[&ids.thrull].zone, Zone::Battlefield);
        assert!(!r.state().objects[&ids.thrull].tapped);
        assert!(!r.state().objects[&ids.spare].tapped);
        assert!(!r.state().objects[&ids.opponent].tapped);
        if back_first {
            let pool = r.state().players[0].mana_pool.clone();
            let pending = r.state().pending_cast.clone();
            r.act(GameAction::BackToManaPayment).unwrap();
            assert!(
                matches!(r.state().waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0)
            );
            assert_eq!(r.state().players[0].mana_pool, pool);
            assert_eq!(r.state().pending_cast, pending);
            assert_eq!(r.state().objects[&ids.thrull].zone, Zone::Battlefield);
            assert!(!r.state().objects[&ids.thrull].tapped);
            r.act(GameAction::CancelCast).unwrap();
            assert_eq!(r.state().objects[&findbroker].zone, Zone::Hand);
            assert!(r.state().pending_cast.is_none());
            assert_complete(&r, 2);
        } else {
            events.extend(
                r.act(GameAction::ActivateManaSource { selection })
                    .unwrap()
                    .events,
            );
            assert_eq!(production_count(&events, ids.thrull, ManaType::Black), 2);
            assert_eq!(r.state().objects[&ids.thrull].zone, Zone::Graveyard);
            assert!(
                matches!(r.state().waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0)
            );
            events.extend(r.act(GameAction::PassPriority).unwrap().events);
            assert_live_paid_four(r.state(), &events, findbroker);
            assert_live_findbroker_sources(r.state(), &events, ids, findbroker);
        }
    }
}

/// CR 305.6 + CR 605.4a: normally layered Forests have indexed intrinsic
/// mana abilities, whose separate fixed or live triggered tail settles first.
#[test]
fn live_guidance_basic_land_and_fixed_tails_settle_before_residual() {
    for (aura_name, aura_text, aura_cost) in [
        ("Elvish Guidance", LIVE_GUIDANCE, "{2}{G}"),
        ("Wild Growth", WILD_GROWTH, "{G}"),
    ] {
        let mut s = board();
        let land = s
            .add_land_from_oracle(P0, "Forest", "({T}: Add {G}.)")
            .with_subtypes(vec!["Forest"])
            .id();
        let ids = live_guidance_sources(&mut s, land, P0, aura_name, aura_text, aura_cost);
        let mountains: Vec<_> = (0..2)
            .map(|_| {
                s.add_land_from_oracle(P0, "Mountain", "({T}: Add {R}.)")
                    .with_subtypes(vec!["Mountain"])
                    .id()
            })
            .collect();
        let harmonize = spell(&mut s, "Harmonize", false, "Draw three cards.", "{2}{G}{G}");
        let mut r = live_guidance_finish(s, ids);
        let paid = r
            .cast(harmonize)
            .payment_mode(CastPaymentMode::Auto)
            .commit();
        assert_live_paid_four(paid.state(), paid.events(), harmonize);
        assert_eq!(production_count(paid.events(), land, ManaType::Green), 1);
        assert_eq!(
            production_count(paid.events(), ids.aura, ManaType::Green),
            1
        );
        assert_eq!(
            production_count(paid.events(), ids.thrull, ManaType::Black),
            0
        );
        assert_eq!(paid.state().objects[&ids.thrull].zone, Zone::Battlefield);
        let ordinary = [mountains[0], mountains[1], ids.spare];
        assert_eq!(
            ordinary
                .iter()
                .filter(|id| paid.state().objects[id].tapped)
                .count(),
            2
        );
        assert_eq!(
            paid.events()
                .iter()
                .filter(|event| matches!(event,
            engine::types::events::GameEvent::AbilityActivated { source_id, .. }
                if ordinary.contains(source_id)))
                .count(),
            2
        );
        for source in [land, ids.aura] {
            assert_eq!(
                paid.state().objects[&harmonize]
                    .mana_spent_source_snapshots
                    .iter()
                    .filter(|snapshot| snapshot.source_id == source)
                    .count(),
                1
            );
        }
        assert!(!paid.state().objects[&ids.opponent].tapped);
        let outcome = paid.resolve();
        outcome.assert_hand_drawn(P0, 3);
        outcome.assert_zone(&[harmonize], Zone::Graveyard);
        assert_eq!(
            production_count(outcome.events(), ids.aura, ManaType::Green),
            1
        );
        assert_eq!(
            ordinary
                .iter()
                .filter(|id| outcome.state().objects[id].tapped)
                .count(),
            2
        );
        assert_eq!(outcome.state().objects[&ids.thrull].zone, Zone::Battlefield);
        assert!(!outcome.state().objects[&ids.opponent].tapped);
        assert_complete(&r, 0);
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == P0));
    }
}

/// CR 106.12a + CR 605.4a: the same Bloom occurrence supplies one G for
/// each completed Forest tap; settling one tap cannot suppress the next.
#[test]
fn live_guidance_shared_vernal_bloom_settles_once_per_completed_forest() {
    let mut s = board();
    let bloom = s
        .add_enchantment_from_oracle(P0, "Vernal Bloom", LIVE_BLOOM)
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{G}"))
        .id();
    let forests: Vec<_> = (0..3)
        .map(|_| {
            s.add_land_from_oracle(P0, "Forest", "({T}: Add {G}.)")
                .with_subtypes(vec!["Forest"])
                .id()
        })
        .collect();
    let opponent = s
        .add_land_from_oracle(P1, "Forest", "({T}: Add {G}.)")
        .with_subtypes(vec!["Forest"])
        .id();
    let harmonize = spell(&mut s, "Harmonize", false, "Draw three cards.", "{2}{G}{G}");
    let mut r = s.build();
    for forest in forests.iter().chain(std::iter::once(&opponent)) {
        finish_snow_forest(&mut r, *forest);
    }
    evaluate_layers(r.state_mut());
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == P0));
    assert!(r.state().stack.is_empty());
    assert!(r.state().players.iter().all(|p| p.mana_pool.is_empty()));
    let mut selected = Vec::new();
    for forest in &forests {
        assert!(!r.state().objects[forest].tapped);
        let rows = activatable_land_mana_options(r.state(), *forest, P0);
        let row = rows
            .iter()
            .find(|row| row.mana_type == ManaType::Green && row.taps_for_mana_overrides.len() == 1)
            .expect("each real Forest carries Bloom");
        let (definition, output) = &row.taps_for_mana_overrides[0];
        assert_eq!(
            definition.source,
            engine::types::identifiers::ObjectIncarnationRef::from_object(
                &r.state().objects[&bloom]
            )
        );
        assert_eq!(
            definition.occurrence,
            r.state().objects[&bloom].trigger_definitions[0].occurrence
        );
        assert_eq!(
            *output,
            engine::types::game_state::ProductionOverride::SingleColor(ManaType::Green)
        );
        selected.push(definition.clone());
    }
    assert!(selected.windows(2).all(|pair| pair[0] == pair[1]));
    assert!(matches!(
        r.state().objects[&bloom].trigger_definitions[0]
            .definition
            .execute
            .as_deref()
            .map(|a| &*a.effect),
        Some(Effect::Mana { .. })
    ));
    let paid = r
        .cast(harmonize)
        .payment_mode(CastPaymentMode::Auto)
        .commit();
    assert_live_paid_four(paid.state(), paid.events(), harmonize);
    let taps: Vec<_> = paid
        .events()
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            engine::types::events::GameEvent::AbilityActivated { source_id, .. }
                if forests.contains(source_id) =>
            {
                Some((index, *source_id))
            }
            _ => None,
        })
        .collect();
    assert_eq!(taps.len(), 2);
    assert_ne!(taps[0].1, taps[1].1);
    for (position, (start, forest)) in taps.iter().enumerate() {
        let end = taps
            .get(position + 1)
            .map_or(paid.events().len(), |tap| tap.0);
        let segment = &paid.events()[*start..end];
        assert_eq!(production_count(segment, *forest, ManaType::Green), 1);
        assert_eq!(production_count(segment, bloom, ManaType::Green), 1);
        assert_eq!(
            segment
                .iter()
                .filter(|event| matches!(event,
            engine::types::events::GameEvent::TappedForMana { source_id, produced, .. }
                if *source_id == *forest && *produced == [ManaType::Green]))
                .count(),
            1
        );
        assert_eq!(
            paid.state().objects[&harmonize]
                .mana_spent_source_snapshots
                .iter()
                .filter(|snapshot| snapshot.source_id == *forest)
                .count(),
            1
        );
    }
    assert_eq!(production_count(paid.events(), bloom, ManaType::Green), 2);
    assert_eq!(
        paid.state().objects[&harmonize]
            .mana_spent_source_snapshots
            .iter()
            .filter(|snapshot| snapshot.source_id == bloom)
            .count(),
        2
    );
    assert_eq!(
        forests
            .iter()
            .filter(|forest| !paid.state().objects[forest].tapped)
            .count(),
        1
    );
    assert!(!paid.state().objects[&opponent].tapped);
    assert!(!paid.events().iter().any(|event| matches!(event,
        engine::types::events::GameEvent::ManaAdded { player_id, source_id, .. }
            if *player_id == P1 || *source_id == opponent)));
    let outcome = paid.resolve();
    outcome.assert_hand_drawn(P0, 3);
    outcome.assert_zone(&[harmonize], Zone::Graveyard);
    assert_eq!(
        production_count(outcome.events(), bloom, ManaType::Green),
        2
    );
    assert_eq!(
        outcome
            .events()
            .iter()
            .filter(|event| matches!(event,
        engine::types::events::GameEvent::AbilityActivated { source_id, .. }
            if forests.contains(source_id)))
            .count(),
        2
    );
    assert_eq!(
        forests
            .iter()
            .filter(|forest| !outcome.state().objects[forest].tapped)
            .count(),
        1
    );
    assert!(!outcome.state().objects[&opponent].tapped);
    assert!(outcome.state().players[1].mana_pool.is_empty());
    assert_complete(&r, 0);
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == P0));
}

/// CR 400.7 + CR 701.21a: a removed selected producer cannot be rebound;
/// the fresh residual uses only KCI's actual CC and live land capabilities.
#[test]
fn live_guidance_removed_producer_selection_is_not_rebound() {
    let mut s = board();
    let land = s
        .add_land_from_oracle(P0, "Simic Guildgate", LIVE_GATE)
        .with_subtypes(vec!["Gate"])
        .id();
    let ids = live_guidance_sources(&mut s, land, P0, "Elvish Guidance", LIVE_GUIDANCE, "{2}{G}");
    let ironworks = s
        .add_artifact_from_oracle(P0, "Krark-Clan Ironworks", LIVE_IRONWORKS)
        .with_mana_cost(parse_mtgjson_mana_cost("{4}"))
        .id();
    let torque = s
        .add_artifact_from_oracle(P0, "Liquimetal Torque", LIVE_TORQUE)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}"))
        .id();
    let harmonize = spell(&mut s, "Harmonize", false, "Draw three cards.", "{2}{G}{G}");
    let mut r = live_guidance_finish(s, ids);
    let torque_index = r.state().objects[&torque]
        .abilities
        .iter()
        .position(|ability| !engine::game::mana_abilities::is_mana_ability(ability))
        .unwrap();
    let changed = r
        .activate(torque, torque_index)
        .target_object(ids.aura)
        .resolve();
    assert!(changed.state().objects[&ids.aura]
        .card_types
        .core_types
        .contains(&engine::types::card_type::CoreType::Artifact));
    assert!(r.state().objects[&torque].tapped);
    assert_complete(&r, 0);
    let stale = live_guidance_gate_action(&r, ids);
    let card_id = r.state().objects[&harmonize].card_id;
    let mut events = r
        .act(GameAction::CastSpell {
            object_id: harmonize,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .unwrap()
        .events;
    assert!(
        matches!(r.state().waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0)
    );
    assert_eq!(
        r.state().pending_cast.as_ref().unwrap().cost,
        parse_mtgjson_mana_cost("{2}{G}{G}")
    );
    assert_eq!(
        r.state().pending_cast.as_ref().unwrap().payment_mode,
        CastPaymentMode::Manual
    );
    let ironworks_index = r.state().objects[&ironworks]
        .abilities
        .iter()
        .position(engine::game::mana_abilities::is_mana_ability)
        .unwrap();
    let action = legal_actions(r.state())
        .into_iter()
        .find(|action| {
            matches!(action,
        GameAction::ActivateAbility { source_id, ability_index, .. }
            if *source_id == ironworks && *ability_index == ironworks_index)
        })
        .expect("the manual mana window offers KCI's real player-choice ability");
    events.extend(r.act(action).unwrap().events);
    let WaitingFor::PayCost {
        player,
        kind,
        choices,
        count,
        resume,
        ..
    } = &r.state().waiting_for
    else {
        panic!("KCI must request its actual artifact sacrifice");
    };
    assert_eq!(*player, P0);
    assert_eq!(*kind, PayCostKind::Sacrifice);
    assert_eq!(*count, 1);
    assert!(choices.contains(&ids.aura));
    let engine::types::game_state::CostResume::ManaAbility { mana_ability } = resume else {
        panic!("the sacrifice must belong to the in-flight KCI activation");
    };
    assert_eq!(mana_ability.source_id, ironworks);
    events.extend(
        r.act(GameAction::SelectCards {
            cards: vec![ids.aura],
        })
        .unwrap()
        .events,
    );
    assert_eq!(r.state().objects[&ids.aura].zone, Zone::Graveyard);
    assert_eq!(production_count(&events, ironworks, ManaType::Colorless), 2);
    assert_eq!(production_count(&events, ids.aura, ManaType::Green), 0);
    assert_eq!(
        r.state().players[0]
            .mana_pool
            .count_color(ManaType::Colorless),
        2
    );
    assert!(
        matches!(r.state().waiting_for, WaitingFor::ManaPayment { player, .. } if player == P0)
    );
    let pool = r.state().players[0].mana_pool.clone();
    let pending = r.state().pending_cast.clone();
    let aura_incarnation = engine::types::identifiers::ObjectIncarnationRef::from_object(
        &r.state().objects[&ids.aura],
    );
    let error = r.act(stale.clone()).unwrap_err();
    assert!(
        matches!(error, engine::game::engine::EngineError::ActionNotAllowed(ref message)
        if message == "Mana source selection is stale or no longer legal")
    );
    assert_eq!(r.state().players[0].mana_pool, pool);
    assert_eq!(r.state().pending_cast, pending);
    assert!(!r.state().objects[&land].tapped);
    assert_eq!(
        engine::types::identifiers::ObjectIncarnationRef::from_object(
            &r.state().objects[&ids.aura]
        ),
        aura_incarnation
    );
    let (_, _, grouped) = legal_actions_full(r.state());
    let fresh = grouped[&land]
        .iter()
        .find(|action| {
            matches!(action,
        GameAction::TapLandForMana { selection, .. }
            if selection.mana_type == ManaType::Green && selection.taps_for_mana.is_empty())
        })
        .expect("the fresh Gate capability excludes the departed Aura");
    assert_ne!(*fresh, stale);
    events.extend(r.act(GameAction::PassPriority).unwrap().events);
    assert_live_paid_four(r.state(), &events, harmonize);
    for source in [land, ids.spare] {
        assert_eq!(production_count(&events, source, ManaType::Green), 1);
        assert!(r.state().objects[&source].tapped);
        assert_eq!(
            r.state().objects[&harmonize]
                .mana_spent_source_snapshots
                .iter()
                .filter(|snapshot| snapshot.source_id == source)
                .count(),
            1
        );
    }
    assert_eq!(
        r.state().objects[&harmonize]
            .mana_spent_source_snapshots
            .iter()
            .filter(|snapshot| snapshot.source_id == ironworks)
            .count(),
        2
    );
    assert_eq!(r.state().objects[&ids.thrull].zone, Zone::Battlefield);
    assert_eq!(production_count(&events, ids.thrull, ManaType::Black), 0);
    let hand_before = r.state().players[0].hand.len();
    for _ in 0..8 {
        if r.state().stack.is_empty() {
            break;
        }
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        events.extend(r.act(GameAction::PassPriority).unwrap().events);
    }
    assert_eq!(r.state().players[0].hand.len() - hand_before, 3);
    assert_eq!(r.state().objects[&harmonize].zone, Zone::Graveyard);
    assert_eq!(production_count(&events, ironworks, ManaType::Colorless), 2);
    assert_eq!(production_count(&events, ids.aura, ManaType::Green), 0);
    assert!(!events.iter().any(|event| matches!(event,
        engine::types::events::GameEvent::ManaAdded { player_id, source_id, .. }
            if *player_id == P1 || *source_id == ids.opponent)));
    assert!(!r.state().objects[&ids.opponent].tapped);
    assert!(r.state().players[1].mana_pool.is_empty());
    assert_complete(&r, 0);
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == P0));
}

const AMBER: &str =
    "{T}: Add one mana of any color among legendary creatures and planeswalkers you control.";
const ORCHARD: &str =
    "{T}: Add one mana of any color that a land an opponent controls could produce.";
const SIGNET: &str = "{T}: Add one mana of any color in your commander's color identity.";
const POOL: &str = "{T}: Add one mana of any type that a land you control could produce.";
const TRAXOS: &str = "Trample\nTraxos enters tapped and doesn't untap during your untap step.\nWhenever you cast a historic spell, untap Traxos. (Artifacts, legendaries, and Sagas are historic.)";

fn color_set_source(s: &mut GameScenario, name: &str) -> ObjectId {
    match name {
        "Mox Amber" => s
            .add_artifact_from_oracle(P0, name, AMBER)
            .as_legendary()
            .with_mana_cost(parse_mtgjson_mana_cost("{0}"))
            .id(),
        "Exotic Orchard" => s.add_land_from_oracle(P0, name, ORCHARD).id(),
        "Arcane Signet" => s
            .add_artifact_from_oracle(P0, name, SIGNET)
            .with_mana_cost(parse_mtgjson_mana_cost("{2}"))
            .id(),
        "Reflecting Pool" => s.add_land_from_oracle(P0, name, POOL).id(),
        _ => unreachable!(),
    }
}

fn add_colorless_commander(s: &mut GameScenario) {
    let commander = s
        .add_creature_from_oracle(P0, "Traxos, Scourge of Kroog", 7, 7, TRAXOS)
        .as_artifact_creature()
        .as_legendary()
        .with_subtypes(vec!["Dragon", "Construct"])
        .with_mana_cost(parse_mtgjson_mana_cost("{4}"))
        .id();
    s.with_commander(commander);
}

// This reach guard deliberately does not inspect the repaired canonical selector:
// raw activation preservation must be independently selectable on old production.
fn offered_raw_color_set_action(r: &GameRunner, source: ObjectId) -> GameAction {
    assert_eq!(r.state().objects[&source].zone, Zone::Battlefield);
    assert_eq!(r.state().objects[&source].controller, P0);
    assert!(!r.state().objects[&source].tapped);
    assert!(matches!(
        &*r.state().objects[&source].abilities[0].effect,
        Effect::Mana { .. }
    ));
    let (_, _, grouped) = legal_actions_full(r.state());
    grouped
        .get(&source)
        .into_iter()
        .flatten()
        .find(|action| {
            matches!(action,
        GameAction::ActivateAbility { source_id, ability_index: 0, .. } if *source_id == source)
        })
        .expect("the ready printed source offers its real raw activation")
        .clone()
}

fn assert_zero_color_set_activation(r: &mut GameRunner, source: ObjectId, action: GameAction) {
    let events = r.act(action).unwrap().events;
    assert!(r.state().objects[&source].tapped);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event,
        engine::types::events::GameEvent::AbilityActivated { source_id, .. }
            if *source_id == source))
            .count(),
        1
    );
    assert!(!events.iter().any(|event| matches!(
        event,
        engine::types::events::GameEvent::ManaAdded { .. }
            | engine::types::events::GameEvent::TappedForMana { .. }
    )));
    assert!(r.state().pending_taps_for_mana_overrides.is_empty());
    assert_complete(r, 0);
}

/// CR 106.5 + CR 605.2: an explicit zero capability retains exact identity
/// and nominal quantity without becoming a concrete colorless funding unit.
#[test]
fn empty_color_mana_capabilities_activate_without_funding() {
    for name in [
        "Mox Amber",
        "Exotic Orchard",
        "Arcane Signet",
        "Reflecting Pool",
    ] {
        for colorless_commander in [false, true] {
            let mut s = board();
            let source = color_set_source(&mut s, name);
            if colorless_commander {
                add_colorless_commander(&mut s);
            }
            let mut r = s.build();
            let _ = offered_raw_color_set_action(&r, source);
            let selections: Vec<_> = activatable_mana_source_selections(r.state(), P0)
                .into_iter()
                .filter(|selection| selection.source.object_id == source)
                .collect();
            assert_eq!(
                selections.len(),
                1,
                "{name} retains one canonical capability"
            );
            let selection = selections[0].clone();
            assert_eq!(
                selection.source.incarnation,
                r.state().objects[&source].incarnation
            );
            assert_eq!(selection.ability_index, Some(0));
            assert_eq!(selection.mana_type, ManaType::Colorless);
            assert!(selection.atomic_combination.is_none());
            assert_eq!(
                selection.output,
                ManaSourceOutput::DeferredColorChoice {
                    quantity: ManaSourceQuantity::Fixed(1),
                }
            );
            if name == "Mox Amber" || name == "Arcane Signet" {
                assert_zero_color_set_activation(
                    &mut r,
                    source,
                    GameAction::ActivateManaSource {
                        selection: selection.clone(),
                    },
                );
                assert!(r.act(GameAction::ActivateManaSource { selection }).is_err());
            } else {
                // The Priority land route requires concrete output. No invented
                // generic mana window or fake C action is supplied for it.
                let (_, _, grouped) = legal_actions_full(r.state());
                assert!(!grouped
                    .get(&source)
                    .into_iter()
                    .flatten()
                    .any(|action| matches!(action, GameAction::TapLandForMana { .. })));
            }
            for moved in [false, true] {
                let mut stale = r.state().clone();
                let object = stale.objects.get_mut(&source).unwrap();
                if moved {
                    object.zone = Zone::Graveyard;
                } else {
                    object.controller = P1;
                }
                assert!(!activatable_mana_source_selections(&stale, P0)
                    .iter()
                    .any(|candidate| candidate.source.object_id == source));
            }
        }
    }
}

/// CR 106.5 + CR 605.3a: paying T on an undefined production completes
/// normally, without an impossible color prompt or a tapped-for-mana event.
#[test]
fn empty_color_raw_activations_complete_without_mana() {
    for name in [
        "Mox Amber",
        "Exotic Orchard",
        "Arcane Signet",
        "Reflecting Pool",
    ] {
        for colorless_commander in [false, true] {
            let mut s = board();
            let source = color_set_source(&mut s, name);
            if colorless_commander {
                add_colorless_commander(&mut s);
            }
            let mut r = s.build();
            let action = offered_raw_color_set_action(&r, source);
            assert_zero_color_set_activation(&mut r, source, action);
        }
    }
}

/// CR 107.4a + CR 118.3: real available white, rather than nominal
/// capability, pays the printed W cost through automatic casting.
#[test]
fn color_set_mana_available_white_siblings_pay_printed_cost() {
    for name in ["Mox Amber", "Exotic Orchard", "Arcane Signet"] {
        let mut s = board();
        let source = color_set_source(&mut s, name);
        if name == "Exotic Orchard" {
            s.add_basic_land(P1, ManaColor::White);
        } else {
            let isamaru = s
                .add_creature_from_oracle(P0, "Isamaru, Hound of Konda", 2, 2, "")
                .as_legendary()
                .with_subtypes(vec!["Dog"])
                .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
                .id();
            if name == "Arcane Signet" {
                s.with_commander(isamaru);
            }
        }
        let lions = s
            .add_creature_to_hand_from_oracle(P0, "Savannah Lions", 2, 1, "")
            .with_subtypes(vec!["Cat"])
            .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
            .id();
        let mut r = s.build();
        assert!(matches!(
            &*r.state().objects[&source].abilities[0].effect,
            Effect::Mana { .. }
        ));
        r.cast(lions)
            .resolve()
            .assert_zone(&[lions], Zone::Battlefield);
        assert!(r.state().objects[&source].tapped);
        assert_eq!(r.state().objects[&lions].mana_spent_to_cast_amount, 1);
        assert_complete(&r, 0);
    }
}

/// CR 118.3: undefined production cannot pay a colored spell. This negative
/// is independent of canonical-selector presence and paired with the white test.
#[test]
fn empty_color_mana_sources_cannot_pay_printed_white_cost() {
    for name in ["Mox Amber", "Exotic Orchard", "Arcane Signet"] {
        for colorless_commander in [false, true] {
            let mut s = board();
            let source = color_set_source(&mut s, name);
            if colorless_commander {
                add_colorless_commander(&mut s);
            }
            let lions = s
                .add_creature_to_hand_from_oracle(P0, "Savannah Lions", 2, 1, "")
                .with_subtypes(vec!["Cat"])
                .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
                .id();
            let mut r = s.build();
            let _ = offered_raw_color_set_action(&r, source);
            assert!(r.cast(lions).try_resolve().is_err());
            assert_eq!(r.state().objects[&lions].zone, Zone::Hand);
            assert!(!r.state().objects[&source].tapped);
            assert!(r.state().players[0].mana_pool.is_empty());
            if legal_actions(r.state()).contains(&GameAction::CancelCast) {
                r.act(GameAction::CancelCast).unwrap();
            }
            assert_complete(&r, 0);
        }
    }
}

/// CR 106.7: type includes real C, while the empty capability's index
/// marker is not C. This leg reaches both raw zero and actual generic funding.
#[test]
fn empty_type_mana_capability_preserves_colorless_positive() {
    let mut s = board();
    let pool = color_set_source(&mut s, "Reflecting Pool");
    let mut r = s.build();
    let raw = offered_raw_color_set_action(&r, pool);
    assert_zero_color_set_activation(&mut r, pool, raw);
    let mut s = board();
    let pool = color_set_source(&mut s, "Reflecting Pool");
    let wastes = s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id();
    let mut r = s.build();
    let (_, _, grouped) = legal_actions_full(r.state());
    let action = grouped[&pool]
        .iter()
        .find(|action| {
            matches!(action,
        GameAction::TapLandForMana { selection, .. } if selection.mana_type == ManaType::Colorless)
        })
        .expect("real Wastes defines Pool's colorless output")
        .clone();
    let events = r.act(action).unwrap().events;
    assert_eq!(production_count(&events, pool, ManaType::Colorless), 1);
    assert!(!r.state().objects[&wastes].tapped);
    assert_complete(&r, 1);
    let mut s = board();
    let pool = color_set_source(&mut s, "Reflecting Pool");
    let wastes = s.add_land_from_oracle(P0, "Wastes", "{T}: Add {C}.").id();
    let stone = s
        .add_artifact_to_hand_from_oracle(P0, "Mind Stone", MIND_STONE)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}"))
        .id();
    let lions = s
        .add_creature_to_hand_from_oracle(P0, "Savannah Lions", 2, 1, "")
        .with_subtypes(vec!["Cat"])
        .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
        .id();
    let mut r = s.build();
    assert!(r.cast(lions).try_resolve().is_err());
    assert!(!r.state().objects[&pool].tapped && !r.state().objects[&wastes].tapped);
    if legal_actions(r.state()).contains(&GameAction::CancelCast) {
        r.act(GameAction::CancelCast).unwrap();
    }
    r.cast(stone)
        .resolve()
        .assert_zone(&[stone], Zone::Battlefield);
    assert!(r.state().objects[&pool].tapped && r.state().objects[&wastes].tapped);
    assert_complete(&r, 0);
}

/// CR 106.12a + CR 113.7: the Aura needs real base production, and its
/// recipient is the land's controller even when the Aura belongs to P1.
#[test]
fn empty_color_orchard_with_fertile_ground_requires_base_production() {
    for aura_controller in [P0, P1] {
        for available in [false, true] {
            let mut s = board();
            let orchard = color_set_source(&mut s, "Exotic Orchard");
            let aura = s
                .add_enchantment_from_oracle(aura_controller, "Fertile Ground", FERTILE_GROUND)
                .with_subtypes(vec!["Aura"])
                .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
                .id();
            if available {
                s.add_basic_land(P1, ManaColor::White);
            }
            let mut r = s.build();
            engine::game::effects::attach::attach_to(r.state_mut(), aura, orchard);
            evaluate_layers(r.state_mut());
            assert_eq!(
                r.state().objects[&aura].attached_to,
                Some(AttachTarget::Object(orchard))
            );
            assert_eq!(
                engine::game::functioning_abilities::active_trigger_definitions(
                    r.state(),
                    &r.state().objects[&aura]
                )
                .count(),
                1
            );
            if !available {
                let raw = offered_raw_color_set_action(&r, orchard);
                assert_zero_color_set_activation(&mut r, orchard, raw);
            } else {
                let (_, _, grouped) = legal_actions_full(r.state());
                let action = grouped[&orchard].iter().find(|action| matches!(action,
                    GameAction::TapLandForMana { selection, .. }
                        if selection.mana_type == ManaType::White
                        && selection.taps_for_mana.iter().any(|selected|
                            selected.source.object_id == aura
                            && selected.production_override == engine::types::game_state::ProductionOverride::SingleColor(ManaType::Green))))
                    .expect("real white base plus independently selected green Aura").clone();
                let events = r.act(action).unwrap().events;
                assert_eq!(production_count(&events, orchard, ManaType::White), 1);
                assert_eq!(production_count(&events, aura, ManaType::Green), 1);
                assert!(r.state().players[1].mana_pool.is_empty());
                assert_complete(&r, 2);
            }
        }
    }
}
