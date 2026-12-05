use std::path::Path;
use std::sync::OnceLock;

use engine::database::card_db::CardDatabase;
use engine::game::filter::{matches_target_filter, FilterContext};
use engine::game::game_object::GameObject;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::transform::transform_permanent;
use engine::types::ability::{AbilityCost, TargetFilter, TypeFilter, TypedFilter};
use engine::types::actions::GameAction;
use engine::types::card_type::{CoreType, Supertype};
use engine::types::counter::CounterType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const GRIST_FRONT: &str = "Grist, Voracious Larva";
const GRIST_BACK: &str = "Grist, the Plague Swarm";
const HUNGER_TIDE: &str = "Grist, the Hunger Tide";
const HORNET_NEST: &str = "Hornet Nest";
const ORNITHOPTER: &str = "Ornithopter";

fn cards() -> &'static CardDatabase {
    static CARDS: OnceLock<CardDatabase> = OnceLock::new();
    CARDS.get_or_init(|| {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/grist_graveyard_copies_atomic.json");
        CardDatabase::from_mtgjson(&path).expect("parse the Oracle text for this build")
    })
}

fn build_with_transformed_grist(
    scenario: GameScenario,
    source: ObjectId,
    loyalty: u32,
) -> GameRunner {
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = cards().creature_type_vocabulary().to_vec();
    transform_permanent(runner.state_mut(), source, &mut Vec::new())
        .expect("stage Grist on its planeswalker face");
    let grist = runner.state_mut().objects.get_mut(&source).unwrap();
    assert_eq!(grist.name, GRIST_BACK);
    grist.counters.insert(CounterType::Loyalty, loyalty);
    grist.loyalty = Some(loyalty);
    runner
}

fn activate_minus_six(runner: &mut GameRunner, source: ObjectId) {
    let index = runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| ability.cost == Some(AbilityCost::Loyalty { amount: -6 }))
        .expect("Grist's parsed −6 loyalty ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Grist's −6 ability");
    for player in [P0, P1] {
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player },
            "unexpected prompt before passing priority"
        );
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority to resolve Grist's −6");
    }
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "unexpected prompt after resolving Grist's −6"
    );
    assert!(runner.state().stack.is_empty());
}

fn assert_named_copies<'a>(runner: &'a GameRunner, names: &[&str]) -> Vec<&'a GameObject> {
    let mut tokens: Vec<_> = runner
        .state()
        .objects
        .values()
        .filter(|obj| obj.is_token && obj.zone == Zone::Battlefield)
        .collect();
    tokens.sort_unstable_by_key(|token| token.name.as_str());
    assert_eq!(
        tokens
            .iter()
            .map(|token| token.name.as_str())
            .collect::<Vec<_>>(),
        names,
    );
    for token in &tokens {
        let mut colors = token.color.clone();
        colors.sort_unstable();
        assert_eq!(colors, [ManaColor::Black, ManaColor::Green]);
        assert_eq!(token.controller, P0);
    }
    tokens
}

fn assert_token_copies<'a>(runner: &'a GameRunner, names: &[&str]) -> Vec<&'a GameObject> {
    let tokens = assert_named_copies(runner, names);
    for token in &tokens {
        assert_eq!((token.power, token.toughness), (Some(1), Some(1)));
        assert_eq!(token.card_types.subtypes, ["Insect"]);
    }
    tokens
}

#[test]
fn copies_each_creature_card_in_its_controllers_graveyard() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario.add_real_card(P0, GRIST_FRONT, Zone::Battlefield, cards());
    let hornet = scenario.add_real_card(P0, HORNET_NEST, Zone::Graveyard, cards());
    let ornithopter = scenario.add_real_card(P0, ORNITHOPTER, Zone::Graveyard, cards());
    let land = scenario.add_land_to_graveyard(P0, "Forest").id();
    let opponent_creature = scenario
        .add_creature_to_graveyard(P1, "Grizzly Bears", 2, 2)
        .id();
    let battlefield_creature = scenario.add_creature(P0, "Battlefield Creature", 2, 2).id();
    let mut runner = build_with_transformed_grist(scenario, source, 7);

    activate_minus_six(&mut runner, source);

    let tokens = assert_token_copies(&runner, &[HORNET_NEST, ORNITHOPTER]);
    assert_eq!(tokens[0].card_types.core_types, [CoreType::Creature]);
    let hornet_triggers = &runner.state().objects[&hornet].base_trigger_definitions;
    assert_eq!(hornet_triggers.len(), 1);
    assert_eq!(&tokens[0].base_trigger_definitions, hornet_triggers);
    assert_eq!(
        tokens[1].card_types.core_types,
        [CoreType::Artifact, CoreType::Creature],
    );
    assert_eq!(tokens[1].keywords, [Keyword::Flying]);
    for original in [hornet, ornithopter, land, opponent_creature] {
        assert_eq!(runner.state().objects[&original].zone, Zone::Graveyard);
    }
    assert_eq!(
        runner.state().objects[&battlefield_creature].zone,
        Zone::Battlefield
    );
}

