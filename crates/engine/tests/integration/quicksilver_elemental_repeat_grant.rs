//! Issue #12626: two resolved grants of the same ability are two instances
//! (CR 113.2c), each with its own "activate only once each turn" limit
//! (CR 602.5b). Quicksilver Elemental's ruling (2004-10-04) allows collecting
//! abilities from "the same creature more than once".

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::Effect;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    CastPaymentMode, PersistedGameState, PersistedRestoreError, PersistedRestoreFinalization,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// The Elemental's indices of the abilities it gained from Wall of Roots.
fn wall_instances(runner: &GameRunner, elemental: ObjectId) -> Vec<usize> {
    runner.state().objects[&elemental]
        .abilities
        .iter()
        .enumerate()
        .filter(|(_, ability)| matches!(ability.effect.as_ref(), Effect::Mana { .. }))
        .map(|(index, _)| index)
        .collect()
}

fn gain_abilities_of(runner: &mut GameRunner, elemental: ObjectId, donor: ObjectId) {
    runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
        ManaType::Blue,
        ObjectId(0),
        false,
        vec![],
    ));
    runner.activate(elemental, 0).target_object(donor).resolve();
}

fn activate(runner: &mut GameRunner, elemental: ObjectId, ability_index: usize) -> bool {
    runner
        .act(GameAction::ActivateAbility {
            source_id: elemental,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .is_ok()
}

fn wall_counters(runner: &GameRunner, elemental: ObjectId) -> u32 {
    let counter = CounterType::PowerToughness {
        power: 0,
        toughness: -1,
    };
    runner.state().objects[&elemental]
        .counters(Reader::Outside)
        .get(&counter)
        .copied()
        .unwrap_or(0)
}

#[test]
fn same_creature_gained_twice_gives_two_once_each_turn_instances() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let elemental = scenario.add_real_card(P0, "Quicksilver Elemental", Zone::Battlefield, db);
    let wall = scenario.add_real_card(P0, "Wall of Roots", Zone::Battlefield, db);
    let mut runner = scenario.build();

    gain_abilities_of(&mut runner, elemental, wall);
    let first = wall_instances(&runner, elemental);
    assert_eq!(first.len(), 1, "one grant gives one instance");
    assert!(activate(&mut runner, elemental, first[0]));
    assert!(
        !activate(&mut runner, elemental, first[0]),
        "CR 602.5b: the single instance is spent"
    );

    gain_abilities_of(&mut runner, elemental, wall);
    let both = wall_instances(&runner, elemental);
    assert_eq!(
        both.len(),
        2,
        "CR 113.2c: the second grant is a new instance"
    );
    assert!(
        !activate(&mut runner, elemental, both[0]),
        "the first instance stays spent after the second grant"
    );
    assert!(activate(&mut runner, elemental, both[1]));
    assert!(!activate(&mut runner, elemental, both[1]));
    assert_eq!(wall_counters(&runner, elemental), 2);
}

/// Produce the v0.151.0 wire shape of a concessionless grant: strip
/// `@<transient_id>:<mod_index>` from the fingerprint segment (segment 3 of the
/// 6-part `#`-delimited key) of every entry in `activated_abilities_this_turn`,
/// and the grant identity from every saved ability.
fn strip_grant_identity_from_usage_keys(json: &mut serde_json::Value) -> usize {
    fn visit(value: &mut serde_json::Value) -> usize {
        let mut rewritten = 0;
        if let Some(obj) = value.as_object_mut() {
            obj.remove("activated_ability_grant");
            if let Some(serde_json::Value::Object(map)) =
                obj.get_mut("activated_abilities_this_turn")
            {
                let old = std::mem::take(map);
                for (key, val) in old {
                    let mut parts: Vec<&str> = key.splitn(6, '#').collect();
                    assert_eq!(parts.len(), 6, "unexpected usage key format: {key}");
                    let fp = parts[3];
                    if let Some((body, _suffix)) = fp.rsplit_once('@') {
                        parts[3] = body;
                        rewritten += 1;
                    }
                    map.insert(parts.join("#"), val);
                }
            }
            for child in obj.values_mut() {
                rewritten += visit(child);
            }
        } else if let Some(arr) = value.as_array_mut() {
            for child in arr {
                rewritten += visit(child);
            }
        }
        rewritten
    }
    visit(json)
}

/// CR 602.5c + CR 113.2c: loading an older-shape (v0.151.0) save where a
/// granted once-each-turn ability was already used migrates its legacy count
/// onto the single matching live grant, keeping the ability spent after load.
#[test]
fn legacy_save_keeps_used_granted_once_each_turn_ability_spent() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let elemental = scenario.add_real_card(P0, "Quicksilver Elemental", Zone::Battlefield, db);
    let wall = scenario.add_real_card(P0, "Wall of Roots", Zone::Battlefield, db);
    let mut runner = scenario.build();

    gain_abilities_of(&mut runner, elemental, wall);
    let instances = wall_instances(&runner, elemental);
    assert_eq!(instances.len(), 1);
    assert!(activate(&mut runner, elemental, instances[0]));
    assert!(
        !activate(&mut runner, elemental, instances[0]),
        "control: spent before save"
    );

    for raw in [true, false] {
        let state = runner.state().clone();
        let persisted = if raw {
            PersistedGameState::Raw(Box::new(state))
        } else {
            PersistedGameState::capture(state)
        };
        let mut json = serde_json::to_value(&persisted).expect("persisted state serializes");
        let rewritten = strip_grant_identity_from_usage_keys(&mut json);
        assert!(
            rewritten >= 1,
            "reach guard (raw={raw}): the save must carry a grant-identity usage key to strip"
        );
        let decoded: PersistedGameState =
            serde_json::from_value(json).expect("legacy-shape save decodes");
        let restored = decoded
            .into_game_state()
            .expect("single-grant legacy save restores cleanly");
        let mut restored_runner = GameRunner::from_state(restored);
        let restored_instances = wall_instances(&restored_runner, elemental);
        assert_eq!(restored_instances.len(), 1);
        assert!(
            !activate(&mut restored_runner, elemental, restored_instances[0]),
            "CR 602.5c (raw={raw}): the used granted ability must stay spent after restore"
        );
    }
}

