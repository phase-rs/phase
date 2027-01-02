//! CR 603.12 + CR 603.7c: only the opponent is a target of the new ability.
use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, TargetFilter, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{CastPaymentMode, PersistedGameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::keywords::Keyword;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed fixture"),
    )
}

fn settled(r: &GameRunner) {
    assert!(r.state().stack.is_empty(), "{:?}", r.state().stack);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { player: P0 }),
        "{:?}",
        r.state().waiting_for
    );
}

fn assert_attachment(r: &GameRunner, attachment: ObjectId, host: ObjectId) {
    let obj = &r.state().objects[&attachment];
    assert_eq!(obj.zone, Zone::Battlefield);
    assert_eq!(
        obj.attached_to.as_ref().and_then(|t| t.as_object()),
        Some(host)
    );
    assert!(r.state().objects[&host].attachments.contains(&attachment));
}

fn board() -> GameScenario {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        s.with_mana_pool(
            player,
            [
                ManaType::Black,
                ManaType::Green,
                ManaType::White,
                ManaType::Blue,
            ]
            .into_iter()
            .cycle()
            .take(24)
            .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect(),
        );
    }
    s
}

fn priority(r: &mut GameRunner, player: PlayerId) {
    if !matches!(r.state().waiting_for, WaitingFor::Priority { player: p } if player == p) {
        r.act(GameAction::PassPriority).unwrap();
    }
    assert_eq!(r.state().waiting_for, WaitingFor::Priority { player });
}

fn respond(r: &mut GameRunner, player: PlayerId, spell: ObjectId, target: ObjectId) {
    let depth = r.state().stack.len();
    assert!(depth > 0);
    priority(r, player);
    r.cast(spell).target_object(target).commit();
    assert_eq!(r.state().stack.len(), depth + 1);
    r.resolve_top();
    assert_eq!(r.state().stack.len(), depth);
}

// CR 115.6 + CR 603.3d: this is a separate, optional declaration.
fn choose_fight(r: &mut GameRunner, legal: &[ObjectId], choice: Option<ObjectId>) {
    let WaitingFor::TriggerTargetSelection {
        player: P0,
        target_slots,
        selection,
        ..
    } = &r.state().waiting_for
    else {
        panic!("expected fight prompt, got {:?}", r.state().waiting_for);
    };
    assert_eq!(selection.current_slot, 0);
    assert_eq!(target_slots.len(), 1);
    let slot = &target_slots[0];
    assert!(slot.optional);
    assert_eq!(slot.legal_targets.len(), legal.len());
    for id in legal {
        assert!(slot.legal_targets.contains(&TargetRef::Object(*id)));
    }
    r.act(GameAction::ChooseTarget {
        target: choice.map(TargetRef::Object),
    })
    .unwrap();
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
}

fn assert_binding(r: &GameRunner, spell: ObjectId, host: ObjectId, target: Option<ObjectId>) {
    let top = r.state().stack.back().unwrap();
    assert!(
        matches!(&top.kind, StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == spell)
    );
    let ability = top.ability().unwrap();
    assert_eq!(
        ability.targets,
        target
            .map(TargetRef::Object)
            .into_iter()
            .collect::<Vec<_>>()
    );
    assert!(
        matches!(ability.effect, Effect::Fight { subject: TargetFilter::SpecificObject { id }, .. } if id == host)
    );
    let pin = ability
        .effect_context_object
        .as_ref()
        .expect("fighter incarnation");
    assert_eq!(pin.object_id, host);
    assert!(pin.is_current(r.state()));
    assert!(ability.context.forwarded_result_context.is_none());
    assert!(r.state().creatures_fought_this_turn.is_empty());
}

// CR 701.14a + CR 701.14b: distinguish no fight from a fighter with zero power.
fn outcome(r: &GameRunner, a: ObjectId, b: ObjectId, damage: Option<(i32, i32)>) {
    settled(r);
    let ledger = &r.state().creatures_fought_this_turn;
    assert_eq!(ledger.len(), if damage.is_some() { 2 } else { 0 });
    let (da, db) = damage.unwrap_or_default();
    for (id, expected) in [(a, da), (b, db)] {
        let obj = &r.state().objects[&id];
        assert_eq!(obj.zone, Zone::Battlefield);
        assert_eq!(obj.damage_marked(Reader::Outside) as i32, expected);
        assert_eq!(
            ledger.contains(&ObjectIncarnationRef::of(id, obj.incarnation)),
            damage.is_some()
        );
    }
}

