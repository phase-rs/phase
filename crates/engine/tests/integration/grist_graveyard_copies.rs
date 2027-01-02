use engine::game::object_reads::Reader;
use std::path::Path;
use std::sync::OnceLock;

use engine::database::card_db::CardDatabase;
use engine::game::filter::{matches_target_filter, FilterContext};
use engine::game::game_object::GameObject;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::transform::transform_permanent;
use engine::types::ability::{
    AbilityCost, ChoiceType, ContinuousModification, Duration, EffectKind, TargetFilter,
    TypeFilter, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::card_type::{CoreType, Supertype};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, ReplacementChoiceKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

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
    grist
        .counters_mut(Reader::Outside)
        .insert(CounterType::Loyalty, loyalty);
    grist.set_loyalty(Some(loyalty));
    runner
}

fn start_minus_six(runner: &mut GameRunner, source: ObjectId) -> Vec<GameEvent> {
    let index = runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| ability.cost == Some(AbilityCost::Loyalty { amount: -6 }))
        .expect("Grist's parsed −6 loyalty ability");
    let mut events = runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Grist's −6 ability")
        .events;
    for player in [P0, P1] {
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player },
            "unexpected prompt before passing priority"
        );
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("pass priority to resolve Grist's −6")
                .events,
        );
    }
    events
}

fn assert_grist_finished(runner: &GameRunner) {
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "unexpected prompt after resolving Grist's −6"
    );
    assert!(runner.state().stack.is_empty());
}

fn activate_minus_six(runner: &mut GameRunner, source: ObjectId) {
    start_minus_six(runner, source);
    assert_grist_finished(runner);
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
        assert_eq!(
            (
                token.power(Reader::Outside),
                token.toughness(Reader::Outside)
            ),
            (Some(1), Some(1))
        );
        assert_eq!(token.card_types.subtypes, ["Insect"]);
    }
    tokens
}

const TOOK: &str = "Peregrin Took";
const HALVING: &str = "Halving Season";
const PARALLEL: &str = "Parallel Lives";

fn grist_with_two_donors(mut scenario: GameScenario, order: [&str; 2]) -> (GameRunner, ObjectId) {
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario.add_real_card(P0, GRIST_FRONT, Zone::Battlefield, cards());
    let donors = order.map(|name| scenario.add_real_card(P0, name, Zone::Graveyard, cards()));
    let runner = build_with_transformed_grist(scenario, source, 7);
    assert!(runner.state().graveyard_of(P0).iter().copied().eq(donors));
    (runner, source)
}

fn token_creation_ids(events: &[GameEvent], name: &str) -> Vec<ObjectId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::TokenCreated {
                object_id,
                name: created,
                ..
            } if created == name => Some(*object_id),
            _ => None,
        })
        .collect()
}

fn assert_grist_donor_copies(runner: &GameRunner, events: &[GameEvent]) {
    for name in [HORNET_NEST, TOOK] {
        let ids = token_creation_ids(events, name);
        assert_eq!(ids.len(), 1, "Grist must create one {name}: {ids:?}");
        let copy = &runner.state().objects[&ids[0]];
        assert_eq!(copy.zone, Zone::Battlefield);
        assert_eq!(copy.controller, P0);
        assert!(copy.is_token);
        assert_eq!(copy.card_types.subtypes, ["Insect"]);
        assert_eq!(
            (copy.power(Reader::Outside), copy.toughness(Reader::Outside)),
            (Some(1), Some(1))
        );
    }
}

// CR 608.2f + CR 113.6 + CR 614.4: The two copies enter together. The
// copied Peregrin Took cannot replace the creation that brings it in.
#[test]
fn grist_copies_do_not_replace_their_own_creation() {
    for order in [[HORNET_NEST, TOOK], [TOOK, HORNET_NEST]] {
        let (mut runner, source) = grist_with_two_donors(GameScenario::new(), order);
        let events = start_minus_six(&mut runner, source);
        assert_grist_finished(&runner);
        assert_grist_donor_copies(&runner, &events);
        assert!(
            token_creation_ids(&events, "Food Token").is_empty(),
            "a co-entering Peregrin Took added Food with graveyard order {order:?}",
        );
    }
}

