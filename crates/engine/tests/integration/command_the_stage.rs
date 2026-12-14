//! Production cast-pipeline and turn-boundary tests for Command the Stage
//! (`FRA #77`), Class A post-token `"each/all other"` mass-population exclusion
//! siblings (Martial Coup), and Class B turn-windowed damage-history conditions
//! (`TurnWindow::LastTurn` + `GameState::damage_dealt_last_turn`).
//!
//! CR 111.1 + CR 111.3 + CR 111.4: creating tokens with defined characteristics.
//! CR 113.6m: graveyard-returning triggers function only from the graveyard.
//! CR 120.1 + CR 120.2a + CR 120.2b + CR 120.3: combat vs. noncombat damage and
//! distinct player vs. permanent recipients.
//! CR 122.1 + CR 122.1a: placing +1/+1 counters on permanents.
//! CR 400.7: object identity changes across zone transitions.
//! CR 500.1 + CR 500.7 + CR 503.1a + CR 514.2: turn boundaries, extra turns,
//! upkeep triggers, and cleanup turn-history rotation.
//! CR 603.2 + CR 603.3 + CR 603.4: triggered abilities and intervening-`if`
//! checks at trigger and resolution.
//! CR 608.2c + CR 701.7a + CR 701.8a: instructions resolve in order written;
//! `"each/all other"` on a mass-population sub-ability immediately following
//! token creation excludes the token(s) just created (`LastCreated`), not the
//! resolving spell's source.
//! CR 614.10 + CR 614.10a: skipped turns never begin and do not rotate history.
//! CR 704.5a + CR 800.4i: look-back over `"last turn"` still finds actions
//! involving an eliminated opponent.

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

/// Verbatim Scryfall Oracle text for Command the Stage (`FRA #77`, `{2}{R}` Sorcery).
const COMMAND_THE_STAGE_ORACLE: &str = "Create a 2/2 colorless Wizard Soldier creature token named Cadet, then put a +1/+1 counter on each other Wizard token you control.\nAt the beginning of each upkeep, if an opponent was dealt noncombat damage last turn, return this card from your graveyard to your hand.";

/// Verbatim Scryfall Oracle text for Martial Coup (`FRC #28`, `{X}{W}{W}` Sorcery).
const MARTIAL_COUP_ORACLE: &str =
    "Create X 1/1 white Soldier creature tokens. If X is 5 or more, destroy all other creatures.";

/// Verbatim Scryfall Oracle text for Shock (`{R}` Instant).
const SHOCK_ORACLE: &str = "Shock deals 2 damage to any target.";

/// Verbatim Scryfall Oracle text for Lightning Bolt (`{R}` Instant).
const LIGHTNING_BOLT_ORACLE: &str = "Lightning Bolt deals 3 damage to any target.";

/// Verbatim Scryfall Oracle text for Time Walk (`{1}{U}` Sorcery).
const TIME_WALK_ORACLE: &str = "Take an extra turn after this one.";

/// Verbatim Scryfall Oracle text for Meditate (`{2}{U}` Instant).
const MEDITATE_ORACLE: &str = "Draw four cards. You skip your next turn.";

/// Verbatim Scryfall Oracle text for Tormod's Crypt (`{0}` Artifact).
const TORMODS_CRYPT_ORACLE: &str = "{T}, Sacrifice this artifact: Exile target player's graveyard.";

/// Verbatim Scryfall Oracle text for Thought Scour (`{U}` Instant).
const THOUGHT_SCOUR_ORACLE: &str = "Target player mills two cards.\nDraw a card.";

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

fn scenario_with_libraries(players: u8) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    // CR 704.5b: stock libraries so regular draw steps never eliminate players.
    for seat in 0..players {
        for _ in 0..10 {
            scenario.add_card_to_library_top(PlayerId(seat), "Filler");
        }
    }
    scenario
}

fn add_command_the_stage_in_graveyard(scenario: &mut GameScenario, owner: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_graveyard(owner, "Command the Stage", false)
        .from_oracle_text(COMMAND_THE_STAGE_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 2,
        })
        .id()
}