fn cast_parent(r: &mut GameRunner, spell: ObjectId, host: ObjectId) {
    r.cast(spell).target_object(host).commit();
    let top = r.state().stack.back().unwrap();
    assert_eq!(top.source_id, spell);
    assert_eq!(top.ability().unwrap().targets, [TargetRef::Object(host)]);
    r.pass_holding_team().unwrap();
    r.pass_holding_team().unwrap();
}

fn returned(s: &mut GameScenario) -> (ObjectId, ObjectId, ObjectId) {
    (
        card(s, P0, "Back for More", Zone::Hand),
        card(s, P0, "Horned Turtle", Zone::Graveyard),
        card(s, P1, "Giant Spider", Zone::Battlefield),
    )
}

#[test]
fn return_creates_one_optional_opponent_slot_and_a_new_fighter() {
    for accept in [true, false] {
        let mut s = board();
        let (spell, turtle, spider) = returned(&mut s);
        let other = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
        card(&mut s, P1, "Wall of Denial", Zone::Battlefield);
        let mut r = s.build();
        let old = r.state().objects[&turtle].incarnation;
        cast_parent(&mut r, spell, turtle);
        assert_eq!(r.state().objects[&turtle].zone, Zone::Battlefield);
        assert_ne!(r.state().objects[&turtle].incarnation, old);
        assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
        let chosen = accept.then_some(spider);
        choose_fight(&mut r, &[other, spider], chosen);
        assert_binding(&r, spell, turtle, chosen);
        r.resolve_top();
        outcome(&r, turtle, spider, accept.then_some((2, 1)));
        assert_eq!(r.state().objects[&other].damage_marked(Reader::Outside), 0);
    }
}

#[test]
fn shroud_excludes_only_the_opponent_and_empty_slots_auto_finish() {
    // CR 702.18a: even the controller cannot target the returned Wall.
    for eligible in [true, false] {
        let mut s = board();
        let spell = card(&mut s, P0, "Back for More", Zone::Hand);
        let wall = card(&mut s, P0, "Wall of Denial", Zone::Graveyard);
        let foe = card(
            &mut s,
            P1,
            if eligible {
                "Giant Spider"
            } else {
                "Wall of Denial"
            },
            Zone::Battlefield,
        );
        let mut r = s.build();
        cast_parent(&mut r, spell, wall);
        assert!(r.state().objects[&wall].has_keyword(&Keyword::Shroud));
        if eligible {
            choose_fight(&mut r, &[foe], Some(foe));
        } else {
            assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        }
        assert_binding(&r, spell, wall, eligible.then_some(foe));
        r.resolve_top();
        outcome(&r, wall, foe, eligible.then_some((2, 0)));
    }
}

#[test]
fn blink_of_either_occurrence_prevents_both_directions() {
    // CR 400.7 + CR 608.2b: the same card returns as a different object.
    for player in [P0, P1] {
        let mut s = board();
        let (spell, host, foe) = returned(&mut s);
        let blink = card(&mut s, player, "Cloudshift", Zone::Hand);
        let mut r = s.build();
        cast_parent(&mut r, spell, host);
        choose_fight(&mut r, &[foe], Some(foe));
        assert_binding(&r, spell, host, Some(foe));
        let id = if player == P0 { host } else { foe };
        let old = r.state().objects[&id].incarnation;
        respond(&mut r, player, blink, id);
        assert_ne!(r.state().objects[&id].incarnation, old);
        r.resolve_top();
        outcome(&r, host, foe, None);
    }
}

#[test]
fn control_only_matters_for_the_declared_target() {
    // CR 608.2k + CR 608.2b: changing the subject's controller is harmless.
    for thief in [P0, P1] {
        let mut s = board();
        let (spell, host, foe) = returned(&mut s);
        let ray = card(&mut s, thief, "Ray of Command", Zone::Hand);
        let mut r = s.build();
        cast_parent(&mut r, spell, host);
        choose_fight(&mut r, &[foe], Some(foe));
        assert_binding(&r, spell, host, Some(foe));
        let stolen = if thief == P0 { foe } else { host };
        respond(&mut r, thief, ray, stolen);
        assert_eq!(r.state().objects[&stolen].controller, thief);
        r.resolve_top();
        outcome(&r, host, foe, (thief == P1).then_some((2, 1)));
    }
}

