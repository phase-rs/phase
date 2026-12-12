//! Printed cast triggers and hand-cast permissions with independently scoped type arms.

use crate::support::shared_card_db;
use engine::ai_support::{legal_actions, legal_actions_for_viewer};
use engine::game::coverage::card_face_coverage;
use engine::game::engine::apply;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, CastingVariant, StackEntryKind, WaitingFor};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::CastFrequency;
use engine::types::zones::Zone;
use engine::types::ObjectId;

const P2: PlayerId = PlayerId(2);

#[test]
fn harnesser_triggers_on_otter_and_noncreature_spells() {
    let db = shared_card_db().expect("integration fixture");
    for (name, mana) in [
        ("Elusive Otter", ManaType::Blue),
        ("Sol Ring", ManaType::Colorless),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(P0, "Harnesser of Storms", Zone::Battlefield, db);
        let spell = scenario.add_real_card(P0, name, Zone::Hand, db);
        let top = scenario.add_land_to_library_top(P0, "Island").id();
        scenario.with_mana_pool(P0, vec![ManaUnit::new(mana, ObjectId(0), false, vec![])]);
        let mut runner = scenario.build();

        // CR 601.2i + CR 608.2d: a qualifying cast triggers the ability,
        // and the controller chooses whether to exile the card on resolution.
        let cast = runner.cast(spell);
        let cast = if name == "Elusive Otter" {
            cast.adventure_face(true)
        } else {
            cast
        };
        let outcome = cast.commit().stop_at_optional().resolve();
        assert!(
            matches!(
                outcome.final_waiting_for(),
                WaitingFor::OptionalEffectChoice { player: P0, .. }
            ),
            "{name}: expected Harnesser's exile choice"
        );
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("accept Harnesser's exile choice");
        runner.advance_until_stack_empty();
        assert_eq!(runner.state().objects[&top].zone, Zone::Exile, "{name}");
        assert_eq!(
            runner.state().objects[&spell].zone,
            Zone::Battlefield,
            "{name}: cast the permanent face"
        );
        assert!(runner.state().stack.is_empty(), "{name}");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Harnesser of Storms", Zone::Battlefield, db);
    let solemn = scenario.add_real_card(P0, "Solemn Simulacrum", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); 4],
    );
    let mut runner = scenario.build();
    let committed = runner.cast(solemn).commit();
    assert_eq!(committed.state().stack.len(), 1);
    assert_eq!(committed.state().stack[0].source_id, solemn);
}

#[test]
fn firespitter_damages_each_opponent_on_dragon_and_noncreature_spells() {
    let db = shared_card_db().expect("integration fixture");
    for (name, mana, cost, damage) in [
        ("Dragon Hatchling", ManaType::Red, 2, -1),
        ("Sol Ring", ManaType::Colorless, 1, -1),
        ("Solemn Simulacrum", ManaType::Colorless, 4, 0),
    ] {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(P0, "Firespitter Whelp", Zone::Battlefield, db);
        let spell = scenario.add_real_card(P0, name, Zone::Hand, db);
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(mana, ObjectId(0), false, vec![]); cost],
        );
        let mut runner = scenario.build();

        // CR 601.2i: a qualifying cast triggers the ability.
        // CR 120.3a: the 1 damage it deals when it resolves makes each opponent lose 1 life.
        let outcome = runner.cast(spell).search_none().resolve();
        outcome.assert_life_delta(P0, 0);
        assert_eq!(outcome.life_delta(P1), damage, "{name}, first opponent");
        assert_eq!(outcome.life_delta(P2), damage, "{name}, second opponent");
        outcome.assert_zone(&[spell], Zone::Battlefield);
        assert!(outcome.state().stack.is_empty(), "{name}");
        assert!(
            matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
            "{name}"
        );
    }
}

#[test]
fn each_noncreature_or_subtype_consumer_is_supported() {
    let db = shared_card_db().expect("integration fixture");
    for name in [
        "Harnesser of Storms",
        "Firespitter Whelp",
        "Vision, Spectral Synthezoid",
    ] {
        let face = db.get_face_by_name(name).expect("printed test card");
        let coverage = card_face_coverage(face);
        assert!(coverage.is_supported(), "{name}: {:?}", coverage.gaps);
    }
}

