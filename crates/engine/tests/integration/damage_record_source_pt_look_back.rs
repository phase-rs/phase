//! CR 608.2i: a look-back at damage dealt this turn reads the source's
//! characteristics as they were when it dealt the damage, through the
//! `DamageRecord` snapshot, even after the source has left the battlefield.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::{DamageRecord, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const ESTINIEN: &str = "Whenever you cast a noncreature spell, put a +1/+1 counter on Estinien Varlineau. It gains flying until end of turn.\nAt the beginning of your second main phase, you draw X cards and lose X life, where X is the number of your opponents who were dealt combat damage by Estinien Varlineau or a Dragon this turn.";
const SHIVAN_DRAGON: &str = "Flying\n{R}: This creature gets +1/+0 until end of turn.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";

/// Estinien on P0's battlefield plus one attacker built by `attacker`.
fn scenario_with(attacker: impl FnOnce(&mut GameScenario) -> ObjectId) -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(P0, "Estinien Varlineau", 3, 3, ESTINIEN)
        .with_subtypes(vec!["Elf", "Warrior"]);
    let attacker = attacker(&mut scenario);
    scenario.with_library_top(P0, &["Forest", "Island", "Swamp"]);
    scenario.with_library_top(P1, &["Forest", "Island", "Swamp"]);
    (scenario, attacker)
}

fn add_mana(runner: &mut GameRunner, color: ManaType) {
    runner
        .state_mut()
        .add_mana_to_pool(P0, ManaUnit::new(color, ObjectId(0), false, vec![]));
}

/// Attack P1 with `attacker` alone, no blocks, and stop at P0's priority in the
/// second main phase with Estinien's trigger on the stack.
fn attack_into_second_main(runner: &mut GameRunner, attacker: ObjectId) {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, engine::game::combat::AttackTarget::Player(P1))])
        .expect("attack is legal");
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blocks");
            }
            WaitingFor::Priority { .. } if runner.state().phase == Phase::PostCombatMain => {
                assert!(
                    !runner.state().stack.is_empty(),
                    "reach guard: Estinien's second-main trigger is on the stack"
                );
                return;
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("unexpected window: {other:?}"),
        }
    }
    panic!("did not reach the second main phase");
}

fn combat_records_from(runner: &GameRunner, source: ObjectId) -> Vec<DamageRecord> {
    runner
        .state()
        .damage_dealt_this_turn
        .iter()
        .filter(|record| record.is_combat && record.source_id == source)
        .cloned()
        .collect()
}

fn library_len(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("player exists")
        .library
        .len()
}

#[test]
fn estinien_counts_a_bounced_dragon_from_its_damage_time_record() {
    let (mut scenario, dragon) = scenario_with(|scenario| {
        scenario
            .add_creature_from_oracle(P0, "Shivan Dragon", 5, 5, SHIVAN_DRAGON)
            .with_subtypes(vec!["Dragon"])
            .id()
    });
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        })
        .id();
    let mut runner = scenario.build();

    add_mana(&mut runner, ManaType::Red);
    runner.activate(dragon, 0).resolve();
    attack_into_second_main(&mut runner, dragon);

    let records = combat_records_from(&runner, dragon);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].amount, 6);
    assert_eq!(records[0].source_power.read(Reader::Outside), Some(6));
    assert_eq!(records[0].source_toughness.read(Reader::Outside), Some(5));

    let library_before = library_len(&runner, P0);
    let life_before = runner.life(P0);
    add_mana(&mut runner, ManaType::Blue);
    let outcome = runner.cast(unsummon).target_object(dragon).resolve();

    assert_eq!(outcome.zone_of(dragon), Zone::Hand);
    assert_eq!(
        outcome.final_waiting_for(),
        &WaitingFor::Priority { player: P0 }
    );
    assert!(outcome.state().stack.is_empty());
    assert_eq!(library_len(&runner, P0), library_before - 1);
    assert_eq!(runner.life(P0), life_before - 1);
}

