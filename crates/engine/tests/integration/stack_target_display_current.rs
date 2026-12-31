//! CR 400.7 + CR 608.2b: `StackTargetDisplay.current` through production
//! casts and activations. Blinking a held target makes its slot stale;
//! explicitly retargeting the spell to the returned object makes it current
//! again. Stale and current activations don't share a display group.

use engine::game::derived_views::{derive_views, ClientGameStateRef};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::stack::stack_display_groups;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const UNSUMMON: &str = "Return target creature to its owner's hand.";
const FLICKER: &str = "Exile two target artifacts, creatures, and/or lands you control, then return those cards to the battlefield under your control.";

fn free_spell(s: &mut GameScenario, p: PlayerId, name: &str, text: &str) -> ObjectId {
    s.add_spell_to_hand_from_oracle(p, name, true, text)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn ephemerate(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    let db = crate::support::shared_card_db().expect("committed printed-card fixture");
    s.add_real_card(player, "Ephemerate", Zone::Hand, db)
}

fn white_mana() -> ManaUnit {
    ManaUnit::new(ManaType::White, ObjectId(0), false, vec![])
}

fn priority(r: &mut GameRunner, player: PlayerId) {
    for _ in 0..8 {
        if matches!(r.state().waiting_for, WaitingFor::Priority { player: p } if p == player) {
            return;
        }
        r.act(GameAction::PassPriority).expect("pass priority");
    }
    panic!("priority never reached {player:?}");
}

fn resolve_one(r: &mut GameRunner, source: ObjectId) {
    for _ in 0..32 {
        if !r.state().stack.iter().any(|e| e.source_id == source) {
            return;
        }
        r.act(GameAction::PassPriority).expect("resolve");
    }
    panic!("resolution loop");
}

/// The stack row's target slots as the viewer receives them on the client wire.
fn wire_targets(r: &GameRunner, viewer: PlayerId, entry: ObjectId) -> serde_json::Value {
    let wire = serde_json::to_value(ClientGameStateRef::wrap(r.state(), Some(viewer)))
        .expect("client snapshot serializes");
    wire["derived"]["stack_entry_details"][entry.0.to_string()]["targets"].clone()
}

#[test]
fn held_spell_target_omits_current_before_a_blink_and_emits_false_after() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let a = s.add_creature(P1, "Legacy Target A", 2, 7).id();
    let land = s.add_land_from_oracle(P1, "Blink Land", "").id();
    let spell = free_spell(&mut s, P0, "Unsummon", UNSUMMON);
    let flicker = free_spell(&mut s, P1, "Ghostly Flicker", FLICKER);
    let mut r = s.build();

    r.cast(spell).target_object(a).commit();
    let spell_entry = r
        .state()
        .stack
        .iter()
        .find(|e| e.source_id == spell)
        .map(|e| e.id)
        .expect("reach: the original spell is on the stack");
    let original_incarnation = r.state().objects[&a].incarnation;

    let before = derive_views(r.state(), Some(P0));
    let before_slot = &before.stack_entry_details[&spell_entry].targets[0];
    assert_eq!(before_slot.target, TargetRef::Object(a));
    assert_eq!(before_slot.label, "Legacy Target A");
    assert!(before_slot.current, "the announced creature is live");
    let before_wire = wire_targets(&r, P0, spell_entry);
    assert_eq!(before_wire[0]["label"], "Legacy Target A");
    assert!(
        before_wire[0].get("current").is_none(),
        "before the blink the held row omits `current`, got {}",
        before_wire[0]
    );

    priority(&mut r, P1);
    r.cast(flicker).target_objects(&[a, land]).commit();
    resolve_one(&mut r, flicker);

    assert_ne!(
        r.state().objects[&a].incarnation,
        original_incarnation,
        "reach: the production blink returned a new object"
    );
    assert_eq!(
        r.state().objects[&a].zone,
        Zone::Battlefield,
        "the returned creature is back on the battlefield"
    );
    assert!(
        r.state().stack.iter().any(|e| e.id == spell_entry),
        "the original spell is still on the stack"
    );

    let after = derive_views(r.state(), Some(P0));
    let after_slot = &after.stack_entry_details[&spell_entry].targets[0];
    assert_eq!(after_slot.target, TargetRef::Object(a));
    assert_eq!(after_slot.label, "Legacy Target A");
    assert!(
        !after_slot.current,
        "the announced incarnation is stale after the blink"
    );
    let after_wire = wire_targets(&r, P0, spell_entry);
    assert_eq!(after_wire[0]["label"], "Legacy Target A");
    assert_eq!(
        after_wire[0]["current"],
        serde_json::json!(false),
        "after the blink the held row emits `current: false`"
    );
    let opponent_wire = wire_targets(&r, P1, spell_entry);
    assert_eq!(
        opponent_wire[0].get("current"),
        after_wire[0].get("current"),
        "the opponent sees the same currency on the public stack row"
    );
}

