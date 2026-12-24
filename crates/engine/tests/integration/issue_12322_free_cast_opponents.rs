//! #12322 — taxed free casts with choices between two opponents.

use super::support::{
    advance_until_stack_empty_and_collect_events, assert_complete, assert_damage_dealt,
    shared_card_db,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AdditionalCostOrigin, Effect, TargetRef};
use engine::types::actions::{CastChoice, GameAction};
use engine::types::card_type::CoreType;
use engine::types::game_state::{
    CastOfferKind, CastOpponentChoicePurpose, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::GiftKind;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

fn taxed_board(color: ManaType, count: usize) -> GameScenario {
    let mut s = GameScenario::new_n_player(3, 7);
    s.at_phase(Phase::PreCombatMain);
    s.add_real_card(
        P1,
        "Thalia, Guardian of Thraben",
        Zone::Battlefield,
        shared_card_db().unwrap(),
    );
    s.with_mana_pool(
        P0,
        vec![ManaUnit::new(color, ObjectId(0), false, vec![]); count],
    );
    s
}

fn assert_finished(r: &GameRunner) {
    assert_complete(r.state());
    assert!(r.state().pending_cast.is_none());
    assert!(r.state().resolution_stack.is_empty());
}

fn assert_paid_spell(r: &GameRunner, id: ObjectId, spent: u32) {
    let spell = r.state().stack.last().expect("expected the spell on top");
    assert_eq!((spell.id, spell.controller), (id, P0));
    assert!(
        matches!(spell.kind, StackEntryKind::Spell {actual_mana_spent, ..} if actual_mana_spent == spent),
        "expected {spent} mana spent, got {:?}",
        spell.kind
    );
    assert_eq!(r.state().objects[&id].zone, Zone::Stack);
}

struct Offering {
    spell: ObjectId,
    targets: [ObjectId; 4],
    spare_land: ObjectId,
    opposing_islands: [ObjectId; 2],
}

impl Offering {
    fn add(s: &mut GameScenario, origin: Zone) -> Self {
        let db = shared_card_db().unwrap();
        Self {
            spell: s.add_real_card(P0, "Volcanic Offering", origin, db),
            targets: [
                s.add_real_card(P1, "Command Tower", Zone::Battlefield, db),
                s.add_real_card(P2, "Command Tower", Zone::Battlefield, db),
                s.add_real_card(P2, "Hill Giant", Zone::Battlefield, db),
                s.add_real_card(P1, "Hill Giant", Zone::Battlefield, db),
            ],
            spare_land: s.add_real_card(P1, "Command Tower", Zone::Battlefield, db),
            opposing_islands: [P1, P2].map(|p| s.add_real_card(p, "Island", Zone::Battlefield, db)),
        }
    }

    fn announce_and_resolve(&self, r: &mut GameRunner, island: ObjectId, below: usize) {
        // CR 601.2c + CR 115.10a: choose an opponent separately for each
        // group. Each chosen opponent announces a target in that group.
        for (index, kind, opponent) in [(1, CoreType::Land, P1), (2, CoreType::Creature, P2)] {
            let WaitingFor::ChooseAnnouncingOpponent {
                player: P0,
                candidates,
                choice_index,
                choice_count: 2,
                target_type,
                pending_cast,
                ..
            } = &r.state().waiting_for
            else {
                panic!(
                    "expected opponent choice {index}, got {:?}",
                    r.state().waiting_for
                );
            };
            assert_eq!(pending_cast.object_id, self.spell);
            assert_eq!(candidates.as_slice(), [P1, P2]);
            assert_eq!(*choice_index, index);
            assert_eq!(*target_type, Some(kind));
            r.act(GameAction::ChooseAnnouncingOpponent { opponent })
                .unwrap();
        }
        for (i, player) in [P0, P1, P0, P2].into_iter().enumerate() {
            let WaitingFor::TargetSelection {
                player: actor,
                selection,
                target_slots,
                pending_cast,
                ..
            } = &r.state().waiting_for
            else {
                panic!("expected target {i}, got {:?}", r.state().waiting_for);
            };
            assert_eq!(pending_cast.object_id, self.spell);
            assert_eq!((*actor, selection.current_slot), (player, i));
            let target = TargetRef::Object(self.targets[i]);
            assert!(target_slots[i].legal_targets.contains(&target));
            assert!(!r.state().objects[&island].tapped);
            r.act(GameAction::ChooseTarget {
                target: Some(target),
            })
            .unwrap();
        }
        // CR 118.9d + CR 601.2h: the caster pays Thalia's increase even
        // when an opponent announced the last target.
        assert_paid_spell(r, self.spell, 1);
        assert_eq!(r.state().stack.len(), below + 1);
        assert_eq!(r.state().waiting_for, WaitingFor::Priority { player: P0 });
        assert!(r.state().objects[&island].tapped);
        assert!(self
            .opposing_islands
            .iter()
            .all(|id| !r.state().objects[id].tapped));
        let events = advance_until_stack_empty_and_collect_events(r);
        assert_finished(r);
        for id in self.targets {
            assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
        }
        for &id in &self.targets[2..] {
            assert_damage_dealt(&events, self.spell, TargetRef::Object(id), 7, false);
        }
        assert_eq!(r.state().objects[&self.spare_land].zone, Zone::Battlefield);
    }
}

#[test]
fn gearhulk_casts_taxed_volcanic_offering_with_two_announcing_opponents() {
    let db = shared_card_db().unwrap();
    let mut s = taxed_board(ManaType::Blue, 6);
    let gearhulk = s.add_real_card(P0, "Torrential Gearhulk", Zone::Hand, db);
    let offering = Offering::add(&mut s, Zone::Graveyard);
    let shock = s.add_real_card(P0, "Shock", Zone::Graveyard, db);
    let island = s.add_real_card(P0, "Island", Zone::Battlefield, db);
    let mut r = s.build();
    engine::game::rehydrate_game_from_card_db(r.state_mut(), db);
    r.cast(gearhulk).commit();
    assert_paid_spell(&r, gearhulk, 6);
    r.resolve_top();
    assert_eq!(r.state().objects[&gearhulk].zone, Zone::Battlefield);
    assert!(r.state().players[0].mana_pool.is_empty());
    // CR 603.3d: target the actual instant when putting the trigger on the stack.
    let WaitingFor::TriggerTargetSelection {
        player: P0,
        target_slots,
        ..
    } = &r.state().waiting_for
    else {
        panic!(
            "expected Gearhulk's trigger, got {:?}",
            r.state().waiting_for
        );
    };
    let legal = &target_slots[0].legal_targets;
    let target = TargetRef::Object(offering.spell);
    assert_eq!(legal.len(), 2);
    assert!(legal.contains(&target) && legal.contains(&TargetRef::Object(shock)));
    r.act(GameAction::ChooseTarget {
        target: Some(target),
    })
    .unwrap();
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].source_id, gearhulk);
    r.resolve_top();
    assert_eq!(r.state().objects[&offering.spell].zone, Zone::Graveyard);
    assert!(offering
        .opposing_islands
        .iter()
        .all(|id| !r.state().objects[id].tapped));
    assert!(
        matches!(r.state().waiting_for, WaitingFor::OptionalEffectChoice {
            player: P0, source_id, decision_subject_id: Some(id), ..
        } if source_id == gearhulk && id == offering.spell),
        "expected Gearhulk to offer Volcanic Offering, got {:?}",
        r.state().waiting_for
    );
    assert!(!r.state().objects[&island].tapped);
    r.act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    offering.announce_and_resolve(&mut r, island, 0);
    assert_eq!(r.state().objects[&offering.spell].zone, Zone::Exile);
    assert_eq!(r.state().objects[&shock].zone, Zone::Graveyard);
}

