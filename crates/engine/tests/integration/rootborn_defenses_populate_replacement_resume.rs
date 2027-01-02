//! Rootborn Defenses' `PopulateChoice` resume must keep a token-replacement
//! prompt raised while creating the populated copy (CR 701.36a + CR 614.1a).
//!
//! Oracle text used:
//! - Rootborn Defenses: "Populate. Creatures you control gain indestructible
//!   until end of turn. (To populate, create a token that's a copy of a
//!   creature token you control.)" — printed Oracle text (this card is not in
//!   the repo's integration fixtures).
//! - Jinnie Fay, Jetmir's Second: "If you would create one or more tokens,
//!   you may instead create that many 2/2 green Cat creature tokens with haste
//!   or that many 3/1 green Dog creature tokens with vigilance." — verbatim
//!   repo fixture, `crates/engine/tests/fixtures/integration_cards/j.jsonl:81`.
//!
//! Boards: P0 controls two creature tokens, with or without Jinnie Fay on the
//! battlefield. P0 casts Rootborn Defenses and answers the `PopulateChoice`
//! with one token. With Jinnie Fay, the populated copy's creation must present
//! her `ReplacementChoice` instead of returning to priority, and must finish
//! correctly whether that replacement is declined (a copy of the chosen token,
//! plus Rootborn's indestructible) or accepted as Cat (a Cat token instead of
//! the copy). Without a token replacement, the copy finishes inline and the
//! instant completes its remaining instructions on the answer.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{GameState, ReplacementChoiceKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const ROOTBORN_DEFENSES: &str = "Populate. Creatures you control gain indestructible until end of turn. (To populate, create a token that's a copy of a creature token you control.)";
const JINNIE_FAY: &str = "If you would create one or more tokens, you may instead create that many 2/2 green Cat creature tokens with haste or that many 3/1 green Dog creature tokens with vigilance.";
const JINNIE_NAME: &str = "Jinnie Fay, Jetmir's Second";

struct Board {
    runner: GameRunner,
    rootborn: ObjectId,
    soldier: ObjectId,
    other_token: ObjectId,
}

fn board(with_jinnie_fay: bool, other_token_name: &str) -> Board {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    if with_jinnie_fay {
        let _jinnie = scenario
            .add_creature_from_oracle(P0, JINNIE_NAME, 3, 4, JINNIE_FAY)
            .id();
    }
    let soldier = scenario.add_creature(P0, "Soldier", 1, 1).id();
    let other_token = scenario.add_creature(P0, other_token_name, 1, 1).id();
    let rootborn = scenario
        .add_spell_to_hand_from_oracle(P0, "Rootborn Defenses", true, ROOTBORN_DEFENSES)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    for token in [soldier, other_token] {
        runner
            .state_mut()
            .objects
            .get_mut(&token)
            .expect("scenario token exists")
            .is_token = true;
    }
    Board {
        runner,
        rootborn,
        soldier,
        other_token,
    }
}

fn tokens_controlled_by(state: &GameState, player: PlayerId) -> Vec<ObjectId> {
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|obj| obj.is_token && obj.controller == player)
        })
        .collect()
}

fn pass_until_settled(runner: &mut GameRunner) {
    for _ in 0..40 {
        let state = runner.state();
        if state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. }) {
            assert!(
                state.active_ability_continuation().is_none(),
                "no stranded continuation after the spell settles"
            );
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority must succeed");
            }
            other => panic!("unexpected prompt while settling the spell: {other:?}"),
        }
    }
    panic!(
        "the spell did not settle to an empty stack with priority: {:?}",
        runner.state().waiting_for
    );
}

/// P0 casts Rootborn Defenses and picks `chosen` at the `PopulateChoice`.
fn cast_and_choose_populate_token(board: &mut Board, chosen: ObjectId) {
    let _ = board.runner.cast(board.rootborn).resolve();
    let WaitingFor::PopulateChoice {
        player,
        valid_tokens,
        ..
    } = board.runner.state().waiting_for.clone()
    else {
        panic!(
            "expected PopulateChoice after Rootborn Defenses starts resolving, got {:?}",
            board.runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "Rootborn Defenses' controller chooses");
    assert_eq!(
        valid_tokens.len(),
        2,
        "both P0 creature tokens are offered: {valid_tokens:?}"
    );
    assert!(
        valid_tokens.contains(&chosen),
        "chosen token must be offered: {valid_tokens:?}"
    );
    board
        .runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(chosen)),
        })
        .expect("the populate choice must be accepted");
}

