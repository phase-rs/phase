//! #12322 — Etali's permission must leave the reduction order, splicing and
//! the mana payment to the caster.

use super::support::{assert_complete, shared_card_db};
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ChoiceType, TargetRef};
use engine::types::actions::GameAction;
use engine::types::casting_costs::ReductionProvenance;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    CastOfferKind, CastPaymentMode, ConvokeMode, PayCostKind, StackEntryKind, WaitingFor,
};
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

const STATUE: &str = "God-Pharaoh's Statue";
const THALIA: &str = "Thalia, Guardian of Thraben";
const GUIDE: &str = "Simian Spirit Guide";
const PROSPECTOR: &str = "Skirk Prospector";
const BEARS: &str = "Grizzly Bears";

struct EtaliCast {
    r: GameRunner,
    spell: ObjectId,
    forests: [ObjectId; 4],
}

// P0 attacks with Etali and `attackers` and exiles a Forest and P1's `spell`.
fn exile_with_etali(mut s: GameScenario, spell: &str, attackers: &[ObjectId]) -> EtaliCast {
    let db = shared_card_db().unwrap();
    s.at_phase(Phase::PreCombatMain);
    let etali = s.add_real_card(P0, "Etali, Primal Storm", Zone::Battlefield, db);
    let forests = [(); 4].map(|()| s.add_real_card(P0, "Forest", Zone::Library, db));
    let spell = s.add_real_card(P1, spell, Zone::Library, db);
    s.add_real_card(P1, "Forest", Zone::Library, db);
    let mut r = s.build();
    engine::game::rehydrate_game_from_card_db(r.state_mut(), db);
    r.advance_to_combat();
    let attacks: Vec<_> = std::iter::once(&etali)
        .chain(attackers)
        .map(|&id| (id, AttackTarget::Player(P1)))
        .collect();
    r.declare_attackers(&attacks).unwrap();
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].source_id, etali);
    r.resolve_top();
    assert_eq!(r.state().objects[&spell].zone, Zone::Exile);
    assert!(r.state().players[0].mana_pool.is_empty());
    EtaliCast { r, spell, forests }
}

impl EtaliCast {
    // Nothing is offered or left to do.
    fn assert_finished(&self) {
        assert_complete(self.r.state());
        assert!(self.r.state().pending_cast.is_none());
        assert!(self.r.state().resolution_stack.is_empty());
    }

    fn act(&mut self, action: GameAction) {
        self.r.act(action).unwrap();
    }

    fn accept(&mut self) {
        let WaitingFor::CastOffer {
            player: P0,
            kind: CastOfferKind::FreeCastWindow { candidates, .. },
        } = &self.r.state().waiting_for
        else {
            panic!(
                "expected Etali's cast window, got {:?}",
                self.r.state().waiting_for
            )
        };
        assert_eq!(candidates.as_slice(), [self.spell]);
        self.act(GameAction::FreeCastWindowChoice {
            selection: Some(self.spell),
        });
    }

    fn choose_target(&mut self, target: TargetRef) {
        let prompt = &self.r.state().waiting_for;
        assert!(
            matches!(prompt, WaitingFor::TargetSelection { player: P0, .. }),
            "expected a target, got {prompt:?}"
        );
        self.act(GameAction::ChooseTarget {
            target: Some(target),
        });
    }

    fn sacrifice(&mut self, creature: ObjectId) {
        let prompt = &self.r.state().waiting_for;
        assert!(
            matches!(prompt, WaitingFor::PayCost {
                player: P0, kind: PayCostKind::Sacrifice, choices, ..
            } if choices.contains(&creature)),
            "expected a sacrifice, got {prompt:?}"
        );
        self.act(GameAction::SelectCards {
            cards: vec![creature],
        });
    }

    // CR 601.2g: activate a mana ability during the payment.
    fn activate(&mut self, convoke_mode: Option<ConvokeMode>, source_id: ObjectId) {
        assert_eq!(
            self.r.state().waiting_for,
            WaitingFor::ManaPayment {
                player: P0,
                convoke_mode
            }
        );
        self.act(GameAction::ActivateAbility {
            source_id,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        });
    }

