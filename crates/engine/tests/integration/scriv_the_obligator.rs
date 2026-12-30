use engine::game::combat::AttackTarget;
use engine::game::functioning_abilities::active_trigger_definitions;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::printed_cards::{
    apply_card_face_to_object, install_card_db, rehydrate_game_from_card_db_with_finalization,
    CardDbRehydrationFinalization,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{
    AbilityDefinition, Effect, PtValue, TargetFilter, TargetRef, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::card_type::CoreType;
use engine::types::game_state::{
    PersistedGameState, PersistedRestoreFinalization, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const NAME: &str = "Scriv, the Obligator";
const ORACLE: &str = "Flying, deathtouch\nWhenever Scriv enters or attacks, create a white Aura enchantment token named Contract attached to target creature an opponent controls. The token has enchant creature and \"Whenever enchanted creature attacks, it gets +2/+0 until end of turn if it's attacking one of your opponents. Otherwise, its controller loses 2 life.\"";

fn board(owner: PlayerId) -> (GameScenario, ObjectId, ObjectId) {
    let mut s = GameScenario::new_n_player(3, 42);
    s.at_phase(Phase::PreCombatMain);
    for p in [P0, P1, P2] {
        s.with_library_top(p, &["Island", "Forest"]);
    }
    let scriv = s
        .add_creature_to_hand_from_oracle(P0, NAME, 2, 3, ORACLE)
        .id();
    let host = s
        .add_creature_from_oracle(owner, "Grizzly Bears", 2, 2, "")
        .id();
    s.add_creature_from_oracle(P2, "Memnite", 1, 1, "");
    (s, scriv, host)
}

fn target(r: &mut GameRunner, scriv: ObjectId, host: ObjectId) {
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player: P0, .. }
        ),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(host)),
    })
    .unwrap();
    let entry = &r.state().stack[0];
    assert_eq!(entry.source_id, scriv);
    assert_eq!(
        entry.ability().unwrap().targets,
        vec![TargetRef::Object(host)]
    );
}

fn cast(r: &mut GameRunner, scriv: ObjectId, host: ObjectId) {
    r.cast(scriv).commit();
    r.resolve_top();
    target(r, scriv, host);
}

fn contracts(r: &GameRunner, host: ObjectId, count: usize) -> Vec<ObjectId> {
    let ids = attached_contracts(r, host, count);
    for id in &ids {
        assert_eq!(
            active_trigger_definitions(r.state(), &r.state().objects[id]).count(),
            1
        );
    }
    ids
}

fn attached_contracts(r: &GameRunner, host: ObjectId, count: usize) -> Vec<ObjectId> {
    assert!(r.state().stack.is_empty());
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    let ids: Vec<_> = r
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| r.state().objects[id].name == "Contract")
        .collect();
    assert_eq!(ids.len(), count);
    for id in &ids {
        let aura = &r.state().objects[id];
        assert!(aura.is_token);
        assert_eq!(aura.controller, P0);
        assert_eq!(aura.effective_colors(), [ManaColor::White]);
        assert!(aura.card_types.core_types.contains(&CoreType::Enchantment));
        assert!(aura.card_types.subtypes.iter().any(|ty| ty == "Aura"));
        assert!(aura
            .keywords
            .contains(&Keyword::Enchant(TargetFilter::Typed(
                TypedFilter::creature()
            ))));
        assert_eq!(aura.attached_to, Some(AttachTarget::Object(host)));
        assert!(r.state().objects[&host].attachments.contains(id));
    }
    ids
}

fn next_main(r: &mut GameRunner, player: PlayerId) {
    for _ in 0..64 {
        if r.state().active_player == player && r.state().phase == Phase::PreCombatMain {
            return;
        }
        match r.state().waiting_for {
            WaitingFor::Priority { .. } => {
                r.pass_holding_team().unwrap();
            }
            WaitingFor::DeclareAttackers { .. } => {
                r.declare_attackers(&[]).unwrap();
            }
            WaitingFor::DeclareBlockers { .. } => {
                r.act(GameAction::DeclareBlockers {
                    assignments: vec![],
                })
                .unwrap();
            }
            ref other => panic!("unexpected turn prompt {other:?}"),
        }
    }
    panic!("did not reach {player:?}'s main phase");
}