#[test]
fn vision_casts_robot_or_noncreature_for_free_once_per_turn() {
    let db = shared_card_db().expect("integration fixture");
    for name in ["Assaultron Dominator", "Sentry Bot", "Sol Ring"] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let vision =
            scenario.add_real_card(P0, "Vision, Spectral Synthezoid", Zone::Battlefield, db);
        let spell = scenario.add_real_card(P0, name, Zone::Hand, db);
        let second = scenario.add_real_card(P0, "Arcane Signet", Zone::Hand, db);
        let solemn = scenario.add_real_card(P0, "Solemn Simulacrum", Zone::Hand, db);
        let mut runner = scenario.build();
        assert!(runner.state().players[0].mana_pool.is_empty());

        let offer = |actions: &[GameAction], spell| {
            actions.iter().any(|action| {
                matches!(action,
                GameAction::CastSpellForFree { object_id, source_id, .. }
                    if *object_id == spell && *source_id == vision)
            })
        };
        let actions = legal_actions(runner.state());
        assert!(
            offer(&actions, spell),
            "{name}: Vision should offer a free cast"
        );
        assert!(
            offer(&actions, second),
            "Arcane Signet should initially qualify"
        );
        assert!(
            !offer(&actions, solemn),
            "Solemn should fail while the permission is unused"
        );

        let make_action =
            |runner: &engine::game::scenario::GameRunner, object_id| GameAction::CastSpellForFree {
                object_id,
                card_id: runner.state().objects[&object_id].card_id,
                source_id: vision,
                payment_mode: CastPaymentMode::Auto,
            };
        runner
            .act(make_action(&runner, solemn))
            .expect_err("refuse an ineligible creature");
        runner
            .act(make_action(&runner, spell))
            .expect("cast using Vision's permission");

        // CR 118.9a + CR 601.2b: the stack records the alternative cost offered
        // by this source. Vision's text limits the offer to one cast per turn.
        assert_eq!(runner.state().stack.len(), 1, "{name}: expected one spell");
        let entry = &runner.state().stack[0];
        assert_eq!(entry.source_id, spell);
        assert!(matches!(
            &entry.kind,
            StackEntryKind::Spell {
                casting_variant: CastingVariant::HandPermission { source, frequency: CastFrequency::OncePerTurn },
                ..
            } if *source == vision
        ));
        assert!(runner
            .state()
            .hand_cast_free_permissions_used
            .contains(&vision));
        assert!(runner.state().players[0].mana_pool.is_empty());
        runner.advance_until_stack_empty();
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0, .. }
        ));
        assert!(!offer(&legal_actions(runner.state()), second));
        runner
            .act(make_action(&runner, second))
            .expect_err("refuse a second use of Vision's permission");
        assert_eq!(runner.state().objects[&second].zone, Zone::Hand);
    }
}

#[test]
fn vision_cannot_cast_a_flash_robot_on_an_opponents_turn() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Upkeep);
    let vision = scenario.add_real_card(P1, "Vision, Spectral Synthezoid", Zone::Battlefield, db);
    let spell = scenario.add_real_card(P1, "Sentry Bot", Zone::Hand, db);
    let mut runner = scenario.build();
    runner
        .act(GameAction::PassPriority)
        .expect("give Vision's controller priority during the opponent's upkeep");
    assert_eq!(runner.state().active_player, P0);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    assert!(runner.state().hand_cast_free_permissions_used.is_empty());

    // CR 109.5: Vision's permission applies only on its controller's turns.
    let action = GameAction::CastSpellForFree {
        object_id: spell,
        card_id: runner.state().objects[&spell].card_id,
        source_id: vision,
        payment_mode: CastPaymentMode::Auto,
    };
    let offered = legal_actions(runner.state()).iter().any(|candidate| {
        matches!(candidate, GameAction::CastSpellForFree { object_id, source_id, .. }
            if *object_id == spell && *source_id == vision)
    });
    let cast = runner.act(action);
    assert_eq!(
        (offered, cast.is_ok()),
        (false, false),
        "Vision's permission must neither be offered nor accepted on an opponent's turn"
    );
    assert_eq!(runner.state().objects[&spell].zone, Zone::Hand);
    assert!(runner.state().stack.is_empty());
}

#[test]
fn vision_offers_a_free_cast_on_its_controllers_shared_team_turn() {
    let db = shared_card_db().expect("integration fixture");
    for active in [P0, P2] {
        let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let vision =
            scenario.add_real_card(P1, "Vision, Spectral Synthezoid", Zone::Battlefield, db);
        let spell = scenario.add_real_card(P1, "Sentry Bot", Zone::Hand, db);
        let mut runner = scenario.build();
        runner.state_mut().active_player = active;
        runner.state_mut().priority_player = active;
        runner.state_mut().waiting_for = WaitingFor::Priority { player: active };
        if active == P2 {
            runner.act(GameAction::PassPriority).unwrap();
            runner.act(GameAction::PassPriority).unwrap();
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player: P0 }
            ));
        }
        assert!(runner.state().players[1].mana_pool.is_empty());
        assert!(runner.state().hand_cast_free_permissions_used.is_empty());

        // CR 805.4 + CR 805.5a: Both teammates take the turn and may act
        // when their team has priority, with P0 representing P1's team.
        let (actions, _, _) = legal_actions_for_viewer(runner.state(), P1);
        let offered = actions.iter().any(|action| {
            matches!(action, GameAction::CastSpellForFree { object_id, source_id, .. }
                if *object_id == spell && *source_id == vision)
        });
        let action = GameAction::CastSpellForFree {
            object_id: spell,
            card_id: runner.state().objects[&spell].card_id,
            source_id: vision,
            payment_mode: CastPaymentMode::Auto,
        };
        if active == P0 {
            assert!(
                offered,
                "Vision must offer P1 a free cast on P0's active team"
            );
            apply(runner.state_mut(), P1, action).expect("P1 can use Vision on the team's turn");
            assert_eq!(runner.state().stack.len(), 1, "expected one spell");
            let entry = &runner.state().stack[0];
            assert_eq!(entry.source_id, spell);
            assert!(matches!(
                &entry.kind,
                StackEntryKind::Spell {
                    casting_variant: CastingVariant::HandPermission { source, frequency: CastFrequency::OncePerTurn },
                    ..
                } if *source == vision
            ));
            runner.advance_until_stack_empty();
            assert_eq!(runner.state().objects[&spell].zone, Zone::Battlefield);
            assert!(runner.state().stack.is_empty());
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
        } else {
            assert!(
                !offered,
                "Vision must withhold the offer on the opposing team's turn"
            );
            apply(runner.state_mut(), P1, action)
                .expect_err("P1 cannot use Vision on the opposing team's turn");
            assert_eq!(runner.state().objects[&spell].zone, Zone::Hand);
            assert!(runner.state().stack.is_empty());
        }
    }
}