fn blink_bears(r: &mut GameRunner, blink: ObjectId, bears: ObjectId) {
    let original = r.state().objects[&bears].incarnation;
    r.cast(blink).target_object(bears).commit();
    resolve_one(r, blink);
    let returned = &r.state().objects[&bears];
    assert_eq!(returned.zone, Zone::Battlefield);
    assert_ne!(
        returned.incarnation, original,
        "the Bears must be a new object"
    );
}

fn assert_bears_target(r: &GameRunner, entry: ObjectId, bears: ObjectId, current: bool) {
    let views = derive_views(r.state(), Some(P0));
    let [slot] = views.stack_entry_details[&entry].targets.as_slice() else {
        panic!("expected one target on stack entry {entry:?}");
    };
    assert_eq!(slot.target, TargetRef::Object(bears));
    assert_eq!(slot.current, current, "target currency for entry {entry:?}");

    let wire = wire_targets(r, P0, entry);
    assert_eq!(wire[0]["label"], "Grizzly Bears");
    let expected_wire = (!current).then_some(serde_json::Value::Bool(false));
    assert_eq!(wire[0].get("current"), expected_wire.as_ref());
}

#[test]
fn redirect_makes_the_returned_creature_current_again() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let bears = s.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let bolt = free_spell(
        &mut s,
        P0,
        "Lightning Bolt",
        "Lightning Bolt deals 3 damage to any target.",
    );
    let blink = ephemerate(&mut s, P1);
    s.with_mana_pool(P1, vec![white_mana()]);
    // Redirect can choose a new target even when Bolt's old target is illegal.
    let redirect = free_spell(
        &mut s,
        P0,
        "Redirect",
        "You may choose new targets for target spell.",
    );
    let mut r = s.build();

    r.cast(bolt).target_object(bears).commit();
    let bolt_entry = r.state().stack.back().expect("Bolt on the stack").id;
    assert_bears_target(&r, bolt_entry, bears, true);

    priority(&mut r, P1);
    blink_bears(&mut r, blink, bears);
    // Reverting the stale-target projection fails this direct and wire check.
    assert_bears_target(&r, bolt_entry, bears, false);

    priority(&mut r, P0);
    r.cast(redirect).target_object(bolt_entry).commit();
    for _ in 0..8 {
        let action = match &r.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::RetargetChoice { .. } => break,
            other => panic!("unexpected Redirect prompt: {other:?}"),
        };
        r.act(action)
            .expect("advance Redirect to its target choice");
    }
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::RetargetChoice { .. }
    ));
    r.act(GameAction::RetargetSpell {
        new_targets: vec![Some(TargetRef::Object(bears))],
    })
    .expect("Redirect can choose the returned Bears");

    // Keeping the old announcement pin would fail this check even though the
    // object ID has not changed.
    assert_bears_target(&r, bolt_entry, bears, true);
}