    fn pay_and_resolve(&mut self, spent: u32) {
        self.pay_and_resolve_to(spent, Zone::Graveyard);
    }

    fn pay_and_resolve_to(&mut self, spent: u32, zone: Zone) {
        self.act(GameAction::PassPriority);
        let state = self.r.state();
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
        assert!(state.players[0].mana_pool.is_empty());
        assert_eq!(state.stack.len(), 1);
        assert_eq!(
            (state.stack[0].id, state.stack[0].controller),
            (self.spell, P0)
        );
        assert!(
            matches!(&state.stack[0].kind, StackEntryKind::Spell { actual_mana_spent, .. }
                if *actual_mana_spent == spent),
            "{:?}",
            state.stack[0].kind
        );
        self.r.resolve_top();
        self.assert_finished();
        assert_eq!(self.zone(self.spell), zone);
    }

    fn zone(&self, id: ObjectId) -> Zone {
        self.r.state().objects[&id].zone
    }

    fn forests_in_hand(&self) -> usize {
        let drawn = |id: &&ObjectId| self.zone(**id) == Zone::Hand;
        self.forests.iter().filter(drawn).count()
    }
}

// CR 702.66a + CR 601.2g: Treasure Cruise costs {2} against the Statue. The
// Prospector makes {R} and a card exiled from the graveyard pays the rest.
#[test]
fn etali_offers_treasure_cruise_if_skirk_prospector_and_delve_pay_together() {
    let db = shared_card_db().unwrap();
    for with_prospector in [true, false] {
        let mut s = GameScenario::new();
        s.add_real_card(P1, STATUE, Zone::Battlefield, db);
        let delved = s.add_real_card(P0, BEARS, Zone::Graveyard, db);
        let prospector =
            with_prospector.then(|| s.add_real_card(P0, PROSPECTOR, Zone::Battlefield, db));
        let mut cast = exile_with_etali(s, "Treasure Cruise", prospector.as_slice());
        let Some(prospector) = prospector else {
            cast.assert_finished();
            continue;
        };
        cast.accept();
        cast.activate(Some(ConvokeMode::Delve), prospector);
        cast.sacrifice(prospector);
        cast.act(GameAction::TapForConvoke {
            object_id: delved,
            mana_type: ManaType::Colorless,
        });
        cast.pay_and_resolve(1);
        assert_eq!(cast.zone(delved), Zone::Exile);
        assert_eq!(cast.zone(prospector), Zone::Graveyard);
        assert_eq!(cast.forests_in_hand(), 3);
    }
}

// CR 702.66a: Treasure Cruise costs {3}. A card exiled from the graveyard pays {1},
// so it takes two Islands. Checks the offer only.
#[test]
fn etali_refuses_treasure_cruise_if_delve_and_an_island_leave_a_shortfall() {
    let db = shared_card_db().unwrap();
    for islands in [1, 2] {
        let mut s = GameScenario::new();
        s.add_real_card(P1, STATUE, Zone::Battlefield, db);
        s.add_real_card(P1, THALIA, Zone::Battlefield, db);
        s.add_real_card(P0, BEARS, Zone::Graveyard, db);
        for _ in 0..islands {
            s.add_real_card(P0, "Island", Zone::Battlefield, db);
        }
        let mut cast = exile_with_etali(s, "Treasure Cruise", &[]);
        if islands == 1 {
            cast.assert_finished();
            continue;
        }
        cast.accept();
        assert_eq!(
            cast.r.state().waiting_for,
            WaitingFor::ManaPayment {
                player: P0,
                convoke_mode: Some(ConvokeMode::Delve)
            }
        );
    }
}

