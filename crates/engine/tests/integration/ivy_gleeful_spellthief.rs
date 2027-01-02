use crate::support::shared_card_db;
use engine::game::ability_utils::declared_targets_in_chain;
use engine::game::game_object::AttachTarget;
use engine::game::merge::MergeSide;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{CopyRetargetPermission, Effect, TargetRef};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::events::{GameEvent, PlayerActionKind, StackResolutionOutcome};
use engine::types::game_state::{
    AutoMayChoice, CastingVariant, MayTriggerAutoChoiceScope, PersistedGameState,
    PersistedRestoreFinalization, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolved_commands::{ResolvedPromptTransition, ResolvedRulesCommand};
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const IVY: &str = "Ivy, Gleeful Spellthief";

fn board(owner: PlayerId) -> (GameScenario, ObjectId, ObjectId) {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    let colors = [
        ManaType::Green,
        ManaType::Blue,
        ManaType::White,
        ManaType::Black,
    ];
    let pool = colors
        .into_iter()
        .map(|ty| ManaUnit::new(ty, ObjectId(0), false, vec![]));
    for player in [P0, P1] {
        s.with_mana_pool(player, pool.clone().cycle().take(16).collect());
    }
    let ivy = s.add_real_card(owner, IVY, Zone::Battlefield, db);
    let drake = s.add_real_card(P1, "Wind Drake", Zone::Battlefield, db);
    (s, ivy, drake)
}

fn priority(r: &mut GameRunner, player: PlayerId) {
    for _ in 0..3 {
        if r.state().waiting_for == (WaitingFor::Priority { player }) {
            return;
        }
        r.act(GameAction::PassPriority).unwrap();
    }
    panic!("missing priority for {player:?}");
}

fn trigger(r: &GameRunner, ivy: ObjectId) {
    let top = r.state().stack.last().unwrap();
    assert!(matches!(top.kind, StackEntryKind::TriggeredAbility { .. }));
    assert_eq!((top.source_id, top.controller), (ivy, P0));
}

fn offer(r: &mut GameRunner, ivy: ObjectId) {
    trigger(r, ivy);
    r.resolve_top();
    assert!(matches!(r.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == ivy));
}

fn answer(r: &mut GameRunner, accept: bool) {
    r.act(GameAction::DecideOptionalEffect { accept }).unwrap();
}

fn targets(r: &GameRunner, id: ObjectId) -> Vec<TargetRef> {
    let entry = r.state().stack.iter().find(|e| e.id == id).unwrap();
    declared_targets_in_chain(entry.ability().unwrap())
}

fn copy(r: &GameRunner, ivy: ObjectId, n: usize) -> ObjectId {
    let entry = r.state().stack.last().unwrap();
    assert_eq!(entry.controller, P0);
    assert!(r.state().objects[&entry.id].is_token);
    assert_eq!(targets(r, entry.id), vec![TargetRef::Object(ivy); n]);
    entry.id
}

fn finish(r: &mut GameRunner) {
    r.advance_until_stack_empty();
    assert!(
        r.state().stack.is_empty() && matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        r.state().waiting_for
    );
    assert!(r.state().resolving_stack_entry.is_none() && r.state().active_repeat_for().is_none());
}

// CR 608.2d + CR 707.10e: Nothing is allocated or copied on refusal.
fn refused(r: &mut GameRunner, ivy: ObjectId, original: ObjectId) {
    trigger(r, ivy);
    let next = r.state().next_object_id;
    for _ in 0..3 {
        let events = r.pass_holding_team().unwrap();
        assert!(!events
            .iter()
            .any(|e| matches!(e, GameEvent::SpellCopied { .. })));
    }
    assert_eq!(r.state().next_object_id, next);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        r.state().waiting_for
    );
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].id, original);
}

fn growth(staffs: usize) -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let db = shared_card_db().unwrap();
    let (mut s, ivy, drake) = board(P0);
    let bears = s.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db);
    for _ in 0..staffs {
        s.add_real_card(P0, "Twinning Staff", Zone::Battlefield, db);
    }
    let spell = s.add_real_card(P1, "Giant Growth", Zone::Hand, db);
    let mut r = s.build();
    priority(&mut r, P1);
    r.cast(spell).target_object(bears).commit();
    offer(&mut r, ivy);
    (r, ivy, spell, bears, drake)
}

