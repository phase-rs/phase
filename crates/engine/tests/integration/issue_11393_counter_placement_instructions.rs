//! #11393 (part 1): batched "Whenever you put one or more counters on …"
//! triggers fire once per INSTRUCTION and recipient (CR 603.2c + CR 608.2c).
//!
//! `GameEvent::CounterAdded` carries the lead of the instruction that put the
//! counters (`instruction_lead`), so two placements of one resolution that
//! came from different instructions are two events, while the kinds of one
//! counter list ("Put a +1/+1 counter and a lifelink counter on target
//! creature"), the rounds of a counted repeat ("For each …, put …"), one
//! ballot of "For each war vote, put …" and one reward of "for each flip you
//! won" stay one event per recipient.
//!
//! Every card is staged from its verbatim Oracle text (MTGJSON
//! `AtomicCards.json` 5.3.0+20261123) and driven through the real cast,
//! activation and trigger pipeline.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameRng, RandomDraw, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::KeywordKind;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use rand::Rng;
use std::collections::HashSet;

const COMMON_BOND: &str =
    "Put a +1/+1 counter on target creature.\nPut a +1/+1 counter on target creature.";
const GENEROUS_PATRON: &str = "When this creature enters, support 2. (Put a +1/+1 counter on each of up to two other target creatures.)\nWhenever you put one or more counters on a creature you don't control, draw a card.";
const UNEXPECTED_FANGS: &str = "Put a +1/+1 counter and a lifelink counter on target creature.";
const GIFT_OF_THE_VIPER: &str =
    "Put a +1/+1 counter, a reach counter, and a deathtouch counter on target creature. Untap it.";
const STALWART_SUCCESSOR: &str = "Menace (This creature can't be blocked except by two or more creatures.)\nWhenever one or more counters are put on a creature you control, if it's the first time counters have been put on that creature this turn, put a +1/+1 counter on that creature.";
const DANNY_PINK: &str = "Mentor (Whenever this creature attacks, put a +1/+1 counter on target attacking creature with lesser power.)\nCreatures you control have \"Whenever one or more counters are put on this creature for the first time each turn, draw a card.\"";
const ARAGORN_COMPANY_LEADER: &str = "Whenever the Ring tempts you, if you chose a creature other than Aragorn as your Ring-bearer, put your choice of a counter from among first strike, vigilance, deathtouch, and lifelink on Aragorn.\nWhenever you put one or more counters on Aragorn, put one of each of those kinds of counters on up to one other target creature.";
const STUPOR: &str = "Target opponent discards a card at random, then discards a card.";
const TINYBONES_POCKET_NUISANCE: &str = "When Tinybones enters, each opponent discards a card.\nWhenever a player discards one or more cards, Tinybones deals 1 damage to each opponent.";
const VRASKA_REGAL_GORGON: &str = "[+2]: Put a +1/+1 counter on up to one target creature. That creature gains menace until end of turn.\n[\u{2212}3]: Destroy target creature.\n[\u{2212}10]: For each creature card in your graveyard, put a +1/+1 counter on each creature you control.";
const ALL_WILL_BE_ONE: &str = "Whenever you put one or more counters on a permanent or player, this enchantment deals that much damage to target opponent, creature an opponent controls, or planeswalker an opponent controls.";
const HARDENED_SCALES: &str = "If one or more +1/+1 counters would be put on a creature you control, that many plus one +1/+1 counters are put on it instead.";
const BRANCHING_EVOLUTION: &str = "If one or more +1/+1 counters would be put on a creature you control, twice that many +1/+1 counters are put on that creature instead.";
const ICH_TEKIK: &str = "When Ich-Tekik enters, create a 3/3 colorless Phyrexian Golem artifact creature token.\nWhenever an artifact is put into a graveyard from the battlefield, put a +1/+1 counter on Ich-Tekik and a +1/+1 counter on each Golem you control.\nPartner (You can have two commanders if both have partner.)";
const MASKWOOD_NEXUS: &str = "Creatures you control are every creature type. The same is true for creature spells you control and creature cards you own that aren't on the battlefield.\n{3}, {T}: Create a 2/2 blue Shapeshifter creature token with changeling. (It is every creature type.)";
const SHATTER: &str = "Destroy target artifact.";
const SOL_RING: &str = "{T}: Add {C}{C}.";
const LIFECRAFTERS_GIFT: &str = "Put a +1/+1 counter on target creature, then put a +1/+1 counter on each creature you control with a +1/+1 counter on it.";
const GROWTH_CURVE: &str = "Put a +1/+1 counter on target creature you control, then double the number of +1/+1 counters on that creature.";
const FELOTHAR: &str = "Menace, trample, lifelink\nWill of the council \u{2014} At the beginning of combat on your turn, starting with you, each player votes for war or peace. For each war vote, put a +1/+1 counter on Felothar. For each peace vote, you draw a card and lose 1 life. Felothar attacks a player who voted for war this turn each combat if able.";
const CRAZED_FIRECAT: &str = "When this creature enters, flip a coin until you lose a flip. Put a +1/+1 counter on this creature for each flip you won.";

const W: bool = true;
const L: bool = false;

fn lifelink() -> CounterType {
    CounterType::Keyword(KeywordKind::Lifelink)
}

