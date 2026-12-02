use engine::ai_support::legal_actions;
use engine::game::game_object::AttachTarget;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::ability::{AbilityCost, TargetFilter, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::CastPaymentMode;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::zones::Zone;

const LEONIN_BOLA: &str =
    "Equipped creature has \"{T}, Unattach Leonin Bola: Tap target creature.\"\nEquip {1}";

#[test]
fn leonin_bola_granted_ability_on_creature_with_activated_ability() {
    let mut scenario = GameScenario::new();

    // Create target creature for opponent
    let target = scenario.add_creature(P1, "Bear", 2, 2);
    let target_id = target.id();

    // Create host creature with an intrinsic activated ability ({T}: Deal 1 damage to any target)
    let host = scenario.add_creature_from_oracle(
        P0,
        "Prodigal Pyromancer",
        1,
        1,
        "{T}: ~ deals 1 damage to any target.",
    );
    let host_id = host.id();

    // Create Leonin Bola Equipment
    let mut bola = scenario.add_artifact_from_oracle(P0, "Leonin Bola", LEONIN_BOLA);
    bola.with_subtypes(vec!["Equipment"]);
    let bola_id = bola.id();

    let mut runner = scenario.build();

    // Attach Leonin Bola to host
    {
        let bola_obj = runner.state_mut().objects.get_mut(&bola_id).unwrap();
        bola_obj.attached_to = Some(AttachTarget::Object(host_id));
        let host_obj = runner.state_mut().objects.get_mut(&host_id).unwrap();
        host_obj.attachments.push(bola_id);
    }

    // Reapply layers so the static ability on Leonin Bola grants the ability to host
    engine::game::layers::mark_layers_full(runner.state_mut());
    engine::game::layers::flush_layers(runner.state_mut());

    // Host should now have 2 abilities:
    // 0: {T}: ~ deals 1 damage to any target.
    // 1: {T}, Unattach Leonin Bola: Tap target creature.
    let host_obj = runner.state().objects.get(&host_id).unwrap();
    assert_eq!(host_obj.abilities.len(), 2);
    let can_activate =
        engine::game::casting::can_activate_ability_now(runner.state(), P0, host_id, 1);
    assert!(
        can_activate,
        "Leonin Bola's granted ability should be activatable"
    );

    // Get legal actions
    let legal = legal_actions(runner.state());
    let host_activations: Vec<_> = legal
        .iter()
        .filter_map(|action| match action {
            GameAction::ActivateAbility {
                source_id,
                ability_index,
                ..
            } if *source_id == host_id => Some(*ability_index),
            _ => None,
        })
        .collect();

    // Both ability 0 and ability 1 should be legally activatable
    assert!(
        host_activations.contains(&0),
        "host's intrinsic ability 0 should be activatable: {host_activations:?}"
    );
    assert!(
        host_activations.contains(&1),
        "Leonin Bola's granted ability 1 should be activatable: {host_activations:?}"
    );

    // Target creature should initially be untapped
    assert!(!runner.state().objects.get(&target_id).unwrap().tapped);

    // Activate Leonin Bola's granted ability (index 1) targeting opponent's creature
    runner
        .activate(host_id, 1)
        .target_object(target_id)
        .resolve();

    // After activation, cost is paid: host is tapped, Leonin Bola is unattached
    assert!(
        runner.state().objects.get(&host_id).unwrap().tapped,
        "host should be tapped as cost"
    );
    assert!(
        runner
            .state()
            .objects
            .get(&bola_id)
            .unwrap()
            .attached_to
            .is_none(),
        "Leonin Bola should be unattached as cost"
    );
    assert!(
        !runner
            .state()
            .objects
            .get(&host_id)
            .unwrap()
            .attachments
            .contains(&bola_id),
        "host attachments should no longer contain Leonin Bola"
    );

    // Ability resolved: target creature is now tapped!
    assert!(
        runner.state().objects.get(&target_id).unwrap().tapped,
        "target creature should be tapped by resolved ability"
    );
}

#[test]
fn leonin_bola_granted_ability_distinct_controllers() {
    // CR 301.5d + CR 701.3d: P0 controls Leonin Bola, attached to P1's creature.
    // P1 activates the granted ability and unattaches P0's Leonin Bola.
    let mut scenario = GameScenario::new();

    // Target creature for P0
    let target = scenario.add_creature(P0, "Bear", 2, 2);
    let target_id = target.id();

    // Host creature controlled by P1
    let host = scenario.add_creature_from_oracle(
        P1,
        "Prodigal Pyromancer",
        1,
        1,
        "{T}: ~ deals 1 damage to any target.",
    );
    let host_id = host.id();

    // Leonin Bola controlled by P0
    let mut bola = scenario.add_artifact_from_oracle(P0, "Leonin Bola", LEONIN_BOLA);
    bola.with_subtypes(vec!["Equipment"]);
    let bola_id = bola.id();

    let mut runner = scenario.build();

    // Attach P0's Leonin Bola to P1's host
    {
        let bola_obj = runner.state_mut().objects.get_mut(&bola_id).unwrap();
        assert_eq!(bola_obj.controller, P0);
        bola_obj.attached_to = Some(AttachTarget::Object(host_id));
        let host_obj = runner.state_mut().objects.get_mut(&host_id).unwrap();
        assert_eq!(host_obj.controller, P1);
        host_obj.attachments.push(bola_id);
    }

    // Flush layers so P1's host receives the granted ability
    engine::game::layers::mark_layers_full(runner.state_mut());
    engine::game::layers::flush_layers(runner.state_mut());

    // P1's host should have ability 1 activatable by P1
    let can_activate =
        engine::game::casting::can_activate_ability_now(runner.state(), P1, host_id, 1);
    assert!(
        can_activate,
        "P1 should be able to activate Leonin Bola's granted ability on P1's creature"
    );

    // P1 activates granted ability targeting P0's creature (set priority to P1)
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = engine::types::game_state::WaitingFor::Priority { player: P1 };
    runner
        .activate(host_id, 1)
        .target_object(target_id)
        .resolve();

    // After activation, P1's host is tapped, P0's Leonin Bola is unattached but still controlled by P0
    assert!(
        runner.state().objects.get(&host_id).unwrap().tapped,
        "P1's host should be tapped as cost"
    );
    let bola_obj = runner.state().objects.get(&bola_id).unwrap();
    assert!(
        bola_obj.attached_to.is_none(),
        "P0's Leonin Bola should be unattached as cost"
    );
    assert_eq!(
        bola_obj.controller, P0,
        "P0 should still control Leonin Bola after unattachment"
    );

    // Target creature is tapped
    assert!(
        runner.state().objects.get(&target_id).unwrap().tapped,
        "target creature should be tapped by resolved ability"
    );
}

#[test]
fn leonin_bola_granted_ability_distinct_granters() {
    // Two Bolas grant abilities to the same host. Activate the second granter
    // so attachment-to-host eligibility alone cannot select the right Equipment.
    let mut scenario = GameScenario::new();

    let target = scenario.add_creature(P1, "Bear", 2, 2);
    let target_id = target.id();

    let host1 = scenario.add_creature(P0, "Creature 1", 1, 1);
    let host1_id = host1.id();

    let mut bola1 = scenario.add_artifact_from_oracle(P0, "Leonin Bola", LEONIN_BOLA);
    bola1.with_subtypes(vec!["Equipment"]);
    let bola1_id = bola1.id();

    let mut bola2 = scenario.add_artifact_from_oracle(P0, "Leonin Bola", LEONIN_BOLA);
    bola2.with_subtypes(vec!["Equipment"]);
    let bola2_id = bola2.id();

    let mut runner = scenario.build();

    // Attach both Bolas to Host 1
    {
        let b1 = runner.state_mut().objects.get_mut(&bola1_id).unwrap();
        b1.attached_to = Some(AttachTarget::Object(host1_id));
        runner
            .state_mut()
            .objects
            .get_mut(&host1_id)
            .unwrap()
            .attachments
            .push(bola1_id);

        let b2 = runner.state_mut().objects.get_mut(&bola2_id).unwrap();
        b2.attached_to = Some(AttachTarget::Object(host1_id));
        runner
            .state_mut()
            .objects
            .get_mut(&host1_id)
            .unwrap()
            .attachments
            .push(bola2_id);
    }

    engine::game::layers::mark_layers_full(runner.state_mut());
    engine::game::layers::flush_layers(runner.state_mut());

    let abilities = &runner.state().objects[&host1_id].abilities;
    assert_eq!(abilities.len(), 2, "both Bolas must grant an ability");
    let ability_index = abilities
        .iter()
        .position(|ability| match ability.cost.as_ref() {
            Some(AbilityCost::Composite { costs }) => costs.iter().any(|cost| {
                matches!(
                    cost,
                    AbilityCost::Unattach {
                        target: Some(TargetFilter::GrantingObject { bound: Some(granter) })
                    } if granter.object_id == bola2_id
                        && granter.incarnation == runner.state().objects[&bola2_id].incarnation
                )
            }),
            _ => false,
        })
        .expect("Bola 2's granted cost must bind Bola 2");
    assert!(!runner.state().objects[&target_id].tapped);

    runner
        .activate(host1_id, ability_index)
        .target_object(target_id)
        .resolve();

    assert!(
        runner.state().objects[&bola2_id].attached_to.is_none(),
        "Bola 2 should be unattached"
    );
    assert_eq!(
        runner.state().objects[&bola1_id].attached_to,
        Some(AttachTarget::Object(host1_id)),
        "Bola 1 should remain attached to the same host"
    );
    assert!(runner.state().objects[&target_id].tapped);
}

/// Razor Boomerang — verbatim Oracle text (Scryfall).
const RAZOR_BOOMERANG: &str = "Equipped creature has \"{T}, Unattach Razor Boomerang: It deals 1 damage to any target. Return Razor Boomerang to its owner's hand.\"\nEquip {2}";

/// Toralf's Hammer (back face of Toralf, God of Fury) — verbatim Oracle text (Scryfall).
const TORALFS_HAMMER: &str = "Equipped creature has \"{1}{R}, {T}, Unattach Toralf's Hammer: It deals 3 damage to any target. Return Toralf's Hammer to its owner's hand.\"\nEquipped creature gets +3/+0 as long as it's legendary.\nEquip {1}{R}";

/// Builds `equipment` (printed `oracle`) attached to a vanilla host P0 controls and
/// returns `(runner, host, equipment)` with the grant applied.
fn equipped_host(
    mut scenario: GameScenario,
    name: &str,
    oracle: &str,
) -> (engine::game::scenario::GameRunner, ObjectId, ObjectId) {
    let host_id = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut equipment = scenario.add_artifact_from_oracle(P0, name, oracle);
    equipment.with_subtypes(vec!["Equipment"]);
    let equipment_id = equipment.id();
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&equipment_id)
        .unwrap()
        .attached_to = Some(AttachTarget::Object(host_id));
    runner
        .state_mut()
        .objects
        .get_mut(&host_id)
        .unwrap()
        .attachments
        .push(equipment_id);
    engine::game::layers::mark_layers_full(runner.state_mut());
    engine::game::layers::flush_layers(runner.state_mut());
    (runner, host_id, equipment_id)
}