// CR 603.3b: P1's Ivy trigger resolves before P0's Cowardice trigger for Wind Drake.
#[test]
fn ivy_copy_triggers_cowardice() {
    let db = shared_card_db().unwrap();
    let (mut s, ivy, drake) = board(P1);
    let cowardice = s.add_real_card(P0, "Cowardice", Zone::Battlefield, db);
    let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db);
    let mut r = s.build();
    r.cast(growth).target_object(drake).commit();
    let stack = &r.state().stack;
    assert_eq!(stack.len(), 3);
    assert_eq!(stack[1].source_id, cowardice);
    let original_trigger = stack[1].id;
    assert_eq!((stack[2].source_id, stack[2].controller), (ivy, P1));
    r.resolve_top();
    assert!(
        matches!(r.state().waiting_for, WaitingFor::OptionalEffectChoice { player: P1, source_id, .. } if source_id == ivy)
    );
    let events = r
        .act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap()
        .events;
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    let copies: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            GameEvent::SpellCopied {
                object_id,
                original_id,
                controller: P1,
                ..
            } if *original_id == growth => Some(*object_id),
            _ => None,
        })
        .collect();
    let [copy] = copies[..] else {
        panic!("expected one Growth copy")
    };
    assert_eq!(targets(&r, copy), [TargetRef::Object(ivy)]);
    let stack = &r.state().stack;
    assert_eq!(stack.len(), 4);
    assert_eq!(
        [stack[0].id, stack[1].id, stack[2].id],
        [growth, original_trigger, copy]
    );
    assert_eq!(stack[3].source_id, cowardice);
    assert!(matches!(
        &stack[3].kind,
        StackEntryKind::TriggeredAbility {
            trigger_event: Some(GameEvent::BecomesTarget {
                source_id, target: TargetRef::Object(id), ..
            }),
            ..
        } if *source_id == copy && *id == ivy
    ));
    r.resolve_top();
    assert!(r.state().players[1].hand.contains(&ivy));
    assert_eq!(r.state().stack.back().unwrap().id, copy);
    // CR 608.2b: The copy loses its only target.
    let mut resolved = Vec::new();
    for _ in 0..3 {
        resolved.extend(r.pass_holding_team().unwrap());
    }
    assert!(resolved.iter().any(|e| matches!(
        e,
        GameEvent::StackResolved {
            object_id,
            outcome: StackResolutionOutcome::AllTargetsIllegal,
        } if *object_id == copy
    )));
    finish(&mut r);
}

// CR 707.10: The trigger controller owns the copy and the original is unchanged.
#[test]
fn opponent_growth_and_wire() {
    for accept in [true, false] {
        let (mut r, ivy, spell, bears, _) = growth(0);
        let entry = r.state().resolving_stack_entry.as_ref().unwrap();
        let effect = &entry.ability().unwrap().effect;
        let mut wire = serde_json::to_value(effect).unwrap();
        assert_eq!(
            wire["retarget"],
            serde_json::json!({"type":"Specified","data":{"referent":"SourcePermanent"}})
        );
        assert_eq!(
            serde_json::from_value::<Effect>(wire.clone()).unwrap(),
            *effect
        );
        wire.as_object_mut().unwrap().remove("retarget");
        let legacy = serde_json::from_value::<Effect>(wire).unwrap();
        assert!(matches!(
            legacy,
            Effect::CopySpell {
                retarget: CopyRetargetPermission::KeepOriginalTargets,
                ..
            }
        ));
        answer(&mut r, accept);
        assert_eq!(r.state().stack.len(), 1 + usize::from(accept));
        assert_eq!(targets(&r, spell), [TargetRef::Object(bears)]);
        if accept {
            copy(&r, ivy, 1);
        }
        finish(&mut r);
        assert_eq!(
            r.state().objects[&ivy].power(Reader::Outside),
            Some(if accept { 5 } else { 2 })
        );
        assert_eq!(r.state().objects[&bears].power(Reader::Outside), Some(5));
    }
}

// CR 115.9c + CR 707.10e: One distinct creature, every position legal.
#[test]
fn both_positions_must_be_legal() {
    let db = shared_card_db().unwrap();
    for (name, gear, staff, count, legal) in [
        ("Agony Warp", None, false, 2, true),
        ("Wing Puncture", None, false, 2, true),
        ("Wing Puncture", Some("Colossus Hammer"), false, 2, false),
        ("Giant Growth", Some("Swiftfoot Boots"), false, 1, true),
        ("Giant Growth", Some("Lightning Greaves"), false, 1, false),
        ("Giant Growth", Some("Lightning Greaves"), true, 1, false),
    ] {
        let (mut s, ivy, drake) = board(P0);
        let spell = s.add_real_card(P1, name, Zone::Hand, db);
        let equipment = gear.map(|n| s.add_real_card(P0, n, Zone::Battlefield, db));
        if staff {
            s.add_real_card(P0, "Twinning Staff", Zone::Battlefield, db);
        }
        let mut r = s.build();
        if let Some(equipment_id) = equipment {
            r.act(GameAction::Equip {
                equipment_id,
                target_id: ivy,
            })
            .unwrap();
            finish(&mut r);
            let attached = r.state().objects[&equipment_id].attached_to;
            assert_eq!(attached, Some(AttachTarget::Object(ivy)));
        }
        let flying = r.state().objects[&ivy].has_keyword(&Keyword::Flying);
        assert_eq!(flying, gear != Some("Colossus Hammer"));
        priority(&mut r, P1);
        r.cast(spell).target_objects(&vec![drake; count]).commit();
        assert_eq!(targets(&r, spell), vec![TargetRef::Object(drake); count]);
        if legal {
            offer(&mut r, ivy);
            answer(&mut r, true);
            assert_eq!(r.state().stack.len(), 2);
            copy(&r, ivy, count);
        } else {
            refused(&mut r, ivy, spell);
        }
        finish(&mut r);
    }
}

