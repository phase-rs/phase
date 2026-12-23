use engine::database::mtgjson::{parse_mtgjson_mana_cost, AtomicCard};
use engine::database::synthesis::build_oracle_face;
use engine::game::object_reads::Reader;
use engine::game::scenario::{CastOutcome, GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AbilityCost, AttackDefenderMatch, Comparator, ControllerRef, Effect, FilterProp, PlayerFilter,
    PlayerRelation, PlayerScope, QuantityExpr, QuantityRef, SubAbilityLink, TargetFilter,
    TargetRef, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameRng, GameState, RandomDraw, WaitingFor};
use engine::types::identifiers::{ObjectId, TrackedSetId};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use rand::Rng;
use serde_json::json;

use crate::support::shared_card_db;

const THUNDERWAVE: &str = "Roll a d20.\n\
1—9 | Thunderwave deals 3 damage to each creature.\n\
10—19 | You may choose a creature. Thunderwave deals 3 damage to each creature not chosen this way.\n\
20 | Thunderwave deals 6 damage to each creature your opponents control.";
const THUNDERWAVE_COST: &str = "{2}{R}{R}";
const EXCLUSION_CLAUSE: &str = "Thunderwave deals 3 damage to each creature not chosen this way.";

fn oracle_face(mut card: serde_json::Value, text: &str) -> CardFace {
    card["layout"] = json!("normal");
    card["identifiers"] = json!({});
    card["text"] = json!(text);
    let atomic: AtomicCard = serde_json::from_value(card).expect("MTGJSON-shaped face");
    build_oracle_face(&atomic, None)
}

fn thunderwave_face(text: &str) -> CardFace {
    oracle_face(
        json!({
            "name": "Thunderwave", "manaCost": THUNDERWAVE_COST, "manaValue": 4,
            "colors": ["R"], "colorIdentity": ["R"], "types": ["Sorcery"]
        }),
        text,
    )
}

fn creature_damage(
    amount: i32,
    controller: Option<ControllerRef>,
    properties: Vec<FilterProp>,
) -> Effect {
    let mut filter = TypedFilter::creature();
    filter.controller = controller;
    filter.properties = properties;
    Effect::DamageAll {
        amount: QuantityExpr::Fixed { value: amount },
        target: TargetFilter::Typed(filter),
        damage_source: None,
        player_filter: None,
    }
}

#[test]
fn thunderwave_full_card_parse_binds_only_the_middle_row() {
    let face = thunderwave_face(THUNDERWAVE);
    // The zero-minimum choice carries "you may", so nothing is reported swallowed.
    assert!(face.parse_warnings.is_empty(), "{:?}", face.parse_warnings);
    let [roll] = face.abilities.as_slice() else {
        panic!("expected one dice ability, got {:?}", face.abilities);
    };
    let Effect::RollDie {
        sides: 20, results, ..
    } = roll.effect.as_ref()
    else {
        panic!("expected a d20 table, got {:?}", roll.effect);
    };
    let [low, middle, high] = results.as_slice() else {
        panic!("expected three result rows, got {results:?}");
    };
    assert_eq!((low.min, low.max), (1, 9));
    assert_eq!((middle.min, middle.max), (10, 19));
    assert_eq!((high.min, high.max), (20, 20));
    assert_eq!(*low.effect.effect, creature_damage(3, None, vec![]));
    assert!(low.effect.sub_ability.is_none());
    assert_eq!(
        *high.effect.effect,
        creature_damage(6, Some(ControllerRef::Opponent), vec![])
    );
    assert!(high.effect.sub_ability.is_none());

    let choice = &middle.effect;
    assert_eq!(
        *choice.effect,
        Effect::ChooseObjectsIntoTrackedSet {
            chooser: TargetFilter::Controller,
            filter: TargetFilter::Typed(TypedFilter::creature()),
            min: 0,
            max: Some(1),
            cardinality: None,
            eligibility: None,
        }
    );
    assert!(!choice.optional);
    let damage = choice
        .sub_ability
        .as_ref()
        .expect("choice has a damage sibling");
    assert_eq!(damage.sub_link, SubAbilityLink::SequentialSibling);
    assert_eq!(
        *damage.effect,
        creature_damage(
            3,
            None,
            vec![FilterProp::Not {
                prop: Box::new(FilterProp::InTrackedSet {
                    id: TrackedSetId(0)
                }),
            }]
        )
    );
}

#[test]
fn thunderwave_standalone_exclusion_retains_the_gap_text() {
    let face = thunderwave_face(EXCLUSION_CLAUSE);
    let [ability] = face.abilities.as_slice() else {
        panic!("expected one clause, got {:?}", face.abilities);
    };
    let description = ability
        .effect
        .unimplemented_description()
        .expect("the exclusion requires an adjacent choice");
    assert_eq!(
        description,
        "~ deals 3 damage to each creature not chosen this way"
    );
}