fn enchanted(
    s: GameScenario,
    scriv: ObjectId,
    host: ObjectId,
    count: usize,
) -> (GameRunner, Vec<ObjectId>) {
    let mut r = s.build();
    cast(&mut r, scriv, host);
    r.resolve_top();
    let ids = contracts(&r, host, count);
    next_main(&mut r, P1);
    (r, ids)
}

// CR 603.3a: the Aura controller puts one trigger per Contract on the stack.
fn attack(r: &mut GameRunner, host: ObjectId, defender: AttackTarget, ids: &[ObjectId]) {
    r.advance_to_combat();
    r.declare_attackers(&[(host, defender)]).unwrap();
    if let WaitingFor::OrderTriggers {
        player, triggers, ..
    } = &r.state().waiting_for
    {
        assert_eq!(*player, P0);
        assert_eq!(triggers.len(), ids.len());
        r.act(GameAction::OrderTriggers {
            order: (0..ids.len()).rev().collect(),
        })
        .unwrap();
    }
    assert_eq!(
        r.state().stack.len(),
        ids.len(),
        "{:?}",
        r.state().waiting_for
    );
    for id in ids {
        assert!(r.state().stack.iter().any(|e| e.source_id == *id
            && e.controller == P0
            && matches!(e.kind, StackEntryKind::TriggeredAbility { .. })));
    }
}

fn finish(r: &mut GameRunner, life: i32) {
    r.advance_until_stack_empty();
    assert!(r.state().stack.is_empty());
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(r.life(P1), life);
}

// CR 704.5m: an unattached Aura goes to the graveyard.
#[test]
fn entry_and_attack_attach_until_host_dies() {
    let (mut s, scriv, host) = board(P1);
    let bolt = s
        .add_spell_to_hand_from_oracle(
            P0,
            "Lightning Bolt",
            true,
            "Lightning Bolt deals 3 damage to any target.",
        )
        .id();
    let (mut r, _) = enchanted(s, scriv, host, 1);
    next_main(&mut r, P0);
    r.advance_to_combat();
    r.declare_attackers(&[(scriv, AttackTarget::Player(P1))])
        .unwrap();
    target(&mut r, scriv, host);
    r.resolve_top();
    contracts(&r, host, 2);
    r.cast(bolt).target_object(host).resolve();
    assert_eq!(r.state().objects[&host].zone, Zone::Graveyard);
    contracts(&r, host, 0);
}

// CR 608.2b: the sole illegal target prevents resolution.
#[test]
fn target_dies_before_creation() {
    let (mut s, scriv, host) = board(P1);
    let bolt = s
        .add_spell_to_hand_from_oracle(
            P0,
            "Lightning Bolt",
            true,
            "Lightning Bolt deals 3 damage to any target.",
        )
        .id();
    let mut r = s.build();
    cast(&mut r, scriv, host);
    let created = r.state().created_tokens_this_turn.clone();
    r.cast(bolt).target_object(host).resolve();
    assert_eq!(r.state().objects[&host].zone, Zone::Graveyard);
    assert_eq!(r.state().created_tokens_this_turn, created);
    contracts(&r, host, 0);
}

// CR 508.1b: a planeswalker and its controller are separate destinations.
fn live(defender: impl FnOnce(ObjectId) -> AttackTarget, life: i32, power: i32) {
    let (mut s, scriv, host) = board(P1);
    let walker = s.add_planeswalker_from_oracle(
        P2,
        "Jace Beleren",
        "Jace", 3,
        "[+2]: Each player draws a card.\n[−1]: Target player draws a card.\n[−10]: Target player mills twenty cards.",
    ).id();
    let (mut r, ids) = enchanted(s, scriv, host, 1);
    attack(&mut r, host, defender(walker), &ids);
    finish(&mut r, life);
    assert_eq!(r.state().objects[&host].power(Reader::Outside), Some(power));
}

