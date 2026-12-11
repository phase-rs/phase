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

use engine::ai_support::legal_actions;
use engine::game::scenario::{CastOutcome, GameRunner, GameScenario, P0, P1};
use engine::types::ability::{CastingPermission, Duration, PlayerScope};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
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

/// The play permission `source` granted, if any: Hex Magic's grant stamps its
/// own source on each permission, so this tells it apart from another grant.
fn play_from_exile_granted_by(
    outcome: &CastOutcome,
    id: ObjectId,
    source: ObjectId,
) -> Vec<CastingPermission> {
    outcome.state().objects[&id]
        .casting_permissions
        .iter()
        .filter(|p| {
            matches!(p, CastingPermission::PlayFromExile { source_id: Some(s), .. } if *s == source)
        })
        .cloned()
        .collect()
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
    for id in [d1, d2, d3] {
        assert!(
            play_from_exile_granted_by(&outcome, id, hex).is_empty(),
            "card {} drawn by Hex Magic was not exiled by it",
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
/// and "that many" is zero, so nothing is drawn. Its "cards exiled this way"
/// names that empty exile, never the population an earlier spell published:
/// Light Up the Stage first exiles two library cards into a real, non-empty
/// "those cards" set with its own play grant, and Hex Magic must add no
/// permission to them.
#[test]
fn hex_magic_with_empty_hand_draws_nothing() {
    const LIGHT_UP_THE_STAGE: &str = "Exile the top two cards of your library. Until the end \
of your next turn, you may play those cards.";

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let hex = scenario
        .add_spell_to_hand_from_oracle(P0, "Hex Magic", false, HEX_MAGIC)
        .id();
    let stage = scenario
        .add_spell_to_hand_from_oracle(P0, "Light Up the Stage", false, LIGHT_UP_THE_STAGE)
        .id();
    let library_bottom = scenario.add_card_to_library_top(P0, "Library Bottom");
    let staged_2 = scenario.add_card_to_library_top(P0, "Staged 2");
    let staged_1 = scenario.add_card_to_library_top(P0, "Staged 1");
    let already_exiled = scenario.add_land_to_exile(P0, "Already Exiled").id();

    let mut runner = scenario.build();
    let staged = runner.cast(stage).resolve();

    // Reach guard: the earlier resolution published a non-empty "those
    // cards" set and granted play from it, so a grant that fell back to an
    // earlier tracked set would find these two cards.
    staged.assert_zone(&[staged_1, staged_2], Zone::Exile);
    let staged_members = HashSet::from([staged_1, staged_2]);
    assert!(
        staged
            .state()
            .tracked_object_sets
            .values()
            .any(|members| members.iter().copied().collect::<HashSet<_>>() == staged_members),
        "Light Up the Stage must publish its two exiled cards as a tracked set, got {:?}",
        staged.state().tracked_object_sets
    );
    for id in [staged_1, staged_2] {
        assert_eq!(
            play_from_exile_granted_by(&staged, id, stage).len(),
            1,
            "Light Up the Stage must grant play from its own set"
        );
    }
    let staged_permissions: Vec<_> = [staged_1, staged_2, already_exiled]
        .map(|id| staged.state().objects[&id].casting_permissions.clone())
        .to_vec();

    let outcome = runner.cast(hex).resolve();

    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "resolution must complete, got {:?}",
        outcome.final_waiting_for()
    );
    assert!(outcome.state().stack.is_empty());
    outcome.assert_zone(&[hex], Zone::Graveyard);
    outcome.assert_zone(&[library_bottom], Zone::Library);
    assert!(p0_hand(&outcome).is_empty());

    outcome.assert_zone(&[staged_1, staged_2, already_exiled], Zone::Exile);
    for id in [staged_1, staged_2, already_exiled] {
        assert!(
            play_from_exile_granted_by(&outcome, id, hex).is_empty(),
            "an empty \"exiled this way\" set must not fall back to an earlier set: card {} got {:?}",
            id.0,
            outcome.state().objects[&id].casting_permissions
        );
    }
    let after: Vec<_> = [staged_1, staged_2, already_exiled]
        .map(|id| outcome.state().objects[&id].casting_permissions.clone())
        .to_vec();
    assert_eq!(
        after, staged_permissions,
        "Hex Magic must leave the earlier cards' permissions as they were"
    );
}

const UBA_MASK: &str = "If a player would draw a card, that player exiles that card face up \
instead.\nEach player may play lands and cast spells from among cards they exiled with this \
artifact this turn.";

fn can_play_land(runner: &GameRunner, id: ObjectId) -> bool {
    legal_actions(runner.state())
        .iter()
        .any(|action| matches!(action, GameAction::PlayLand { object_id, .. } if *object_id == id))
}

/// CR 614.6 + CR 608.2c: with Uba Mask on the battlefield, each of Hex Magic's
/// draws is replaced by exiling the top card of the library. Those library
/// cards were exiled by Uba Mask's replacement, not by Hex Magic's "exile all
/// the cards from your hand", so they are not "cards exiled this way". The
/// cards exiled from hand keep Hex Magic's permission through the caster's
/// next turn; the library cards get none of it and are playable only through
/// Uba Mask, this turn.
#[test]
fn uba_mask_replaced_draws_do_not_take_hex_magics_permission() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_artifact_from_oracle(P0, "Uba Mask", UBA_MASK);

    let hex = scenario
        .add_spell_to_hand_from_oracle(P0, "Hex Magic", false, HEX_MAGIC)
        .id();
    let hand_land = scenario.add_land_to_hand(P0, "Hand Land").id();
    let hand_card = scenario.add_card_to_hand(P0, "Hand Card");
    // Fillers under the two cards Hex Magic's replaced draws exile, so the
    // later draw steps of both players have a card to exile.
    for name in ["Filler 1", "Filler 2", "Filler 3"] {
        scenario.add_card_to_library_top(P0, name);
        scenario.add_card_to_library_top(P1, name);
    }
    let masked_card = scenario.add_card_to_library_top(P0, "Masked Card");
    let masked_land = scenario.add_land_to_library_top(P0, "Masked Land").id();

    let mut runner = scenario.build();
    let outcome = runner.cast(hex).resolve();

    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "resolution must complete, got {:?}",
        outcome.final_waiting_for()
    );
    assert!(outcome.state().stack.is_empty());
    // CR 121.2: "that many" is two, and Uba Mask replaced both draws.
    outcome.assert_zone(&[hand_land, hand_card], Zone::Exile);
    outcome.assert_zone(&[masked_land, masked_card], Zone::Exile);
    assert!(p0_hand(&outcome).is_empty());

    for id in [hand_land, hand_card] {
        let granted = play_from_exile_granted_by(&outcome, id, hex);
        assert!(
            granted.iter().any(|p| matches!(
                p,
                CastingPermission::PlayFromExile {
                    granted_to: P0,
                    duration: Duration::UntilEndOfNextTurnOf {
                        player: PlayerScope::Controller
                    },
                    ..
                }
            )),
            "card {} exiled from hand must carry Hex Magic's until-next-turn permission, got {:?}",
            id.0,
            outcome.state().objects[&id].casting_permissions
        );
    }
    for id in [masked_land, masked_card] {
        assert!(
            play_from_exile_granted_by(&outcome, id, hex).is_empty(),
            "card {} Uba Mask exiled was not exiled by Hex Magic, got {:?}",
            id.0,
            outcome.state().objects[&id].casting_permissions
        );
    }

    // CR 305.1: this turn both lands are playable, Hand Land through Hex
    // Magic and Masked Land through Uba Mask.
    assert!(can_play_land(&runner, hand_land));
    assert!(can_play_land(&runner, masked_land));

    // Through the opponent's turn to the caster's next main phase.
    runner.advance_to_end_step();
    runner.advance_to_upkeep();
    assert_eq!(runner.state().active_player, P1);
    runner.advance_to_end_step();
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);

    assert!(
        can_play_land(&runner, hand_land),
        "Hex Magic's permission lasts until the end of the caster's next turn"
    );
    assert!(
        !can_play_land(&runner, masked_land),
        "Uba Mask's permission ended with the turn the card was exiled"
    );
}

