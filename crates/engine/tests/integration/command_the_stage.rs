//! Production cast-pipeline tests for Command the Stage (`FRA #77`) Sentence 1
//! and Class A post-token `"each/all other"` mass-population exclusion siblings
//! (Martial Coup).
//!
//! CR 111.1 + CR 111.3 + CR 111.4: creating tokens with defined characteristics.
//! CR 122.1 + CR 122.1a: placing +1/+1 counters on permanents.
//! CR 608.2c + CR 701.7a + CR 701.8a: instructions resolve in order written;
//! `"each/all other"` on a mass-population sub-ability immediately following
//! token creation excludes the token(s) just created (`LastCreated`), not the
//! resolving spell's source.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

/// Verbatim Scryfall Oracle text for Command the Stage (`FRA #77`, `{2}{R}` Sorcery).
const COMMAND_THE_STAGE_ORACLE: &str = "Create a 2/2 colorless Wizard Soldier creature token named Cadet, then put a +1/+1 counter on each other Wizard token you control.\nAt the beginning of each upkeep, if an opponent was dealt noncombat damage last turn, return this card from your graveyard to your hand.";

/// Verbatim Scryfall Oracle text for Martial Coup (`FRC #28`, `{X}{W}{W}` Sorcery).
const MARTIAL_COUP_ORACLE: &str =
    "Create X 1/1 white Soldier creature tokens. If X is 5 or more, destroy all other creatures.";

fn mana(color: ManaType) -> ManaUnit {
    ManaUnit::new(color, ObjectId(0), false, vec![])
}

/// `{2}{R}` repeated `copies` times for casting Command the Stage.
fn command_the_stage_pool(copies: usize) -> Vec<ManaUnit> {
    let mut pool = Vec::with_capacity(copies * 3);
    for _ in 0..copies {
        pool.push(mana(ManaType::Red));
        pool.push(mana(ManaType::Colorless));
        pool.push(mana(ManaType::Colorless));
    }
    pool
}

/// `{X}{W}{W}` mana pool for casting Martial Coup with `x`.
fn martial_coup_pool(x: usize) -> Vec<ManaUnit> {
    let mut pool = vec![mana(ManaType::White), mana(ManaType::White)];
    pool.extend((0..x).map(|_| mana(ManaType::Colorless)));
    pool
}

fn add_command_the_stage(scenario: &mut GameScenario, owner: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(owner, "Command the Stage", false, COMMAND_THE_STAGE_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 2,
        })
        .id()
}

fn battlefield_tokens_named(
    runner: &GameRunner,
    controller: PlayerId,
    name: &str,
) -> Vec<ObjectId> {
    runner
        .state()
        .battlefield
        .iter()
        .filter(|id| {
            runner
                .state()
                .objects
                .get(id)
                .is_some_and(|obj| obj.is_token && obj.controller == controller && obj.name == name)
        })
        .copied()
        .collect()
}

fn assert_cadet_characteristics(runner: &GameRunner, cadet_id: ObjectId) {
    let cadet = runner
        .state()
        .objects
        .get(&cadet_id)
        .expect("Cadet token must exist in game state");
    assert_eq!(cadet.name, "Cadet");
    assert!(cadet.is_token, "Cadet must be a token");
    assert_eq!(cadet.power, Some(2), "Cadet base power must be 2");
    assert_eq!(cadet.toughness, Some(2), "Cadet base toughness must be 2");
    assert!(
        cadet.color.is_empty(),
        "Cadet must be colorless, got {:?}",
        cadet.color
    );
    assert!(
        cadet.card_types.core_types.contains(&CoreType::Creature),
        "Cadet must be a creature: {:?}",
        cadet.card_types.core_types
    );
    for subtype in ["Wizard", "Soldier"] {
        assert!(
            cadet
                .card_types
                .subtypes
                .iter()
                .any(|s| s.eq_ignore_ascii_case(subtype)),
            "Cadet must have subtype {subtype}: {:?}",
            cadet.card_types.subtypes
        );
    }
}

