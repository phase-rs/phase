//! CR 121.2 + CR 402.3: a real draw, run through the engine, reaches each seat
//! through `filter_events_for_viewer` as the right projection.

use engine::game::filter_events_for_viewer;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;

const DIVINATION_ORACLE: &str = "Draw two cards.";

/// CR 121.2: "Cards may only be drawn one at a time", so Divination emits two
/// draws. CR 402.3: an opponent may not look at the cards in a hand, so the
/// opponent learns that two draws happened and nothing about the cards, while
/// the caster keeps both full draw events. The projection depends on each
/// Library → Hand move arriving in the same batch as its draw, in that order,
/// so this test filters the events of the one action that resolved the spell, as
/// the server does, rather than a hand-built list or the whole cast's events.
#[test]
fn divination_draws_reach_the_opponent_as_counts_and_the_caster_in_full() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Divination", false, DIVINATION_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    scenario.with_library_top(P0, &["First", "Second", "Third"]);
    let mut runner = scenario.build();

    let mut cast = runner.cast(spell).commit();
    let resolution = (0..2)
        .map(|_| {
            cast.act(GameAction::PassPriority)
                .expect("passing priority is accepted")
                .events
        })
        .find(|events| {
            events
                .iter()
                .any(|event| matches!(event, GameEvent::CardDrawn { .. }))
        })
        .expect("both players passing resolves Divination and draws");
    assert_eq!(
        cast.state().players[0].hand.len(),
        2,
        "Divination was the caster's only card, so both cards in hand were drawn"
    );

    let raw_draws: Vec<_> = resolution
        .iter()
        .filter(|event| matches!(event, GameEvent::CardDrawn { .. }))
        .collect();
    assert_eq!(
        raw_draws.len(),
        2,
        "the resolving action emits one CardDrawn per card drawn"
    );

    let caster_view = filter_events_for_viewer(&resolution, cast.state(), P0);
    let caster_draws: Vec<_> = caster_view
        .iter()
        .filter(|event| matches!(event, GameEvent::CardDrawn { player_id, .. } if *player_id == P0))
        .collect();
    assert_eq!(
        caster_draws, raw_draws,
        "the drawer receives both full draw events unchanged"
    );
    assert!(
        !caster_view
            .iter()
            .any(|event| matches!(event, GameEvent::CardsDrawn { .. })),
        "the drawer is not sent the count-only projection"
    );

    let opponent_view = filter_events_for_viewer(&resolution, cast.state(), P1);
    let opponent_counts: Vec<_> = opponent_view
        .iter()
        .filter(|event| matches!(event, GameEvent::CardsDrawn { .. }))
        .collect();
    assert_eq!(
        opponent_counts,
        vec![
            &GameEvent::CardsDrawn {
                player_id: P0,
                count: 1
            },
            &GameEvent::CardsDrawn {
                player_id: P0,
                count: 1
            },
        ],
        "the opponent sees two count-only draws"
    );
    assert!(
        !opponent_view
            .iter()
            .any(|event| matches!(event, GameEvent::CardDrawn { .. })),
        "the opponent is never sent a draw that names a card"
    );
    let caster_text = format!("{caster_view:?}");
    let opponent_text = format!("{opponent_view:?}");
    for drawn in &raw_draws {
        let GameEvent::CardDrawn { object_id, .. } = drawn else {
            unreachable!("filtered to CardDrawn above");
        };
        let needle = format!("ObjectId({})", object_id.0);
        assert!(
            caster_text.contains(&needle),
            "the caster's view names the drawn card, so the check below can fail"
        );
        assert!(
            !opponent_text.contains(&needle),
            "the opponent's view carries no id of a drawn card"
        );
    }
}