/// `DamageDealt` amounts to P1, one entry per event: `[2]` is one firing of
/// 2, `[1, 1]` two firings of 1.
fn damage_to_p1(events: &[GameEvent]) -> Vec<u32> {
    events
        .iter()
        .filter_map(|e| match e {
            GameEvent::DamageDealt {
                target: TargetRef::Player(p),
                amount,
                ..
            } if *p == P1 => Some(*amount),
            _ => None,
        })
        .collect()
}

fn plus_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn counters_of(runner: &GameRunner, id: ObjectId, kind: CounterType) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&kind)
        .copied()
        .unwrap_or(0)
}

/// A seed whose first `RandomDraw::Outcome` draws are exactly `outcomes`
/// (pattern of `coin_flip_until_loss_loop.rs`).
fn seed_for(outcomes: &[bool]) -> u64 {
    (0..100_000)
        .find(|&seed| {
            let mut rng = GameRng::seed_from_u64(seed);
            outcomes
                .iter()
                .all(|&won| rng.draw(RandomDraw::Outcome).random_bool(0.5) == won)
        })
        .expect("the bounded seed search must find the required outcome sequence")
}

/// Pin the next coin draws. Call after the trigger is on the stack and before
/// it resolves.
fn pin(runner: &mut GameRunner, outcomes: &[bool]) {
    let seed = seed_for(outcomes);
    let state = runner.state_mut();
    state.rng_seed = seed;
    state.rng = GameRng::seed_from_u64(seed);
}

fn flips(events: &[GameEvent]) -> Vec<(PlayerId, bool)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CoinFlipped { player_id, won, .. } => Some((*player_id, *won)),
            _ => None,
        })
        .collect()
}

/// What a manual drive saw.
#[derive(Default)]
struct Drive {
    events: Vec<GameEvent>,
    replacement_choices: usize,
    vote_choices: usize,
}

/// Drive the game until the stack is empty and no prompt is open, answering
/// every prompt with a fixed policy: a replacement-order choice with index 0
/// (CR 616.1) only in a replacement test, a declared trigger target, and a vote
/// with the next entry of `votes`. Panics on any other prompt, so a test can
/// never pass by silently skipping one.
fn drive(
    runner: &mut GameRunner,
    prefer: &[TargetRef],
    votes: &[&str],
    replacement_index: Option<usize>,
) -> Drive {
    let mut seen = Drive::default();
    let mut votes = votes.iter();
    for _ in 0..128 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { triggers, .. }
                if triggers
                    .iter()
                    .all(|trigger| trigger.source_name == "All Will Be One") =>
            {
                let result = runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("the All Will Be One triggers can be ordered");
                seen.events.extend(result.events);
            }
            WaitingFor::ReplacementChoice { .. } => {
                let index = replacement_index.expect("unexpected replacement choice");
                seen.replacement_choices += 1;
                let result = runner
                    .act(GameAction::ChooseReplacement { index })
                    .expect("the replacement-order choice is accepted");
                seen.events.extend(result.events);
            }
            WaitingFor::VoteChoice { .. } => {
                let choice = votes
                    .next()
                    .unwrap_or_else(|| panic!("a vote was asked but none was declared"));
                seen.vote_choices += 1;
                let result = runner
                    .act(GameAction::ChooseOption {
                        choice: (*choice).to_string(),
                    })
                    .expect("the vote is accepted");
                seen.events.extend(result.events);
            }
            WaitingFor::TriggerTargetSelection {
                target_slots,
                selection,
                ..
            } => {
                let slot = &target_slots[selection.current_slot];
                let target = prefer
                    .iter()
                    .find(|t| slot.legal_targets.contains(t))
                    .cloned()
                    .expect("the declared trigger target is legal");
                let result = runner
                    .act(GameAction::ChooseTarget {
                        target: Some(target),
                    })
                    .expect("the trigger target is accepted");
                seen.events.extend(result.events);
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                let passed = runner
                    .pass_holding_team()
                    .expect("passing priority is accepted");
                seen.events.extend(passed);
            }
            WaitingFor::Priority { .. } => return seen,
            other => panic!("the drive does not answer {other:?}"),
        }
    }
    panic!("the drive did not settle");
}

/// A scenario in P0's precombat main phase with filler cards in P0's library,
/// so draws never deck P0.
fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Filler A", "Filler B", "Filler C", "Filler D"]);
    scenario
}

// ===========================================================================
// V1 — two instructions on one object are two events
// ===========================================================================

/// Common Bond, both targets the same opposing creature, Generous Patron on
/// the battlefield. "Put a +1/+1 counter on target creature." twice is two
/// instructions (CR 608.2c, the card's ruling: "the word 'target' is used
/// twice"), so two events and two draws (CR 603.2c).
///
/// Red on the base (one firing, one card): both placements carried no
/// instruction lead and grouped by recipient alone.
#[test]
fn common_bond_same_creature_draws_twice() {
    let mut scenario = main_phase();
    scenario.add_creature_from_oracle(P0, "Generous Patron", 1, 4, GENEROUS_PATRON);
    let bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let bond = scenario
        .add_spell_to_hand_from_oracle(P0, "Common Bond", true, COMMON_BOND)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();

    let out = runner.cast(bond).target_objects(&[bear, bear]).resolve();

    assert_eq!(
        out.counters(bear, CounterType::Plus1Plus1),
        2,
        "reach: both instructions put their counter on the same creature"
    );
    out.assert_hand_drawn(P0, 2);
}

