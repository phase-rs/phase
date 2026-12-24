//! Dream Harvest: "Until end of turn, you may cast cards exiled this way without
//! paying their mana costs." binds the cards its own player-scoped exile
//! produced (CR 400.7j + CR 608.2c), granted to the spell's
//! controller for the turn.

use engine::ai_support::legal_actions;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

/// Verbatim Oracle text (MTGJSON `AtomicCards.json`, key `Dream Harvest`).
const DREAM_HARVEST: &str = "Each opponent exiles cards from the top of their library until \
they have exiled cards with total mana value 5 or greater this way. Until end of turn, you may \
cast cards exiled this way without paying their mana costs.";

fn can_cast(runner: &GameRunner, id: ObjectId) -> bool {
    legal_actions(runner.state())
        .iter()
        .any(|action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == id))
}

fn can_play_land(runner: &GameRunner, id: ObjectId) -> bool {
    legal_actions(runner.state())
        .iter()
        .any(|action| matches!(action, GameAction::PlayLand { object_id, .. } if *object_id == id))
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

struct Board {
    runner: GameRunner,
    dream_harvest: ObjectId,
    old_exile: ObjectId,
    p1_wastes: ObjectId,
    p1_instant: ObjectId,
    p1_mv3: ObjectId,
    p1_filler: ObjectId,
    p2_mv2: ObjectId,
    p2_mv3: ObjectId,
    p2_filler: ObjectId,
}

/// P0 controls no mana sources, so every cast that succeeds after Dream Harvest
/// is one made without paying its mana cost. Libraries are built bottom-first.
fn board() -> Board {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let dream_harvest = scenario
        .add_spell_to_hand_from_oracle(P0, "Dream Harvest", false, DREAM_HARVEST)
        .with_mana_cost(ManaCost::zero())
        .id();
    let old_exile = scenario
        .add_creature_to_exile(P1, "Old Exile", 1, 1)
        .with_mana_cost(ManaCost::generic(1))
        .id();

    let p1_filler = scenario
        .add_creature_to_library_top(P1, "P1 Filler", 1, 1)
        .with_mana_cost(ManaCost::generic(1))
        .id();
    let p1_mv3 = scenario
        .add_creature_to_library_top(P1, "P1 Three", 3, 3)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    let p1_instant = scenario
        .add_spell_to_library_top(P1, "P1 Instant", true)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let p1_wastes = scenario.add_land_to_library_top(P1, "Wastes").id();

    let p2_filler = scenario
        .add_creature_to_library_top(P2, "P2 Filler", 1, 1)
        .with_mana_cost(ManaCost::generic(1))
        .id();
    let p2_mv3 = scenario
        .add_creature_to_library_top(P2, "P2 Three", 3, 3)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    let p2_mv2 = scenario
        .add_creature_to_library_top(P2, "P2 Two", 2, 2)
        .with_mana_cost(ManaCost::generic(2))
        .id();

    Board {
        runner: scenario.build(),
        dream_harvest,
        old_exile,
        p1_wastes,
        p1_instant,
        p1_mv3,
        p1_filler,
        p2_mv2,
        p2_mv3,
        p2_filler,
    }
}

#[test]
fn dream_harvest_grants_its_caster_a_free_cast_of_each_card_its_exile_produced() {
    let mut b = board();
    let outcome = b.runner.cast(b.dream_harvest).resolve();
    assert_eq!(
        outcome.final_waiting_for(),
        &WaitingFor::Priority { player: P0 }
    );
    assert!(b.runner.state().stack.is_empty());

    // Each opponent exiled until the total mana value reached 5.
    for id in [b.p1_wastes, b.p1_instant, b.p1_mv3, b.p2_mv2, b.p2_mv3] {
        assert_eq!(zone(&b.runner, id), Zone::Exile);
    }
    assert_eq!(zone(&b.runner, b.p1_filler), Zone::Library);
    assert_eq!(zone(&b.runner, b.p2_filler), Zone::Library);

    // The caster may cast every nonland card either opponent exiled.
    for id in [b.p1_instant, b.p1_mv3, b.p2_mv2, b.p2_mv3] {
        assert!(can_cast(&b.runner, id), "P0 should be able to cast {id:?}");
    }
    // CR 305.1: a land is played as a special action, never cast; the grant is a cast.
    assert!(!can_cast(&b.runner, b.p1_wastes));
    assert!(!can_play_land(&b.runner, b.p1_wastes));
    // The grant names this resolution's exile, not whatever an opponent already had there.
    assert!(!can_cast(&b.runner, b.old_exile));

    // CR 118.9: with no mana sources, the casts resolve only because the cost is waived.
    for id in [b.p1_mv3, b.p2_mv2] {
        let cast = b.runner.cast(id).resolve();
        assert_eq!(
            cast.final_waiting_for(),
            &WaitingFor::Priority { player: P0 }
        );
        assert_eq!(zone(&b.runner, id), Zone::Battlefield);
        assert_eq!(b.runner.state().objects[&id].controller, P0);
    }
}

#[test]
fn dream_harvest_grant_belongs_to_its_caster_and_ends_with_the_turn() {
    let mut b = board();
    b.runner.cast(b.dream_harvest).resolve();
    assert!(can_cast(&b.runner, b.p1_instant));

    // CR 109.5: "You" refers to Dream Harvest's controller as it resolves.
    b.runner.act(GameAction::PassPriority).unwrap();
    assert_eq!(
        b.runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    assert!(!can_cast(&b.runner, b.p1_instant));

    // CR 611.2a + CR 514.2: the "until end of turn" grant ends in cleanup, so on
    // P1's turn the still-exiled instant is no longer castable by P0.
    b.runner.advance_to_upkeep();
    while b.runner.state().waiting_for != (WaitingFor::Priority { player: P0 }) {
        b.runner.act(GameAction::PassPriority).unwrap();
    }
    assert_eq!(b.runner.state().active_player, P1);
    assert_eq!(zone(&b.runner, b.p1_instant), Zone::Exile);
    assert!(!can_cast(&b.runner, b.p1_instant));
}