fn add_shock(scenario: &mut GameScenario, owner: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(owner, "Shock", true, SHOCK_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id()
}

fn add_lightning_bolt(scenario: &mut GameScenario, owner: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(owner, "Lightning Bolt", true, LIGHTNING_BOLT_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id()
}

fn add_thought_scour(scenario: &mut GameScenario, owner: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(owner, "Thought Scour", true, THOUGHT_SCOUR_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        })
        .id()
}

fn assert_idle(runner: &GameRunner) {
    assert!(
        runner.state().stack.is_empty(),
        "expected empty stack, got {:?}",
        runner.state().stack
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected WaitingFor::Priority, got {:?}",
        runner.state().waiting_for
    );
}

/// Advance through the real turn structure until the next turn's upkeep opens,
/// stopping BEFORE resolving anything placed on the upkeep stack.
fn advance_to_next_upkeep(runner: &mut GameRunner, expected_active: PlayerId) {
    assert_idle(runner);
    let start_turn = runner.state().turn_number;
    for _ in 0..120 {
        let state = runner.state();
        if state.phase == Phase::Upkeep && state.turn_number > start_turn {
            assert_eq!(
                state.active_player, expected_active,
                "expected active player {expected_active:?}, got {:?}",
                state.active_player
            );
            return;
        }
        let action = match state.waiting_for {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            ref other => panic!("unexpected prompt while advancing to upkeep: {other:?}"),
        };
        runner
            .act(action)
            .expect("advance through real turn structure");
    }
    panic!("next upkeep did not begin");
}

/// Pass priority until the current stack empties and priority settles.
fn resolve_current_stack(runner: &mut GameRunner) {
    for _ in 0..64 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "expected priority while resolving stack, got {:?}",
            runner.state().waiting_for
        );
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    panic!("stack never resolved");
}

/// Advance from the current phase into the current turn's `PreCombatMain`
/// with priority held by the active player.
fn advance_to_phase(runner: &mut GameRunner, target_phase: Phase) {
    for _ in 0..80 {
        let state = runner.state();
        if state.phase == target_phase
            && state.stack.is_empty()
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        let action = match state.waiting_for {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            ref other => panic!("unexpected prompt advancing to {target_phase:?}: {other:?}"),
        };
        runner.act(action).expect("advance phase");
    }
    panic!("never reached {target_phase:?}");
}

/// Pass priority until `player` holds priority in the current phase.
fn pass_priority_to(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..16 {
        match runner.state().waiting_for {
            WaitingFor::Priority { player: holder } if holder == player => return,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            ref other => panic!("expected priority while passing to {player:?}, got {other:?}"),
        }
    }
    panic!("priority never reached {player:?}");
}

