//! Regression for GitHub issue #431 — Gemstone Caverns' opening-hand ability
//! silently dropped part of its text.
//!
//! Oracle text:
//!   "If this card is in your opening hand and you're not the starting player,
//!    you may begin the game with Gemstone Caverns on the battlefield with a
//!    luck counter on it. If you do, exile a card from your hand."
//!
//! The exported card data must retain the full `BeginGame` ability: Gemstone
//! Caverns enters with its luck counter, then its `IfYouDo` rider exiles a card
//! from its controller's hand.
//!
//! These tests drive the real begin-game / mulligan flow through `apply`:
//!   - accept the opt-in: Gemstone Caverns enters with a luck counter and an
//!     exile prompt is surfaced.
//!   - decline the opt-in: no exile prompt is surfaced (the `IfYouDo` gate
//!     evaluates false).
//!
//! No synthetic events — every step goes through `apply` / the public
//! game-start entry point.

use engine::database::card_db::CardDatabase;
use engine::game::deck_loading::create_object_from_card_face;
use engine::game::mana_abilities::is_mana_ability;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::{apply, start_game_with_starting_player};
use engine::types::ability::AbilityKind;
use engine::types::actions::{GameAction, MulliganChoice};
use engine::types::counter::CounterType;
use engine::types::game_state::{
    GameState, ManaChoice, ManaChoiceContext, ManaChoicePrompt, WaitingFor,
};
use engine::types::mana::ManaType;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use std::collections::HashSet;

use crate::support::shared_card_db as load_db;
use crate::support::shared_card_export_json as load_export;

/// Build a 2-player game where the non-starting player (P1) has a 7-card
/// library consisting of Gemstone Caverns plus six basic lands. After the
/// opening-hand draw the entire library becomes P1's opening hand regardless of
/// shuffle order, so Gemstone Caverns is guaranteed to be in the opening hand.
///
/// Returns the state with the game started, the mulligan flow active, and the
/// Gemstone mana ability's exported definition index.
fn setup_game_with_gemstone_owner(
    db: &CardDatabase,
    gemstone_owner: PlayerId,
) -> (GameState, usize) {
    setup_table(db, 2, PlayerId(0), &[gemstone_owner])
}

/// The format that admits `player_count` seats: Standard seats exactly two
/// players, so three or more seats use Free-for-All.
fn format_for_seats(player_count: u8) -> engine::types::format::FormatConfig {
    if player_count > 2 {
        engine::types::format::FormatConfig::free_for_all()
    } else {
        engine::types::format::FormatConfig::standard()
    }
}

/// Build a `player_count`-seat game where each seat in `gemstone_owners` has
/// Gemstone Caverns plus six Forests as its whole library (so Caverns is in its
/// opening hand) and every other seat has seven Forests. `starting_player`
/// takes the first turn, so Caverns' "you're not the starting player"
/// condition holds for every owner except that seat.
fn setup_table(
    db: &CardDatabase,
    player_count: u8,
    starting_player: PlayerId,
    gemstone_owners: &[PlayerId],
) -> (GameState, usize) {
    let mut state = GameState::new(format_for_seats(player_count), player_count, 42);

    let gemstone = db
        .get_face_by_name("Gemstone Caverns")
        .expect("Gemstone Caverns must be in the card database");
    let forest = db
        .get_face_by_name("Forest")
        .expect("Forest must be in the card database");
    let gemstone_mana_ability_index = gemstone
        .abilities
        .iter()
        .position(|ability| ability.kind == AbilityKind::Activated && is_mana_ability(ability))
        .expect("exported Gemstone Caverns must include an activated mana ability");

    for player in (0..player_count).map(PlayerId) {
        if gemstone_owners.contains(&player) {
            let gemstone_id = create_object_from_card_face(&mut state, gemstone, player);
            assert_eq!(
                state.objects[&gemstone_id].abilities[gemstone_mana_ability_index],
                gemstone.abilities[gemstone_mana_ability_index],
                "the runtime Gemstone Caverns object must retain its exported mana ability"
            );
            for _ in 0..6 {
                create_object_from_card_face(&mut state, forest, player);
            }
        } else {
            for _ in 0..7 {
                create_object_from_card_face(&mut state, forest, player);
            }
        }
    }

    let result = start_game_with_starting_player(&mut state, starting_player);
    state.waiting_for = result.waiting_for;
    (state, gemstone_mana_ability_index)
}

fn setup_game(db: &CardDatabase) -> (GameState, usize) {
    setup_game_with_gemstone_owner(db, PlayerId(1))
}

/// Drive both players to `Keep` through `apply`, leaving the game at the
/// begin-game opt-in prompt for Gemstone Caverns.
fn keep_both_hands(state: &mut GameState) {
    // Both players keep their opening hands. Drive the actual pending player so
    // the helper remains correct when a begin-game ability belongs to either
    // seat.
    while let WaitingFor::MulliganDecision { pending, .. } = &state.waiting_for {
        let Some(entry) = pending.first() else {
            break;
        };
        let result = apply(
            state,
            entry.player,
            GameAction::MulliganDecision {
                choice: MulliganChoice::Keep,
            },
        )
        .expect("Keep decision must succeed");
        state.waiting_for = result.waiting_for;
    }
}

/// Locate Gemstone Caverns in P1's hand.
fn gemstone_in_hand(state: &GameState) -> engine::types::identifiers::ObjectId {
    gemstone_in_player_hand(state, PlayerId(1))
}

