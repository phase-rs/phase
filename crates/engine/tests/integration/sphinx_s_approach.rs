//! Sphinx's Approach — "You may exile this spell and four cards named Sphinx's
//! Approach from your graveyard. If you do, search your library for a Sphinx
//! creature card, put it onto the battlefield, then shuffle."
//!
//! The printed pair is ONE optional instruction whose object is a compound
//! ("this spell **and** four cards named …"). The parser lowers it as one
//! counted pick whose source exile is its committed continuation (CR 608.2c),
//! and the engine consumes that continuation into the pick's replacement-aware
//! batch so all five exiles are one CR 608.2f action and one CR 603.2c batched
//! trigger occurrence (The War Doctor).
//!
//!   * CR 608.2c — the instructions resolve in printed order: draw first, then
//!     the optional exile package, then the "If you do" search.
//!   * CR 608.2d — the controller announces the exact-four graveyard pick while
//!     applying the effect, and can't choose an option that is impossible.
//!   * CR 608.2f + CR 603.2c — the spell and the four cards are one
//!     multi-object action; a batched "one or more" trigger fires once.
//!   * CR 121.2 — "Draw two cards" is two individual card draws.
//!   * CR 701.23 — the search itself is a `SearchChoice`, and its shuffle
//!     emits `PlayerActionKind::ShuffledLibrary`.
//!   * CR 118.12 + CR 118.3 + CR 608.2d — a shortfall is read by the
//!     counted-pick cardinality authority; the exile can't be paid in full
//!     (CR 118.3), so the option is impossible and can't be chosen (CR 608.2d).

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::{DebugAction, GameAction};
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

/// Verbatim MTGJSON Oracle text (FRA #41 / #442; the same card as STX).
const SPHINX_APPROACH: &str = "Draw two cards. Then you may exile this spell and four cards named \
Sphinx's Approach from your graveyard. If you do, search your library for a Sphinx creature card, \
put it onto the battlefield, then shuffle.\nA deck can have any number of cards named Sphinx's \
Approach.";

/// Verbatim MTGJSON Oracle text: the "one or more cards are put into exile"
/// batched trigger is the CR 603.2c witness for the joint exile.
const WAR_DOCTOR: &str =
    "Whenever one or more other permanents phase out and whenever one or more \
other cards are put into exile from anywhere, put a time counter on The War Doctor.\nWhenever The \
War Doctor attacks, it deals damage equal to the number of time counters on it to any target. If a \
creature dealt damage this way would die this turn, exile it instead.";

/// Verbatim MTGJSON Oracle text: the borrowed-spell fixture. Gonti casts a card
/// the OTHER seat owns, which is what makes an owner departure possible while
/// the borrowed spell is mid-resolution.
const GONTI_ORACLE: &str = "Deathtouch\nWhen Gonti enters, look at the top four cards of target \
opponent's library, exile one of them face down, then put the rest on the bottom of that library \
in a random order. You may cast that card for as long as it remains exiled, and mana of any type \
can be spent to cast that spell.";

/// A printed Sphinx with no enters-the-battlefield trigger, so the empty-stack
/// completion boundary is not disturbed by the searched card.
const SPHINX_OF_JWAR_ISLE: &str = "Flying\nShroud (This creature can't be the target of spells or \
abilities.)\nYou may look at the top card of your library any time.";

struct Board {
    spell: ObjectId,
    /// Named copies staged in the graveyard (the eligible population).
    copies: Vec<ObjectId>,
    /// Non-matching graveyard cards: a feasibility check that counts the whole
    /// graveyard instead of the eligible population would pass them.
    decoys: Vec<ObjectId>,
    /// The Sphinx creature card the gated search may find.
    sphinx: ObjectId,
    /// P1's The War Doctor, when the board stages the CR 603.2c witness.
    war_doctor: Option<ObjectId>,
}

/// Stages a board where the library's top two cards are filler (so the draw
/// cannot take the Sphinx) and the Sphinx sits beneath them.
fn board(graveyard_copies: usize, decoys: usize, with_war_doctor: bool) -> (GameRunner, Board) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let sphinx = scenario
        .add_creature_to_library_top(P0, "Sphinx of Jwar Isle", 5, 5)
        .with_subtypes(vec!["Sphinx"])
        .from_oracle_text(SPHINX_OF_JWAR_ISLE)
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
    let decoys = (0..decoys)
        .map(|_| {
            scenario
                .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
                .id()
        })
        .collect();

    let war_doctor = if with_war_doctor {
        Some(
            scenario
                .add_creature(P1, "The War Doctor", 3, 5)
                .from_oracle_text(WAR_DOCTOR)
                .id(),
        )
    } else {
        None
    };

    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Sphinx's Approach", true, SPHINX_APPROACH)
        .with_mana_cost(ManaCost::zero())
        .id();

    (
        scenario.build(),
        Board {
            spell,
            copies,
            decoys,
            sphinx,
            war_doctor,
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

/// Accepts the optional package and submits the exact-four pick, returning the
/// accumulation of the actions' events.
fn accept_and_pick(runner: &mut GameRunner, selected: &[ObjectId]) -> Vec<GameEvent> {
    let mut events = runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting the optional exile package must succeed")
        .events;
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: selected.to_vec(),
            })
            .expect("the counted graveyard pick must succeed")
            .events,
    );
    events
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