#[test]
fn estinien_does_not_count_combat_damage_from_a_non_dragon() {
    let (scenario, bears) = scenario_with(|scenario| {
        scenario
            .add_creature(P0, "Grizzly Bears", 2, 2)
            .with_subtypes(vec!["Bear"])
            .id()
    });
    let mut runner = scenario.build();

    attack_into_second_main(&mut runner, bears);
    assert_eq!(
        combat_records_from(&runner, bears).len(),
        1,
        "reach guard: the Bears dealt combat damage"
    );

    let library_before = library_len(&runner, P0);
    let life_before = runner.life(P0);
    runner.advance_until_stack_empty();

    assert!(runner.state().stack.is_empty());
    assert_eq!(library_len(&runner, P0), library_before);
    assert_eq!(runner.life(P0), life_before);
}

#[test]
fn damage_record_source_pt_json_round_trips() {
    let record = DamageRecord {
        source_power: Some(6).into(),
        source_toughness: Some(5).into(),
        ..Default::default()
    };
    let json = serde_json::to_value(&record).unwrap();
    assert_eq!(json["source_power"], 6);
    assert_eq!(json["source_toughness"], 5);
    assert_eq!(
        serde_json::from_value::<DamageRecord>(json.clone()).unwrap(),
        record
    );

    let empty = serde_json::to_value(DamageRecord::default()).unwrap();
    assert!(empty["source_power"].is_null());
    assert!(empty["source_toughness"].is_null());

    let mut absent = json;
    let map = absent.as_object_mut().unwrap();
    map.remove("source_power");
    map.remove("source_toughness");
    let decoded: DamageRecord = serde_json::from_value(absent).unwrap();
    assert_eq!(decoded.source_power.read(Reader::Outside), None);
    assert_eq!(decoded.source_toughness.read(Reader::Outside), None);
}

/// CR 113.7a + CR 608.2h: Mogg Fanatic ("Sacrifice this creature: It deals 1 damage to any
/// target.") is in the graveyard when its ability resolves, so the damage record holds its P/T as
/// it last existed on the battlefield: 4/4 after Giant Growth ("Target creature gets +3/+3 until
/// end of turn."), 1/1 without it.
#[test]
fn a_departed_sources_damage_record_holds_its_last_known_pt() {
    for (pumped, pt) in [(true, Some(4)), (false, Some(1))] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let fanatic = scenario
            .add_creature_from_oracle(
                P0,
                "Mogg Fanatic",
                1,
                1,
                "Sacrifice this creature: It deals 1 damage to any target.",
            )
            .id();
        let growth = scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "Giant Growth",
                true,
                "Target creature gets +3/+3 until end of turn.",
            )
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 0,
            })
            .id();
        let mut runner = scenario.build();
        if pumped {
            add_mana(&mut runner, ManaType::Green);
            runner.cast(growth).target_object(fanatic).resolve();
            let object = &runner.state().objects[&fanatic];
            assert_eq!(
                (
                    object.power(Reader::Outside),
                    object.toughness(Reader::Outside)
                ),
                (Some(4), Some(4)),
                "reach: Giant Growth resolved"
            );
        }
        let life = runner.life(P1);
        runner.activate(fanatic, 0).target_player(P1).resolve();
        assert_eq!(runner.life(P1), life - 1, "pumped: {pumped}");
        assert_eq!(
            runner.state().objects[&fanatic].zone,
            Zone::Graveyard,
            "pumped: {pumped}"
        );
        let records: Vec<_> = (runner.state().damage_dealt_this_turn.iter())
            .filter(|record| record.source_id == fanatic)
            .map(|record| {
                (
                    record.source_power.read(Reader::Outside),
                    record.source_toughness.read(Reader::Outside),
                )
            })
            .collect();
        assert_eq!(records, [(pt, pt)], "pumped: {pumped}");
    }
}
