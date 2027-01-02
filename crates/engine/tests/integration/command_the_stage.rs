//! Production cast-pipeline and turn-boundary tests for Command the Stage
//! (`FRA #77`), Class A post-token `"each/all other"` mass-population exclusion
//! siblings (Martial Coup), and Class B turn-windowed damage-history conditions
//! (`TurnWindow::LastTurn` + `GameState::damage_dealt_last_turn`).
//!
//! CR 102.3: In multiplayer team games (Two-Headed Giant), teammates are not
//! opponents; only players on opposing teams satisfy opponent predicates.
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

use std::sync::Arc;

use engine::database::synthesis::synthesize_all;
use engine::database::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::engine::apply;
use engine::game::object_reads::Reader;
use engine::game::printed_cards::{
    install_card_db, rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones::create_object;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{Effect, FilterProp, TargetFilter, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card::{CardFace, PrintedCardRef};
use engine::types::card_type::{CardType, CoreType};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    GameState, PersistedGameState, PersistedRestoreError, PersistedRestoreFinalization,
    StackEntryKind, WaitingFor,
};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

/// Real Scryfall oracle id for Command the Stage (`FRA #77`), matching the
/// synthetic restore database face and the released-writer fixture.
const COMMAND_THE_STAGE_ORACLE_ID: &str = "13bfc51f-d079-40ef-a4ba-47d06d3150a3";

/// Verbatim Scryfall Oracle text for Vedalken Shackles (`5DN #163`, `{3}` Artifact).
const VEDALKEN_SHACKLES_ORACLE: &str = "You may choose not to untap this artifact during your untap step.\n{2}, {T}: Gain control of target creature with power less than or equal to the number of Islands you control for as long as this artifact remains tapped.";

/// Verbatim Scryfall Oracle text for Zoraline, Cosmos Caller (`BLB #235`, `{1}{W}{B}` Creature).
const ZORALINE_ORACLE_WITH_KEYWORDS: &str = "Flying, vigilance\nWhenever a Bat you control attacks, you gain 1 life.\nWhenever Zoraline enters or attacks, you may pay {W}{B} and 2 life. When you do, return target nonland permanent card with mana value 3 or less from your graveyard to the battlefield with a finality counter on it.";

/// Verbatim Scryfall Oracle text for Command the Stage (`FRA #77`, `{2}{R}` Sorcery).
const COMMAND_THE_STAGE_ORACLE: &str = "Create a 2/2 colorless Wizard Soldier creature token named Cadet, then put a +1/+1 counter on each other Wizard token you control.\nAt the beginning of each upkeep, if an opponent was dealt noncombat damage last turn, return this card from your graveyard to your hand.";

/// Verbatim Scryfall Oracle text for Martial Coup (`FRC #28`, `{X}{W}{W}` Sorcery).
const MARTIAL_COUP_ORACLE: &str =
    "Create X 1/1 white Soldier creature tokens. If X is 5 or more, destroy all other creatures.";

/// Verbatim Scryfall Oracle text for Abyssal Harvester (`FDN #54`, `{1}{B}{B}` Creature).
const ABYSSAL_HARVESTER_ORACLE: &str = "{T}: Exile target creature card from a graveyard that was put there this turn. Create a token that's a copy of it, except it's a Nightmare in addition to its other types. Then exile all other Nightmare tokens you control.";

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
    assert_eq!(
        cadet.power(Reader::Outside),
        Some(2),
        "Cadet base power must be 2"
    );
    assert_eq!(
        cadet.toughness(Reader::Outside),
        Some(2),
        "Cadet base toughness must be 2"
    );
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

    // Pin the actual cast spell's DestroyAll filter so reverting the parser
    // rewrite fails this integration test (the base DestroyAll resolver also
    // carries a resolution-event fallback for `FilterProp::Another`).
    let destroy_step = runner.state().objects[&spell]
        .abilities
        .first()
        .and_then(|ab| ab.sub_ability.as_deref())
        .expect("Martial Coup cast must chain a DestroyAll sub-ability after Token");
    let Effect::DestroyAll {
        target: TargetFilter::Typed(destroy_typed),
        ..
    } = destroy_step.effect.as_ref()
    else {
        panic!(
            "expected Typed DestroyAll sub-ability on cast Martial Coup, got {:?}",
            destroy_step.effect
        );
    };
    let expected_distinct = FilterProp::DistinctFrom {
        reference: Box::new(TargetFilter::LastCreated),
    };
    assert!(
        destroy_typed.properties.contains(&expected_distinct),
        "cast Martial Coup DestroyAll must carry DistinctFrom {{ LastCreated }}, got {:?}",
        destroy_typed.properties
    );
    assert!(
        !destroy_typed.properties.contains(&FilterProp::Another),
        "cast Martial Coup DestroyAll must not retain FilterProp::Another, got {:?}",
        destroy_typed.properties
    );

    let outcome = runner.cast(spell).x(5).resolve();

    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "expected WaitingFor::Priority, got {:?}",
        outcome.final_waiting_for()
    );

    // CR 701.8a: Prove both victims were destroyed (not exiled or bounced) —
    // check destruction events for both and graveyard destination for the card
    // (the token ceases to exist in the graveyard under CR 704.5d).
    assert!(
        outcome.events().iter().any(|e| matches!(
            e,
            GameEvent::CreatureDestroyed { object_id, .. } if *object_id == preexisting_soldier_token
        )),
        "pre-existing P0 Soldier token must emit CreatureDestroyed on Martial Coup X=5"
    );
    assert!(
        outcome.events().iter().any(|e| matches!(
            e,
            GameEvent::CreatureDestroyed { object_id, .. } if *object_id == opp_bears
        )),
        "opponent's Grizzly Bears must emit CreatureDestroyed on Martial Coup X=5"
    );
    assert!(
        !runner
            .state()
            .battlefield
            .contains(&preexisting_soldier_token),
        "pre-existing P0 Soldier token must leave the battlefield on Martial Coup X=5"
    );
    assert_eq!(
        runner.state().objects[&opp_bears].zone,
        Zone::Graveyard,
        "CR 701.8a: opponent's Grizzly Bears must be in P1's graveyard after destruction"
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
                        && obj.power(Reader::Outside) == Some(1)
                        && obj.toughness(Reader::Outside) == Some(1)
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
            WaitingFor::ChooseDrawStepOrder { ref candidates, .. } => {
                GameAction::ChooseDrawStepPlayer {
                    player: candidates[0],
                }
            }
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
            WaitingFor::ChooseDrawStepOrder { ref candidates, .. } => {
                GameAction::ChooseDrawStepPlayer {
                    player: candidates[0],
                }
            }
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

/// CR 113.6m + CR 611.3b + CR 613.1f: Command the Stage's graveyard upkeep
/// trigger is suppressed while Yixlid Jailer ("Cards in graveyards lose all
/// abilities.") is on the battlefield, and returns at the next qualifying
/// upkeep after the Jailer leaves. In the test arm a Shock kills the Jailer
/// and a second Shock deals noncombat damage to P1; the paired control keeps
/// the Jailer alive and proves the same damage still does not return the card.
#[test]
fn command_the_stage_returns_after_yixlid_jailer_leaves_but_not_while_present() {
    const YIXLID_JAILER_ORACLE: &str = "Cards in graveyards lose all abilities.";

    for remove_jailer in [false, true] {
        let mut scenario = scenario_with_libraries(2);
        scenario.add_basic_land(P0, ManaColor::Red);
        scenario.add_basic_land(P0, ManaColor::Red);
        let cts = add_command_the_stage_in_graveyard(&mut scenario, P0);
        let shock_on_jailer = add_shock(&mut scenario, P0);
        let shock_on_player = add_shock(&mut scenario, P0);
        let jailer = scenario
            .add_creature_from_oracle(P1, "Yixlid Jailer", 2, 1, YIXLID_JAILER_ORACLE)
            .id();
        let mut runner = scenario.build();

        if remove_jailer {
            runner.cast(shock_on_jailer).target_object(jailer).resolve();
            assert_eq!(
                runner.state().objects[&jailer].zone,
                Zone::Graveyard,
                "reach guard: Shock killed the 2/1 Yixlid Jailer"
            );
        } else {
            // Keep the second Shock spell out of the way in the control arm.
            runner.cast(shock_on_jailer).target_player(P1).resolve();
        }
        if remove_jailer {
            runner.cast(shock_on_player).target_player(P1).resolve();
        }
        assert_eq!(
            runner.life(P1),
            18,
            "reach guard: P1 was dealt noncombat damage this turn"
        );
        assert_eq!(runner.state().objects[&cts].zone, Zone::Graveyard);

        advance_to_next_upkeep(&mut runner, P1);
        if remove_jailer {
            assert_eq!(
                runner.state().stack.len(),
                1,
                "Command the Stage must trigger after Yixlid Jailer leaves"
            );
            assert_eq!(runner.state().stack[0].source_id, cts);
            resolve_current_stack(&mut runner);
            assert_idle(&runner);
            assert_eq!(
                runner.state().objects[&cts].zone,
                Zone::Hand,
                "Command the Stage must return to hand at the next upkeep"
            );
        } else {
            assert!(
                runner.state().stack.is_empty(),
                "Yixlid Jailer must suppress Command the Stage's graveyard trigger"
            );
            assert_eq!(
                runner.state().objects[&cts].zone,
                Zone::Graveyard,
                "Command the Stage stays in the graveyard while Jailer remains"
            );
        }
    }
}

/// CR 608.2c + CR 111.1 + CR 707.2 (CopyTokenOf -> ChangeZoneAll Exile):
/// Activating Abyssal Harvester twice through the production pipeline on
/// creature cards put into a graveyard that turn leaves the newly created
/// Nightmare token on the battlefield while exiling the older Nightmare token.
/// Unlike DestroyAll, ChangeZoneAll has no `FilterProp::Another` fallback for
/// created tokens, so reverting the `DistinctFrom { LastCreated }` rewrite
/// causes the second activation to exile its own newly created Nightmare too.
#[test]
fn abyssal_harvester_second_activation_keeps_new_nightmare_and_exiles_older_nightmare() {
    let mut scenario = scenario_with_libraries(2);
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_basic_land(P0, ManaColor::Red);

    let harvester = scenario
        .add_creature_from_oracle(P0, "Abyssal Harvester", 2, 3, ABYSSAL_HARVESTER_ORACLE)
        .with_subtypes(vec!["Demon", "Warlock"])
        .id();
    let shock_1 = add_shock(&mut scenario, P0);
    let shock_2 = add_shock(&mut scenario, P0);
    let bears_1 = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let bears_2 = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();

    let mut runner = scenario.build();

    // Turn 1: Kill Grizzly Bears with Shock so it entered a graveyard this turn,
    // then activate Abyssal Harvester targeting it.
    runner.cast(shock_1).target_object(bears_1).resolve();
    assert_idle(&runner);
    assert_eq!(
        runner.state().objects[&bears_1].zone,
        Zone::Graveyard,
        "REACH: Grizzly Bears must be in graveyard this turn before Harvester activation #1"
    );

    let act_1 = runner
        .activate(harvester, 0)
        .target_object(bears_1)
        .resolve();
    assert_idle(&runner);
    assert_eq!(
        runner.state().objects[&bears_1].zone,
        Zone::Exile,
        "Abyssal Harvester activation #1 must exile Grizzly Bears from the graveyard"
    );
    let nightmares_after_1: Vec<ObjectId> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            runner.state().objects.get(id).is_some_and(|obj| {
                obj.is_token
                    && obj.controller == P0
                    && obj
                        .card_types
                        .subtypes
                        .iter()
                        .any(|s| s.eq_ignore_ascii_case("Nightmare"))
            })
        })
        .collect();
    assert_eq!(
        nightmares_after_1.len(),
        1,
        "activation #1 must leave exactly 1 Nightmare copy token on P0's battlefield, events={:?}",
        act_1.events()
    );
    let nightmare_1 = nightmares_after_1[0];
    assert_eq!(runner.state().objects[&nightmare_1].name, "Grizzly Bears");

    // Advance to P0's next turn (Turn 3 PreCombatMain) so Harvester untaps cleanly.
    advance_to_next_upkeep(&mut runner, P1);
    assert_idle(&runner);
    advance_to_next_upkeep(&mut runner, P0);
    assert_idle(&runner);
    advance_to_phase(&mut runner, Phase::PreCombatMain);
    assert!(
        !runner.state().objects[&harvester].tapped,
        "REACH: Abyssal Harvester must untap on P0's Turn 3"
    );

    // Turn 3: Kill Runeclaw Bear with Shock so it entered a graveyard this turn,
    // then activate Abyssal Harvester a second time targeting it.
    runner.cast(shock_2).target_object(bears_2).resolve();
    assert_idle(&runner);
    assert_eq!(
        runner.state().objects[&bears_2].zone,
        Zone::Graveyard,
        "REACH: Runeclaw Bear must be in graveyard this turn before Harvester activation #2"
    );

    let act_2 = runner
        .activate(harvester, 0)
        .target_object(bears_2)
        .resolve();
    assert_idle(&runner);
    assert_eq!(
        runner.state().objects[&bears_2].zone,
        Zone::Exile,
        "Abyssal Harvester activation #2 must exile Runeclaw Bear from the graveyard"
    );

    // The older Nightmare token must be exiled (verified via ZoneChanged -> Exile
    // event and battlefield removal), while the newly created Nightmare copy of
    // Runeclaw Bear must survive on P0's battlefield.
    assert!(
        act_2.events().iter().any(|e| matches!(
            e,
            GameEvent::ZoneChanged {
                object_id,
                to: Zone::Exile,
                ..
            } if *object_id == nightmare_1
        )),
        "activation #2 must exile the older Nightmare token (nightmare_1={nightmare_1:?}), events={:?}",
        act_2.events()
    );
    assert!(
        !runner.state().battlefield.contains(&nightmare_1),
        "older Nightmare token must no longer be on the battlefield"
    );
    let nightmares_after_2: Vec<ObjectId> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            runner.state().objects.get(id).is_some_and(|obj| {
                obj.is_token
                    && obj.controller == P0
                    && obj
                        .card_types
                        .subtypes
                        .iter()
                        .any(|s| s.eq_ignore_ascii_case("Nightmare"))
            })
        })
        .collect();
    assert_eq!(
        nightmares_after_2.len(),
        1,
        "activation #2 must leave exactly the newly created Nightmare copy on P0's battlefield"
    );
    let nightmare_2 = nightmares_after_2[0];
    assert_ne!(
        nightmare_2, nightmare_1,
        "surviving Nightmare must be the newly created second copy"
    );
    assert_eq!(runner.state().objects[&nightmare_2].name, "Runeclaw Bear");
}