/// CR 111.1 + CR 111.3 + CR 111.4 + CR 122.1 + CR 122.1a + CR 608.2c + CR 701.7a:
/// Command the Stage Sentence 1 creates a 2/2 colorless Wizard Soldier token named
/// Cadet and puts a +1/+1 counter on each *other* Wizard token you control —
/// excluding the newly created Cadet, non-token Wizards, non-Wizard tokens, and
/// opponents' Wizard tokens.
#[test]
fn command_the_stage_sentence_1_creates_cadet_and_counters_only_other_wizard_tokens() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, command_the_stage_pool(1));

    let spell = add_command_the_stage(&mut scenario, P0);
    let other_wizard_token = scenario
        .add_creature(P0, "Preexisting Wizard Token", 1, 1)
        .with_subtypes(vec!["Wizard"])
        .id();
    let nontoken_wizard = scenario
        .add_creature(P0, "Nontoken Wizard", 1, 1)
        .with_subtypes(vec!["Wizard"])
        .id();
    let soldier_token = scenario
        .add_creature(P0, "Preexisting Soldier Token", 1, 1)
        .with_subtypes(vec!["Soldier"])
        .id();
    let opp_wizard_token = scenario
        .add_creature(P1, "Opponent Wizard Token", 1, 1)
        .with_subtypes(vec!["Wizard"])
        .id();

    let mut runner = scenario.build();
    for token_id in [other_wizard_token, soldier_token, opp_wizard_token] {
        runner
            .state_mut()
            .objects
            .get_mut(&token_id)
            .expect("seeded token exists")
            .is_token = true;
    }

    let outcome = runner.cast(spell).resolve();

    assert!(
        runner.state().stack.is_empty(),
        "stack must be empty after Command the Stage resolves"
    );
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "expected WaitingFor::Priority after resolution, got {:?}",
        outcome.final_waiting_for()
    );

    let cadets = battlefield_tokens_named(&runner, P0, "Cadet");
    assert_eq!(
        cadets.len(),
        1,
        "expected exactly 1 Cadet token on P0's battlefield"
    );
    let cadet_id = cadets[0];
    assert_cadet_characteristics(&runner, cadet_id);

    // Revert-failing assertion: newly created Cadet is excluded by DistinctFrom { LastCreated }.
    outcome.assert_counters(cadet_id, CounterType::Plus1Plus1, 0);
    // Paired positive reach-guard: pre-existing Wizard token you control gets +1/+1 counter.
    outcome.assert_counters(other_wizard_token, CounterType::Plus1Plus1, 1);
    // Negative siblings: non-token Wizard, non-Wizard token, and opponent's Wizard token stay at 0.
    outcome.assert_counters(nontoken_wizard, CounterType::Plus1Plus1, 0);
    outcome.assert_counters(soldier_token, CounterType::Plus1Plus1, 0);
    outcome.assert_counters(opp_wizard_token, CounterType::Plus1Plus1, 0);
}

/// CR 111.1 + CR 608.2c + CR 701.7a: casting Command the Stage on an empty board
/// creates Cadet cleanly with 0 +1/+1 counters and no pending prompts.
#[test]
fn command_the_stage_sentence_1_with_no_other_wizard_tokens_leaves_cadet_uncountered() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, command_the_stage_pool(1));

    let spell = add_command_the_stage(&mut scenario, P0);
    let mut runner = scenario.build();

    let outcome = runner.cast(spell).resolve();

    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "expected WaitingFor::Priority, got {:?}",
        outcome.final_waiting_for()
    );

    let cadets = battlefield_tokens_named(&runner, P0, "Cadet");
    assert_eq!(cadets.len(), 1, "expected 1 Cadet token on empty board");
    let cadet_id = cadets[0];
    assert_cadet_characteristics(&runner, cadet_id);
    outcome.assert_counters(cadet_id, CounterType::Plus1Plus1, 0);
}

