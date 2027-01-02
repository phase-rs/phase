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
//! only cards exiled by that printed ability — not cards exiled with the same
//! creature by an ability granted to it (here Intrepid Paleontologist's
//! "{2}: Exile target card from a graveyard", granted by Agatha's Soul
//! Cauldron). CR 113.7a: sacrificing the Chemister as a cost does not sever the
//! link; the ability still sees the cards the departed printed ability exiled.
//! CR 608.2g + CR 118.9: the cards are cast during the ability's resolution,
//! without paying their mana costs.

use crate::support::shared_card_db;
use engine::game::game_object::ExileSupplier;
use engine::game::players::linked_exile_cards_for_source;
use engine::game::printed_cards::{
    rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::restrictions::ability_usage_key;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AbilityCost, AbilityDefinition, AbilityProvenance, Effect, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::game_state::{
    CastOfferKind, CastPaymentMode, PersistedGameState, PersistedRestoreFinalization, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const CHEMISTER_ORACLE: &str = "Haste\n{R}, {T}: Exile target instant or sorcery card from your \
     graveyard.\n{1}{R}, {T}, Sacrifice this creature: Cast any number of cards exiled with this \
     creature without paying their mana costs.";

const NECROTIC_OOZE_ORACLE: &str =
    "As long as this creature is on the battlefield, it has all activated abilities of all \
     creature cards in all graveyards.";

fn zone_of(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn ability_index(
    runner: &GameRunner,
    source: ObjectId,
    matches: impl Fn(&Effect, AbilityProvenance) -> bool,
) -> usize {
    let object = &runner.state().objects[&source];
    (0..object.abilities.len())
        .find(|&index| {
            matches(
                &object.abilities[index].effect,
                object.activated_ability_provenance(index),
            )
        })
        .expect("the expected activated ability must exist")
}

fn ability_index_by_definition(
    runner: &GameRunner,
    source: ObjectId,
    matches: impl Fn(&AbilityDefinition) -> bool,
) -> usize {
    let object = &runner.state().objects[&source];
    (0..object.abilities.len())
        .find(|&index| matches(&object.abilities[index]))
        .expect("the expected ability must exist")
}

fn red_mana() -> ManaUnit {
    ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])
}

fn blue_mana() -> ManaUnit {
    ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![])
}

fn green_mana() -> ManaUnit {
    ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![])
}

fn advance_to_next_own_main(runner: &mut GameRunner) {
    let start_turn = runner.state().turn_number;
    for _ in 0..32 {
        let state = runner.state();
        if state.turn_number > start_turn
            && state.active_player == P0
            && state.phase == Phase::PreCombatMain
        {
            return;
        }
        if matches!(state.waiting_for, WaitingFor::DeclareAttackers { .. }) {
            runner.declare_attackers(&[]).expect("declare no attacks");
        } else if state.phase == Phase::PreCombatMain {
            runner.advance_to_phase(Phase::End);
        } else {
            runner.advance_to_phase(Phase::PreCombatMain);
        }
    }
    panic!(
        "never reached P0's next main phase: {:?}",
        runner.state().waiting_for
    );
}

#[test]
fn chemister_offers_only_its_printed_exiles_and_free_casts_them() {
    let db = shared_card_db().expect("the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Two {R} exiles, {2} for the granted Paleontologist ability, and {1}{R}
    // for the sacrifice ability, with one red left over to observe that the
    // free casts spend no mana.
    scenario.with_mana_pool(P0, vec![red_mana(); 7]);
    let chemister = scenario
        .add_creature_from_oracle(P0, "Izzet Chemister", 1, 3, CHEMISTER_ORACLE)
        .with_mana_cost(ManaCost::generic(3))
        .id();
    let cauldron = scenario.add_real_card(P0, "Agatha's Soul Cauldron", Zone::Battlefield, db);
    let paleontologist = scenario.add_real_card(P0, "Intrepid Paleontologist", Zone::Graveyard, db);
    let divination = scenario.add_real_card(P0, "Divination", Zone::Graveyard, db);
    let concentrate = scenario.add_real_card(P0, "Concentrate", Zone::Graveyard, db);
    let nourish = scenario.add_real_card(P0, "Nourish", Zone::Graveyard, db);
    // Divination draws two and Concentrate draws three.
    for index in 0..5 {
        scenario.add_card_to_library_top(P0, &format!("Filler {index}"));
    }
    let mut runner = scenario.build();

    // Exile Intrepid Paleontologist with Agatha's Soul Cauldron and put a
    // +1/+1 counter on Chemister, granting it "{2}: Exile target card from a
    // graveyard."
    runner
        .activate(cauldron, 0)
        .target_objects(&[paleontologist, chemister])
        .resolve();
    assert_eq!(zone_of(&runner, paleontologist), Zone::Exile);
    let is_graveyard_exile = |effect: &Effect| {
        matches!(
            effect,
            Effect::ChangeZone {
                origin: Some(Zone::Graveyard),
                destination: Zone::Exile,
                ..
            }
        )
    };
    let printed_exile_ability = ability_index(&runner, chemister, |effect, provenance| {
        is_graveyard_exile(effect) && matches!(provenance, AbilityProvenance::Characteristic(_))
    });
    let granted_exile_ability = ability_index(&runner, chemister, |effect, provenance| {
        is_graveyard_exile(effect) && provenance == AbilityProvenance::Granted
    });

    // Both eligible cards are exiled through Chemister's own printed ability
    // (untapping between activations so it can be used twice this turn).
    runner
        .activate(chemister, printed_exile_ability)
        .target_object(divination)
        .resolve();
    assert_eq!(zone_of(&runner, divination), Zone::Exile);
    runner
        .state_mut()
        .objects
        .get_mut(&chemister)
        .expect("Chemister")
        .tapped = false;
    runner
        .activate(chemister, printed_exile_ability)
        .target_object(concentrate)
        .resolve();
    assert_eq!(zone_of(&runner, concentrate), Zone::Exile);
    runner
        .state_mut()
        .objects
        .get_mut(&chemister)
        .expect("Chemister")
        .tapped = false;

    // The foreign card is exiled with the same object's granted ability; it
    // is recorded under Chemister as source, but with `Granted` supplier
    // provenance.
    runner
        .activate(chemister, granted_exile_ability)
        .target_object(nourish)
        .resolve();
    assert_eq!(zone_of(&runner, nourish), Zone::Exile);
    let nourish_link = runner
        .state()
        .exile_links
        .iter()
        .find(|link| link.exiled_id == nourish && link.source_id == chemister)
        .expect("reach-guard: the granted exile is linked to Chemister");
    assert!(
        matches!(
            nourish_link.supplier,
            Some(ExileSupplier::GrantedFrom { .. })
        ),
        "expected donor-acquired provenance, got {:?}",
        nourish_link.supplier
    );
    let raw_linked: Vec<ObjectId> = linked_exile_cards_for_source(runner.state(), chemister)
        .into_iter()
        .map(|snapshot| snapshot.exiled_id)
        .collect();
    assert!(
        raw_linked.contains(&nourish),
        "reach-guard: the raw source pile includes the granted exile, got {raw_linked:?}"
    );

    let cast_ability = ability_index(&runner, chemister, |effect, _| {
        matches!(effect, Effect::CastFromZone { .. })
    });
    let outcome = runner.activate(chemister, cast_ability).resolve();
    assert_eq!(
        zone_of(&runner, chemister),
        Zone::Graveyard,
        "Chemister is sacrificed as part of the activation cost"
    );

    // The ability opens an unbounded free-cast window over exactly the cards
    // exiled by Chemister's printed ability — never the granted ability's card.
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
    assert!(candidates.contains(&divination));
    assert!(candidates.contains(&concentrate));
    assert!(
        !candidates.contains(&nourish),
        "Nourish was exiled by a granted ability, not Chemister's printed ability (CR 607.2a); \
         candidates: {candidates:?}"
    );
    assert_eq!(
        candidates.len(),
        2,
        "exactly the printed-ability exiles: {candidates:?}"
    );

    let mana_before_free_casts = runner.state().players[0].mana_pool.total();
    let hand_before_free_casts = runner.state().players[0].hand.len();

    // Cast both linked cards for free, one after the other; the window
    // re-offers the remaining card after the first cast.
    runner
        .act(GameAction::FreeCastWindowChoice {
            selection: Some(divination),
        })
        .expect("first free cast must succeed");
    assert_eq!(zone_of(&runner, divination), Zone::Stack);
    match runner.state().waiting_for.clone() {
        WaitingFor::CastOffer {
            kind: CastOfferKind::FreeCastWindow { candidates, .. },
            ..
        } => {
            assert_eq!(
                candidates,
                vec![concentrate],
                "only the uncast linked card is re-offered"
            );
        }
        other => panic!("expected the window to re-offer the second card, got {other:?}"),
    }
    runner
        .act(GameAction::FreeCastWindowChoice {
            selection: Some(concentrate),
        })
        .expect("second free cast must succeed");
    assert_eq!(zone_of(&runner, divination), Zone::Stack);
    assert_eq!(zone_of(&runner, concentrate), Zone::Stack);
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
        zone_of(&runner, divination),
        Zone::Graveyard,
        "the free-cast spell resolves to the graveyard"
    );
    assert_eq!(
        zone_of(&runner, concentrate),
        Zone::Graveyard,
        "the free-cast spell resolves to the graveyard"
    );
    assert_eq!(
        zone_of(&runner, nourish),
        Zone::Exile,
        "the granted-ability exile is left in exile"
    );
    assert_eq!(
        runner.state().players[0].hand.len(),
        hand_before_free_casts + 5,
        "Divination and Concentrate each resolved their draw"
    );
}

