//! A declared target whose noun phrase is an "or"-disjunction of typed legs in
//! different zones ("target artifact card in a graveyard or artifact on the
//! battlefield") is one target drawn from either zone. CR 115.2 lets a spell or
//! ability target an object outside the battlefield only when it says so, and
//! CR 608.2b re-checks the chosen target on resolution, so a target that changed
//! zones in between is illegal.
//!
//! Real printed cards from the committed fixture: Daretti, Ingenious
//! Iconoclast's −6 (activation), Taskmaster, Mercenary Mimic's first-main-phase
//! trigger, and the lowered targets of Kami of Mourning and Savior of Ollenbock.

use engine::game::object_reads::Reader;
use std::collections::HashSet;

use engine::database::card_db::CardDatabase;
use engine::game::layers::evaluate_layers;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zone_pipeline::{move_object_for_test, ZoneMoveRequest};
use engine::types::ability::{
    AbilityCost, ControllerRef, FilterProp, TargetFilter, TargetRef, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::card_type::Supertype;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const DARETTI: &str = "Daretti, Ingenious Iconoclast";

fn db() -> &'static CardDatabase {
    shared_card_db().expect("the committed card-data fixture carries the cross-zone class")
}

/// Board B: Daretti (P0, loyalty 3 + 7) and a Mind Stone in P0's graveyard;
/// P1 has a Sol Ring and a Grizzly Bears in the graveyard and a Mind Stone and a
/// Grizzly Bears on the battlefield. P0's main phase, empty stack.
struct BoardB {
    runner: GameRunner,
    daretti: ObjectId,
    own_graveyard_stone: ObjectId,
    graveyard_ring: ObjectId,
    battlefield_stone: ObjectId,
    graveyard_bears: ObjectId,
    battlefield_bears: ObjectId,
}

fn board_b() -> BoardB {
    let db = db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let daretti = scenario.add_real_card(P0, DARETTI, Zone::Battlefield, db);
    let graveyard_ring = scenario.add_real_card(P1, "Sol Ring", Zone::Graveyard, db);
    let battlefield_stone = scenario.add_real_card(P1, "Mind Stone", Zone::Battlefield, db);
    let graveyard_bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Graveyard, db);
    let battlefield_bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let own_graveyard_stone = scenario.add_real_card(P0, "Mind Stone", Zone::Graveyard, db);
    scenario.with_counter(daretti, CounterType::Loyalty, 7);
    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());
    BoardB {
        runner,
        daretti,
        own_graveyard_stone,
        graveyard_ring,
        battlefield_stone,
        graveyard_bears,
        battlefield_bears,
    }
}

fn loyalty(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Loyalty)
        .copied()
        .unwrap_or(0)
}