#[test]
fn attacks_another_opponent() {
    live(|_| AttackTarget::Player(P2), 20, 4);
}
#[test]
fn attacks_contract_controller() {
    live(|_| AttackTarget::Player(P0), 18, 2);
}
#[test]
fn attacks_opponents_planeswalker() {
    live(AttackTarget::Planeswalker, 18, 2);
}

// CR 608.2h: use the last attack destination before death.
#[test]
fn killed_in_response() {
    for (defender, life) in [(P2, 20), (P0, 18)] {
        let (mut s, scriv, host) = board(P1);
        let bolt = s
            .add_spell_to_hand_from_oracle(
                P1,
                "Lightning Bolt",
                true,
                "Lightning Bolt deals 3 damage to any target.",
            )
            .id();
        let (mut r, ids) = enchanted(s, scriv, host, 1);
        attack(&mut r, host, AttackTarget::Player(defender), &ids);
        r.cast(bolt).target_object(host).commit();
        r.resolve_top();
        assert_eq!(r.state().objects[&host].zone, Zone::Graveyard);
        assert_eq!(r.state().stack[0].source_id, ids[0]);
        finish(&mut r, life);
        contracts(&r, host, 0);
    }
}

// CR 400.7 + CR 608.2h: the owner of the new creature is not the attacker’s controller.
#[test]
fn stolen_attacker_blinked() {
    let (mut s, scriv, host) = board(P2);
    let spells = theft_and_blink(&mut s);
    let (r, ids) = enchanted(s, scriv, host, 1);
    blink_during_attack(r, host, spells, ids[0], 18);
}

#[test]
fn hissing_miasma_reads_departed_controller() {
    let (mut s, _, host) = board(P2);
    let source = s
        .add_enchantment_from_oracle(
            P0,
            "Hissing Miasma",
            "Whenever a creature attacks you, its controller loses 1 life.",
        )
        .id();
    let spells = theft_and_blink(&mut s);
    let mut r = s.build();
    next_main(&mut r, P1);
    blink_during_attack(r, host, spells, source, 19);
}

fn theft_and_blink(s: &mut GameScenario) -> (ObjectId, ObjectId) {
    let steal = s.add_spell_to_hand_from_oracle(
        P1,
        "Act of Treason",
        false,
        "Gain control of target creature until end of turn. Untap that creature. It gains haste until end of turn. (It can attack and {T} this turn.)",
    ).id();
    let blink = s.add_spell_to_hand_from_oracle(
        P1,
        "Flicker of Fate",
        true,
        "Exile target creature or enchantment, then return it to the battlefield under its owner's control.",
    ).id();
    (steal, blink)
}

fn blink_during_attack(
    mut r: GameRunner,
    host: ObjectId,
    (steal, blink): (ObjectId, ObjectId),
    source: ObjectId,
    life: i32,
) {
    r.cast(steal).target_object(host).resolve();
    assert_eq!(r.state().objects[&host].controller, P1);
    let old = r.state().objects[&host].incarnation;
    attack(&mut r, host, AttackTarget::Player(P0), &[source]);
    r.cast(blink).target_object(host).commit();
    r.resolve_top();
    let returned = &r.state().objects[&host];
    assert_eq!(returned.zone, Zone::Battlefield);
    assert_ne!(returned.incarnation, old);
    assert_eq!(returned.controller, P2);
    assert_eq!(r.state().stack[0].source_id, source);
    finish(&mut r, life);
    assert_eq!(r.life(P2), 20);
    assert_eq!(r.state().objects[&host].power(Reader::Outside), Some(2));
}