#[test]
fn necrotic_ooze_acquired_chemister_ability_reads_only_its_own_exiled_pair() {
    let db = shared_card_db().expect("the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Chemister's {R} exile, Paleontologist's {2} exile, and Chemister's
    // {1}{R} cast ability, with one red left over for the free-cast check.
    scenario.with_mana_pool(P0, vec![red_mana(); 6]);
    let ooze = scenario
        .add_creature_from_oracle(P0, "Necrotic Ooze", 4, 3, NECROTIC_OOZE_ORACLE)
        .id();
    scenario
        .add_creature_to_graveyard(P0, "Izzet Chemister", 1, 3)
        .from_oracle_text(CHEMISTER_ORACLE);
    scenario.add_real_card(P0, "Intrepid Paleontologist", Zone::Graveyard, db);
    let divination = scenario.add_real_card(P0, "Divination", Zone::Graveyard, db);
    let nourish = scenario.add_real_card(P0, "Nourish", Zone::Graveyard, db);
    for index in 0..2 {
        scenario.add_card_to_library_top(P0, &format!("Filler {index}"));
    }
    let mut runner = scenario.build();
    runner.state_mut().layers_dirty.mark_full();
    engine::game::layers::flush_layers(runner.state_mut());

    let is_graveyard_exile = |definition: &AbilityDefinition| {
        matches!(
            &*definition.effect,
            Effect::ChangeZone {
                origin: Some(Zone::Graveyard),
                destination: Zone::Exile,
                ..
            }
        )
    };
    let chemister_exile = ability_index_by_definition(&runner, ooze, |definition| {
        is_graveyard_exile(definition)
            && matches!(definition.cost, Some(AbilityCost::Composite { .. }))
    });
    let paleontologist_exile = ability_index_by_definition(&runner, ooze, |definition| {
        is_graveyard_exile(definition) && matches!(definition.cost, Some(AbilityCost::Mana { .. }))
    });

    // Acquire two different cards' abilities on the same Ooze, then exile one
    // card through each ability.
    runner
        .activate(ooze, chemister_exile)
        .target_object(divination)
        .resolve();
    assert_eq!(zone_of(&runner, divination), Zone::Exile);
    runner
        .activate(ooze, paleontologist_exile)
        .target_object(nourish)
        .resolve();
    assert_eq!(zone_of(&runner, nourish), Zone::Exile);
    let link_origins: Vec<_> = runner
        .state()
        .exile_links
        .iter()
        .filter(|link| link.source_id == ooze)
        .map(|link| match link.supplier {
            Some(ExileSupplier::GrantedFrom { recipient, origin }) => (recipient, origin),
            other => panic!("expected acquired-pair provenance, got {other:?}"),
        })
        .collect();
    assert_eq!(link_origins.len(), 2);
    assert_ne!(
        link_origins[0].1, link_origins[1].1,
        "the two donor abilities must keep distinct acquisition origins, got {link_origins:?}"
    );

    // Untap the Ooze and sacrifice it to the acquired Chemister cast ability.
    runner
        .state_mut()
        .objects
        .get_mut(&ooze)
        .expect("Ooze")
        .tapped = false;
    let cast_ability = ability_index(&runner, ooze, |effect, _| {
        matches!(effect, Effect::CastFromZone { .. })
    });
    let outcome = runner.activate(ooze, cast_ability).resolve();
    assert_eq!(zone_of(&runner, ooze), Zone::Graveyard);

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
    assert_eq!(*remaining_casts, None);
    assert_eq!(
        candidates,
        &vec![divination],
        "only the acquired Chemister pair's exile is offered, not Nourish"
    );

    runner
        .act(GameAction::FreeCastWindowChoice {
            selection: Some(divination),
        })
        .expect("the acquired Chemister pair's spell is free-castable");
    assert_eq!(zone_of(&runner, divination), Zone::Stack);
    runner.advance_until_stack_empty();
    assert_eq!(zone_of(&runner, divination), Zone::Graveyard);
    assert_eq!(
        zone_of(&runner, nourish),
        Zone::Exile,
        "Nourish was exiled by a different acquired pair and stays exiled"
    );
}

#[test]
fn quicksilver_successive_grants_keep_their_own_linked_piles() {
    let db = shared_card_db().expect("the integration card fixture");
    let is_graveyard_exile = |definition: &AbilityDefinition| {
        matches!(
            &*definition.effect,
            Effect::ChangeZone {
                origin: Some(Zone::Graveyard),
                destination: Zone::Exile,
                ..
            }
        )
    };

    for reacquire in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_mana_pool(
            P0,
            vec![
                blue_mana(),
                blue_mana(),
                blue_mana(),
                red_mana(),
                red_mana(),
                red_mana(),
                red_mana(),
                red_mana(),
                red_mana(),
            ],
        );
        let quicksilver =
            scenario.add_real_card(P0, "Quicksilver Elemental", Zone::Battlefield, db);
        let chemister = scenario
            .add_creature_from_oracle(P0, "Izzet Chemister", 1, 3, CHEMISTER_ORACLE)
            .with_mana_cost(ManaCost::generic(3))
            .id();
        let divination = scenario.add_real_card(P0, "Divination", Zone::Graveyard, db);
        for index in 0..4 {
            scenario.add_card_to_library_top(P0, &format!("Filler {index}"));
            scenario.add_card_to_library_top(P1, &format!("P1 Filler {index}"));
        }
        let mut runner = scenario.build();

        let gain_ability = ability_index(&runner, quicksilver, |effect, _| {
            matches!(effect, Effect::GainActivatedAbilitiesOfTarget { .. })
        });
        runner
            .activate(quicksilver, gain_ability)
            .target_object(chemister)
            .resolve();
        assert!(
            runner.state().objects[&quicksilver]
                .abilities
                .iter()
                .any(|definition| matches!(&*definition.effect, Effect::CastFromZone { .. })),
            "reach: the first grant gives Quicksilver Chemister's abilities"
        );
        let first_exile = ability_index_by_definition(&runner, quicksilver, |definition| {
            is_graveyard_exile(definition)
                && matches!(definition.cost, Some(AbilityCost::Composite { .. }))
        });
        runner
            .activate(quicksilver, first_exile)
            .target_object(divination)
            .resolve();
        assert_eq!(zone_of(&runner, divination), Zone::Exile);

        if reacquire {
            advance_to_next_own_main(&mut runner);
            for _ in 0..3 {
                runner.state_mut().players[0].mana_pool.add(blue_mana());
            }
            for _ in 0..6 {
                runner.state_mut().players[0].mana_pool.add(red_mana());
            }
            assert!(
                !runner.state().objects[&quicksilver]
                    .abilities
                    .iter()
                    .any(|definition| matches!(&*definition.effect, Effect::CastFromZone { .. })),
                "reach: the first grant expired at cleanup"
            );
            let next_gain = ability_index(&runner, quicksilver, |effect, _| {
                matches!(effect, Effect::GainActivatedAbilitiesOfTarget { .. })
            });
            runner
                .activate(quicksilver, next_gain)
                .target_object(chemister)
                .resolve();
        }

        runner
            .state_mut()
            .objects
            .get_mut(&quicksilver)
            .expect("Quicksilver")
            .tapped = false;
        let cast_ability = ability_index(&runner, quicksilver, |effect, _| {
            matches!(effect, Effect::CastFromZone { .. })
        });
        let outcome = runner.activate(quicksilver, cast_ability).resolve();
        let offer = match outcome.final_waiting_for() {
            WaitingFor::CastOffer {
                kind:
                    CastOfferKind::FreeCastWindow {
                        candidates,
                        remaining_casts,
                        ..
                    },
                ..
            } => {
                assert_eq!(*remaining_casts, None);
                Some(candidates.clone())
            }
            WaitingFor::Priority { .. } => None,
            other => panic!("unexpected waiting state after the cast ability: {other:?}"),
        };

        if reacquire {
            assert!(
                offer.is_none(),
                "CR 607.5: the later acquisition must not read the earlier acquisition's exile;                  offer = {offer:?}"
            );
            assert_eq!(zone_of(&runner, divination), Zone::Exile);
        } else {
            assert_eq!(
                offer,
                Some(vec![divination]),
                "positive control: the same acquisition's cast ability offers its own exile"
            );
            runner
                .act(GameAction::FreeCastWindowChoice {
                    selection: Some(divination),
                })
                .expect("same-acquisition exile is free-castable");
            assert_eq!(zone_of(&runner, divination), Zone::Stack);
            runner.advance_until_stack_empty();
            assert_eq!(zone_of(&runner, divination), Zone::Graveyard);
        }
    }
}