/// CR 102.3 + CR 603.4 + CR 810.2 (Two-Headed Giant):
/// In 4-player Two-Headed Giant (Team A: P0 + P1, Team B: P2 + P3), noncombat
/// damage dealt only to teammate P1 last turn does NOT satisfy Command the
/// Stage's "if an opponent was dealt noncombat damage last turn" — it stays in
/// P0's graveyard. Subsequent noncombat damage to opposing-team player P2 DOES
/// satisfy the condition and returns Command the Stage to P0's hand on the next
/// upkeep.
#[test]
fn command_the_stage_two_headed_giant_teammate_damage_ignored_opposing_team_returns() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in [P0, P1, P2, P3] {
        for _ in 0..10 {
            scenario.add_card_to_library_top(seat, "Filler");
        }
    }
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_basic_land(P0, ManaColor::Red);

    let cts = add_command_the_stage_in_graveyard(&mut scenario, P0);
    let shock_teammate = add_shock(&mut scenario, P0);
    let shock_opponent = add_shock(&mut scenario, P0);
    let mut runner = scenario.build();

    // Turn 1 (Team A's turn, active_player == P0): P0 casts Shock targeting teammate P1.
    runner.cast(shock_teammate).target_player(P1).resolve();
    assert_idle(&runner);
    assert!(
        runner
            .state()
            .damage_dealt_this_turn
            .iter()
            .any(|r| r.target == engine::types::ability::TargetRef::Player(P1) && !r.is_combat),
        "REACH: noncombat damage to teammate P1 must be recorded on Turn 1"
    );

    // Turn 2 (Team B's Upkeep, active_player == P2): teammate-only damage must
    // NOT satisfy "an opponent was dealt noncombat damage last turn" (CR 102.3).
    advance_to_next_upkeep(&mut runner, P2);
    assert!(
        runner
            .state()
            .damage_dealt_last_turn
            .iter()
            .any(|r| r.target == engine::types::ability::TargetRef::Player(P1) && !r.is_combat),
        "REACH: Turn 1 teammate damage record must rotate into damage_dealt_last_turn"
    );
    assert_idle(&runner);
    assert_eq!(
        runner.state().objects[&cts].zone,
        Zone::Graveyard,
        "CR 102.3: teammate-only noncombat damage must leave Command the Stage in P0's graveyard"
    );

    // Turn 2 (Team B's PreCombatMain): pass priority to P0 and Shock opposing-team P2.
    advance_to_phase(&mut runner, Phase::PreCombatMain);
    pass_priority_to(&mut runner, P0);
    runner.cast(shock_opponent).target_player(P2).resolve();
    assert_idle(&runner);

    // Turn 3 (Team A's Upkeep, active_player == P0): opposing-team damage returns
    // Command the Stage from P0's graveyard to P0's hand.
    advance_to_next_upkeep(&mut runner, P0);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "opposing-team noncombat damage last turn must trigger Command the Stage on Turn 3 upkeep"
    );
    assert_eq!(runner.state().stack[0].source_id, cts);
    resolve_current_stack(&mut runner);
    assert_idle(&runner);
    assert_eq!(
        runner.state().objects[&cts].zone,
        Zone::Hand,
        "Command the Stage must return to P0's hand after opposing-team noncombat damage"
    );
}