#[test]
fn copies_the_grist_that_died_paying_loyalty_with_its_front_face_up() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario.add_real_card(P0, GRIST_FRONT, Zone::Battlefield, cards());
    scenario.add_real_card(P0, HORNET_NEST, Zone::Graveyard, cards());
    let mut runner = build_with_transformed_grist(scenario, source, 6);

    activate_minus_six(&mut runner, source);

    let original = &runner.state().objects[&source];
    assert_eq!(original.zone, Zone::Graveyard);
    assert_eq!(original.name, GRIST_FRONT);

    let tokens = assert_token_copies(&runner, &[GRIST_FRONT, HORNET_NEST]);
    let grist_token = tokens[0];
    assert_eq!(grist_token.card_types.core_types, [CoreType::Creature]);
    assert!(!grist_token.transformed);
    assert_eq!(grist_token.loyalty, None);
    assert_eq!(
        grist_token
            .back_face
            .as_ref()
            .map(|back| back.name.as_str()),
        Some(GRIST_BACK),
    );
}

/// CR 707.2 + CR 205.3d: The Hunger Tide is a creature card in the graveyard.
/// Its token copies the printed planeswalker type, so it cannot gain Insect.
#[test]
fn copies_the_hunger_tide_as_a_planeswalker() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario.add_real_card(P0, GRIST_FRONT, Zone::Battlefield, cards());
    let donor = scenario.add_real_card(P0, HUNGER_TIDE, Zone::Graveyard, cards());
    let mut runner = build_with_transformed_grist(scenario, source, 7);
    let creature = TargetFilter::Typed(TypedFilter::new(TypeFilter::Creature));
    let context = FilterContext::neutral();
    runner.state_mut().layers_dirty.mark_full();
    engine::game::layers::flush_layers(runner.state_mut());
    assert!(matches_target_filter(
        runner.state(),
        donor,
        &creature,
        &context
    ));

    activate_minus_six(&mut runner, source);

    let tokens = assert_named_copies(&runner, &[HUNGER_TIDE]);
    let token = tokens[0];
    assert_eq!(token.card_types.core_types, [CoreType::Planeswalker]);
    assert_eq!(token.card_types.supertypes, [Supertype::Legendary]);
    assert_eq!(token.card_types.subtypes, ["Grist"]);
    assert_eq!(token.loyalty, Some(3));
    assert!(!matches_target_filter(
        runner.state(),
        token.id,
        &creature,
        &context
    ));
}

#[test]
fn empty_graveyard_does_not_substitute_the_source() {
    for with_donor in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario.add_real_card(P0, GRIST_FRONT, Zone::Battlefield, cards());
        scenario.add_creature_to_graveyard(P1, "Grizzly Bears", 2, 2);
        if with_donor {
            scenario.add_real_card(P0, HORNET_NEST, Zone::Graveyard, cards());
        }
        let mut runner = build_with_transformed_grist(scenario, source, 7);

        activate_minus_six(&mut runner, source);

        let expected: &[_] = if with_donor { &[HORNET_NEST] } else { &[] };
        assert_token_copies(&runner, expected);
        assert_eq!(runner.state().objects[&source].loyalty, Some(1));
    }
}