#[test]
fn equip_target_goes_stale_when_its_creature_returns() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let bears = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    s.add_creature(P0, "Llanowar Elves", 1, 1);
    let blade = s
        .add_artifact_from_oracle(
            P0,
            "Bonesplitter",
            "Equipped creature gets +2/+0.\nEquip {1}",
        )
        .with_subtypes(vec!["Equipment"])
        .id();
    let blink = ephemerate(&mut s, P0);
    s.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            white_mana(),
        ],
    );
    let mut r = s.build();

    let equip = GameAction::Equip {
        equipment_id: blade,
        target_id: bears,
    };
    r.act(equip.clone()).expect("announce Bonesplitter's equip");
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::EquipTarget { .. }
    ));
    r.act(equip).expect("choose the Bears for equip");
    let entry = r.state().stack.back().expect("equip on the stack");
    assert!(matches!(entry.kind, StackEntryKind::KeywordAction { .. }));
    let equip_entry = entry.id;
    assert_bears_target(&r, equip_entry, bears, true);

    priority(&mut r, P0);
    blink_bears(&mut r, blink, bears);
    // Reading Equip's target without its announcement pin fails the stale row
    // check, as does a wire projection that omits false.
    assert_bears_target(&r, equip_entry, bears, false);
}

fn bombard(r: &mut GameRunner, source: ObjectId, bears: ObjectId, fodder: ObjectId) -> ObjectId {
    priority(r, P0);
    r.act(GameAction::ActivateAbility {
        source_id: source,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("announce Goblin Bombardment's activation");
    r.act(GameAction::SelectTargets {
        targets: vec![TargetRef::Object(bears)],
    })
    .expect("aim the activation at the Bears");
    r.act(GameAction::SelectCards {
        cards: vec![fodder],
    })
    .expect("sacrifice a creature to pay for the activation");

    let entry = r.state().stack.back().expect("activation on the stack");
    assert_eq!(entry.source_id, source);
    assert!(matches!(
        entry.kind,
        StackEntryKind::ActivatedAbility { .. }
    ));
    entry.id
}

#[test]
fn stale_activation_does_not_group_with_two_current_activations_at_the_same_id() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let bears = s.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let fodder =
        ["Fodder A", "Fodder B", "Fodder C"].map(|name| s.add_creature(P0, name, 1, 1).id());
    let bombardment = s
        .add_enchantment_from_oracle(
            P0,
            "Goblin Bombardment",
            "Sacrifice a creature: This enchantment deals 1 damage to any target.",
        )
        .id();
    let blink = ephemerate(&mut s, P1);
    s.with_mana_pool(P1, vec![white_mana()]);
    let mut r = s.build();

    let stale = bombard(&mut r, bombardment, bears, fodder[0]);
    priority(&mut r, P1);
    blink_bears(&mut r, blink, bears);
    let first = bombard(&mut r, bombardment, bears, fodder[1]);
    let second = bombard(&mut r, bombardment, bears, fodder[2]);

    // Without currency in the group key, all three adjacent activations have
    // the same signature and this assertion sees one group instead of two.
    let groups = stack_display_groups(r.state());
    let [old, new] = groups.as_slice() else {
        panic!("expected separate groups for stale and current targets, got {groups:?}");
    };
    assert_eq!(old.member_ids, [stale]);
    assert_eq!(old.count, 1);
    assert_eq!(new.member_ids, [first, second]);
    assert_eq!(new.count, 2);

    let expected_groups = serde_json::json!([
        { "representative": stale, "count": 1, "member_ids": [stale] },
        { "representative": first, "count": 2, "member_ids": [first, second] },
    ]);
    for viewer in [P0, P1] {
        let wire = serde_json::to_value(ClientGameStateRef::wrap(r.state(), Some(viewer)))
            .expect("client snapshot serializes");
        let derived = &wire["derived"];
        assert_eq!(
            derived["stack_display_groups"], expected_groups,
            "stack display groups for {viewer:?}"
        );

        for (entry, expected_current) in [
            (stale, Some(serde_json::Value::Bool(false))),
            (first, None),
            (second, None),
        ] {
            let targets = &derived["stack_entry_details"][entry.0.to_string()]["targets"];
            let Some([serde_json::Value::Object(slot)]) = targets.as_array().map(Vec::as_slice)
            else {
                panic!("expected one target on entry {entry:?} for {viewer:?}, got {targets}");
            };
            assert_eq!(
                slot.get("current"),
                expected_current.as_ref(),
                "target currency on entry {entry:?} for {viewer:?}"
            );
        }
    }
}