/// CR 608.2c + CR 111.1 + CR 122.1a: sequential casts overwrite
/// `state.last_created_token_ids` per resolution, so a second Command the Stage
/// puts a +1/+1 counter on Cadet #1 while leaving Cadet #2 at 0 counters.
#[test]
fn command_the_stage_second_cast_counters_first_cadet_but_not_second() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, command_the_stage_pool(2));

    let spell_1 = add_command_the_stage(&mut scenario, P0);
    let spell_2 = add_command_the_stage(&mut scenario, P0);
    let mut runner = scenario.build();

    let outcome_1 = runner.cast(spell_1).resolve();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        outcome_1.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    let cadets_after_first = battlefield_tokens_named(&runner, P0, "Cadet");
    assert_eq!(cadets_after_first.len(), 1);
    let cadet_1 = cadets_after_first[0];
    outcome_1.assert_counters(cadet_1, CounterType::Plus1Plus1, 0);

    let outcome_2 = runner.cast(spell_2).resolve();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        outcome_2.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    let cadets_after_second = battlefield_tokens_named(&runner, P0, "Cadet");
    assert_eq!(cadets_after_second.len(), 2);
    let cadet_2 = cadets_after_second
        .into_iter()
        .find(|&id| id != cadet_1)
        .expect("second cast must create a distinct Cadet token");

    outcome_2.assert_counters(cadet_1, CounterType::Plus1Plus1, 1);
    outcome_2.assert_counters(cadet_2, CounterType::Plus1Plus1, 0);
}

/// CR 608.2c + CR 701.7a + CR 701.8a (Martial Coup ruling 2009-02-01):
/// at X=5, Martial Coup creates 5 white Soldier tokens then destroys all other
/// creatures via `DistinctFrom { LastCreated }`, sparing the 5 newly created
/// Soldiers while destroying both a pre-existing P0 Soldier token and an
/// opponent's Grizzly Bears.
#[test]
fn martial_coup_x5_spares_created_soldiers_and_destroys_preexisting_soldier_token() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, martial_coup_pool(5));

    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Martial Coup", false, MARTIAL_COUP_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::White, ManaCostShard::White],
            generic: 0,
        })
        .id();
    let preexisting_soldier_token = scenario
        .add_creature(P0, "Preexisting Soldier Token", 1, 1)
        .with_subtypes(vec!["Soldier"])
        .id();
    let opp_bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();

    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&preexisting_soldier_token)
        .expect("seeded Soldier token exists")
        .is_token = true;

    let outcome = runner.cast(spell).x(5).resolve();

    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "expected WaitingFor::Priority, got {:?}",
        outcome.final_waiting_for()
    );

    // Positive reach-guard: DestroyAll ran and destroyed both pre-existing creatures.
    assert!(
        !runner
            .state()
            .battlefield
            .contains(&preexisting_soldier_token),
        "pre-existing P0 Soldier token must be destroyed by Martial Coup X=5"
    );
    assert!(
        !runner.state().battlefield.contains(&opp_bears),
        "opponent's Grizzly Bears must be destroyed by Martial Coup X=5"
    );

    // Newly created 5 1/1 white Soldier tokens must survive.
    let surviving_soldiers: Vec<ObjectId> = runner
        .state()
        .battlefield
        .iter()
        .filter(|id| {
            **id != preexisting_soldier_token
                && runner.state().objects.get(id).is_some_and(|obj| {
                    obj.is_token
                        && obj.controller == P0
                        && obj.power == Some(1)
                        && obj.toughness == Some(1)
                        && obj.color == vec![ManaColor::White]
                        && obj
                            .card_types
                            .subtypes
                            .iter()
                            .any(|s| s.eq_ignore_ascii_case("Soldier"))
                })
        })
        .copied()
        .collect();
    assert_eq!(
        surviving_soldiers.len(),
        5,
        "Martial Coup X=5 must leave 5 newly created 1/1 white Soldier tokens on P0's battlefield"
    );
}