#[test]
fn shared_graveyard_copies_creature_cards_owned_by_either_seat() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::dandan(), 2, 11);
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario.add_real_card(P0, GRIST_FRONT, Zone::Battlefield, cards());
    let hornet = scenario.add_real_card(P1, HORNET_NEST, Zone::Graveyard, cards());
    scenario.add_real_card(P0, ORNITHOPTER, Zone::Graveyard, cards());
    let mut runner = build_with_transformed_grist(scenario, source, 7);
    assert_eq!(runner.state().objects[&hornet].owner, P1);
    assert!(runner.state().graveyard_of(P0).contains(&hornet));

    activate_minus_six(&mut runner, source);

    assert_token_copies(&runner, &[HORNET_NEST, ORNITHOPTER]);
}

fn assert_grist_copy_drops_cda_keyword(name: &str, keyword: Keyword) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario.add_real_card(P0, GRIST_FRONT, Zone::Battlefield, cards());
    let donor = scenario.add_real_card(P0, name, Zone::Graveyard, cards());
    let mut runner = build_with_transformed_grist(scenario, source, 7);
    assert!(runner.state().objects[&donor].has_keyword(&keyword));
    assert!(runner
        .state()
        .all_creature_types
        .iter()
        .any(|ty| ty != "Insect"));

    activate_minus_six(&mut runner, source);

    let tokens = assert_token_copies(&runner, &[name]);
    assert!(
        !tokens[0].has_keyword(&keyword),
        "the copy retained {keyword:?}"
    );
}

/// CR 707.9d + CR 702.73a: The Insect subtype replaces the donor's creature
/// types, so the copy does not have Changeling.
#[test]
fn grist_copy_does_not_inherit_changeling() {
    assert_grist_copy_drops_cda_keyword("Universal Automaton", Keyword::Changeling);
}

/// CR 707.9d + CR 702.114a: Black and green replace the donor's color, so the
/// copy does not have Devoid.
#[test]
fn grist_copy_does_not_inherit_devoid() {
    assert_grist_copy_drops_cda_keyword("Snapping Voidcraw", Keyword::Devoid);
}

/// CR 707.9d + CR 702.73a: Changing card types alone leaves Changeling on
/// the copy. CR 205.3d prevents the resulting noncreature from having creature subtypes.
#[test]
fn myrkul_copy_retains_changeling() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let myrkul = scenario.add_real_card(P0, "Myrkul, Lord of Bones", Zone::Battlefield, cards());
    let donor = scenario.add_real_card(P0, "Universal Automaton", Zone::Battlefield, cards());
    let spell = scenario.add_real_card(P0, "Doom Blade", Zone::Hand, cards());
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]),
        ],
    );
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = cards().creature_type_vocabulary().to_vec();
    assert!(runner.state().objects[&donor].has_keyword(&Keyword::Changeling));

    runner.cast(spell).target_object(donor).commit();

    let mut accepted_exile = false;
    for _ in 0..8 {
        if runner.state().stack.is_empty()
            && runner.state().waiting_for == (WaitingFor::Priority { player: P0 })
        {
            break;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { player: P0 | P1 } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice {
                player: P0,
                source_id,
                ..
            } if *source_id == myrkul && !accepted_exile => {
                assert_eq!(
                    runner.state().objects[&donor].zone,
                    Zone::Graveyard,
                    "Doom Blade must have destroyed Universal Automaton",
                );
                accepted_exile = true;
                GameAction::DecideOptionalEffect { accept: true }
            }
            other => panic!("unexpected prompt resolving Doom Blade and Myrkul: {other:?}"),
        };
        runner.act(action).expect("advance Doom Blade and Myrkul");
    }

    assert!(
        accepted_exile,
        "Myrkul must offer to exile Universal Automaton"
    );
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
    );
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&donor].zone, Zone::Exile);

    let tokens: Vec<_> = runner
        .state()
        .objects
        .values()
        .filter(|obj| obj.is_token && obj.zone == Zone::Battlefield)
        .collect();
    let [token] = tokens.as_slice() else {
        panic!("expected exactly one token, got {}", tokens.len());
    };
    assert_eq!(token.name, "Universal Automaton");
    assert_eq!(token.controller, P0);
    assert_eq!(token.card_types.core_types, [CoreType::Enchantment]);
    assert!(token.card_types.subtypes.is_empty());
    assert!(
        token.has_keyword(&Keyword::Changeling),
        "replacing card types alone must retain Changeling",
    );
}