// ===========================================================================
// V2 — one instruction with several nodes stays one event
// ===========================================================================

/// Unexpected Fangs on an opposing creature, Generous Patron on the
/// battlefield: one instruction (CR 608.2c), one event, one card.
#[test]
fn one_instruction_two_kinds_draws_once() {
    let mut scenario = main_phase();
    scenario.add_creature_from_oracle(P0, "Generous Patron", 1, 4, GENEROUS_PATRON);
    let bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let fangs = scenario
        .add_spell_to_hand_from_oracle(P0, "Unexpected Fangs", true, UNEXPECTED_FANGS)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();

    let out = runner.cast(fangs).target_object(bear).resolve();

    assert_eq!(
        out.counters(bear, CounterType::Plus1Plus1),
        1,
        "reach: +1/+1"
    );
    assert_eq!(out.counters(bear, lifelink()), 1, "reach: lifelink");
    out.assert_hand_drawn(P0, 1);
}

/// CR 608.2c + CR 603.2c: a save written before placement grouping does
/// not record whether an unmarked node starts an instruction of its own.
/// Preserve that save's previous grouping, and keep the boundaries of
/// current saves across the very same restore path.
#[test]
fn saved_counter_spell_preserves_its_instruction_grouping() {
    use engine::types::game_state::PersistedGameState;

    for (name, oracle, target_count, legacy, expected_draws) in [
        ("Unexpected Fangs", UNEXPECTED_FANGS, 1, true, 1),
        ("Unexpected Fangs", UNEXPECTED_FANGS, 1, false, 1),
        ("Common Bond", COMMON_BOND, 2, false, 2),
    ] {
        let mut scenario = main_phase();
        scenario.add_creature_from_oracle(P0, "Generous Patron", 1, 4, GENEROUS_PATRON);
        let bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, name, true, oracle)
            .with_mana_cost(ManaCost::generic(0))
            .id();
        let mut runner = scenario.build();
        runner
            .cast(spell)
            .target_objects(&vec![bear; target_count])
            .commit();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(runner.state().stack.len(), 1, "{name} has been announced");

        for trusted in [false, true] {
            let mut saved = if trusted {
                serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap()
            } else {
                serde_json::to_value(runner.state()).unwrap()
            };
            let wire_state = if trusted {
                &mut saved["state"]
            } else {
                &mut saved
            };
            let root = &mut wire_state["stack"][0]["kind"]["data"]["ability"];
            if legacy {
                // An old Fangs writer omitted Own on both nodes. This is
                // executable stack data, distinct from the printed face.
                root.as_object_mut().unwrap().remove("instruction_join");
                root["sub_ability"]
                    .as_object_mut()
                    .unwrap()
                    .remove("instruction_join");
            } else {
                assert_eq!(root["instruction_join"], "Own");
                assert_eq!(
                    root["sub_ability"]["instruction_join"],
                    if target_count == 1 { "ListSlot" } else { "Own" }
                );
            }

            let mut restored = restore_counter_board(saved);
            let before = restored.state().players[0].hand.len();
            let seen = drive(&mut restored, &[], &[], None);

            assert_eq!(
                plus_counters(&restored, bear),
                target_count as u32,
                "{name}"
            );
            if target_count == 1 {
                assert_eq!(counters_of(&restored, bear, lifelink()), 1, "{name}");
            }
            let drawn = seen
                .events
                .iter()
                .filter(|event| matches!(event, GameEvent::CardDrawn { player_id: P0, .. }))
                .count();
            assert_eq!(
                drawn, expected_draws,
                "{name}, legacy={legacy}, trusted={trusted}"
            );
            assert_eq!(restored.state().players[0].hand.len(), before + drawn);
        }
    }
}

fn restore_counter_board(saved: serde_json::Value) -> GameRunner {
    use engine::game::{
        rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
    };
    use engine::types::game_state::{PersistedGameState, PersistedRestoreFinalization};

    let persisted: PersistedGameState = serde_json::from_value(saved).unwrap();
    let state = persisted
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("the pending ability restores")
        .finalize_after_rehydration(|state| {
            let database = super::support::shared_card_db().expect("test card fixture");
            rehydrate_game_from_card_db_with_finalization(
                state,
                database,
                CardDbRehydrationFinalization::Defer,
            );
            Ok(())
        })
        .expect("the restored board rehydrates");
    GameRunner::from_state(state)
}