fn gemstone_in_player_hand(
    state: &GameState,
    player: PlayerId,
) -> engine::types::identifiers::ObjectId {
    *state.players[player.0 as usize]
        .hand
        .iter()
        .find(|id| state.objects[id].name == "Gemstone Caverns")
        .expect("Gemstone Caverns must be in the player's opening hand")
}

/// The integration fixture is intentionally small and can lag the production
/// export. Pin the serialized contract in the full export, where a dropped
/// condition or a widened counter scope would otherwise be invisible.
#[test]
fn gemstone_caverns_full_export_retains_luck_counter_mana_contract() {
    let Some(export) = load_export() else {
        return;
    };
    let card = export
        .get("gemstone caverns")
        .expect("Gemstone Caverns must be in the full card-data export");
    let abilities = card
        .get("abilities")
        .and_then(|value| value.as_array())
        .expect("Gemstone Caverns abilities must be an array");

    assert_eq!(
        abilities.len(),
        2,
        "the full export must retain exactly Gemstone Caverns' BeginGame and mana abilities"
    );
    assert_eq!(
        abilities[0].get("kind").and_then(|value| value.as_str()),
        Some("BeginGame"),
        "the first exported ability must remain the opening-hand ability"
    );

    let mana = &abilities[1];
    assert_eq!(
        mana.get("kind").and_then(|value| value.as_str()),
        Some("Activated"),
        "the second exported ability must remain Gemstone Caverns' activated mana ability"
    );
    assert_eq!(
        mana.get("effect")
            .and_then(|effect| effect.get("type"))
            .and_then(|value| value.as_str()),
        Some("Mana"),
        "the base branch must produce mana"
    );
    assert_eq!(
        mana.get("effect")
            .and_then(|effect| effect.get("produced"))
            .and_then(|produced| produced.get("type"))
            .and_then(|value| value.as_str()),
        Some("Colorless"),
        "the base branch must produce colorless mana"
    );

    let conditional = mana
        .get("sub_ability")
        .expect("the exported mana ability must retain its conditional replacement branch");
    assert_eq!(
        conditional
            .get("effect")
            .and_then(|effect| effect.get("type"))
            .and_then(|value| value.as_str()),
        Some("Mana"),
        "the luck-counter replacement branch must also produce mana"
    );
    let quantity = conditional
        .get("condition")
        .and_then(|condition| condition.get("inner"))
        .and_then(|inner| inner.get("lhs"))
        .and_then(|lhs| lhs.get("qty"))
        .expect("the replacement branch must compare counters on Gemstone Caverns");
    assert_eq!(
        conditional
            .get("condition")
            .and_then(|condition| condition.get("type"))
            .and_then(|value| value.as_str()),
        Some("ConditionInstead"),
        "the luck-counter branch must replace, rather than supplement, colorless mana"
    );
    assert_eq!(
        quantity.get("type").and_then(|value| value.as_str()),
        Some("CountersOn"),
        "the replacement condition must inspect a counter quantity"
    );
    assert_eq!(
        quantity
            .get("scope")
            .and_then(|scope| scope.get("type"))
            .and_then(|value| value.as_str()),
        Some("Source"),
        "the counter condition must inspect Gemstone Caverns itself"
    );
    assert_eq!(
        quantity
            .get("counter_type")
            .and_then(|value| value.as_str()),
        Some("luck"),
        "the counter condition must inspect Generic(luck), not every counter"
    );
    let condition = conditional
        .get("condition")
        .and_then(|condition| condition.get("inner"))
        .expect("the replacement condition must have an inner quantity comparison");
    assert_eq!(
        condition.get("comparator").and_then(|value| value.as_str()),
        Some("GE"),
        "the luck-counter replacement must require at least one counter"
    );
    assert_eq!(
        condition
            .get("rhs")
            .and_then(|rhs| rhs.get("type"))
            .and_then(|value| value.as_str()),
        Some("Fixed")
    );
    assert_eq!(
        condition
            .get("rhs")
            .and_then(|rhs| rhs.get("value"))
            .and_then(|value| value.as_i64()),
        Some(1),
        "the luck-counter replacement threshold must be one"
    );
    let produced = conditional
        .get("effect")
        .and_then(|effect| effect.get("produced"))
        .expect("the replacement branch must define produced mana");
    assert_eq!(
        produced.get("type").and_then(|value| value.as_str()),
        Some("AnyOneColor")
    );
    assert_eq!(
        produced
            .get("color_options")
            .and_then(|value| value.as_array())
            .expect("the replacement branch must offer colors")
            .iter()
            .filter_map(|value| value.as_str())
            .collect::<std::collections::BTreeSet<_>>(),
        ["White", "Blue", "Black", "Red", "Green"]
            .into_iter()
            .collect(),
        "the replacement must offer all five colors"
    );
}