/// CR 113.6m + CR 120.2b + CR 503.1a + CR 603.2 + CR 603.3 + CR 603.4 (VM-7):
/// Command the Stage in P0's graveyard returns to P0's hand on BOTH an
/// opponent's upkeep (after P0-turn noncombat damage) and P0's own upkeep
/// (after opponent-turn noncombat damage).
#[test]
fn command_the_stage_graveyard_upkeep_returns_on_opponent_and_own_upkeep_after_noncombat_damage() {
    // Part A: Opponent's upkeep (Turn 1 P0 casts Shock at P1 -> Turn 2 P1's upkeep).
    let mut scenario = scenario_with_libraries(2);
    scenario.add_basic_land(P0, ManaColor::Red);
    let cts_opp_upkeep = add_command_the_stage_in_graveyard(&mut scenario, P0);
    let shock = add_shock(&mut scenario, P0);
    let mut runner = scenario.build();

    let outcome = runner.cast(shock).target_player(P1).resolve();
    outcome.assert_life_delta(P1, -2);
    assert_idle(&runner);

    advance_to_next_upkeep(&mut runner, P1);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Command the Stage must trigger at the beginning of opponent's upkeep"
    );
    assert_eq!(runner.state().stack[0].source_id, cts_opp_upkeep);
    assert!(matches!(
        runner.state().stack[0].kind,
        StackEntryKind::TriggeredAbility { .. }
    ));

    resolve_current_stack(&mut runner);
    assert_idle(&runner);
    assert_eq!(
        runner.state().objects[&cts_opp_upkeep].zone,
        Zone::Hand,
        "Command the Stage must return from P0's graveyard to P0's hand on opponent's upkeep"
    );

    // Part B: Own upkeep (Turn 2 P1's turn P0 casts Shock at P1 -> Turn 3 P0's upkeep).
    let mut scenario_own = scenario_with_libraries(2);
    scenario_own.add_basic_land(P0, ManaColor::Red);
    let cts_own_upkeep = add_command_the_stage_in_graveyard(&mut scenario_own, P0);
    let shock_on_p1_turn = add_shock(&mut scenario_own, P0);
    let mut runner_own = scenario_own.build();

    // Quiet Turn 1 -> Turn 2 (P1's turn) PreCombatMain.
    advance_to_next_upkeep(&mut runner_own, P1);
    assert_idle(&runner_own);
    assert_eq!(
        runner_own.state().objects[&cts_own_upkeep].zone,
        Zone::Graveyard,
        "REACH: quiet Turn 1 must not trigger Command the Stage on Turn 2"
    );
    advance_to_phase(&mut runner_own, Phase::PreCombatMain);
    pass_priority_to(&mut runner_own, P0);

    let outcome = runner_own
        .cast(shock_on_p1_turn)
        .target_player(P1)
        .resolve();
    outcome.assert_life_delta(P1, -2);
    assert_idle(&runner_own);

    advance_to_next_upkeep(&mut runner_own, P0);
    assert_eq!(
        runner_own.state().stack.len(),
        1,
        "Command the Stage must trigger at the beginning of P0's own upkeep"
    );
    assert_eq!(runner_own.state().stack[0].source_id, cts_own_upkeep);
    resolve_current_stack(&mut runner_own);
    assert_idle(&runner_own);
    assert_eq!(
        runner_own.state().objects[&cts_own_upkeep].zone,
        Zone::Hand,
        "Command the Stage must return from P0's graveyard to P0's hand on P0's own upkeep"
    );
}

/// CR 120.2a + CR 120.2b + CR 603.4 (VM-8): Combat damage dealt to an opponent
/// on Turn 1 does NOT satisfy `"noncombat damage last turn"`; paired with a
/// positive reach-guard proving the exact same Command the Stage DOES return on
/// Turn 3 after Turn 2 noncombat damage.
#[test]
fn command_the_stage_does_not_return_after_combat_damage_only_with_noncombat_reach_guard() {
    let mut scenario = scenario_with_libraries(2);
    scenario.add_basic_land(P0, ManaColor::Red);
    let attacker = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let cts = add_command_the_stage_in_graveyard(&mut scenario, P0);
    let shock = add_shock(&mut scenario, P0);
    let mut runner = scenario.build();

    // Turn 1: real combat damage from unblocked Grizzly Bears to P1.
    for _ in 0..20 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("declare Grizzly Bears attacking P1");
    advance_to_phase(&mut runner, Phase::PostCombatMain);
    assert_eq!(
        runner.state().active_player,
        P0,
        "REACH: still on Turn 1 (P0's PostCombatMain) after combat damage"
    );
    assert_eq!(
        runner.state().players[1].life,
        18,
        "REACH: P1 took 2 real combat damage on Turn 1"
    );

    // Turn 2 (P1's Upkeep): ledger has combat damage only -> NO trigger.
    advance_to_next_upkeep(&mut runner, P1);
    assert!(
        runner
            .state()
            .damage_dealt_last_turn
            .iter()
            .any(|r| r.is_combat && r.amount == 2),
        "REACH: Turn 1 combat damage must be latched in damage_dealt_last_turn"
    );
    assert_idle(&runner);
    assert_eq!(
        runner.state().objects[&cts].zone,
        Zone::Graveyard,
        "combat-only damage last turn must NOT return Command the Stage"
    );

    // Paired positive reach-guard: during Turn 2, P0 deals noncombat damage via
    // Shock -> on Turn 3 (P0's Upkeep), the exact same Command the Stage returns.
    advance_to_phase(&mut runner, Phase::PreCombatMain);
    pass_priority_to(&mut runner, P0);
    let outcome = runner.cast(shock).target_player(P1).resolve();
    outcome.assert_life_delta(P1, -2);
    assert_idle(&runner);

    advance_to_next_upkeep(&mut runner, P0);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "REACH: after noncombat damage on Turn 2, the same Command the Stage must trigger on Turn 3"
    );
    resolve_current_stack(&mut runner);
    assert_idle(&runner);
    assert_eq!(runner.state().objects[&cts].zone, Zone::Hand);
}