/// CR 608.2c + CR 603.2c: an older save can hold a choice whose branches
/// will be compiled only when the player answers. The in-flight resolution
/// still owns their counter grouping after restoring the game.
#[test]
fn saved_elspeth_choice_keeps_both_counters_together() {
    use engine::types::game_state::{CastPaymentMode, PersistedGameState};

    const ELSPETH_PLUS_ONE: &str = "[+1]: Choose up to one target creature. Put a +1/+1 counter and a counter from among flying, first strike, lifelink, or vigilance on it.";
    let mut scenario = main_phase();
    scenario.add_creature_from_oracle(P0, "Generous Patron", 1, 4, GENEROUS_PATRON);
    let bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let elspeth = scenario
        .add_planeswalker_from_oracle(P0, "Elspeth Resplendent", "Elspeth", 5, ELSPETH_PLUS_ONE)
        .id();
    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: elspeth,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Elspeth can activate");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ));
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(bear)],
        })
        .expect("the opposing bear is a legal target");
    for _ in 0..4 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseOneOfBranch { .. }
        ) {
            break;
        }
        runner
            .pass_holding_team()
            .expect("passing priority reaches the branch");
    }
    let WaitingFor::ChooseOneOfBranch {
        branch_descriptions,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("Elspeth reached no counter-kind choice");
    };
    let flying = branch_descriptions
        .iter()
        .position(|description| description.to_ascii_lowercase().contains("flying"))
        .expect("the printed flying option is available");
    assert!(runner.state().resolving_stack_entry.is_some());

    let mut saved =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    let state = &mut saved["state"];
    let carrier = &mut state["resolving_stack_entry"]["kind"]["data"]["ability"];
    assert_eq!(
        carrier
            .as_object_mut()
            .unwrap()
            .remove("instruction_join")
            .unwrap(),
        "Own"
    );
    let branch = &mut state["waiting_for"]["data"]["branches"][flying]["sub_ability"];
    assert_eq!(
        branch
            .as_object_mut()
            .unwrap()
            .remove("instruction_join")
            .unwrap(),
        "ListSlot"
    );

    let mut restored = restore_counter_board(saved);
    let before = restored.state().players[0].hand.len();
    let response = restored
        .act(GameAction::ChooseBranch { index: flying })
        .expect("the restored flying branch is answerable");
    let following = drive(&mut restored, &[], &[], None);
    let drawn = response
        .events
        .iter()
        .chain(&following.events)
        .filter(|event| matches!(event, GameEvent::CardDrawn { player_id: P0, .. }))
        .count();
    assert_eq!(plus_counters(&restored, bear), 1);
    assert_eq!(
        counters_of(&restored, bear, CounterType::Keyword(KeywordKind::Flying)),
        1
    );
    assert_eq!(drawn, 1);
    assert_eq!(restored.state().players[0].hand.len(), before + 1);
}

// ===========================================================================
// V3 — different recipients fire once each (guard, not evidence for the fix)
// ===========================================================================

/// Generous Patron's support 2 on two different opposing creatures: one
/// instruction, two recipients, two firings (ruling 2018-06-08). Green on the
/// base and with the fix; it guards the recipient half of the grouping key.
#[test]
fn support_two_opposing_creatures_draws_twice() {
    let mut scenario = main_phase();
    let first = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let second = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let patron = scenario
        .add_creature_to_hand_from_oracle(P0, "Generous Patron", 1, 4, GENEROUS_PATRON)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();

    let out = runner
        .cast(patron)
        .target_objects(&[first, second])
        .resolve();

    assert_eq!(
        out.counters(first, CounterType::Plus1Plus1),
        1,
        "reach: first"
    );
    assert_eq!(
        out.counters(second, CounterType::Plus1Plus1),
        1,
        "reach: second"
    );
    out.assert_hand_drawn(P0, 2);
}

// ===========================================================================
// V4 — a counted repeat stays one placement
// ===========================================================================

/// Vraska, Regal Gorgon [−10] with two creature cards in the graveyard:
/// "For each creature card in your graveyard, put a +1/+1 counter on each
/// creature you control." is one instruction whose count only sets the
/// quantity, so the creature gets both counters in one event and All Will Be
/// One fires once for 2.
#[test]
fn for_each_repeat_is_one_placement() {
    let mut scenario = main_phase();
    let vraska = scenario
        .add_planeswalker_from_oracle(
            P0,
            "Vraska, Regal Gorgon",
            "Vraska",
            10,
            VRASKA_REGAL_GORGON,
        )
        .id();
    scenario.add_enchantment_from_oracle(P0, "All Will Be One", ALL_WILL_BE_ONE);
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    scenario.add_creature_to_graveyard(P0, "Dead Bear One", 2, 2);
    scenario.add_creature_to_graveyard(P0, "Dead Bear Two", 2, 2);
    let mut runner = scenario.build();

    let out = runner.activate(vraska, 2).target_player(P1).resolve();

    assert_eq!(
        out.counters(bear, CounterType::Plus1Plus1),
        2,
        "reach: one counter per creature card in the graveyard"
    );
    assert_eq!(damage_to_p1(out.events()), vec![2]);
}

// ===========================================================================
// V5 — "for the first time this turn" fires once per batch
// ===========================================================================