// CR 707.10e: The prospective controller determines "you control".
#[test]
fn shore_up_and_ray_of_command() {
    let db = shared_card_db().unwrap();
    for (name, steal) in [
        ("Shore Up", false),
        ("Shore Up", true),
        ("Giant Growth", true),
    ] {
        let (mut s, ivy, drake) = board(P0);
        let spell = s.add_real_card(P1, name, Zone::Hand, db);
        let ray = s.add_real_card(P1, "Ray of Command", Zone::Hand, db);
        let mut r = s.build();
        r.state_mut().objects.get_mut(&ivy).unwrap().tapped = true;
        priority(&mut r, P1);
        r.cast(spell).target_object(drake).commit();
        trigger(&r, ivy);
        if steal {
            priority(&mut r, P1);
            r.cast(ray).target_object(ivy).commit();
            r.resolve_top();
            assert_eq!(r.state().objects[&ivy].controller, P1);
        }
        if steal && name == "Shore Up" {
            refused(&mut r, ivy, spell);
        } else {
            offer(&mut r, ivy);
            answer(&mut r, true);
            copy(&r, ivy, 1);
        }
        finish(&mut r);
        assert!(!r.state().objects[&ivy].tapped);
    }
}

// CR 400.7 + CR 608.2h: The spell can leave, but Ivy must still be the same object.
#[test]
fn counter_or_blink() {
    let db = shared_card_db().unwrap();
    for blink in [false, true] {
        let (mut s, ivy, drake) = board(P0);
        let spell = s.add_real_card(P1, "Giant Growth", Zone::Hand, db);
        let name = if blink { "Ephemerate" } else { "Counterspell" };
        let response = s.add_real_card(P0, name, Zone::Hand, db);
        let mut r = s.build();
        let before = r.state().objects[&ivy].incarnation;
        priority(&mut r, P1);
        r.cast(spell).target_object(drake).commit();
        trigger(&r, ivy);
        priority(&mut r, P0);
        r.cast(response)
            .target_object(if blink { ivy } else { spell })
            .commit();
        r.resolve_top();
        if blink {
            assert_eq!(r.state().objects[&ivy].zone, Zone::Battlefield);
            assert_ne!(r.state().objects[&ivy].incarnation, before);
            refused(&mut r, ivy, spell);
        } else {
            assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
            offer(&mut r, ivy);
            answer(&mut r, true);
            copy(&r, ivy, 1);
        }
        finish(&mut r);
        assert_eq!(
            r.state().objects[&ivy].power(Reader::Outside),
            Some(if blink { 2 } else { 5 })
        );
    }
}

fn protect_from_green(r: &mut GameRunner, protect: ObjectId, ivy: ObjectId) {
    r.cast(protect).target_object(ivy).commit();
    r.resolve_top();
    let prompt = &r.state().waiting_for;
    let WaitingFor::NamedChoice {
        player: P0,
        options,
        ..
    } = prompt
    else {
        panic!("{prompt:?}")
    };
    let green = options
        .iter()
        .find(|o| o.eq_ignore_ascii_case("green"))
        .unwrap();
    r.act(GameAction::ChooseOption {
        choice: green.clone(),
    })
    .unwrap();
}

// CR 707.10e: Redirecting to Ivy does not exempt the copy from protection.
#[test]
fn protection_even_after_redirect() {
    let db = shared_card_db().unwrap();
    for redirect in [false, true] {
        let (mut s, ivy, drake) = board(P0);
        let spell = s.add_real_card(P1, "Giant Growth", Zone::Hand, db);
        let change = s.add_real_card(P0, "Redirect", Zone::Hand, db);
        let protect = s.add_real_card(P0, "Gods Willing", Zone::Hand, db);
        let mut r = s.build();
        priority(&mut r, P1);
        r.cast(spell).target_object(drake).commit();
        trigger(&r, ivy);
        priority(&mut r, P0);
        if redirect {
            r.cast(change).target_object(spell).commit();
            r.resolve_top();
            assert!(
                matches!(r.state().waiting_for, WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == change)
            );
            answer(&mut r, true);
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::RetargetChoice { player: P0, .. }
            ));
            r.act(GameAction::RetargetSpell {
                new_targets: vec![Some(TargetRef::Object(ivy))],
            })
            .unwrap();
            assert_eq!(targets(&r, spell), [TargetRef::Object(ivy)]);
        }
        protect_from_green(&mut r, protect, ivy);
        refused(&mut r, ivy, spell);
        finish(&mut r);
        assert_eq!(r.state().objects[&ivy].power(Reader::Outside), Some(2));
    }
}