/// CR 113.6m + CR 120.1 + CR 120.3 + CR 400.7 + CR 514.2 + CR 603.4 (VM-9):
/// Hostile negative boundaries — (a) self-damage, (b) opponent's creature,
/// (c) quiet-turn expiration, (d) wrong zone (hand), and (e) exiled from
/// graveyard in response via Tormod's Crypt.
#[test]
fn command_the_stage_hostile_negatives_self_creature_quiet_turn_hand_and_exile_in_response() {
    // (a) Self-damage: P0 shocks P0 on Turn 1 -> does NOT trigger on Turn 2.
    {
        let mut scenario = scenario_with_libraries(2);
        for _ in 0..2 {
            scenario.add_basic_land(P0, ManaColor::Red);
        }
        let cts = add_command_the_stage_in_graveyard(&mut scenario, P0);
        let shock_self = add_shock(&mut scenario, P0);
        let shock_opp = add_shock(&mut scenario, P0);
        let mut runner = scenario.build();

        let outcome = runner.cast(shock_self).target_player(P0).resolve();
        outcome.assert_life_delta(P0, -2);
        assert_idle(&runner);

        advance_to_next_upkeep(&mut runner, P1);
        assert_idle(&runner);
        assert_eq!(
            runner.state().objects[&cts].zone,
            Zone::Graveyard,
            "self-damage must not satisfy 'an opponent was dealt noncombat damage last turn'"
        );

        // Positive reach-guard: Shock targeting P1 on Turn 2 returns the same card on Turn 3.
        advance_to_phase(&mut runner, Phase::PreCombatMain);
        pass_priority_to(&mut runner, P0);
        runner.cast(shock_opp).target_player(P1).resolve();
        advance_to_next_upkeep(&mut runner, P0);
        assert_eq!(runner.state().stack.len(), 1);
        resolve_current_stack(&mut runner);
        assert_idle(&runner);
        assert_eq!(runner.state().objects[&cts].zone, Zone::Hand);
    }

    // (b) Opponent's creature: P0 shocks P1's Grizzly Bears on Turn 1 -> does NOT trigger on Turn 2.
    {
        let mut scenario = scenario_with_libraries(2);
        scenario.add_basic_land(P0, ManaColor::Red);
        let opp_bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let cts = add_command_the_stage_in_graveyard(&mut scenario, P0);
        let shock_creature = add_shock(&mut scenario, P0);
        let mut runner = scenario.build();

        runner
            .cast(shock_creature)
            .target_object(opp_bears)
            .resolve();
        assert_idle(&runner);
        assert_eq!(
            runner.state().objects[&opp_bears].zone,
            Zone::Graveyard,
            "REACH: opponent's creature really took lethal noncombat damage"
        );
        assert_eq!(runner.state().players[1].life, 20);

        advance_to_next_upkeep(&mut runner, P1);
        assert!(
            !runner.state().damage_dealt_last_turn.is_empty(),
            "REACH: creature damage record was latched into damage_dealt_last_turn"
        );
        assert_idle(&runner);
        assert_eq!(
            runner.state().objects[&cts].zone,
            Zone::Graveyard,
            "damage to an opponent's creature is not damage to an opponent (CR 120.1/120.3)"
        );
    }

    // (c) Quiet-turn expiration & (d) Wrong zone (Hand):
    // Turn 1 P0 shocks P1 while Command the Stage is in Hand (and another sits on top of P0's
    // library). On Turn 2 upkeep: Hand copy does NOT trigger (CR 113.6m) despite non-empty
    // `damage_dealt_last_turn`. On quiet Turn 2, P0 mills the library copy into the graveyard
    // with Thought Scour. On Turn 3 upkeep: Turn 1's damage has expired -> stays in graveyard.
    {
        let mut scenario = scenario_with_libraries(2);
        scenario.add_basic_land(P0, ManaColor::Red);
        scenario.add_basic_land(P0, ManaColor::Blue);
        let cts_in_hand = add_command_the_stage(&mut scenario, P0);
        let cts_in_library = scenario
            .add_spell_to_library_top(P0, "Command the Stage", false)
            .from_oracle_text(COMMAND_THE_STAGE_ORACLE)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 2,
            })
            .id();
        let shock = add_shock(&mut scenario, P0);
        let thought_scour = add_thought_scour(&mut scenario, P0);
        let mut runner = scenario.build();

        // Turn 1: deal noncombat damage to P1.
        let outcome = runner.cast(shock).target_player(P1).resolve();
        outcome.assert_life_delta(P1, -2);
        assert_idle(&runner);

        // Turn 2 (P1's Upkeep): `damage_dealt_last_turn` is populated, yet the Hand copy
        // must NOT trigger (CR 113.6m).
        advance_to_next_upkeep(&mut runner, P1);
        assert_eq!(
            runner.state().damage_dealt_last_turn.len(),
            1,
            "REACH: Turn 1 noncombat damage is present on Turn 2"
        );
        assert_idle(&runner);
        assert_eq!(runner.state().objects[&cts_in_hand].zone, Zone::Hand);

        // Turn 2 (quiet — no damage dealt): P0 casts Thought Scour targeting P0 to mill
        // `cts_in_library` into P0's graveyard before Turn 3.
        advance_to_phase(&mut runner, Phase::PreCombatMain);
        pass_priority_to(&mut runner, P0);
        runner.cast(thought_scour).target_player(P0).resolve();
        assert_idle(&runner);
        assert_eq!(
            runner.state().objects[&cts_in_library].zone,
            Zone::Graveyard,
            "REACH: second Command the Stage entered graveyard during quiet Turn 2"
        );

        // Turn 3 (P0's Upkeep): quiet Turn 2 overwrote `damage_dealt_last_turn` with empty,
        // so Turn 1's damage is expired and `cts_in_library` stays in graveyard.
        advance_to_next_upkeep(&mut runner, P0);
        assert!(
            runner.state().damage_dealt_last_turn.is_empty(),
            "quiet Turn 2 must overwrite damage_dealt_last_turn with empty ledger"
        );
        assert_idle(&runner);
        assert_eq!(
            runner.state().objects[&cts_in_library].zone,
            Zone::Graveyard,
            "expired Turn 1 damage must not trigger Command the Stage on Turn 3"
        );
    }

    // (e) Exiled from graveyard in response (CR 400.7): P1 activates verbatim Tormod's Crypt
    // while Command the Stage's upkeep trigger is on the stack -> card stays in Exile.
    {
        let mut scenario = scenario_with_libraries(2);
        scenario.add_basic_land(P0, ManaColor::Red);
        let cts = add_command_the_stage_in_graveyard(&mut scenario, P0);
        let shock = add_shock(&mut scenario, P0);
        let crypt = scenario
            .add_artifact_from_oracle(P1, "Tormod's Crypt", TORMODS_CRYPT_ORACLE)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut runner = scenario.build();

        runner.cast(shock).target_player(P1).resolve();
        assert_idle(&runner);

        advance_to_next_upkeep(&mut runner, P1);
        assert_eq!(
            runner.state().stack.len(),
            1,
            "REACH: Command the Stage upkeep trigger is on the stack before Tormod's Crypt activates"
        );
        assert_eq!(runner.state().stack[0].source_id, cts);

        // Active player P1 has priority in Turn 2 upkeep and activates Tormod's Crypt targeting P0.
        pass_priority_to(&mut runner, P1);
        runner.activate(crypt, 0).target_player(P0).resolve();
        // Resolve the remaining Command the Stage trigger on the stack.
        resolve_current_stack(&mut runner);
        assert_idle(&runner);
        assert_eq!(
            runner.state().objects[&cts].zone,
            Zone::Exile,
            "CR 400.7: exiled Command the Stage must remain in Exile when its graveyard trigger resolves"
        );
    }
}

