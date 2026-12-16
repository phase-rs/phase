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

use engine::ai_support::{
    candidate_actions, legal_actions, ActionMetadata, BasicLegalityFilter, CandidateAction,
    CandidateFilter, TacticalClass,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{AbilityCondition, Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, DiscardNoun, PendingDiscardBatchCompletion, PersistedGameState,
    PersistedRestoreFinalization, WaitingFor,
};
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
/// Reach guard: the card is on the battlefield and its trigger is on the stack.
fn cast_to_trigger(runner: &mut GameRunner, faun: ObjectId) {
    let card_id = runner.state().objects[&faun].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: faun,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast the card");
    // Pass priority only until the spell resolves: `resolve_top` waits for
    // the stack to shrink, and the ETB trigger refills the spell's slot.
    for _ in 0..10 {
        if zone(runner, faun) == Zone::Battlefield {
            break;
        }
        runner
            .pass_holding_team()
            .expect("pass priority to resolve the card");
    }
    assert_eq!(
        zone(runner, faun),
        Zone::Battlefield,
        "reach: the card resolved"
    );
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == faun),
        "reach: the card's ETB trigger is on the stack"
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
        "the card offers its discard, got {:?}",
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

/// CR 701.9b + CR 603.12: accepting the "may" offers a land-only discard with
/// floor one (the card's own "one or more"); the empty answer and a nonland
/// card are refused.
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

/// CR 608.2d + CR 603.12: with no land card in hand "discard one or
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

/// The AI's legal answers at the live discard prompt, each sorted.
fn ai_selections(runner: &GameRunner) -> Vec<Vec<ObjectId>> {
    legal_actions(runner.state())
        .into_iter()
        .map(|action| match action {
            GameAction::SelectCards { mut cards } => {
                cards.sort();
                cards
            }
            other => panic!("unexpected action at the discard prompt: {other:?}"),
        })
        .collect()
}

/// Loamcrafter Faun ("you may discard one or more land cards"): the AI's answers at the real prompt are the land-only
/// selections of one or two cards, never the empty one, and the two-land answer
/// settles the reflexive. Production-pipeline coverage test: `legal_actions`
/// runs the candidate generator, then the cheap legality filter, then the
/// reducer dry-run, and each of the three drops the empty answer on its own,
/// so no single-layer revert flips the `legal_actions` assertions. The two
/// per-layer assertions at this prompt discriminate each AI layer: the
/// generator's candidates hold no empty selection, and the cheap filter rejects
/// the empty answer.
#[test]
fn ai_legal_actions_at_the_faun_prompt_exclude_the_empty_selection_and_settle() {
    let mut board = board(2, 1, true);
    faun_at_optional_prompt(&mut board);
    board
        .runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the discard");
    let WaitingFor::DiscardChoice {
        player,
        up_to,
        min_count,
        ..
    } = &board.runner.state().waiting_for
    else {
        panic!(
            "expected the floored discard choice, got {:?}",
            board.runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert!(*up_to);
    assert_eq!(*min_count, 1, "reach: the real floor-1 prompt");

    // Per-layer: the candidate generator offers no empty selection.
    let generated: Vec<_> = candidate_actions(board.runner.state())
        .into_iter()
        .filter_map(|candidate| match candidate.action {
            GameAction::SelectCards { cards } => Some(cards),
            _ => None,
        })
        .collect();
    assert!(!generated.is_empty(), "reach: the generator has candidates");
    assert!(
        generated.iter().all(|cards| !cards.is_empty()),
        "the generator offers no empty selection: {generated:?}"
    );
    // Per-layer: the cheap legality filter rejects the empty answer.
    assert!(
        !BasicLegalityFilter.accept(
            board.runner.state(),
            &CandidateAction {
                action: GameAction::SelectCards { cards: vec![] },
                metadata: ActionMetadata::for_actor(Some(P0), TacticalClass::Selection),
            },
        ),
        "the cheap filter rejects zero cards below the floor"
    );

    let offered = ai_selections(&board.runner);
    assert!(!offered.is_empty(), "reach: the AI has answers");
    assert!(
        offered.iter().all(|cards| !cards.is_empty()),
        "no empty answer below the floor: {offered:?}"
    );
    let (l0, l1) = (board.lands[0], board.lands[1]);
    let mut both = vec![l0, l1];
    both.sort();
    let offered_set: BTreeSet<Vec<ObjectId>> = offered.iter().cloned().collect();
    let expected: BTreeSet<Vec<ObjectId>> = [vec![l0], vec![l1], both].into_iter().collect();
    assert_eq!(
        offered_set, expected,
        "every land-only selection of one or two cards, and nothing else"
    );

    let two = offered
        .into_iter()
        .find(|cards| cards.len() == 2)
        .expect("the two-land answer is offered");
    board
        .runner
        .act(GameAction::SelectCards { cards: two })
        .expect("discard both land cards");
    let (slots, legal) = reflexive_slots(&board.runner);
    assert_eq!(slots, 2);
    assert_eq!(legal, board.graveyard.nonland_permanents());
    choose(&mut board.runner, Some(board.graveyard.creature));
    choose(&mut board.runner, Some(board.graveyard.artifact));
    settle(&mut board.runner, "the reflexive resolved");
    assert_eq!(zone(&board.runner, board.graveyard.creature), Zone::Hand);
    assert_eq!(zone(&board.runner, board.graveyard.artifact), Zone::Hand);
    assert_eq!(
        zone(&board.runner, board.graveyard.enchantment),
        Zone::Graveyard
    );
    for &land in &board.lands {
        assert_eq!(zone(&board.runner, land), Zone::Graveyard);
    }
}

/// CR 107.1c: Miasma Demon ("When this creature enters, you may discard any
/// number of cards. When you do, up to that many target creatures each get
/// -2/-2 until end of turn.") prompts with floor 0, so the AI's answers include
/// the empty selection, and submitting it settles with both cards still in hand.
#[test]
fn ai_legal_actions_at_a_floor_zero_prompt_include_the_empty_selection() {
    let db = shared_card_db().expect("the Miasma Demon control requires generated card data");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let demon = scenario.add_real_card(P0, "Miasma Demon", Zone::Hand, db);
    let land = scenario.add_land_to_hand(P0, "Hand Land 0").id();
    let spell = scenario.add_card_to_hand(P0, "Hand Spell 0");
    scenario.add_real_card(P1, "Kami of Old Stone", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        [
            ManaType::Black,
            ManaType::Black,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]
        .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .to_vec(),
    );
    scenario.with_library_top(P0, &["Library A", "Library B"]);
    scenario.with_library_top(P1, &["Library C", "Library D"]);
    let mut runner = scenario.build();

    at_optional_prompt(&mut runner, demon);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the discard");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DiscardChoice {
                player,
                up_to: true,
                min_count: 0,
                ..
            } if player == P0
        ),
        "reach: the floor-0 discard choice, got {:?}",
        runner.state().waiting_for
    );

    let offered = ai_selections(&runner);
    assert!(
        offered.iter().any(|cards| cards.is_empty()),
        "the empty answer is offered at floor 0: {offered:?}"
    );
    assert!(
        offered.iter().any(|cards| cards.len() == 2),
        "reach: not only the empty answer: {offered:?}"
    );
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("discarding zero cards is legal at floor 0");
    // The zero-card answer raises no target prompt ("up to that many" is zero
    // slots). Whether the Demon's reflexive is put on the stack at all after a
    // zero-card discard (CR 603.12) is NOT asserted here: it is observed to be,
    // harmlessly with no targets, and is recorded as a follow-up, not claimed.
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ),
        "no reflexive target prompt after a zero-card discard, got {:?}",
        runner.state().waiting_for
    );
    settle(&mut runner, "declined floor-zero discard");
    assert_eq!(zone(&runner, land), Zone::Hand);
    assert_eq!(zone(&runner, spell), Zone::Hand);
}