/// The populated copy's creation must present Jinnie Fay's optional
/// replacement instead of returning to priority. Returns `(accept, decline)`.
fn expect_jinnie_replacement_prompt(runner: &GameRunner) -> (usize, usize) {
    let WaitingFor::ReplacementChoice {
        player,
        candidates,
        kind,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the populated copy's ReplacementChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "Jinnie Fay's controller decides");
    assert_eq!(
        kind,
        ReplacementChoiceKind::OptionalBranch,
        "Jinnie Fay offers accept or decline, got {candidates:?}"
    );
    assert_eq!(
        candidates.len(),
        2,
        "accept plus decline; got {candidates:?}"
    );
    let accept = candidates
        .iter()
        .position(|candidate| candidate.source_name == JINNIE_NAME)
        .expect("Jinnie Fay must be an offered replacement");
    let decline = candidates
        .iter()
        .position(|candidate| candidate.description == "Decline")
        .expect("Decline must be offered");
    (accept, decline)
}

fn assert_indestructible(state: &GameState, id: ObjectId) {
    let object = &state.objects[&id];
    assert!(
        object.is_token && object.card_types.core_types.contains(&CoreType::Creature),
        "{id:?} must be a creature token ({})",
        object.name
    );
    assert!(
        object.has_keyword(&Keyword::Indestructible),
        "Rootborn Defenses must grant indestructible to {id:?} ({})",
        object.name
    );
}

/// CR 701.36a + CR 614.1a: declining Jinnie Fay creates a copy of the chosen
/// Soldier token, and Rootborn Defenses' indestructible instruction still runs.
#[test]
fn decline_branch_creates_copy_and_grants_indestructible() {
    let mut board = board(true, "Goblin");
    let soldier = board.soldier;
    cast_and_choose_populate_token(&mut board, soldier);
    let (_, decline) = expect_jinnie_replacement_prompt(&board.runner);
    board
        .runner
        .act(GameAction::ChooseReplacement { index: decline })
        .expect("declining Jinnie Fay must be accepted");
    pass_until_settled(&mut board.runner);

    let state = board.runner.state();
    assert_eq!(
        state.objects[&board.rootborn].zone,
        Zone::Graveyard,
        "reach guard: Rootborn Defenses finished resolving"
    );
    let tokens = tokens_controlled_by(state, P0);
    assert_eq!(
        tokens.len(),
        3,
        "two original tokens plus the populated copy: {tokens:?}"
    );
    let created: Vec<ObjectId> = tokens
        .into_iter()
        .filter(|id| *id != board.soldier && *id != board.other_token)
        .collect();
    assert_eq!(created.len(), 1, "populate creates exactly one token");
    let copy = created[0];
    let object = &state.objects[&copy];
    assert_eq!(object.controller, P0);
    assert_eq!(
        object.name, "Soldier",
        "the created token must be a copy of the chosen Soldier token"
    );
    assert_eq!(
        (
            object.power(Reader::Outside),
            object.toughness(Reader::Outside)
        ),
        (Some(1), Some(1)),
        "the copy keeps the Soldier token's 1/1 characteristics"
    );
    assert!(
        !object.has_keyword(&Keyword::Haste),
        "declining Jinnie Fay must not create a Cat"
    );
    for token in [board.soldier, board.other_token, copy] {
        assert_indestructible(state, token);
    }
}

/// CR 701.36a + CR 614.1a: accepting Jinnie Fay and choosing Cat
/// creates a 2/2 green Cat creature token with haste instead of the copy, and
/// Rootborn Defenses' indestructible instruction still runs.
#[test]
fn accept_cat_branch_creates_cat_instead_of_copy() {
    let mut board = board(true, "Goblin");
    let soldier = board.soldier;
    cast_and_choose_populate_token(&mut board, soldier);
    let (accept, _) = expect_jinnie_replacement_prompt(&board.runner);
    board
        .runner
        .act(GameAction::ChooseReplacement { index: accept })
        .expect("accepting Jinnie Fay must be accepted");
    let WaitingFor::ChooseOneOfBranch { player, .. } = board.runner.state().waiting_for.clone()
    else {
        panic!(
            "accepting Jinnie Fay must ask for Cat or Dog, got {:?}",
            board.runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "Jinnie Fay's controller chooses the branch");
    board
        .runner
        .act(GameAction::ChooseBranch { index: 0 })
        .expect("choosing the Cat branch must be accepted");
    pass_until_settled(&mut board.runner);

    let state = board.runner.state();
    assert_eq!(
        state.objects[&board.rootborn].zone,
        Zone::Graveyard,
        "reach guard: Rootborn Defenses finished resolving"
    );
    let tokens = tokens_controlled_by(state, P0);
    assert_eq!(
        tokens.len(),
        3,
        "two original tokens plus the Cat substitute: {tokens:?}"
    );
    let cats: Vec<ObjectId> = tokens
        .iter()
        .copied()
        .filter(|id| state.objects[id].name == "Cat Token")
        .collect();
    assert_eq!(cats.len(), 1, "Jinnie Fay creates one Cat: {tokens:?}");
    let soldiers = tokens
        .iter()
        .filter(|id| state.objects[*id].name == "Soldier")
        .count();
    assert_eq!(
        soldiers, 1,
        "no copy of the chosen Soldier token may be created"
    );
    let cat = cats[0];
    let object = &state.objects[&cat];
    assert_eq!(object.controller, P0);
    assert_eq!(
        (
            object.power(Reader::Outside),
            object.toughness(Reader::Outside)
        ),
        (Some(2), Some(2)),
        "the Cat is a 2/2"
    );
    assert!(
        object.color.contains(&ManaColor::Green),
        "the Cat is green: {:?}",
        object.color
    );
    assert!(
        object.card_types.core_types.contains(&CoreType::Creature),
        "the Cat is a creature"
    );
    assert!(
        object.card_types.subtypes.iter().any(|s| s == "Cat"),
        "the Cat has the Cat subtype: {:?}",
        object.card_types.subtypes
    );
    assert!(object.has_keyword(&Keyword::Haste), "the Cat has haste");
    for token in [board.soldier, board.other_token, cat] {
        assert_indestructible(state, token);
    }
}

/// CR 701.36a + CR 614.1a + CR 608.2c + CR 608.2n: without a token
/// replacement, the populated copy completes inline on the populate answer and
/// Rootborn Defenses finishes its remaining instructions and graveyard move.
#[test]
fn populate_without_replacement_finishes_the_spell_on_the_answer() {
    let mut board = board(false, "Soldier");
    let soldier = board.soldier;
    cast_and_choose_populate_token(&mut board, soldier);

    // No priority pass: the populate answer itself must finish the spell.
    let state = board.runner.state();
    let active_player = state.active_player;
    assert_eq!(
        state.objects[&board.rootborn].zone,
        Zone::Graveyard,
        "Rootborn Defenses must finish resolving on the populate answer"
    );
    assert!(
        state.stack.is_empty(),
        "the stack must be empty, got {:?}",
        state.stack
    );
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == active_player),
        "waiting_for must be Priority for the active player, got {:?}",
        state.waiting_for
    );
    assert!(
        state.active_ability_continuation().is_none(),
        "the resolution continuation must be finished"
    );
    let tokens = tokens_controlled_by(state, P0);
    assert_eq!(
        tokens.len(),
        3,
        "two Soldiers plus the populated copy: {tokens:?}"
    );
    let created: Vec<ObjectId> = tokens
        .into_iter()
        .filter(|id| *id != board.soldier && *id != board.other_token)
        .collect();
    assert_eq!(created.len(), 1, "populate creates exactly one token");
    let copy = created[0];
    let object = &state.objects[&copy];
    assert_eq!(object.controller, P0);
    assert_eq!(
        object.name, "Soldier",
        "the created token must be a copy of the chosen Soldier token"
    );
    assert_eq!(
        (
            object.power(Reader::Outside),
            object.toughness(Reader::Outside)
        ),
        (Some(1), Some(1)),
        "the copy keeps the Soldier token's 1/1 characteristics"
    );
    assert!(
        !object.has_keyword(&Keyword::Haste),
        "an ordinary populate copy has no haste"
    );
    for token in [board.soldier, board.other_token, copy] {
        assert_indestructible(state, token);
    }
}