// CR 707.2 + CR 702.16b: Moonlace changes only the original spell.
#[test]
fn moonlace_does_not_bypass_protection() {
    let db = shared_card_db().unwrap();
    for protected in [false, true] {
        let (mut s, ivy, drake) = board(P0);
        let spell = s.add_real_card(P1, "Giant Growth", Zone::Hand, db);
        let moonlace = s.add_real_card(P0, "Moonlace", Zone::Hand, db);
        let protect = s.add_real_card(P0, "Gods Willing", Zone::Hand, db);
        let mut r = s.build();
        priority(&mut r, P1);
        r.cast(spell).target_object(drake).commit();
        trigger(&r, ivy);
        priority(&mut r, P0);
        r.cast(moonlace).target_object(spell).commit();
        r.resolve_top();
        assert!(r.state().objects[&spell].effective_colors().is_empty());
        if protected {
            protect_from_green(&mut r, protect, ivy);
            refused(&mut r, ivy, spell);
        } else {
            offer(&mut r, ivy);
            answer(&mut r, true);
            copy(&r, ivy, 1);
        }
        finish(&mut r);
        assert_eq!(
            r.state().objects[&ivy].power(Reader::Outside),
            Some(if protected { 2 } else { 5 })
        );
    }
}

// CR 115.7f + CR 707.10e: The division is kept and follows each changed target.
#[test]
fn divided_damage_follows_the_new_target() {
    let db = shared_card_db().unwrap();
    for change in ["Ivy", "Twincast", "Redirect"] {
        let (mut s, ivy, drake) = board(P0);
        let spell = s.add_real_card(P0, "Forked Bolt", Zone::Hand, db);
        let changer = (change != "Ivy").then(|| s.add_real_card(P0, change, Zone::Hand, db));
        s.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
        );
        let mut r = s.build();
        r.cast(spell)
            .target_object(drake)
            .distribute_among(&[(TargetRef::Object(drake), 2)])
            .commit();
        offer(&mut r, ivy);
        answer(&mut r, changer.is_none());
        // The spell whose 2 damage has to land on Ivy.
        let moved = match (change, changer) {
            ("Twincast", Some(twincast)) => {
                r.cast(twincast).target_object(spell).commit();
                r.resolve_top();
                let id = extra(&r, drake);
                r.act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(ivy)),
                })
                .unwrap();
                id
            }
            ("Redirect", Some(redirect)) => {
                r.cast(redirect).target_object(spell).commit();
                r.resolve_top();
                answer(&mut r, true);
                r.act(GameAction::RetargetSpell {
                    new_targets: vec![Some(TargetRef::Object(ivy))],
                })
                .unwrap();
                spell
            }
            _ => copy(&r, ivy, 1),
        };
        assert_eq!(targets(&r, moved), [TargetRef::Object(ivy)]);
        finish(&mut r);
        assert_eq!(r.state().objects[&ivy].zone, Zone::Graveyard);
        // Redirect moved the only Forked Bolt, so Wind Drake is untouched.
        let drake_zone = if change == "Redirect" {
            Zone::Battlefield
        } else {
            Zone::Graveyard
        };
        assert_eq!(r.state().objects[&drake].zone, drake_zone);
    }
}