/// Common Bond, both targets the same own creature, Stalwart Successor on the
/// battlefield. The first instruction is the first time, the second is not,
/// so exactly one Stalwart trigger (CR 603.4).
#[test]
fn first_time_gate_fires_once_for_two_instructions() {
    let mut scenario = main_phase();
    let stalwart = scenario
        .add_creature_from_oracle(P0, "Stalwart Successor", 3, 2, STALWART_SUCCESSOR)
        .id();
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let bond = scenario
        .add_spell_to_hand_from_oracle(P0, "Common Bond", true, COMMON_BOND)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();

    runner.cast(bond).target_objects(&[bear, bear]).commit();
    let mut stalwart_entries = HashSet::new();
    for _ in 0..32 {
        stalwart_entries.extend(
            runner
                .state()
                .stack
                .iter()
                .filter(|entry| entry.source_id == stalwart)
                .map(|entry| entry.id),
        );
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            // If the two instructions wrongly trigger Stalwart twice, resolve
            // the order choice so both distinct entries are observed.
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            other => panic!("unexpected Stalwart prompt: {other:?}"),
        };
        runner
            .act(action)
            .expect("Stalwart test action is accepted");
    }
    assert!(runner.state().stack.is_empty(), "the stack settles");
    assert_eq!(
        stalwart_entries.len(),
        1,
        "exactly one Stalwart trigger for two instructions of one resolution"
    );
    assert_eq!(
        plus_counters(&runner, bear),
        3,
        "two from Common Bond, one from Stalwart"
    );
}

// ===========================================================================
// V6 — once-per-turn holds over two instructions (guard, probe S3)
// ===========================================================================

/// Common Bond, both targets the same own creature, Danny Pink grants
/// "Whenever one or more counters are put on this creature for the first time
/// each turn, draw a card.": one card.
#[test]
fn once_per_turn_grant_draws_once() {
    let mut scenario = main_phase();
    scenario.add_creature_from_oracle(P0, "Danny Pink", 4, 3, DANNY_PINK);
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let bond = scenario
        .add_spell_to_hand_from_oracle(P0, "Common Bond", true, COMMON_BOND)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();

    let out = runner.cast(bond).target_objects(&[bear, bear]).resolve();

    assert_eq!(out.counters(bear, CounterType::Plus1Plus1), 2, "reach");
    out.assert_hand_drawn(P0, 1);
}

// ===========================================================================
// V7 — another class stays as it was (guard)
// ===========================================================================

/// Stupor makes P1 discard twice, two instructions; Tinybones, Pocket
/// Nuisance deals 1 damage each time. Not a counter trigger; the diff does
/// not touch it.
#[test]
fn stupor_discards_stay_two_events() {
    let mut scenario = main_phase();
    scenario.add_creature_from_oracle(
        P0,
        "Tinybones, Pocket Nuisance",
        2,
        1,
        TINYBONES_POCKET_NUISANCE,
    );
    let discards = [
        scenario.add_card_to_hand(P1, "Card One"),
        scenario.add_card_to_hand(P1, "Card Two"),
        scenario.add_card_to_hand(P1, "Card Three"),
    ];
    let stupor = scenario
        .add_spell_to_hand_from_oracle(P0, "Stupor", false, STUPOR)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();

    let out = runner
        .cast(stupor)
        .target_player(P1)
        .discard(&discards)
        .resolve();

    assert_eq!(
        out.state().players[1].hand.len(),
        1,
        "reach: both discards happened"
    );
    assert_eq!(damage_to_p1(out.events()), vec![1, 1]);
}

// ===========================================================================
// V9 — "one of each of those kinds" fires per instruction
// ===========================================================================

/// Common Bond, both targets Aragorn, Company Leader; both Aragorn triggers
/// target another own creature. Two instructions are two events, so two
/// triggers and two counters on the other creature (CR 603.2c).
///
/// Red on the base (one trigger, one counter).
#[test]
fn aragorn_reproduces_once_per_instruction() {
    let mut scenario = main_phase();
    let aragorn = scenario
        .add_creature_from_oracle(P0, "Aragorn, Company Leader", 3, 3, ARAGORN_COMPANY_LEADER)
        .id();
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let bond = scenario
        .add_spell_to_hand_from_oracle(P0, "Common Bond", true, COMMON_BOND)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();

    let out = runner
        .cast(bond)
        .target_objects(&[aragorn, aragorn, bear, bear])
        .resolve();

    assert_eq!(out.counters(aragorn, CounterType::Plus1Plus1), 2, "reach");
    assert_eq!(out.counters(bear, CounterType::Plus1Plus1), 2);
}

// ===========================================================================
// V12 / V20 — a counter list whose head pauses stays one event
// ===========================================================================

/// P0's own creature under Hardened Scales, Branching Evolution and All Will
/// Be One, with `spell_oracle` in hand; returns the runner, the creature and
/// the spell.
fn ordered_replacement_board(name: &str, spell_oracle: &str) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = main_phase();
    scenario.add_enchantment_from_oracle(P0, "Hardened Scales", HARDENED_SCALES);
    scenario.add_enchantment_from_oracle(P0, "Branching Evolution", BRANCHING_EVOLUTION);
    scenario.add_enchantment_from_oracle(P0, "All Will Be One", ALL_WILL_BE_ONE);
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, true, spell_oracle)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    (scenario.build(), bear, spell)
}

