//! The display derivation writes an object only when a derived value changes, so an object whose
//! derived values already hold stays shared with every clone of the state.

use engine::game::derived::derive_display_state;
use engine::game::public_state::finalize_public_state;
use engine::game::scenario::{GameScenario, P0};
use engine::types::game_state::{GameState, PublicStateDirty};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaPip};

const THASSA: &str = "Indestructible\nAs long as your devotion to blue is less than five, Thassa isn't a creature. (Each {U} in the mana costs of permanents you control counts toward your devotion to blue.)\nAt the beginning of your upkeep, scry 1.\n{1}{U}: Target creature you control can't be blocked this turn.";

fn shared(before: &GameState, state: &GameState, id: ObjectId) -> bool {
    before.objects.shares_object_with(&state.objects, id)
}

/// CR 302.6 + CR 605.3a + CR 903.8 + CR 602.5: with every object marked dirty, the derivation
/// visits a Saproling token, a Forest and Thassa, God of the Sea (a blue commander whose devotion
/// and tax it derives) and leaves each shared when its values already hold. A stale mana display
/// on the Forest, and on Llanowar Elves ("{T}: Add {G}.") in the graveyard, is rewritten.
#[test]
fn derive_display_state_writes_only_changed_objects() {
    let mut scenario = GameScenario::new();
    let saproling = scenario.add_creature(P0, "Saproling", 1, 1).id();
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let thassa = {
        let mut thassa =
            scenario.add_creature_from_oracle(P0, "Thassa, God of the Sea", 5, 5, THASSA);
        thassa
            .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}"))
            .commander();
        thassa.id()
    };
    let elves = scenario
        .add_creature_to_graveyard(P0, "Llanowar Elves", 1, 1)
        .from_oracle_text("{T}: Add {G}.")
        .id();
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.objects.get_mut(&saproling).unwrap().is_token = true;
    finalize_public_state(state);
    let derived = &state.objects[&thassa];
    assert!(
        derived.devotion.is_some() && derived.commander_tax.is_some(),
        "reach: the devotion and tax sites ran on Thassa"
    );

    let before = state.clone();
    state.public_state_dirty = PublicStateDirty::all_dirty();
    derive_display_state(state);
    for id in [saproling, forest, thassa] {
        assert!(shared(&before, state, id), "{id:?} was rewritten");
    }

    state.objects.get_mut(&forest).unwrap().has_mana_ability = false;
    state.objects.get_mut(&elves).unwrap().has_mana_ability = true;
    let before = state.clone();
    derive_display_state(state);
    assert!(!shared(&before, state, forest) && !shared(&before, state, elves));
    let (forest, elves_object) = (&state.objects[&forest], &state.objects[&elves]);
    assert!(forest.has_mana_ability);
    assert_eq!(
        forest.available_mana_pips,
        vec![ManaPip::Color(ManaColor::Green)]
    );
    assert!(!elves_object.has_mana_ability);
    assert!(shared(&before, state, saproling) && shared(&before, state, thassa));
}