// CR 702.51a + CR 601.2g: Stoke the Flames has a target and costs {2} against
// the Statue. The Prospector makes {R} and the Bears are tapped for the rest.
#[test]
fn etali_offers_stoke_the_flames_if_skirk_prospector_and_convoke_pay_together() {
    let db = shared_card_db().unwrap();
    for with_prospector in [true, false] {
        let mut s = GameScenario::new();
        s.add_real_card(P1, STATUE, Zone::Battlefield, db);
        let bears = s.add_real_card(P0, BEARS, Zone::Battlefield, db);
        let prospector =
            with_prospector.then(|| s.add_real_card(P0, PROSPECTOR, Zone::Battlefield, db));
        let mut cast = exile_with_etali(s, "Stoke the Flames", prospector.as_slice());
        let Some(prospector) = prospector else {
            cast.assert_finished();
            continue;
        };
        cast.accept();
        cast.choose_target(TargetRef::Player(P1));
        cast.activate(Some(ConvokeMode::Convoke), prospector);
        cast.sacrifice(prospector);
        cast.act(GameAction::TapForConvoke {
            object_id: bears,
            mana_type: ManaType::Colorless,
        });
        cast.pay_and_resolve(1);
        assert!(cast.r.state().objects[&bears].tapped);
        assert_eq!(cast.r.life(P1), 16);
    }
}

// CR 702.132a + CR 601.2g: Huddle Up costs {2} against the Statue. P1's Island
// pays {1} and the Guide in hand makes the other mana.
#[test]
fn etali_offers_huddle_up_if_assist_and_simian_spirit_guide_pay_together() {
    let db = shared_card_db().unwrap();
    for with_guide in [true, false] {
        let mut s = GameScenario::new();
        s.add_real_card(P1, STATUE, Zone::Battlefield, db);
        let island = s.add_real_card(P1, "Island", Zone::Battlefield, db);
        let guide = with_guide.then(|| s.add_real_card(P0, GUIDE, Zone::Hand, db));
        let mut cast = exile_with_etali(s, "Huddle Up", &[]);
        let Some(guide) = guide else {
            cast.assert_finished();
            continue;
        };
        cast.accept();
        // The last of the two target players can be chosen automatically.
        for player in [P0, P1] {
            if matches!(
                cast.r.state().waiting_for,
                WaitingFor::TargetSelection { .. }
            ) {
                cast.choose_target(TargetRef::Player(player));
            }
        }
        let prompt = &cast.r.state().waiting_for;
        assert!(
            matches!(prompt, WaitingFor::AssistChoosePlayer {
                player: P0, candidates, max_generic: 2, ..
            } if candidates.as_slice() == [P1]),
            "expected the assist offer, got {prompt:?}"
        );
        cast.act(GameAction::ChooseAssistPlayer { player: Some(P1) });
        cast.act(GameAction::CommitAssistPayment { generic: 1 });
        cast.activate(None, guide);
        cast.act(GameAction::PassPriority);
        let state = cast.r.state();
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
        assert_eq!(state.stack.len(), 1);
        assert_eq!(state.stack[0].id, cast.spell);
        assert!(state.objects[&island].tapped);
        assert!(state.players.iter().all(|p| p.mana_pool.is_empty()));
        cast.r.resolve_top();
        cast.assert_finished();
        assert_eq!(cast.zone(guide), Zone::Exile);
        assert_eq!(cast.forests_in_hand(), 1);
        assert_eq!(cast.r.state().players[1].hand.len(), 1);
    }
}

// CR 601.2b + CR 601.2g: X is announced before the targets, and the sacrifice
// is paid with the mana. The planner that looks for mana finds no Guide in hand.
#[test]
fn etali_offers_eliminate_the_competition_if_simian_spirit_guide_pays_the_tax() {
    let db = shared_card_db().unwrap();
    for with_guide in [true, false] {
        let mut s = GameScenario::new();
        let thalia = s.add_real_card(P1, THALIA, Zone::Battlefield, db);
        let bears = s.add_real_card(P0, BEARS, Zone::Battlefield, db);
        let guide = with_guide.then(|| s.add_real_card(P0, GUIDE, Zone::Hand, db));
        let mut cast = exile_with_etali(s, "Eliminate the Competition", &[]);
        let Some(guide) = guide else {
            cast.assert_finished();
            continue;
        };
        cast.accept();
        cast.act(GameAction::ChooseX { value: 1 });
        cast.choose_target(TargetRef::Object(thalia));
        cast.sacrifice(bears);
        cast.activate(None, guide);
        cast.pay_and_resolve(1);
        assert_eq!(cast.zone(guide), Zone::Exile);
        assert_eq!(cast.zone(bears), Zone::Graveyard);
        assert_eq!(cast.zone(thalia), Zone::Graveyard);
    }
}