fn command_the_stage_printed_ref() -> PrintedCardRef {
    PrintedCardRef {
        oracle_id: COMMAND_THE_STAGE_ORACLE_ID.to_owned(),
        face_name: "Command the Stage".to_owned(),
    }
}

/// Synthetic current card database carrying Command the Stage's face parsed from
/// verbatim Oracle text plus its synthesized trigger (same export shape as the
/// `aang_compound_tail` synthetic DB pattern).
fn command_the_stage_restore_db() -> Arc<CardDatabase> {
    let parsed = parse_oracle_text(
        COMMAND_THE_STAGE_ORACLE,
        "Command the Stage",
        &[],
        &["Sorcery".to_owned()],
        &[],
    );
    let mut face = CardFace {
        name: "Command the Stage".to_owned(),
        mana_cost: ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 2,
        },
        card_type: CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Sorcery],
            subtypes: vec![],
        },
        oracle_text: Some(COMMAND_THE_STAGE_ORACLE.to_owned()),
        keywords: vec![],
        abilities: parsed.abilities,
        triggers: parsed.triggers,
        static_abilities: parsed.statics,
        replacements: parsed.replacements,
        parse_warnings: parsed.parse_warnings,
        modal: parsed.modal,
        additional_cost: parsed.additional_cost,
        casting_restrictions: parsed.casting_restrictions,
        casting_options: parsed.casting_options,
        solve_condition: parsed.solve_condition,
        strive_cost: parsed.strive_cost,
        scryfall_oracle_id: Some(COMMAND_THE_STAGE_ORACLE_ID.to_owned()),
        ..Default::default()
    };
    synthesize_all(&mut face);
    assert!(
        !face.triggers.is_empty(),
        "REACH: the synthetic Command the Stage face has its graveyard trigger"
    );
    let mut entries = serde_json::Map::new();
    let mut face_json = serde_json::to_value(face).expect("synthetic face serializes");
    face_json["face_index"] = serde_json::json!(0);
    entries.insert("command the stage".to_owned(), face_json);
    let db = Arc::new(
        CardDatabase::from_json_str(&serde_json::Value::Object(entries).to_string())
            .expect("synthetic Command the Stage export imports"),
    );
    let face = db
        .get_face_by_printed_ref(&command_the_stage_printed_ref())
        .expect("REACH: printed ref resolves in the synthetic restore database");
    assert!(
        !face.triggers.is_empty(),
        "REACH: the database face carries the synthesized Command the Stage trigger"
    );
    db
}