#[test]
fn apex_cascades_into_taxed_volcanic_offering_above_three_other_triggers() {
    let db = shared_card_db().unwrap();
    let mut s = taxed_board(ManaType::Green, 10);
    let apex = s.add_real_card(P0, "Apex Devastator", Zone::Hand, db);
    let offering = Offering::add(&mut s, Zone::Library);
    let island = s.add_real_card(P0, "Island", Zone::Battlefield, db);
    let mut r = s.build();
    engine::game::rehydrate_game_from_card_db(r.state_mut(), db);
    r.cast(apex).commit();
    // CR 702.85c: each cascade triggers separately.
    assert_eq!(r.state().stack.len(), 5);
    assert_eq!(r.state().stack[0].id, apex);
    assert!(r.state().stack.iter().skip(1).all(|trigger| matches!(&trigger.kind,
        StackEntryKind::TriggeredAbility {ability, ..} if ability.source_id == apex && matches!(ability.effect, Effect::Cascade))));
    assert!(r.state().players[0].mana_pool.is_empty());
    r.resolve_top();
    // CR 702.85a: the first cascade offers the exiled hit below Apex's mana value.
    assert_eq!(r.state().objects[&offering.spell].zone, Zone::Exile);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::CastOffer {player: P0,
        kind: CastOfferKind::Cascade {hit_card, source_mv: 10, source_id, ..}
    } if source_id == apex && hit_card == offering.spell)
    );
    assert!(!r.state().objects[&island].tapped);
    r.act(GameAction::CascadeChoice {
        choice: CastChoice::Cast,
    })
    .unwrap();
    offering.announce_and_resolve(&mut r, island, 4);
    assert_eq!(r.state().objects[&offering.spell].zone, Zone::Graveyard);
    assert_eq!(r.state().objects[&apex].zone, Zone::Battlefield);
}