/// CR 500.7 + CR 614.10 + CR 614.10a (VM-10):
/// (a) A skipped turn (Meditate) never begins and must NOT overwrite
/// `damage_dealt_last_turn` with an empty ledger.
/// (b) An extra turn (Time Walk) IS a normal turn: Turn 1 damage returns on the
/// extra turn's upkeep, and a quiet extra turn overwrites `damage_dealt_last_turn`
/// so Turn 3 does not re-trigger.
#[test]
fn command_the_stage_respects_skipped_turn_and_extra_turn_boundaries() {
    // (a) Skipped turn: Turn 1 P0 shocks P1 and P1 casts Meditate ("You skip your next turn.").
    // P1's turn is skipped -> Turn 2 is P0's turn -> Command the Stage STILL returns!
    {
        let mut scenario = scenario_with_libraries(2);
        scenario.add_basic_land(P0, ManaColor::Red);
        for _ in 0..3 {
            scenario.add_basic_land(P1, ManaColor::Blue);
        }
        let cts = add_command_the_stage_in_graveyard(&mut scenario, P0);
        let shock = add_shock(&mut scenario, P0);
        let meditate = scenario
            .add_spell_to_hand_from_oracle(P1, "Meditate", true, MEDITATE_ORACLE)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 2,
            })
            .id();
        let mut runner = scenario.build();

        runner.cast(shock).target_player(P1).resolve();
        assert_idle(&runner);

        pass_priority_to(&mut runner, P1);
        runner.cast(meditate).resolve();
        assert_idle(&runner);
        assert_eq!(
            runner.state().turns_to_skip[1],
            1,
            "REACH: Meditate queued 1 skipped turn for P1"
        );

        // Next turn skips P1 and begins P0's Turn 2 with Turn 1's damage still latched.
        advance_to_next_upkeep(&mut runner, P0);
        assert_eq!(
            runner.state().stack.len(),
            1,
            "CR 614.10: skipped turn must not overwrite damage_dealt_last_turn"
        );
        resolve_current_stack(&mut runner);
        assert_idle(&runner);
        assert_eq!(runner.state().objects[&cts].zone, Zone::Hand);
    }

    // (b) Extra turn: Turn 1 P0 casts Shock at P1 and Time Walk.
    // Turn 2 is P0's extra turn -> cts_1 returns on upkeep. During quiet extra turn, P0 casts
    // cts_2 (moves to graveyard, 0 damage on Turn 2). Turn 3 (P1's upkeep) -> cts_2 stays in GY.
    {
        let mut scenario = scenario_with_libraries(2);
        for _ in 0..4 {
            scenario.add_basic_land(P0, ManaColor::Red);
        }
        for _ in 0..2 {
            scenario.add_basic_land(P0, ManaColor::Blue);
        }
        let cts_1 = add_command_the_stage_in_graveyard(&mut scenario, P0);
        let cts_2 = add_command_the_stage(&mut scenario, P0);
        let shock = add_shock(&mut scenario, P0);
        let time_walk = scenario
            .add_spell_to_hand_from_oracle(P0, "Time Walk", false, TIME_WALK_ORACLE)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic: 1,
            })
            .id();
        let mut runner = scenario.build();

        runner.cast(shock).target_player(P1).resolve();
        runner.cast(time_walk).resolve();
        assert_idle(&runner);

        // Turn 2: P0's extra turn upkeep -> cts_1 triggers and returns to hand.
        advance_to_next_upkeep(&mut runner, P0);
        assert_eq!(
            runner.state().stack.len(),
            1,
            "CR 500.7: Turn 1 noncombat damage must trigger Command the Stage on extra turn upkeep"
        );
        assert_eq!(runner.state().stack[0].source_id, cts_1);
        resolve_current_stack(&mut runner);
        assert_idle(&runner);
        assert_eq!(runner.state().objects[&cts_1].zone, Zone::Hand);

        // During P0's quiet extra turn, cast cts_2 so it goes to graveyard with 0 damage dealt.
        advance_to_phase(&mut runner, Phase::PreCombatMain);
        runner.cast(cts_2).resolve();
        assert_idle(&runner);
        assert_eq!(runner.state().objects[&cts_2].zone, Zone::Graveyard);

        // Turn 3 (P1's Upkeep): quiet extra turn rotated the ledger to empty -> cts_2 stays in GY.
        advance_to_next_upkeep(&mut runner, P1);
        assert!(runner.state().damage_dealt_last_turn.is_empty());
        assert_idle(&runner);
        assert_eq!(
            runner.state().objects[&cts_2].zone,
            Zone::Graveyard,
            "CR 500.7: quiet extra turn must expire Turn 1 damage before Turn 3"
        );
    }
}

