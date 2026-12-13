//! Shared gameplay witnesses for the export and saved-game readers.

use engine::ai_support::legal_actions_full;
use engine::database::{card_db::CardDatabase, integration_fixture};
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::TargetRef;
use serde_json::{json, Map, Value};

pub fn replacement_export() -> Map<String, Value> {
    let mut records: Map<String, Value> =
        serde_json::from_str(&integration_fixture::json().expect("read printed fixtures"))
            .expect("decode printed fixtures");
    [
        "bruvac the grandiloquent",
        "lightning, army of one",
        "grizzly bears",
        "shock",
        "tome scour",
    ]
    .into_iter()
    .map(|key| (key.to_string(), records.remove(key).expect(key)))
    .collect()
}

pub fn legacy_export(mut records: Map<String, Value>) -> String {
    let bruvac = records["bruvac the grandiloquent"]["replacements"][0]
        .as_object_mut()
        .expect("Bruvac's printed replacement");
    assert!(bruvac.remove("quantity_modification").is_some());
    bruvac.insert(
        "execute".into(),
        json!({
            "kind": "Spell",
            "effect": {
                "type": "Mill",
                "count": {
                    "type": "Multiply",
                    "factor": 2,
                    "inner": {"type": "Ref", "qty": {"type": "EventContextAmount"}}
                },
                "target": {"type": "Controller"},
                "destination": "Graveyard"
            }
        }),
    );
    let stagger = records["lightning, army of one"]["triggers"][0]["execute"]["effect"]
        ["replacement"]
        .as_object_mut()
        .expect("Lightning's printed Stagger replacement");
    assert!(stagger.remove("damage_target_filter").is_some());
    Value::Object(records).to_string()
}

pub struct ReplacementWitnesses {
    lightning: ObjectId,
    p0_library_card: ObjectId,
    tome_scour: ObjectId,
    island: ObjectId,
    shocks: [(ObjectId, ObjectId, ObjectId); 2],
}

impl ReplacementWitnesses {
    pub fn stage(db: &CardDatabase) -> (GameRunner, Self) {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(P0, "Bruvac the Grandiloquent", Zone::Battlefield, db);
        let lightning = scenario.add_real_card(P0, "Lightning, Army of One", Zone::Battlefield, db);
        let tome_scour = scenario.add_real_card(P0, "Tome Scour", Zone::Hand, db);
        let island = scenario.add_basic_land(P0, ManaColor::Blue);
        let p0_library_card = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
        for _ in 0..12 {
            scenario.add_card_to_library_top(P1, "Mill fodder");
        }
        let shocks = [P1, P0].map(|player| {
            let spell = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
            let land = scenario.add_basic_land(P0, ManaColor::Red);
            let target = scenario.add_real_card(player, "Grizzly Bears", Zone::Battlefield, db);
            (spell, land, target)
        });
        (
            scenario.build(),
            Self {
                lightning,
                p0_library_card,
                tome_scour,
                island,
                shocks,
            },
        )
    }

    /// CR 614.6 + CR 701.17a: P1 mills twice the original count in the same event.
    pub fn assert_mill(&self, runner: &mut GameRunner) {
        tap_land(runner, self.island);
        let outcome = runner.cast(self.tome_scour).target_player(P1).resolve();
        assert!(matches!(
            outcome.final_waiting_for(),
            WaitingFor::Priority { .. }
        ));
        outcome.assert_stack_size(0);
        outcome.assert_zone_count(P1, Zone::Graveyard, 10);
        outcome.assert_zone_count(P1, Zone::Library, 2);
        outcome.assert_zone(&[self.p0_library_card], Zone::Library);
        outcome.assert_zone_count(P0, Zone::Library, 1);
        // CR 608.2n: The resolved sorcery is P0's only graveyard card.
        outcome.assert_zone_count(P0, Zone::Graveyard, 1);
        outcome.assert_zone(&[self.tome_scour], Zone::Graveyard);
    }

    /// CR 603.2 + CR 611.2c: Combat damage triggers Stagger, and its continuous
    /// effect doubles damage to the damaged player's permanents.
    pub fn assert_stagger(&self, runner: &mut GameRunner) {
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(self.lightning, AttackTarget::Player(P1))])
            .expect("attack with Lightning");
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
        combat.assert_life_delta(P1, -3);
        combat.assert_stack_size(0);
        runner.advance_to_phase(Phase::PostCombatMain);
        for ((spell, land, target), expected) in self.shocks.into_iter().zip([4, 2]) {
            tap_land(runner, land);
            let outcome = runner.cast(spell).target_object(target).resolve();
            assert!(matches!(
                outcome.final_waiting_for(),
                WaitingFor::Priority { .. }
            ));
            outcome.assert_stack_size(0);
            assert!(outcome.events().iter().any(|event| matches!(
                event,
                GameEvent::DamageDealt { source_id, target: TargetRef::Object(recipient), amount, is_combat: false, .. }
                    if *source_id == spell && *recipient == target && *amount == expected
            )), "expected Shock to deal {expected} damage to {target:?}, got {:?}", outcome.events());
        }
    }
}

fn tap_land(runner: &mut GameRunner, land: ObjectId) {
    let (_, _, actions) = legal_actions_full(runner.state());
    let action = actions[&land]
        .iter()
        .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
        .expect("priority holder can tap the untapped basic land");
    runner.act(action.clone()).expect("tap land for mana");
}