#[test]
fn phased_out_or_noncreature_subject_cannot_fight() {
    // CR 702.26b + CR 701.14b: both objects still occupy battlefield rows.
    for phase in [true, false] {
        let mut s = board();
        let (spell, host, foe) = returned(&mut s);
        let response = card(
            &mut s,
            P0,
            if phase {
                "Slip Out the Back"
            } else {
                "Swift Reconfiguration"
            },
            Zone::Hand,
        );
        let mut r = s.build();
        cast_parent(&mut r, spell, host);
        choose_fight(&mut r, &[foe], Some(foe));
        assert_binding(&r, spell, host, Some(foe));
        respond(&mut r, P0, response, host);
        if phase {
            assert!(r.state().objects[&host].is_phased_out());
        } else {
            assert_attachment(&r, response, host);
            assert!(!r.state().objects[&host]
                .card_types
                .core_types
                .contains(&CoreType::Creature));
        }
        r.resolve_top();
        outcome(&r, host, foe, None);
    }
}

#[test]
fn soul_warden_and_fight_are_ordered_together_and_allow_a_response() {
    // CR 603.3b + CR 701.14a: pump the returned creature before it fights.
    let mut s = board();
    let (spell, host, foe) = returned(&mut s);
    let warden = card(&mut s, P0, "Soul Warden", Zone::Battlefield);
    let growth = card(&mut s, P0, "Giant Growth", Zone::Hand);
    let mut r = s.build();
    let life = r.life(P0);
    cast_parent(&mut r, spell, host);
    let WaitingFor::OrderTriggers {
        player: P0,
        triggers,
    } = &r.state().waiting_for
    else {
        panic!("expected joint ordering: {:?}", r.state().waiting_for);
    };
    assert_eq!(triggers.len(), 2);
    let bottom = triggers[1].source_id;
    let top = triggers[0].source_id;
    assert!([(warden, spell), (spell, warden)].contains(&(bottom, top)));
    r.act(GameAction::OrderTriggers { order: vec![1, 0] })
        .unwrap();
    choose_fight(&mut r, &[foe], Some(foe));
    assert_eq!(r.state().stack.len(), 2);
    assert_eq!(r.state().stack[0].source_id, bottom);
    assert_eq!(r.state().stack[1].source_id, top);
    assert_eq!(r.life(P0), life);
    if top == warden {
        r.resolve_top();
        assert_eq!(r.life(P0), life + 1);
    }
    assert_binding(&r, spell, host, Some(foe));
    respond(&mut r, P0, growth, host);
    assert_eq!(r.state().objects[&host].power(Reader::Outside), Some(4));
    r.resolve_top();
    assert_eq!(r.state().objects[&foe].zone, Zone::Graveyard);
    assert_eq!(r.state().objects[&host].damage_marked(Reader::Outside), 2);
    assert_eq!(r.state().creatures_fought_this_turn.len(), 2);
    if bottom == warden {
        assert_eq!(r.life(P0), life);
        r.resolve_top();
    }
    settled(&r);
    assert_eq!(r.life(P0), life + 1);
}

fn reload(r: &GameRunner) -> GameRunner {
    let save = PersistedGameState::capture(r.state().clone());
    let encoded = serde_json::to_string(&save).unwrap();
    GameRunner::from_state(
        serde_json::from_str::<PersistedGameState>(&encoded)
            .unwrap()
            .into_game_state()
            .unwrap(),
    )
}