#[test]
fn hail_storm_full_card_parse_keeps_both_damage_legs() {
    let face = oracle_face(
        json!({
            "name": "Hail Storm", "manaCost": "{1}{G}{G}", "manaValue": 3,
            "colors": ["G"], "colorIdentity": ["G"], "types": ["Instant"]
        }),
        "Hail Storm deals 2 damage to each attacking creature and 1 damage to you and each creature you control.",
    );
    let [first] = face.abilities.as_slice() else {
        panic!("expected one spell ability, got {:?}", face.abilities);
    };
    assert_eq!(
        *first.effect,
        creature_damage(
            2,
            None,
            vec![FilterProp::Attacking {
                defender: None,
                scope: AttackDefenderMatch::DefendingSide,
            }]
        )
    );
    let second = first
        .sub_ability
        .as_ref()
        .expect("Hail Storm has a second damage leg");
    assert!(matches!(second.effect.as_ref(), Effect::DamageAll {
        amount: QuantityExpr::Fixed { value: 1 },
        target: TargetFilter::Typed(filter),
        damage_source: None,
        player_filter: Some(PlayerFilter::Controller),
    } if *filter == TypedFilter {
        controller: Some(ControllerRef::You),
        ..TypedFilter::creature()
    }));
    assert!(second.sub_ability.is_none());
}

#[test]
fn other_not_chosen_this_way_cards_keep_their_effect_structure() {
    let judgment = oracle_face(
        json!({"name": "Celestial Judgment", "manaCost": "{4}{W}{W}", "manaValue": 6.0, "colors": ["W"], "colorIdentity": ["W"], "types": ["Sorcery"], "supertypes": [], "subtypes": [], "type": "Sorcery"}),
        "For each different power among creatures on the battlefield, choose a creature with that power. Destroy each creature not chosen this way.",
    );
    let [choice] = judgment.abilities.as_slice() else {
        panic!("expected one ability, got {:?}", judgment.abilities);
    };
    assert!(choice.repeat_for.is_some());
    assert_eq!(
        choice.effect.unimplemented_description(),
        Some("choose a creature with that power")
    );
    let destroy = choice.sub_ability.as_deref().expect("destruction sibling");
    assert_eq!(destroy.sub_link, SubAbilityLink::SequentialSibling);
    assert_eq!(
        destroy.effect.unimplemented_description(),
        Some("Destroy each creature not chosen this way")
    );

    let tide = oracle_face(
        json!({"name": "Consuming Tide", "manaCost": "{2}{U}{U}", "manaValue": 4.0, "colors": ["U"], "colorIdentity": ["U"], "types": ["Sorcery"], "supertypes": [], "subtypes": [], "type": "Sorcery"}),
        "Each player chooses a nonland permanent they control. Return all nonland permanents not chosen this way to their owners' hands. Then you draw a card for each opponent who has more cards in their hand than you.",
    );
    let [choice] = tide.abilities.as_slice() else {
        panic!("expected one ability, got {:?}", tide.abilities);
    };
    assert!(matches!(choice.effect.as_ref(), Effect::TargetOnly { .. }));
    let bounce = choice.sub_ability.as_deref().expect("return sibling");
    assert_eq!(bounce.sub_link, SubAbilityLink::SequentialSibling);
    assert_eq!(
        bounce.effect.unimplemented_description(),
        Some("Return all nonland permanents not chosen this way to their owners' hands")
    );
    let draw = bounce.sub_ability.as_deref().expect("draw sibling");
    assert_eq!(draw.sub_link, SubAbilityLink::SequentialSibling);
    let hand_size = |player| QuantityRef::HandSize { player };
    assert_eq!(
        *draw.effect,
        Effect::Draw {
            count: QuantityExpr::Ref {
                qty: QuantityRef::PlayerCount {
                    filter: PlayerFilter::PlayerAttribute {
                        relation: PlayerRelation::Opponent,
                        attr: Box::new(hand_size(PlayerScope::ScopedPlayer)),
                        comparator: Comparator::GT,
                        value: Box::new(QuantityExpr::Ref {
                            qty: hand_size(PlayerScope::Controller),
                        }),
                    },
                },
            },
            target: TargetFilter::Controller,
        }
    );

    let wanderer = oracle_face(
        json!({"name": "The Eternal Wanderer", "manaCost": "{4}{W}{W}", "manaValue": 6.0, "colors": ["W"], "colorIdentity": ["W"], "types": ["Planeswalker"], "supertypes": ["Legendary"], "loyalty": "5", "subtypes": [], "type": "Legendary Planeswalker"}),
        "No more than one creature can attack The Eternal Wanderer each combat.\n[+1]: Exile up to one target artifact or creature. Return that card to the battlefield under its owner's control at the beginning of that player's next end step.\n[0]: Create a 2/2 white Samurai creature token with double strike.\n[−4]: For each player, choose a creature that player controls. Each player sacrifices all creatures they control not chosen this way.",
    );
    let minus_four = wanderer
        .abilities
        .iter()
        .find(|ability| matches!(ability.cost, Some(AbilityCost::Loyalty { amount: -4 })))
        .expect("−4 loyalty ability");
    assert!(matches!(
        minus_four.effect.as_ref(),
        Effect::ChooseAndSacrificeRest { .. }
    ));
}

