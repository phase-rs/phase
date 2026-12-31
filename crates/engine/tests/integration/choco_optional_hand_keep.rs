//! Choco, Seeker of Paradise: the optional bare hand keep is declinable.
//!
//! CARD TEXT (Choco, Seeker of Paradise, 3/5 legendary Bird, Scryfall-verified):
//! "Whenever one or more Birds you control attack, look at that many cards
//! from the top of your library. You may put one of them into your hand. Then
//! put any number of land cards from among them onto the battlefield tapped
//! and the rest into your graveyard."
//! "Landfall — Whenever a land you control enters, Choco gets +1/+0 until end
//! of turn."
//!
//! Before the fix the bare "you may put one of them into your hand" arm
//! lowered to a mandatory `Exactly(1)` keep, so declining the hand pick was
//! rejected with `InvalidAction` even though the card says "you may". The fix
//! keys the bare arm on the parsed verb prefix (`Up` iff "you may"), and the
//! existing `up_to` submit gate accepts the empty selection.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones::create_object;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db as load_db;

/// Verbatim Oracle text — a paraphrase can take a different parser branch and
/// go green while the real card stays broken.
const CHOCO_ORACLE: &str = "Whenever one or more Birds you control attack, look at that many cards from the top of your library. You may put one of them into your hand. Then put any number of land cards from among them onto the battlefield tapped and the rest into your graveyard.\nLandfall — Whenever a land you control enters, Choco gets +1/+0 until end of turn.";

/// Put a plain land card into P0's library. `create_object` appends to the
/// library's back, so the first-added card is the top of the library.
/// Land-typed mirror of `wakanda_double_keep.rs`'s `add_library_creature`.
fn add_library_land(runner: &mut GameRunner, name: &str) -> ObjectId {
    let card_id = CardId(runner.state().next_object_id);
    let id = create_object(
        runner.state_mut(),
        card_id,
        P0,
        name.to_string(),
        Zone::Library,
    );
    let obj = runner.state_mut().objects.get_mut(&id).unwrap();
    obj.card_types.core_types.push(CoreType::Land);
    id
}

/// Put a plain creature card into P0's library (top-first, as above).
fn add_library_creature(runner: &mut GameRunner, name: &str) -> ObjectId {
    let card_id = CardId(runner.state().next_object_id);
    let id = create_object(
        runner.state_mut(),
        card_id,
        P0,
        name.to_string(),
        Zone::Library,
    );
    let obj = runner.state_mut().objects.get_mut(&id).unwrap();
    obj.card_types.core_types.push(CoreType::Creature);
    id
}

/// Add Choco itself to P0's battlefield.
fn add_choco(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Choco, Seeker of Paradise", 3, 5, CHOCO_ORACLE)
        .with_subtypes(vec!["Bird"])
        .id()
}

/// Declare `attackers` against P1 from P0's precombat main phase (mirrors
/// `ability_triggered_observer.rs`'s attack helper).
fn attack(runner: &mut GameRunner, attackers: &[ObjectId]) {
    runner.advance_to_combat();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ),
        "expected the declare-attackers prompt, got {:?}",
        runner.state().waiting_for
    );
    let attacks: Vec<_> = attackers
        .iter()
        .map(|id| (*id, AttackTarget::Player(P1)))
        .collect();
    runner
        .declare_attackers(&attacks)
        .expect("attack declaration is accepted");
}