// CR 614.5: The same replacement effect applies once to the whole event.
// CR 704.5j: Keep the copy when it and the original share a controller.
#[test]
fn grist_creates_one_food_for_a_peregrin_took_already_on_the_battlefield() {
    for controller in [P1, P0] {
        let mut scenario = GameScenario::new();
        let original = scenario.add_real_card(controller, TOOK, Zone::Battlefield, cards());
        let (mut runner, source) = grist_with_two_donors(scenario, [HORNET_NEST, TOOK]);
        assert_eq!(runner.state().objects[&original].zone, Zone::Battlefield);
        let mut events = start_minus_six(&mut runner, source);

        if controller == P0 {
            let ids = token_creation_ids(&events, TOOK);
            assert_eq!(ids.len(), 1, "the copied Took must have entered");
            let copy = ids[0];
            let WaitingFor::ChooseLegend {
                player: P0,
                legend_name,
                candidates,
            } = &runner.state().waiting_for
            else {
                panic!(
                    "expected P0's legend choice, got {:?}",
                    runner.state().waiting_for
                );
            };
            assert_eq!(legend_name, TOOK);
            assert_eq!(candidates.len(), 2);
            assert!(candidates.contains(&original));
            assert!(candidates.contains(&copy));
            events.extend(
                runner
                    .act(GameAction::ChooseLegend { keep: copy })
                    .expect("keep the copy of Peregrin Took")
                    .events,
            );
            assert_eq!(runner.state().objects[&original].zone, Zone::Graveyard);
        } else {
            assert_eq!(runner.state().objects[&original].controller, P1);
            assert_eq!(runner.state().objects[&original].zone, Zone::Battlefield);
        }

        assert_grist_finished(&runner);
        assert_grist_donor_copies(&runner, &events);
        let food = token_creation_ids(&events, "Food Token");
        assert_eq!(
            food.len(),
            usize::from(controller == P0),
            "an established Took only adds one Food to its controller's event",
        );
        for id in food {
            let token = &runner.state().objects[&id];
            assert_eq!(token.controller, P0);
            assert_eq!(token.zone, Zone::Battlefield);
            assert!(token.is_token);
        }
    }
}