// CR 601.2g: against {3}, one sacrifice to Ashnod's Altar isn't enough, but two
// are. The planner counts the Altar once.
#[test]
fn etali_offers_eliminate_the_competition_if_ashnods_altar_pays_with_two_creatures() {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new();
    s.add_real_card(P1, STATUE, Zone::Battlefield, db);
    let thalia = s.add_real_card(P1, THALIA, Zone::Battlefield, db);
    let altar = s.add_real_card(P0, "Ashnod's Altar", Zone::Battlefield, db);
    let [held, first, second] = [(); 3].map(|()| s.add_real_card(P0, BEARS, Zone::Battlefield, db));
    let mut cast = exile_with_etali(s, "Eliminate the Competition", &[]);
    cast.accept();
    cast.act(GameAction::ChooseX { value: 1 });
    cast.choose_target(TargetRef::Object(thalia));
    cast.sacrifice(held);
    for bears in [first, second] {
        cast.activate(None, altar);
        cast.sacrifice(bears);
    }
    cast.act(GameAction::PassPriority);
    let state = cast.r.state();
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(state.stack.len(), 1);
    assert_eq!(state.stack[0].id, cast.spell);
    assert_eq!(cast.zone(held), Zone::Graveyard);
    cast.r.resolve_top();
    cast.assert_finished();
    assert_eq!(cast.zone(thalia), Zone::Graveyard);
}

// CR 702.78a + CR 601.2g: Wort gives Fling conspire. That cost is offered before
// Fling's own sacrifice, so nothing asks about Fling's mana before its payment.
#[test]
fn etali_offers_fling_with_conspire_if_simian_spirit_guide_pays_the_tax() {
    let db = shared_card_db().unwrap();
    for with_guide in [true, false] {
        let mut s = GameScenario::new();
        s.add_real_card(P1, THALIA, Zone::Battlefield, db);
        let wort = s.add_real_card(P0, "Wort, the Raidmother", Zone::Battlefield, db);
        let guide = with_guide.then(|| s.add_real_card(P0, GUIDE, Zone::Hand, db));
        let mut cast = exile_with_etali(s, "Fling", &[]);
        let Some(guide) = guide else {
            cast.assert_finished();
            continue;
        };
        cast.accept();
        cast.choose_target(TargetRef::Player(P1));
        cast.sacrifice(wort);
        cast.activate(None, guide);
        cast.pay_and_resolve(1);
        assert_eq!(cast.zone(wort), Zone::Graveyard);
        assert_eq!(cast.r.life(P1), 17);
    }
}