#[test]
fn quicksilver_overlapping_grants_keep_independent_chemister_pairs() {
    let db = shared_card_db().expect("the integration card fixture");
    let is_graveyard_exile = |definition: &AbilityDefinition| {
        matches!(
            &*definition.effect,
            Effect::ChangeZone {
                origin: Some(Zone::Graveyard),
                destination: Zone::Exile,
                ..
            }
        )
    };

    for choose_first in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_mana_pool(
            P0,
            vec![
                blue_mana(),
                blue_mana(),
                blue_mana(),
                blue_mana(),
                blue_mana(),
                green_mana(),
                green_mana(),
                green_mana(),
            ],
        );
        let quicksilver =
            scenario.add_real_card(P0, "Quicksilver Elemental", Zone::Battlefield, db);
        let chemister = scenario
            .add_creature_from_oracle(P0, "Izzet Chemister", 1, 3, CHEMISTER_ORACLE)
            .with_mana_cost(ManaCost::generic(3))
            .id();
        let touch = scenario.add_real_card(P0, "Touch of Vitae", Zone::Hand, db);
        let mut runner = scenario.build();

        runner.cast(touch).target_object(quicksilver).resolve();
        assert_eq!(zone_of(&runner, touch), Zone::Graveyard);

        // Acquire Chemister's activated abilities twice while both grants are
        // active on the same Quicksilver Elemental.
        let gain_ability = ability_index(&runner, quicksilver, |effect, _| {
            matches!(effect, Effect::GainActivatedAbilitiesOfTarget { .. })
        });
        for _ in 0..2 {
            runner
                .activate(quicksilver, gain_ability)
                .target_object(chemister)
                .resolve();
        }

        let object = &runner.state().objects[&quicksilver];
        let casts: Vec<(usize, u64)> = object
            .abilities
            .iter()
            .enumerate()
            .filter_map(|(index, definition)| {
                matches!(&*definition.effect, Effect::CastFromZone { .. }).then(|| {
                    definition
                        .activated_ability_grant
                        .map(|grant| (index, grant.transient_id))
                })?
            })
            .collect();
        assert_eq!(
            casts.len(),
            2,
            "two concurrently active acquisitions must install two cast abilities, got {:?}",
            object.abilities
        );
        assert_ne!(
            casts[0].1, casts[1].1,
            "the overlapping acquisitions must retain distinct grant identities"
        );
        let first_grant = casts[0].1;
        let first_exile = object
            .abilities
            .iter()
            .enumerate()
            .find_map(|(index, definition)| {
                (is_graveyard_exile(definition)
                    && matches!(definition.cost, Some(AbilityCost::Composite { .. }))
                    && definition
                        .activated_ability_grant
                        .is_some_and(|grant| grant.transient_id == first_grant))
                .then_some(index)
            })
            .expect("the first acquisition's exile ability must exist");

        runner
            .activate(quicksilver, first_exile)
            .target_object(touch)
            .resolve();
        assert_eq!(zone_of(&runner, touch), Zone::Exile);
        assert!(runner.state().objects[&quicksilver].tapped);
        let untap = ability_index_by_definition(&runner, quicksilver, |definition| {
            matches!(
                &*definition.effect,
                Effect::SetTapState {
                    state: engine::types::ability::TapStateChange::Untap,
                    ..
                }
            )
        });
        runner.activate(quicksilver, untap).resolve();
        assert!(!runner.state().objects[&quicksilver].tapped);

        let chosen_cast = if choose_first { casts[0].0 } else { casts[1].0 };
        let outcome = runner.activate(quicksilver, chosen_cast).resolve();
        let offer = match outcome.final_waiting_for() {
            WaitingFor::CastOffer {
                kind:
                    CastOfferKind::FreeCastWindow {
                        candidates,
                        remaining_casts,
                        ..
                    },
                ..
            } => {
                assert_eq!(*remaining_casts, None);
                Some(candidates.clone())
            }
            WaitingFor::Priority { .. } => None,
            other => panic!("unexpected waiting state after the cast ability: {other:?}"),
        };

        if choose_first {
            assert_eq!(
                offer,
                Some(vec![touch]),
                "the first pair's cast ability offers the card exiled by its own pair"
            );
        } else {
            assert!(
                offer.is_none(),
                "CR 113.2c + CR 607.5: the second overlapping pair must not see the first                  pair's exile; offer = {offer:?}"
            );
        }
        assert_eq!(
            zone_of(&runner, touch),
            Zone::Exile,
            "the exiled card remains exiled after the cast check"
        );
    }

    // Reacquire Quicksilver Elemental's own abilities (including both
    // Chemister pairs) with its printed ability. The new acquisition must
    // carry each donor pair's membership forward instead of merging both
    // pairs onto the new transient effect id (CR 113.2c + CR 607.5).
    for choose_first in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_mana_pool(
            P0,
            vec![
                blue_mana(),
                blue_mana(),
                blue_mana(),
                blue_mana(),
                blue_mana(),
                blue_mana(),
                blue_mana(),
                blue_mana(),
                green_mana(),
                green_mana(),
                green_mana(),
            ],
        );
        let quicksilver =
            scenario.add_real_card(P0, "Quicksilver Elemental", Zone::Battlefield, db);
        let chemister = scenario
            .add_creature_from_oracle(P0, "Izzet Chemister", 1, 3, CHEMISTER_ORACLE)
            .with_mana_cost(ManaCost::generic(3))
            .id();
        let touch = scenario.add_real_card(P0, "Touch of Vitae", Zone::Hand, db);
        let mut runner = scenario.build();

        runner.cast(touch).target_object(quicksilver).resolve();
        assert_eq!(zone_of(&runner, touch), Zone::Graveyard);

        let printed_gain = ability_index(&runner, quicksilver, |effect, provenance| {
            matches!(effect, Effect::GainActivatedAbilitiesOfTarget { .. })
                && matches!(provenance, AbilityProvenance::Characteristic(_))
        });
        for _ in 0..2 {
            runner
                .activate(quicksilver, printed_gain)
                .target_object(chemister)
                .resolve();
        }
        let old_cast_grants: Vec<(u64, u64)> = runner.state().objects[&quicksilver]
            .abilities
            .iter()
            .filter_map(|definition| {
                matches!(&*definition.effect, Effect::CastFromZone { .. }).then(|| {
                    let grant = definition.activated_ability_grant?;
                    Some((
                        grant.transient_id,
                        definition.granted_pair_index.unwrap_or(0),
                    ))
                })?
            })
            .collect();
        assert_eq!(
            old_cast_grants.len(),
            2,
            "the two direct acquisitions must both be present before reacquisition"
        );

        // Printed "This creature gains all activated abilities of target
        // creature until end of turn", targeting Quicksilver itself.
        runner
            .activate(quicksilver, printed_gain)
            .target_object(quicksilver)
            .resolve();

        let object = &runner.state().objects[&quicksilver];
        let new_casts: Vec<(usize, (u64, u64))> = object
            .abilities
            .iter()
            .enumerate()
            .filter_map(|(index, definition)| {
                matches!(&*definition.effect, Effect::CastFromZone { .. }).then(|| {
                    let grant = definition.activated_ability_grant?;
                    let key = (
                        grant.transient_id,
                        definition.granted_pair_index.unwrap_or(0),
                    );
                    (!old_cast_grants.contains(&key)).then_some((index, key))
                })?
            })
            .collect();
        assert_eq!(
            new_casts.len(),
            2,
            "reacquisition must install both new Chemister pairs, got {:?}",
            object.abilities
        );
        assert_eq!(
            new_casts[0].1 .0, new_casts[1].1 .0,
            "both new pairs come from the same reacquisition effect"
        );
        assert_ne!(
            new_casts[0].1 .1, new_casts[1].1 .1,
            "the reacquisition must carry the two donor pairs into distinct pair slots"
        );

        let first_pair = new_casts[0].1;
        let first_exile = object
            .abilities
            .iter()
            .enumerate()
            .find_map(|(index, definition)| {
                let grant = definition.activated_ability_grant?;
                (is_graveyard_exile(definition)
                    && matches!(definition.cost, Some(AbilityCost::Composite { .. }))
                    && (
                        grant.transient_id,
                        definition.granted_pair_index.unwrap_or(0),
                    ) == first_pair)
                    .then_some(index)
            })
            .expect("the first reacquired pair's exile ability must exist");
        runner
            .activate(quicksilver, first_exile)
            .target_object(touch)
            .resolve();
        assert_eq!(zone_of(&runner, touch), Zone::Exile);
        assert!(runner.state().objects[&quicksilver].tapped);

        let untap = ability_index_by_definition(&runner, quicksilver, |definition| {
            matches!(
                &*definition.effect,
                Effect::SetTapState {
                    state: engine::types::ability::TapStateChange::Untap,
                    ..
                }
            )
        });
        runner.activate(quicksilver, untap).resolve();
        assert!(!runner.state().objects[&quicksilver].tapped);

        let chosen_cast = if choose_first {
            new_casts[0].0
        } else {
            new_casts[1].0
        };
        let outcome = runner.activate(quicksilver, chosen_cast).resolve();
        assert_eq!(
            zone_of(&runner, quicksilver),
            Zone::Graveyard,
            "both newly reacquired cast abilities must be legal to sacrifice Quicksilver to"
        );
        let offer = match outcome.final_waiting_for() {
            WaitingFor::CastOffer {
                kind:
                    CastOfferKind::FreeCastWindow {
                        candidates,
                        remaining_casts,
                        ..
                    },
                ..
            } => {
                assert_eq!(*remaining_casts, None);
                Some(candidates.clone())
            }
            WaitingFor::Priority { .. } => None,
            other => panic!("unexpected waiting state after the cast ability: {other:?}"),
        };
        if choose_first {
            assert_eq!(
                offer,
                Some(vec![touch]),
                "the newly reacquired pair whose exile ability exiled Touch must offer it"
            );
        } else {
            assert!(
                offer.is_none(),
                "CR 607.5: the other newly reacquired pair must not see Touch; offer = {offer:?}"
            );
        }
        assert_eq!(
            zone_of(&runner, touch),
            Zone::Exile,
            "the other new cast ability must leave Touch in exile"
        );
    }
}