#[test]
fn clone_replacement_resumes_with_the_arrival_and_not_the_copy_donor() {
    // CR 400.7j + CR 614.12a: entry pauses before the reflexive can exist.
    let mut s = board();
    let spell = card(&mut s, P0, "Back for More", Zone::Hand);
    let clone = card(&mut s, P0, "Clone", Zone::Graveyard);
    let donor = card(&mut s, P0, "Horned Turtle", Zone::Battlefield);
    let foe = card(&mut s, P1, "Giant Spider", Zone::Battlefield);
    let mut r = s.build();
    cast_parent(&mut r, spell, clone);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ReplacementChoice { player: P0, .. }
    ));
    r.act(GameAction::ChooseReplacement { index: 0 }).unwrap();
    if matches!(
        r.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ) {
        r.act(GameAction::DecideOptionalEffect { accept: true })
            .unwrap();
    }
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::CopyTargetChoice { valid_targets, .. } if valid_targets.contains(&donor))
    );
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(donor)),
    })
    .unwrap();
    assert_eq!(r.state().objects[&clone].zone, Zone::Battlefield);
    assert_eq!(r.state().objects[&clone].power(Reader::Outside), Some(1));
    choose_fight(&mut r, &[foe], Some(foe));
    assert_binding(&r, spell, clone, Some(foe));
    r.resolve_top();
    outcome(&r, clone, foe, Some((2, 1)));
    assert_eq!(r.state().objects[&donor].damage_marked(Reader::Outside), 0);
}

#[test]
fn saved_and_copied_fights_keep_the_same_untargeted_fighter() {
    // CR 707.10: keep the original target. Two 1/4 creatures survive both fights.
    let mut s = board();
    let spell = card(&mut s, P0, "Back for More", Zone::Hand);
    let host = card(&mut s, P0, "Horned Turtle", Zone::Graveyard);
    let foe = card(&mut s, P1, "Horned Turtle", Zone::Battlefield);
    let resonator = card(&mut s, P0, "Strionic Resonator", Zone::Battlefield);
    let mut r = s.build();
    cast_parent(&mut r, spell, host);
    choose_fight(&mut r, &[foe], Some(foe));
    let mut r = reload(&r);
    assert_binding(&r, spell, host, Some(foe));
    let original = r.state().stack.back().unwrap().id;
    priority(&mut r, P0);
    r.act(GameAction::ActivateAbility {
        source_id: resonator,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(original)),
        })
        .unwrap();
    }
    assert_eq!(
        r.state().stack.back().unwrap().ability().unwrap().targets,
        [TargetRef::Object(original)]
    );
    r.pass_holding_team().unwrap();
    r.pass_holding_team().unwrap();
    if matches!(r.state().waiting_for, WaitingFor::CopyRetarget { .. }) {
        r.act(GameAction::KeepAllCopyTargets).unwrap();
    }
    assert_eq!(r.state().stack.len(), 2);
    assert_ne!(r.state().stack.back().unwrap().id, original);
    assert_binding(&r, spell, host, Some(foe));
    r.resolve_top();
    assert_eq!(r.state().stack.back().unwrap().id, original);
    assert_eq!(r.state().objects[&foe].damage_marked(Reader::Outside), 1);
    r.resolve_top();
    outcome(&r, host, foe, Some((2, 2)));
}

#[test]
fn missing_or_mismatched_snapshot_never_substitutes_a_fighter() {
    // CR 603.7c: simulate a damaged save only after real target selection.
    let mut s = board();
    let (spell, host, foe) = returned(&mut s);
    let decoy = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let mut r = s.build();
    cast_parent(&mut r, spell, host);
    choose_fight(&mut r, &[foe], Some(foe));
    assert_binding(&r, spell, host, Some(foe));
    for mismatch in [true, false] {
        let mut saved = r.state().clone();
        let decoy_epoch = saved.objects[&decoy].incarnation;
        let ability = saved.stack.back_mut().unwrap().ability_mut().unwrap();
        if mismatch {
            let pin = ability.effect_context_object.as_mut().unwrap();
            pin.object_id = decoy;
            pin.incarnation = decoy_epoch;
        } else {
            ability.effect_context_object = None;
        }
        let mut restored = reload(&GameRunner::from_state(saved));
        restored.resolve_top();
        outcome(&restored, host, foe, None);
        assert_eq!(
            restored.state().objects[&decoy].damage_marked(Reader::Outside),
            0
        );
    }
}

fn werefox(s: &mut GameScenario) -> (ObjectId, ObjectId, ObjectId) {
    (
        s.add_spell_to_hand_from_oracle(
            P0,
            "Curse of the Werefox",
            false,
            "Create a Monster Role token attached to target creature you control. When you do, that creature fights up to one target creature you don't control. (If you control another Role on it, put that one into the graveyard. Enchanted creature gets +1/+1 and has trample. Creatures that fight each deal damage equal to their power to the other.)",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{G}"))
        .id(),
        card(s, P0, "Horned Turtle", Zone::Battlefield),
        card(s, P1, "Giant Spider", Zone::Battlefield),
    )
}

fn tokens(r: &GameRunner, name: &str) -> Vec<ObjectId> {
    r.state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let obj = &r.state().objects[id];
            obj.is_token && obj.name == name
        })
        .collect()
}