// CR 608.2h: the bounced creature was attacking when it left.
#[test]
fn desculpting_blast_reads_departed_combat_status() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let bear = s
        .add_creature_from_oracle(P0, "Grizzly Bears", 2, 2, "")
        .id();
    let blast = s.add_spell_to_hand_from_oracle(
        P0, "Desculpting Blast", true,
        "Return target nonland permanent to its owner's hand. If it was attacking, create a 1/1 colorless Drone artifact creature token with flying and \"This token can block only creatures with flying.\"").id();
    let mut r = s.build();
    r.advance_to_combat();
    r.declare_attackers(&[(bear, AttackTarget::Player(P1))])
        .unwrap();
    r.cast(blast).target_object(bear).resolve();
    assert_eq!(r.state().objects[&bear].zone, Zone::Hand);
    assert_eq!(super::support::named_on_battlefield(r.state(), "Drone"), 1);
    finish(&mut r, 20);
}

// CR 113.7a: removing the Aura leaves the pending trigger on the stack.
#[test]
fn destroy_contract_in_response() {
    let (mut s, scriv, host) = board(P1);
    let destroy = s
        .add_spell_to_hand_from_oracle(
            P1,
            "Disenchant",
            true,
            "Destroy target artifact or enchantment.",
        )
        .id();
    let (mut r, ids) = enchanted(s, scriv, host, 1);
    attack(&mut r, host, AttackTarget::Player(P2), &ids);
    r.cast(destroy).target_object(ids[0]).commit();
    r.resolve_top();
    assert!(!r.state().battlefield.contains(&ids[0]));
    assert_eq!(r.state().stack[0].source_id, ids[0]);
    finish(&mut r, 20);
    assert_eq!(r.state().objects[&host].power(Reader::Outside), Some(4));
}

// CR 614.6: both tokens receive the granted trigger.
#[test]
fn doubled_contracts() {
    let (mut s, scriv, host) = board(P1);
    s.add_enchantment_from_oracle(
        P0,
        "Anointed Procession",
        "If an effect would create one or more tokens under your control, it creates twice that many of those tokens instead.",
    );
    let (mut r, ids) = enchanted(s, scriv, host, 2);
    attack(&mut r, host, AttackTarget::Player(P0), &ids);
    finish(&mut r, 16);
    assert_eq!(r.state().objects[&host].power(Reader::Outside), Some(2));
}

fn restore_pending_contract(
    creation: Option<AbilityDefinition>,
) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let (s, scriv, host) = board(P1);
    let mut r = s.build();
    let obj = &r.state().objects[&scriv];
    let current = CardFace {
        name: NAME.into(),
        oracle_text: Some(ORACLE.into()),
        scryfall_oracle_id: Some("64c986f0-e786-419c-9b51-8c316c8fae0e".into()),
        card_type: obj.card_types.clone(),
        power: Some(PtValue::Fixed(2)),
        toughness: Some(PtValue::Fixed(3)),
        keywords: vec![Keyword::Flying, Keyword::Deathtouch],
        triggers: (*obj.base_trigger_definitions).clone(),
        ..Default::default()
    };
    let mut face = current.clone();
    if let Some(creation) = creation {
        face.triggers[0].execute = Some(Box::new(creation));
    }
    apply_card_face_to_object(r.state_mut().objects.get_mut(&scriv).unwrap(), &face);
    cast(&mut r, scriv, host);
    r.resolve_top();
    let original = attached_contracts(&r, host, 1)[0];
    let triggers = active_trigger_definitions(r.state(), &r.state().objects[&original]).count();
    assert!(triggers > 0);
    next_main(&mut r, P1);
    attack(
        &mut r,
        host,
        AttackTarget::Player(P2),
        &vec![original; triggers],
    );
    let pending = serde_json::to_value(&r.state().stack).unwrap();
    let saved = serde_json::to_value(PersistedGameState::capture(r.state().clone())).unwrap();
    let db =
        super::support::install_synthetic_card_db(r.state_mut(), std::slice::from_ref(&current));
    let restored = serde_json::from_value::<PersistedGameState>(saved)
        .unwrap()
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .unwrap()
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                &db,
                CardDbRehydrationFinalization::Defer,
            );
            install_card_db(state, db.clone());
            Ok(())
        })
        .unwrap();
    assert_eq!(serde_json::to_value(&restored.stack).unwrap(), pending);
    (GameRunner::from_state(restored), scriv, host, original)
}

