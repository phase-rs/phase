//! Loamcrafter Faun: "When this creature enters, you may discard one or more
//! land cards. When you do, return up to that many target nonland permanent
//! cards from your graveyard to your hand."
//!
//! CR 701.9b: the player chooses which land cards to discard; the floor of one
//! comes from the card text ("one or more"); declining the "may" is the only way to discard zero. CR 603.12:
//! the "When you do" is a reflexive trigger that exists only when lands were
//! discarded. Ruling (2023-09-01): "You don't choose targets for Loamcrafter
//! Faun's ability at the time it triggers. Rather, a second "reflexive" ability
//! triggers when you discard one or more land cards this way. You choose targets
//! for that ability as it goes on the stack."
//!
//! Every runtime test loads the real card from the card-data fixture and drives
//! the production pipeline (cast -> ETB trigger -> `apply`).

use std::collections::BTreeSet;

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// Verbatim Oracle text (MTGJSON AtomicCards; Scryfall agrees).
const LOAMCRAFTER_FAUN: &str = "When this creature enters, you may discard one or more land cards. When you do, return up to that many target nonland permanent cards from your graveyard to your hand.";

/// P0's graveyard at the start of each test.
struct Graveyard {
    creature: ObjectId,
    artifact: ObjectId,
    enchantment: ObjectId,
    land: ObjectId,
    instant: ObjectId,
}

impl Graveyard {
    fn nonland_permanents(&self) -> BTreeSet<ObjectId> {
        [self.creature, self.artifact, self.enchantment]
            .into_iter()
            .collect()
    }
}

struct Board {
    runner: GameRunner,
    faun: ObjectId,
    /// Further real Fauns in P0's hand (each with its own {2}{G} floating).
    more_fauns: Vec<ObjectId>,
    lands: Vec<ObjectId>,
    others: Vec<ObjectId>,
    graveyard: Graveyard,
}

/// The real Loamcrafter Faun in P0's hand with {2}{G} floating, `lands` land
/// cards and `others` nonland cards beside it, and a graveyard holding a
/// creature, an artifact, an enchantment, a land and an instant card. When
/// `nonland_permanents_in_graveyard` is false the graveyard keeps only the land
/// and the instant.
fn board(lands: usize, others: usize, nonland_permanents_in_graveyard: bool) -> Board {
    board_with_fauns(1, lands, others, nonland_permanents_in_graveyard)
}

fn board_with_fauns(
    fauns: usize,
    lands: usize,
    others: usize,
    nonland_permanents_in_graveyard: bool,
) -> Board {
    let db =
        shared_card_db().expect("the Loamcrafter Faun regression requires generated card data");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut all_fauns: Vec<ObjectId> = (0..fauns)
        .map(|_| scenario.add_real_card(P0, "Loamcrafter Faun", Zone::Hand, db))
        .collect();
    let faun = all_fauns.remove(0);
    let lands = (0..lands)
        .map(|n| {
            scenario
                .add_land_to_hand(P0, &format!("Hand Land {n}"))
                .id()
        })
        .collect();
    let others = (0..others)
        .map(|n| scenario.add_card_to_hand(P0, &format!("Hand Spell {n}")))
        .collect();
    let (creature, artifact, enchantment) = if nonland_permanents_in_graveyard {
        (
            scenario
                .add_creature_to_graveyard(P0, "Grave Bear", 2, 2)
                .id(),
            scenario.add_artifact_to_graveyard(P0, "Grave Relic").id(),
            scenario
                .add_spell_to_graveyard(P0, "Grave Shrine", false)
                .as_enchantment()
                .id(),
        )
    } else {
        (
            ObjectId(u64::MAX),
            ObjectId(u64::MAX - 1),
            ObjectId(u64::MAX - 2),
        )
    };
    let land = scenario.add_land_to_graveyard(P0, "Grave Forest").id();
    let instant = scenario.add_spell_to_graveyard(P0, "Grave Bolt", true).id();
    let mana = (0..fauns)
        .flat_map(|_| {
            [ManaType::Green, ManaType::Colorless, ManaType::Colorless]
                .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        })
        .collect();
    scenario.with_mana_pool(P0, mana);
    scenario.with_library_top(P0, &["Library A", "Library B"]);
    scenario.with_library_top(P1, &["Library C", "Library D"]);
    Board {
        runner: scenario.build(),
        faun,
        more_fauns: all_fauns,
        lands,
        others,
        graveyard: Graveyard {
            creature,
            artifact,
            enchantment,
            land,
            instant,
        },
    }
}

