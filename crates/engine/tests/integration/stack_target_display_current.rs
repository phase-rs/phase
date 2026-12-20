//! CR 400.7 + CR 608.2b: `StackTargetDisplay.current` through production
//! casting and targeting. A held Unsummon row omits `current` on the client
//! wire before Ghostly Flicker blinks its creature and emits `current: false`
//! afterwards, while the spell is still on the stack and the returned creature
//! is on the battlefield.

use engine::game::derived_views::{derive_views, ClientGameStateRef};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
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
fn wire_targets(r: &GameRunner, viewer: PlayerId, spell: ObjectId) -> serde_json::Value {
    let wire = serde_json::to_value(ClientGameStateRef::wrap(r.state(), Some(viewer)))
        .expect("client snapshot serializes");
    wire["derived"]["stack_entry_details"][spell.0.to_string()]["targets"].clone()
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
}
