//! Runtime witness for CR 608.2c: a leading "if <state gate>, A, B, and C"
//! body applies ALL of its instructions once the gate holds as the clause
//! begins, even when instruction A changes the value the gate reads.
//!
//! CR 608.2c: the controller of a spell or ability follows its instructions in
//! the order written, and the clause's "if" is checked once, as the clause
//! begins. Both cards below exercise the same engine seam —
//! `settle_shared_continuation_gate` in `crates/engine/src/game/effects/mod.rs`
//! — where the FIRST gated instruction destroys the gate's own antecedent:
//!
//! * Hostile Hostel — "remove those counters, transform it, then untap it":
//!   clearing the soul counters must not stop the transform and untap that
//!   follow in the same gated body.
//! * Treasure Map — "remove those counters, transform this artifact, and
//!   create three Treasure tokens": clearing the landmark counters must not
//!   stop the transform and tokens that follow in the same gated body.
//!
//! Both cards are loaded from the committed card database (`add_real_card`),
//! including their printed back faces: Treasure Cove and Creeping Inn (3/7).
//! `treasure_map_landmark_transform.rs` exercises the same Treasure Map seam
//! against a hand-built copy of the card.

use engine::database::card_db::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::Effect;
use engine::types::actions::GameAction;
use engine::types::counter::{parse_counter_type, CounterType};
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn db() -> &'static CardDatabase {
    shared_card_db().expect("the committed integration card fixture is present")
}

/// CR 122.1: the custom counter kind the activation counts.
fn soul_counter() -> CounterType {
    parse_counter_type("soul")
}

/// The index of the one activated ability whose effect satisfies `predicate`.
fn ability_index_where(
    state: &GameState,
    source: ObjectId,
    predicate: impl Fn(&Effect) -> bool,
) -> usize {
    state
        .objects
        .get(&source)
        .expect("the source is on the battlefield")
        .abilities
        .iter()
        .position(|ability| predicate(ability.effect.as_ref()))
        .unwrap_or_else(|| panic!("no matching activated ability on {source:?}"))
}

fn counter_count(state: &GameState, object: ObjectId, kind: &CounterType) -> u32 {
    state.objects[&object]
        .counters
        .get(kind)
        .copied()
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Hostile Hostel
// ---------------------------------------------------------------------------

/// P0 controls an untapped Hostile Hostel (with `prior` soul counters), one
/// sacrificeable creature, and the {1} to activate.
fn hostel_board(prior: u32) -> (GameRunner, ObjectId, ObjectId, usize) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let hostel = scenario.add_real_card(P0, "Hostile Hostel", Zone::Battlefield, db());
    // Synthetic fictional creature: the sacrifice fodder is not a printed card.
    let fodder = scenario.add_creature(P0, "Sacrificial Goat", 1, 1).id();
    if prior > 0 {
        scenario.with_counter(hostel, soul_counter(), prior);
    }
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        )],
    );
    let mut runner = scenario.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    let ability = ability_index_where(runner.state(), hostel, |effect| {
        matches!(effect, Effect::PutCounter { .. })
    });
    (runner, hostel, fodder, ability)
}

/// CR 608.2c: with two prior soul counters, the activation's own counter makes
/// three and the gate holds as the clause begins. Removing those counters (the
/// first gated instruction) must not make "transform it, then untap it"
/// re-read the now-empty total and skip themselves.
#[test]
fn hostel_third_soul_counter_removes_counters_transforms_and_untaps() {
    let (mut runner, hostel, fodder, ability) = hostel_board(2);
    runner
        .activate(hostel, ability)
        .pay_with(&[fodder])
        .resolve();

    {
        let object = &runner.state().objects[&hostel];
        assert!(
            object.transformed,
            "the third soul counter must transform Hostile Hostel"
        );
        assert_eq!(object.name, "Creeping Inn");
        assert_eq!(object.power, Some(3), "the back face's printed power");
        assert_eq!(
            object.toughness,
            Some(7),
            "the back face's printed toughness"
        );
        assert!(
            !object.tapped,
            "the {{T}} paid to activate must be undone by the gated 'untap it'"
        );
    }
    assert_eq!(
        counter_count(runner.state(), hostel, &soul_counter()),
        0,
        "the soul counters are removed"
    );
    assert!(
        !runner.state().battlefield.contains(&fodder),
        "the sacrifice cost was paid"
    );
}

