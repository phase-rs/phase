//! Agonizing Remorse — "Target opponent reveals their hand. You choose a
//! nonland card from it or a card from their graveyard. Exile that card. You
//! lose 1 life." (CR 701.20a + CR 400.2 + CR 608.2d).
//!
//! The post-reveal choice spans two zones: the revealed hand and the target
//! opponent's graveyard. These tests drive the cast through the real `apply()`
//! pipeline and prove the offered set, the exile, and the life loss.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const AGONIZING_REMORSE: &str = "Target opponent reveals their hand. You choose a nonland card from it or a card from their graveyard. Exile that card. You lose 1 life.";

const P2: PlayerId = PlayerId(2);

struct AgonizingBoard {
    hand_nonland: ObjectId,
    hand_land: ObjectId,
    grave_card: ObjectId,
    spell: ObjectId,
}

struct EmptyHandBoard {
    grave_card: ObjectId,
    spell: ObjectId,
}

fn flood_mana(runner: &mut GameRunner) {
    let pool = &mut runner.state_mut().players[0].mana_pool;
    for ty in [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Green,
        ManaType::Red,
        ManaType::Colorless,
    ] {
        for _ in 0..8 {
            pool.add(ManaUnit::new(ty, ObjectId(0), false, vec![]));
        }
    }
}

fn setup(opponent_hand_lands: bool) -> (GameRunner, AgonizingBoard) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut hand = scenario.add_creature_to_hand(P1, "Hand Nonland", 1, 1);
    hand.with_mana_cost(ManaCost::Cost {
        shards: vec![],
        generic: 2,
    });
    let hand_nonland = hand.id();
    let hand_land = if opponent_hand_lands {
        scenario.add_land_to_hand(P1, "Hand Land").id()
    } else {
        // A second nonland keeps the hand non-degenerate without a land.
        scenario.add_creature_to_hand(P1, "Hand Other", 1, 1).id()
    };
    let grave_card = scenario
        .add_creature_to_graveyard(P1, "Grave Card", 2, 2)
        .id();
    let mut spell_builder =
        scenario.add_spell_to_hand_from_oracle(P0, "Agonizing Remorse", false, AGONIZING_REMORSE);
    spell_builder.with_mana_cost(ManaCost::Cost {
        shards: vec![ManaCostShard::Black],
        generic: 1,
    });
    let spell = spell_builder.id();
    let mut runner = scenario.build();
    flood_mana(&mut runner);
    (
        runner,
        AgonizingBoard {
            hand_nonland,
            hand_land,
            grave_card,
            spell,
        },
    )
}

/// P1 has no hand cards but a graveyard card: the empty reveal is published
/// and the choice falls through to the graveyard alone.
fn setup_empty_hand() -> (GameRunner, EmptyHandBoard) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let grave_card = scenario
        .add_creature_to_graveyard(P1, "Grave Card", 2, 2)
        .id();
    let mut spell_builder =
        scenario.add_spell_to_hand_from_oracle(P0, "Agonizing Remorse", false, AGONIZING_REMORSE);
    spell_builder.with_mana_cost(ManaCost::Cost {
        shards: vec![ManaCostShard::Black],
        generic: 1,
    });
    let spell = spell_builder.id();
    let mut runner = scenario.build();
    flood_mana(&mut runner);
    (runner, EmptyHandBoard { grave_card, spell })
}

/// Cast the staged spell at P1 and drive to the post-reveal choice.
fn cast_to_reveal_choice(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast");
    // The cast parks priority before targeting; a lone legal opponent is
    // selected by the targeting pass, so either prompt shape lands here.
    for _ in 0..10 {
        match &runner.state().waiting_for {
            WaitingFor::TargetSelection { .. } => break,
            WaitingFor::RevealChoice { .. } => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected cast pause, got {other:?}"),
        }
    }
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(engine::types::ability::TargetRef::Player(P1)),
            })
            .expect("target opponent");
    }
    // Pass priority so the spell resolves into its reveal.
    for _ in 0..10 {
        match runner.state().waiting_for {
            WaitingFor::RevealChoice { .. } => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            ref other => panic!("unexpected resolution pause, got {other:?}"),
        }
    }
}

fn reveal_offered(runner: &GameRunner) -> Vec<ObjectId> {
    match &runner.state().waiting_for {
        WaitingFor::RevealChoice { cards, .. } => cards.clone(),
        other => panic!("expected RevealChoice, got {other:?}"),
    }
}

fn life_of(runner: &GameRunner, player: engine::types::player::PlayerId) -> i32 {
    runner.state().players[player.0 as usize].life
}