fn role(r: &GameRunner, name: &str, host: ObjectId) -> ObjectId {
    let found = tokens(r, name);
    assert_eq!(found.len(), 1);
    assert_attachment(r, found[0], host);
    found[0]
}

#[test]
fn role_replaces_our_older_role_and_can_leave_before_damage() {
    // CR 704.5z + CR 603.7c: only the host is needed after creation.
    for remove in [false, true] {
        let mut s = board();
        let (spell, host, foe) = werefox(&mut s);
        let royal = card(&mut s, P0, "Royal Treatment", Zone::Hand);
        let destroy = card(&mut s, P0, "Disenchant", Zone::Hand);
        let mut r = s.build();
        r.cast(royal).target_object(host).resolve();
        let old = role(&r, "Royal Role", host);
        cast_parent(&mut r, spell, host);
        let monster = role(&r, "Monster Role", host);
        assert!(!r.state().battlefield.contains(&old));
        choose_fight(&mut r, &[foe], Some(foe));
        assert_binding(&r, spell, host, Some(foe));
        if remove {
            respond(&mut r, P0, destroy, monster);
            assert!(!r.state().battlefield.contains(&monster));
        }
        r.resolve_top();
        outcome(&r, host, foe, Some((2, if remove { 1 } else { 2 })));
    }
}

#[test]
fn roles_from_different_controllers_coexist_on_the_fighter() {
    // CR 704.5z + CR 608.2k: the stolen host still fights with both bonuses.
    let mut s = board();
    let (spell, host, foe) = werefox(&mut s);
    let ray = card(&mut s, P1, "Ray of Command", Zone::Hand);
    let royal = card(&mut s, P1, "Royal Treatment", Zone::Hand);
    let mut r = s.build();
    cast_parent(&mut r, spell, host);
    choose_fight(&mut r, &[foe], Some(foe));
    assert_binding(&r, spell, host, Some(foe));
    respond(&mut r, P1, ray, host);
    assert_eq!(r.state().objects[&host].controller, P1);
    respond(&mut r, P1, royal, host);
    let monster = role(&r, "Monster Role", host);
    let crown = role(&r, "Royal Role", host);
    assert_eq!(r.state().objects[&monster].controller, P0);
    assert_eq!(r.state().objects[&crown].controller, P1);
    r.resolve_top();
    outcome(&r, host, foe, Some((2, 3)));
}

#[test]
fn protection_blocks_the_role_even_when_peregrin_creates_food() {
    // CR 303.4i + CR 603.2g: the green spell has a legal target, but
    // the enchantment token cannot enter attached. Food is not a witness.
    for extra in [false, true] {
        let mut s = board();
        let (spell, host, foe) = werefox(&mut s);
        let ward = card(&mut s, P0, "Tattoo Ward", Zone::Hand);
        if extra {
            card(&mut s, P0, "Peregrin Took", Zone::Battlefield);
        }
        let mut r = s.build();
        r.cast(ward).target_object(host).resolve();
        assert_attachment(&r, ward, host);
        cast_parent(&mut r, spell, host);
        assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
        assert_attachment(&r, ward, host);
        assert!(tokens(&r, "Monster Role").is_empty());
        assert_eq!(tokens(&r, "Food Token").len(), usize::from(extra));
        outcome(&r, host, foe, None);
    }
}

#[test]
fn blink_before_the_role_spell_resolves_invalidates_its_only_target() {
    // CR 608.2b: this time the spell itself cannot resolve.
    let mut s = board();
    let (spell, host, foe) = werefox(&mut s);
    let blink = card(&mut s, P0, "Cloudshift", Zone::Hand);
    let mut r = s.build();
    let old = r.state().objects[&host].incarnation;
    r.cast(spell).target_object(host).commit();
    respond(&mut r, P0, blink, host);
    assert_ne!(r.state().objects[&host].incarnation, old);
    r.resolve_top();
    assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
    assert!(tokens(&r, "Monster Role").is_empty());
    outcome(&r, host, foe, None);
}