// CR 115.7f + CR 115.3: A share stays put when only another instruction's
// target changes, even one that named the same creature.
#[test]
fn divided_damage_ignores_another_instructions_target() {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    // Only the Drake and Bears can take damage from P0's spell. P1 can target the Troll.
    let mask = s.add_real_card(P0, "Ivory Mask", Zone::Battlefield, db);
    s.add_real_card(P1, "Ivory Mask", Zone::Battlefield, db);
    let drake = s.add_real_card(P0, "Wind Drake", Zone::Battlefield, db);
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let troll = s.add_real_card(P1, "Troll Ascetic", Zone::Battlefield, db);
    let opus = s.add_real_card(P0, "Magma Opus", Zone::Hand, db);
    let twincast = s.add_real_card(P1, "Twincast", Zone::Hand, db);
    for player in [P0, P1] {
        for _ in 0..2 {
            s.add_real_card(player, "Grizzly Bears", Zone::Library, db);
        }
        s.with_mana_pool(
            player,
            vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 7],
        );
    }
    s.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
    );
    let mut r = s.build();
    r.cast(opus)
        .target_objects(&[drake, bears, drake, mask])
        .distribute_among(&[(TargetRef::Object(drake), 1), (TargetRef::Object(bears), 3)])
        .commit();
    priority(&mut r, P1);
    r.cast(twincast).target_object(opus).commit();
    r.resolve_top();
    let WaitingFor::CopyRetarget {
        player: P1,
        copy_id,
        ..
    } = r.state().waiting_for
    else {
        panic!("{:?}", r.state().waiting_for)
    };
    for _ in 0..2 {
        r.act(GameAction::ChooseTarget { target: None }).unwrap();
    }
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(troll)),
    })
    .unwrap();
    r.act(GameAction::KeepAllCopyTargets).unwrap();
    assert_eq!(
        targets(&r, copy_id),
        [drake, bears, troll, mask].map(TargetRef::Object)
    );
    finish(&mut r);
    assert_eq!(r.state().objects[&drake].zone, Zone::Graveyard);
    let troll = &r.state().objects[&troll];
    assert!(troll.zone == Zone::Battlefield && troll.tapped);
    assert_eq!(troll.damage_marked(Reader::Outside), 0);
}

// CR 303.4 + CR 702.103c + CR 707.10f: The token keeps the selected Aura form.
#[test]
fn rancor_and_bestowed_boon_satyr() {
    let db = shared_card_db().unwrap();
    for (name, bestow) in [("Rancor", false), ("Boon Satyr", true)] {
        let (mut s, ivy, drake) = board(P0);
        let spell = s.add_real_card(P0, name, Zone::Hand, db);
        let mut r = s.build();
        let mut cast = r.cast(spell).target_object(drake);
        if bestow {
            cast = cast
                .casting_variant(CastingVariant::Bestow)
                .alternative_cast(AlternativeCastDecision::Alternative);
        }
        cast.commit();
        offer(&mut r, ivy);
        answer(&mut r, true);
        let token = copy(&r, ivy, 1);
        assert_eq!(r.state().objects[&token].bestow_form.is_some(), bestow);
        finish(&mut r);
        for (aura, host) in [(spell, drake), (token, ivy)] {
            let obj = &r.state().objects[&aura];
            assert_eq!(obj.zone, Zone::Battlefield);
            assert_eq!(obj.is_token, aura == token);
            assert_eq!(obj.attached_to, Some(AttachTarget::Object(host)));
            assert_eq!(obj.bestow_form.is_some(), bestow);
        }
    }
}

fn take_ivy(r: &mut GameRunner, control: ObjectId, ivy: ObjectId) {
    r.cast(control).target_object(ivy).commit();
    finish(r);
    assert_eq!(r.state().objects[&ivy].controller, P0);
}

fn merge(r: &mut GameRunner, player: PlayerId, spell: ObjectId, host: ObjectId) {
    r.resolve_top();
    let expected = WaitingFor::MutateMergeChoice {
        player,
        merging_id: spell,
        target_id: host,
    };
    assert_eq!(r.state().waiting_for, expected);
    r.act(GameAction::ChooseMutateMergeSide {
        side: MergeSide::Bottom,
    })
    .unwrap();
    assert!(r.state().objects[&host].merged_components.contains(&spell));
}

// CR 702.140a + CR 702.140c: The copy and its merge host must have the same owner.
#[test]
fn mutate_checks_copy_owner() {
    let db = shared_card_db().unwrap();
    for owner in [P0, P2] {
        let (mut s, ivy, drake) = board(owner);
        let control = s.add_real_card(P0, "Control Magic", Zone::Hand, db);
        let spell = s.add_real_card(P1, "Sea-Dasher Octopus", Zone::Hand, db);
        let mut r = s.build();
        if owner == P2 {
            take_ivy(&mut r, control, ivy);
        }
        priority(&mut r, P1);
        r.cast(spell)
            .casting_variant(CastingVariant::Mutate)
            .alternative_cast(AlternativeCastDecision::Alternative)
            .target_object(drake)
            .commit();
        if owner == P0 {
            offer(&mut r, ivy);
            answer(&mut r, true);
            let id = copy(&r, ivy, 1);
            merge(&mut r, P0, id, ivy);
        } else {
            refused(&mut r, ivy, spell);
        }
        merge(&mut r, P1, spell, drake);
        // CR 500.2: the merge settled the spell, so these passes end the main phase.
        for _ in 0..3 {
            r.pass_holding_team().unwrap();
        }
        finish(&mut r);
    }
}

fn extra(r: &GameRunner, bears: ObjectId) -> ObjectId {
    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id,
        ..
    } = r.state().waiting_for
    else {
        panic!("{:?}", r.state().waiting_for)
    };
    assert_eq!(targets(r, copy_id), [TargetRef::Object(bears)]);
    copy_id
}

