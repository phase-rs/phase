use engine::game::effects::attach::attach_to;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const REVERIE: &str = "Enchant creature\nWhen this Aura enters, draw a card for each Aura you control that's attached to a creature.\nEnchanted creature gets +1/+1 for each Aura you control that's attached to a creature.";

/// CR 608.2h + CR 611.3a: the draw counts on resolution and the pump updates live.
#[test]
fn sages_reverie_counts_aura_attachments_for_draw_and_live_pump() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["First", "Second", "Third", "Fourth", "Fifth"]);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]); 4],
    );
    let creature = scenario.add_vanilla(P0, 2, 2);
    let recipient = scenario.add_vanilla(P0, 2, 2);
    let land = scenario.add_land(P0, "Forest").id();
    let mut auras = Vec::new();
    for (owner, name, text, host) in [
        (
            P0,
            "Holy Strength",
            "Enchant creature\nEnchanted creature gets +1/+2.",
            creature,
        ),
        (
            P0,
            "Indestructibility",
            "Enchant permanent\nEnchanted permanent has indestructible. (Effects that say \"destroy\" don't destroy that permanent. A creature with indestructible can't be destroyed by damage.)",
            creature,
        ),
        (
            P1,
            "Pacifism",
            "Enchant creature\nEnchanted creature can't attack or block.",
            creature,
        ),
        (
            P0,
            "Wild Growth",
            "Enchant land\nWhenever enchanted land is tapped for mana, its controller adds an additional {G}.",
            land,
        ),
    ] {
        let aura = scenario
            .add_enchantment_from_oracle(owner, name, text)
            .with_subtypes(vec!["Aura"])
            .from_oracle_text_with_keywords(&["enchant"], text)
            .id();
        auras.push((aura, host));
    }
    let reverie = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Sage's Reverie", REVERIE)
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::Cost {
            generic: 3,
            shards: vec![ManaCostShard::White],
        })
        .from_oracle_text_with_keywords(&["enchant"], REVERIE)
        .id();
    let removal = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Disenchant",
            true,
            "Destroy target artifact or enchantment.",
        )
        .with_mana_cost(ManaCost::generic(0))
        .id();

    let mut runner = scenario.build();
    for &(aura, host) in &auras {
        attach_to(runner.state_mut(), aura, host);
    }
    let committed = runner.cast(reverie).target_object(recipient).commit();
    assert_eq!(committed.state().stack.len(), 1);
    runner.pass_both_players();
    assert_eq!(runner.state().objects[&reverie].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&reverie].attached_to,
        Some(AttachTarget::Object(recipient))
    );
    for &(aura, host) in &auras {
        assert_eq!(runner.state().objects[&aura].zone, Zone::Battlefield);
        assert_eq!(
            runner.state().objects[&aura].attached_to,
            Some(AttachTarget::Object(host))
        );
    }
    // Three eligible Auras as the enters trigger waits on the stack.
    assert_eq!(runner.state().stack.len(), 1);
    assert!(matches!(
        runner.state().stack[0].kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    assert_recipient_size(&runner, recipient, 5);

    // Disenchant in response: two eligible Auras remain when the trigger resolves.
    let response = runner.cast(removal).target_object(auras[1].0).commit();
    assert_eq!(response.state().stack.len(), 2);
    runner.resolve_top();
    assert_eq!(runner.state().objects[&auras[1].0].zone, Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1);
    assert_recipient_size(&runner, recipient, 4);
    assert!(runner.state().players[P0.0 as usize].hand.is_empty());

    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().players[P0.0 as usize].hand.len(), 2);
    assert_recipient_size(&runner, recipient, 4);
}

fn assert_recipient_size(runner: &GameRunner, recipient: ObjectId, size: i32) {
    let object = &runner.state().objects[&recipient];
    assert_eq!(
        (
            object.power(Reader::Outside),
            object.toughness(Reader::Outside)
        ),
        (Some(size), Some(size))
    );
}