// CR 616.1: The affected player chooses which replacement effect applies first.
#[test]
fn grist_compound_token_replacement_choice_resumes_once() {
    for (first, count) in [(HALVING, 0), (PARALLEL, 1)] {
        let mut scenario = GameScenario::new();
        let halving = scenario.add_real_card(P1, HALVING, Zone::Battlefield, cards());
        let parallel = scenario.add_real_card(P0, PARALLEL, Zone::Battlefield, cards());
        let (mut runner, source) = grist_with_two_donors(scenario, [TOOK, HORNET_NEST]);
        let mut events = start_minus_six(&mut runner, source);
        assert!(events
            .iter()
            .all(|event| !matches!(event, GameEvent::TokenCreated { .. })));
        assert!(runner
            .state()
            .objects
            .values()
            .all(|object| !object.is_token));

        let saved = serde_json::to_string(runner.state()).expect("serialize Grist's choice");
        let mut runner =
            GameRunner::from_state(serde_json::from_str(&saved).expect("restore Grist's choice"));
        let WaitingFor::ReplacementChoice {
            player: P0,
            kind: ReplacementChoiceKind::Order,
            candidates,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected P0's creation replacement order, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(candidates.len(), 2);
        for (id, name, oracle_prefix) in [
            (
                halving,
                HALVING,
                "If an opponent would create one or more tokens",
            ),
            (
                parallel,
                PARALLEL,
                "If an effect would create one or more tokens under your control",
            ),
        ] {
            assert!(
                candidates.iter().any(|candidate| {
                    candidate.source_id == id
                        && candidate.source_name == name
                        && candidate.description.starts_with(oracle_prefix)
                }),
                "missing creation replacement for {name}: {candidates:?}"
            );
        }
        let index = candidates
            .iter()
            .position(|candidate| candidate.source_name == first)
            .expect("the chosen replacement is offered");
        let park = runner
            .state()
            .active_copy_token()
            .expect("restore Grist's parked copy owner");
        assert_eq!(park.source_id, source);
        assert!(park.created_ids.is_empty());
        let parked_remaining = park.remaining.len();

        events.extend(
            runner
                .act(GameAction::ChooseReplacement { index })
                .expect("apply the chosen replacement order")
                .events,
        );
        assert_grist_finished(&runner);
        assert_eq!(
            parked_remaining, 0,
            "both recipes must already be held by the creation event"
        );
        assert!(runner.state().active_copy_token().is_none());
        assert!(runner.state().pending_replacement.is_none());
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(
                    event,
                    GameEvent::EffectResolved { kind: EffectKind::CopyTokenOf, source_id, .. }
                        if *source_id == source
                ))
                .count(),
            1,
            "the restored copy instruction resolves exactly once",
        );

        let created: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::TokenCreated {
                    object_id,
                    source_id,
                    ..
                } if *source_id == source => Some(*object_id),
                _ => None,
            })
            .collect();
        assert_eq!(created.len(), 2 * count, "applying {first} first");
        assert_eq!(runner.state().last_created_token_ids, created);
        if count == 1 {
            assert_grist_donor_copies(&runner, &events);
            assert_ne!(created[0], created[1]);
        }
    }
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
    assert_eq!(grist_token.loyalty(Reader::Outside), None);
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
    assert_eq!(token.loyalty(Reader::Outside), Some(3));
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
        assert_eq!(
            runner.state().objects[&source].loyalty(Reader::Outside),
            Some(1)
        );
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
fn myrkul_changeling_is_a_layer_four_ability_after_animation() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let myrkul = scenario.add_real_card(P0, "Myrkul, Lord of Bones", Zone::Battlefield, cards());
    let donor = scenario.add_real_card(P0, "Universal Automaton", Zone::Battlefield, cards());
    let spell = scenario.add_real_card(P0, "Doom Blade", Zone::Hand, cards());
    let opalescence = scenario.add_real_card(P0, "Opalescence", Zone::Hand, cards());
    let selection = scenario.add_real_card(P0, "Unnatural Selection", Zone::Battlefield, cards());
    let disenchant = scenario.add_real_card(
        P1,
        "Disenchant",
        Zone::Hand,
        shared_card_db().expect("the committed integration card fixture is required"),
    );
    let plains = [
        scenario.add_basic_land(P1, ManaColor::White),
        scenario.add_basic_land(P1, ManaColor::White),
    ];
    scenario.with_mana_pool(
        P0,
        [
            ManaType::Black,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::White,
            ManaType::White,
        ]
        .into_iter()
        .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect(),
    );
    let mut runner = scenario.build();
    let vocabulary = cards().creature_type_vocabulary();
    let (bear, dragon) = ("Bear", "Dragon");
    for subtype in [bear, dragon] {
        assert!(vocabulary.iter().any(|name| name == subtype));
    }
    runner.state_mut().all_creature_types = vocabulary.to_vec();
    let donor_before = &runner.state().objects[&donor];
    assert!(donor_before.has_keyword(&Keyword::Changeling));
    assert!(has_changeling_cda(donor_before));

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
    let token_id = token.id;
    assert_myrkul_enchantment(&runner, token_id);
    let unanimated_cda_retained = has_changeling_cda(token);
    let unanimated_live_types =
        [bear, dragon].map(|subtype| matches_subtype(&runner, token_id, subtype));

    let animation = runner.cast(opalescence).resolve();
    assert_eq!(
        animation.final_waiting_for(),
        &WaitingFor::Priority { player: P0 },
    );
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&opalescence].zone, Zone::Battlefield);
    assert_all_creature_types(&runner, token_id);
    let animated_cda_retained = has_changeling_cda(&runner.state().objects[&token_id]);

    let outcome = runner
        .activate(selection, 0)
        .target_object(token_id)
        .resolve();
    let WaitingFor::NamedChoice {
        player: P0,
        choice_type: ChoiceType::CreatureType { .. },
        options,
        ..
    } = outcome.final_waiting_for()
    else {
        panic!(
            "Unnatural Selection must ask P0 for a creature type: {:?}",
            outcome.final_waiting_for()
        );
    };
    assert!(options.iter().any(|subtype| subtype == bear));
    runner
        .act(GameAction::ChooseOption {
            choice: bear.to_string(),
        })
        .expect("choose the offered Bear type");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert!(runner.state().stack.is_empty());
    let selected_effect = |effect: &&engine::types::game_state::TransientContinuousEffect| {
        effect.source_id == selection
            && effect.affected == (TargetFilter::SpecificObject { id: token_id })
            && effect.duration == Duration::UntilEndOfTurn
    };
    let effect = runner
        .state()
        .transient_continuous_effects
        .iter()
        .find(selected_effect)
        .expect("Unnatural Selection must install its temporary effect on the token");
    assert!(effect
        .modifications
        .contains(&ContinuousModification::AddSubtype {
            subtype: bear.to_string(),
        }));

    // CR 205.1a + CR 613.3: The temporary subtype-setting effect applies
    // after the CDA in layer 4, so the token is only a Bear.
    let token = &runner.state().objects[&token_id];
    assert_eq!(
        token.card_types.subtypes,
        [bear],
        "the selected type replaces Changeling's creature types"
    );
    assert!(matches_subtype(&runner, token_id, bear));
    assert!(!matches_subtype(&runner, token_id, dragon));
    assert_eq!(
        unanimated_live_types,
        [false, false],
        "the pure enchantment has neither creature subtype"
    );
    assert!(token.has_keyword(&Keyword::Changeling));
    assert!(
        unanimated_cda_retained,
        "Myrkul must copy the Changeling CDA"
    );
    assert!(animated_cda_retained);
    assert!(has_changeling_cda(token));

    // CR 514.2: Pass through cleanup so the until-end-of-turn effect expires.
    let turn = runner.state().turn_number;
    runner.advance_to_combat();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { player: P0, .. }
    ));
    runner
        .declare_attackers(&[])
        .expect("P0 attacks with no creatures");
    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(runner.state().turn_number, turn + 1);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    assert!(!runner
        .state()
        .transient_continuous_effects
        .iter()
        .any(|effect| selected_effect(&effect)));
    assert_all_creature_types(&runner, token_id);

    // CR 701.8a + CR 205.3d: Removing Opalescence ends the animation and the
    // same copy again has no creature subtypes.
    for land in plains {
        runner.activate(land, 0).resolve();
    }
    let destruction = runner.cast(disenchant).target_object(opalescence).resolve();
    assert_eq!(
        destruction.final_waiting_for(),
        &WaitingFor::Priority { player: P1 }
    );
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&opalescence].zone, Zone::Graveyard);
    assert_myrkul_enchantment(&runner, token_id);
    assert!(has_changeling_cda(&runner.state().objects[&token_id]));
    assert!(!matches_subtype(&runner, token_id, bear));
    assert!(!matches_subtype(&runner, token_id, dragon));
}