#[test]
fn esix_replacement_requires_an_actual_role_on_resume() {
    // CR 614.6 + CR 603.2g: replacing the Role with a creature creates a
    // token, but only declining yields the required attachment.
    for replace in [true, false] {
        let mut s = board();
        let (spell, host, foe) = werefox(&mut s);
        card(&mut s, P0, "Esix, Fractal Bloom", Zone::Battlefield);
        let mut r = s.build();
        cast_parent(&mut r, spell, host);
        assert!(
            matches!(&r.state().waiting_for, WaitingFor::ReplacementChoice { player: P0, candidates, .. } if candidates.iter().any(|c| c.source_name == "Esix, Fractal Bloom"))
        );
        assert!(tokens(&r, "Monster Role").is_empty());
        let mut r = reload(&r);
        r.act(GameAction::ChooseReplacement {
            index: usize::from(!replace),
        })
        .unwrap();
        if replace {
            assert!(
                matches!(&r.state().waiting_for, WaitingFor::CopyTargetChoice { valid_targets, .. } if valid_targets.contains(&host))
            );
            r.act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(host)),
            })
            .unwrap();
            assert_eq!(tokens(&r, "Horned Turtle").len(), 1);
            assert!(tokens(&r, "Monster Role").is_empty());
            outcome(&r, host, foe, None);
        } else {
            role(&r, "Monster Role", host);
            choose_fight(&mut r, &[foe], Some(foe));
            assert_binding(&r, spell, host, Some(foe));
            r.resolve_top();
            outcome(&r, host, foe, Some((2, 2)));
        }
    }
}

#[test]
fn esix_copying_a_royal_role_does_not_trigger_the_monster_role_fight() {
    let mut s = board();
    s.at_phase(Phase::PostCombatMain);
    let (spell, host, foe) = werefox(&mut s);
    let treatment = card(&mut s, P0, "Royal Treatment", Zone::Hand);
    let song = card(&mut s, P0, "Song of the Dryads", Zone::Hand);
    let animate = card(&mut s, P0, "Animate Land", Zone::Hand);
    let esix = card(&mut s, P0, "Esix, Fractal Bloom", Zone::Hand);
    for player in [P0, P1] {
        card(&mut s, player, "Forest", Zone::Library);
    }
    for _ in 0..4 {
        card(&mut s, P0, "Forest", Zone::Battlefield);
    }
    let mut r = s.build();
    r.cast(treatment).target_object(host).resolve();
    let royal = role(&r, "Royal Role", host);
    r.cast(song).target_object(royal).resolve();
    assert_attachment(&r, song, royal);
    r.cast(esix).resolve();
    settled(&r);

    // Werefox must create the first token of our next turn for Esix.
    r.advance_to_combat();
    r.declare_attackers(&[]).unwrap();
    r.advance_to_end_step();
    r.advance_to_phase(Phase::PreCombatMain);
    settled(&r);
    r.cast(animate).target_object(royal).resolve();
    cast_parent(&mut r, spell, host);
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::ReplacementChoice { player: P0, candidates, .. }
        if candidates[0].source_name == "Esix, Fractal Bloom")
    );
    let mut r = reload(&r);
    r.act(GameAction::ChooseReplacement { index: 0 }).unwrap();
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::CopyTargetChoice { player: P0, valid_targets, .. }
        if valid_targets.contains(&royal))
    );
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(royal)),
    })
    .unwrap();
    // CR 303.4f: nothing names a host for the copied Aura, so its controller picks one.
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::ReturnAsAuraTarget { player: P0, legal_targets, .. }
        if legal_targets.contains(&TargetRef::Object(host))),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(host)),
    })
    .unwrap();

    // CR 707.2 + CR 603.2g: the attached copy is Royal, so no fight triggers.
    let copy = tokens(&r, "Royal Role")
        .into_iter()
        .find(|id| *id != royal)
        .unwrap();
    assert_attachment(&r, copy, host);
    assert!(tokens(&r, "Monster Role").is_empty());
    outcome(&r, host, foe, None);
}