struct Board {
    bears: ObjectId,
    wurm: ObjectId,
    giant: ObjectId,
    corpse: ObjectId,
}

fn thunderwave_scenario(cast_count: usize) -> (GameScenario, Vec<ObjectId>) {
    let db = shared_card_db().expect("the integration card fixture loads");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spells = (0..cast_count)
        .map(|_| {
            scenario
                .add_spell_to_hand_from_oracle(P0, "Thunderwave", false, THUNDERWAVE)
                .with_mana_cost(parse_mtgjson_mana_cost(THUNDERWAVE_COST))
                .id()
        })
        .collect();
    for _ in 0..4 * cast_count {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    (scenario, spells)
}

fn setup(cast_count: usize) -> (GameRunner, Board, Vec<ObjectId>) {
    let db = shared_card_db().expect("the integration card fixture loads");
    let (mut scenario, spells) = thunderwave_scenario(cast_count);
    let board = Board {
        bears: scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db),
        wurm: scenario.add_real_card(P0, "Craw Wurm", Zone::Battlefield, db),
        giant: scenario.add_real_card(P1, "Hill Giant", Zone::Battlefield, db),
        corpse: scenario.add_real_card(P1, "Walking Corpse", Zone::Battlefield, db),
    };
    (scenario.build(), board, spells)
}

fn seed_for_face(face: u8) -> u64 {
    (0..10_000)
        .find(|&seed| {
            GameRng::seed_from_u64(seed)
                .draw(RandomDraw::Outcome)
                .random_range(1..=20)
                == face
        })
        .expect("a seed exists for the requested d20 face")
}

fn force_next_roll(state: &mut GameState, face: u8) {
    let seed = seed_for_face(face);
    state.rng_seed = seed;
    state.rng = GameRng::seed_from_u64(seed);
}

fn cast_with_roll(runner: &mut GameRunner, spell: ObjectId, face: u8) -> CastOutcome {
    let mut cast = runner.cast(spell).commit();
    assert!(matches!(
        cast.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(cast.state().stack.len(), 1);
    let entry = cast
        .state()
        .stack
        .back()
        .expect("Thunderwave is on the stack");
    assert_eq!(entry.source_id, spell);
    assert!(entry.ability().expect("spell ability").targets.is_empty());

    force_next_roll(cast.state_mut(), face);
    let outcome = cast.stop_at_optional().resolve();
    assert!(outcome.events().iter().any(|event| matches!(
        event,
        GameEvent::DieRolled { sides: 20, result: Some(result), .. } if *result == face
    )));
    outcome
}

fn assert_selection(outcome: &CastOutcome, expected: &[ObjectId]) {
    let WaitingFor::ChooseObjectsSelection {
        player,
        eligible,
        min,
        max,
        ..
    } = outcome.final_waiting_for()
    else {
        panic!(
            "expected the middle row's object choice, got {:?}",
            outcome.final_waiting_for()
        );
    };
    assert_eq!(
        (*player, *min, *max),
        (P0, 0, Some(u32::from(!expected.is_empty())))
    );
    assert_eq!(eligible.len(), expected.len());
    for object in expected {
        assert!(
            eligible.contains(&TargetRef::Object(*object)),
            "missing eligible object {object:?}"
        );
    }
    assert!(!outcome
        .events()
        .iter()
        .any(|event| matches!(event, GameEvent::DamageDealt { .. })));
}

fn assert_damage(
    events: &[GameEvent],
    spell: ObjectId,
    expected: &[ObjectId],
    expected_amount: u32,
) {
    let damage: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                ..
            } if *source_id == spell => Some((target.clone(), *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(damage.len(), expected.len(), "{damage:?}");
    for object in expected {
        assert!(
            damage.contains(&(TargetRef::Object(*object), expected_amount)),
            "{damage:?}"
        );
    }
}

fn assert_graveyard_moves(events: &[GameEvent], expected: &[ObjectId]) {
    let moved: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Battlefield),
                to: Zone::Graveyard,
                ..
            } => Some(*object_id),
            _ => None,
        })
        .collect();
    assert_eq!(moved.len(), expected.len(), "{moved:?}");
    for id in expected {
        assert!(moved.contains(id), "{moved:?}");
    }
}