/// CR 704.5a + CR 800.4i (VM-11): In a 3-player game, when lethal noncombat
/// damage eliminates opponent P1 on Turn 1, Command the Stage in P0's graveyard
/// STILL triggers on Turn 2's upkeep (P2's turn) and returns to P0's hand.
#[test]
fn command_the_stage_three_player_departed_opponent_still_triggers_next_upkeep() {
    let mut scenario = scenario_with_libraries(3);
    scenario.with_life(P1, 3);
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_basic_land(P0, ManaColor::Blue);
    let cts_1 = add_command_the_stage_in_graveyard(&mut scenario, P0);
    let cts_2_lib = scenario
        .add_spell_to_library_top(P0, "Command the Stage", false)
        .from_oracle_text(COMMAND_THE_STAGE_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 2,
        })
        .id();
    let bolt = add_lightning_bolt(&mut scenario, P0);
    let thought_scour = add_thought_scour(&mut scenario, P0);
    let mut runner = scenario.build();

    // Turn 1: lethal Lightning Bolt eliminates P1 via SBA (CR 704.5a); P2 takes 0 damage.
    runner.cast(bolt).target_player(P1).resolve();
    assert_idle(&runner);
    assert!(
        runner.state().players[1].is_eliminated,
        "REACH: P1 must be eliminated by lethal Lightning Bolt (CR 704.5a)"
    );
    assert_eq!(
        runner.state().players[2].life,
        20,
        "REACH: surviving opponent P2 took 0 damage"
    );

    // Turn 2 (P2's Upkeep): departed opponent P1's damage record is retained (CR 800.4i).
    advance_to_next_upkeep(&mut runner, P2);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "CR 800.4i: Command the Stage must still trigger after the damaged opponent left the game"
    );
    assert_eq!(runner.state().stack[0].source_id, cts_1);
    resolve_current_stack(&mut runner);
    assert_idle(&runner);
    assert_eq!(runner.state().objects[&cts_1].zone, Zone::Hand);

    // Negative control: quiet Turn 2 (P2's turn) mills cts_2 into GY with 0 damage ->
    // on Turn 3 (P0's Upkeep), cts_2 stays in graveyard.
    advance_to_phase(&mut runner, Phase::PreCombatMain);
    pass_priority_to(&mut runner, P0);
    runner.cast(thought_scour).target_player(P0).resolve();
    assert_idle(&runner);
    assert_eq!(runner.state().objects[&cts_2_lib].zone, Zone::Graveyard);

    advance_to_next_upkeep(&mut runner, P0);
    assert!(runner.state().damage_dealt_last_turn.is_empty());
    assert_idle(&runner);
    assert_eq!(
        runner.state().objects[&cts_2_lib].zone,
        Zone::Graveyard,
        "quiet Turn 2 must expire Turn 1's departed-opponent damage before Turn 3"
    );
}