/// Unexpected Fangs on an own creature under Hardened Scales and Branching
/// Evolution: the head's +1/+1 placement pauses on the order choice (CR
/// 616.1). The list is still one instruction, the replacements change only
/// how many +1/+1 counters are put (CR 616.1f), so All Will Be One fires once
/// for the total (+1/+1 3 or 4, lifelink 1).
#[test]
fn fangs_head_pause_fires_once() {
    let (mut runner, bear, fangs) = ordered_replacement_board("Unexpected Fangs", UNEXPECTED_FANGS);

    runner.cast(fangs).target_object(bear).commit();
    let seen = drive(&mut runner, &[TargetRef::Player(P1)], &[], Some(0));

    assert!(
        seen.replacement_choices >= 1,
        "reach: the head paused on the replacement-order choice"
    );
    let plus = plus_counters(&runner, bear);
    assert!(
        plus == 3 || plus == 4,
        "reach: both replacements applied, got {plus}"
    );
    assert_eq!(counters_of(&runner, bear, lifelink()), 1, "reach: lifelink");
    assert_eq!(damage_to_p1(&seen.events), vec![plus + 1]);
}

/// Gift of the Viper on an own creature under the same board: the head
/// pauses, then the reach and deathtouch slots run in the answering action.
/// One instruction, so All Will Be One fires once for the total placed.
#[test]
fn gift_of_the_viper_head_pause_fires_once() {
    let (mut runner, bear, gift) =
        ordered_replacement_board("Gift of the Viper", GIFT_OF_THE_VIPER);

    runner.cast(gift).target_object(bear).commit();
    let seen = drive(&mut runner, &[TargetRef::Player(P1)], &[], Some(0));

    assert!(
        seen.replacement_choices >= 1,
        "reach: the head paused on the replacement-order choice"
    );
    let plus = plus_counters(&runner, bear);
    assert!(
        plus == 3 || plus == 4,
        "reach: both replacements applied, got {plus}"
    );
    assert_eq!(
        counters_of(&runner, bear, CounterType::Keyword(KeywordKind::Reach)),
        1,
        "reach: the reach slot ran"
    );
    assert_eq!(
        counters_of(&runner, bear, CounterType::Keyword(KeywordKind::Deathtouch)),
        1,
        "reach: the deathtouch slot ran"
    );
    assert_eq!(damage_to_p1(&seen.events), vec![plus + 2]);
}

// ===========================================================================
// V16 — a counter list over the single and mass form stays one event
// ===========================================================================

/// Ich-Tekik, Salvage Splicer is a Golem under Maskwood Nexus, so "put a
/// +1/+1 counter on Ich-Tekik and a +1/+1 counter on each Golem you control"
/// gives it a counter from both slots of one instruction (CR 608.2c): one
/// event, All Will Be One fires once for 2.
#[test]
fn counter_list_across_scope_forms_is_one_placement() {
    let mut scenario = main_phase();
    let ich = scenario
        .add_creature(P0, "Ich-Tekik, Salvage Splicer", 1, 1)
        .from_oracle_text_with_keywords(&["Partner"], ICH_TEKIK)
        .id();
    scenario.add_artifact_from_oracle(P0, "Maskwood Nexus", MASKWOOD_NEXUS);
    scenario.add_enchantment_from_oracle(P0, "All Will Be One", ALL_WILL_BE_ONE);
    let sol_ring = scenario
        .add_artifact_from_oracle(P1, "Sol Ring", SOL_RING)
        .id();
    let shatter = scenario
        .add_spell_to_hand_from_oracle(P0, "Shatter", true, SHATTER)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    // Production supplies the creature-type catalog. GameScenario leaves it
    // empty, so give Maskwood Nexus the printed and relevant added subtypes.
    runner.state_mut().all_creature_types = vec!["Artificer".into(), "Golem".into()];

    let out = runner
        .cast(shatter)
        .target_object(sol_ring)
        .target_player(P1)
        .resolve();

    let placements = out
        .events()
        .iter()
        .filter_map(|event| match event {
            GameEvent::CounterAdded {
                object_id,
                counter_type: CounterType::Plus1Plus1,
                count,
                ..
            } if *object_id == ich => Some(*count),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        placements,
        vec![1, 1],
        "reach: the direct and Golem slots each placed a counter"
    );
    assert_eq!(out.counters(ich, CounterType::Plus1Plus1), 2);
    assert_eq!(damage_to_p1(out.events()), vec![2]);
}

// ===========================================================================
// V17 / V18 — "then" over two kinds of placement is two events
// ===========================================================================

/// Lifecrafter's Gift: "…, then put …" is two instructions in order (CR
/// 608.2c), so two events (CR 603.2c) and two firings of 1.
///
/// Red on the base (`[2]`).
#[test]
fn then_mass_placement_is_a_second_event() {
    let mut scenario = main_phase();
    scenario.add_enchantment_from_oracle(P0, "All Will Be One", ALL_WILL_BE_ONE);
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let other = scenario.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    let gift = scenario
        .add_spell_to_hand_from_oracle(P0, "Lifecrafter's Gift", true, LIFECRAFTERS_GIFT)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();

    let out = runner
        .cast(gift)
        .target_object(bear)
        .target_player(P1)
        .resolve();

    assert_eq!(
        out.counters(bear, CounterType::Plus1Plus1),
        2,
        "reach: both"
    );
    assert_eq!(
        out.counters(other, CounterType::Plus1Plus1),
        0,
        "reach: the mass slot reads 'with a +1/+1 counter on it'"
    );
    assert_eq!(damage_to_p1(out.events()), vec![1, 1]);
}

/// Growth Curve: a placement, "then" a doubling (CR 701.10e gives as many
/// counters as are already there, here 1): two instructions, two firings.
///
/// Red on the base (`[2]`).
#[test]
fn then_double_is_a_second_event() {
    let mut scenario = main_phase();
    scenario.add_enchantment_from_oracle(P0, "All Will Be One", ALL_WILL_BE_ONE);
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let curve = scenario
        .add_spell_to_hand_from_oracle(P0, "Growth Curve", false, GROWTH_CURVE)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();

    let out = runner
        .cast(curve)
        .target_object(bear)
        .target_player(P1)
        .resolve();

    assert_eq!(
        out.counters(bear, CounterType::Plus1Plus1),
        2,
        "reach: 1, doubled"
    );
    assert_eq!(damage_to_p1(out.events()), vec![1, 1]);
}

// ===========================================================================
// V22 — "For each war vote, put …" stays one event per recipient
// ===========================================================================

/// Felothar, Rights and Wrongs: both players vote war. "For each war vote,
/// put a +1/+1 counter on Felothar." is one instruction (CR 608.2c); the votes
/// only set the quantity, so All Will Be One fires once for 2.
#[test]
fn per_vote_counters_are_one_placement() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Filler A", "Filler B"]);
    let felothar = scenario
        .add_creature(P0, "Felothar, Rights and Wrongs", 5, 5)
        .from_oracle_text_with_keywords(&["Menace", "Trample", "Lifelink"], FELOTHAR)
        .id();
    scenario.add_enchantment_from_oracle(P0, "All Will Be One", ALL_WILL_BE_ONE);
    let mut runner = scenario.build();
    let hand_before = runner.state().players[0].hand.len();

    let mut events = runner.advance_to_phase_collecting_events(Phase::BeginCombat);
    let seen = drive(&mut runner, &[TargetRef::Player(P1)], &["war", "war"], None);
    events.extend(seen.events);

    assert_eq!(seen.vote_choices, 2, "reach: both players voted");
    assert_eq!(
        plus_counters(&runner, felothar),
        2,
        "reach: one counter per war vote"
    );
    assert_eq!(
        runner.state().players[0].hand.len(),
        hand_before,
        "reach: no peace body ran"
    );
    assert_eq!(damage_to_p1(&events), vec![2]);
}

