//! Hex Magic: "Exile all the cards from your hand, then draw that many cards."
//!
//! CR 406.2 + CR 400.1: the zone phrase "from your hand" fixes the population —
//! every card in the resolving controller's hand — so under CR 608.2c the
//! article in "all the cards" is English usage, not a back-reference. The
//! parser used to read "the cards" as an anaphor (`ParentTarget`), so with no
//! parent object the exile moved nothing and the draw drew nothing. CR 121.2:
//! "that many" is the number of cards the exile moved, drawn one at a time.
//!
//! These tests parse Hex Magic's verbatim Oracle text through
//! `add_spell_to_hand_from_oracle` and drive the real cast pipeline.

use std::collections::HashSet;

use engine::game::scenario::{CastOutcome, GameScenario, P0, P1};
use engine::types::ability::CastingPermission;
use engine::types::game_state::WaitingFor;
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::ObjectId;

const HEX_MAGIC: &str = "Exile all the cards from your hand, then draw that many cards. Until the \
end of your next turn, you may play cards exiled this way.";

fn has_play_from_exile_for_p0(outcome: &CastOutcome, id: ObjectId) -> bool {
    outcome.state().objects[&id].casting_permissions.iter().any(
        |p| matches!(p, CastingPermission::PlayFromExile { granted_to, .. } if *granted_to == P0),
    )
}

fn has_any_play_from_exile(outcome: &CastOutcome, id: ObjectId) -> bool {
    outcome.state().objects[&id]
        .casting_permissions
        .iter()
        .any(|p| matches!(p, CastingPermission::PlayFromExile { .. }))
}

fn p0_hand(outcome: &CastOutcome) -> HashSet<ObjectId> {
    outcome
        .state()
        .players
        .iter()
        .find(|p| p.id == P0)
        .expect("P0 exists")
        .hand
        .iter()
        .copied()
        .collect()
}

/// CR 701.13a + CR 406.2 + CR 121.2: Hex Magic exiles exactly the three cards
/// left in its controller's hand, draws exactly three (the library holds four),
/// and lets its controller play the exiled cards. The opponent's hand and
/// library, the controller's graveyard, and a card the controller already had
/// in exile are untouched; that earlier exiled card gets no play permission.
#[test]
fn hex_magic_exiles_whole_hand_and_draws_that_many() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let hex = scenario
        .add_spell_to_hand_from_oracle(P0, "Hex Magic", false, HEX_MAGIC)
        .id();
    let a = scenario.add_card_to_hand(P0, "Hand A");
    let b = scenario.add_card_to_hand(P0, "Hand B");
    let c = scenario.add_card_to_hand(P0, "Hand C");
    // Each call puts its card on top, so "Draw 1" ends on top.
    let d4 = scenario.add_card_to_library_top(P0, "Draw 4");
    let d3 = scenario.add_card_to_library_top(P0, "Draw 3");
    let d2 = scenario.add_card_to_library_top(P0, "Draw 2");
    let d1 = scenario.add_card_to_library_top(P0, "Draw 1");
    let opp_hand = scenario.add_card_to_hand(P1, "Opponent Hand");
    let opp_lib = scenario.add_card_to_library_top(P1, "Opponent Library");
    let graveyard = scenario.add_land_to_graveyard(P0, "Graveyard Card").id();
    let already_exiled = scenario.add_land_to_exile(P0, "Already Exiled").id();

    let mut runner = scenario.build();
    let outcome = runner.cast(hex).resolve();

    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "resolution must complete, got {:?}",
        outcome.final_waiting_for()
    );
    assert!(outcome.state().stack.is_empty());

    outcome.assert_zone(&[a, b, c], Zone::Exile);
    outcome.assert_zone(&[d1, d2, d3], Zone::Hand);
    outcome.assert_zone(&[d4], Zone::Library);
    assert_eq!(p0_hand(&outcome), HashSet::from([d1, d2, d3]));
    outcome.assert_zone(&[hex], Zone::Graveyard);

    outcome.assert_zone(&[opp_hand], Zone::Hand);
    outcome.assert_zone(&[opp_lib], Zone::Library);
    outcome.assert_zone(&[graveyard], Zone::Graveyard);

    for id in [a, b, c] {
        assert!(
            has_play_from_exile_for_p0(&outcome, id),
            "card {} exiled this way must be playable by P0",
            id.0
        );
    }
    assert!(!has_any_play_from_exile(&outcome, opp_hand));
    outcome.assert_zone(&[already_exiled], Zone::Exile);
    assert!(
        !has_any_play_from_exile(&outcome, already_exiled),
        "a card exiled before Hex Magic resolved was not exiled this way"
    );
}

/// CR 608.2c + CR 121.2: with nothing else in hand, Hex Magic exiles nothing
/// and "that many" is zero, so nothing is drawn. A card already in exile does
/// not become a card "exiled this way".
#[test]
fn hex_magic_with_empty_hand_draws_nothing() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let hex = scenario
        .add_spell_to_hand_from_oracle(P0, "Hex Magic", false, HEX_MAGIC)
        .id();
    let library_top = scenario.add_card_to_library_top(P0, "Library Top");
    let already_exiled = scenario.add_land_to_exile(P0, "Already Exiled").id();

    let mut runner = scenario.build();
    let outcome = runner.cast(hex).resolve();

    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "resolution must complete, got {:?}",
        outcome.final_waiting_for()
    );
    assert!(outcome.state().stack.is_empty());
    outcome.assert_zone(&[hex], Zone::Graveyard);
    outcome.assert_zone(&[library_top], Zone::Library);
    assert!(p0_hand(&outcome).is_empty());

    outcome.assert_zone(&[already_exiled], Zone::Exile);
    assert!(
        !has_any_play_from_exile(&outcome, already_exiled),
        "an empty \"exiled this way\" set must not fall back to other exiled cards"
    );
}
