//! #12322 — Etali's permission must leave the reduction order and splicing to
//! the caster.

use super::support::{assert_complete, shared_card_db};
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ChoiceType, TargetRef};
use engine::types::actions::GameAction;
use engine::types::casting_costs::ReductionProvenance;
use engine::types::game_state::{CastOfferKind, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

#[test]
fn etali_offers_demilich_only_with_a_payable_reduction_order() {
    let db = shared_card_db().unwrap();
    for funded in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let etali = s.add_real_card(P0, "Etali, Primal Storm", Zone::Battlefield, db);
        s.add_real_card(P0, "Sapphire Leech", Zone::Battlefield, db);
        s.add_real_card(P1, "God-Pharaoh's Statue", Zone::Battlefield, db);
        let morophon = s.add_real_card(P0, "Morophon, the Boundless", Zone::Hand, db);
        let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
        let land = s.add_real_card(P0, "Forest", Zone::Library, db);
        let lich = s.add_real_card(P1, "Demilich", Zone::Library, db);
        let island = funded.then(|| s.add_real_card(P0, "Island", Zone::Battlefield, db));
        // With the Statue, Morophon costs nine and Bolt costs three.
        s.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 12],
        );
        let mut r = s.build();
        engine::game::rehydrate_game_from_card_db(r.state_mut(), db);

        r.cast(morophon).commit();
        r.resolve_top();
        assert!(
            matches!(&r.state().waiting_for, WaitingFor::NamedChoice {
            player: P0, choice_type: ChoiceType::CreatureType { .. }, options, ..
        } if options.iter().any(|option| option == "Wizard")),
            "expected Morophon's choice, got {:?}",
            r.state().waiting_for
        );
        r.act(GameAction::ChooseOption {
            choice: "Wizard".into(),
        })
        .unwrap();
        assert_complete(r.state());
        assert_eq!(r.state().objects[&morophon].zone, Zone::Battlefield);
        r.cast(bolt).target_player(P1).resolve();
        assert_complete(r.state());
        assert_eq!(r.state().objects[&bolt].zone, Zone::Graveyard);
        assert_eq!(r.life(P1), 17);
        assert!(r.state().players[0].mana_pool.is_empty());

        r.advance_to_combat();
        r.declare_attackers(&[(etali, AttackTarget::Player(P1))])
            .unwrap();
        assert_eq!(r.state().stack.len(), 1);
        assert_eq!(r.state().stack[0].source_id, etali);
        r.resolve_top();
        assert_eq!(r.state().objects[&land].zone, Zone::Exile);
        assert_eq!(r.state().objects[&lich].zone, Zone::Exile);
        let Some(island) = island else {
            // CR 608.2d + CR 601.2h: neither order is payable without mana.
            assert_complete(r.state());
            assert!(r.state().pending_cast.is_none());
            assert!(r.state().resolution_stack.is_empty());
            continue;
        };
        let WaitingFor::CastOffer {
            player: P0,
            kind: CastOfferKind::FreeCastWindow { candidates, .. },
        } = &r.state().waiting_for
        else {
            panic!(
                "expected Etali's cast window, got {:?}",
                r.state().waiting_for
            )
        };
        assert_eq!(candidates.as_slice(), [lich]);
        assert!(!r.state().objects[&island].tapped);
        r.act(GameAction::FreeCastWindowChoice {
            selection: Some(lich),
        })
        .unwrap();

        // CR 601.2f + CR 118.7b: Morophon first removes the blue increase.
        // Demilich then reduces generic mana. In reverse Morophon removes nothing.
        let WaitingFor::OrderCostReductions {
            player: P0,
            outcomes,
            reductions,
            pending_cast,
            ..
        } = &r.state().waiting_for
        else {
            panic!(
                "expected both reduction orders, got {:?}",
                r.state().waiting_for
            )
        };
        assert_eq!(pending_cast.object_id, lich);
        assert_eq!(reductions.len(), 2);
        let [cheap, expensive] = outcomes.as_slice() else {
            panic!("expected two distinct totals, got {outcomes:?}")
        };
        assert_eq!(cheap.locked_cost, ManaCost::generic(1));
        assert_eq!(expensive.locked_cost, ManaCost::generic(2));
        for (outcome, sources) in [(cheap, [morophon, lich]), (expensive, [lich, morophon])] {
            let order: Vec<_> = outcome
                .order
                .iter()
                .map(|&i| {
                    let ReductionProvenance::Static { source, .. } = reductions[i].provenance
                    else {
                        panic!("expected a printed cost reduction")
                    };
                    source
                })
                .collect();
            assert_eq!(order, sources);
        }
        assert!(!r.state().objects[&island].tapped);
        r.act(GameAction::OrderCostReductions {
            order: cheap.order.clone(),
            hybrid_announcement: cheap.hybrid_announcement.clone(),
        })
        .unwrap();
        assert_eq!(r.state().waiting_for, WaitingFor::Priority { player: P0 });
        assert!(r.state().objects[&island].tapped);
        assert_eq!(r.state().stack.len(), 1);
        let spell = &r.state().stack[0];
        assert_eq!((spell.id, spell.controller), (lich, P0));
        assert!(matches!(
            spell.kind,
            StackEntryKind::Spell {
                actual_mana_spent: 1,
                ..
            }
        ));
        // CR 608.3a: the creature enters under the spell controller's control.
        r.resolve_top();
        assert_complete(r.state());
        assert!(r.state().pending_cast.is_none());
        assert!(r.state().resolution_stack.is_empty());
        let creature = &r.state().objects[&lich];
        assert_eq!(
            (creature.zone, creature.controller, creature.owner),
            (Zone::Battlefield, P0, P1)
        );
        assert_eq!(r.state().objects[&land].zone, Zone::Exile);
    }
}