/// CR 608.2d + CR 701.20e: THE REGRESSION TEST. Choco attacks alone, looks at
/// a Forest, declines the optional hand keep (the empty submit is accepted
/// with an eligible card present), then puts the Forest onto the battlefield
/// tapped. Before the fix the empty submit was rejected (`Exactly(1)` gate).
#[test]
fn choco_decline_hand_keep_puts_forest_tapped() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let choco = add_choco(&mut scenario);
    let mut runner = scenario.build();

    let forest = add_library_land(&mut runner, "Forest");
    let sentinel = add_library_creature(&mut runner, "Deep Sentinel");

    attack(&mut runner, &[choco]);
    runner.advance_until_stack_empty();

    // Stage 1: the optional hand keep over the one looked-at card.
    let looked_at = match &runner.state().waiting_for {
        WaitingFor::DigChoice {
            player,
            cards,
            keep_count,
            up_to,
            selectable_cards,
            kept_destination,
            ..
        } => {
            assert_eq!(*player, P0, "Choco's controller looks and chooses");
            assert_eq!(cards.len(), 1, "one Bird attacked, so look at one");
            assert_eq!(*keep_count, 1);
            assert!(*up_to, "the hand keep is optional");
            assert_eq!(*kept_destination, Some(Zone::Hand));
            assert_eq!(cards[0], forest);
            assert!(
                selectable_cards.contains(&forest),
                "the Forest is eligible for the declined keep"
            );
            cards.clone()
        }
        other => panic!("expected the hand-keep DigChoice, got {other:?}"),
    };
    assert_eq!(looked_at, vec![forest]);

    // Decline: the empty submit must be accepted with an eligible card present.
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("declining the optional hand keep must be accepted");

    // Stage 2: the land keep over the remainder.
    match &runner.state().waiting_for {
        WaitingFor::DigChoice {
            cards,
            selectable_cards,
            kept_destination,
            enter_tapped,
            ..
        } => {
            assert_eq!(*cards, vec![forest], "the declined card stays in the pile");
            assert_eq!(*kept_destination, Some(Zone::Battlefield));
            assert!(*enter_tapped, "the land keep enters tapped");
            assert!(
                selectable_cards.contains(&forest),
                "the Forest is land-selectable"
            );
        }
        other => panic!("expected the land-keep DigChoice, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards {
            cards: vec![forest],
        })
        .expect("keeping the Forest must be accepted");

    // The Forest entering tapped fires Choco's landfall; drain to
    // Priority-empty.
    runner.advance_until_stack_empty();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty(),
        "stack drained to Priority-empty, got {:?} with {} on the stack",
        runner.state().waiting_for,
        runner.state().stack.len()
    );

    let st = runner.state();
    assert_eq!(
        st.objects[&forest].zone,
        Zone::Battlefield,
        "Forest entered"
    );
    assert!(st.objects[&forest].tapped, "Forest entered tapped");
    assert_eq!(
        st.objects[&sentinel].zone,
        Zone::Library,
        "the card below the window is untouched"
    );
    for id in &looked_at {
        assert_ne!(
            st.objects[id].zone,
            Zone::Graveyard,
            "no looked-at card hits the graveyard here"
        );
    }

    // Choco's landfall resolved: 3/5 becomes 4/5 until end of turn.
    engine::game::layers::evaluate_layers(runner.state_mut());
    let choco_obj = &runner.state().objects[&choco];
    assert_eq!(
        choco_obj.power(Reader::Outside),
        Some(4),
        "landfall +1/+0 resolved"
    );
    assert_eq!(choco_obj.toughness(Reader::Outside), Some(5));
}