// ---------------------------------------------------------------------------
// Library of Leng: "If an effect causes you to discard a card, discard it, but
// you may put it on top of your library instead of into your graveyard."
// Ruling (2004-10-04): the card goes to the library and is not revealed unless
// the instruction says so. CR 701.9c: a card discarded into a hidden zone
// unrevealed has undefined characteristics, so nothing establishes it as a
// land card; the Faun's "when you discard one or more land cards this way"
// (ruling 2023-09-01) did not occur for it (CR 603.12).
// ---------------------------------------------------------------------------

struct LengBoard {
    runner: GameRunner,
    faun: ObjectId,
    forests: Vec<ObjectId>,
    sol_ring: ObjectId,
    /// A second nonland permanent card in P0's graveyard, so the reflexive's
    /// slot count is not capped by the number of legal targets.
    kami: ObjectId,
}

/// The real Loamcrafter Faun in P0's hand with {2}{G} floating, `forests` real
/// Forests beside it and a real Sol Ring and Kami of Old Stone in P0's graveyard. `leng` puts a real
/// Library of Leng on P0's battlefield; `rest_in_peace` a real Rest in Peace on
/// P1's.
fn leng_board(forests: usize, leng: bool, rest_in_peace: bool) -> LengBoard {
    let db = shared_card_db().expect("the Library of Leng rows require generated card data");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let faun = scenario.add_real_card(P0, "Loamcrafter Faun", Zone::Hand, db);
    let forests = (0..forests)
        .map(|_| scenario.add_real_card(P0, "Forest", Zone::Hand, db))
        .collect();
    let sol_ring = scenario.add_real_card(P0, "Sol Ring", Zone::Graveyard, db);
    let kami = scenario.add_real_card(P0, "Kami of Old Stone", Zone::Graveyard, db);
    if leng {
        scenario.add_real_card(P0, "Library of Leng", Zone::Battlefield, db);
    }
    if rest_in_peace {
        scenario.add_real_card(P1, "Rest in Peace", Zone::Battlefield, db);
    }
    scenario.with_mana_pool(
        P0,
        [ManaType::Green, ManaType::Colorless, ManaType::Colorless]
            .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
            .to_vec(),
    );
    scenario.with_library_top(P0, &["Library A", "Library B"]);
    scenario.with_library_top(P1, &["Library C", "Library D"]);
    LengBoard {
        runner: scenario.build(),
        faun,
        forests,
        sol_ring,
        kami,
    }
}