#[test]
fn invoke_offers_long_rivers_pull_with_a_payable_gift_against_bolt() {
    let db = shared_card_db().unwrap();
    for funded in [false, true] {
        // Pay two for Bolt and six for Invoke. Neither spell is a creature.
        let mut s = taxed_board(ManaType::Red, 8);
        let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
        let invoke = s.add_real_card(P0, "Invoke Calamity", Zone::Hand, db);
        let pull = s.add_real_card(P0, "Long River's Pull", Zone::Graveyard, db);
        let island = funded.then(|| s.add_real_card(P0, "Island", Zone::Battlefield, db));
        let other_draw = s.add_real_card(P1, "Forest", Zone::Library, db);
        let gift = s.add_real_card(P2, "Island", Zone::Library, db);
        let mut r = s.build();
        engine::game::rehydrate_game_from_card_db(r.state_mut(), db);

        r.cast(bolt).target_player(P1).commit();
        assert_paid_spell(&r, bolt, 2);
        r.cast(invoke).commit();
        assert_paid_spell(&r, invoke, 6);
        assert_eq!(r.state().stack.len(), 2);
        assert_eq!(r.state().stack[0].id, bolt);
        assert!(r.state().players[0].mana_pool.is_empty());
        r.resolve_top();
        assert_eq!(r.state().objects[&pull].zone, Zone::Graveyard);
        let Some(island) = island else {
            // CR 608.2d: with the tax unpaid, Invoke finishes without an offer.
            assert_eq!(r.state().waiting_for, WaitingFor::Priority { player: P0 });
            assert_eq!(r.state().objects[&invoke].zone, Zone::Exile);
            assert_paid_spell(&r, bolt, 2);
            r.resolve_top();
            assert_finished(&r);
            assert_eq!(r.life(P1), 17);
            assert_eq!(r.state().objects[&gift].zone, Zone::Library);
            continue;
        };
        let WaitingFor::CastOffer {
            player: P0,
            kind: CastOfferKind::FreeCastWindow { candidates, .. },
        } = &r.state().waiting_for
        else {
            panic!(
                "expected Invoke to offer Pull, got {:?}",
                r.state().waiting_for
            );
        };
        assert_eq!(candidates.as_slice(), [pull]);
        assert!(!r.state().objects[&island].tapped);
        r.act(GameAction::FreeCastWindowChoice {
            selection: Some(pull),
        })
        .unwrap();

        // CR 702.174a: promising a gift chooses an opponent during casting.
        assert!(
            matches!(&r.state().waiting_for, WaitingFor::OptionalCostChoice {
            player: P0, origin: AdditionalCostOrigin::Gift, pending_cast, ..
        } if pending_cast.object_id == pull),
            "expected Gift, got {:?}",
            r.state().waiting_for
        );
        r.act(GameAction::DecideOptionalCost { index: 0 }).unwrap();
        let WaitingFor::ChooseGiftRecipient {
            player: P0,
            candidates,
            purpose: CastOpponentChoicePurpose::Gift,
            gift_kind: Some(GiftKind::Card),
            pending_cast,
        } = &r.state().waiting_for
        else {
            panic!("expected Gift recipient, got {:?}", r.state().waiting_for);
        };
        assert_eq!(pending_cast.object_id, pull);
        assert_eq!(pending_cast.ability.context.gift_recipient, None);
        assert_eq!(candidates.as_slice(), [P1, P2]);
        r.act(GameAction::ChooseGiftRecipient { opponent: P2 })
            .unwrap();

        // CR 702.174m + CR 601.2c: the promise enables the unrestricted target.
        let WaitingFor::TargetSelection {
            player: P0,
            target_slots,
            pending_cast,
            ..
        } = &r.state().waiting_for
        else {
            panic!("expected a spell target, got {:?}", r.state().waiting_for);
        };
        assert_eq!(pending_cast.object_id, pull);
        assert_eq!(pending_cast.ability.context.gift_recipient, Some(P2));
        let target = TargetRef::Object(bolt);
        assert_eq!(target_slots.len(), 1);
        assert!(target_slots[0].legal_targets.contains(&target));
        assert!(!r.state().objects[&island].tapped);
        r.act(GameAction::ChooseTarget {
            target: Some(target),
        })
        .unwrap();

        // CR 608.2g: Invoke finishes before the counterspell resolves.
        assert_eq!(r.state().waiting_for, WaitingFor::Priority { player: P0 });
        assert_eq!(r.state().objects[&invoke].zone, Zone::Exile);
        assert_eq!(r.state().stack.len(), 2);
        assert_eq!(r.state().stack[0].id, bolt);
        assert_paid_spell(&r, pull, 1);
        assert!(r.state().objects[&island].tapped);
        assert_eq!(r.state().objects[&gift].zone, Zone::Library);
        // CR 702.174b + CR 702.174e: the chosen opponent draws on resolution.
        r.resolve_top();
        assert_finished(&r);
        assert_eq!(r.state().objects[&gift].zone, Zone::Hand);
        assert_eq!(r.state().objects[&other_draw].zone, Zone::Library);
        assert_eq!(r.state().objects[&pull].zone, Zone::Exile);
        assert_eq!(r.state().objects[&bolt].zone, Zone::Graveyard);
        assert_eq!(r.life(P1), 20);
    }
}