fn restore_through_production(
    value: serde_json::Value,
    db: &Arc<CardDatabase>,
) -> Result<GameState, PersistedRestoreError> {
    let saved: PersistedGameState =
        serde_json::from_value(value).expect("saved payload decodes as PersistedGameState");
    saved
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .and_then(|prepared| {
            prepared.finalize_after_rehydration(|state| {
                rehydrate_game_from_card_db_with_finalization(
                    state,
                    db,
                    CardDbRehydrationFinalization::Defer,
                );
                install_card_db(state, Arc::clone(db));
                Ok(())
            })
        })
}

fn gunzip_fixture(gz: &[u8]) -> serde_json::Value {
    use std::io::Read;
    let mut json = String::new();
    flate2::read::GzDecoder::new(gz)
        .read_to_string(&mut json)
        .expect("fixture .json.gz must inflate to UTF-8 JSON");
    serde_json::from_str(&json).expect("fixture must be JSON")
}

/// Drive a runner through priority passes and empty declarations until the next
/// turn's `WaitingFor::UntapChoice` is reached for `expected_player`.
fn advance_to_untap_choice(runner: &mut GameRunner, expected_player: PlayerId) {
    for _ in 0..160 {
        match runner.state().waiting_for.clone() {
            WaitingFor::UntapChoice { player, .. } if player == expected_player => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while advancing to UntapChoice");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: Vec::new(),
                        bands: Vec::new(),
                    })
                    .expect("declare no attackers while advancing to UntapChoice");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: Vec::new(),
                    })
                    .expect("declare no blockers while advancing to UntapChoice");
            }
            WaitingFor::ChooseDrawStepOrder { ref candidates, .. } => {
                runner
                    .act(GameAction::ChooseDrawStepPlayer {
                        player: candidates[0],
                    })
                    .expect("choose draw step order while advancing to UntapChoice");
            }
            other => panic!("unexpected waiting state while advancing to UntapChoice: {other:?}"),
        }
    }
    panic!("did not reach UntapChoice for {expected_player:?} within step budget");
}