/// Casts the Faun, accepts its "may" and discards `chosen`.
fn faun_discards(board: &mut LengBoard, chosen: Vec<ObjectId>) {
    at_optional_prompt(&mut board.runner, board.faun);
    board
        .runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the discard");
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::DiscardChoice { .. }
        ),
        "reach: the Faun's discard choice, got {:?}",
        board.runner.state().waiting_for
    );
    board
        .runner
        .act(GameAction::SelectCards { cards: chosen })
        .expect("discard the chosen land cards");
}

/// Answers the live Library of Leng prompt with `answer` ("Accept" or
/// "Decline"). Reach guard: the prompt is Library of Leng's, offered to P0, and
/// the Faun's reflexive "When you do" is still the parked continuation's head
/// while it is asked.
fn answer_leng(runner: &mut GameRunner, faun: ObjectId, answer: &str) -> Vec<GameEvent> {
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected Library of Leng's offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "Library of Leng's controller chooses");
    let head = &runner
        .state()
        .active_ability_continuation()
        .expect("the Faun's reflexive is parked behind the discard")
        .chain;
    assert_eq!(head.source_id, faun, "the parked head is the Faun's");
    assert_eq!(
        head.condition,
        Some(AbilityCondition::WhenYouDo),
        "the head is the Faun's \"When you do\" while Leng is asked"
    );
    let index = candidates
        .iter()
        .position(|candidate| leng_option_matches(&candidate.description, answer))
        .unwrap_or_else(|| {
            panic!(
                "no {answer:?} option among {:?}",
                candidates
                    .iter()
                    .map(|candidate| candidate.description.clone())
                    .collect::<Vec<_>>()
            )
        });
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("answer Library of Leng")
        .events
}

fn library_top(runner: &GameRunner, player_index: usize) -> Option<ObjectId> {
    runner.state().players[player_index]
        .library
        .front()
        .copied()
}