#[test]
fn experiment_kraj_static_grant_keeps_each_donor_pair() {
    let db = shared_card_db().expect("the integration card fixture");
    let is_graveyard_exile = |definition: &AbilityDefinition| {
        matches!(
            &*definition.effect,
            Effect::ChangeZone {
                origin: Some(Zone::Graveyard),
                destination: Zone::Exile,
                ..
            }
        )
    };
    const KRAJ_ORACLE: &str =
        "Experiment Kraj has all activated abilities of each other creature with a +1/+1 counter on it.\n{T}: Put a +1/+1 counter on target creature.";

    for choose_first in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_mana_pool(
            P0,
            vec![
                blue_mana(),
                blue_mana(),
                blue_mana(),
                blue_mana(),
                blue_mana(),
                green_mana(),
                green_mana(),
                green_mana(),
                red_mana(),
                red_mana(),
                red_mana(),
            ],
        );
        let quicksilver =
            scenario.add_real_card(P0, "Quicksilver Elemental", Zone::Battlefield, db);
        let chemister = scenario
            .add_creature_from_oracle(P0, "Izzet Chemister", 1, 3, CHEMISTER_ORACLE)
            .with_mana_cost(ManaCost::generic(3))
            .id();
        let kraj = scenario
            .add_creature_from_oracle(P0, "Experiment Kraj", 4, 6, KRAJ_ORACLE)
            .id();
        scenario.with_counter(
            quicksilver,
            engine::types::counter::CounterType::Plus1Plus1,
            1,
        );
        let touch = scenario.add_real_card(P0, "Touch of Vitae", Zone::Hand, db);
        let mut runner = scenario.build();

        runner.cast(touch).target_object(quicksilver).resolve();
        assert_eq!(zone_of(&runner, touch), Zone::Graveyard);

        let printed_gain = ability_index(&runner, quicksilver, |effect, provenance| {
            matches!(effect, Effect::GainActivatedAbilitiesOfTarget { .. })
                && matches!(provenance, AbilityProvenance::Characteristic(_))
        });
        for _ in 0..2 {
            runner
                .activate(quicksilver, printed_gain)
                .target_object(chemister)
                .resolve();
        }

        // Kraj gains all activated abilities of each other creature with a
        // +1/+1 counter (Quicksilver carries one from setup), including the
        // Touch ability Quicksilver gained earlier.
        let kraj_untap = ability_index_by_definition(&runner, kraj, |definition| {
            matches!(
                &*definition.effect,
                Effect::SetTapState {
                    state: engine::types::ability::TapStateChange::Untap,
                    ..
                }
            )
        });

        let provider = engine::types::identifiers::ObjectIncarnationRef::of(
            quicksilver,
            runner.state().objects[&quicksilver].incarnation,
        );
        let object = &runner.state().objects[&kraj];
        let casts: Vec<(usize, u64)> = object
            .abilities
            .iter()
            .enumerate()
            .filter(|(_, definition)| {
                definition.granting_object == Some(provider)
                    && matches!(&*definition.effect, Effect::CastFromZone { .. })
            })
            .map(|(index, definition)| (index, definition.granted_pair_index.unwrap_or(0)))
            .collect();
        assert_eq!(
            casts.len(),
            2,
            "Kraj must receive both of Quicksilver's Chemister pairs, got {:?}",
            object.abilities
        );
        assert_ne!(
            casts[0].1, casts[1].1,
            "the static provider grant must keep the two donor pairs distinct"
        );

        let first_pair = casts[0].1;
        let first_exile = object
            .abilities
            .iter()
            .enumerate()
            .find_map(|(index, definition)| {
                (definition.granting_object == Some(provider)
                    && is_graveyard_exile(definition)
                    && matches!(definition.cost, Some(AbilityCost::Composite { .. }))
                    && definition.granted_pair_index.unwrap_or(0) == first_pair)
                    .then_some(index)
            })
            .expect("Kraj's copied exile ability for the first pair must exist");
        runner
            .activate(kraj, first_exile)
            .target_object(touch)
            .resolve();
        assert_eq!(zone_of(&runner, touch), Zone::Exile);
        runner.activate(kraj, kraj_untap).resolve();
        assert!(!runner.state().objects[&kraj].tapped);

        let chosen_cast = if choose_first { casts[0].0 } else { casts[1].0 };
        let outcome = runner.activate(kraj, chosen_cast).resolve();
        assert_eq!(
            zone_of(&runner, kraj),
            Zone::Graveyard,
            "both copied cast abilities must be legal to sacrifice Kraj to"
        );
        let offer = match outcome.final_waiting_for() {
            WaitingFor::CastOffer {
                kind:
                    CastOfferKind::FreeCastWindow {
                        candidates,
                        remaining_casts,
                        ..
                    },
                ..
            } => {
                assert_eq!(*remaining_casts, None);
                Some(candidates.clone())
            }
            WaitingFor::Priority { .. } => None,
            other => panic!("unexpected waiting state after the cast ability: {other:?}"),
        };
        if choose_first {
            assert_eq!(
                offer,
                Some(vec![touch]),
                "the matching copied pair must offer the card its own exile ability exiled"
            );
        } else {
            assert!(
                offer.is_none(),
                "CR 607.5: the other copied pair must not see Touch; offer = {offer:?}"
            );
        }
        assert_eq!(zone_of(&runner, touch), Zone::Exile);
    }
}