fn war_doctor_triggers(runner: &GameRunner, war_doctor: ObjectId) -> usize {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| {
            entry.source_id == war_doctor
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        })
        .count()
}

fn assert_priority(runner: &GameRunner) {
    assert!(
        runner.state().stack.is_empty(),
        "reach: the resolution must finish, stack={:?}",
        runner.state().stack
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach: resolution must settle back to priority, got {:?}",
        runner.state().waiting_for
    );
}

/// Happy path: four eligible copies beside unrelated graveyard cards.
///
/// CR 608.2c + CR 608.2d: the controller accepts, the exact-four pick offers
/// only the named copies, the spell and the four copies are exiled, the gated
/// search finds the Sphinx, and the library is shuffled.
#[test]
fn sphinx_approach_exiles_the_spell_and_four_named_copies_then_searches() {
    let (mut runner, board) = board(4, 2, false);
    cast_to_optional(&mut runner, board.spell);

    // CR 608.2c: "Draw two cards" resolves before the optional instruction.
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
    assert_eq!(
        offered, expected,
        "only the four named copies are eligible; unrelated graveyard cards must not be offered"
    );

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
        "the instruction also exiles this spell from the stack"
    );
    for copy in &board.copies {
        assert_eq!(
            zone(&runner, *copy),
            Zone::Exile,
            "every picked named copy must be exiled"
        );
    }
    for decoy in &board.decoys {
        assert_eq!(
            zone(&runner, *decoy),
            Zone::Graveyard,
            "unrelated graveyard cards must stay put"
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

/// Five eligible copies: the pick is exactly four, so one copy is preserved.
///
/// CR 107.1 + CR 608.2d: the printed count is exact, and the eligible set is the
/// named population — not the graveyard size and not "all named cards".
#[test]
fn sphinx_approach_with_five_copies_picks_exactly_four_and_keeps_the_fifth() {
    let (mut runner, board) = board(5, 0, false);
    cast_to_optional(&mut runner, board.spell);

    let WaitingFor::OptionalEffectChoice { .. } = runner.state().waiting_for.clone() else {
        panic!(
            "the optional package must be offered; got {:?}",
            runner.state().waiting_for
        );
    };
    let mut events = runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting the optional exile package must succeed")
        .events;

    let WaitingFor::EffectZoneChoice { cards, count, .. } = runner.state().waiting_for.clone()
    else {
        panic!(
            "the counted pick must ask which four of the five; got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(count, 4, "the pick is exactly four");
    assert_eq!(cards.len(), 5, "all five named copies are eligible");

    let picked: Vec<ObjectId> = board.copies[..4].to_vec();
    let kept = board.copies[4];
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: picked.clone(),
            })
            .expect("picking four of the five copies must succeed")
            .events,
    );

    let WaitingFor::SearchChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "the 'If you do' search must run; got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(cards.contains(&board.sphinx), "offered {cards:?}");
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: vec![board.sphinx],
            })
            .expect("finding the Sphinx must succeed")
            .events,
    );

    assert_priority(&runner);
    assert_eq!(zone(&runner, board.spell), Zone::Exile);
    for copy in &picked {
        assert_eq!(
            zone(&runner, *copy),
            Zone::Exile,
            "the four picked copies are exiled"
        );
    }
    assert_eq!(
        zone(&runner, kept),
        Zone::Graveyard,
        "the fifth copy is not exiled"
    );
    assert!(shuffled(&events));
}