/// CR 111.1 + CR 111.3 + CR 111.4 + CR 113.6m + CR 120.2b + CR 122.1a + CR 503.1a +
/// CR 603.4 + CR 608.2c + CR 701.7a (VM-12): Full-card end-to-end lifecycle —
/// cast Command the Stage (Turn 1) -> Cadet #1 (0 counters), preexisting Wizard token (1),
/// spell to graveyard -> Shock P1 -> Turn 2 upkeep returns Command the Stage to hand ->
/// Turn 3 recast creates Cadet #2 (0 counters) and counters BOTH preexisting Wizard token (2)
/// and Cadet #1 (1).
#[test]
fn command_the_stage_full_card_cast_graveyard_upkeep_return_and_recast_lifecycle() {
    let mut scenario = scenario_with_libraries(2);
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    let cts = add_command_the_stage(&mut scenario, P0);
    let shock = add_shock(&mut scenario, P0);
    let preexisting_wizard = scenario
        .add_creature(P0, "Preexisting Wizard Token", 1, 1)
        .with_subtypes(vec!["Wizard"])
        .id();
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&preexisting_wizard)
        .expect("seeded token exists")
        .is_token = true;

    // Turn 1: Cast Command the Stage (Hand -> Graveyard).
    let cast_1 = runner.cast(cts).resolve();
    assert_idle(&runner);
    assert_eq!(runner.state().objects[&cts].zone, Zone::Graveyard);
    let cadets_1 = battlefield_tokens_named(&runner, P0, "Cadet");
    assert_eq!(cadets_1.len(), 1);
    let cadet_1 = cadets_1[0];
    assert_cadet_characteristics(&runner, cadet_1);
    cast_1.assert_counters(cadet_1, CounterType::Plus1Plus1, 0);
    cast_1.assert_counters(preexisting_wizard, CounterType::Plus1Plus1, 1);

    // Turn 1: Cast Shock targeting P1.
    let shock_out = runner.cast(shock).target_player(P1).resolve();
    shock_out.assert_life_delta(P1, -2);
    assert_idle(&runner);

    // Turn 2 (P1's Upkeep): Command the Stage returns from Graveyard -> Hand.
    advance_to_next_upkeep(&mut runner, P1);
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, cts);
    resolve_current_stack(&mut runner);
    assert_idle(&runner);
    assert_eq!(
        runner.state().objects[&cts].zone,
        Zone::Hand,
        "Command the Stage must return to hand on Turn 2 upkeep"
    );

    // Turn 3 (P0's PreCombatMain): Recast the exact same Command the Stage card!
    advance_to_next_upkeep(&mut runner, P0);
    assert_idle(&runner);
    advance_to_phase(&mut runner, Phase::PreCombatMain);
    let cast_2 = runner.cast(cts).resolve();
    assert_idle(&runner);
    assert_eq!(runner.state().objects[&cts].zone, Zone::Graveyard);

    let cadets_2 = battlefield_tokens_named(&runner, P0, "Cadet");
    assert_eq!(cadets_2.len(), 2);
    let cadet_2 = cadets_2
        .into_iter()
        .find(|&id| id != cadet_1)
        .expect("recast must create a distinct Cadet #2");
    assert_cadet_characteristics(&runner, cadet_2);

    cast_2.assert_counters(preexisting_wizard, CounterType::Plus1Plus1, 2);
    cast_2.assert_counters(cadet_1, CounterType::Plus1Plus1, 1);
    cast_2.assert_counters(cadet_2, CounterType::Plus1Plus1, 0);
}
