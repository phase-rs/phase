use engine::game::ability_utils::declared_targets_in_chain;
use engine::game::casting::{can_cast_object_now, legal_target_slots_for_castable_spell};
use engine::game::combat::AttackTarget;
use engine::game::scenario::{CastOutcome, GameScenario, P0, P1};
use engine::game::EngineError;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const SONAR_STRIKE: &str = "Sonar Strike deals 4 damage to target attacking, blocking, or tapped creature. You gain 3 life if you control a Bat.";

fn setup() -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P0, ManaColor::White);
    scenario.add_basic_land(P0, ManaColor::White);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Sonar Strike", true, SONAR_STRIKE)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}"))
        .id();
    let creature = scenario.add_vanilla(P1, 2, 6);
    (scenario, spell, creature)
}

fn tap(state: &mut GameState, ids: &[ObjectId]) {
    for id in ids {
        state.objects.get_mut(id).unwrap().tapped = true;
    }
}

// CR 115.1a + CR 601.2c: one mandatory choice from the union, with no duplicates.
fn assert_targets(state: &GameState, spell: ObjectId, expected: &[ObjectId]) {
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(can_cast_object_now(state, P0, spell));
    let slots = legal_target_slots_for_castable_spell(state, spell);
    let [slot] = slots.as_slice() else {
        panic!("expected one target slot, got {slots:?}");
    };
    assert!(!slot.optional);
    assert_eq!(slot.chooser.unwrap_or(P0), P0);
    assert_eq!(slot.legal_targets.len(), expected.len());
    for &id in expected {
        assert!(
            slot.legal_targets.contains(&TargetRef::Object(id)),
            "{slot:?}"
        );
    }
}

// CR 601.2c + CR 117.3c: the caster has chosen one object and regained priority.
fn assert_committed(state: &GameState, spell: ObjectId, target: ObjectId) {
    assert_eq!(state.stack.len(), 1);
    let entry = &state.stack[0];
    assert_eq!(entry.source_id, spell);
    assert_eq!(entry.controller, P0);
    assert_eq!(
        declared_targets_in_chain(entry.ability().expect("Sonar Strike")),
        [TargetRef::Object(target)]
    );
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

fn assert_result(out: &CastOutcome, spell: ObjectId, target: ObjectId, damage: u32, life: i32) {
    // CR 608.2n / CR 608.2b: the instant goes to the graveyard in either case.
    out.assert_zone(&[spell], Zone::Graveyard);
    out.assert_zone(&[target], Zone::Battlefield);
    assert!(out.state().stack.is_empty());
    // CR 117.3b: the active player receives priority after resolution.
    assert!(matches!(
        out.final_waiting_for(),
        WaitingFor::Priority { player: P0 }
    ));
    // CR 120.2b + CR 120.3e: spell damage is marked on the surviving creature.
    assert_eq!(out.damage_marked(target), damage);
    // CR 109.5 + CR 119.3: only the spell's controller can gain life.
    out.assert_life_delta(P0, life);
    out.assert_life_delta(P1, 0);
}

#[test]
fn requires_a_legal_creature_even_with_a_bat_and_a_tapped_land() {
    let (mut scenario, spell, creature) = setup();
    scenario
        .add_creature(P0, "Bat", 1, 5)
        .with_subtypes(vec!["Bat"]);
    let land = scenario.add_basic_land(P1, ManaColor::Blue);
    let mut runner = scenario.build();
    tap(runner.state_mut(), &[land]);

    // CR 601.2c + CR 601.2e: no legal choice, even though the rider would apply.
    assert!(!can_cast_object_now(runner.state(), P0, spell));
    let result = runner.act(GameAction::CastSpell {
        object_id: spell,
        card_id: runner.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    });
    assert!(
        matches!(&result, Err(EngineError::ActionNotAllowed(reason))
        if reason == "No legal targets available"),
        "{result:?}"
    );
    // CR 734.1 + CR 734.2: the spell stays in hand and the caster keeps priority.
    assert_eq!(runner.state().objects[&spell].zone, Zone::Hand);
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().pending_cast.is_none());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));

    // CR 110.5: a tapped creature qualifies outside combat.
    tap(runner.state_mut(), &[creature]);
    assert_targets(runner.state(), spell, &[creature]);
    let out = runner.cast(spell).target_object(creature).resolve();
    assert_result(&out, spell, creature, 4, 3);
}