#[test]
fn experiment_kraj_separately_acquired_touch_untaps_keep_independent_once_budgets() {
    const KRAJ_ORACLE: &str =
        "Experiment Kraj has all activated abilities of each other creature with a +1/+1 counter on it.\n{T}: Put a +1/+1 counter on target creature.";
    let db = shared_card_db().expect("the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        vec![
            blue_mana(),
            blue_mana(),
            blue_mana(),
            blue_mana(),
            blue_mana(),
            green_mana(),
            green_mana(),
            green_mana(),
        ],
    );
    let quicksilver = scenario.add_real_card(P0, "Quicksilver Elemental", Zone::Battlefield, db);
    let kraj = scenario
        .add_creature_from_oracle(P0, "Experiment Kraj", 4, 6, KRAJ_ORACLE)
        .id();
    let touch = scenario.add_real_card(P0, "Touch of Vitae", Zone::Hand, db);
    let mut runner = scenario.build();

    let kraj_counter = ability_index(&runner, kraj, |effect, _| {
        matches!(effect, Effect::PutCounter { .. })
    });
    runner
        .activate(kraj, kraj_counter)
        .target_object(quicksilver)
        .resolve();
    assert!(runner.state().objects[&kraj].tapped);

    runner.cast(touch).target_object(quicksilver).resolve();
    assert_eq!(zone_of(&runner, touch), Zone::Graveyard);

    let printed_gain = ability_index(&runner, quicksilver, |effect, provenance| {
        matches!(effect, Effect::GainActivatedAbilitiesOfTarget { .. })
            && matches!(provenance, AbilityProvenance::Characteristic(_))
    });
    runner
        .activate(quicksilver, printed_gain)
        .target_object(quicksilver)
        .resolve();

    let object = &runner.state().objects[&kraj];
    let untaps: Vec<(usize, Option<u64>)> = object
        .abilities
        .iter()
        .enumerate()
        .filter(|(_, definition)| {
            matches!(
                &*definition.effect,
                Effect::SetTapState {
                    state: engine::types::ability::TapStateChange::Untap,
                    ..
                }
            )
        })
        .map(|(index, definition)| (index, definition.granted_pair_index))
        .collect();
    assert_eq!(
        untaps.len(),
        2,
        "Kraj must receive both separately acquired Touch untap abilities, got {:?}",
        object.abilities
    );
    assert_ne!(
        untaps[0].1, untaps[1].1,
        "the provider copies must occupy distinct acquisition pair slots"
    );

    runner.activate(kraj, untaps[0].0).resolve();
    assert!(!runner.state().objects[&kraj].tapped);

    runner
        .activate(kraj, kraj_counter)
        .target_object(quicksilver)
        .resolve();
    assert!(runner.state().objects[&kraj].tapped);

    runner.activate(kraj, untaps[1].0).resolve();
    assert!(
        !runner.state().objects[&kraj].tapped,
        "CR 113.2c + CR 602.5c: the second copied Touch untap keeps its own once-only budget"
    );

    for (index, pair_index) in untaps {
        let result = runner.act(GameAction::ActivateAbility {
            source_id: kraj,
            ability_index: index,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        });
        assert!(
            matches!(
                result,
                Err(engine::game::engine::EngineError::ActionNotAllowed(ref message))
                    if message.contains("OnlyOnce")
            ),
            "each Touch untap copy may be activated only once (pair slot {pair_index:?}), got {result:?}"
        );
    }
}