fn zone(runner: &GameRunner, object: ObjectId) -> Zone {
    runner.state().objects[&object].zone
}

/// Casts `faun` and resolves it, leaving its ETB trigger to the caller.
/// Reach guard: the Faun is on the battlefield and its trigger is on the stack.
fn cast_to_trigger(runner: &mut GameRunner, faun: ObjectId) {
    let card_id = runner.state().objects[&faun].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: faun,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Loamcrafter Faun");
    // Pass priority only until the Faun spell resolves: `resolve_top` waits for
    // the stack to shrink, and the ETB trigger refills the Faun's slot.
    for _ in 0..10 {
        if zone(runner, faun) == Zone::Battlefield {
            break;
        }
        runner
            .pass_holding_team()
            .expect("pass priority to resolve the Faun");
    }
    assert_eq!(
        zone(runner, faun),
        Zone::Battlefield,
        "reach: the Faun resolved"
    );
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == faun),
        "reach: the Faun's ETB trigger is on the stack"
    );
}

fn cast_faun_to_trigger(board: &mut Board) {
    cast_to_trigger(&mut board.runner, board.faun);
}

/// Resolves `faun`'s ETB trigger up to its "you may" prompt.
fn at_optional_prompt(runner: &mut GameRunner, faun: ObjectId) {
    cast_to_trigger(runner, faun);
    runner.advance_until_stack_empty();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, .. } if player == P0
        ),
        "the Faun offers its discard, got {:?}",
        runner.state().waiting_for
    );
}

/// Resolves the ETB trigger up to its "you may" prompt.
fn faun_at_optional_prompt(board: &mut Board) {
    at_optional_prompt(&mut board.runner, board.faun);
}

fn faun_sourced_stack_entry(board: &Board) -> bool {
    board
        .runner
        .state()
        .stack
        .iter()
        .any(|entry| entry.source_id == board.faun)
}

/// The reflexive's target prompt: the number of target slots ("up to that
/// many") and the legal targets of the current slot.
fn reflexive_slots(runner: &GameRunner) -> (usize, BTreeSet<ObjectId>) {
    let WaitingFor::TriggerTargetSelection {
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the reflexive's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    let legal = target_slots[selection.current_slot]
        .legal_targets
        .iter()
        .map(|target| match target {
            TargetRef::Object(id) => *id,
            other => panic!("the reflexive targets cards, got {other:?}"),
        })
        .collect();
    (target_slots.len(), legal)
}

fn choose(runner: &mut GameRunner, target: Option<ObjectId>) {
    runner
        .act(GameAction::ChooseTarget {
            target: target.map(TargetRef::Object),
        })
        .expect("answer the reflexive's target slot");
}

fn settle(runner: &mut GameRunner, why: &str) {
    runner.advance_until_stack_empty();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{why}: expected Priority, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().stack.is_empty(),
        "{why}: stack must be empty"
    );
}