// CR 614.5 + CR 707.10c: Each Staff adds one independent choice.
fn check_staff_copies(count: usize, checkpoint: fn(&mut GameRunner)) {
    let (mut r, ivy, spell, bears, drake) = growth(count);
    checkpoint(&mut r);
    answer(&mut r, true);
    let first = extra(&r, bears);
    checkpoint(&mut r);
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(drake)),
    })
    .unwrap();
    assert_eq!(targets(&r, first), [TargetRef::Object(drake)]);
    if count == 2 {
        let second = extra(&r, bears);
        assert_ne!(first, second);
        r.act(GameAction::KeepAllCopyTargets).unwrap();
        assert_eq!(targets(&r, second), [TargetRef::Object(bears)]);
    }
    assert_eq!(r.state().stack.len(), count + 2);
    assert_eq!(targets(&r, spell), [TargetRef::Object(bears)]);
    assert_eq!(
        r.state()
            .stack
            .iter()
            .filter(|e| targets(&r, e.id) == [TargetRef::Object(ivy)])
            .count(),
        1
    );
    finish(&mut r);
    assert_eq!(r.state().objects[&ivy].power(Reader::Outside), Some(5));
}

#[test]
fn staff_copies_original() {
    for count in [1, 2] {
        check_staff_copies(count, |_| {});
    }
}

fn pump_apprentice(r: &mut GameRunner, apprentice: ObjectId, copy_id: ObjectId) {
    assert!(
        matches!(r.state().waiting_for, WaitingFor::TriggerTargetSelection {
            player: P0, source_id: Some(source),
            trigger_event: Some(GameEvent::SpellCopied { object_id, .. }), ..
        } if source == apprentice && object_id == copy_id),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(apprentice)),
    })
    .unwrap();
}

fn first_growth(accept: GameAction) -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let db = shared_card_db().unwrap();
    let (mut s, ivy, drake) = board(P0);
    s.add_real_card(P0, "Twinning Staff", Zone::Battlefield, db);
    let apprentice = s.add_real_card(P0, "Silverquill Apprentice", Zone::Battlefield, db);
    let spell = s.add_real_card(P1, "Giant Growth", Zone::Hand, db);
    let next = s.add_real_card(P1, "Giant Growth", Zone::Hand, db);
    let mut r = s.build();
    priority(&mut r, P1);
    r.cast(spell).target_object(drake).commit();
    offer(&mut r, ivy);
    r.act(accept).unwrap();
    finish_growth(&mut r, ivy, drake, apprentice, spell);
    for (id, power) in [(ivy, 5), (drake, 8), (apprentice, 4)] {
        assert_eq!(r.state().objects[&id].power(Reader::Outside), Some(power));
    }
    (r, ivy, drake, apprentice, next)
}

// CR 603.3b + CR 707.10c: Both Magecraft triggers wait for the Staff choice.
#[test]
fn magecraft_with_staff_copy() {
    first_growth(GameAction::DecideOptionalEffect { accept: true });
}

// CR 707.10c: The prompt identifies the copy before its targets are final.
fn pending_staff(r: &GameRunner, drake: ObjectId) -> ObjectId {
    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id,
        target_slots,
        current_slot: 0,
        can_keep_rest: true,
        ..
    } = &r.state().waiting_for
    else {
        panic!("{:?}", r.state().waiting_for)
    };
    assert_eq!(target_slots.len(), 1);
    assert_eq!(target_slots[0].current, Some(TargetRef::Object(drake)));
    assert!(target_slots[0].can_keep);
    assert!(r.state().pending_trigger.is_none());
    assert!(
        r.state().pending_trigger_order.is_none(),
        "Staff retarget obscures a pending trigger order"
    );
    assert!(!r
        .state()
        .stack
        .iter()
        .any(|e| matches!(e.kind, StackEntryKind::TriggeredAbility { .. })));
    *copy_id
}

fn keep_staff(
    r: &mut GameRunner,
    ivy: ObjectId,
    drake: ObjectId,
    spell: ObjectId,
) -> (ObjectId, ObjectId) {
    let second = pending_staff(r, drake);
    assert_ne!(second, spell);
    let first = r
        .state()
        .stack
        .iter()
        .find(|e| e.id != spell && e.id != second)
        .expect("Ivy copy")
        .id;
    assert_eq!(targets(r, first), [TargetRef::Object(ivy)]);
    r.act(GameAction::KeepAllCopyTargets).unwrap();
    // The published copy is the one the prompt named. Its place among the
    // copies is not checked: the order of the copies is the controller's.
    let stack = &r.state().stack;
    assert_eq!(stack.len(), 3);
    assert_eq!(stack[0].id, spell);
    assert!(stack.iter().any(|e| e.id == first));
    let published = stack.iter().find(|e| e.id == second).expect("Staff copy");
    assert_eq!(published.controller, P0);
    assert_eq!(targets(r, second), [TargetRef::Object(drake)]);
    (first, second)
}

