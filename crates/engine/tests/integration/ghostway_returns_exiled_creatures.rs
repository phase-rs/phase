//! Issue #10255: Ghostway ("Exile each creature you control. Return those cards
//! to the battlefield under their owner's control at the beginning of the next
//! end step.") never returned the exiled creatures.
//!
//! "Each creature you control" is not a target, so a delayed payload that kept
//! a `ParentTarget` referent had nothing to bind and moved nothing. The plural
//! demonstrative "those cards" names the set Ghostway's own exile published
//! (CR 608.2c), exactly as Golden Argosy's "Return them" does, so the parser
//! emits the tracked-set operand and delayed-trigger creation pins each
//! published exile arrival (CR 603.7c). A card that leaves exile and is exiled
//! again is a new object and stays where it is (CR 400.7 + CR 603.7c), and a
//! Ghostway that exiled nothing returns nothing.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{Effect, TargetFilter};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

/// Ghostway's printed Oracle text (RVR, instant, {2}{W}).
const GHOSTWAY: &str = "Exile each creature you control. Return those cards to the battlefield under their owner's control at the beginning of the next end step.";

fn pool(colors: &[ManaType]) -> Vec<ManaUnit> {
    colors
        .iter()
        .map(|color| ManaUnit::new(*color, ObjectId(0), false, vec![]))
        .collect()
}

fn ghostway_pool() -> Vec<ManaUnit> {
    pool(&[ManaType::Colorless, ManaType::Colorless, ManaType::White])
}

fn add_bear(scenario: &mut GameScenario, owner: PlayerId, controller: PlayerId) -> ObjectId {
    scenario
        .add_creature(owner, "Grizzly Bears", 2, 2)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
        .with_subtypes(vec!["Bear"])
        .controlled_by(controller)
        .id()
}

fn add_ghostway(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, "Ghostway", true, GHOSTWAY)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{W}"))
        .id()
}

fn assert_zone(runner: &GameRunner, id: ObjectId, zone: Zone, why: &str) {
    assert_eq!(runner.state().objects[&id].zone, zone, "{why}");
}

/// Pass priority and skip combat until the next end step begins. Stops as
/// soon as the end step is reached, so its delayed triggers are still on the
/// stack.
fn advance_to_end_step(runner: &mut GameRunner) {
    for _ in 0..200 {
        if runner.state().phase == Phase::End {
            return;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            other => panic!("unexpected prompt while driving: {other:?}"),
        };
        runner.act(action).expect("driver action accepted");
    }
    panic!("never reached the end step");
}

/// The installed delayed return reads Ghostway's own published set and pins
/// one exile arrival per creature it exiled.
fn assert_delayed_return_pins(runner: &GameRunner, exiled: &[ObjectId]) {
    let [delayed] = runner.state().delayed_triggers.as_slice() else {
        panic!(
            "Ghostway installs exactly one delayed return: {:?}",
            runner.state().delayed_triggers
        );
    };
    assert!(
        matches!(
            &delayed.ability.effect,
            Effect::ChangeZoneAll {
                origin: Some(Zone::Exile),
                destination: Zone::Battlefield,
                target: TargetFilter::TrackedSet { .. },
                ..
            }
        ),
        "the delayed return names the published set: {:?}",
        delayed.ability.effect
    );
    let mut expected: Vec<ObjectIncarnationRef> = exiled
        .iter()
        .map(|id| ObjectIncarnationRef::of(*id, runner.state().objects[id].incarnation))
        .collect();
    let mut pins = delayed.ability.target_incarnations.clone();
    expected.sort_by_key(|pin| pin.object_id);
    pins.sort_by_key(|pin| pin.object_id);
    assert_eq!(pins, expected, "each exile arrival is pinned at creation");
}

/// CR 603.7a + CR 608.2c: every creature Ghostway exiled returns at the next
/// end step under its OWNER's control — including one its caster only
/// controlled.
#[test]
fn ghostway_returns_each_exiled_creature_under_its_owners_control() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, ghostway_pool());
    let own_bear = add_bear(&mut scenario, P0, P0);
    let borrowed_bear = add_bear(&mut scenario, P1, P0);
    let ghostway = add_ghostway(&mut scenario, P0);
    let mut runner = scenario.build();
    assert_eq!(runner.state().objects[&borrowed_bear].owner, P1);
    assert_eq!(runner.state().objects[&borrowed_bear].controller, P0);

    runner.cast(ghostway).resolve();
    for bear in [own_bear, borrowed_bear] {
        assert_zone(&runner, bear, Zone::Exile, "Ghostway exiles each creature");
    }
    assert_delayed_return_pins(&runner, &[own_bear, borrowed_bear]);

    advance_to_end_step(&mut runner);
    runner.advance_until_stack_empty();
    assert!(runner.state().delayed_triggers.is_empty());
    for (bear, owner) in [(own_bear, P0), (borrowed_bear, P1)] {
        assert_zone(
            &runner,
            bear,
            Zone::Battlefield,
            "Ghostway returns the exiled bear at the next end step",
        );
        assert_eq!(
            runner.state().objects[&bear].controller,
            owner,
            "the bear returns under its owner's control"
        );
    }
}