/// The Oracle text parses with no `Unimplemented` node, its discard carries the
/// floor of one, and the fixture's card matches this source tree's parse (so a
/// stale fixture cannot hide a parser regression in the runtime tests below).
#[test]
fn loamcrafter_faun_parses_fully_and_the_fixture_matches_the_source_parse() {
    let parsed = parse_oracle_text(
        LOAMCRAFTER_FAUN,
        "Loamcrafter Faun",
        &[],
        &["Creature".to_string()],
        &["Satyr".to_string(), "Druid".to_string()],
    );
    let dbg = format!("{parsed:#?}");
    assert!(
        !dbg.contains("Unimplemented"),
        "expected zero Unimplemented nodes, parse was:\n{dbg}"
    );
    assert_eq!(parsed.triggers.len(), 1);
    let source_execute = parsed.triggers[0]
        .execute
        .as_deref()
        .expect("the ETB trigger has a body");
    assert!(
        matches!(
            &*source_execute.effect,
            Effect::Discard { min_count: 1, .. }
        ),
        "the discard carries floor 1: {:?}",
        source_execute.effect
    );

    let board = board(0, 0, true);
    let loaded = &board.runner.state().objects[&board.faun].base_trigger_definitions;
    assert_eq!(loaded.len(), 1, "the real card has one trigger");
    let loaded_execute = loaded[0].execute.as_deref().expect("loaded trigger body");
    assert_eq!(
        loaded_execute.effect, source_execute.effect,
        "the fixture's discard is this source tree's parse"
    );
}

/// CR 701.9b + CR 107.1c + CR 603.12: accepting the "may" offers a land-only
/// discard with floor one; the empty answer and a nonland card are refused.
/// Discarding both lands raises the reflexive with two target slots whose legal
/// targets are exactly the nonland permanent cards in the graveyard (not the
/// just-discarded lands, not the land or instant card), and the two chosen
/// cards return to hand.
#[test]
fn accepted_discard_of_two_lands_returns_two_nonland_permanent_cards() {
    let mut board = board(2, 1, true);
    faun_at_optional_prompt(&mut board);
    board
        .runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the discard");
    let prompt = board.runner.state().waiting_for.clone();
    match &prompt {
        WaitingFor::DiscardChoice {
            player,
            up_to,
            min_count,
            cards,
            ..
        } => {
            assert_eq!(*player, P0);
            assert!(*up_to);
            assert_eq!(*min_count, 1, "\"one or more\" floors the choice at one");
            let offered: BTreeSet<_> = cards.iter().copied().collect();
            let lands: BTreeSet<_> = board.lands.iter().copied().collect();
            assert_eq!(offered, lands, "only the land cards are eligible");
        }
        other => panic!("expected the floored discard choice, got {other:?}"),
    }

    assert!(
        board
            .runner
            .act(GameAction::SelectCards { cards: vec![] })
            .is_err(),
        "discarding zero cards is below the floor"
    );
    assert_eq!(
        board.runner.state().waiting_for,
        prompt,
        "the refused answer leaves the prompt in place"
    );
    assert!(
        board
            .runner
            .act(GameAction::SelectCards {
                cards: vec![board.others[0]],
            })
            .is_err(),
        "a nonland card is not a land card"
    );
    assert_eq!(board.runner.state().waiting_for, prompt);

    board
        .runner
        .act(GameAction::SelectCards {
            cards: board.lands.clone(),
        })
        .expect("discard both land cards");
    for &land in &board.lands {
        assert_eq!(zone(&board.runner, land), Zone::Graveyard, "land discarded");
    }

    let (slots, legal) = reflexive_slots(&board.runner);
    assert_eq!(slots, 2, "up to that many = the two discarded lands");
    assert_eq!(
        legal,
        board.graveyard.nonland_permanents(),
        "only nonland permanent cards in the graveyard are legal targets"
    );
    choose(&mut board.runner, Some(board.graveyard.creature));
    choose(&mut board.runner, Some(board.graveyard.artifact));
    settle(&mut board.runner, "the reflexive resolved");

    assert_eq!(zone(&board.runner, board.graveyard.creature), Zone::Hand);
    assert_eq!(zone(&board.runner, board.graveyard.artifact), Zone::Hand);
    assert_eq!(
        zone(&board.runner, board.graveyard.enchantment),
        Zone::Graveyard,
        "the unchosen card stays"
    );
    assert_eq!(zone(&board.runner, board.graveyard.land), Zone::Graveyard);
    assert_eq!(
        zone(&board.runner, board.graveyard.instant),
        Zone::Graveyard
    );
    assert_eq!(zone(&board.runner, board.others[0]), Zone::Hand);
}