/// CR 608.2f + CR 603.2c: the spell and the four picked cards are ONE
/// multi-object action, so The War Doctor's "one or more cards are put into
/// exile from anywhere" trigger fires once and puts one time counter on it.
#[test]
fn war_doctor_triggers_once_for_the_five_exiles() {
    let (mut runner, board) = board(4, 0, true);
    let war_doctor = board.war_doctor.expect("the witness is staged");
    cast_to_optional(&mut runner, board.spell);

    let WaitingFor::OptionalEffectChoice { .. } = runner.state().waiting_for.clone() else {
        panic!(
            "the optional package must be offered; got {:?}",
            runner.state().waiting_for
        );
    };
    let mut events = accept_and_pick(&mut runner, &board.copies);

    let WaitingFor::SearchChoice { .. } = runner.state().waiting_for.clone() else {
        panic!(
            "the 'If you do' search must run; got {:?}",
            runner.state().waiting_for
        );
    };
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: vec![board.sphinx],
            })
            .expect("finding the Sphinx must succeed")
            .events,
    );

    // CR 603.2c: five cards crossed into exile as one occurrence of the event.
    // Settle the pending triggers; two occurrences would resolve two triggers
    // and put two time counters on The War Doctor.
    runner.advance_until_stack_empty();
    assert_priority(&runner);
    let counters = runner.state().objects[&war_doctor]
        .counters(Reader::Outside)
        .get(&CounterType::Time)
        .copied();
    assert_eq!(
        counters,
        Some(1),
        "the five joint exiles must produce exactly one batched trigger"
    );
    assert_eq!(
        war_doctor_triggers(&runner, war_doctor),
        0,
        "the single trigger already resolved"
    );
    for copy in &board.copies {
        assert_eq!(zone(&runner, *copy), Zone::Exile);
    }
    assert_eq!(zone(&runner, board.spell), Zone::Exile);
    assert_eq!(zone(&runner, board.sphinx), Zone::Battlefield);
    assert!(shuffled(&events));
}

/// CR 608.2d: declining "you may" skips the whole package.
#[test]
fn sphinx_approach_declining_exiles_nothing_and_does_not_search() {
    let (mut runner, board) = board(4, 2, false);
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
        assert_eq!(zone(&runner, *copy), Zone::Graveyard);
    }
    for decoy in &board.decoys {
        assert_eq!(zone(&runner, *decoy), Zone::Graveyard);
    }
    assert_eq!(
        zone(&runner, board.sphinx),
        Zone::Library,
        "declining must not search: the Sphinx stays in the library"
    );
    assert!(!shuffled(&events), "declining must not shuffle the library");
}

/// CR 118.12 + CR 118.3 + CR 608.2d — fewer eligible named copies than the
/// printed count.
///
/// The graveyard holds four cards but only two named copies, so the whole
/// package is impossible and is never offered: a feasibility check that counted
/// the whole graveyard instead of the eligible population would wrongly offer
/// it. The draw still happens; the spell resolves unexiled; the gated search
/// never runs.
#[test]
fn sphinx_approach_with_two_named_copies_offers_no_optional_and_searches_not() {
    let (mut runner, board) = board(2, 2, false);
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
            // impossible, so the impossible package must not be asked.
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
        assert_eq!(zone(&runner, *copy), Zone::Graveyard);
    }
    for decoy in &board.decoys {
        assert_eq!(zone(&runner, *decoy), Zone::Graveyard);
    }
    assert_eq!(
        zone(&runner, board.sphinx),
        Zone::Library,
        "the gated search never runs"
    );
    assert!(!shuffled(&events), "no search means no library shuffle");
}