/// The index of the ability `equipment` grants to `host`.
fn granted_index(runner: &engine::game::scenario::GameRunner, host: ObjectId) -> usize {
    runner.state().objects[&host]
        .abilities
        .iter()
        .position(|ability| {
            matches!(
                ability.cost.as_ref(),
                Some(AbilityCost::Composite { costs })
                    if costs.iter().any(|cost| matches!(cost, AbilityCost::Unattach { .. }))
            )
        })
        .expect("reach-guard: the Equipment grants its Unattach ability to the host")
}

/// The non-combat damage events in `events`, as `(source, recipient, amount)`.
fn damage_dealt(events: &[GameEvent]) -> Vec<(ObjectId, TargetRef, u32)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                is_combat: false,
                ..
            } => Some((*source_id, target.clone(), *amount)),
            _ => None,
        })
        .collect()
}

/// CR 120.2b + CR 201.5a + CR 608.2k: Razor Boomerang's granted "It deals 1 damage"
/// is dealt by Razor Boomerang — the Equipment its Unattach cost names — not by the
/// equipped creature that activated the ability; then it returns to its owner's hand.
#[test]
fn razor_boomerang_deals_its_damage_as_the_equipment() {
    let mut scenario = GameScenario::new();
    let target_id = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let (mut runner, host_id, boomerang_id) =
        equipped_host(scenario, "Razor Boomerang", RAZOR_BOOMERANG);
    let index = granted_index(&runner, host_id);

    let outcome = runner
        .activate(host_id, index)
        .target_object(target_id)
        .resolve();

    assert_eq!(
        damage_dealt(outcome.events()),
        vec![(boomerang_id, TargetRef::Object(target_id), 1)],
        "Razor Boomerang, not the equipped creature, deals the 1 damage"
    );
    assert_eq!(outcome.damage_marked(target_id), 1);
    outcome.assert_zone(&[boomerang_id], Zone::Hand);
    assert!(
        !runner.state().objects[&host_id]
            .attachments
            .contains(&boomerang_id),
        "the host no longer lists the unattached Equipment"
    );
    assert!(runner.state().objects[&host_id].tapped, "{{T}} was paid");
}