/// Hostile: two Birds attack, so look at two. Decline the hand keep, take the
/// Forest via the land prompt, and the leftover hits the graveyard — the
/// non-empty rest assertion the look-at-1 main case cannot carry.
#[test]
fn choco_two_birds_look_at_two_with_graveyard_rest() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let choco = add_choco(&mut scenario);
    let crow = scenario
        .add_creature(P0, "Storm Crow", 1, 2)
        .with_subtypes(vec!["Bird"])
        .id();
    let mut runner = scenario.build();

    let forest = add_library_land(&mut runner, "Forest");
    let bear = add_library_creature(&mut runner, "Grizzly Bears");
    let sentinel = add_library_creature(&mut runner, "Deep Sentinel");

    attack(&mut runner, &[choco, crow]);
    runner.advance_until_stack_empty();

    match &runner.state().waiting_for {
        WaitingFor::DigChoice {
            cards,
            keep_count,
            up_to,
            selectable_cards,
            ..
        } => {
            assert_eq!(cards.len(), 2, "two Birds attacked, so look at two");
            assert_eq!(*keep_count, 1);
            assert!(*up_to, "the hand keep is optional");
            assert!(selectable_cards.contains(&forest));
            assert!(selectable_cards.contains(&bear));
        }
        other => panic!("expected the hand-keep DigChoice, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("declining the optional hand keep must be accepted");

    match &runner.state().waiting_for {
        WaitingFor::DigChoice {
            cards,
            selectable_cards,
            kept_destination,
            ..
        } => {
            assert_eq!(cards.len(), 2, "both declined cards stay in the pile");
            assert_eq!(*kept_destination, Some(Zone::Battlefield));
            assert!(
                selectable_cards.contains(&forest),
                "the Forest is land-selectable"
            );
            assert!(
                !selectable_cards.contains(&bear),
                "the non-land is not land-selectable"
            );
        }
        other => panic!("expected the land-keep DigChoice, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards {
            cards: vec![forest],
        })
        .expect("keeping the Forest must be accepted");
    runner.advance_until_stack_empty();

    let st = runner.state();
    assert_eq!(st.objects[&forest].zone, Zone::Battlefield);
    assert!(st.objects[&forest].tapped, "Forest entered tapped");
    assert_eq!(
        st.objects[&bear].zone,
        Zone::Graveyard,
        "the unkept remainder hits the graveyard"
    );
    assert_eq!(
        st.objects[&sentinel].zone,
        Zone::Library,
        "the card below the window is untouched"
    );
    assert!(
        matches!(st.waiting_for, WaitingFor::Priority { .. }) && st.stack.is_empty(),
        "stack drained to Priority-empty"
    );
}

/// Hostile: a Bird plus a non-Bird attack, so only the Bird counts — look at
/// one, decline, and complete the dig over the single card.
#[test]
fn choco_bird_plus_non_bird_counts_birds_only() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let choco = add_choco(&mut scenario);
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();

    let forest = add_library_land(&mut runner, "Forest");
    let spare = add_library_creature(&mut runner, "Spare Bear");
    let sentinel = add_library_creature(&mut runner, "Deep Sentinel");

    attack(&mut runner, &[choco, bears]);
    runner.advance_until_stack_empty();

    match &runner.state().waiting_for {
        WaitingFor::DigChoice { cards, .. } => {
            assert_eq!(cards.len(), 1, "one Bird attacked, so look at one");
            assert_eq!(cards[0], forest);
        }
        other => panic!("expected the hand-keep DigChoice, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("declining the optional hand keep must be accepted");
    runner
        .act(GameAction::SelectCards {
            cards: vec![forest],
        })
        .expect("keeping the Forest must be accepted");
    runner.advance_until_stack_empty();

    let st = runner.state();
    assert_eq!(st.objects[&forest].zone, Zone::Battlefield);
    assert!(st.objects[&forest].tapped, "Forest entered tapped");
    assert_eq!(
        st.objects[&spare].zone,
        Zone::Library,
        "the unlooked-at card stays"
    );
    assert_eq!(
        st.objects[&sentinel].zone,
        Zone::Library,
        "the card below the window is untouched"
    );
}

/// CR 608.2d + CR 701.20e: the accept path — take the hand pick, then the
/// land prompt sequences over the remainder. Order-reversed hostile of the
/// decline path (remainder semantics both ways).
#[test]
fn choco_accept_hand_keep_then_land_keep() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let choco = add_choco(&mut scenario);
    let crow = scenario
        .add_creature(P0, "Storm Crow", 1, 2)
        .with_subtypes(vec!["Bird"])
        .id();
    let mut runner = scenario.build();

    let bear = add_library_creature(&mut runner, "Grizzly Bears");
    let forest = add_library_land(&mut runner, "Forest");
    let sentinel = add_library_creature(&mut runner, "Deep Sentinel");

    attack(&mut runner, &[choco, crow]);
    runner.advance_until_stack_empty();

    // Take the creature to hand, leaving the Forest in the pile.
    match &runner.state().waiting_for {
        WaitingFor::DigChoice {
            cards,
            up_to,
            selectable_cards,
            kept_destination,
            ..
        } => {
            assert_eq!(cards.len(), 2, "two Birds attacked, so look at two");
            assert!(*up_to, "the hand keep is optional");
            assert_eq!(*kept_destination, Some(Zone::Hand));
            assert!(
                selectable_cards.contains(&bear),
                "the creature is eligible for the hand keep"
            );
        }
        other => panic!("expected the hand-keep DigChoice, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards { cards: vec![bear] })
        .expect("taking the hand pick must be accepted");

    // The land prompt sequences over the remainder unconditionally.
    match &runner.state().waiting_for {
        WaitingFor::DigChoice {
            cards,
            selectable_cards,
            kept_destination,
            ..
        } => {
            assert_eq!(*cards, vec![forest], "the hand pick left the remainder");
            assert_eq!(*kept_destination, Some(Zone::Battlefield));
            assert!(
                selectable_cards.contains(&forest),
                "the Forest is land-selectable"
            );
        }
        other => panic!("expected the land-keep DigChoice, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards {
            cards: vec![forest],
        })
        .expect("keeping the Forest must be accepted");
    runner.advance_until_stack_empty();

    let st = runner.state();
    assert_eq!(st.objects[&bear].zone, Zone::Hand);
    assert_eq!(st.objects[&forest].zone, Zone::Battlefield);
    assert!(st.objects[&forest].tapped, "Forest entered tapped");
    assert_eq!(
        st.objects[&sentinel].zone,
        Zone::Library,
        "the card below the window is untouched"
    );
    assert!(
        matches!(st.waiting_for, WaitingFor::Priority { .. }) && st.stack.is_empty(),
        "stack drained to Priority-empty"
    );
}

/// The hand pick takes the only land: the land prompt still sequences over
/// the (empty) remainder, and selecting none completes the dig. No land
/// entered, so no landfall fires and Choco stays 3/5.
#[test]
fn choco_hand_takes_only_land_leaves_empty_land_prompt() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let choco = add_choco(&mut scenario);
    let mut runner = scenario.build();

    let forest = add_library_land(&mut runner, "Forest");
    let sentinel = add_library_creature(&mut runner, "Deep Sentinel");

    attack(&mut runner, &[choco]);
    runner.advance_until_stack_empty();

    match &runner.state().waiting_for {
        WaitingFor::DigChoice { cards, .. } => {
            assert_eq!(cards.len(), 1, "one Bird attacked, so look at one");
        }
        other => panic!("expected the hand-keep DigChoice, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards {
            cards: vec![forest],
        })
        .expect("taking the Forest to hand must be accepted");

    // The land prompt is raised over the empty remainder.
    match &runner.state().waiting_for {
        WaitingFor::DigChoice {
            cards,
            kept_destination,
            ..
        } => {
            assert!(cards.is_empty(), "remainder is empty, got {cards:?}");
            assert_eq!(*kept_destination, Some(Zone::Battlefield));
        }
        other => panic!("expected the land-keep DigChoice, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("selecting none of the empty remainder must be accepted");
    runner.advance_until_stack_empty();

    let st = runner.state();
    assert_eq!(st.objects[&forest].zone, Zone::Hand);
    assert_eq!(
        st.objects[&sentinel].zone,
        Zone::Library,
        "the card below the window is untouched"
    );
    assert!(
        matches!(st.waiting_for, WaitingFor::Priority { .. }) && st.stack.is_empty(),
        "stack drained to Priority-empty"
    );

    // No land entered, so no landfall fired: Choco stays 3/5.
    engine::game::layers::evaluate_layers(runner.state_mut());
    let choco_obj = &runner.state().objects[&choco];
    assert_eq!(choco_obj.power(Reader::Outside), Some(3));
    assert_eq!(choco_obj.toughness(Reader::Outside), Some(5));
}

fn dig_offer(runner: &GameRunner) -> (Vec<ObjectId>, usize, Option<Zone>) {
    match runner.state().waiting_for.clone() {
        WaitingFor::DigChoice {
            selectable_cards,
            keep_count,
            kept_destination,
            ..
        } => (selectable_cards, keep_count, kept_destination),
        other => panic!("expected DigChoice, got {other:?}"),
    }
}

/// CR 608.2c + CR 800.4a + CR 614.17d: the land keep is judged when it is applied, so once the
/// Grafdigger's Cage controller concedes, the looked-at Dryad Arbor can be put onto the
/// battlefield tapped.
#[test]
fn choco_land_keep_takes_a_caged_land_creature_once_the_cage_leaves() {
    const P2: PlayerId = PlayerId(2);
    let db = load_db().expect("fixture db");
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let choco = add_choco(&mut scenario);
    scenario.add_real_card(P2, "Grafdigger's Cage", Zone::Battlefield, db);
    let arbor = scenario.add_real_card(P0, "Dryad Arbor", Zone::Library, db);
    let below = scenario.add_real_card(P0, "Forest", Zone::Library, db);
    let mut runner = scenario.build();

    attack(&mut runner, &[choco]);
    runner.advance_until_stack_empty();
    let (selectable, _, destination) = dig_offer(&runner);
    assert_eq!(destination, Some(Zone::Hand));
    assert_eq!(selectable, vec![arbor], "the hand keep is not entry-gated");
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("decline the hand keep");

    assert_eq!(dig_offer(&runner), (vec![], 0, Some(Zone::Battlefield)));
    let WaitingFor::DigChoice { entry_withheld, .. } = runner.state().waiting_for.clone() else {
        unreachable!();
    };
    assert_eq!(
        entry_withheld.map(|withheld| withheld.cards),
        Some(vec![arbor])
    );
    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("concede");
    assert_eq!(
        dig_offer(&runner),
        (vec![arbor], 1, Some(Zone::Battlefield))
    );
    runner
        .act(GameAction::SelectCards { cards: vec![arbor] })
        .expect("keep the Arbor");
    runner.advance_until_stack_empty();
    let st = runner.state();
    assert_eq!(st.objects[&arbor].zone, Zone::Battlefield);
    assert!(st.objects[&arbor].tapped, "the Arbor entered tapped");
    assert_eq!(st.objects[&below].zone, Zone::Library);
}