/// After answering `ChooseUntap`, pass priority through the remainder of the
/// untap step until `expected_player`'s upkeep opens (triggers are collected).
fn advance_from_untap_to_upkeep(runner: &mut GameRunner, expected_player: PlayerId) {
    for _ in 0..64 {
        let state = runner.state();
        if state.phase == Phase::Upkeep && state.active_player == expected_player {
            return;
        }
        match state.waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority into upkeep");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: Vec::new(),
                        bands: Vec::new(),
                    })
                    .expect("declare no attackers while advancing to upkeep");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: Vec::new(),
                    })
                    .expect("declare no blockers while advancing to upkeep");
            }
            WaitingFor::ChooseDrawStepOrder { ref candidates, .. } => {
                runner
                    .act(GameAction::ChooseDrawStepPlayer {
                        player: candidates[0],
                    })
                    .expect("choose draw step order while advancing to upkeep");
            }
            other => panic!("unexpected waiting state while advancing to upkeep: {other:?}"),
        }
    }
    panic!("did not reach upkeep for {expected_player:?} within step budget");
}

/// Current-head board at P1's first `UntapChoice` prompt: Command the Stage sits
/// in P0's graveyard with its current printed face, P1 has three untapped Islands
/// + Vedalken Shackles holding P0's 2/2, and (when `with_shock`) P0 cast Shock at
///   P1 on turn 1 so the prior-turn noncombat damage ledger is populated.
fn untap_prompt_board(with_shock: bool) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = scenario_with_libraries(2);
    for _ in 0..3 {
        scenario.add_basic_land(P1, ManaColor::Blue);
    }
    let cts = add_command_the_stage_in_graveyard(&mut scenario, P0);
    let shock = with_shock.then(|| add_shock(&mut scenario, P0));
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let shackles = scenario
        .add_artifact_from_oracle(P1, "Vedalken Shackles", VEDALKEN_SHACKLES_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![],
            generic: 3,
        })
        .id();
    scenario.with_mana_pool(P0, vec![mana(ManaType::Red)]);
    scenario.with_mana_pool(P1, vec![mana(ManaType::Blue), mana(ManaType::Blue)]);
    let mut runner = scenario.build();
    {
        let printed_ref = command_the_stage_printed_ref();
        let command = runner
            .state_mut()
            .objects
            .get_mut(&cts)
            .expect("Command the Stage was seeded in the graveyard");
        command.printed_ref = Some(printed_ref.clone());
        command.base_printed_ref = Some(printed_ref);
    }

    if let Some(shock) = shock {
        runner.cast(shock).target_player(P1).resolve();
        assert_eq!(
            runner.state().players[1].life,
            18,
            "REACH: Shock dealt 2 noncombat damage to P1"
        );
        assert!(
            !runner.state().damage_dealt_this_turn.is_empty(),
            "REACH: Shock damage is recorded in damage_dealt_this_turn"
        );
        assert_idle(&runner);
    }

    pass_priority_to(&mut runner, P1);
    runner.activate(shackles, 0).target_object(bear).resolve();
    assert!(
        runner.state().objects[&shackles].tapped,
        "REACH: P1 activated Vedalken Shackles"
    );
    assert_eq!(
        runner.state().objects[&bear].controller,
        P1,
        "REACH: Shackles took control of the 2/2 creature"
    );
    assert_idle(&runner);

    advance_to_untap_choice(&mut runner, P1);
    let WaitingFor::UntapChoice {
        player, candidates, ..
    } = &runner.state().waiting_for
    else {
        panic!("expected P1's UntapChoice prompt");
    };
    assert_eq!(*player, P1);
    assert_eq!(candidates, &vec![shackles]);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::Untap);
    (runner, cts, shackles)
}