/// CR 120.2b + CR 201.5a + CR 608.2k: Toralf's Hammer deals its 3 damage itself; the
/// equipped creature only activates the ability.
#[test]
fn toralfs_hammer_deals_its_damage_as_the_equipment() {
    let mut scenario = GameScenario::new();
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]),
        ],
    );
    let (mut runner, host_id, hammer_id) =
        equipped_host(scenario, "Toralf's Hammer", TORALFS_HAMMER);
    let index = granted_index(&runner, host_id);

    let outcome = runner.activate(host_id, index).target_player(P1).resolve();

    assert_eq!(
        damage_dealt(outcome.events()),
        vec![(hammer_id, TargetRef::Player(P1), 3)],
        "Toralf's Hammer, not the equipped creature, deals the 3 damage"
    );
    outcome.assert_life_delta(P1, -3);
    outcome.assert_zone(&[hammer_id], Zone::Hand);
    assert!(!runner.state().objects[&host_id]
        .attachments
        .contains(&hammer_id));
}

/// CR 608.2h + CR 113.7a: Razor Boomerang destroyed in response still deals the damage,
/// as it last existed on the battlefield, and is not returned from the graveyard (the
/// printed ruling: "Razor Boomerang will still deal damage to the targeted creature").
#[test]
fn razor_boomerang_removed_in_response_still_deals_its_damage() {
    let mut scenario = GameScenario::new();
    let target_id = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let (mut runner, host_id, boomerang_id) =
        equipped_host(scenario, "Razor Boomerang", RAZOR_BOOMERANG);
    let index = granted_index(&runner, host_id);

    runner
        .act(GameAction::ActivateAbility {
            source_id: host_id,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the granted ability activates");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target_id)),
        })
        .expect("the creature is a legal target");
    assert_eq!(runner.state().stack.len(), 1, "the ability is on the stack");
    engine::game::zones::move_to_zone(
        runner.state_mut(),
        boomerang_id,
        Zone::Graveyard,
        &mut Vec::new(),
    );

    let before = runner.state().objects[&target_id].damage_marked;
    let mut events = Vec::new();
    for _ in 0..8 {
        if runner.state().stack.is_empty() {
            break;
        }
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("passing priority resolves the ability")
                .events,
        );
    }
    assert!(runner.state().stack.is_empty(), "the ability resolved");
    assert_eq!(
        damage_dealt(&events),
        vec![(boomerang_id, TargetRef::Object(target_id), 1)],
        "the departed Equipment still deals the damage"
    );
    assert_eq!(runner.state().objects[&target_id].damage_marked, before + 1);
    assert_eq!(
        runner.state().objects[&boomerang_id].zone,
        Zone::Graveyard,
        "a Razor Boomerang that left the battlefield is not returned"
    );
}