fn restore_persisted_state(saved: PersistedGameState) -> Result<GameRunner, String> {
    let db = shared_card_db().expect("the integration card fixture");
    let state = saved
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .and_then(|prepared| {
            prepared.finalize_after_rehydration(|state| {
                rehydrate_game_from_card_db_with_finalization(
                    state,
                    db,
                    CardDbRehydrationFinalization::Defer,
                );
                Ok(())
            })
        })
        .map_err(|error| error.to_string())?;
    Ok(GameRunner::from_state(state))
}

fn restore_released_save(save: &[u8]) -> GameRunner {
    let saved: PersistedGameState =
        serde_json::from_reader(flate2::read::GzDecoder::new(save)).expect("released save decodes");
    restore_persisted_state(saved).expect("released v0.154.0 save restores through the host path")
}

/// The frozen v0.154.0 writer save (see
/// `fixtures/legacy_saves/v0_154_0.provenance`): Touch of Vitae granted
/// Experiment Kraj "{0}: Untap this creature. Activate only once.", Kraj spent
/// it, then tapped again to put another counter on itself, and the save was
/// captured before the grant expired. The released writer keyed the spent use
/// by the bare ability text; restore's layer pass adds the transient grant
/// identity, so the restored key must retain the spent budget.
#[test]
fn released_v0_154_save_preserves_spent_kraj_touch_untap_limit() {
    const SAVE: &[u8] =
        include_bytes!("../fixtures/legacy_saves/v0_154_0/kraj_touch_untap_spent.json.gz");
    let mut runner = restore_released_save(SAVE);
    let kraj = runner
        .state()
        .objects
        .values()
        .find(|object| object.name == "Experiment Kraj")
        .expect("Experiment Kraj exists in the save")
        .id;
    let object = &runner.state().objects[&kraj];
    assert!(
        object.tapped,
        "precondition: the released save tapped Kraj after spending the untap"
    );
    let untaps: Vec<usize> = object
        .abilities
        .iter()
        .enumerate()
        .filter(|(_, definition)| {
            matches!(
                &*definition.effect,
                Effect::SetTapState {
                    state: engine::types::ability::TapStateChange::Untap,
                    ..
                }
            )
        })
        .map(|(index, _)| index)
        .collect();
    assert_eq!(
        untaps.len(),
        1,
        "Kraj has exactly the granted untap ability"
    );
    let untap = untaps[0];
    let key = ability_usage_key(runner.state(), kraj, untap)
        .expect("the restored untap ability has a usage key");
    assert_eq!(
        runner.state().activated_abilities_this_game.get(&key),
        Some(&1),
        "the restored layer-stamped grant key must carry the released save's spent budget"
    );
    let result = runner.act(GameAction::ActivateAbility {
        source_id: kraj,
        ability_index: untap,
        payment_mode: CastPaymentMode::Auto,
    });
    assert!(
        matches!(
            result,
            Err(engine::game::engine::EngineError::ActionNotAllowed(ref message))
                if message.contains("OnlyOnce")
        ),
        "CR 602.5c: the spent Touch untap stays spent after restore, got {result:?}"
    );
}