/// CR 113.6m + CR 120.1 + CR 120.2b + CR 500.1 + CR 603.4 + CR 514.2 (F1-A):
/// the unedited released v0.145.0 save at P1's `UntapChoice` prompt was produced
/// by loading Command the Stage through the released card database and casting
/// it (its Cadet token was then taken by Vedalken Shackles), so the saved face
/// retains the released parsed abilities and `unparsed_condition` upkeep trigger
/// with its `printed_ref`. Current card-DB rehydration installs the new
/// graveyard trigger on that `printed_ref`, so restore refuses the save with the
/// explicit missing-history error instead of fabricating a quiet prior turn.
#[test]
fn released_v0_145_save_at_untap_prompt_is_refused_for_command_the_stage() {
    let raw = gunzip_fixture(include_bytes!(
        "../fixtures/legacy_saves/v0_145_0/command_the_stage_untap_prompt.json.gz"
    ));
    assert!(
        raw["state"].get("damage_dealt_last_turn").is_none(),
        "REACH: the released v0.145.0 writer omitted damage_dealt_last_turn"
    );
    assert_eq!(
        raw["state"]["waiting_for"]["type"],
        serde_json::json!("UntapChoice"),
        "REACH: the released save is at P1's UntapChoice prompt"
    );
    let command_objects: Vec<&serde_json::Value> = raw["state"]["objects"]
        .as_object()
        .expect("saved objects map")
        .values()
        .filter(|object| {
            object["name"] == serde_json::json!("Command the Stage")
                && object["zone"] == serde_json::json!("Graveyard")
                && object["owner"] == serde_json::json!(0)
        })
        .collect();
    assert_eq!(
        command_objects.len(),
        1,
        "REACH: Command the Stage is in P0's graveyard in the released save"
    );
    let saved_command = command_objects[0];
    assert_eq!(
        saved_command["printed_ref"]["oracle_id"],
        serde_json::json!(COMMAND_THE_STAGE_ORACLE_ID)
    );
    assert_eq!(
        saved_command["printed_ref"]["face_name"],
        serde_json::json!("Command the Stage")
    );
    assert!(
        saved_command["abilities"]
            .as_array()
            .is_some_and(|abilities| !abilities.is_empty()),
        "REACH: released v0.145.0 loaded and cast Command the Stage, saving its parsed cast face"
    );
    let saved_triggers = saved_command["trigger_definitions"]
        .as_array()
        .expect("saved Command the Stage trigger definitions array");
    assert!(
        !saved_triggers.is_empty(),
        "REACH: released v0.145.0 saved its parsed upkeep trigger definition"
    );
    assert!(
        serde_json::to_string(saved_triggers)
            .expect("saved trigger definitions serialize")
            .contains("unparsed_condition"),
        "REACH: the released parsed face carries its old unparsed_condition trigger; current rehydration replaces it via printed_ref"
    );
    let cadets: Vec<&serde_json::Value> = raw["state"]["objects"]
        .as_object()
        .expect("saved objects map")
        .values()
        .filter(|object| {
            object["name"] == serde_json::json!("Cadet")
                && object["zone"] == serde_json::json!("Battlefield")
                && object["owner"] == serde_json::json!(0)
                && object["controller"] == serde_json::json!(1)
        })
        .collect();
    assert_eq!(
        cadets.len(),
        1,
        "REACH: the released cast's Cadet token exists on the battlefield under P1 after Vedalken Shackles took it"
    );
    assert_eq!(
        cadets[0]["power"],
        serde_json::json!(3),
        "REACH: the released v0.145.0 face put the +1/+1 counter on the Cadet (3/3), leaving it takeable by three-Island Shackles"
    );
    assert_eq!(cadets[0]["toughness"], serde_json::json!(3));

    let db = command_the_stage_restore_db();
    let error = restore_through_production(raw, &db)
        .expect_err("the released save cannot prove last-turn damage history");
    assert!(
        matches!(
            &error,
            PersistedRestoreError::LegacyLastTurnDamageHistoryNotRestorable
        ),
        "expected LegacyLastTurnDamageHistoryNotRestorable, got {error:?}"
    );
    assert!(
        error
            .to_string()
            .starts_with("RESTORE_INCOMPATIBLE_LAST_TURN_DAMAGE_HISTORY:"),
        "{error}"
    );
}

