//! Sphinx's Approach — "You may exile this spell and four cards named Sphinx's
//! Approach from your graveyard. If you do, search your library for a Sphinx
//! creature card, put it onto the battlefield, then shuffle."
//!
//! The printed sentence is ONE optional instruction whose object is a compound
//! ("this spell **and** four cards named …"): the parser splits it on " and "
//! and the counted card-zone conjunct takes the primary verb (CR 608.2c). These
//! tests drive the real cast pipeline over that lowered AST:
//!
//!   * CR 608.2c — the instructions resolve in printed order: draw first, then
//!     the optional exile package, then the "If you do" search.
//!   * CR 608.2d — the controller chooses the exact-four graveyard pick while
//!     applying the effect, and may decline "you may"; declining exiles nothing
//!     and the gated search never happens.
//!   * CR 121.1 — "Draw two cards" is two individual card draws.
//!   * CR 701.23 — the search itself is a `SearchChoice`, and its shuffle
//!     emits `PlayerActionKind::ShuffledLibrary`.
//!   * CR 609.3 — a shortfall is read by the counted-pick cardinality
//!     authority; CR 608.2d turns that shortfall into an impossible option.
//!
//! The third test pins CR 608.2d when the graveyard holds fewer than four
//! named copies: the printed package ("this spell **and** four cards named …")
//! cannot be performed in full, so the option is impossible and is never
//! offered. The spell is not exiled, no named copy is exiled, and the gated
//! search never runs.

use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// Verbatim MTGJSON Oracle text (FRA #41 / #442; the same card as STX).
const SPHINX_APPROACH: &str = "Draw two cards. Then you may exile this spell and four cards named \
Sphinx's Approach from your graveyard. If you do, search your library for a Sphinx creature card, \
put it onto the battlefield, then shuffle.\nA deck can have any number of cards named Sphinx's \
Approach.";

struct Board {
    spell: ObjectId,
    /// Named copies staged in the graveyard (fewer than four in the edge case).
    copies: Vec<ObjectId>,
    /// The Sphinx creature the gated search may find.
    sphinx: ObjectId,
}

/// Stages a board where the library's top two cards are filler (so the draw
/// cannot take the Sphinx) and the Sphinx sits beneath them.
fn board(graveyard_copies: usize) -> (GameRunner, Board) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let sphinx = scenario
        .add_creature_to_library_top(P0, "Sphinx of Uthuun", 5, 6)
        .with_subtypes(vec!["Sphinx"])
        .id();
    // Each `add_card_to_library_top` becomes the new top card, so stage the
    // fillers in reverse: final top-down order is Filler A, Filler B, Sphinx.
    scenario.add_card_to_library_top(P0, "Filler B");
    scenario.add_card_to_library_top(P0, "Filler A");

    let copies = (0..graveyard_copies)
        .map(|_| {
            scenario
                .add_spell_to_graveyard(P0, "Sphinx's Approach", true)
                .id()
        })
        .collect();

    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Sphinx's Approach", true, SPHINX_APPROACH)
        .with_mana_cost(ManaCost::zero())
        .id();

    (
        scenario.build(),
        Board {
            spell,
            copies,
            sphinx,
        },
    )
}

/// Commits the cast and passes priority until the spell resolves to its first
/// resolution-time prompt (the printed draw happens before that prompt).
fn cast_to_optional(runner: &mut GameRunner, spell: ObjectId) {
    runner.cast(spell).commit();
    for _ in 0..8 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority must succeed");
    }
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn shuffled(events: &[GameEvent]) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::PlayerPerformedAction {
                player_id: P0,
                action: PlayerActionKind::ShuffledLibrary,
                ..
            }
        )
    })
}

fn assert_priority(runner: &GameRunner) {
    assert!(
        runner.state().stack.is_empty(),
        "reach: the spell must have finished resolving, stack={:?}",
        runner.state().stack
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach: resolution must settle back to priority, got {:?}",
        runner.state().waiting_for
    );
}