#[test]
fn current_pending_contract_survives_restore() {
    let (mut r, _, host, _) = restore_pending_contract(None);
    assert_eq!(r.state().stack.len(), 1);
    let pending = r.state().stack[0].ability().unwrap();
    assert!(pending.condition.is_some());
    assert!(matches!(
        pending.else_ability.as_deref().unwrap().effect,
        Effect::LoseLife { .. }
    ));
    finish(&mut r, 20);
    assert_eq!(r.state().objects[&host].power(Reader::Outside), Some(4));
}

#[test]
fn pending_contract_with_a_legacy_definition_survives_restore() {
    // Scriv's triggers[0].execute as parsed before the token owned its trigger: the
    // grant is a separate LastCreated effect. The save itself is written by this build.
    let creation =
        serde_json::from_str(include_str!("../fixtures/scriv_legacy_creation.json")).unwrap();
    let (mut r, scriv, host, original) = restore_pending_contract(Some(creation));
    // The catalog trigger and the separate grant are both pending.
    assert_eq!(r.state().stack.len(), 2);
    let pending = r
        .state()
        .stack
        .iter()
        .map(|entry| entry.ability().unwrap())
        .find(|ability| ability.sub_ability.is_some())
        .unwrap();
    assert!(matches!(pending.effect, Effect::Pump { .. }));
    let gap = pending.sub_ability.as_deref().unwrap();
    assert!(matches!(&gap.effect, Effect::Unimplemented { name, .. } if name == "otherwise"));
    assert!(matches!(
        gap.sub_ability.as_deref().unwrap().effect,
        Effect::LoseLife { .. }
    ));
    finish(&mut r, 18);
    assert_eq!(r.state().objects[&host].power(Reader::Outside), Some(6));
    next_main(&mut r, P0);
    r.advance_to_combat();
    r.declare_attackers(&[(scriv, AttackTarget::Player(P1))])
        .unwrap();
    target(&mut r, scriv, host);
    r.resolve_top();
    let both = attached_contracts(&r, host, 2);
    assert!(both.contains(&original));
    let new = both.into_iter().find(|id| *id != original).unwrap();
    let mut triggers = active_trigger_definitions(r.state(), &r.state().objects[&new]);
    let granted = triggers.next().unwrap();
    assert!(triggers.next().is_none());
    let body = granted.definition.execute.as_ref().unwrap();
    assert!(body.condition.is_some());
    assert!(matches!(*body.effect, Effect::Pump { .. }));
    assert!(matches!(
        *body.else_ability.as_deref().unwrap().effect,
        Effect::LoseLife { .. }
    ));
}