// ===========================================================================
// V23 — "for each flip you won" stays one event
// ===========================================================================

/// Crazed Firecat wins two flips, then loses: "Put a +1/+1 counter on this
/// creature for each flip you won." is one instruction (CR 608.2c, CR 705.2),
/// so All Will Be One fires once for 2. Counterpart: a first-flip loss puts no
/// counter and fires nothing.
#[test]
fn until_loss_rewards_are_one_placement() {
    for (outcomes, expected_counters, expected_damage) in
        [(&[W, W, L][..], 2, vec![2]), (&[L][..], 0, vec![])]
    {
        let mut scenario = main_phase();
        scenario.add_enchantment_from_oracle(P0, "All Will Be One", ALL_WILL_BE_ONE);
        let firecat = scenario
            .add_creature_to_hand_from_oracle(P0, "Crazed Firecat", 4, 4, CRAZED_FIRECAT)
            .with_mana_cost(ManaCost::generic(0))
            .id();
        let mut runner = scenario.build();

        runner.cast(firecat).commit();
        // Resolve the creature spell; its enters trigger goes on the stack.
        let mut events = Vec::new();
        for _ in 0..8 {
            if runner
                .state()
                .stack
                .iter()
                .any(|entry| entry.source_id == firecat)
                && runner.state().objects[&firecat].zone == engine::types::zones::Zone::Battlefield
            {
                break;
            }
            events.extend(runner.pass_holding_team().expect("pass priority"));
        }
        assert_eq!(
            runner.state().objects[&firecat].zone,
            engine::types::zones::Zone::Battlefield,
            "reach: Crazed Firecat entered"
        );
        pin(&mut runner, outcomes);
        let seen = drive(&mut runner, &[TargetRef::Player(P1)], &[], None);
        events.extend(seen.events);

        let expected_flips: Vec<(PlayerId, bool)> = outcomes.iter().map(|&won| (P0, won)).collect();
        assert_eq!(flips(&events), expected_flips, "reach: the pinned flips");
        assert_eq!(plus_counters(&runner, firecat), expected_counters, "reach");
        assert_eq!(damage_to_p1(&events), expected_damage);
    }
}