/// Below the threshold the same body applies only its first instruction: the
/// counter is added, nothing transforms, and the land stays tapped from paying
/// its own {T} cost.
#[test]
fn hostel_second_soul_counter_only_adds_a_counter() {
    let (mut runner, hostel, fodder, ability) = hostel_board(1);
    runner
        .activate(hostel, ability)
        .pay_with(&[fodder])
        .resolve();

    let object = &runner.state().objects[&hostel];
    assert!(!object.transformed, "two counters are below the threshold");
    assert_eq!(object.name, "Hostile Hostel");
    assert_eq!(
        counter_count(runner.state(), hostel, &soul_counter()),
        2,
        "the activation's own counter is the second soul counter"
    );
    assert!(
        object.tapped,
        "below the threshold the land stays tapped from its own {{T}} cost"
    );
}

// ---------------------------------------------------------------------------
// Treasure Map
// ---------------------------------------------------------------------------

/// CR 122.1: the printed counter kind the activation counts.
fn landmark_counter() -> CounterType {
    CounterType::Generic("landmark".to_string())
}

fn treasure_token_count(state: &GameState) -> usize {
    state
        .objects
        .values()
        .filter(|object| object.is_token && object.name == "Treasure")
        .count()
}

/// P0 controls an untapped, real Treasure Map with `prior` landmark counters
/// and the {1} to activate it.
fn treasure_map_board(prior: u32) -> (GameRunner, ObjectId, usize) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let map = scenario.add_real_card(P0, "Treasure Map", Zone::Battlefield, db());
    // Synthetic fictional card: Scry 1 needs a library card to look at, otherwise
    // it completes silently and never raises `WaitingFor::ScryChoice`.
    scenario.add_card_to_library_top(P0, "Synthetic Scry Fodder");
    scenario.with_counter(map, landmark_counter(), prior);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        )],
    );
    let mut runner = scenario.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    let ability = ability_index_where(runner.state(), map, |effect| {
        matches!(effect, Effect::Scry { .. })
    });
    (runner, map, ability)
}

/// CR 701.22a: drive the activation to its conclusion, answering the Scry 1
/// prompt and returning how many times the engine offered
/// `WaitingFor::ScryChoice`. The answer submits the looked-at cards as the
/// keep-on-top set, so the seeded library card stays on top.
fn resolve_activation_answering_scry(
    runner: &mut GameRunner,
    map: ObjectId,
    ability: usize,
) -> usize {
    runner
        .act(GameAction::ActivateAbility {
            source_id: map,
            ability_index: ability,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Treasure Map's {1}, {T} activation must be payable");
    let mut scry_prompts = 0;
    for _ in 0..20 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority must be accepted");
            }
            WaitingFor::ScryChoice { cards, .. } => {
                let cards = cards.clone();
                scry_prompts += 1;
                runner
                    .act(GameAction::SelectCards { cards })
                    .expect("the looked-at card is kept on top");
            }
            other => panic!("unexpected prompt while resolving Treasure Map: {other:?}"),
        }
    }
    scry_prompts
}

/// CR 608.2c + CR 701.22a: with two prior landmark counters, the activation's
/// own counter makes three and the gate holds as the clause begins. Removing
/// those counters (the first gated instruction) must not make "transform this
/// artifact, and create three Treasure tokens" re-read the now-empty total and
/// skip themselves. The seeded library card makes the leading Scry 1 raise a
/// `ScryChoice` prompt, which the driver below answers.
#[test]
fn treasure_map_third_landmark_counter_transforms_and_makes_treasures() {
    let (mut runner, map, ability) = treasure_map_board(2);
    let scry_prompts = resolve_activation_answering_scry(&mut runner, map, ability);
    assert_eq!(
        scry_prompts, 1,
        "the seeded library card must force the Scry 1 to prompt"
    );

    {
        let object = &runner.state().objects[&map];
        assert!(
            object.transformed,
            "the third landmark counter must transform Treasure Map"
        );
        assert_eq!(object.name, "Treasure Cove");
    }
    assert_eq!(
        counter_count(runner.state(), map, &landmark_counter()),
        0,
        "the landmark counters are removed"
    );
    assert_eq!(
        treasure_token_count(runner.state()),
        3,
        "the gated body still creates three Treasure tokens"
    );
}

/// CR 608.2c: below the threshold the same body applies only its first
/// instruction — the counter is added, nothing transforms, no Treasures are
/// created.
#[test]
fn treasure_map_second_landmark_counter_does_not_transform() {
    let (mut runner, map, ability) = treasure_map_board(1);
    let scry_prompts = resolve_activation_answering_scry(&mut runner, map, ability);
    assert_eq!(
        scry_prompts, 1,
        "the seeded library card must force the Scry 1 to prompt"
    );

    let object = &runner.state().objects[&map];
    assert!(!object.transformed, "two counters are below the threshold");
    assert_eq!(object.name, "Treasure Map");
    assert_eq!(
        counter_count(runner.state(), map, &landmark_counter()),
        2,
        "the activation's own counter is the second landmark counter"
    );
    assert_eq!(treasure_token_count(runner.state()), 0);
}