/// CR 603.12 + CR 601.2c: "up to that many" reads this discard's count: one
/// discarded land gives one target slot, and choosing fewer targets than the
/// discard allowed is legal.
#[test]
fn discarding_one_land_allows_one_target_and_fewer_targets_are_legal() {
    let mut board = board(2, 0, true);
    faun_at_optional_prompt(&mut board);
    board
        .runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the discard");
    board
        .runner
        .act(GameAction::SelectCards {
            cards: vec![board.lands[0]],
        })
        .expect("discard one land card");
    let (slots, _) = reflexive_slots(&board.runner);
    assert_eq!(slots, 1, "one land discarded -> up to one target");
    choose(&mut board.runner, Some(board.graveyard.enchantment));
    settle(&mut board.runner, "the reflexive resolved");
    assert_eq!(zone(&board.runner, board.graveyard.enchantment), Zone::Hand);
    assert_eq!(zone(&board.runner, board.lands[1]), Zone::Hand, "kept land");

    // Fewer targets than lands discarded: discard two, return one.
    let mut board = board_two_lands_discarded();
    let (slots, _) = reflexive_slots(&board.runner);
    assert_eq!(slots, 2);
    choose(&mut board.runner, Some(board.graveyard.creature));
    choose(&mut board.runner, None);
    settle(&mut board.runner, "the reflexive resolved with one target");
    assert_eq!(zone(&board.runner, board.graveyard.creature), Zone::Hand);
    assert_eq!(
        zone(&board.runner, board.graveyard.artifact),
        Zone::Graveyard
    );
    assert_eq!(
        zone(&board.runner, board.graveyard.enchantment),
        Zone::Graveyard
    );
}

fn board_two_lands_discarded() -> Board {
    let mut board = board(2, 0, true);
    faun_at_optional_prompt(&mut board);
    board
        .runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the discard");
    let lands = board.lands.clone();
    board
        .runner
        .act(GameAction::SelectCards { cards: lands })
        .expect("discard both land cards");
    board
}

/// CR 603.3d + CR 601.2c: "up to that many" allows zero targets, so with no
/// nonland permanent card in the graveyard the reflexive still triggers from
/// the discard and resolves doing nothing; graveyard and hand are unchanged
/// apart from the discarded land.
#[test]
fn discard_with_no_nonland_permanent_card_in_graveyard_returns_nothing() {
    let mut board = board(1, 0, false);
    faun_at_optional_prompt(&mut board);
    board
        .runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the discard");
    board
        .runner
        .act(GameAction::SelectCards {
            cards: board.lands.clone(),
        })
        .expect("discard the land card");
    assert_eq!(zone(&board.runner, board.lands[0]), Zone::Graveyard);
    // Answer any target slot the reflexive raises with no target, recording
    // whether the reflexive was seen (a target prompt or a Faun-sourced stack
    // entry) before it resolves.
    let mut observed_reflexive = faun_sourced_stack_entry(&board);
    for _ in 0..4 {
        if matches!(
            board.runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ) {
            observed_reflexive = true;
            let (_, legal) = reflexive_slots(&board.runner);
            assert!(legal.is_empty(), "no legal target exists: {legal:?}");
            choose(&mut board.runner, None);
        }
        observed_reflexive |= faun_sourced_stack_entry(&board);
    }
    // Reach guard: the reflexive triggered from the discard, so the zero-target
    // assertions below are not vacuous.
    assert!(
        observed_reflexive,
        "the reflexive must trigger with zero targets, got {:?} with stack {:?}",
        board.runner.state().waiting_for,
        board.runner.state().stack
    );
    settle(&mut board.runner, "the reflexive resolved");
    assert_eq!(zone(&board.runner, board.graveyard.land), Zone::Graveyard);
    assert_eq!(
        zone(&board.runner, board.graveyard.instant),
        Zone::Graveyard
    );
    assert!(
        board.runner.state().players[0].hand.is_empty(),
        "nothing returned to hand"
    );
}