// CR 702.78a + CR 601.2h: conspire comes before the spell's own cost (a discard,
// a tapping, a reveal or a counter), so nothing has asked about Thalia's {1} when
// that cost comes up. All four spells ask the planner once it is settled, and the
// planner doesn't find the Guide in hand.
#[test]
fn etali_refuses_a_conspire_spell_if_only_its_own_cost_can_be_paid() {
    let db = shared_card_db().unwrap();
    for (name, granting, drawn) in [
        ("Tormenting Voice", "Wort, the Raidmother", 2),
        ("Shared Discovery", "Raiding Schemes", 3),
        ("Calamity of the Titans", "Raiding Schemes", 0),
        ("Scarscale Ritual", "Raiding Schemes", 2),
    ] {
        for funding in [
            None,
            Some((GUIDE, Zone::Hand)),
            Some(("Island", Zone::Battlefield)),
        ] {
            let mut s = GameScenario::new();
            s.add_real_card(P1, THALIA, Zone::Battlefield, db);
            s.add_real_card(P0, granting, Zone::Battlefield, db);
            // Calamity reveals a colorless creature card. Ornithopter's mana value
            // of 0 leaves every permanent alone.
            let hand = [(); 2].map(|()| s.add_real_card(P0, "Ornithopter", Zone::Hand, db));
            let bears = [(); 4].map(|()| s.add_real_card(P0, BEARS, Zone::Battlefield, db));
            let source = funding.map(|(card, zone)| s.add_real_card(P0, card, zone, db));
            let mut cast = exile_with_etali(s, name, &[]);
            // CR 601.2g-h: Scarscale Ritual's counter is paid after the mana, so its
            // cast opens the mana payment, where the Guide can be exiled by hand.
            let by_hand = name == "Scarscale Ritual" && matches!(funding, Some((GUIDE, _)));
            let Some(mana) = source.filter(|_| by_hand || matches!(funding, Some(("Island", _))))
            else {
                cast.assert_finished();
                for id in bears {
                    assert!(cast.r.state().objects[&id]
                        .counters(Reader::Outside)
                        .is_empty());
                }
                continue;
            };
            cast.accept();
            if by_hand {
                cast.activate(None, mana);
                cast.act(GameAction::PassPriority);
            }
            let cards = match name {
                "Shared Discovery" => bears.to_vec(),
                "Scarscale Ritual" => vec![bears[0]],
                _ => vec![hand[0]],
            };
            let prompt = &cast.r.state().waiting_for;
            assert!(
                matches!(prompt, WaitingFor::PayCost { player: P0, choices, .. }
                    if cards.iter().all(|id| choices.contains(id))),
                "expected the cost of {name}, got {prompt:?}"
            );
            cast.act(GameAction::SelectCards { cards });
            let state = cast.r.state();
            if name == "Scarscale Ritual" {
                assert_eq!(
                    state.objects[&bears[0]]
                        .counters(Reader::Outside)
                        .get(&CounterType::Minus1Minus1),
                    Some(&1)
                );
            }
            assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
            if by_hand {
                assert_eq!(state.objects[&mana].zone, Zone::Exile);
            } else {
                assert!(state.objects[&mana].tapped);
            }
            assert_eq!(state.stack.len(), 1);
            assert_eq!(state.stack[0].id, cast.spell);
            cast.r.resolve_top();
            cast.assert_finished();
            assert_eq!(cast.zone(cast.spell), Zone::Graveyard);
            assert_eq!(cast.forests_in_hand(), drawn);
        }
    }
}

// CR 702.78a + CR 601.2h: conspire comes before Bone Shards' "sacrifice a creature
// or discard a card". Without a creature only the discard is left. The cast asks
// the planner after it, and the planner doesn't find the Guide in hand.
#[test]
fn dragonstorm_refuses_bone_shards_with_conspire_if_only_the_discard_can_be_paid() {
    let db = shared_card_db().unwrap();
    for with_island in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let thalia = s.add_real_card(P1, THALIA, Zone::Battlefield, db);
        s.add_real_card(P0, "Raiding Schemes", Zone::Battlefield, db);
        s.add_real_card(P0, GUIDE, Zone::Hand, db);
        let bears = s.add_real_card(P0, BEARS, Zone::Hand, db);
        let storm = s.add_real_card(P0, "Breaching Dragonstorm", Zone::Hand, db);
        let shards = s.add_real_card(P0, "Bone Shards", Zone::Library, db);
        let island = with_island.then(|| s.add_real_card(P0, "Island", Zone::Battlefield, db));
        // Thalia makes the Dragonstorm cost {5}{R}.
        s.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 6],
        );
        let mut r = s.build();
        engine::game::rehydrate_game_from_card_db(r.state_mut(), db);
        r.cast(storm).commit();
        r.advance_until_stack_empty();
        assert_eq!(r.state().objects[&storm].zone, Zone::Battlefield);
        assert!(r.state().players[0].mana_pool.is_empty());
        let Some(island) = island else {
            assert_complete(r.state());
            assert!(r.state().pending_cast.is_none());
            assert_eq!(r.state().objects[&shards].zone, Zone::Hand);
            continue;
        };
        assert!(!r.state().objects[&island].tapped);
        let prompt = &r.state().waiting_for;
        assert!(
            matches!(prompt, WaitingFor::OptionalEffectChoice { .. }),
            "expected the Dragonstorm's offer, got {prompt:?}"
        );
        r.act(GameAction::DecideOptionalEffect { accept: true })
            .unwrap();
        // Thalia is the only target and can be chosen automatically.
        if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
            r.act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(thalia)),
            })
            .unwrap();
        }
        let prompt = &r.state().waiting_for;
        assert!(
            matches!(prompt, WaitingFor::OptionalCostChoice { player: P0, .. }),
            "expected the choice of costs, got {prompt:?}"
        );
        r.act(GameAction::DecideOptionalCost { index: 1 }).unwrap();
        r.act(GameAction::SelectCards { cards: vec![bears] })
            .unwrap();
        assert_eq!(r.state().waiting_for, WaitingFor::Priority { player: P0 });
        assert!(r.state().objects[&island].tapped);
        assert_eq!(r.state().stack.len(), 1);
        assert_eq!(r.state().stack[0].id, shards);
        r.resolve_top();
        assert_complete(r.state());
        for id in [bears, thalia, shards] {
            assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
        }
    }
}