/// CR 400.7 + CR 603.7c: a card that left exile and was exiled again by
/// another effect is a new object, so Ghostway's return leaves it in exile and
/// returns only the untouched card.
#[test]
fn ghostway_leaves_a_reexiled_card_in_exile() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Plains", "Plains"]);
    let mut mana = ghostway_pool();
    mana.extend(pool(&[ManaType::White, ManaType::Black]));
    scenario.with_mana_pool(P0, mana);
    let untouched = add_bear(&mut scenario, P0, P0);
    let reexiled = add_bear(&mut scenario, P0, P0);
    let ghostway = add_ghostway(&mut scenario, P0);
    let pull = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Pull from Eternity",
            true,
            "Put target face-up exiled card into its owner's graveyard.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
        .id();
    let cremate = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Cremate",
            true,
            "Exile target card from a graveyard.\nDraw a card.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{B}"))
        .id();
    let mut runner = scenario.build();

    runner.cast(ghostway).resolve();
    let ghostway_arrival = runner.state().objects[&reexiled].incarnation;
    assert_delayed_return_pins(&runner, &[untouched, reexiled]);

    let result = runner.cast(pull).target_object(reexiled).resolve();
    assert_eq!(result.zone_of(reexiled), Zone::Graveyard);
    let result = runner.cast(cremate).target_object(reexiled).resolve();
    assert_eq!(result.zone_of(reexiled), Zone::Exile);
    assert_ne!(
        result.state().objects[&reexiled].incarnation,
        ghostway_arrival,
        "Cremate's exile is a new object"
    );

    advance_to_end_step(&mut runner);
    runner.advance_until_stack_empty();
    assert!(runner.state().delayed_triggers.is_empty());
    assert_zone(
        &runner,
        untouched,
        Zone::Battlefield,
        "the card Ghostway exiled returns",
    );
    assert_zone(
        &runner,
        reexiled,
        Zone::Exile,
        "the card Cremate exiled is not one Ghostway exiled",
    );
}

/// CR 603.3b + CR 608.2c: a Ghostway that exiled nothing names an empty set.
/// Its trigger resolves first (APNAP: the nonactive player's trigger goes on
/// the stack last) and must not return the card the other Ghostway exiled;
/// that card returns when its own Ghostway's trigger resolves.
#[test]
fn empty_ghostway_does_not_return_another_ghostways_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, ghostway_pool());
    scenario.with_mana_pool(P1, ghostway_pool());
    let bear = add_bear(&mut scenario, P0, P0);
    let active_ghostway = add_ghostway(&mut scenario, P0);
    let empty_ghostway = add_ghostway(&mut scenario, P1);
    let mut runner = scenario.build();

    runner.cast(active_ghostway).resolve();
    assert_zone(&runner, bear, Zone::Exile, "the active Ghostway exiles");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    runner
        .act(GameAction::PassPriority)
        .expect("active player passes");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    runner.cast(empty_ghostway).resolve();
    assert_eq!(runner.state().delayed_triggers.len(), 2);
    assert_zone(&runner, bear, Zone::Exile, "P1 controls no creature");

    advance_to_end_step(&mut runner);
    let controllers: Vec<PlayerId> = runner
        .state()
        .stack
        .iter()
        .map(|entry| entry.controller)
        .collect();
    assert_eq!(
        controllers.len(),
        2,
        "both delayed returns trigger at the end step"
    );
    assert_eq!(
        runner.state().stack.last().map(|entry| entry.controller),
        Some(P1),
        "the nonactive player's trigger is on top"
    );

    runner.pass_both_players();
    assert_eq!(runner.state().stack.len(), 1, "the empty return resolved");
    assert_eq!(runner.state().stack[0].controller, P0);
    assert_zone(
        &runner,
        bear,
        Zone::Exile,
        "the empty Ghostway returns nothing",
    );

    runner.advance_until_stack_empty();
    assert_zone(
        &runner,
        bear,
        Zone::Battlefield,
        "the Ghostway that exiled the bear returns it",
    );
    assert_eq!(runner.state().objects[&bear].controller, P0);
}