// CR 111.3 + CR 603.3d: each Devil has one targeted death trigger.
fn devil_damage(name: &str, instant: bool, oracle: &str, count: usize) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let spell = s
        .add_spell_to_hand_from_oracle(P0, name, instant, oracle)
        .id();
    let bolt = s
        .add_spell_to_hand_from_oracle(
            P0,
            "Lightning Bolt",
            true,
            "Lightning Bolt deals 3 damage to any target.",
        )
        .id();
    let mut r = s.build();
    if instant {
        r.cast(spell).resolve();
    } else {
        r.cast(spell).target_player(P1).resolve();
    }
    let devils: Vec<_> = r
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| r.state().objects[id].name == "Devil")
        .collect();
    assert_eq!(devils.len(), count);
    let devil = devils[0];
    let before = r.life(P1);
    r.cast(bolt).target_object(devil).commit();
    r.resolve_top();
    if let WaitingFor::OrderTriggers { triggers, .. } = &r.state().waiting_for {
        r.act(GameAction::OrderTriggers {
            order: (0..triggers.len()).collect(),
        })
        .unwrap();
    }
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player: P0, .. }
        ),
        "{:?}",
        r.state().waiting_for
    );
    while matches!(
        r.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ) {
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .unwrap();
    }
    assert!(!r.state().stack.is_empty());
    assert!(r.state().stack.iter().all(|e| e.source_id == devil));
    finish(&mut r, before - 1);
}

#[test]
fn dance_with_devils_death_damage() {
    devil_damage(
        "Dance with Devils",
        true,
        r#"Create two 1/1 red Devil creature tokens. They have "When this token dies, it deals 1 damage to any target.""#,
        2,
    );
}

#[test]
fn make_mischief_death_damage() {
    devil_damage(
        "Make Mischief",
        false,
        r#"Make Mischief deals 1 damage to any target. Create a 1/1 red Devil creature token. It has "When this token dies, it deals 1 damage to any target.""#,
        1,
    );
}

// CR 707.2a + CR 303.4f + CR 109.5: the copy enchants a new host and reads its own controller.
#[test]
fn copy_enchantment_copies_contract_once() {
    let (mut s, scriv, host) = board(P1);
    let other = s
        .add_creature_from_oracle(P1, "Runeclaw Bear", 2, 2, "")
        .id();
    let copy = s
        .add_enchantment_to_hand_from_oracle(
            P1,
            "Copy Enchantment",
            "You may have this enchantment enter as a copy of any enchantment on the battlefield.",
        )
        .id();
    let (mut r, ids) = enchanted(s, scriv, host, 1);
    r.cast(copy).commit();
    r.resolve_top();
    let WaitingFor::ReplacementChoice {
        player: P1,
        candidates,
        ..
    } = &r.state().waiting_for
    else {
        panic!("expected copy replacement, got {:?}", r.state().waiting_for);
    };
    let index = candidates
        .iter()
        .position(|c| c.source_id == copy && c.description != "Decline")
        .unwrap();
    r.act(GameAction::ChooseReplacement { index }).unwrap();
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::CopyTargetChoice { player: P1, source_id, valid_targets, .. }
        if *source_id == copy && valid_targets.contains(&ids[0]))
    );
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(ids[0])),
    })
    .unwrap();
    let WaitingFor::ReturnAsAuraTarget {
        player: P1,
        returned_id,
        legal_targets,
        ..
    } = &r.state().waiting_for
    else {
        panic!(
            "expected enchant creature choice, got {:?}",
            r.state().waiting_for
        );
    };
    assert_eq!(*returned_id, copy);
    assert!(legal_targets.contains(&TargetRef::Object(other)));
    assert!(!legal_targets.contains(&TargetRef::Object(ids[0])));
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(other)),
    })
    .unwrap();
    let aura = &r.state().objects[&copy];
    assert_eq!(aura.controller, P1);
    assert_eq!(aura.attached_to, Some(AttachTarget::Object(other)));
    assert!(aura
        .keywords
        .contains(&Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature()
        ))));
    assert_eq!(active_trigger_definitions(r.state(), aura).count(), 1);
    r.advance_to_combat();
    r.declare_attackers(&[(other, AttackTarget::Player(P0))])
        .unwrap();
    assert_eq!(r.state().stack.len(), 1);
    let entry = &r.state().stack[0];
    assert_eq!(entry.source_id, copy);
    assert_eq!(entry.controller, P1);
    assert!(matches!(
        entry.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    finish(&mut r, 20);
    assert_eq!(r.state().objects[&other].power(Reader::Outside), Some(4));
}