/// The synthetic "Printed Untapper" is necessary here because no printed card
/// carries the standalone ability `{0}: Untap this creature. Activate only
/// once.`; Touch of Vitae is the only printed source and only grants that text
/// to another creature. The nearest standalone printed self-untap is Horseshoe
/// Crab's `{U}: Untap this creature.` This test needs an identically worded
/// native printed ability and transient grant on one object so the legacy-key
/// detector cannot confuse a current stamp with a released plain grant.
#[test]
fn current_save_with_printed_and_granted_identical_untap_restores() {
    const UNTAP: &str = "{0}: Untap this creature. Activate only once.";
    let db = shared_card_db().expect("the integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        vec![green_mana(), green_mana(), green_mana(), green_mana()],
    );
    let creature = scenario
        .add_creature_from_oracle(P0, "Printed Untapper", 1, 1, UNTAP)
        .id();
    let touch = scenario.add_real_card(P0, "Touch of Vitae", Zone::Hand, db);
    let mut runner = scenario.build();

    runner.cast(touch).target_object(creature).resolve();
    let untaps: Vec<usize> = runner.state().objects[&creature]
        .abilities
        .iter()
        .enumerate()
        .filter(|(_, definition)| {
            matches!(
                &*definition.effect,
                Effect::SetTapState {
                    state: engine::types::ability::TapStateChange::Untap,
                    ..
                }
            )
        })
        .map(|(index, _)| index)
        .collect();
    assert_eq!(untaps.len(), 2, "printed and granted untap must coexist");
    let printed = untaps
        .iter()
        .copied()
        .find(|&index| {
            runner.state().objects[&creature].abilities[index]
                .activated_ability_grant
                .is_none()
        })
        .expect("printed untap");
    let granted = untaps
        .iter()
        .copied()
        .find(|&index| {
            runner.state().objects[&creature].abilities[index]
                .activated_ability_grant
                .is_some()
        })
        .expect("granted untap");
    let printed_definition = runner.state().objects[&creature].abilities[printed].clone();
    let granted_definition = runner.state().objects[&creature].abilities[granted].clone();
    assert_eq!(
        printed_definition.clone().without_acquisition(),
        granted_definition.clone().without_acquisition(),
        "the printed and granted copies must be identically worded"
    );
    assert!(
        runner
            .state()
            .transient_continuous_effects
            .iter()
            .flat_map(|effect| effect.modifications.iter())
            .any(|modification| matches!(
                modification,
                engine::types::ability::ContinuousModification::GrantAbility { definition }
                    if definition.as_ref() == &printed_definition
            )),
        "reach: the old legacy detector would mistake this current stamp for a released grant"
    );

    runner.activate(creature, printed).resolve();
    let saved = PersistedGameState::capture(runner.state().clone());
    let value = serde_json::to_value(saved).expect("current save serializes");
    let decoded: PersistedGameState = serde_json::from_value(value).expect("current save decodes");
    let restored = restore_persisted_state(decoded)
        .expect("a current save with an identically worded printed ability must restore");
    let printed_key =
        ability_usage_key(restored.state(), creature, printed).expect("restored printed usage key");
    let granted_key =
        ability_usage_key(restored.state(), creature, granted).expect("restored granted usage key");
    assert_ne!(printed_key, granted_key);
    assert_eq!(
        restored
            .state()
            .activated_abilities_this_game
            .get(&printed_key),
        Some(&1),
        "the printed ability's spent usage key is preserved"
    );
    assert_eq!(
        restored
            .state()
            .activated_abilities_this_game
            .get(&granted_key),
        None,
        "the independent granted copy is not marked spent"
    );
}

/// Mid-activation released v0.154.0 save (see
/// `fixtures/legacy_saves/v0_154_0.provenance`): Kraj's granted Touch untap
/// ability is on the stack and its bare-text usage key also rides the stack
/// announcement and pending-activation guard. Restore must rewrite those
/// persisted announced carriers to the layer-stamped key.
#[test]
fn released_v0_154_pending_activation_migrates_announced_usage_keys() {
    const SAVE: &[u8] =
        include_bytes!("../fixtures/legacy_saves/v0_154_0/kraj_touch_untap_pending.json.gz");
    let mut runner = restore_released_save(SAVE);
    let kraj = runner
        .state()
        .objects
        .values()
        .find(|object| object.name == "Experiment Kraj")
        .expect("Experiment Kraj exists in the save")
        .id;
    let untap = ability_index_by_definition(&runner, kraj, |definition| {
        matches!(
            &*definition.effect,
            Effect::SetTapState {
                state: engine::types::ability::TapStateChange::Untap,
                ..
            }
        )
    });
    let key = ability_usage_key(runner.state(), kraj, untap)
        .expect("the restored untap ability has a usage key");
    let pending_ability = runner
        .state()
        .stack
        .get(0)
        .and_then(|entry| entry.ability())
        .expect("the pending activation is on the stack");
    assert_eq!(
        pending_ability.announced_usage_key.as_deref(),
        Some(&key),
        "the persisted announced usage key must migrate with the restored grant key"
    );
    assert!(
        runner.state().pending_activations.contains(&key),
        "the pending-activation guard must migrate to the restored grant key"
    );

    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().activated_abilities_this_game.get(&key),
        Some(&1),
        "resolving the pending activation must not split its budget onto the legacy key"
    );
    let result = runner.act(GameAction::ActivateAbility {
        source_id: kraj,
        ability_index: untap,
        payment_mode: CastPaymentMode::Auto,
    });
    assert!(
        matches!(
            result,
            Err(engine::game::engine::EngineError::ActionNotAllowed(ref message))
                if message.contains("OnlyOnce")
        ),
        "CR 602.5c: the spent untap stays spent after the pending activation resolves, got {result:?}"
    );
}