fn finish_growth(
    r: &mut GameRunner,
    ivy: ObjectId,
    drake: ObjectId,
    apprentice: ObjectId,
    spell: ObjectId,
) {
    let (first, second) = keep_staff(r, ivy, drake, spell);

    assert!(matches!(&r.state().waiting_for,
        WaitingFor::OrderTriggers { player: P0, triggers }
            if triggers.len() == 2 && triggers.iter().all(|t| t.source_id == apprentice)));
    r.act(GameAction::OrderTriggers { order: vec![1, 0] })
        .unwrap();
    for id in [second, first] {
        pump_apprentice(r, apprentice, id);
    }
    assert_eq!(r.state().stack.len(), 5);
    for id in [spell, second] {
        assert_eq!(targets(r, id), [TargetRef::Object(drake)]);
    }
    finish(r);
}

fn remembered_growth() -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let (mut r, ivy, drake, apprentice, spell) =
        first_growth(GameAction::DecideOptionalEffectAndRemember {
            choice: AutoMayChoice::Accept,
            scope: MayTriggerAutoChoiceScope::ExactInstance,
        });
    priority(&mut r, P1);
    r.cast(spell).target_object(drake).commit();
    trigger(&r, ivy);
    r.resolve_top();
    (r, ivy, drake, apprentice, spell)
}

// CR 603.3: Remembering the choice must not advance Magecraft placement.
#[test]
fn remembered_ivy_parks_staff_copy() {
    let (mut r, ivy, drake, apprentice, spell) = remembered_growth();
    finish_growth(&mut r, ivy, drake, apprentice, spell);
    for (id, power) in [(ivy, 8), (drake, 14), (apprentice, 6)] {
        assert_eq!(r.state().objects[&id].power(Reader::Outside), Some(power));
    }
}

fn restore(r: &mut GameRunner) {
    let wire = serde_json::to_value(PersistedGameState::capture(r.state().clone())).unwrap();
    let state = serde_json::from_value::<PersistedGameState>(wire)
        .unwrap()
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .unwrap()
        .finalize_after_rehydration(|_| Ok(()))
        .unwrap();
    *r = GameRunner::from_state(state);
}

#[test]
fn restore_offer_and_first_staff_prompt() {
    check_staff_copies(2, restore);
}

// CR 800.4a: No pending copy survives its controller.
#[test]
fn concede_at_first_staff_prompt() {
    let (mut r, _, spell, bears, _) = growth(2);
    answer(&mut r, true);
    extra(&r, bears);
    r.act(GameAction::Concede { player_id: P0 }).unwrap();
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].id, spell);
    finish(&mut r);
    assert_eq!(r.state().objects[&bears].power(Reader::Outside), Some(5));
}

// CR 608.2d + CR 800.4a: Ivy's owner can leave while her controller is deciding.
#[test]
fn recheck_on_acceptance() {
    let db = shared_card_db().unwrap();
    for leaves in [false, true] {
        let (mut s, ivy, drake) = board(P2);
        let control = s.add_real_card(P0, "Control Magic", Zone::Hand, db);
        let spell = s.add_real_card(P1, "Giant Growth", Zone::Hand, db);
        let mut r = s.build();
        take_ivy(&mut r, control, ivy);
        priority(&mut r, P1);
        r.cast(spell).target_object(drake).commit();
        offer(&mut r, ivy);
        if leaves {
            r.act(GameAction::Concede { player_id: P2 }).unwrap();
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::OptionalEffectChoice { player: P0, .. }
            ));
        }
        let start = r.state().resolved_rules_journal.entries().len();
        answer(&mut r, true);
        let journal = &r.state().resolved_rules_journal;
        let accepted = journal.entries().iter().skip(start).any(|entry| {
            let Some(ResolvedRulesCommand::PromptTransition(cmd)) = &entry.command else {
                return false;
            };
            matches!(&cmd.transition, ResolvedPromptTransition::PlayerActionsThisWay { resulting, .. }
                if resulting.contains(&(P0, PlayerActionKind::AcceptedOptionalEffect)))
        });
        assert_eq!(accepted, !leaves);
        assert_eq!(r.state().stack.len(), if leaves { 1 } else { 2 });
        finish(&mut r);
    }
}