/// CR 118.12 + CR 800.4a: the answer is judged against the state it is given.
/// If the spell has left the game before the controller answers, "exile this
/// spell" can no longer be paid, so the whole option is impossible: a stale
/// acceptance resolves declined — none of the four copies is exiled and the
/// "If you do" search never opens. The removal stands in for the spell's
/// owner leaving the game (CR 800.4a removes a leaver-owned spell even when
/// another player controls it).
#[test]
fn stale_acceptance_after_the_spell_left_exiles_nothing_and_opens_no_search() {
    let (mut runner, board) = board(4, 0, false);
    cast_to_optional(&mut runner, board.spell);

    let WaitingFor::OptionalEffectChoice { player, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "the optional package must be offered; got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);

    // CR 800.4a: a leaver-owned spell leaves the game even when another player
    // controls it; removing the object reproduces that state at the prompt.
    runner.state_mut().debug_mode = true;
    runner
        .act(GameAction::Debug(DebugAction::RemoveObject {
            object_id: board.spell,
        }))
        .expect("the spell leaves the game before the answer");

    let events = runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("the stale acceptance must resolve as a decline")
        .events;

    assert_priority(&runner);
    assert_eq!(
        runner.state().players[P0.0 as usize].hand.len(),
        2,
        "the draw still happens"
    );
    for copy in &board.copies {
        assert_eq!(
            zone(&runner, *copy),
            Zone::Graveyard,
            "an impossible option exiles none of the four copies"
        );
    }
    assert_eq!(
        zone(&runner, board.sphinx),
        Zone::Library,
        "the 'If you do' search never opens"
    );
    assert!(!shuffled(&events), "no search means no shuffle");
}

/// Casts Gonti (free), answers its ETB target and dig prompts, and returns the
/// exiled card the controller chose.
fn cast_gonti_and_choose(runner: &mut GameRunner, gonti: ObjectId, opponent: PlayerId) -> ObjectId {
    let card_id = runner.state().objects[&gonti].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: gonti,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("CastSpell (Gonti) accepted");

    let mut dug = None;
    for _ in 0..128 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TriggerTargetSelection {
                target_slots,
                selection,
                ..
            }
            | WaitingFor::TargetSelection {
                target_slots,
                selection,
                ..
            } => {
                let slot = &target_slots[selection.current_slot];
                let choice = slot
                    .legal_targets
                    .iter()
                    .find(|target| **target == TargetRef::Player(opponent))
                    .cloned()
                    .expect("the opponent is a legal Gonti target");
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(choice),
                    })
                    .expect("ChooseTarget accepted");
            }
            // Gonti's "you may cast that card" rider.
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept Gonti's may-cast rider");
            }
            WaitingFor::DigChoice { cards, .. } => {
                let chosen = cards
                    .iter()
                    .copied()
                    .find(|id| runner.state().objects[id].name == "Sphinx's Approach")
                    .expect("the borrowed Approach is among the looked-at cards");
                dug = Some(chosen);
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![chosen],
                    })
                    .expect("SelectCards (dig keep) accepted");
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    return dug.expect("Gonti's dig exiled the borrowed Approach");
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("PassPriority accepted");
            }
            other => panic!("unexpected prompt while casting Gonti: {other:?}"),
        }
    }
    panic!("Gonti's ETB did not finish within 128 steps");
}

/// Casts the borrowed spell from exile and drives it to its optional prompt.
fn cast_borrowed_to_optional(runner: &mut GameRunner, spell: ObjectId) {
    runner.cast(spell).commit();
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority must succeed");
            }
            WaitingFor::OptionalEffectChoice { .. } => return,
            other => panic!("unexpected prompt while resolving the borrowed spell: {other:?}"),
        }
    }
    panic!("the borrowed spell did not reach its optional prompt");
}

#[test]
fn a_thief_leaving_at_the_card_choice_gets_no_search() {
    departed_approach("Sphinx's Approach", SPHINX_APPROACH, "Sphinx of Jwar Isle", "Sphinx", "Flying\nShroud (This creature can't be the target of spells or abilities.)\nYou may look at the top card of your library any time.");
}

#[test]
fn dragons_approach_also_requires_the_whole_exile_payment() {
    departed_approach("Dragon's Approach", "Dragon's Approach deals 3 damage to each opponent. You may exile this spell and four cards named Dragon's Approach from your graveyard. If you do, search your library for a Dragon creature card, put it onto the battlefield, then shuffle.\nA deck can have any number of cards named Dragon's Approach.", "Shivan Dragon", "Dragon", "Flying\n{R}: This creature gets +1/+0 until end of turn.");
}

fn departed_approach(name: &str, oracle: &str, creature: &str, subtype: &str, text: &str) {
    const COMMANDEER: &str = "You may exile two blue cards from your hand rather than pay this \
spell's mana cost.\nGain control of target noncreature spell. You may choose new targets for it. \
(If that spell is an artifact, enchantment, or planeswalker, the permanent enters under your \
control.)";
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in (0..3).map(PlayerId) {
        for _ in 0..6 {
            scenario.add_land_to_library_top(player, "Island");
        }
    }
    let target = scenario
        .add_creature_to_library_top(P0, creature, 5, 5)
        .with_subtypes(vec![subtype])
        .from_oracle_text(text)
        .id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, false, oracle)
        .id();
    let theft = scenario
        .add_spell_to_hand_from_oracle(P1, "Commandeer", true, COMMANDEER)
        .id();
    for _ in 0..5 {
        scenario
            .add_spell_to_graveyard(P1, name, false)
            .from_oracle_text(oracle);
    }
    let mut runner = scenario.build();
    runner.cast(spell).commit();
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(theft).target_object(spell).commit();
    runner.resolve_top();
    // Commandeer's "you may choose new targets".
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .unwrap();
    assert_eq!(runner.state().objects[&spell].controller, P1);
    runner.resolve_top();
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::EffectZoneChoice { player: P1, cards, count: 4, .. } if cards.len() == 5
    ));

    let events = runner
        .act(GameAction::Concede { player_id: P1 })
        .unwrap()
        .events;
    assert_priority(&runner);
    assert_eq!(zone(&runner, spell), Zone::Graveyard);
    assert!(runner.state().players[0].graveyard.contains(&spell));
    assert_eq!(zone(&runner, target), Zone::Library);
    assert!(runner.state().active_ability_continuation().is_none());
    assert!(!events.iter().any(|e| matches!(
        e,
        GameEvent::PlayerPerformedAction {
            action: PlayerActionKind::SearchedLibrary | PlayerActionKind::ShuffledLibrary,
            ..
        } | GameEvent::EffectResolved {
            kind: engine::types::ability::EffectKind::SearchLibrary,
            ..
        }
    )));
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, GameEvent::StackResolved {
        object_id, outcome: engine::types::events::StackResolutionOutcome::Resolved
    } if *object_id == spell))
            .count(),
        1
    );
}

