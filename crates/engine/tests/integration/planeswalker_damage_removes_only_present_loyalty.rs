//! CR 120.3c + CR 609.3: damage to a planeswalker removes that many loyalty
//! counters, but only as many as are present; CR 704.5i then puts it into the
//! graveyard.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const TIBALT: &str = "[+1]: Draw a card, then discard a card at random.\n[−4]: Tibalt deals damage equal to the number of cards in target player's hand to that player.\n[−6]: Gain control of all creatures until end of turn. Untap them. They gain haste until end of turn.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";

#[test]
fn lightning_bolt_removes_exactly_tibalts_two_loyalty_counters() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let tibalt = scenario
        .add_planeswalker_from_oracle(P1, "Tibalt, the Fiend-Blooded", "Tibalt", 2, TIBALT)
        .id();
    let bolt = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT)
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(bolt).target_object(tibalt).resolve();

    let removed: Vec<(CounterType, u32)> = outcome
        .events()
        .iter()
        .filter_map(|event| match event {
            GameEvent::CounterRemoved {
                object_id,
                counter_type,
                count,
                ..
            } if *object_id == tibalt => Some((counter_type.clone(), *count)),
            _ => None,
        })
        .collect();
    assert_eq!(removed, vec![(CounterType::Loyalty, 2)]);
    assert_eq!(outcome.zone_of(tibalt), Zone::Graveyard);
    assert_eq!(
        outcome.final_waiting_for(),
        &WaitingFor::Priority { player: P0 }
    );
    assert!(outcome.state().stack.is_empty());
}