// CR 702.47a + CR 601.2f: Reach Through Mists costs {2} under the Statue. With
// Psychic Puppetry spliced and Killian as its target, it costs {2}{U} less {2}.
#[test]
fn etali_offers_reach_through_mists_if_splicing_earns_killians_discount() {
    let db = shared_card_db().unwrap();
    for (with_killian, with_puppetry) in [(true, true), (false, true), (true, false)] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let etali = s.add_real_card(P0, "Etali, Primal Storm", Zone::Battlefield, db);
        let killian = with_killian
            .then(|| s.add_real_card(P0, "Killian, Ink Duelist", Zone::Battlefield, db));
        let island = s.add_real_card(P0, "Island", Zone::Battlefield, db);
        s.add_real_card(P1, "God-Pharaoh's Statue", Zone::Battlefield, db);
        let puppetry =
            with_puppetry.then(|| s.add_real_card(P0, "Psychic Puppetry", Zone::Hand, db));
        // Etali exiles one Forest and Reach Through Mists draws the other.
        let forests = [(); 2].map(|()| s.add_real_card(P0, "Forest", Zone::Library, db));
        let reach = s.add_real_card(P1, "Reach Through Mists", Zone::Library, db);
        let mut r = s.build();
        engine::game::rehydrate_game_from_card_db(r.state_mut(), db);

        r.advance_to_combat();
        r.declare_attackers(&[(etali, AttackTarget::Player(P1))])
            .unwrap();
        assert_eq!(r.state().stack.len(), 1);
        assert_eq!(r.state().stack[0].source_id, etali);
        r.resolve_top();
        assert_eq!(r.state().objects[&reach].zone, Zone::Exile);
        let (Some(killian), Some(puppetry)) = (killian, puppetry) else {
            // CR 608.2d + CR 601.2h: one Island can't pay {2}.
            assert_complete(r.state());
            assert!(r.state().pending_cast.is_none());
            assert!(r.state().resolution_stack.is_empty());
            continue;
        };
        let WaitingFor::CastOffer {
            player: P0,
            kind: CastOfferKind::FreeCastWindow { candidates, .. },
        } = &r.state().waiting_for
        else {
            panic!(
                "expected Etali's cast window, got {:?}",
                r.state().waiting_for
            )
        };
        assert_eq!(candidates.as_slice(), [reach]);
        assert!(!r.state().objects[&island].tapped);
        r.act(GameAction::FreeCastWindowChoice {
            selection: Some(reach),
        })
        .unwrap();

        let WaitingFor::SpliceOffer {
            player: P0,
            eligible,
            pending_cast,
        } = &r.state().waiting_for
        else {
            panic!("expected the splice offer, got {:?}", r.state().waiting_for)
        };
        assert_eq!(pending_cast.object_id, reach);
        assert_eq!(eligible.as_slice(), [puppetry]);
        r.act(GameAction::RespondToSpliceOffer {
            card: Some(puppetry),
        })
        .unwrap();
        // CR 702.47c + CR 601.2c: the spell now has Psychic Puppetry's target.
        let WaitingFor::TargetSelection {
            player: P0,
            target_slots,
            ..
        } = &r.state().waiting_for
        else {
            panic!(
                "expected Psychic Puppetry's target, got {:?}",
                r.state().waiting_for
            )
        };
        assert_eq!(target_slots.len(), 1);
        assert!(target_slots[0]
            .legal_targets
            .contains(&TargetRef::Object(killian)));
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(killian)),
        })
        .unwrap();

        assert_eq!(r.state().waiting_for, WaitingFor::Priority { player: P0 });
        assert!(r.state().objects[&island].tapped);
        assert_eq!(r.state().stack.len(), 1);
        let spell = &r.state().stack[0];
        assert_eq!((spell.id, spell.controller), (reach, P0));
        assert!(matches!(
            spell.kind,
            StackEntryKind::Spell {
                actual_mana_spent: 1,
                ..
            }
        ));
        assert_eq!(r.state().objects[&puppetry].zone, Zone::Hand);

        r.resolve_top();
        // Psychic Puppetry: "You may tap or untap target permanent."
        let prompt = &r.state().waiting_for;
        assert!(
            matches!(prompt, WaitingFor::OptionalEffectChoice { .. }),
            "expected Psychic Puppetry's choice, got {prompt:?}"
        );
        r.act(GameAction::DecideOptionalEffect { accept: false })
            .unwrap();
        assert_complete(r.state());
        assert!(r.state().pending_cast.is_none());
        assert_eq!(r.state().objects[&reach].zone, Zone::Graveyard);
        let drawn = forests.map(|id| r.state().objects[&id].zone == Zone::Hand);
        assert_ne!(drawn[0], drawn[1], "one Forest is drawn, the other exiled");
        assert!(!r.state().objects[&killian].tapped);
    }
}