/// CR 800.4a + CR 118.12: the closing regression for the borrowed-spell case.
/// P0 casts P1's Sphinx's Approach with Gonti. At the "you may" offer, P1 (the
/// spell's owner) concedes through the production action; CR 800.4a removes the
/// spell from the game, and CR 608.2m lets the resolution continue. The answer
/// must still be able to pay the whole cost: accepting exiles none of the four
/// copies and opens no graveyard pick or search.
#[test]
fn owner_conceding_at_the_optional_offer_declines_the_whole_payment() {
    const P2: PlayerId = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);

    // Deep cards first (insert-at-top order makes the later additions the top).
    for player in [P0, P1, P2] {
        for index in 0..6 {
            scenario.add_card_to_library_top(player, &format!("Deep {index}"));
        }
    }
    // P0's draw fuel: the trigger draws two before the optional package.
    scenario.add_card_to_library_top(P0, "P0 Filler B");
    scenario.add_card_to_library_top(P0, "P0 Filler A");
    // P1's top four: the borrowed Approach plus three unrelated cards.
    for name in ["P1 Filler C", "P1 Filler B", "P1 Filler A"] {
        scenario.add_card_to_library_top(P1, name);
    }
    let borrowed = scenario
        .add_spell_to_library_top(P1, "Sphinx's Approach", true)
        .with_mana_cost(ManaCost::zero())
        .from_oracle_text(SPHINX_APPROACH)
        .id();
    let copies: Vec<ObjectId> = (0..4)
        .map(|_| {
            scenario
                .add_spell_to_graveyard(P0, "Sphinx's Approach", true)
                .id()
        })
        .collect();
    let gonti = scenario
        .add_creature_to_hand_from_oracle(P0, "Gonti, Lord of Luxury", 2, 3, GONTI_ORACLE)
        .as_legendary()
        .with_mana_cost(ManaCost::default())
        .id();
    let mut runner = scenario.build();

    let dug = cast_gonti_and_choose(&mut runner, gonti, P1);
    assert_eq!(dug, borrowed, "Gonti exiles the borrowed Approach");
    assert_eq!(
        runner.state().objects[&borrowed].owner,
        P1,
        "the fixture must be owner != caster (the Gonti class)"
    );

    cast_borrowed_to_optional(&mut runner, borrowed);
    let WaitingFor::OptionalEffectChoice { player, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "the borrowed spell's 'you may' must be offered; got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "the caster answers the borrowed spell's option");
    let hand_before = runner.state().players[P0.0 as usize].hand.len();

    // CR 800.4a: the spell's owner leaves the game through the production
    // action while the answer is still pending.
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes at the open may prompt");
    assert!(
        runner.state().players[P1.0 as usize].is_eliminated,
        "P1 has left the game"
    );
    assert!(!runner.state().players[P0.0 as usize].is_eliminated);

    // CR 118.12 + CR 608.2d: answer against the state it is given. The spell is
    // no longer the resolving spell, so "exile this spell" can't be paid.
    let events = runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("the stale acceptance must resolve as a decline")
        .events;

    assert_priority(&runner);
    assert_eq!(
        runner.state().players[P0.0 as usize].hand.len(),
        hand_before,
        "no search resolution adds cards at the answer"
    );
    for copy in &copies {
        assert_eq!(
            zone(&runner, *copy),
            Zone::Graveyard,
            "an unpayable option exiles none of the four copies"
        );
    }
    assert!(!shuffled(&events), "no search means no library shuffle");
    assert_eq!(
        runner.state().objects[&borrowed].zone,
        Zone::Exile,
        "the leaver-owned spell left the game (its departure record is exile)"
    );
}