/// CR 602.5c + CR 113.2c: an older-shape save with a legacy count and two
/// matching live grants on the restored permanent cannot assign the count
/// unambiguously and must be refused on load.
#[test]
fn legacy_save_refused_when_two_live_grants_share_legacy_budget() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let elemental = scenario.add_real_card(P0, "Quicksilver Elemental", Zone::Battlefield, db);
    let wall = scenario.add_real_card(P0, "Wall of Roots", Zone::Battlefield, db);
    let mut runner = scenario.build();

    gain_abilities_of(&mut runner, elemental, wall);
    gain_abilities_of(&mut runner, elemental, wall);
    let instances = wall_instances(&runner, elemental);
    assert_eq!(instances.len(), 2);
    assert!(activate(&mut runner, elemental, instances[0]));

    let persisted = PersistedGameState::capture(runner.state().clone());
    let mut json = serde_json::to_value(&persisted).expect("persisted state serializes");
    let rewritten = strip_grant_identity_from_usage_keys(&mut json);
    assert!(rewritten >= 1, "reach guard: stripped legacy key");
    let decoded: PersistedGameState =
        serde_json::from_value(json).expect("legacy-shape save decodes");
    let err = decoded
        .into_game_state()
        .expect_err("ambiguous two-grant legacy save must be refused");
    assert_eq!(
        err,
        PersistedRestoreError::AmbiguousLegacyActivationBudget {
            object_id: elemental,
        }
    );
}

const ONCE_EACH_TURN_GRANTER: &str =
    "{U}: This creature gains all activated abilities of target creature until end of turn.\n\
Put a -0/-1 counter on this creature: Add {G}. Activate only once each turn.";

/// CR 602.5c + CR 113.2c: a save written by this engine keys a printed
/// ability's count without a grant identity. A resolved grant of the same
/// ability beside it must not make that save look like an older one.
#[test]
fn current_save_with_used_printed_ability_beside_identical_grant_restores() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let recipient = scenario
        .add_creature_from_oracle(P0, "Recipient", 0, 5, ONCE_EACH_TURN_GRANTER)
        .id();
    let donor = scenario
        .add_creature_from_oracle(P0, "Donor", 0, 5, ONCE_EACH_TURN_GRANTER)
        .id();
    let mut runner = scenario.build();

    let printed = wall_instances(&runner, recipient);
    assert_eq!(printed.len(), 1);
    assert!(activate(&mut runner, recipient, printed[0]));
    gain_abilities_of(&mut runner, recipient, donor);
    assert_eq!(wall_instances(&runner, recipient).len(), 2);

    let persisted = PersistedGameState::capture(runner.state().clone());
    let json = serde_json::to_value(&persisted).expect("persisted state serializes");

    // With and without a card-data rehydration step, which resets live
    // abilities to their printed faces before the layers re-apply the grant.
    for rehydrate in [false, true] {
        let decoded: PersistedGameState =
            serde_json::from_value(json.clone()).expect("save decodes");
        let state = if rehydrate {
            decoded
                .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
                .expect("save prepares")
                .finalize_after_rehydration(|state| {
                    for (_, object) in state.objects.iter_mut() {
                        object.abilities = object.base_abilities.clone();
                    }
                    Ok(())
                })
        } else {
            decoded.into_game_state()
        }
        .expect("a current-format save restores");
        let mut restored = GameRunner::from_state(state);
        let instances = wall_instances(&restored, recipient);
        assert_eq!(instances.len(), 2);
        assert!(
            !activate(&mut restored, recipient, instances[0]),
            "rehydrate={rehydrate}: the printed ability stays spent"
        );
        assert!(
            activate(&mut restored, recipient, instances[1]),
            "rehydrate={rehydrate}: the grant is unused"
        );
    }
}