/// F1: CR 701.9c + CR 603.12: the only selected Forest goes to the top of the
/// library unrevealed, so no land card was discarded this way: no target slot
/// for the Faun and no Faun trigger at all, and Sol Ring stays put. The window
/// carries the discard report after the Forest's hand departure.
#[test]
fn library_of_leng_unrevealed_forest_gives_the_faun_no_target() {
    let mut board = leng_board(1, true, false);
    let forest = board.forests[0];
    faun_discards(&mut board, vec![forest]);
    let events = answer_leng(&mut board.runner, board.faun, "Accept");

    // Probe A0, kept as an assertion: the Forest left the hand for the library
    // and was reported discarded by the Faun, in that order.
    let departure = events.iter().position(|event| {
        matches!(
            event,
            GameEvent::ZoneChanged { object_id, from: Some(Zone::Hand), to: Zone::Library, .. }
                if *object_id == forest
        )
    });
    let report = events.iter().position(|event| {
        matches!(
            event,
            GameEvent::Discarded { object_id, source_id: Some(source), .. }
                if *object_id == forest && *source == board.faun
        )
    });
    assert!(
        matches!((departure, report), (Some(d), Some(r)) if d < r),
        "the Forest's hand -> library departure precedes its discard report: {events:?}"
    );
    assert_eq!(zone(&board.runner, forest), Zone::Library);
    assert_eq!(
        library_top(&board.runner, 0),
        Some(forest),
        "Library of Leng put the Forest on top"
    );

    let state = board.runner.state();
    assert!(
        !matches!(state.waiting_for, WaitingFor::TriggerTargetSelection { .. }),
        "no reflexive target prompt, got {:?}",
        state.waiting_for
    );
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "the trigger finished, got {:?}",
        state.waiting_for
    );
    assert!(
        !faun_sourced(state, board.faun),
        "no Faun reflexive on the stack"
    );
    assert!(state.deferred_triggers.is_empty(), "no deferred reflexive");
    assert!(state.pending_trigger.is_none(), "no pending reflexive");
    assert!(
        state.active_ability_continuation().is_none(),
        "the continuation was consumed"
    );
    settle(&mut board.runner, "the Faun's trigger resolved");
    assert_eq!(zone(&board.runner, board.sol_ring), Zone::Graveyard);
    assert_eq!(zone(&board.runner, board.kami), Zone::Graveyard);
}

/// The engine's own save/restore pipeline (`PersistedGameState`), not a bare
/// `serde_json::from_str::<GameState>`.
fn round_trip(runner: &GameRunner) -> GameRunner {
    let json = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("state serializes");
    let state = serde_json::from_str::<PersistedGameState>(&json)
        .expect("persisted state decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("persisted state is admissible")
        .finalize_after_rehydration(|_| Ok(()))
        .expect("restored state is publishable");
    GameRunner::from_state(state)
}

/// F1 across a save/restore at the Library of Leng prompt: the parked discard
/// batch keeps its latched "land cards" noun (CR 701.9c), so after the restore
/// the unrevealed Forest still gives the Faun no target.
#[test]
fn library_of_leng_prompt_round_trip_keeps_the_latched_land_noun() {
    let mut board = leng_board(1, true, false);
    let forest = board.forests[0];
    faun_discards(&mut board, vec![forest]);
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "reach: Library of Leng's offer, got {:?}",
        board.runner.state().waiting_for
    );
    let parked = board
        .runner
        .state()
        .pending_discard_batch
        .clone()
        .expect("the Faun's discard batch is parked behind Library of Leng");
    let PendingDiscardBatchCompletion::DiscardChoice { chosen } = &parked.completion else {
        panic!(
            "expected a DiscardChoice batch, got {:?}",
            parked.completion
        );
    };
    assert_eq!(chosen.len(), 1, "the Forest is the one chosen card");
    assert!(
        matches!(parked.noun, Some(DiscardNoun::Characteristic { .. })),
        "the batch latched the \"land cards\" noun, got {:?}",
        parked.noun
    );

    board.runner = round_trip(&board.runner);
    assert_eq!(
        board.runner.state().pending_discard_batch.as_ref(),
        Some(&parked),
        "the parked batch, latched noun included, survives the round trip"
    );

    answer_leng(&mut board.runner, board.faun, "Accept");
    assert_eq!(zone(&board.runner, forest), Zone::Library);
    assert_eq!(library_top(&board.runner, 0), Some(forest));
    let state = board.runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "no reflexive target prompt; the trigger finished, got {:?}",
        state.waiting_for
    );
    assert!(
        !faun_sourced(state, board.faun),
        "no Faun reflexive on the stack"
    );
    assert!(state.deferred_triggers.is_empty(), "no deferred reflexive");
    assert!(state.pending_trigger.is_none(), "no pending reflexive");
    assert!(state.pending_discard_batch.is_none(), "the batch settled");
    settle(&mut board.runner, "the Faun's trigger resolved");
    assert_eq!(zone(&board.runner, board.sol_ring), Zone::Graveyard);
    assert_eq!(zone(&board.runner, board.kami), Zone::Graveyard);
}