/// CR 113.6m + CR 120.2b + CR 500.1 + CR 603.4 + CR 514.2 (F1-B): a current-format
/// save at the same P1 `UntapChoice` prompt carries the explicit Shock record in
/// `damage_dealt_last_turn`, restores through production rehydration, and returns
/// Command the Stage from P0's graveyard to P0's hand at P1's upkeep.
#[test]
fn current_format_save_at_the_same_untap_prompt_restores_and_returns_command_the_stage() {
    let (runner, cts, shackles) = untap_prompt_board(true);
    let saved =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).expect("save");
    let ledger = saved["state"]["damage_dealt_last_turn"]
        .as_array()
        .expect("current writer always serializes damage_dealt_last_turn");
    assert!(
        ledger.iter().any(|record| {
            record["amount"] == serde_json::json!(2)
                && record["is_combat"] == serde_json::json!(false)
        }),
        "REACH: the current-format save carries the Shock record, got {ledger:?}"
    );
    assert_eq!(
        saved["state"]["waiting_for"]["type"],
        serde_json::json!("UntapChoice")
    );

    let db = command_the_stage_restore_db();
    let restored = restore_through_production(saved, &db)
        .expect("current-format save restores with a present damage ledger");
    assert!(
        restored.damage_dealt_last_turn.iter().any(|record| {
            record.target == TargetRef::Player(P1) && record.amount == 2 && !record.is_combat
        }),
        "REACH: restored ledger still holds the Shock record"
    );
    let WaitingFor::UntapChoice {
        player, candidates, ..
    } = &restored.waiting_for
    else {
        panic!(
            "expected restored UntapChoice prompt, got {:?}",
            restored.waiting_for
        );
    };
    assert_eq!(*player, P1);
    assert_eq!(candidates, &vec![shackles]);

    let mut runner = GameRunner::from_state(restored);
    runner
        .act(GameAction::ChooseUntap {
            object_id: shackles,
            untap: false,
        })
        .expect("answer P1's UntapChoice");
    advance_from_untap_to_upkeep(&mut runner, P1);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Command the Stage must trigger at the beginning of P1's upkeep"
    );
    assert_eq!(runner.state().stack[0].source_id, cts);
    assert!(matches!(
        runner.state().stack[0].kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    resolve_current_stack(&mut runner);
    assert_idle(&runner);
    assert_eq!(
        runner.state().objects[&cts].zone,
        Zone::Hand,
        "Command the Stage must return from P0's graveyard to P0's hand"
    );
}

/// CR 113.6m + CR 120.2b + CR 603.4 (F1-C): a current-format quiet-turn save at
/// the same prompt serializes an explicit empty `"damage_dealt_last_turn": []`,
/// restores normally, and does not return Command the Stage at P1's upkeep.
#[test]
fn current_format_quiet_turn_save_is_not_treated_as_unavailable_history() {
    let (runner, cts, shackles) = untap_prompt_board(false);
    let saved =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).expect("save");
    assert_eq!(
        saved["state"].get("damage_dealt_last_turn"),
        Some(&serde_json::json!([])),
        "REACH: a quiet current-format turn writes an explicit empty ledger"
    );
    assert_eq!(
        saved["state"]["waiting_for"]["type"],
        serde_json::json!("UntapChoice")
    );

    let db = command_the_stage_restore_db();
    let restored = restore_through_production(saved, &db)
        .expect("a recorded quiet turn is not unavailable history");
    assert!(restored.damage_dealt_last_turn.is_empty());
    let WaitingFor::UntapChoice {
        player, candidates, ..
    } = &restored.waiting_for
    else {
        panic!(
            "expected restored UntapChoice prompt, got {:?}",
            restored.waiting_for
        );
    };
    assert_eq!(*player, P1);
    assert_eq!(candidates, &vec![shackles]);

    let mut runner = GameRunner::from_state(restored);
    runner
        .act(GameAction::ChooseUntap {
            object_id: shackles,
            untap: false,
        })
        .expect("answer P1's UntapChoice");
    advance_from_untap_to_upkeep(&mut runner, P1);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert!(
        !runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == cts),
        "a recorded quiet prior turn must not trigger Command the Stage"
    );
    resolve_current_stack(&mut runner);
    assert_idle(&runner);
    assert_eq!(
        runner.state().objects[&cts].zone,
        Zone::Graveyard,
        "Command the Stage must remain in the graveyard after a quiet prior turn"
    );
}

/// CR 120.1 + CR 500.1 + CR 603.4 (F1-D): an unedited pre-field released v0.143.0
/// save with no LastTurn reader still restores through the same production
/// rehydration path, even though the restore database contains Command the Stage.
#[test]
fn legacy_save_missing_last_turn_history_without_a_reader_still_restores() {
    let raw = gunzip_fixture(include_bytes!(
        "../fixtures/legacy_saves/v0_143_0/sprout_swarm_after_collapse.json.gz"
    ));
    assert!(
        raw["state"].get("damage_dealt_last_turn").is_none(),
        "REACH: the released v0.143.0 writer omitted damage_dealt_last_turn"
    );
    let db = command_the_stage_restore_db();
    let restored = restore_through_production(raw, &db)
        .expect("a legacy save without a last-turn damage reader still restores");
    assert!(
        matches!(&restored.waiting_for, WaitingFor::Priority { player } if *player == P0),
        "expected P0 priority after restoring the v0.143.0 save, got {:?}",
        restored.waiting_for
    );
    assert_eq!(restored.phase, Phase::BeginCombat);
    let saprolings = restored
        .battlefield
        .iter()
        .filter(|id| {
            restored.objects.get(id).is_some_and(|object| {
                object.controller == P0
                    && object.card_types.subtypes.iter().any(|s| s == "Saproling")
            })
        })
        .count();
    assert_eq!(
        saprolings, 209,
        "REACH: the restored post-collapse board is intact"
    );
}

