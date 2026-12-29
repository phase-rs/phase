use crate::support::{restore, save, shared_card_db};
use engine::game::ability_utils::declared_targets_in_chain;
use engine::game::engine::apply;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{ReplacementChoiceKind, StackEntryKind, WaitingFor};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const FRONTLINE: &str = "Frontline Heroism";
const PROCESSION: &str = "Anointed Procession";
const CHATTERFANG: &str = "Chatterfang, Squirrel General";

fn board(frontline_zone: Zone) -> (GameScenario, ObjectId, ObjectId) {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    let pool = [
        ManaType::Green,
        ManaType::Blue,
        ManaType::White,
        ManaType::Red,
        ManaType::Black,
    ]
    .into_iter()
    .map(|ty| ManaUnit::new(ty, ObjectId(0), false, vec![]));
    for player in [P0, P1, P2] {
        s.with_mana_pool(player, pool.clone().cycle().take(20).collect());
    }
    let face = db.get_face_by_name(FRONTLINE).unwrap();
    let text = face.oracle_text.as_deref().unwrap();
    let source = match frontline_zone {
        Zone::Hand => s.add_enchantment_to_hand_from_oracle(P0, FRONTLINE, text),
        Zone::Battlefield => s.add_enchantment_from_oracle(P0, FRONTLINE, text),
        _ => unreachable!(),
    }
    .with_mana_cost(face.mana_cost.clone())
    .with_color(vec![ManaColor::Red])
    .id();
    let drake = s.add_real_card(P0, "Wind Drake", Zone::Battlefield, db);
    (s, source, drake)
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

fn trigger(r: &GameRunner, source: ObjectId) {
    let top = r.state().stack.last().unwrap();
    assert!(matches!(top.kind, StackEntryKind::TriggeredAbility { .. }));
    assert_eq!((top.source_id, top.controller), (source, P0));
    assert!(declared_targets_in_chain(top.ability().unwrap()).is_empty());
}

// A trigger or a copy can replace the top entry without shrinking the stack.
fn resolve_one(r: &mut GameRunner) {
    for _ in 0..3 {
        r.pass_holding_team().unwrap();
    }
}

fn finish(r: &mut GameRunner) {
    r.advance_until_stack_empty();
    assert!(r.state().stack.is_empty());
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert!(r.state().resolving_stack_entry.is_none());
}

fn soldier(r: &GameRunner, id: ObjectId) {
    let obj = &r.state().objects[&id];
    assert!(obj.is_token && !obj.tapped && obj.has_keyword(&Keyword::Haste));
    assert_eq!((obj.zone, obj.controller), (Zone::Battlefield, P0));
    assert_eq!(obj.effective_colors(), [ManaColor::Red]);
    assert_eq!(obj.power(Reader::Outside), Some(1));
    assert_eq!(obj.toughness(Reader::Outside), Some(1));
    assert!(obj.name.contains("Soldier"));
}

fn singleton(r: &GameRunner) -> ObjectId {
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    let &[id] = r.state().last_created_token_ids.as_slice() else {
        panic!("expected one created token");
    };
    soldier(r, id);
    id
}

fn target(r: &GameRunner, spell: ObjectId, id: ObjectId) {
    let entry = r.state().stack.iter().find(|e| e.id == spell).unwrap();
    assert_eq!(
        declared_targets_in_chain(entry.ability().unwrap()),
        [TargetRef::Object(id)]
    );
}

// CR 707.10e + CR 400.7: The copy targets this incarnation of the chosen token.
fn copy(r: &GameRunner, id: ObjectId) -> ObjectId {
    let top = r.state().stack.last().unwrap();
    assert_eq!(top.controller, P0);
    assert!(r.state().objects[&top.id].is_token);
    target(r, top.id, id);
    let pin = ObjectIncarnationRef::of(id, r.state().objects[&id].incarnation);
    assert_eq!(top.ability().unwrap().occurrence_pin_for(id), Some(pin));
    top.id
}

// CR 603.2 + CR 115.9c: Both the caster and the creature must be yours.
#[test]
fn controller_predicate() {
    let db = shared_card_db().unwrap();
    let (mut s, source, drake) = board(Zone::Battlefield);
    let other = s.add_real_card(P1, "Wind Drake", Zone::Battlefield, db);
    let spells = [P1, P0, P0].map(|p| s.add_real_card(p, "Giant Growth", Zone::Hand, db));
    let mut r = s.build();
    for (player, spell, id) in [(P1, spells[0], drake), (P0, spells[1], other)] {
        priority(&mut r, player);
        r.cast(spell).target_object(id).commit();
        target(&r, spell, id);
        assert_eq!(r.state().stack.len(), 1);
        finish(&mut r);
    }
    r.cast(spells[2]).target_object(drake).commit();
    trigger(&r, source);
    resolve_one(&mut r);
    copy(&r, singleton(&r));
    finish(&mut r);
}

// CR 608.2c + CR 707.10e: Only the current instruction supplies the destination.
#[test]
fn singleton_excludes_etb_and_previous_cast() {
    let db = shared_card_db().unwrap();
    let (mut s, source, _) = board(Zone::Hand);
    let spells = [(); 2].map(|_| s.add_real_card(P0, "Giant Growth", Zone::Hand, db));
    let mut r = s.build();
    r.cast(source).commit();
    resolve_one(&mut r);
    trigger(&r, source);
    resolve_one(&mut r);
    let etb = singleton(&r);
    let mut previous = etb;
    for spell in spells {
        r.cast(spell).target_object(etb).commit();
        trigger(&r, source);
        resolve_one(&mut r);
        let new = singleton(&r);
        assert_ne!(new, etb);
        assert_ne!(new, previous);
        assert_eq!(r.state().stack.len(), 2);
        target(&r, spell, etb);
        copy(&r, new);
        finish(&mut r);
        assert_eq!(r.state().objects[&new].power(Reader::Outside), Some(4));
        previous = new;
    }
}

// CR 113.7a + CR 608.2h: Neither departure cancels the trigger.
#[test]
fn source_removed_or_original_countered() {
    let db = shared_card_db().unwrap();
    for name in ["Disenchant", "Counterspell"] {
        let (mut s, source, drake) = board(Zone::Battlefield);
        let spell = s.add_real_card(P0, "Giant Growth", Zone::Hand, db);
        let response = s.add_real_card(P1, name, Zone::Hand, db);
        let removed = if name == "Disenchant" { source } else { spell };
        let mut r = s.build();
        r.cast(spell).target_object(drake).commit();
        trigger(&r, source);
        priority(&mut r, P1);
        r.cast(response).target_object(removed).commit();
        resolve_one(&mut r);
        assert_eq!(r.state().objects[&removed].zone, Zone::Graveyard);
        trigger(&r, source);
        resolve_one(&mut r);
        let token = singleton(&r);
        copy(&r, token);
        assert_eq!(r.state().stack.len(), 1 + usize::from(removed == source));
        finish(&mut r);
        assert_eq!(r.state().objects[&token].power(Reader::Outside), Some(4));
    }
}

fn choose(id: ObjectId) -> GameAction {
    GameAction::SelectCards { cards: vec![id] }
}

fn doubled(replacement: &str, name: &str) -> (GameRunner, ObjectId, ObjectId, [ObjectId; 2]) {
    let db = shared_card_db().unwrap();
    let (mut s, source, _) = board(Zone::Hand);
    s.add_real_card(P0, replacement, Zone::Battlefield, db);
    let spell = s.add_real_card(P0, name, Zone::Hand, db);
    let mut r = s.build();
    r.cast(source).commit();
    resolve_one(&mut r);
    trigger(&r, source);
    resolve_one(&mut r);
    let prior = r.state().last_created_token_ids[0];
    soldier(&r, prior);
    r.cast(spell).target_object(prior).commit();
    trigger(&r, source);
    resolve_one(&mut r);
    let ids = token_choice(&r, source);
    assert!(!ids.contains(&prior));
    soldier(&r, ids[0]);
    (r, spell, prior, ids)
}

fn token_choice(r: &GameRunner, source: ObjectId) -> [ObjectId; 2] {
    let WaitingFor::ChooseFromZoneChoice {
        player: P0,
        count: 1,
        up_to: false,
        cards,
        source_id,
        ..
    } = &r.state().waiting_for
    else {
        panic!("{:?}", r.state().waiting_for);
    };
    assert_eq!(*source_id, source);
    assert_eq!(cards, &r.state().last_created_token_ids);
    let ids: [ObjectId; 2] = cards.as_slice().try_into().unwrap();
    assert_ne!(ids[0], ids[1]);
    ids
}

fn order_creation(r: &mut GameRunner, second: &str) {
    for (count, name) in [(3, CHATTERFANG), (2, second)] {
        let WaitingFor::ReplacementChoice {
            player: P0,
            kind: ReplacementChoiceKind::Order,
            candidates,
            ..
        } = &r.state().waiting_for
        else {
            panic!(
                "expected replacement order, got {:?}",
                r.state().waiting_for
            );
        };
        assert_eq!(candidates.len(), count);
        let index = candidates
            .iter()
            .position(|c| c.source_name == name)
            .unwrap();
        r.act(GameAction::ChooseReplacement { index }).unwrap();
    }
}

// CR 616.1f + CR 707.10e: Only the completed creation supplies destinations.
#[test]
fn paused_creation_uses_final_tokens() {
    let db = shared_card_db().unwrap();
    for second in ["Parallel Lives", "Halving Season"] {
        let (mut s, source, _) = board(Zone::Hand);
        let green = s.add_real_card(P0, CHATTERFANG, Zone::Battlefield, db);
        s.add_real_card(P0, "Parallel Lives", Zone::Battlefield, db);
        s.add_real_card(P1, "Halving Season", Zone::Battlefield, db);
        let spell = s.add_real_card(P0, "Giant Growth", Zone::Hand, db);
        let mut r = s.build();
        r.cast(source).commit();
        resolve_one(&mut r);
        trigger(&r, source);
        resolve_one(&mut r);
        order_creation(&mut r, "Parallel Lives");
        let prior = r.state().last_created_token_ids.clone();
        assert_eq!(prior.len(), 2);
        soldier(&r, prior[0]);

        r.cast(spell).target_object(green).commit();
        trigger(&r, source);
        resolve_one(&mut r);
        order_creation(&mut r, second);
        target(&r, spell, green);
        if second == "Parallel Lives" {
            let [red, squirrel] = token_choice(&r, source);
            assert!(!prior.contains(&red) && !prior.contains(&squirrel));
            soldier(&r, red);
            assert!(r.state().objects[&squirrel].name.contains("Squirrel"));
            r.act(choose(squirrel)).unwrap();
            copy(&r, squirrel);
        } else {
            assert!(r.state().last_created_token_ids.is_empty());
            assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
            assert_eq!(r.state().stack.len(), 1);
        }
        finish(&mut r);
        soldier(&r, prior[0]);
    }
}

// CR 608.2d + CR 707.10e: Only the controller chooses, and only one token.
#[test]
fn procession_restore_and_choose_second() {
    let (mut r, spell, prior, [a, b]) = doubled(PROCESSION, "Giant Growth");
    soldier(&r, b);
    let prompt = r.state().waiting_for.clone();
    assert!(apply(r.state_mut(), P1, choose(b)).is_err());
    for cards in [vec![], vec![a, b], vec![prior], vec![b, b]] {
        assert!(r.act(GameAction::SelectCards { cards }).is_err());
        assert_eq!(r.state().waiting_for, prompt);
    }
    let mut restored = GameRunner::from_state(restore(&save(&r)).unwrap());
    assert_eq!(restored.state().waiting_for, prompt);
    restored.act(choose(b)).unwrap();
    assert_eq!(restored.state().stack.len(), 2);
    target(&restored, spell, prior);
    copy(&restored, b);
    finish(&mut restored);
    assert_eq!(restored.state().objects[&a].power(Reader::Outside), Some(1));
    assert_eq!(restored.state().objects[&b].power(Reader::Outside), Some(4));
}

// CR 400.7: A stale creation pin in a save cannot name a new object.
#[test]
fn restore_rejects_stale_creation_pin() {
    let (mut r, _, _, [a, b]) = doubled(PROCESSION, "Giant Growth");
    let frame = r
        .state_mut()
        .active_ability_continuation_frame_mut()
        .unwrap();
    let result = frame
        .pending
        .chain
        .context
        .forwarded_result_context
        .as_mut()
        .unwrap();
    result
        .object_incarnations
        .iter_mut()
        .find(|pin| pin.object_id == b)
        .unwrap()
        .incarnation += 1;
    let mut restored = GameRunner::from_state(restore(&save(&r)).unwrap());
    assert!(restored.act(choose(b)).is_err());
    restored.act(choose(a)).unwrap();
    copy(&restored, a);
    finish(&mut restored);
}

// CR 707.10e: A replacement can add a different kind of token.
#[test]
fn chatterfang_offers_squirrel() {
    let (mut r, _, _, [_, squirrel]) = doubled(CHATTERFANG, "Giant Growth");
    let obj = &r.state().objects[&squirrel];
    assert!(obj.is_token && obj.name.contains("Squirrel"));
    assert!(!obj.has_keyword(&Keyword::Haste));
    r.act(choose(squirrel)).unwrap();
    copy(&r, squirrel);
    finish(&mut r);
}

fn slay_board() -> (GameScenario, ObjectId, ObjectId, ObjectId) {
    let db = shared_card_db().unwrap();
    let (mut s, source, _) = board(Zone::Battlefield);
    let green = s.add_real_card(P0, CHATTERFANG, Zone::Battlefield, db);
    let spell = s.add_real_card(P0, "Slay", Zone::Hand, db);
    for _ in 0..2 {
        s.add_real_card(P0, "Forest", Zone::Library, db);
    }
    (s, source, green, spell)
}

// CR 800.4a + CR 707.10e: Losing green leaves just one legal destination.
#[test]
fn painter_leaves_during_token_choice() {
    let db = shared_card_db().unwrap();
    let (mut s, source, green, spell) = slay_board();
    s.add_real_card(P2, "Vedalken Orrery", Zone::Battlefield, db);
    let painter = s.add_real_card(P2, "Painter's Servant", Zone::Hand, db);
    let mut r = s.build();
    priority(&mut r, P2);
    r.cast(painter).commit();
    resolve_one(&mut r);
    let WaitingFor::NamedChoice {
        player: P2,
        options,
        ..
    } = &r.state().waiting_for
    else {
        panic!("expected color choice, got {:?}", r.state().waiting_for);
    };
    let choice = options
        .iter()
        .find(|c| c.eq_ignore_ascii_case("green"))
        .unwrap()
        .clone();
    r.act(GameAction::ChooseOption { choice }).unwrap();
    finish(&mut r);
    priority(&mut r, P0);
    r.cast(spell).target_object(green).commit();
    trigger(&r, source);
    resolve_one(&mut r);
    let [red, squirrel] = token_choice(&r, source);
    for id in [red, squirrel] {
        assert!(r.state().objects[&id]
            .effective_colors()
            .contains(&ManaColor::Green));
    }
    r.act(GameAction::Concede { player_id: P2 }).unwrap();
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert!(r.state().active_ability_continuation().is_none());
    assert!(r.state().resolving_stack_entry.is_none());
    assert_eq!(r.state().stack.len(), 2);
    soldier(&r, red);
    target(&r, spell, green);
    copy(&r, squirrel);
    finish(&mut r);
    soldier(&r, red);
    assert_eq!(r.state().objects[&green].zone, Zone::Graveyard);
}

// CR 707.10e: Only the green Squirrel is legal, so there is no choice.
#[test]
fn one_legal_token_skips_choice() {
    let (s, source, green, spell) = slay_board();
    let mut r = s.build();
    r.cast(spell).target_object(green).commit();
    trigger(&r, source);
    resolve_one(&mut r);
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    let &[red, squirrel] = r.state().last_created_token_ids.as_slice() else {
        panic!("expected both tokens");
    };
    soldier(&r, red);
    assert_eq!(
        r.state().objects[&squirrel].effective_colors(),
        [ManaColor::Green]
    );
    copy(&r, squirrel);
    finish(&mut r);
    soldier(&r, red);
    assert_eq!(r.state().objects[&green].zone, Zone::Graveyard);
}

// CR 707.10e + CR 614.7: No Soldier can fill the flying position.
#[test]
fn wing_puncture_refuses_base_and_staff() {
    let db = shared_card_db().unwrap();
    for staff in [false, true] {
        let (mut s, source, drake) = board(Zone::Battlefield);
        if staff {
            s.add_real_card(P0, "Twinning Staff", Zone::Battlefield, db);
        } else {
            s.add_real_card(P0, PROCESSION, Zone::Battlefield, db);
        }
        let spell = s.add_real_card(P0, "Wing Puncture", Zone::Hand, db);
        let mut r = s.build();
        r.cast(spell).target_objects(&[drake, drake]).commit();
        trigger(&r, source);
        for _ in 0..3 {
            let events = r.pass_holding_team().unwrap();
            assert!(!events
                .iter()
                .any(|e| matches!(e, GameEvent::SpellCopied { .. })));
        }
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(r.state().stack.len(), 1);
        assert_eq!(r.state().stack[0].id, spell);
        let created = &r.state().last_created_token_ids;
        assert_eq!(created.len(), if staff { 1 } else { 2 });
        for &id in created {
            soldier(&r, id);
        }
        finish(&mut r);
    }
}

// CR 303.4a + CR 707.10f: The Aura copy becomes one attached token.
#[test]
fn rancor_on_second_soldier() {
    let (mut r, spell, prior, [_, b]) = doubled(PROCESSION, "Rancor");
    r.act(choose(b)).unwrap();
    let aura = copy(&r, b);
    finish(&mut r);
    for (id, host) in [(spell, prior), (aura, b)] {
        let obj = &r.state().objects[&id];
        assert_eq!(obj.zone, Zone::Battlefield);
        assert_eq!(obj.is_token, id == aura);
        assert_eq!(obj.attached_to, Some(AttachTarget::Object(host)));
    }
}

// CR 707.10c + CR 707.10e: Only the extra copy offers new targets.
#[test]
fn staff_copies_original() {
    let db = shared_card_db().unwrap();
    let (mut s, source, drake) = board(Zone::Battlefield);
    s.add_real_card(P0, "Twinning Staff", Zone::Battlefield, db);
    let spell = s.add_real_card(P0, "Giant Growth", Zone::Hand, db);
    let mut r = s.build();
    r.cast(spell).target_object(drake).commit();
    trigger(&r, source);
    resolve_one(&mut r);
    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id,
        ..
    } = r.state().waiting_for
    else {
        panic!("{:?}", r.state().waiting_for);
    };
    assert_eq!(r.state().stack.len(), 3);
    target(&r, spell, drake);
    target(&r, copy_id, drake);
    target(
        &r,
        r.state().stack[1].id,
        r.state().last_created_token_ids[0],
    );
    r.act(GameAction::KeepAllCopyTargets).unwrap();
    finish(&mut r);
}

// CR 800.4a: The chooser leaves before the copy exists.
#[test]
fn chooser_concedes() {
    let (mut r, _, _, _) = doubled(PROCESSION, "Giant Growth");
    r.act(GameAction::Concede { player_id: P0 }).unwrap();
    assert!(r.state().stack.is_empty());
    assert!(r.state().active_ability_continuation().is_none());
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { player } if player != P0));
    finish(&mut r);
}