fn assert_finished(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn thunderwave_middle_row_resolves_with_no_eligible_creatures() {
    let (scenario, spells) = thunderwave_scenario(1);
    let mut runner = scenario.build();
    let outcome = cast_with_roll(&mut runner, spells[0], 10);
    // CR 608.2d: Apply the optional choice with no legal creatures to choose.
    assert_selection(&outcome, &[]);
    let selection = runner
        .act(GameAction::SelectTargets { targets: vec![] })
        .expect("submit the empty creature selection");
    assert!(!selection
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::DamageDealt { .. })));
    assert_finished(&runner);
}

#[test]
fn thunderwave_middle_row_can_spare_an_opponents_creature() {
    let (
        mut runner,
        Board {
            bears,
            wurm,
            giant,
            corpse,
        },
        spells,
    ) = setup(1);
    let spell = spells[0];
    let outcome = cast_with_roll(&mut runner, spell, 10);
    assert_selection(&outcome, &[bears, wurm, giant, corpse]);
    let selection = runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(giant)],
        })
        .expect("choose the opponent's Hill Giant");
    assert_damage(&selection.events, spell, &[bears, wurm, corpse], 3);
    assert_graveyard_moves(&selection.events, &[bears, corpse]);
    let objects = &runner.state().objects;
    assert_eq!(objects[&giant].zone, Zone::Battlefield);
    assert_eq!(objects[&giant].damage_marked(Reader::Outside), 0);
    assert_eq!(objects[&wurm].zone, Zone::Battlefield);
    assert_eq!(objects[&wurm].damage_marked(Reader::Outside), 3);
    for id in [bears, corpse] {
        assert_eq!(objects[&id].zone, Zone::Graveyard);
    }
    assert_finished(&runner);
}

#[test]
fn thunderwave_decline_publishes_a_fresh_empty_choice_after_an_earlier_cast() {
    let (
        mut runner,
        Board {
            bears,
            wurm,
            giant,
            corpse,
        },
        spells,
    ) = setup(2);
    let first = cast_with_roll(&mut runner, spells[0], 10);
    assert_selection(&first, &[bears, wurm, giant, corpse]);
    let selection = runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(bears)],
        })
        .expect("spare Grizzly Bears on the first cast");
    assert_damage(&selection.events, spells[0], &[wurm, giant, corpse], 3);
    assert_graveyard_moves(&selection.events, &[giant, corpse]);
    assert_eq!(
        runner.state().objects[&bears].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(
        runner.state().objects[&wurm].damage_marked(Reader::Outside),
        3
    );
    assert_finished(&runner);

    let second = cast_with_roll(&mut runner, spells[1], 19);
    assert_selection(&second, &[bears, wurm]);
    let earlier_sets = &second.state().tracked_object_sets;
    assert!(earlier_sets
        .values()
        .any(|objects| objects.as_slice() == [bears]));
    let declined = runner
        .act(GameAction::SelectTargets { targets: vec![] })
        .expect("decline the second choice");
    assert_damage(&declined.events, spells[1], &[bears, wurm], 3);
    assert_graveyard_moves(&declined.events, &[bears, wurm]);
    assert!(runner
        .state()
        .tracked_object_sets
        .iter()
        .any(|(id, objects)| !earlier_sets.contains_key(id) && objects.is_empty()));
    for id in [bears, wurm] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
    }
    assert_finished(&runner);
}

#[test]
fn thunderwave_low_row_damages_every_creature() {
    let (
        mut runner,
        Board {
            bears,
            wurm,
            giant,
            corpse,
        },
        spells,
    ) = setup(1);
    let outcome = cast_with_roll(&mut runner, spells[0], 9);
    assert_damage(
        outcome.events(),
        spells[0],
        &[bears, wurm, giant, corpse],
        3,
    );
    assert_graveyard_moves(outcome.events(), &[bears, giant, corpse]);
    assert_eq!(
        runner.state().objects[&wurm].damage_marked(Reader::Outside),
        3
    );
    assert_finished(&runner);
}

#[test]
fn thunderwave_twenty_damages_only_opponents_creatures() {
    let (
        mut runner,
        Board {
            bears,
            wurm,
            giant,
            corpse,
        },
        spells,
    ) = setup(1);
    let outcome = cast_with_roll(&mut runner, spells[0], 20);
    assert_damage(outcome.events(), spells[0], &[giant, corpse], 6);
    assert_graveyard_moves(outcome.events(), &[giant, corpse]);
    for id in [bears, wurm] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
        assert_eq!(
            runner.state().objects[&id].damage_marked(Reader::Outside),
            0
        );
    }
    assert_finished(&runner);
}
