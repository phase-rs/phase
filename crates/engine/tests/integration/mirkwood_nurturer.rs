use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::CounterType;

const NURTURER: &str = "When this creature enters, return up to one other target permanent you control to its owner's hand. If you do, put a +1/+1 counter on this creature.";
const NOBODY: &str = "When this creature enters, return up to one other target artifact you control to its owner's hand. Scry 1. (Look at the top card of your library. You may put that card on the bottom.)";
const LION: &str =
    "Flash\nWhen this creature enters, return a creature you control to its owner's hand.";

fn scenario() -> GameScenario {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s
}

fn nurturer(s: &mut GameScenario) -> ObjectId {
    s.add_creature_to_hand_from_oracle(P0, "Mirkwood Nurturer", 3, 2, NURTURER)
        .id()
}

fn cast_creature(r: &mut GameRunner, source: ObjectId) {
    r.cast(source).commit();
    // The trigger can replace its source spell on the stack without changing
    // the stack's length. Stop at the first window after the creature enters.
    for _ in 0..2 {
        if r.state().objects[&source].zone != Zone::Stack {
            break;
        }
        r.act(GameAction::PassPriority).unwrap();
    }
    assert_eq!(r.state().objects[&source].zone, Zone::Battlefield);
}

fn choose(r: &mut GameRunner, legal: &[ObjectId], chosen: Option<ObjectId>) {
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        selection,
        ..
    } = &r.state().waiting_for
    else {
        panic!(
            "expected announcement-time choice, got {:?}",
            r.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(selection.current_slot, 0);
    assert_eq!(target_slots.len(), 1);
    let slot = &target_slots[0];
    assert!(slot.optional);
    assert_eq!(slot.legal_targets.len(), legal.len());
    for id in legal {
        assert!(slot.legal_targets.contains(&TargetRef::Object(*id)));
    }
    r.act(GameAction::ChooseTarget {
        target: chosen.map(TargetRef::Object),
    })
    .unwrap();
}

fn assert_trigger(r: &GameRunner, source: ObjectId, chosen: Option<ObjectId>) {
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(r.state().stack.len(), 1);
    let entry = &r.state().stack[0];
    assert_eq!(entry.source_id, source);
    assert_eq!(entry.controller, P0);
    let StackEntryKind::TriggeredAbility { ability, .. } = &entry.kind else {
        panic!("expected ETB trigger")
    };
    assert_eq!(
        ability.targets,
        chosen
            .map(TargetRef::Object)
            .into_iter()
            .collect::<Vec<_>>()
    );
}

fn assert_done(r: &GameRunner) {
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        r.state().waiting_for
    );
    assert!(r.state().stack.is_empty());
}

fn assert_counters(r: &GameRunner, id: ObjectId, expected: u32) {
    assert_eq!(
        r.state().objects[&id]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        expected
    );
}

#[test]
fn decline_the_only_other_permanent() {
    let mut s = scenario();
    let ally = s.add_creature(P0, "Ally", 1, 1).id();
    let enemy = s.add_creature(P1, "Enemy", 1, 1).id();
    let source = nurturer(&mut s);
    let mut r = s.build();
    cast_creature(&mut r, source);
    choose(&mut r, &[ally], None);
    assert_trigger(&r, source, None);
    r.resolve_top();
    assert_done(&r);
    for id in [source, ally, enemy] {
        assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
    }
    assert_counters(&r, source, 0);
}

#[test]
fn chosen_permanent_returns_to_its_owner_and_only_the_source_gets_a_counter() {
    let mut s = scenario();
    let ally = s.add_creature(P0, "Mirkwood Nurturer", 3, 2).id();
    let borrowed = s
        .add_creature(P1, "Borrowed creature", 1, 1)
        .controlled_by(P0)
        .id();
    let bystander = s.add_creature(P1, "Bystander", 1, 1).id();
    let source = nurturer(&mut s);
    let mut r = s.build();
    cast_creature(&mut r, source);
    choose(&mut r, &[ally, borrowed], Some(borrowed));
    assert_trigger(&r, source, Some(borrowed));
    r.resolve_top();
    assert_done(&r);
    assert!(r
        .state()
        .players
        .iter()
        .find(|p| p.id == P1)
        .unwrap()
        .hand
        .contains(&borrowed));
    for id in [source, ally, bystander] {
        assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
    }
    assert_counters(&r, ally, 0);
    assert_counters(&r, source, 1);
}

fn disenchant(s: &mut GameScenario) -> ObjectId {
    s.add_spell_to_hand_from_oracle(
        P0,
        "Disenchant",
        true,
        "Destroy target artifact or enchantment.",
    )
    .id()
}

