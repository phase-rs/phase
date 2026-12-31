//! Izzet Chemister — "Cast any number of cards exiled with this creature
//! without paying their mana costs."
//!
//! Oracle:
//!   "Haste
//!    {R}, {T}: Exile target instant or sorcery card from your graveyard.
//!    {1}{R}, {T}, Sacrifice this creature: Cast any number of cards exiled
//!    with this creature without paying their mana costs."
//!
//! CR 607.2a + CR 406.6: the second ability is linked to the first and reads
//! the source's durable exiled-with pool. CR 113.7a: sacrificing the Chemister
//! as a cost does not sever that link; the ability still sees the cards the
//! departed object exiled. CR 608.2g + CR 118.9: the cards are cast during the
//! ability's resolution, without paying their mana costs.

use engine::game::players::linked_exile_cards_for_source;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::ability::Effect;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastOfferKind, ExileLink, ExileLinkKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const CHEMNISTER_ORACLE: &str = "Haste\n{R}, {T}: Exile target instant or sorcery card from your \
     graveyard.\n{1}{R}, {T}, Sacrifice this creature: Cast any number of cards exiled with this \
     creature without paying their mana costs.";

fn zone_of(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn ability_index(
    runner: &GameRunner,
    source: ObjectId,
    matches: impl Fn(&Effect) -> bool,
) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|def| matches(&def.effect))
        .expect("the expected activated ability must exist")
}

fn red_mana() -> ManaUnit {
    ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])
}

#[test]
fn chemister_activation_offers_and_free_casts_its_exiled_cards() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // {R} for the exile ability, then {1}{R} for the sacrifice ability, with
    // one red left over to observe that the free casts spend no mana.
    scenario.with_mana_pool(P0, vec![red_mana(), red_mana(), red_mana(), red_mana()]);
    let chemister = scenario
        .add_creature_from_oracle(P0, "Izzet Chemister", 1, 3, CHEMNISTER_ORACLE)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    let exiled_by_first_ability = scenario
        .add_spell_to_graveyard(P0, "Exiled Bolt", true)
        .with_mana_cost(ManaCost::generic(2))
        .from_oracle_text("You gain 1 life.")
        .id();
    let linked_second = scenario
        .add_spell_to_exile(P0, "Linked Second", true)
        .with_mana_cost(ManaCost::generic(2))
        .from_oracle_text("You gain 1 life.")
        .id();
    let unrelated_exile = scenario
        .add_spell_to_exile(P0, "Unrelated Exile Card", true)
        .with_mana_cost(ManaCost::generic(2))
        .from_oracle_text("You gain 1 life.")
        .id();
    let mut runner = scenario.build();

    // Seed the second card's linked-exile record on Chemister; the first is
    // linked by exercising Chemister's own exile ability below.
    runner.state_mut().exile_links.push(ExileLink {
        exiled_id: linked_second,
        source_id: chemister,
        kind: ExileLinkKind::TrackedBySource,
        supplier: None,
    });

    let exile_ability = ability_index(&runner, chemister, |effect| {
        matches!(
            effect,
            Effect::ChangeZone {
                destination: Zone::Exile,
                ..
            }
        )
    });
    runner
        .activate(chemister, exile_ability)
        .target_object(exiled_by_first_ability)
        .resolve();
    assert_eq!(
        zone_of(&runner, exiled_by_first_ability),
        Zone::Exile,
        "Chemister's first ability must exile its graveyard target"
    );
    let linked: Vec<ObjectId> = linked_exile_cards_for_source(runner.state(), chemister)
        .into_iter()
        .map(|snapshot| snapshot.exiled_id)
        .collect();
    assert!(
        linked.contains(&exiled_by_first_ability),
        "the exiled card must be linked to Chemister, got {linked:?}"
    );
    assert!(
        linked.contains(&linked_second),
        "the seeded second card must be linked to Chemister, got {linked:?}"
    );

    // The first ability tapped Chemister; untap it so the sacrifice ability can
    // be activated this turn.
    runner
        .state_mut()
        .objects
        .get_mut(&chemister)
        .expect("Chemister")
        .tapped = false;

    let cast_ability = ability_index(&runner, chemister, |effect| {
        matches!(effect, Effect::CastFromZone { .. })
    });
    let outcome = runner.activate(chemister, cast_ability).resolve();
    assert_eq!(
        zone_of(&runner, chemister),
        Zone::Graveyard,
        "Chemister is sacrificed as part of the activation cost"
    );

    // The ability opens an unbounded free-cast window over exactly Chemister's
    // linked exile pool — not the unrelated exiled card.
    let WaitingFor::CastOffer {
        player,
        kind:
            CastOfferKind::FreeCastWindow {
                candidates,
                remaining_casts,
                ..
            },
    } = outcome.final_waiting_for()
    else {
        panic!(
            "expected a FreeCastWindow offer, got {:?}",
            outcome.final_waiting_for()
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*remaining_casts, None, "\"any number\" is unbounded");
    assert!(candidates.contains(&exiled_by_first_ability));
    assert!(candidates.contains(&linked_second));
    assert!(!candidates.contains(&unrelated_exile));
    assert_eq!(
        candidates.len(),
        2,
        "exactly the linked cards: {candidates:?}"
    );

    let mana_before_free_casts = runner.state().players[0].mana_pool.total();

    // Cast both linked cards for free, one after the other; the window
    // re-offers the remaining card after the first cast.
    runner
        .act(GameAction::FreeCastWindowChoice {
            selection: Some(exiled_by_first_ability),
        })
        .expect("first free cast must succeed");
    assert_eq!(zone_of(&runner, exiled_by_first_ability), Zone::Stack);
    match runner.state().waiting_for.clone() {
        WaitingFor::CastOffer {
            kind: CastOfferKind::FreeCastWindow { candidates, .. },
            ..
        } => {
            assert_eq!(
                candidates,
                vec![linked_second],
                "only the uncast linked card is re-offered"
            );
        }
        other => panic!("expected the window to re-offer the second card, got {other:?}"),
    }
    runner
        .act(GameAction::FreeCastWindowChoice {
            selection: Some(linked_second),
        })
        .expect("second free cast must succeed");
    assert_eq!(zone_of(&runner, exiled_by_first_ability), Zone::Stack);
    assert_eq!(zone_of(&runner, linked_second), Zone::Stack);
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        mana_before_free_casts,
        "the cards were cast without paying mana costs"
    );
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "casting every offered card closes the window back to priority"
    );

    runner.advance_until_stack_empty();
    assert_eq!(
        zone_of(&runner, exiled_by_first_ability),
        Zone::Graveyard,
        "the free-cast spell resolves to the graveyard"
    );
    assert_eq!(
        zone_of(&runner, linked_second),
        Zone::Graveyard,
        "the free-cast spell resolves to the graveyard"
    );
    assert_eq!(
        zone_of(&runner, unrelated_exile),
        Zone::Exile,
        "an unrelated exiled card is never offered"
    );
    assert_eq!(runner.life(P0), 22, "both resolved spells gained 1 life");
}