// CR 702.66a: Hogaak costs {2} against the Statue and has convoke and delve. No
// creature can be tapped, so two cards from the graveyard pay for it.
#[test]
fn etali_offers_hogaak_if_delve_pays_without_a_creature_to_tap() {
    let db = shared_card_db().unwrap();
    for cards in [2, 1] {
        let mut s = GameScenario::new();
        s.add_real_card(P1, STATUE, Zone::Battlefield, db);
        let delved: Vec<_> = (0..cards)
            .map(|_| s.add_real_card(P0, BEARS, Zone::Graveyard, db))
            .collect();
        let mut cast = exile_with_etali(s, "Hogaak, Arisen Necropolis", &[]);
        if cards == 1 {
            cast.assert_finished();
            continue;
        }
        cast.accept();
        for &object_id in &delved {
            assert_eq!(
                cast.r.state().waiting_for,
                WaitingFor::ManaPayment {
                    player: P0,
                    convoke_mode: Some(ConvokeMode::Convoke)
                }
            );
            cast.act(GameAction::TapForConvoke {
                object_id,
                mana_type: ManaType::Colorless,
            });
        }
        cast.pay_and_resolve_to(0, Zone::Battlefield);
        for id in delved {
            assert_eq!(cast.zone(id), Zone::Exile);
        }
    }
}

// CR 702.42a + CR 702.78a + CR 601.2g: Solar Tide's entwine cost is to sacrifice
// two lands. Conspire is offered before it, so nothing asks about Thalia's {1}
// before the payment. Evolving Wilds has no mana ability.
#[test]
fn etali_offers_entwined_solar_tide_with_conspire_if_simian_spirit_guide_pays_the_tax() {
    let db = shared_card_db().unwrap();
    for with_guide in [true, false] {
        let mut s = GameScenario::new();
        let thalia = s.add_real_card(P1, THALIA, Zone::Battlefield, db);
        s.add_real_card(P0, "Raiding Schemes", Zone::Battlefield, db);
        let giant = s.add_real_card(P0, "Hill Giant", Zone::Battlefield, db);
        let lands = [(); 2].map(|()| s.add_real_card(P0, "Evolving Wilds", Zone::Battlefield, db));
        let guide = with_guide.then(|| s.add_real_card(P0, GUIDE, Zone::Hand, db));
        let mut cast = exile_with_etali(s, "Solar Tide", &[]);
        let Some(guide) = guide else {
            cast.assert_finished();
            continue;
        };
        cast.accept();
        cast.act(GameAction::SelectModes {
            indices: vec![0, 1],
        });
        let prompt = &cast.r.state().waiting_for;
        assert!(
            matches!(prompt, WaitingFor::PayCost {
                player: P0, kind: PayCostKind::Sacrifice, choices, count: 2, min_count: 2, ..
            } if choices.len() == 2 && lands.iter().all(|id| choices.contains(id))),
            "expected the entwine cost, got {prompt:?}"
        );
        cast.act(GameAction::SelectCards {
            cards: lands.to_vec(),
        });
        cast.activate(None, guide);
        cast.pay_and_resolve(1);
        for id in [lands[0], lands[1], thalia, giant] {
            assert_eq!(cast.zone(id), Zone::Graveyard);
        }
        assert_eq!(cast.zone(guide), Zone::Exile);
    }
}