fn destroy_in_response(r: &mut GameRunner, instant: ObjectId, artifact: ObjectId) {
    r.cast(instant).target_object(artifact).commit();
    assert_eq!(r.state().stack.len(), 2);
    r.resolve_top();
    assert_eq!(r.state().objects[&artifact].zone, Zone::Graveyard);
}

#[test]
fn illegal_target_at_resolution_neither_reselects_nor_grants_a_counter() {
    let mut s = scenario();
    let ally = s.add_creature(P0, "Ally", 1, 1).id();
    let artifact = s.add_artifact_from_oracle(P0, "Relic", "").id();
    let instant = disenchant(&mut s);
    let source = nurturer(&mut s);
    let mut r = s.build();
    cast_creature(&mut r, source);
    choose(&mut r, &[ally, artifact], Some(artifact));
    assert_trigger(&r, source, Some(artifact));
    destroy_in_response(&mut r, instant, artifact);
    assert_trigger(&r, source, Some(artifact));
    r.resolve_top();
    assert_done(&r);
    assert_eq!(r.state().objects[&ally].zone, Zone::Battlefield);
    assert_counters(&r, source, 0);
}

#[test]
fn no_other_controlled_permanent_allows_a_zero_target_trigger() {
    let mut s = scenario();
    let enemy = s.add_creature(P1, "Enemy", 1, 1).id();
    let source = nurturer(&mut s);
    let mut r = s.build();
    cast_creature(&mut r, source);
    if matches!(
        r.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ) {
        choose(&mut r, &[], None);
    }
    assert_trigger(&r, source, None);
    r.resolve_top();
    assert_done(&r);
    for id in [source, enemy] {
        assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
    }
    assert_counters(&r, source, 0);
}

#[test]
fn whitemane_lion_chooses_at_resolution_and_can_return_itself() {
    for has_ally in [false, true] {
        let mut s = scenario();
        let ally = has_ally.then(|| s.add_creature(P0, "Ally", 1, 1).id());
        let lion = s
            .add_creature_to_hand_from_oracle(P0, "Whitemane Lion", 2, 2, LION)
            .id();
        let mut r = s.build();
        cast_creature(&mut r, lion);
        assert_trigger(&r, lion, None);
        r.resolve_top();
        if let Some(ally) = ally {
            let WaitingFor::EffectZoneChoice {
                player,
                cards,
                count,
                min_count,
                up_to,
                ..
            } = &r.state().waiting_for
            else {
                panic!("expected Whitemane Lion's resolution choice")
            };
            assert_eq!((*player, *count, *min_count, *up_to), (P0, 1, 1, false));
            assert_eq!(cards.len(), 2);
            assert!(cards.contains(&ally) && cards.contains(&lion));
            r.act(GameAction::SelectCards { cards: vec![lion] })
                .unwrap();
            assert_eq!(r.state().objects[&ally].zone, Zone::Battlefield);
        }
        assert_done(&r);
        assert_eq!(r.state().objects[&lion].zone, Zone::Hand);
    }
}

#[test]
fn nobody_scries_on_decline_but_not_after_its_only_target_becomes_illegal() {
    for invalidate in [false, true] {
        let mut s = scenario();
        let bottom = s.add_card_to_library_top(P0, "Bottom");
        let top = s.add_card_to_library_top(P0, "Top");
        let artifact = s.add_artifact_from_oracle(P0, "Relic", "").id();
        let instant = disenchant(&mut s);
        let source = s
            .add_creature_to_hand_from_oracle(P0, "Nobody", 3, 2, NOBODY)
            .id();
        let mut r = s.build();
        cast_creature(&mut r, source);
        let chosen = invalidate.then_some(artifact);
        choose(&mut r, &[artifact], chosen);
        assert_trigger(&r, source, chosen);
        if invalidate {
            destroy_in_response(&mut r, instant, artifact);
        }
        r.resolve_top();
        if !invalidate {
            let WaitingFor::ScryChoice { player, cards } = &r.state().waiting_for else {
                panic!("expected Nobody's scry")
            };
            assert_eq!(*player, P0);
            assert_eq!(cards.as_slice(), &[top]);
            r.act(GameAction::SelectCards { cards: vec![] }).unwrap();
            assert_eq!(r.state().objects[&artifact].zone, Zone::Battlefield);
        }
        assert_done(&r);
        let expected = if invalidate {
            [top, bottom]
        } else {
            [bottom, top]
        };
        assert_eq!(
            r.state().library_of(P0).iter().copied().collect::<Vec<_>>(),
            expected
        );
    }
}