#[test]
fn blizzard_brawl_keeps_the_snow_bonus_when_only_the_opponent_is_illegal() {
    // CR 608.2b + CR 701.14b: the first declared slot remains legal.
    let mut s = board();
    for _ in 0..3 {
        card(&mut s, P0, "Snow-Covered Forest", Zone::Battlefield);
    }
    let spell = card(&mut s, P0, "Blizzard Brawl", Zone::Hand);
    let host = card(&mut s, P0, "Horned Turtle", Zone::Battlefield);
    let foe = card(&mut s, P1, "Giant Spider", Zone::Battlefield);
    let blink = card(&mut s, P1, "Cloudshift", Zone::Hand);
    let mut r = s.build();
    let epoch = r.state().objects[&foe].incarnation;
    r.cast(spell).target_objects(&[host, foe]).commit();
    respond(&mut r, P1, blink, foe);
    assert_ne!(r.state().objects[&foe].incarnation, epoch);
    r.resolve_top();
    assert_eq!(r.state().objects[&host].power(Reader::Outside), Some(2));
    assert!(r.state().objects[&host].has_keyword(&Keyword::Indestructible));
    outcome(&r, host, foe, None);
}

#[test]
fn primal_might_without_a_second_target_still_pumps() {
    // CR 115.6: the ordinary ParentTarget fight does not supply another target.
    let mut s = board();
    let spell = s.add_spell_to_hand_from_oracle(
            P0,
            "Primal Might",
            false,
            "Target creature you control gets +X/+X until end of turn. Then it fights up to one target creature you don't control. (Each deals damage equal to its power to the other.)",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{X}{G}"))
        .id();
    let host = card(&mut s, P0, "Horned Turtle", Zone::Battlefield);
    let foe = card(&mut s, P1, "Giant Spider", Zone::Battlefield);
    let mut r = s.build();
    r.cast(spell).x(2).target_object(host).commit();
    assert_eq!(r.state().stack.len(), 1);
    r.resolve_top();
    assert_eq!(r.state().objects[&host].power(Reader::Outside), Some(3));
    assert_eq!(r.state().objects[&host].toughness(Reader::Outside), Some(6));
    outcome(&r, host, foe, None);
}

#[test]
fn novel_nunchaku_uses_the_equipped_creature() {
    // CR 603.12: the attach trigger and the fight have different choices.
    let mut s = board();
    let equipment = card(&mut s, P0, "Novel Nunchaku", Zone::Hand);
    let host = card(&mut s, P0, "Horned Turtle", Zone::Battlefield);
    let other = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let foe = card(&mut s, P1, "Giant Spider", Zone::Battlefield);
    let mut r = s.build();
    r.cast(equipment).commit();
    r.resolve_top();
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::TriggerTargetSelection { target_slots, .. }
        if !target_slots[0].optional && target_slots[0].legal_targets.contains(&TargetRef::Object(other)))
    );
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(host)),
    })
    .unwrap();
    r.resolve_top();
    assert_attachment(&r, equipment, host);
    choose_fight(&mut r, &[foe], Some(foe));
    r.resolve_top();
    outcome(&r, host, foe, Some((2, 2)));
}

#[test]
fn ace_sacrifices_then_fights_as_the_source_after_the_counter() {
    // CR 603.5 + CR 603.12: the sacrifice precedes the separate fight choice.
    let mut s = board();
    let ace = card(&mut s, P0, "Ace, Fearless Rebel", Zone::Battlefield);
    let ring = card(&mut s, P0, "Sol Ring", Zone::Battlefield);
    let other = card(&mut s, P0, "Strionic Resonator", Zone::Battlefield);
    let foe = card(&mut s, P1, "Giant Spider", Zone::Battlefield);
    let mut r = s.build();
    r.advance_to_combat();
    r.declare_attackers(&[(ace, AttackTarget::Player(P1))])
        .unwrap();
    assert_eq!(r.state().stack.back().unwrap().source_id, ace);
    r.resolve_top();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    r.act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::EffectZoneChoice { cards, .. } if cards.contains(&ring) && cards.contains(&other))
    );
    r.act(GameAction::SelectCards { cards: vec![ring] })
        .unwrap();
    assert_eq!(r.state().objects[&ring].zone, Zone::Graveyard);
    assert_eq!(r.state().objects[&ace].power(Reader::Outside), Some(2));
    choose_fight(&mut r, &[foe], Some(foe));
    r.resolve_top();
    assert_eq!(r.state().objects[&ace].power(Reader::Outside), Some(3));
    outcome(&r, ace, foe, Some((2, 3)));
}