/// The graveyard card is offered alongside the hand's nonland; choosing it
/// exiles it and drains the caster, and the land is never offered.
#[test]
fn agonizing_remorse_chooses_graveyard_card_over_land() {
    let (mut runner, board) = setup(true);
    let life_before = life_of(&runner, P0);
    cast_to_reveal_choice(&mut runner, board.spell);

    let mut offered = reveal_offered(&runner);
    offered.sort();
    let mut expected = vec![board.hand_nonland, board.grave_card];
    expected.sort();
    assert_eq!(
        offered, expected,
        "choice is the hand nonland plus the graveyard card (no land)"
    );

    runner
        .act(GameAction::SelectCards {
            cards: vec![board.grave_card],
        })
        .expect("choose the graveyard card");
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&board.grave_card].zone,
        Zone::Exile,
        "chosen graveyard card is exiled"
    );
    assert_eq!(
        runner.state().objects[&board.hand_nonland].zone,
        Zone::Hand,
        "unchosen hand card stays"
    );
    assert_eq!(
        runner.state().objects[&board.hand_land].zone,
        Zone::Hand,
        "land was never a legal choice"
    );
    assert_eq!(life_of(&runner, P0), life_before - 1, "caster loses 1 life");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty(),
        "spell resolves cleanly, got {:?}",
        runner.state().waiting_for
    );
}

/// Choosing the hand's nonland exiles it and leaves the graveyard card.
#[test]
fn agonizing_remorse_chooses_hand_nonland() {
    let (mut runner, board) = setup(true);
    cast_to_reveal_choice(&mut runner, board.spell);
    assert!(reveal_offered(&runner).contains(&board.hand_nonland));

    runner
        .act(GameAction::SelectCards {
            cards: vec![board.hand_nonland],
        })
        .expect("choose the hand nonland");
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&board.hand_nonland].zone,
        Zone::Exile,
        "chosen hand card is exiled"
    );
    assert_eq!(
        runner.state().objects[&board.grave_card].zone,
        Zone::Graveyard,
        "graveyard card stays"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty(),
        "spell resolves cleanly, got {:?}",
        runner.state().waiting_for
    );
}

/// Empty hand: the empty reveal is published, but the choice still offers the
/// graveyard card alone — the resolution does not end just because the hand
/// contributed nothing.
#[test]
fn agonizing_remorse_empty_hand_offers_only_the_graveyard_card() {
    let (mut runner, board) = setup_empty_hand();
    let life_before = life_of(&runner, P0);
    cast_to_reveal_choice(&mut runner, board.spell);

    assert_eq!(
        reveal_offered(&runner),
        vec![board.grave_card],
        "only the graveyard card is offered when the hand is empty"
    );

    runner
        .act(GameAction::SelectCards {
            cards: vec![board.grave_card],
        })
        .expect("choose the graveyard card");
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&board.grave_card].zone,
        Zone::Exile,
        "chosen graveyard card is exiled"
    );
    assert_eq!(life_of(&runner, P0), life_before - 1, "caster loses 1 life");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty(),
        "spell resolves cleanly, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 400.1 + FormatConfig::dandan: In Dandân the graveyard is shared and stored