/// Released v0.154.0 save with Kraj's spent Touch of Vitae grant hidden by
/// Dress Down (see `fixtures/legacy_saves/v0_154_0.provenance`). Dress Down
/// removes the installed grant from Kraj in layer 6 while the transient grant
/// remains; after Dress Down is sacrificed at the beginning of the end step,
/// the grant returns with a stamped key. Restore must carry the spent bare
/// usage budget onto that key.
#[test]
fn released_v0_154_hidden_grant_preserves_spent_kind_after_dress_down_leaves() {
    const SAVE: &[u8] =
        include_bytes!("../fixtures/legacy_saves/v0_154_0/kraj_touch_untap_dress_down.json.gz");
    let mut runner = restore_released_save(SAVE);
    let kraj = runner
        .state()
        .objects
        .values()
        .find(|object| object.name == "Experiment Kraj")
        .expect("Experiment Kraj exists in the save")
        .id;
    let dress_down = runner
        .state()
        .objects
        .values()
        .find(|object| object.name == "Dress Down")
        .expect("Dress Down exists in the save")
        .id;
    assert!(
        runner.state().objects[&kraj].abilities.is_empty(),
        "precondition: Dress Down suppresses every Kraj ability in the released save"
    );
    assert!(runner.state().objects[&kraj].tapped);

    for _ in 0..16 {
        if runner.state().phase == Phase::End {
            break;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).unwrap();
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).unwrap();
            }
            other => panic!("unexpected prompt on the way to the end step: {other:?}"),
        }
    }
    assert_eq!(runner.state().phase, Phase::End);
    runner.advance_until_stack_empty();
    assert_eq!(
        zone_of(&runner, dress_down),
        Zone::Graveyard,
        "CR 514.2: Dress Down is sacrificed at the beginning of the end step"
    );
    let untap = ability_index_by_definition(&runner, kraj, |definition| {
        matches!(
            &*definition.effect,
            Effect::SetTapState {
                state: engine::types::ability::TapStateChange::Untap,
                ..
            }
        )
    });
    let key = ability_usage_key(runner.state(), kraj, untap)
        .expect("the restored grant has a usage key after Dress Down leaves");
    assert_eq!(
        runner.state().activated_abilities_this_game.get(&key),
        Some(&1),
        "the spent activation under the bare released key must migrate to the returned stamped grant key"
    );
    let result = runner.act(GameAction::ActivateAbility {
        source_id: kraj,
        ability_index: untap,
        payment_mode: CastPaymentMode::Auto,
    });
    assert!(
        matches!(
            result,
            Err(engine::game::engine::EngineError::ActionNotAllowed(ref message))
                if message.contains("OnlyOnce")
        ),
        "CR 602.5c: Dress Down leaving must not reopen the spent OnlyOnce grant, got {result:?}"
    );
}

/// Released v0.154.0 save at `WaitingFor::TargetSelection` for a target-bearing
/// printed old-style `OnlyOnce` ability borrowed from Duggan, Private Detective
/// by Quicksilver Elemental (see `fixtures/legacy_saves/v0_154_0.provenance`).
/// Its bare announced usage key lives only on `pending_cast.ability` (and the
/// activation trigger overlay), with no ledger entry yet; restore must migrate
/// it before target completion records the activation.
#[test]
fn released_v0_154_target_selection_migrates_granted_announced_usage_key() {
    const SAVE: &[u8] =
        include_bytes!("../fixtures/legacy_saves/v0_154_0/quicksilver_duggan_targeting.json.gz");
    let mut runner = restore_released_save(SAVE);
    let quicksilver = runner
        .state()
        .objects
        .values()
        .find(|object| object.name == "Quicksilver Elemental")
        .expect("Quicksilver exists in the save")
        .id;
    let grizzly_bears = runner
        .state()
        .objects
        .values()
        .find(|object| object.name == "Grizzly Bears" && object.zone == Zone::Battlefield)
        .expect("Grizzly Bears exists on the battlefield in the save")
        .id;
    let punch = ability_index_by_definition(&runner, quicksilver, |definition| {
        matches!(&*definition.effect, Effect::DealDamage { .. })
    });
    let key = ability_usage_key(runner.state(), quicksilver, punch)
        .expect("the restored copied punch has a usage key");
    let WaitingFor::TargetSelection { pending_cast, .. } = &runner.state().waiting_for else {
        panic!(
            "precondition: the released save is at TargetSelection, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        pending_cast.ability.announced_usage_key.as_deref(),
        Some(&key),
        "the persisted TargetSelection announced usage key must migrate to the restored printed-ability grant key"
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(grizzly_bears)),
        })
        .expect("choose the other creature target");
    runner.advance_until_stack_empty();
    assert_eq!(
        zone_of(&runner, grizzly_bears),
        Zone::Graveyard,
        "reach: Duggan's copied punch resolved for lethal damage on the chosen target"
    );
    assert_eq!(
        runner.state().activated_abilities_this_game.get(&key),
        Some(&1),
        "completing the target completes the activation under the migrated key"
    );
    let result = runner.act(GameAction::ActivateAbility {
        source_id: quicksilver,
        ability_index: punch,
        payment_mode: CastPaymentMode::Auto,
    });
    assert!(
        matches!(
            result,
            Err(engine::game::engine::EngineError::ActionNotAllowed(ref message))
                if message.contains("OnlyOnce")
        ),
        "CR 602.5c: target completion must not reopen the spent OnlyOnce grant, got {result:?}"
    );
}