/// Happy path: four named copies in the graveyard.
///
/// CR 608.2c + CR 608.2d: the controller accepts the optional package, the
/// exact-four pick exiles all four (the spell itself is exiled by the optional
/// head), the gated search finds the Sphinx, and the library is shuffled.
#[test]
fn sphinx_approach_exiles_the_spell_and_four_named_copies_then_searches() {
    let (mut runner, board) = board(4);
    cast_to_optional(&mut runner, board.spell);

    // CR 121.1: "Draw two cards" resolves before the optional instruction, and
    // the Strixhaven `Named` copies in the graveyard are not drawn.
    assert_eq!(
        runner.state().players[P0.0 as usize].hand.len(),
        2,
        "the first instruction must have drawn two cards, got {:?}",
        runner.state().waiting_for
    );

    let WaitingFor::OptionalEffectChoice { player, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "the printed 'you may' must ask the controller; got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);

    let mut events = runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting the optional exile package must succeed")
        .events;

    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        count,
        min_count,
        up_to,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "the counted named-graveyard pick must ask which four cards; got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "the controller makes the graveyard pick");
    assert_eq!((count, min_count, up_to), (4, 4, false));
    let mut offered = cards;
    offered.sort();
    let mut expected = board.copies.clone();
    expected.sort();
    assert_eq!(offered, expected, "only the four named copies are eligible");

    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: board.copies.clone(),
            })
            .expect("exiling the four named copies must succeed")
            .events,
    );

    let WaitingFor::SearchChoice {
        player,
        cards,
        count,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "the 'If you do' search must run after the exile; got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert_eq!(count, 1);
    assert!(
        cards.contains(&board.sphinx),
        "the Sphinx creature must be a legal find; offered {cards:?}"
    );

    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: vec![board.sphinx],
            })
            .expect("finding the Sphinx must succeed")
            .events,
    );

    assert_priority(&runner);
    assert_eq!(
        zone(&runner, board.spell),
        Zone::Exile,
        "the optional head exiles this spell from the stack"
    );
    for copy in &board.copies {
        assert_eq!(
            zone(&runner, *copy),
            Zone::Exile,
            "every named copy must be exiled"
        );
    }
    assert_eq!(
        zone(&runner, board.sphinx),
        Zone::Battlefield,
        "the found Sphinx card is put onto the battlefield"
    );
    assert!(
        shuffled(&events),
        "the search must shuffle its owner's library"
    );
}

/// Decline path: choosing NOT to exile draws two cards and does nothing else.
///
/// CR 608.2d: declining "you may" skips the whole optional package (the
/// self-exile, the counted graveyard pick, and the gated search).
#[test]
fn sphinx_approach_declining_exiles_nothing_and_does_not_search() {
    let (mut runner, board) = board(4);
    cast_to_optional(&mut runner, board.spell);

    let WaitingFor::OptionalEffectChoice { player, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "the printed 'you may' must ask the controller; got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);

    let events = runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("declining the optional exile package must succeed")
        .events;

    assert_priority(&runner);
    assert_eq!(
        runner.state().players[P0.0 as usize].hand.len(),
        2,
        "the draw still happens on the decline path"
    );
    assert_eq!(
        zone(&runner, board.spell),
        Zone::Graveyard,
        "a declined spell resolves to its owner's graveyard"
    );
    for copy in &board.copies {
        assert_eq!(
            zone(&runner, *copy),
            Zone::Graveyard,
            "declining must not exile any named copy"
        );
    }
    assert_eq!(
        zone(&runner, board.sphinx),
        Zone::Library,
        "declining must not search: the Sphinx stays in the library"
    );
    assert!(!shuffled(&events), "declining must not shuffle the library");
}

/// CR 608.2d — fewer than four named copies.
///
/// The printed package is one option: "exile this spell **and** four cards
/// named Sphinx's Approach". With only two copies in the graveyard the second
/// half cannot be performed in full, so the entire option is impossible and
/// must not be offered (`optional_committed_pick_is_infeasible`). The draw
/// still happens; the spell resolves to its owner's graveyard unexiled; the two
/// copies stay put; and the gated search never runs.
#[test]
fn sphinx_approach_with_two_named_copies_offers_no_optional_and_searches_not() {
    let (mut runner, board) = board(2);
    runner.cast(board.spell).commit();

    let mut events = Vec::new();
    for _ in 0..8 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => events.extend(
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority must succeed")
                    .events,
            ),
            // CR 608.2d: the controller can't choose an option that is
            // impossible, so the impossible compound option must not be asked.
            WaitingFor::OptionalEffectChoice { .. } => panic!(
                "an impossible compound option must not be offered; got {:?}",
                runner.state().waiting_for
            ),
            other => panic!("unexpected resolution prompt {other:?}"),
        }
    }

    assert_priority(&runner);
    assert_eq!(
        runner.state().players[P0.0 as usize].hand.len(),
        2,
        "the draw still happens"
    );
    assert_eq!(
        zone(&runner, board.spell),
        Zone::Graveyard,
        "the option was not chosen, so the spell is not exiled"
    );
    for copy in &board.copies {
        assert_eq!(
            zone(&runner, *copy),
            Zone::Graveyard,
            "no named copy is exiled"
        );
    }
    assert_eq!(
        zone(&runner, board.sphinx),
        Zone::Library,
        "the gated search never runs"
    );
    assert!(!shuffled(&events), "no search means no library shuffle");
}