/// under seat 0. Targeting seat 1 (the non-storing seat) must still offer cards
/// from the shared graveyard via `GameState::graveyard_of`.
#[test]
fn agonizing_remorse_dandan_shared_graveyard_offers_card_for_non_storing_seat() {
    use engine::types::format::FormatConfig;

    let mut scenario = GameScenario::new_with_format(FormatConfig::dandan(), 2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let grave_card = scenario
        .add_creature_to_graveyard(P0, "Shared Grave Card", 2, 2)
        .id();
    let mut spell_builder =
        scenario.add_spell_to_hand_from_oracle(P0, "Agonizing Remorse", false, AGONIZING_REMORSE);
    spell_builder.with_mana_cost(ManaCost::Cost {
        shards: vec![ManaCostShard::Black],
        generic: 1,
    });
    let spell = spell_builder.id();
    let mut runner = scenario.build();
    flood_mana(&mut runner);
    assert_eq!(
        runner.state().zone_storage_seat(Zone::Graveyard, P1),
        P0,
        "Dandân stores seat 1's graveyard on seat 0"
    );
    assert!(
        runner.state().players[P1.0 as usize].graveyard.is_empty(),
        "non-storing seat's raw graveyard vec is empty"
    );

    cast_to_reveal_choice(&mut runner, spell);
    assert_eq!(
        reveal_offered(&runner),
        vec![grave_card],
        "shared graveyard card is offered when targeting the non-storing seat"
    );
}

/// Three-player board with P0 casting at P1: P1's hand holds `hand_names` and
/// their graveyard holds `grave_names`; P2 is a bystander with one creature.
struct ThreePlayerBoard {
    hand: Vec<ObjectId>,
    graves: Vec<ObjectId>,
    bystander: ObjectId,
    spell: ObjectId,
}

fn setup_three_player(hand_names: &[&str], grave_names: &[&str]) -> (GameRunner, ThreePlayerBoard) {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    // A stocked library, so that no draw step ends the game.
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Filler A", "Filler B", "Filler C", "Filler D"]);
    }
    let mut hand = Vec::with_capacity(hand_names.len());
    for name in hand_names {
        let mut card = scenario.add_creature_to_hand(P1, name, 1, 1);
        card.with_mana_cost(ManaCost::Cost {
            shards: vec![],
            generic: 2,
        });
        hand.push(card.id());
    }
    let mut graves = Vec::with_capacity(grave_names.len());
    for name in grave_names {
        graves.push(scenario.add_creature_to_graveyard(P1, name, 2, 2).id());
    }
    let bystander = scenario.add_creature(P2, "Bystander", 2, 2).id();
    let mut spell_builder =
        scenario.add_spell_to_hand_from_oracle(P0, "Agonizing Remorse", false, AGONIZING_REMORSE);
    spell_builder.with_mana_cost(ManaCost::Cost {
        shards: vec![ManaCostShard::Black],
        generic: 1,
    });
    let spell = spell_builder.id();
    let mut runner = scenario.build();
    flood_mana(&mut runner);
    (
        runner,
        ThreePlayerBoard {
            hand,
            graves,
            bystander,
            spell,
        },
    )
}

/// CR 104.3a + CR 800.4a + CR 608.2d + CR 609.3: the target opponent leaves
/// while Agonizing Remorse's post-reveal choice is open. Their graveyard card
/// leaves the game with them, so the authoritative choice is empty: the spell
/// exiles nothing and its caster still loses exactly 1 life.
#[test]
fn agonizing_remorse_departed_opponent_graveyard_card_is_cleared() {
    let (mut runner, board) = setup_three_player(&[], &["Grizzly Bears"]);
    let life_before = life_of(&runner, P0);
    cast_to_reveal_choice(&mut runner, board.spell);
    assert_eq!(
        reveal_offered(&runner),
        board.graves,
        "reach: the graveyard card is offered before the departure"
    );
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("a player may concede at any time");
    // The emptied choice settles through the prompt's own answer path: the
    // exile leg finds nothing to exile while the life loss still resolves.
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty(),
        "the emptied choice settles and the spell finishes, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().objects[&board.spell].zone,
        Zone::Graveyard,
        "the spell finishes resolving"
    );
    assert_eq!(
        runner.state().objects[&board.graves[0]].zone,
        Zone::Exile,
        "the departed opponent's card left the game with them; the spell exiled nothing"
    );
    assert_eq!(
        runner.state().objects[&board.bystander].zone,
        Zone::Battlefield,
        "nothing else moved"
    );
    assert_eq!(
        life_of(&runner, P0),
        life_before - 1,
        "caster loses exactly 1 life"
    );
}

/// CR 104.3a + CR 800.4a + CR 608.2d + CR 609.3 (hostile): the same empty
/// settle when the departed opponent had a non-empty hand — the cleared pool
/// is the cross-zone whole (hand + graveyard), not a graveyard-only path.
#[test]
fn agonizing_remorse_departed_opponent_hand_and_graveyard_cards_are_cleared() {
    let (mut runner, board) = setup_three_player(&["Hand Nonland"], &["Grave Card"]);
    let life_before = life_of(&runner, P0);
    cast_to_reveal_choice(&mut runner, board.spell);
    let mut offered = reveal_offered(&runner);
    offered.sort();
    let mut expected = board.hand.clone();
    expected.extend(board.graves.iter().copied());
    expected.sort();
    assert_eq!(
        offered, expected,
        "reach: hand and graveyard cards are offered before the departure"
    );
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("a player may concede at any time");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && runner.state().stack.is_empty(),
        "the emptied choice settles and the spell finishes, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().objects[&board.spell].zone,
        Zone::Graveyard,
        "the spell finishes resolving"
    );
    for id in board.hand.iter().chain(board.graves.iter()) {
        assert_eq!(
            runner.state().objects[id].zone,
            Zone::Exile,
            "the departed opponent's cards left the game with them; the spell exiled nothing"
        );
    }
    assert_eq!(
        runner.state().objects[&board.bystander].zone,
        Zone::Battlefield,
        "nothing else moved"
    );
    assert_eq!(
        life_of(&runner, P0),
        life_before - 1,
        "caster loses exactly 1 life"
    );
}