/// CR 603.5 + CR 603.12: declining the "may" discards nothing and creates no
/// reflexive. Paired with the accepted fixtures above on the same board.
#[test]
fn declined_discard_creates_no_reflexive() {
    let mut board = board(2, 0, true);
    faun_at_optional_prompt(&mut board);
    board
        .runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline the discard");
    assert!(
        !matches!(
            board.runner.state().waiting_for,
            WaitingFor::DiscardChoice { .. } | WaitingFor::TriggerTargetSelection { .. }
        ),
        "no discard choice and no reflexive target prompt, got {:?}",
        board.runner.state().waiting_for
    );
    assert!(
        !faun_sourced_stack_entry(&board),
        "no Faun-sourced reflexive"
    );
    settle(&mut board.runner, "the trigger resolved");
    for &land in &board.lands {
        assert_eq!(zone(&board.runner, land), Zone::Hand, "lands kept");
    }
    for card in board.graveyard.nonland_permanents() {
        assert_eq!(zone(&board.runner, card), Zone::Graveyard);
    }
}

/// CR 118.12 + CR 608.2d: with no land card in hand "discard one or
/// more land cards" cannot be performed, so the "may" is not offered and no
/// reflexive triggers. Reach guard: the Faun's trigger was on the stack.
#[test]
fn no_land_card_in_hand_offers_no_discard_and_no_reflexive() {
    let mut board = board(0, 2, true);
    cast_faun_to_trigger(&mut board);
    board.runner.advance_until_stack_empty();
    assert!(
        !matches!(
            board.runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
                | WaitingFor::DiscardChoice { .. }
                | WaitingFor::TriggerTargetSelection { .. }
        ),
        "no prompt for an impossible discard, got {:?}",
        board.runner.state().waiting_for
    );
    settle(&mut board.runner, "the trigger resolved");
    for &card in &board.others {
        assert_eq!(zone(&board.runner, card), Zone::Hand, "nothing discarded");
    }
    for card in board.graveyard.nonland_permanents() {
        assert_eq!(zone(&board.runner, card), Zone::Graveyard);
    }
}

/// CR 603.12: each Faun's reflexive reads the count of its own
/// discard. Two Fauns resolve one after another: the first discards two lands
/// (two target slots), the second discards one (one slot, not the first's two).
#[test]
fn each_reflexive_reads_its_own_discard_count() {
    let mut board = board_with_fauns(2, 3, 0, true);
    let second = board.more_fauns[0];

    faun_at_optional_prompt(&mut board);
    board
        .runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the first discard");
    board
        .runner
        .act(GameAction::SelectCards {
            cards: board.lands[..2].to_vec(),
        })
        .expect("discard two land cards");
    assert_eq!(reflexive_slots(&board.runner).0, 2);
    choose(&mut board.runner, Some(board.graveyard.creature));
    choose(&mut board.runner, None);
    settle(&mut board.runner, "the first reflexive resolved");

    at_optional_prompt(&mut board.runner, second);
    board
        .runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the second discard");
    board
        .runner
        .act(GameAction::SelectCards {
            cards: vec![board.lands[2]],
        })
        .expect("discard the third land card");
    let (slots, legal) = reflexive_slots(&board.runner);
    assert_eq!(
        slots, 1,
        "the second reflexive reads its own discard of one"
    );
    assert!(
        !legal.contains(&board.graveyard.creature),
        "the card already returned is no longer in the graveyard"
    );
    choose(&mut board.runner, Some(board.graveyard.artifact));
    settle(&mut board.runner, "the second reflexive resolved");
    assert_eq!(zone(&board.runner, board.graveyard.creature), Zone::Hand);
    assert_eq!(zone(&board.runner, board.graveyard.artifact), Zone::Hand);
    assert_eq!(
        zone(&board.runner, board.graveyard.enchantment),
        Zone::Graveyard
    );
}