/// Activates Daretti's −6 through `GameAction::ActivateAbility` and returns
/// the pre-activation loyalty and the legal targets of the announced slot.
fn activate_ultimate(board: &mut BoardB) -> (u32, HashSet<TargetRef>) {
    let runner = &mut board.runner;
    let ability_index = runner.state().objects[&board.daretti]
        .abilities
        .iter()
        .position(|ability| matches!(ability.cost, Some(AbilityCost::Loyalty { amount: -6 })))
        .expect("Daretti's -6 ability");
    let before = loyalty(runner, board.daretti);
    runner
        .act(GameAction::ActivateAbility {
            source_id: board.daretti,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the -6 is activatable at loyalty 10");
    let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for else {
        panic!(
            "the -6 must prompt for its target: {:?}",
            runner.state().waiting_for
        );
    };
    let [slot] = target_slots.as_slice() else {
        panic!("the -6 declares one target slot: {target_slots:?}");
    };
    (before, slot.legal_targets.iter().cloned().collect())
}

fn objects(ids: &[ObjectId]) -> HashSet<TargetRef> {
    ids.iter().copied().map(TargetRef::Object).collect()
}

fn choose(runner: &mut GameRunner, target: ObjectId) {
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .expect("the chosen object is a legal target");
}

/// Names of the tokens on the battlefield, each with its controller.
fn tokens(runner: &GameRunner) -> Vec<(String, PlayerId)> {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .map(|id| &state.objects[id])
        .filter(|object| object.is_token)
        .map(|object| (object.name.clone(), object.controller))
        .collect()
}

fn assert_resolved(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
}

/// CR 115.1 + CR 115.2 + CR 109.2a: the −6 offers every artifact card in every
/// graveyard and every artifact on the battlefield, and nothing else. Before
/// the fix the slot held only the battlefield Mind Stone.
#[test]
fn daretti_ultimate_offers_artifact_cards_in_every_graveyard_and_battlefield_artifacts() {
    let mut board = board_b();
    let (_, offered) = activate_ultimate(&mut board);
    assert_eq!(
        offered,
        objects(&[
            board.own_graveyard_stone,
            board.graveyard_ring,
            board.battlefield_stone,
        ])
    );
    for excluded in [
        board.graveyard_bears,
        board.battlefield_bears,
        board.daretti,
    ] {
        assert!(!offered.contains(&TargetRef::Object(excluded)));
    }
}

/// CR 707.2 + CR 608.2c: choosing an opponent's graveyard artifact card creates
/// three token copies under the activator's control; the card stays in its
/// owner's graveyard. The own-graveyard pick is the sibling case.
#[test]
fn daretti_ultimate_copies_a_graveyard_artifact_card_three_times() {
    for owner_is_opponent in [true, false] {
        let mut board = board_b();
        let (before, _) = activate_ultimate(&mut board);
        let (target, name, owner) = if owner_is_opponent {
            (board.graveyard_ring, "Sol Ring", P1)
        } else {
            (board.own_graveyard_stone, "Mind Stone", P0)
        };
        choose(&mut board.runner, target);
        board.runner.advance_until_stack_empty();
        let runner = &board.runner;
        assert_resolved(runner);
        assert_eq!(
            tokens(runner),
            vec![(name.to_string(), P0); 3],
            "{name} from P{}'s graveyard",
            owner.0
        );
        assert_eq!(runner.state().objects[&target].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&target].owner, owner);
        assert_eq!(loyalty(runner, board.daretti), before - 6);
    }
}

/// CR 707.2: choosing a battlefield artifact creates three token copies under
/// the activator's control; the original stays under its controller.
#[test]
fn daretti_ultimate_copies_a_battlefield_artifact_three_times() {
    let mut board = board_b();
    activate_ultimate(&mut board);
    choose(&mut board.runner, board.battlefield_stone);
    board.runner.advance_until_stack_empty();
    let runner = &board.runner;
    assert_resolved(runner);
    assert_eq!(tokens(runner), vec![("Mind Stone".to_string(), P0); 3]);
    let original = &runner.state().objects[&board.battlefield_stone];
    assert_eq!(original.zone, Zone::Battlefield);
    assert_eq!(original.controller, P1);
}

/// Daretti ruling + CR 608.2b + CR 400.7: a battlefield target that moves to a
/// graveyard before resolution is a new object, so the target is illegal and
/// the ability makes no tokens, although the card is now an artifact card in a
/// graveyard. The cost stays paid. The mirror case moves a graveyard target to
/// exile. Paired with the two copy tests above (same board, same pick, no move).
#[test]
fn daretti_ultimate_makes_no_tokens_when_its_target_changed_zones() {
    for (pick_battlefield, destination) in [(true, Zone::Graveyard), (false, Zone::Exile)] {
        let mut board = board_b();
        let (before, _) = activate_ultimate(&mut board);
        let target = if pick_battlefield {
            board.battlefield_stone
        } else {
            board.graveyard_ring
        };
        choose(&mut board.runner, target);
        assert_eq!(board.runner.state().stack.len(), 1);
        assert!(!move_object_for_test(
            board.runner.state_mut(),
            ZoneMoveRequest::effect(target, destination, target),
            &mut Vec::new(),
        ));
        board.runner.advance_until_stack_empty();
        let runner = &board.runner;
        assert_resolved(runner);
        assert!(tokens(runner).is_empty(), "{destination:?}");
        assert_eq!(runner.state().objects[&target].zone, destination);
        assert_eq!(loyalty(runner, board.daretti), before - 6);
    }
}

/// CR 115.2 + CR 707.2: Taskmaster's "up to one target creature on the
/// battlefield or creature card in a graveyard" offers both zones, and copying
/// a graveyard creature card keeps the exception's name, legendary supertype and
/// 3/3. The exception's creature types are not asserted: the copy keeps the
/// copied card's own creature type beside them, a separate copy-exception defect.
#[test]
fn taskmaster_trigger_targets_a_graveyard_creature_card_and_copies_it() {
    let db = db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Upkeep);
    let taskmaster =
        scenario.add_real_card(P0, "Taskmaster, Mercenary Mimic", Zone::Battlefield, db);
    let giant = scenario.add_real_card(P1, "Hill Giant", Zone::Graveyard, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let ring = scenario.add_real_card(P1, "Sol Ring", Zone::Graveyard, db);
    for player in [P0, P1] {
        for _ in 0..3 {
            scenario.add_real_card(player, "Grizzly Bears", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());

    for _ in 0..20 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.act(GameAction::PassPriority).unwrap();
    }
    let WaitingFor::TriggerTargetSelection { target_slots, .. } = &runner.state().waiting_for
    else {
        panic!(
            "the first-main-phase trigger must prompt for its target: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    let [slot] = target_slots.as_slice() else {
        panic!("one target slot: {target_slots:?}");
    };
    let offered: HashSet<TargetRef> = slot.legal_targets.iter().cloned().collect();
    assert_eq!(offered, objects(&[taskmaster, bears, giant]));
    assert!(!offered.contains(&TargetRef::Object(ring)));

    choose(&mut runner, giant);
    runner.advance_until_stack_empty();
    assert_resolved(&runner);
    evaluate_layers(runner.state_mut());
    let copy = &runner.state().objects[&taskmaster];
    assert_eq!(copy.name, "Taskmaster, Mercenary Mimic");
    assert_eq!(
        (copy.power(Reader::Outside), copy.toughness(Reader::Outside)),
        (Some(3), Some(3))
    );
    assert!(copy.card_types.supertypes.contains(&Supertype::Legendary));
    assert_eq!(runner.state().objects[&giant].zone, Zone::Graveyard);
}

/// CR 109.2 + CR 109.2a: Kami of Mourning ("target creature you control or
/// creature card in your graveyard") and Savior of Ollenbock ("up to one other
/// target creature from the battlefield or creature card from a graveyard")
/// lower to an `Or` of zone-scoped legs. Savior's target reaches the
/// declared-target fallback that reads "other target". Neither card has a
/// reachable runtime path here: Kami's perpetual grant is unverified and
/// Savior's training trigger is unrecognized.
#[test]
fn kami_and_savior_targets_lower_to_zone_scoped_legs() {
    let db = db();
    let graveyard = FilterProp::InZone {
        zone: Zone::Graveyard,
    };
    let battlefield = FilterProp::InZone {
        zone: Zone::Battlefield,
    };
    for (name, expected) in [
        (
            "Kami of Mourning",
            vec![
                TypedFilter::creature()
                    .controller(ControllerRef::You)
                    .properties(vec![battlefield.clone()]),
                TypedFilter::creature()
                    .controller(ControllerRef::You)
                    .properties(vec![graveyard.clone()]),
            ],
        ),
        (
            "Savior of Ollenbock",
            vec![
                TypedFilter::creature().properties(vec![FilterProp::Another, battlefield.clone()]),
                TypedFilter::creature().properties(vec![graveyard.clone()]),
            ],
        ),
    ] {
        let face = db
            .get_face_by_name(name)
            .unwrap_or_else(|| panic!("{name} in the fixture"));
        let target = face
            .triggers
            .iter()
            .find_map(|trigger| trigger.execute.as_deref())
            .and_then(|execute| execute.effect.target_filter())
            .unwrap_or_else(|| panic!("{name}: the first trigger declares a target"));
        assert_eq!(
            target,
            &TargetFilter::Or {
                filters: expected.into_iter().map(TargetFilter::Typed).collect(),
            },
            "{name}"
        );
    }
}