#[test]
fn attacking_blocking_and_tapped_creatures_share_one_slot() {
    let (mut scenario, spell, tapped) = setup();
    let vigilant = scenario.add_creature(P0, "Vigilant", 2, 6).vigilance().id();
    let attacker = scenario.add_vanilla(P0, 2, 6);
    let blocker = scenario.add_vanilla(P1, 2, 6);
    let idle = scenario.add_vanilla(P1, 2, 6);
    let land = scenario.add_basic_land(P1, ManaColor::Blue);
    let mut runner = scenario.build();
    tap(runner.state_mut(), &[tapped, land]);
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (vigilant, AttackTarget::Player(P1)),
            (attacker, AttackTarget::Player(P1)),
        ])
        .unwrap();
    // CR 508.2 + CR 117.4 + CR 509.1: both players pass after attacks, then P1 declares blockers.
    runner.pass_both_players();
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::DeclareBlockers { player: P1, valid_blocker_ids, .. }
            if valid_blocker_ids.contains(&blocker)
    ));
    runner.declare_blockers(&[(blocker, vigilant)]).unwrap();

    // CR 508.1k + CR 509.1g + CR 509.1h: a blocked attacker is still attacking.
    let state = runner.state();
    let combat = state.combat.as_ref().unwrap();
    assert_eq!(combat.attackers.len(), 2);
    assert!(combat
        .attackers
        .iter()
        .any(|a| a.object_id == vigilant && a.blocked));
    assert!(combat.attackers.iter().any(|a| a.object_id == attacker));
    assert_eq!(combat.blocker_to_attacker[&blocker], [vigilant]);
    // CR 508.1f + CR 702.20b + CR 506.4b: tapping is independent of combat role.
    for id in [vigilant, blocker, idle] {
        assert!(!state.objects[&id].tapped);
    }
    for id in [attacker, tapped, land] {
        assert!(state.objects[&id].tapped);
    }
    // CR 509.2: P0 can cast the instant after blockers have been declared.
    assert_targets(state, spell, &[vigilant, attacker, blocker, tapped]);
    let out = runner.cast(spell).target_object(blocker).resolve();
    assert_result(&out, spell, blocker, 4, 0);
    out.assert_zone(&[vigilant, attacker, tapped, idle], Zone::Battlefield);
    for other in [vigilant, attacker, tapped, idle] {
        assert_eq!(out.damage_marked(other), 0);
    }
}

#[test]
fn counts_bats_controlled_at_resolution_regardless_of_owner() {
    for bounce in [false, true] {
        let (mut scenario, spell, creature) = setup();
        // CR 110.2 + CR 205.3m: P1 owns both Bats, P0 controls only one.
        let bat = scenario
            .add_creature(P1, "Borrowed", 1, 5)
            .with_subtypes(vec!["Bat"])
            .controlled_by(P0)
            .id();
        let other = scenario
            .add_creature(P1, "Other", 1, 5)
            .with_subtypes(vec!["Bat"])
            .id();
        let unsummon = scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "Unsummon",
                true,
                "Return target creature to its owner's hand.",
            )
            .with_mana_cost(parse_mtgjson_mana_cost("{U}"))
            .id();
        // Keep blue available even if an Island pays the generic cost.
        scenario.add_basic_land(P0, ManaColor::Blue);
        scenario.add_basic_land(P0, ManaColor::Blue);
        let mut runner = scenario.build();
        tap(runner.state_mut(), &[creature]);
        let mut committed = runner.cast(spell).target_object(creature).commit();
        assert_committed(committed.state(), spell, creature);
        assert_eq!(committed.state().objects[&bat].controller, P0);
        if bounce {
            // CR 405.2 + CR 117.4: the response resolves first.
            committed.cast(unsummon).target_object(bat).commit();
            assert_eq!(committed.state().stack.len(), 2);
            assert_eq!(committed.state().stack[1].source_id, unsummon);
        }
        let out = committed.resolve();
        out.assert_zone(&[other], Zone::Battlefield);
        out.assert_controls(P1, other);
        if bounce {
            // CR 400.3: Unsummon sends the Bat to its owner's hand.
            out.assert_zone(&[unsummon], Zone::Graveyard);
            out.assert_zone(&[bat], Zone::Hand);
            assert!(out.state().players[1].hand.contains(&bat));
        } else {
            out.assert_zone(&[bat], Zone::Battlefield);
            out.assert_controls(P0, bat);
        }
        // CR 608.2c + CR 608.2h: only life gain depends on the current Bat count.
        assert_result(&out, spell, creature, 4, if bounce { 0 } else { 3 });
    }
}

#[test]
fn losing_the_chosen_target_stops_damage_and_life_gain() {
    for untap in [false, true] {
        let (mut scenario, spell, first) = setup();
        let second = scenario.add_vanilla(P1, 2, 6);
        let bat = scenario
            .add_creature(P0, "Bat", 1, 5)
            .with_subtypes(vec!["Bat"])
            .id();
        let mut runner = scenario.build();
        tap(runner.state_mut(), &[first, second]);
        assert_targets(runner.state(), spell, &[first, second]);
        let mut committed = runner.cast(spell).target_object(first).commit();
        assert_committed(committed.state(), spell, first);
        assert!(committed.state().objects[&first].tapped);
        if untap {
            committed
                .state_mut()
                .objects
                .get_mut(&first)
                .unwrap()
                .tapped = false;
        }
        // CR 608.2b: if the sole announced target is illegal, neither instruction
        // happens, even with another eligible creature and a Bat still in play.
        let out = committed.resolve();
        out.assert_zone(&[bat, second], Zone::Battlefield);
        out.assert_controls(P0, bat);
        out.assert_tapped(first, !untap);
        out.assert_tapped(second, true);
        assert_eq!(out.damage_marked(second), 0);
        let (damage, life) = if untap { (0, 0) } else { (4, 3) };
        assert_result(&out, spell, first, damage, life);
    }
}