#[test]
fn restore_remembered_staff_walk() {
    let (mut r, ivy, drake, apprentice, spell) = remembered_growth();
    let staff = pending_staff(&r, drake);
    let prompt = r.state().waiting_for.clone();
    restore(&mut r);
    assert_eq!(r.state().waiting_for, prompt);
    assert_eq!(pending_staff(&r, drake), staff);
    finish_growth(&mut r, ivy, drake, apprentice, spell);
}

// CR 800.4a + CR 800.4d: The copier leaves with both copies, and the waiting
// triggers that player would control are never put on the stack.
#[test]
fn copier_concedes_with_magecraft_waiting() {
    let (mut r, _, drake, _, spell) = remembered_growth();
    pending_staff(&r, drake);
    assert!(!r.state().deferred_triggers.is_empty());
    r.act(GameAction::Concede { player_id: P0 }).unwrap();
    assert_eq!(r.state().waiting_for, WaitingFor::Priority { player: P1 });
    assert!(r.state().deferred_triggers.is_empty());
    assert!(r.state().resolving_stack_entry.is_none());
    assert!(r.state().active_repeat_for().is_none());
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].id, spell);
    finish(&mut r);
    assert_eq!(r.state().objects[&drake].power(Reader::Outside), Some(11));
}

// CR 707.10 + CR 603.2c: The opponent's cast contributes no Treasure.
#[test]
fn artist_observes_each_ivy_copy_once() {
    let db = shared_card_db().unwrap();
    let (mut s, ivy, drake) = board(P0);
    s.add_real_card(P0, "Twinning Staff", Zone::Battlefield, db);
    let artist = s.add_real_card(P0, "Storm-Kiln Artist", Zone::Battlefield, db);
    let spell = s.add_real_card(P1, "Giant Growth", Zone::Hand, db);
    let mut r = s.build();
    priority(&mut r, P1);
    r.cast(spell).target_object(drake).commit();
    offer(&mut r, ivy);
    answer(&mut r, true);
    keep_staff(&mut r, ivy, drake, spell);
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::OrderTriggers {player:P0,triggers}
        if triggers.len()==2 && triggers.iter().all(|t| t.source_id==artist))
    );
    r.act(GameAction::OrderTriggers { order: vec![1, 0] })
        .unwrap();
    assert_eq!(r.state().stack.len(), 5, "{:?}", r.state().waiting_for);
    assert!(r
        .state()
        .stack
        .iter()
        .skip(3)
        .all(|e| e.source_id == artist));
    finish(&mut r);
    assert_eq!(
        r.state()
            .battlefield
            .iter()
            .filter(|id| r.state().objects[id].name == "Treasure Token")
            .count(),
        2
    );
}

// CR 603.3b: Both observers order their triggers after the Staff choice.
#[test]
fn two_observers_wait_for_staff() {
    let db = shared_card_db().unwrap();
    let (mut s, ivy, drake) = board(P0);
    s.add_real_card(P0, "Twinning Staff", Zone::Battlefield, db);
    let apprentice = s.add_real_card(P0, "Silverquill Apprentice", Zone::Battlefield, db);
    let mage = s.add_real_card(P0, "Archmage Emeritus", Zone::Battlefield, db);
    for _ in 0..6 {
        s.add_real_card(P0, "Island", Zone::Library, db);
    }
    let spells = [(); 2].map(|_| s.add_real_card(P1, "Giant Growth", Zone::Hand, db));
    let mut r = s.build();
    for (i, spell) in spells.into_iter().enumerate() {
        priority(&mut r, P1);
        r.cast(spell).target_object(drake).commit();
        if i == 0 {
            offer(&mut r, ivy);
            r.act(GameAction::DecideOptionalEffectAndRemember {
                choice: AutoMayChoice::Accept,
                scope: MayTriggerAutoChoiceScope::ExactInstance,
            })
            .unwrap();
        } else {
            trigger(&r, ivy);
            r.resolve_top();
        }
        let (first, second) = keep_staff(&mut r, ivy, drake, spell);
        let WaitingFor::OrderTriggers {
            player: P0,
            triggers,
        } = &r.state().waiting_for
        else {
            panic!("{:?}", r.state().waiting_for)
        };
        assert_eq!(triggers.len(), 4);
        for source in [apprentice, mage] {
            assert_eq!(triggers.iter().filter(|t| t.source_id == source).count(), 2);
        }
        r.act(GameAction::OrderTriggers {
            order: vec![3, 2, 1, 0],
        })
        .unwrap();
        pump_apprentice(&mut r, apprentice, second);
        pump_apprentice(&mut r, apprentice, first);
        finish(&mut r);
        assert_eq!(r.state().players[0].library.len(), 6 - 2 * (i + 1));
        // Each copy's trigger gives the 2/2 Apprentice +1/+0 until end of turn.
        assert_eq!(
            r.state().objects[&apprentice].power(Reader::Outside),
            Some(4 + 2 * i as i32)
        );
    }
}
