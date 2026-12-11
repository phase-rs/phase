use crate::support::shared_card_db;
use engine::ai_support::legal_actions_full;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    DamageTargetFilter, DamageTargetPlayerScope, SourceExclusion, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

fn tap_lands(runner: &mut GameRunner, lands: &[ObjectId]) {
    for land in lands {
        let (_, _, actions) = legal_actions_full(runner.state());
        let tap = actions[land]
            .iter()
            .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
            .expect("priority holder can tap the untapped basic land");
        runner.act(tap.clone()).expect("tap land for mana");
    }
}

fn shock(
    runner: &mut GameRunner,
    spell: ObjectId,
    mountain: ObjectId,
    recipient: TargetRef,
    expected: u32,
) {
    tap_lands(runner, &[mountain]);
    let cast = runner.cast(spell);
    let outcome = match recipient {
        TargetRef::Player(player) => cast.target_player(player).resolve(),
        TargetRef::Object(object) => cast.target_object(object).resolve(),
    };
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    outcome.assert_stack_size(0);
    assert!(
        outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::DamageDealt { source_id, target, amount, is_combat: false, .. }
                if *source_id == spell && *target == recipient && *amount == expected
        )),
        "expected {expected} damage to {recipient:?}, got {:?}",
        outcome.events()
    );
}

/// CR 611.2a + CR 611.2c: Stagger lasts until Lightning's controller's next
/// turn and covers permanents the damaged player controls when damage is dealt.
#[test]
fn stagger_binds_the_combat_recipient_and_checks_live_control_until_next_turn() {
    let db = shared_card_db().expect("printed card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let lightning = scenario.add_real_card(P0, "Lightning, Army of One", Zone::Battlefield, db);
    let bears = [P0, P1, P0]
        .map(|player| scenario.add_real_card(player, "Grizzly Bears", Zone::Battlefield, db));
    let [own_bear, opposing_bear, stolen_bear] = bears;
    let [player_shock, opposing_shock, own_shock, stolen_shock, after_expiry] =
        [P0, P0, P0, P1, P0].map(|player| scenario.add_real_card(player, "Shock", Zone::Hand, db));
    let control_magic = scenario.add_real_card(P1, "Control Magic", Zone::Hand, db);
    let mountains = [P0, P0, P0, P1].map(|player| scenario.add_basic_land(player, ManaColor::Red));
    let islands = [(); 4].map(|()| scenario.add_basic_land(P1, ManaColor::Blue));
    for player in [P0, P1] {
        scenario.add_card_to_library_top(player, "Draw Fodder");
    }

    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(lightning, AttackTarget::Player(P1))])
        .unwrap();
    for _ in 0..10 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("advance to blockers");
    }
    runner.declare_blockers(&[]).expect("decline blocks");
    let combat = runner.combat_damage();
    assert!(combat.events().iter().any(|event| matches!(
        event,
        GameEvent::DamageDealt { source_id, target: TargetRef::Player(P1), is_combat: true, .. }
            if *source_id == lightning
    )));
    combat.assert_stack_size(0);

    let [installed] = runner.state().pending_damage_replacements.as_slice() else {
        panic!("Stagger should install exactly one replacement");
    };
    assert_eq!(
        installed.damage_target_filter,
        Some(DamageTargetFilter::PlayerOrPermanentsControlledBy {
            player: DamageTargetPlayerScope::Specific(P1),
            permanent_type: None,
            source_scope: SourceExclusion::Include,
        })
    );

    runner.advance_to_phase(Phase::PostCombatMain);
    shock(
        &mut runner,
        player_shock,
        mountains[0],
        TargetRef::Player(P1),
        4,
    );
    shock(
        &mut runner,
        opposing_shock,
        mountains[1],
        TargetRef::Object(opposing_bear),
        4,
    );
    shock(
        &mut runner,
        own_shock,
        mountains[2],
        TargetRef::Object(own_bear),
        2,
    );

    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().objects[&stolen_bear].controller, P0);
    tap_lands(&mut runner, &islands);
    runner
        .cast(control_magic)
        .target_object(stolen_bear)
        .resolve()
        .assert_controls(P1, stolen_bear);
    shock(
        &mut runner,
        stolen_shock,
        mountains[3],
        TargetRef::Object(stolen_bear),
        4,
    );

    for _ in 0..32 {
        if runner.state().active_player == P0 && runner.state().phase == Phase::Upkeep {
            break;
        }
        let waiting = runner.state().waiting_for.clone();
        if let WaitingFor::DeclareAttackers { player: P1, .. } = waiting {
            runner.declare_attackers(&[]).expect("P1 declines attacks");
        } else {
            assert!(
                matches!(waiting, WaitingFor::Priority { .. }),
                "unexpected decision before P0's upkeep: {waiting:?}"
            );
            runner
                .act(GameAction::PassPriority)
                .expect("advance toward P0's upkeep");
        }
    }
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert!(runner.state().pending_damage_replacements.is_empty());
    shock(
        &mut runner,
        after_expiry,
        mountains[0],
        TargetRef::Player(P1),
        2,
    );
}
