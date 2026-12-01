use engine::game::effects::attach::attach_to;
use engine::game::game_object::AttachTarget;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::game_state::WaitingFor;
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
    {
        let outcome = runner.cast(reverie).target_object(recipient).resolve();
        outcome.assert_zone(&[reverie], Zone::Battlefield);
        assert_eq!(
            outcome.state().objects[&reverie].attached_to,
            Some(AttachTarget::Object(recipient))
        );
        for &(aura, host) in &auras {
            outcome.assert_zone(&[aura], Zone::Battlefield);
            assert_eq!(
                outcome.state().objects[&aura].attached_to,
                Some(AttachTarget::Object(host))
            );
        }
        outcome.assert_stack_size(0);
        assert!(matches!(
            outcome.final_waiting_for(),
            WaitingFor::Priority { .. }
        ));
        outcome.assert_hand_drawn(P0, 3);
        outcome.assert_power_toughness(recipient, 5, 5);
    }

    let outcome = runner.cast(removal).target_object(auras[1].0).resolve();
    outcome.assert_zone(&[auras[1].0], Zone::Graveyard);
    outcome.assert_stack_size(0);
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    outcome.assert_power_toughness(recipient, 4, 4);
}