fn faun_sourced(state: &engine::types::game_state::GameState, faun: ObjectId) -> bool {
    state.stack.iter().any(|entry| entry.source_id == faun)
}

/// CR 701.9c + CR 603.12: two Forests, Library of Leng accepted for the first
/// and declined for the second: one land card was discarded this way, so
/// "up to that many" is one.
#[test]
fn library_of_leng_on_one_of_two_forests_gives_one_target() {
    let mut board = leng_board(2, true, false);
    let forests = board.forests.clone();
    faun_discards(&mut board, forests);
    answer_leng(&mut board.runner, board.faun, "Accept");
    answer_leng(&mut board.runner, board.faun, "Decline");
    let zones: Vec<Zone> = board
        .forests
        .iter()
        .map(|forest| zone(&board.runner, *forest))
        .collect();
    assert_eq!(
        zones,
        vec![Zone::Library, Zone::Graveyard],
        "the accepted Forest went on top of the library, the declined one to the graveyard"
    );
    assert_eq!(library_top(&board.runner, 0), Some(board.forests[0]));
    let (slots, legal) = reflexive_slots(&board.runner);
    assert_eq!(slots, 1, "one land card was discarded this way");
    assert_eq!(legal, BTreeSet::from([board.sol_ring, board.kami]));
    choose(&mut board.runner, Some(board.sol_ring));
    settle(&mut board.runner, "the reflexive resolved");
    assert_eq!(zone(&board.runner, board.sol_ring), Zone::Hand);
}

/// Control: the same Forest, Library of Leng declined, goes to the graveyard
/// and enables one target.
#[test]
fn library_of_leng_declined_forest_gives_one_target() {
    let mut board = leng_board(1, true, false);
    let forests = board.forests.clone();
    faun_discards(&mut board, forests);
    answer_leng(&mut board.runner, board.faun, "Decline");
    assert_eq!(zone(&board.runner, board.forests[0]), Zone::Graveyard);
    let (slots, legal) = reflexive_slots(&board.runner);
    assert_eq!(slots, 1);
    assert_eq!(legal, BTreeSet::from([board.sol_ring, board.kami]));
    choose(&mut board.runner, Some(board.sol_ring));
    settle(&mut board.runner, "the reflexive resolved");
    assert_eq!(zone(&board.runner, board.sol_ring), Zone::Hand);
}

/// Control: CR 701.9a + CR 400.7j: Rest in Peace exiles the discarded Forest
/// publicly, so its characteristics are defined and it was discarded this way:
/// one target.
#[test]
fn rest_in_peace_exiled_forest_still_gives_one_target() {
    let mut board = leng_board(1, false, true);
    let forests = board.forests.clone();
    faun_discards(&mut board, forests);
    assert_eq!(zone(&board.runner, board.forests[0]), Zone::Exile);
    let (slots, legal) = reflexive_slots(&board.runner);
    assert_eq!(slots, 1, "a publicly exiled land card counts");
    assert_eq!(legal, BTreeSet::from([board.sol_ring, board.kami]));
    choose(&mut board.runner, Some(board.sol_ring));
    settle(&mut board.runner, "the reflexive resolved");
    assert_eq!(zone(&board.runner, board.sol_ring), Zone::Hand);
}

/// Library of Leng's offer labels its accept option with its own replacement
/// text and its decline option "Decline"; `answer` is "Accept" or "Decline".
fn leng_option_matches(description: &str, answer: &str) -> bool {
    match answer {
        "Decline" => description == "Decline",
        "Accept" => description != "Decline",
        other => panic!("unknown Library of Leng answer {other:?}"),
    }
}