const ABUNDANCE: &str = "If you would draw a card, you may instead choose land or nonland and \
reveal cards from the top of your library until you reveal a card of the chosen kind. Put that \
card into your hand and put all other cards revealed this way on the bottom of your library in \
any order.";

/// CR 614.6 + CR 608.2c: Abundance's replacement is optional and asks for a
/// choice, so its substitute stops on prompts in the middle of Hex Magic's
/// draw, and its reveal publishes its own "revealed this way" set. Neither may
/// take Hex Magic's set: the cards exiled from hand keep the permission, and
/// the cards Abundance put into the hand instead of the draws get none of it.
#[test]
fn abundance_replaced_draws_do_not_take_hex_magics_permission() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Abundance", ABUNDANCE);

    let hex = scenario
        .add_spell_to_hand_from_oracle(P0, "Hex Magic", false, HEX_MAGIC)
        .id();
    let hand_a = scenario.add_card_to_hand(P0, "Hand A");
    let hand_b = scenario.add_card_to_hand(P0, "Hand B");
    for name in ["Filler 1", "Filler 2"] {
        scenario.add_card_to_library_top(P0, name);
        scenario.add_card_to_library_top(P1, name);
    }
    let revealed_2 = scenario.add_land_to_library_top(P0, "Revealed Land 2").id();
    let revealed_1 = scenario.add_land_to_library_top(P0, "Revealed Land 1").id();

    let mut runner = scenario.build();
    // Accept Abundance for each draw and choose "Land" each time.
    let outcome = runner
        .cast(hex)
        .replacement_choice(0)
        .choose_option("Land")
        .resolve();

    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "resolution must complete, got {:?}",
        outcome.final_waiting_for()
    );
    assert!(outcome.state().stack.is_empty());
    // Reach guard: Abundance replaced both draws (no card was drawn) and put
    // the two revealed lands into the hand.
    assert!(
        !outcome
            .events()
            .iter()
            .any(|event| matches!(event, GameEvent::CardDrawn { .. })),
        "Abundance must replace every draw"
    );
    outcome.assert_zone(&[hand_a, hand_b], Zone::Exile);
    assert_eq!(p0_hand(&outcome), HashSet::from([revealed_1, revealed_2]));

    for id in [hand_a, hand_b] {
        assert!(
            play_from_exile_granted_by(&outcome, id, hex)
                .iter()
                .any(|p| matches!(
                    p,
                    CastingPermission::PlayFromExile {
                        granted_to: P0,
                        duration: Duration::UntilEndOfNextTurnOf {
                            player: PlayerScope::Controller
                        },
                        ..
                    }
                )),
            "card {} exiled from hand must carry Hex Magic's until-next-turn permission, got {:?}",
            id.0,
            outcome.state().objects[&id].casting_permissions
        );
    }
    for id in [revealed_1, revealed_2] {
        assert!(
            play_from_exile_granted_by(&outcome, id, hex).is_empty(),
            "card {} Abundance revealed was not exiled by Hex Magic, got {:?}",
            id.0,
            outcome.state().objects[&id].casting_permissions
        );
    }
}