#[test]
fn strax_fights_a_creature_of_the_randomly_chosen_player() {
    // CR 603.12 + CR 701.14a: two choices for either seat force a prompt.
    let mut s = board();
    let strax = card(&mut s, P0, "Strax, Sontaran Nurse", Zone::Battlefield);
    let ring = card(&mut s, P0, "Sol Ring", Zone::Battlefield);
    let crabs = [P0, P1].map(|player| {
        let crab = card(&mut s, player, "Fortress Crab", Zone::Battlefield);
        let turtle = card(&mut s, player, "Horned Turtle", Zone::Battlefield);
        (crab, turtle)
    });
    let mut r = s.build();
    r.act(GameAction::ActivateAbility {
        source_id: strax,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    if matches!(r.state().waiting_for, WaitingFor::PayCost { .. }) {
        r.act(GameAction::SelectCards { cards: vec![ring] })
            .unwrap();
    }
    assert_eq!(r.state().objects[&ring].zone, Zone::Graveyard);
    assert_eq!(r.state().stack.back().unwrap().source_id, strax);
    r.resolve_top();
    let WaitingFor::TriggerTargetSelection {
        player: P0,
        target_slots,
        ..
    } = &r.state().waiting_for
    else {
        panic!("expected Strax fight: {:?}", r.state().waiting_for);
    };
    assert_eq!(target_slots.len(), 1);
    let slot = &target_slots[0];
    assert!(!slot.optional);
    assert_eq!(slot.legal_targets.len(), 2);
    let (crab, _) = crabs
        .into_iter()
        .find(|(crab, turtle)| {
            slot.legal_targets.contains(&TargetRef::Object(*crab))
                && slot.legal_targets.contains(&TargetRef::Object(*turtle))
        })
        .expect("one player's other creatures");
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(crab)),
    })
    .unwrap();
    assert_eq!(r.state().stack.back().unwrap().source_id, strax);
    r.advance_until_stack_empty();
    assert_eq!(r.state().objects[&strax].power(Reader::Outside), Some(6));
    outcome(&r, strax, crab, Some((1, 5)));
}

#[test]
fn redirected_return_has_no_arriving_fighter() {
    // CR 603.2g: a completed move to exile cannot create the fight.
    let mut s = board();
    let (spell, host, foe) = returned(&mut s);
    card(&mut s, P1, "Containment Priest", Zone::Battlefield);
    let mut r = s.build();
    cast_parent(&mut r, spell, host);
    assert_eq!(r.state().objects[&host].zone, Zone::Exile);
    assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
    assert_eq!(r.state().objects[&foe].damage_marked(Reader::Outside), 0);
    assert!(r.state().creatures_fought_this_turn.is_empty());
    settled(&r);
}

#[test]
fn doubled_roles_witness_one_host_even_with_an_appended_batch() {
    // CR 616.1 + CR 704.5z: double the original Role, then append one Food.
    let mut s = board();
    let (spell, host, foe) = werefox(&mut s);
    card(&mut s, P0, "Doubling Season", Zone::Battlefield);
    card(&mut s, P0, "Peregrin Took", Zone::Battlefield);
    let mut r = s.build();
    cast_parent(&mut r, spell, host);
    let WaitingFor::ReplacementChoice {
        player: P0,
        candidates,
        ..
    } = &r.state().waiting_for
    else {
        panic!(
            "expected token replacement order: {:?}",
            r.state().waiting_for
        );
    };
    assert_eq!(candidates.len(), 2);
    let index = candidates
        .iter()
        .position(|c| c.source_name == "Doubling Season")
        .unwrap();
    r.act(GameAction::ChooseReplacement { index }).unwrap();
    assert_eq!(
        r.state()
            .zone_changes_this_turn
            .iter()
            .filter(|row| {
                row.from_zone.is_none()
                    && row.to_zone == Zone::Battlefield
                    && row.name == "Monster Role"
            })
            .count(),
        2
    );
    assert_eq!(tokens(&r, "Food Token").len(), 1);
    role(&r, "Monster Role", host);
    choose_fight(&mut r, &[foe], Some(foe));
    assert_eq!(r.state().stack.len(), 1);
    assert_binding(&r, spell, host, Some(foe));
    r.resolve_top();
    outcome(&r, host, foe, Some((2, 2)));
}