#[test]
fn gemstone_caverns_accept_enters_with_luck_counter_and_prompts_exile() {
    let Some(db) = load_db() else {
        return;
    };
    let (mut state, gemstone_mana_ability_index) = setup_game(db);
    keep_both_hands(&mut state);

    let gemstone_id = gemstone_in_hand(&state);
    let expected_exile_candidates = state.players[1]
        .hand
        .iter()
        .copied()
        .filter(|id| *id != gemstone_id)
        .collect::<Vec<_>>();

    // The begin-game opt-in for Gemstone Caverns must be surfaced to P1.
    let WaitingFor::OptionalEffectChoice { player, .. } = &state.waiting_for else {
        panic!(
            "expected begin-game OptionalEffectChoice prompt, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*player, PlayerId(1), "the prompt must be for P1");

    // Accept the begin-game opt-in.
    let result = apply(
        &mut state,
        PlayerId(1),
        GameAction::DecideOptionalEffect { accept: true },
    )
    .expect("accepting the begin-game opt-in must succeed");
    state.waiting_for = result.waiting_for;

    // CR 103.6a: Gemstone Caverns is now on the battlefield.
    assert_eq!(
        state.objects[&gemstone_id].zone,
        Zone::Battlefield,
        "Gemstone Caverns must enter the battlefield after accepting",
    );

    // CR 122.1: it entered with exactly one luck counter — without this the
    // {T} ability would only ever tap for {C}.
    let luck = CounterType::Generic("luck".to_string());
    assert_eq!(
        state.objects[&gemstone_id]
            .counters(Reader::Outside)
            .get(&luck)
            .copied(),
        Some(1),
        "Gemstone Caverns must enter with one luck counter, got counters {:?}",
        state.objects[&gemstone_id].counters(Reader::Outside),
    );

    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        count,
        zone,
        destination,
        ..
    } = &state.waiting_for
    else {
        panic!(
            "accepting must surface a hand-to-exile EffectZoneChoice, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*player, PlayerId(1), "P1 must choose the exiled card");
    assert_eq!(*count, 1, "exactly one card must be exiled");
    assert_eq!(*zone, Zone::Hand, "the choice must come from P1's hand");
    assert_eq!(
        *destination,
        Some(Zone::Exile),
        "the selected card must be exiled"
    );
    assert_eq!(
        cards.iter().copied().collect::<HashSet<_>>(),
        expected_exile_candidates
            .into_iter()
            .collect::<HashSet<_>>(),
        "only P1's non-Gemstone opening-hand cards are legal exile candidates"
    );
    assert!(
        cards.iter().all(|id| state.players[1].hand.contains(id)),
        "every exile candidate must still be in P1's hand; candidates={cards:?}"
    );
    assert!(
        cards.iter().all(|id| !state.players[0].hand.contains(id)),
        "P0's cards must never be exile candidates; candidates={cards:?}"
    );

    let exiled_card = cards[0];
    let result = apply(
        &mut state,
        PlayerId(1),
        GameAction::SelectCards {
            cards: vec![exiled_card],
        },
    )
    .expect("selecting a legal P1 hand card to exile must succeed");
    state.waiting_for = result.waiting_for;

    assert_eq!(
        state.objects[&exiled_card].zone,
        Zone::Exile,
        "the selected card must leave P1's hand for exile"
    );
    assert!(
        !state.players[1].hand.contains(&exiled_card),
        "the selected card must no longer be in P1's hand"
    );
    assert_eq!(
        state.objects[&gemstone_id].zone,
        Zone::Battlefield,
        "Gemstone Caverns remains on the battlefield after the exile rider"
    );
    assert_eq!(
        state.objects[&gemstone_id]
            .counters(Reader::Outside)
            .get(&luck)
            .copied(),
        Some(1),
        "Gemstone Caverns retains its luck counter after the exile rider"
    );
    // CR 103.6 + CR 103.8: with the exile rider answered the pregame is over, so
    // the starting player (P0), not P1, receives priority in the first turn's
    // upkeep. P1 gets priority once P0 passes.
    assert_eq!(
        (state.phase, &state.waiting_for),
        (
            Phase::Upkeep,
            &WaitingFor::Priority {
                player: PlayerId(0)
            }
        ),
        "the pregame must hand the first turn to the starting player"
    );
    let result = apply(&mut state, PlayerId(0), GameAction::PassPriority)
        .expect("the starting player must be able to pass priority");
    state.waiting_for = result.waiting_for;
    assert_eq!(
        state.waiting_for,
        WaitingFor::Priority {
            player: PlayerId(1)
        },
        "after P0 passes in an empty-stack upkeep, P1 receives priority"
    );

    let runtime_mana_ability = &state.objects[&gemstone_id].abilities[gemstone_mana_ability_index];
    assert_eq!(runtime_mana_ability.kind, AbilityKind::Activated);
    assert!(
        is_mana_ability(runtime_mana_ability),
        "the exported Gemstone mana ability must be present on its runtime object"
    );
    let result = apply(
        &mut state,
        PlayerId(1),
        GameAction::ActivateAbility {
            source_id: gemstone_id,
            ability_index: gemstone_mana_ability_index,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("P1 must be able to activate Gemstone Caverns' exported mana ability");
    state.waiting_for = result.waiting_for;

    let WaitingFor::ChooseManaColor {
        player,
        choice: ManaChoicePrompt::SingleColor { options },
        context: ManaChoiceContext::ManaAbility(pending),
    } = &state.waiting_for
    else {
        panic!(
            "Gemstone Caverns must surface its mana-color choice, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*player, PlayerId(1), "P1 chooses the mana color");
    assert_eq!(pending.player, PlayerId(1));
    assert_eq!(pending.source_id, gemstone_id);
    assert_eq!(pending.ability_index, Some(gemstone_mana_ability_index));
    assert_eq!(
        options,
        &vec![
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
            ManaType::Green,
        ],
        "a luck counter lets Gemstone Caverns produce one mana of any color"
    );

    let result = apply(
        &mut state,
        PlayerId(1),
        GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Blue),
            count: 1,
        },
    )
    .expect("P1 must be able to choose blue mana");
    state.waiting_for = result.waiting_for;

    let mana_pool = &state.players[1].mana_pool;
    assert_eq!(mana_pool.count_color(ManaType::Blue), 1);
    assert_eq!(mana_pool.count_color(ManaType::Colorless), 0);
    assert_eq!(mana_pool.total(), 1);
    assert!(state.objects[&gemstone_id].tapped);
}

#[test]
fn gemstone_caverns_without_luck_makes_colorless_despite_controller_luck_elsewhere() {
    let Some(db) = load_db() else {
        return;
    };

    let luck = CounterType::Generic("luck".to_string());
    let mut scenario = GameScenario::new();
    let gemstone = scenario.add_real_card(P0, "Gemstone Caverns", Zone::Battlefield, db);
    let other_permanent = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    scenario.with_counter(other_permanent, luck.clone(), 1);
    let mut runner = scenario.build();

    // Production path: objects are rehydrated from card-data after deck loading.
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let mana_ability_index = runner.state().objects[&gemstone]
        .abilities
        .iter()
        .position(|ability| ability.kind == AbilityKind::Activated && is_mana_ability(ability))
        .expect("exported Gemstone Caverns must include an activated mana ability");
    assert!(
        !runner.state().objects[&gemstone]
            .counters(Reader::Outside)
            .contains_key(&luck),
        "Gemstone Caverns must begin this scenario without a luck counter"
    );
    assert_eq!(
        runner.state().objects[&other_permanent]
            .counters(Reader::Outside)
            .get(&luck)
            .copied(),
        Some(1),
        "the same controller's other permanent supplies the scope-regression witness"
    );

    runner
        .act(GameAction::ActivateAbility {
            source_id: gemstone,
            ability_index: mana_ability_index,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("the public activation action must activate Gemstone Caverns");

    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseManaColor { .. }
        ),
        "without a luck counter on Gemstone Caverns, its mana ability must not prompt for color"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "the colorless mana ability must resolve immediately, got {:?}",
        runner.state().waiting_for
    );
    let mana_pool = &runner.state().players[P0.0 as usize].mana_pool;
    assert_eq!(
        mana_pool.count_color(ManaType::Colorless),
        1,
        "without its own luck counter, Gemstone Caverns must add exactly {{C}}"
    );
    assert_eq!(
        mana_pool.total(),
        1,
        "the activation must add exactly one mana"
    );
    assert!(
        runner.state().objects[&gemstone].tapped,
        "the public activation must pay Gemstone Caverns' tap cost"
    );
}

/// Accept Gemstone Caverns' begin-game opt-in for `player` and answer its
/// "If you do, exile a card from your hand" choice with the first candidate
/// named `exile_name`. Returns the exiled card. Leaves `state.waiting_for` at
/// whatever the engine produced after the exile choice.
fn accept_and_exile(
    state: &mut GameState,
    player: PlayerId,
    exile_name: &str,
) -> engine::types::identifiers::ObjectId {
    let WaitingFor::OptionalEffectChoice {
        player: prompted, ..
    } = &state.waiting_for
    else {
        panic!(
            "expected the begin-game opt-in for {player:?}, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(
        *prompted, player,
        "the opt-in must be offered to {player:?}"
    );

    let result = apply(
        state,
        player,
        GameAction::DecideOptionalEffect { accept: true },
    )
    .expect("accepting the begin-game opt-in must succeed");
    state.waiting_for = result.waiting_for;

    let WaitingFor::EffectZoneChoice {
        player: chooser,
        cards,
        ..
    } = &state.waiting_for
    else {
        panic!(
            "accepting must surface the exile choice, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*chooser, player, "the exile choice belongs to {player:?}");
    let exiled_card = *cards
        .iter()
        .find(|id| state.objects[id].name == exile_name)
        .unwrap_or_else(|| panic!("{exile_name} must be a legal exile candidate: {cards:?}"));
    let result = apply(
        state,
        player,
        GameAction::SelectCards {
            cards: vec![exiled_card],
        },
    )
    .expect("exiling a card from hand must succeed");
    state.waiting_for = result.waiting_for;
    assert_eq!(state.objects[&exiled_card].zone, Zone::Exile);
    exiled_card
}

/// CR 103.6 + CR 103.8: no beginning-of-game action is left, so the first turn
/// proceeds to the starting player's upkeep priority and the pregame is over.
fn assert_first_turn_begins(state: &GameState, starting_player: PlayerId) {
    assert_eq!(
        (
            state.phase,
            &state.waiting_for,
            state.resolving_begin_game_abilities,
            state.pending_begin_game_abilities.is_empty(),
        ),
        (
            Phase::Upkeep,
            &WaitingFor::Priority {
                player: starting_player
            },
            false,
            true,
        ),
        "the pregame must end and the starting player must receive upkeep priority"
    );
}

/// Gemstone Caverns, printed text:
///   "If this card is in your opening hand and you're not the starting player,
///    you may begin the game with Gemstone Caverns on the battlefield with a
///    luck counter on it. If you do, exile a card from your hand.
///    {T}: Add {C}. If Gemstone Caverns has a luck counter on it, instead add
///    one mana of any color."
///
/// CR 103.6 + CR 103.8: once the exile choice is answered, no beginning-of-game
/// action is left, so the pregame must end and the starting player's first turn
/// must proceed to their upkeep priority.
#[test]
fn gemstone_caverns_exile_choice_ends_the_pregame() {
    let Some(db) = load_db() else {
        return;
    };
    let (mut state, _) = setup_game(db);
    keep_both_hands(&mut state);

    accept_and_exile(&mut state, PlayerId(1), "Forest");

    assert_first_turn_begins(&state, PlayerId(0));
}

/// Both seats open with Gemstone Caverns. Only the non-starting player's copy
/// is offered; the starting player keeps theirs in hand and the pregame still
/// ends once P1's exile choice is answered.
#[test]
fn gemstone_caverns_in_both_hands_offers_only_the_non_starting_copy() {
    let Some(db) = load_db() else {
        return;
    };
    let (mut state, _) = setup_table(db, 2, PlayerId(0), &[PlayerId(0), PlayerId(1)]);
    keep_both_hands(&mut state);

    let starters_copy = gemstone_in_player_hand(&state, PlayerId(0));
    accept_and_exile(&mut state, PlayerId(1), "Forest");

    assert_first_turn_begins(&state, PlayerId(0));
    assert_eq!(
        state.objects[&starters_copy].zone,
        Zone::Hand,
        "the starting player's Gemstone Caverns is never offered and stays in hand"
    );
}

/// The non-starting seat is P0 when P1 takes the first turn: the same flow must
/// end with P1 (the starting player) holding upkeep priority.
#[test]
fn gemstone_caverns_exile_choice_ends_the_pregame_when_p1_starts() {
    let Some(db) = load_db() else {
        return;
    };
    let (mut state, _) = setup_table(db, 2, PlayerId(1), &[PlayerId(0)]);
    keep_both_hands(&mut state);

    accept_and_exile(&mut state, PlayerId(0), "Forest");

    assert_first_turn_begins(&state, PlayerId(1));
}

/// Four seats; every non-starting seat opens with Gemstone Caverns. Answering
/// one seat's exile choice must hand the pregame to the next seat's opt-in, not
/// end it, and only the last seat's answer starts the first turn.
#[test]
fn gemstone_caverns_exile_choice_continues_to_the_next_seat_then_ends() {
    let Some(db) = load_db() else {
        return;
    };
    let (mut state, _) = setup_table(db, 4, PlayerId(0), &[PlayerId(1), PlayerId(2), PlayerId(3)]);
    keep_both_hands(&mut state);

    // P1 accepts and exiles: the pregame is not over, P2's opt-in is next.
    accept_and_exile(&mut state, PlayerId(1), "Forest");
    let WaitingFor::OptionalEffectChoice { player, .. } = &state.waiting_for else {
        panic!(
            "P2's begin-game opt-in must follow P1's exile choice, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*player, PlayerId(2));
    assert!(state.resolving_begin_game_abilities);

    // P2 declines: P3's opt-in is next.
    let result = apply(
        &mut state,
        PlayerId(2),
        GameAction::DecideOptionalEffect { accept: false },
    )
    .expect("declining the begin-game opt-in must succeed");
    state.waiting_for = result.waiting_for;
    let WaitingFor::OptionalEffectChoice { player, .. } = &state.waiting_for else {
        panic!(
            "P3's begin-game opt-in must follow P2's decline, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*player, PlayerId(3));

    // P3 accepts and exiles: nothing is left, so the first turn begins.
    accept_and_exile(&mut state, PlayerId(3), "Forest");
    assert_first_turn_begins(&state, PlayerId(0));
}

/// Build a `player_count`-seat game in which each listed seat's whole library
/// (and so its opening hand) is the named cards; every other seat has seven
/// Forests.
fn setup_libraries(
    db: &CardDatabase,
    player_count: u8,
    starting_player: PlayerId,
    libraries: &[(PlayerId, Vec<&str>)],
) -> GameState {
    let mut state = GameState::new(format_for_seats(player_count), player_count, 42);
    for player in (0..player_count).map(PlayerId) {
        let names = libraries
            .iter()
            .find(|(seat, _)| *seat == player)
            .map(|(_, names)| names.clone())
            .unwrap_or_else(|| vec!["Forest"; 7]);
        for name in names {
            let face = db
                .get_face_by_name(name)
                .unwrap_or_else(|| panic!("{name} must be in the card database"));
            create_object_from_card_face(&mut state, face, player);
        }
    }
    let result = start_game_with_starting_player(&mut state, starting_player);
    state.waiting_for = result.waiting_for;
    state
}

/// Move the first card named `name` to the front of `player`'s opening hand, so
/// its beginning-of-game ability is the first one that seat is offered.
fn move_to_front_of_hand(state: &mut GameState, player: PlayerId, name: &str) {
    let hand = &mut state.players[player.0 as usize].hand;
    let index = hand
        .iter()
        .position(|id| state.objects[id].name == name)
        .unwrap_or_else(|| panic!("{name} must be in {player:?}'s opening hand"));
    let id = hand.remove(index);
    hand.push_front(id);
}

/// Two Gemstone Caverns in one opening hand, and a later seat holding Leyline of
/// the Void ("If this card is in your opening hand, you may begin the game with
/// it on the battlefield. If a card would be put into an opponent's graveyard
/// from anywhere, exile it instead."). Gemstone Caverns is legendary. State-based
/// actions are not checked until the first upkeep (CR 103.6 + CR 103.8 + CR
/// 117.5), so the later seat must still be offered Leyline first. At the first
/// upkeep's check P1 chooses one Caverns to keep (CR 704.5j); the other would go
/// to its owner P1's graveyard, so P2's Leyline exiles it instead.
#[test]
fn gemstone_caverns_pregame_finishes_before_the_legend_rule_runs() {
    let Some(db) = load_db() else {
        return;
    };
    let mut state = setup_libraries(
        db,
        3,
        PlayerId(0),
        &[
            (
                PlayerId(1),
                vec![
                    "Gemstone Caverns",
                    "Gemstone Caverns",
                    "Forest",
                    "Forest",
                    "Forest",
                    "Forest",
                    "Forest",
                ],
            ),
            (
                PlayerId(2),
                vec![
                    "Leyline of the Void",
                    "Forest",
                    "Forest",
                    "Forest",
                    "Forest",
                    "Forest",
                    "Forest",
                ],
            ),
        ],
    );
    keep_both_hands(&mut state);

    accept_and_exile(&mut state, PlayerId(1), "Forest");
    accept_and_exile(&mut state, PlayerId(1), "Forest");

    // Both Caverns are on the battlefield, yet nobody has been asked to choose
    // a legend: the next seat takes its opening-hand action first.
    let WaitingFor::OptionalEffectChoice { player, .. } = &state.waiting_for else {
        panic!(
            "P2's Leyline of the Void opt-in must follow P1's last exile choice, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*player, PlayerId(2));
    assert!(state.resolving_begin_game_abilities);

    let result = apply(
        &mut state,
        PlayerId(2),
        GameAction::DecideOptionalEffect { accept: true },
    )
    .expect("accepting Leyline of the Void's begin-game opt-in must succeed");
    state.waiting_for = result.waiting_for;

    // The first state-based-action check finds two legendary Gemstone Caverns.
    let WaitingFor::ChooseLegend {
        player, candidates, ..
    } = &state.waiting_for
    else {
        panic!(
            "the legend rule must be applied once the pregame is over, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*player, PlayerId(1));
    let (keep, extra) = (candidates[0], candidates[1]);
    // Wizards' Gemstone Caverns ruling: the legend rule waits until just before
    // the starting player gets priority in the game's first upkeep step.
    assert_eq!(
        (
            state.phase,
            state.resolving_begin_game_abilities,
            state.pending_begin_game_abilities.is_empty(),
        ),
        (Phase::Upkeep, false, true),
        "the legend rule is applied in the first upkeep, after the pregame ended"
    );
    let result = apply(&mut state, PlayerId(1), GameAction::ChooseLegend { keep })
        .expect("choosing which Gemstone Caverns to keep must succeed");
    state.waiting_for = result.waiting_for;

    assert_first_turn_begins(&state, PlayerId(0));
    assert_eq!(state.objects[&keep].zone, Zone::Battlefield);
    assert_eq!(
        state.objects[&extra].zone,
        Zone::Exile,
        "Leyline of the Void exiles the extra Gemstone Caverns instead of graveyarding it"
    );
}

/// Leyline of Transformation: "If this card is in your opening hand, you may
/// begin the game with it on the battlefield. As this enchantment enters, choose
/// a creature type. ..." Its follow-up choice is a named-choice answer
/// (`ChooseOption`), not a card selection: answering it must continue the same
/// queue to P1's Gemstone Caverns, then start the first turn.
#[test]
fn gemstone_caverns_queue_continues_after_a_named_choice_answer() {
    let Some(db) = load_db() else {
        return;
    };
    let mut state = setup_libraries(
        db,
        2,
        PlayerId(0),
        &[(
            PlayerId(1),
            vec![
                "Leyline of Transformation",
                "Gemstone Caverns",
                "Forest",
                "Forest",
                "Forest",
                "Forest",
                "Forest",
            ],
        )],
    );
    move_to_front_of_hand(&mut state, PlayerId(1), "Leyline of Transformation");
    keep_both_hands(&mut state);

    let result = apply(
        &mut state,
        PlayerId(1),
        GameAction::DecideOptionalEffect { accept: true },
    )
    .expect("accepting Leyline of Transformation's begin-game opt-in must succeed");
    state.waiting_for = result.waiting_for;
    let WaitingFor::NamedChoice {
        player, options, ..
    } = &state.waiting_for
    else {
        panic!(
            "Leyline of Transformation must ask for a creature type, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*player, PlayerId(1));
    let choice = options
        .iter()
        .find(|option| option.as_str() == "Human")
        .cloned()
        .expect("Human must be a legal creature type");
    let result = apply(&mut state, PlayerId(1), GameAction::ChooseOption { choice })
        .expect("choosing a creature type must succeed");
    state.waiting_for = result.waiting_for;

    // The answer is recorded on Leyline of Transformation, which is on the
    // battlefield by way of the begin-game ability.
    let leyline = state
        .objects
        .values()
        .find(|object| object.name == "Leyline of Transformation")
        .expect("Leyline of Transformation must exist");
    assert_eq!(leyline.zone, Zone::Battlefield);
    assert_eq!(leyline.chosen_creature_type(), Some("Human"));

    // The named-choice answer continues the queue: P1's Gemstone Caverns is next.
    let WaitingFor::OptionalEffectChoice { player, .. } = &state.waiting_for else {
        panic!(
            "Gemstone Caverns' opt-in must follow the creature-type answer, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*player, PlayerId(1));
    assert!(state.resolving_begin_game_abilities);

    accept_and_exile(&mut state, PlayerId(1), "Forest");
    assert_first_turn_begins(&state, PlayerId(0));
}

/// Devourer of Destiny: "You may reveal this card from your opening hand. If
/// you do, at the beginning of your first upkeep, look at the top four cards of
/// your library. You may put one of those cards back on top of your library.
/// Exile the rest." Its reveal is offered only to a card still in the opening
/// hand (CR 103.6): when Gemstone Caverns' earlier exile choice exiles it, the
/// queued offer is gone and the pregame ends.
#[test]
fn gemstone_caverns_exiling_a_queued_begin_game_card_drops_its_offer() {
    let Some(db) = load_db() else {
        return;
    };
    let mut state = setup_libraries(
        db,
        2,
        PlayerId(0),
        &[(
            PlayerId(1),
            vec![
                "Gemstone Caverns",
                "Devourer of Destiny",
                "Forest",
                "Forest",
                "Forest",
                "Forest",
                "Forest",
            ],
        )],
    );
    move_to_front_of_hand(&mut state, PlayerId(1), "Gemstone Caverns");
    keep_both_hands(&mut state);

    let devourer = accept_and_exile(&mut state, PlayerId(1), "Devourer of Destiny");

    assert_first_turn_begins(&state, PlayerId(0));
    assert_eq!(state.objects[&devourer].zone, Zone::Exile);
}

/// Positive control for the Devourer of Destiny test above: when Gemstone
/// Caverns exiles a Forest instead, Devourer is still in P1's opening hand and
/// its optional reveal is offered before the first turn begins.
#[test]
fn gemstone_caverns_leaves_a_queued_begin_game_card_still_in_hand_offered() {
    let Some(db) = load_db() else {
        return;
    };
    let mut state = setup_libraries(
        db,
        2,
        PlayerId(0),
        &[(
            PlayerId(1),
            vec![
                "Gemstone Caverns",
                "Devourer of Destiny",
                "Forest",
                "Forest",
                "Forest",
                "Forest",
                "Forest",
            ],
        )],
    );
    move_to_front_of_hand(&mut state, PlayerId(1), "Gemstone Caverns");
    keep_both_hands(&mut state);

    accept_and_exile(&mut state, PlayerId(1), "Forest");

    let WaitingFor::OptionalEffectChoice {
        player, source_id, ..
    } = &state.waiting_for
    else {
        panic!(
            "Devourer of Destiny's reveal must still be offered, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*player, PlayerId(1));
    assert_eq!(state.objects[source_id].name, "Devourer of Destiny");
    assert!(state.resolving_begin_game_abilities);
}

#[test]
fn gemstone_caverns_decline_surfaces_no_exile_prompt() {
    let Some(db) = load_db() else {
        return;
    };
    let (mut state, _) = setup_game(db);
    keep_both_hands(&mut state);

    let gemstone_id = gemstone_in_hand(&state);
    let hand_size_before = state.players[1].hand.len();

    let WaitingFor::OptionalEffectChoice { player, .. } = &state.waiting_for else {
        panic!(
            "expected begin-game OptionalEffectChoice prompt, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*player, PlayerId(1));

    // Decline the begin-game opt-in.
    let result = apply(
        &mut state,
        PlayerId(1),
        GameAction::DecideOptionalEffect { accept: false },
    )
    .expect("declining the begin-game opt-in must succeed");
    state.waiting_for = result.waiting_for;

    // Gemstone Caverns stays in hand — it was never put onto the battlefield.
    assert_eq!(
        state.objects[&gemstone_id].zone,
        Zone::Hand,
        "declining must leave Gemstone Caverns in hand",
    );

    // The `IfYouDo` gate evaluates false: no exile prompt is surfaced and the
    // game proceeds to Priority. The hand is intact — nothing was exiled.
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "declining must surface no exile prompt — the game proceeds to Priority: {:?}",
        state.waiting_for,
    );
    assert_eq!(
        state.players[1].hand.len(),
        hand_size_before,
        "declining must not exile any card from hand",
    );
}

#[test]
fn gemstone_caverns_starting_player_gets_no_begin_game_prompt() {
    let Some(db) = load_db() else {
        return;
    };
    let (mut state, _) = setup_game_with_gemstone_owner(db, PlayerId(0));
    keep_both_hands(&mut state);

    let gemstone_id = gemstone_in_player_hand(&state, PlayerId(0));

    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "starting player must not receive Gemstone Caverns begin-game prompt: {:?}",
        state.waiting_for,
    );
    assert_eq!(
        state.objects[&gemstone_id].zone,
        Zone::Hand,
        "Gemstone Caverns must stay in the starting player's hand",
    );
}

/// Build a two-player game in which P1's whole library (and so its opening
/// hand) is Gemstone Caverns plus six Forests and P0's is seven Forests, then
/// start it through the CR 103.1 production entry point: a die roll decides who
/// chooses, and that player names the starting player. Returns the state at the
/// mulligan decision.
fn start_through_die_roll_choice(db: &CardDatabase, starting_player: PlayerId) -> GameState {
    let mut state = GameState::new(format_for_seats(2), 2, 42);
    for (player, names) in [
        (PlayerId(0), vec!["Forest"; 7]),
        (
            PlayerId(1),
            std::iter::once("Gemstone Caverns")
                .chain(std::iter::repeat_n("Forest", 6))
                .collect(),
        ),
    ] {
        for name in names {
            let face = db
                .get_face_by_name(name)
                .unwrap_or_else(|| panic!("{name} must be in the card database"));
            create_object_from_card_face(&mut state, face, player);
        }
    }

    let result = engine::game::engine::start_game(&mut state);
    state.waiting_for = result.waiting_for;
    let WaitingFor::ChooseStartingPlayer {
        player: chooser, ..
    } = state.waiting_for
    else {
        panic!(
            "reach guard: the start rests at the CR 103.1 choice, got {:?}",
            state.waiting_for
        );
    };
    let result = apply(
        &mut state,
        chooser,
        GameAction::ChooseStartingPlayer {
            player: starting_player,
        },
    )
    .expect("the die-roll winner names the starting player");
    state.waiting_for = result.waiting_for;
    assert!(
        matches!(state.waiting_for, WaitingFor::MulliganDecision { .. }),
        "reach guard: the mulligan flow is open, got {:?}",
        state.waiting_for
    );
    state
}

/// Issue #8999: Gemstone Caverns' opening-hand action must be offered in a game
/// started the way real games start. CR 103.1: the die-roll winner names the
/// starting player; P0 is named, so P1 is not the starting player and its
/// opening-hand Caverns is offered (CR 103.6 + CR 103.6a). Accepting puts it
/// onto the battlefield with its luck counter and exiles a card from P1's hand.
#[test]
fn gemstone_caverns_is_offered_when_the_die_roll_winner_names_the_opponent_to_start() {
    let Some(db) = load_db() else {
        return;
    };
    let mut state = start_through_die_roll_choice(db, PlayerId(0));
    keep_both_hands(&mut state);

    let caverns = gemstone_in_hand(&state);
    accept_and_exile(&mut state, PlayerId(1), "Forest");

    assert_eq!(state.objects[&caverns].zone, Zone::Battlefield);
    assert_eq!(
        state.objects[&caverns]
            .counters(Reader::Outside)
            .get(&CounterType::Generic("luck".to_string()))
            .copied(),
        Some(1),
        "Gemstone Caverns begins the game with a luck counter on it"
    );
    assert_eq!(
        state.players[1].hand.len(),
        5,
        "P1 put Caverns onto the battlefield and exiled one more card from its seven"
    );
    assert_first_turn_begins(&state, PlayerId(0));
}

/// Issue #8999, the other half of the card: "If this card is in your opening
/// hand and you're not the starting player". CR 103.1: when the die-roll winner
/// names Caverns' holder as the starting player, the condition is false, so no
/// prompt is offered. The first turn begins with Caverns still in P1's hand,
/// where it is an ordinary land that taps for {C}.
#[test]
fn gemstone_caverns_is_not_offered_when_its_holder_is_named_to_start() {
    let Some(db) = load_db() else {
        return;
    };
    let mut state = start_through_die_roll_choice(db, PlayerId(1));
    keep_both_hands(&mut state);

    let caverns = gemstone_in_hand(&state);
    assert_eq!(state.objects[&caverns].zone, Zone::Hand);
    assert_eq!(state.players[1].hand.len(), 7);
    assert_first_turn_begins(&state, PlayerId(1));
}

/// Issue #8999: CR 103.5 + CR 103.6: the opening hand is the hand a player keeps
/// after mulligans, so a non-starting player who mulligans into Gemstone
/// Caverns and keeps is still offered its opening-hand action. P1's library is
/// exactly seven cards, so the redraw is the same seven; P1 bottoms a Forest
/// and keeps six cards with Caverns among them.
#[test]
fn gemstone_caverns_is_offered_after_its_holder_mulligans() {
    let Some(db) = load_db() else {
        return;
    };
    let (mut state, _) = setup_game(db);

    let mut mulliganed = false;
    while let WaitingFor::MulliganDecision { pending, .. } = state.waiting_for.clone() {
        let entry = pending
            .first()
            .expect("a pending mulligan decision")
            .clone();
        let action = match entry.phase {
            engine::types::game_state::MulliganDecisionPhase::BottomCards { count, .. } => {
                assert_eq!(entry.player, PlayerId(1), "only P1 mulliganed");
                let forests: Vec<_> = state.players[1]
                    .hand
                    .iter()
                    .copied()
                    .filter(|id| state.objects[id].name == "Forest")
                    .take(usize::from(count))
                    .collect();
                GameAction::SelectCards { cards: forests }
            }
            engine::types::game_state::MulliganDecisionPhase::Declare
                if entry.player == PlayerId(1) && !mulliganed =>
            {
                mulliganed = true;
                GameAction::MulliganDecision {
                    choice: MulliganChoice::Mulligan,
                }
            }
            engine::types::game_state::MulliganDecisionPhase::Declare => {
                GameAction::MulliganDecision {
                    choice: MulliganChoice::Keep,
                }
            }
        };
        let result = apply(&mut state, entry.player, action).expect("mulligan step");
        state.waiting_for = result.waiting_for;
    }
    assert!(mulliganed, "reach guard: P1 took a mulligan");
    assert_eq!(
        state.players[1].hand.len(),
        6,
        "reach guard: P1 kept six cards after one mulligan"
    );

    let caverns = gemstone_in_hand(&state);
    accept_and_exile(&mut state, PlayerId(1), "Forest");

    assert_eq!(state.objects[&caverns].zone, Zone::Battlefield);
    assert_first_turn_begins(&state, PlayerId(0));
}