// V10 — Alien Invasion resolves a placement after the Alien's entry.
//
// CR 122.6 + CR 608.2c + CR 603.2c: Grumgully puts a counter on the Alien as
// it enters. Alien Invasion then puts a second counter on that permanent.
// Its final instruction puts an invasion counter on the enchantment.
#[test]
fn alien_invasion_separates_entry_and_following_placement() {
    const INVASION: &str = "At the beginning of combat on your turn, create a 1/1 red Alien creature token with haste and \"This token attacks each combat if able.\" Put a +1/+1 counter on it for each invasion counter on this enchantment, then put an invasion counter on this enchantment.";
    const GRUMGULLY: &str =
        "Each other non-Human creature you control enters with an additional +1/+1 counter on it.";
    let mut scenario = main_phase();
    scenario.with_library_top(P1, &["Filler A", "Filler B"]);
    let invasion = scenario
        .add_enchantment_from_oracle(P0, "Alien Invasion", INVASION)
        .id();
    scenario.add_creature_from_oracle(P0, "Grumgully, the Generous", 3, 3, GRUMGULLY);
    scenario.add_enchantment_from_oracle(P0, "All Will Be One", ALL_WILL_BE_ONE);
    let mut runner = scenario.build();
    runner.advance_to_phase(Phase::BeginCombat);
    let first = drive(&mut runner, &[TargetRef::Player(P1)], &[], None).events;
    assert_eq!(
        damage_to_p1(&first),
        vec![1, 1],
        "first combat: token entry and Invasion itself"
    );
    let first_alien = only_alien_created_by(&first, invasion);
    for _ in 0..128 {
        if runner.state().active_player == P0
            && runner.state().phase == Phase::PreCombatMain
            && runner.state().turn_number > 1
        {
            break;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => {
                let attack = [(first_alien, engine::game::combat::AttackTarget::Player(P1))];
                let attackers = if runner.state().active_player == P0 {
                    &attack[..]
                } else {
                    &[]
                };
                runner
                    .declare_attackers(attackers)
                    .expect("combat declaration");
                continue;
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("declare no blockers");
                continue;
            }
            other => panic!("unexpected turn prompt {other:?}"),
        };
        runner.act(action).expect("turn action accepted");
    }
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert!(runner.state().turn_number > 1);
    assert_eq!(
        counters_of(&runner, invasion, CounterType::Generic("invasion".into())),
        1
    );
    let mut events = runner.advance_to_phase_collecting_events(Phase::BeginCombat);
    events.extend(drive(&mut runner, &[TargetRef::Player(P1)], &[], None).events);
    let damage = damage_to_p1(&events);
    let counters = counters_of(&runner, invasion, CounterType::Generic("invasion".into()));
    assert_eq!(counters, 2, "reach: Alien Invasion triggered a second time");
    let newcomer = only_alien_created_by(&events, invasion);
    assert_ne!(newcomer, first_alien);
    assert_eq!(
        plus_counters(&runner, newcomer),
        2,
        "reach: entry and resolution each placed one"
    );
    assert_eq!(
        damage,
        vec![1, 1, 1],
        "one trigger for each placement on the new Alien, plus the invasion counter"
    );
}

fn only_alien_created_by(events: &[GameEvent], invasion: ObjectId) -> ObjectId {
    let created = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::TokenCreated {
                object_id,
                name,
                source_id,
            } if *source_id == invasion && name == "Alien Token" => Some(*object_id),
            _ => None,
        })
        .collect::<Vec<_>>();
    let &[token] = created.as_slice() else {
        panic!("expected one Alien from Alien Invasion, got {created:?}");
    };
    token
}

// V11 — "repeat this process" begins a fresh instruction on each pass.
//
// CR 608.2c + CR 603.2c: each successful mill repeats Grist's instructions.
// With two Insects on top, All Will Be One sees two separate placements in
// the body of the ability. The earlier cost of activating +1 triggers it too.
#[test]
fn grist_repeat_process_places_loyalty_in_separate_instructions() {
    const GRIST: &str = "As long as Grist isn't on the battlefield, it's a 1/1 Insect creature in addition to its other types.\n[+1]: Create a 1/1 black and green Insect creature token, then mill a card. If an Insect card was milled this way, put a loyalty counter on Grist and repeat this process.\n[−2]: You may sacrifice a creature. When you do, destroy target creature or planeswalker.\n[−5]: Each opponent loses life equal to the number of creature cards in your graveyard.";
    let mut scenario = main_phase();
    let non_insect = scenario.add_spell_to_library_top(P0, "Shock", true).id();
    let second = scenario
        .add_creature_to_library_top(P0, "Second Insect", 1, 1)
        .with_subtypes(vec!["Insect"])
        .id();
    let first = scenario
        .add_creature_to_library_top(P0, "First Insect", 1, 1)
        .with_subtypes(vec!["Insect"])
        .id();
    let grist = scenario
        .add_planeswalker_from_oracle(P0, "Grist, the Hunger Tide", "Grist", 3, GRIST)
        .id();
    scenario.add_enchantment_from_oracle(P0, "All Will Be One", ALL_WILL_BE_ONE);
    let mut runner = scenario.build();

    let out = runner.activate(grist, 0).target_player(P1).resolve();

    out.assert_zone(
        &[first, second, non_insect],
        engine::types::zones::Zone::Graveyard,
    );
    assert_eq!(
        out.counters(grist, CounterType::Loyalty),
        6,
        "reach: loyalty cost and two repeat placements"
    );
    let damage = damage_to_p1(out.events());
    let (cost, body) = damage
        .split_first()
        .expect("the +1 loyalty cost triggers All Will Be One");
    assert_eq!(*cost, 1);
    assert_eq!(body, &[1, 1]);
}