/// Shared fixture for F1-E: a coherent staged payment transaction produced through
/// the production cast/optional/replacement flow (Zoraline, Cosmos Caller paying
/// with Blood Pet under two graveyard-exile replacements), with an uninvolved
/// player conceding so the live recovery checkpoint is stored.
fn staged_payment_checkpoint_save() -> serde_json::Value {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Blood Pet", 1, 1, "Sacrifice this creature: Add {B}.");
    scenario.add_basic_land(P0, ManaColor::White);
    scenario.add_enchantment_from_oracle(
        P1,
        "Rest in Peace",
        "When this enchantment enters, exile all graveyards.\nIf a card or token would be put into a graveyard from anywhere, exile it instead.",
    );
    scenario.add_enchantment_from_oracle(
        P1,
        "Leyline of the Void",
        "If this card is in your opening hand, you may begin the game with it on the battlefield.\nIf a card would be put into an opponent's graveyard from anywhere, exile it instead.",
    );
    let zoraline = scenario
        .add_creature_to_hand(P0, "Zoraline, Cosmos Caller", 3, 3)
        .as_legendary()
        .with_subtypes(vec!["Bat", "Cleric"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White, ManaCostShard::Black],
            generic: 1,
        })
        .from_oracle_text_with_keywords(&["Flying", "Vigilance"], ZORALINE_ORACLE_WITH_KEYWORDS)
        .id();
    scenario.with_mana_pool(
        P0,
        vec![
            mana(ManaType::White),
            mana(ManaType::Black),
            mana(ManaType::Colorless),
        ],
    );
    let mut runner = scenario.build();
    runner
        .cast(zoraline)
        .commit()
        .stop_at_optional()
        .resolve()
        .assert_zone(&[zoraline], Zone::Battlefield);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    // CR 605.3a + CR 616.1: paying with Blood Pet pauses at the exile replacements.
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept Zoraline's optional payment");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice {
            player: P0,
            candidate_count: 2,
            ..
        }
    ));

    // CR 104.3a: an uninvolved player may concede during this prompt; the staged
    // payment preserves its accepted prefix in a recovery checkpoint.
    let departing = P2;
    apply(
        runner.state_mut(),
        departing,
        GameAction::Concede {
            player_id: departing,
        },
    )
    .expect("uninvolved player concedes during the staged payment");
    assert!(
        runner
            .state()
            .payment_transaction
            .as_deref()
            .and_then(|transaction| transaction.recovered.as_deref())
            .is_some(),
        "REACH: the staged payment carries a recovery checkpoint"
    );

    // Put Command the Stage in the recovery checkpoint's graveyard only, with the
    // real printed ref and no saved trigger definitions (current-DB rehydration
    // will install the graveyard trigger).
    let checkpoint = runner
        .state_mut()
        .payment_transaction
        .as_deref_mut()
        .and_then(|transaction| transaction.recovered.as_deref_mut())
        .expect("staged payment checkpoint");
    let checkpoint_command = create_object(
        &mut checkpoint.state,
        CardId(9_999),
        P0,
        "Command the Stage".to_owned(),
        Zone::Graveyard,
    );
    let printed_ref = command_the_stage_printed_ref();
    {
        let object = checkpoint
            .state
            .objects
            .get_mut(&checkpoint_command)
            .expect("checkpoint Command the Stage object");
        object.printed_ref = Some(printed_ref.clone());
        object.base_printed_ref = Some(printed_ref);
        assert!(
            object.trigger_definitions.iter_all().next().is_none(),
            "REACH: the checkpoint object starts with no saved trigger definitions"
        );
    }

    serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("staged payment save serializes")
}

/// CR 120.1 + CR 120.2b + CR 500.1 + CR 603.4 + CR 514.2 (F1-E): a missing
/// prior-turn damage ledger refuses the save when the only LastTurn reader is a
/// rehydrated Command the Stage face in the recovery checkpoint, even though the
/// main state has no reader; a paired explicit-`[]` payload restores normally.
#[test]
fn legacy_save_with_reader_only_in_recovery_checkpoint_is_refused() {
    let saved = staged_payment_checkpoint_save();
    assert!(
        saved["state"].get("damage_dealt_last_turn").is_some()
            && saved["state"]["payment_transaction"]["recovered"]["state"]
                .get("damage_dealt_last_turn")
                .is_some(),
        "REACH: the current writer emitted explicit ledgers in both payloads"
    );

    let db = command_the_stage_restore_db();
    let restore = |value: serde_json::Value| restore_through_production(value, &db);

    // Paired control: explicit recorded quiet turns in both payloads restore.
    restore(saved.clone()).expect("a staged payment with recorded history restores");

    for (label, outer_present, checkpoint_present) in [
        ("both missing", false, false),
        ("outer missing, checkpoint recorded", false, true),
        ("outer recorded, checkpoint missing", true, false),
    ] {
        let mut value = saved.clone();
        if !outer_present {
            assert!(
                value["state"]
                    .as_object_mut()
                    .expect("outer state object")
                    .remove("damage_dealt_last_turn")
                    .is_some(),
                "{label}: outer ledger present before removal"
            );
        }
        if !checkpoint_present {
            assert!(
                value["state"]["payment_transaction"]["recovered"]["state"]
                    .as_object_mut()
                    .expect("checkpoint state object")
                    .remove("damage_dealt_last_turn")
                    .is_some(),
                "{label}: checkpoint ledger present before removal"
            );
        }
        let error = restore(value)
            .expect_err("a missing ledger with a checkpoint LastTurn reader must refuse");
        assert!(
            matches!(
                &error,
                PersistedRestoreError::LegacyLastTurnDamageHistoryNotRestorable
            ),
            "{label}: expected LegacyLastTurnDamageHistoryNotRestorable, got {error:?}"
        );
        assert!(
            error
                .to_string()
                .starts_with("RESTORE_INCOMPATIBLE_LAST_TURN_DAMAGE_HISTORY:"),
            "{label}: {error}"
        );
    }
}