fn has_changeling_cda(object: &GameObject) -> bool {
    object.static_definitions.iter_all().any(|definition| {
        definition.characteristic_defining
            && definition
                .modifications
                .contains(&ContinuousModification::AddAllCreatureTypes)
    })
}

fn matches_subtype(runner: &GameRunner, id: ObjectId, subtype: &str) -> bool {
    let filter = TargetFilter::Typed(TypedFilter::new(TypeFilter::Subtype(subtype.to_string())));
    matches_target_filter(runner.state(), id, &filter, &FilterContext::neutral())
}

fn assert_myrkul_enchantment(runner: &GameRunner, id: ObjectId) {
    let object = &runner.state().objects[&id];
    assert_eq!(object.zone, Zone::Battlefield);
    assert_eq!(object.card_types.core_types, [CoreType::Enchantment]);
    assert!(object.card_types.subtypes.is_empty());
    assert!(object.has_keyword(&Keyword::Changeling));
}

fn assert_all_creature_types(runner: &GameRunner, id: ObjectId) {
    let object = &runner.state().objects[&id];
    let expected = &runner.state().all_creature_types;
    assert_eq!(object.zone, Zone::Battlefield);
    assert_eq!(object.card_types.core_types.len(), 2);
    assert!(object
        .card_types
        .core_types
        .contains(&CoreType::Enchantment));
    assert!(object.card_types.core_types.contains(&CoreType::Creature));
    assert!(object.has_keyword(&Keyword::Changeling));
    assert_eq!(object.card_types.subtypes.len(), expected.len());
    assert!(expected
        .iter()
        .all(|subtype| object.card_types.subtypes.contains(subtype)));
    assert!(matches_subtype(runner, id, "Bear"));
    assert!(matches_subtype(runner, id, "Dragon"));
}
