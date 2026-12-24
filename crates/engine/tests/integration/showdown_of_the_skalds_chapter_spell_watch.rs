//! Showdown of the Skalds — a Saga whose later chapters create a "this turn"
//! spell watcher.
//!
//! Oracle text (MTGJSON `AtomicCards.json`, verbatim):
//!   "(As this Saga enters and after your draw step, add a lore counter.
//!    Sacrifice after III.)
//!    I — Exile the top four cards of your library. Until the end of your next
//!    turn, you may play those cards.
//!    II, III — Whenever you cast a spell this turn, put a +1/+1 counter on
//!    target creature you control."
//!
//! Every test casts the printed Saga from hand and walks real turns with public
//! actions only (cast, play a land, choose a target, declare no attackers or
//! blockers, pass priority):
//!   - CR 714.3a: the Saga enters with a lore counter, so chapter I triggers
//!     (CR 714.2b). CR 714.3c: P0 adds one lore counter as each of their
//!     precombat main phases begins, so chapter II and then chapter III
//!     trigger on P0's next two turns.
//!   - CR 611.2a: chapter I's permission lasts as long as stated, through the
//!     end of P0's next turn, and no longer.
//!   - CR 603.7b: chapters II and III each create a delayed triggered ability
//!     with the stated duration "this turn", so it triggers on every spell P0
//!     casts for the rest of that turn, including an instant cast in the end
//!     step after a main-phase spell already triggered it. CR 514.2: "this
//!     turn" effects end in that turn's cleanup step, which follows the end
//!     step (CR 513.1), so a spell P0 casts on a later turn (here, an instant
//!     on the opponent's turn) adds no counter.
//!   - CR 603.7a: the watcher is created by the chapter ability's resolution;
//!     it is not printed on the Saga, so chapter III's watcher keeps working
//!     after CR 714.4 sacrifices the Saga. (CR 603.7e: its source is the Saga
//!     and its controller is P0, who controlled the chapter ability.)
//!   - "you cast": the opponent's spell does not trigger it.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const SHOWDOWN: &str = "Showdown of the Skalds";
/// "{0}" artifact creature: a spell P0 can cast on any of their turns.
const MEMNITE: &str = "Memnite";
/// "{0}" artifact creature with flying.
const ORNITHOPTER: &str = "Ornithopter";
/// "{G} Instant. Target creature gets +3/+3 until end of turn." A spell either
/// player can cast on a turn that is not the Saga's chapter turn.
const GIANT_GROWTH: &str = "Giant Growth";
/// The creature that receives the watcher's counters.
const GRIZZLY_BEARS: &str = "Grizzly Bears";

/// The four cards chapter I exiles, top first.
const TOP_FOUR: [&str; 4] = [MEMNITE, ORNITHOPTER, "Mountain", "Forest"];

struct Table {
    runner: GameRunner,
    saga: ObjectId,
    bear: ObjectId,
    /// P0's library, top first: [`TOP_FOUR`] and then the draws.
    library: Vec<ObjectId>,
    /// P0's hand besides the Saga: three Memnites and two Giant Growths, one
    /// for the watcher's end step and one for the turn after.
    memnites: Vec<ObjectId>,
    end_step_giant_growth: ObjectId,
    giant_growth: ObjectId,
    /// P1's Grizzly Bears and Giant Growth (with a Forest to cast it).
    p1_bear: ObjectId,
    p1_giant_growth: ObjectId,
}

/// P0 is in their precombat main phase with Showdown of the Skalds in hand,
/// four lands that cast it ({2}{R}{W}), and a Grizzly Bears. Every card is the
/// printed card from the integration fixture.
fn table() -> Table {
    let db = shared_card_db().expect("printed integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for land in ["Mountain", "Plains", "Forest", "Forest"] {
        scenario.add_real_card(P0, land, Zone::Battlefield, db);
    }
    let bear = scenario.add_real_card(P0, GRIZZLY_BEARS, Zone::Battlefield, db);
    let saga = scenario.add_real_card(P0, SHOWDOWN, Zone::Hand, db);
    let memnites = (0..3)
        .map(|_| scenario.add_real_card(P0, MEMNITE, Zone::Hand, db))
        .collect();
    let end_step_giant_growth = scenario.add_real_card(P0, GIANT_GROWTH, Zone::Hand, db);
    let giant_growth = scenario.add_real_card(P0, GIANT_GROWTH, Zone::Hand, db);
    // Libraries start empty and each card is added at the bottom, so the first
    // card added is the top card.
    let library = TOP_FOUR
        .iter()
        .chain(&["Plains"; 4])
        .map(|name| scenario.add_real_card(P0, name, Zone::Library, db))
        .collect();

    scenario.add_real_card(P1, "Forest", Zone::Battlefield, db);
    let p1_bear = scenario.add_real_card(P1, GRIZZLY_BEARS, Zone::Battlefield, db);
    let p1_giant_growth = scenario.add_real_card(P1, GIANT_GROWTH, Zone::Hand, db);
    for _ in 0..6 {
        scenario.add_real_card(P1, "Island", Zone::Library, db);
    }

    let runner = scenario.build();
    Table {
        runner,
        saga,
        bear,
        library,
        memnites,
        end_step_giant_growth,
        giant_growth,
        p1_bear,
        p1_giant_growth,
    }
}

fn counters(runner: &GameRunner, id: ObjectId, kind: CounterType) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&kind)
        .copied()
        .unwrap_or(0)
}

fn plus_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    counters(runner, id, CounterType::Plus1Plus1)
}

fn lore(runner: &GameRunner, saga: ObjectId) -> u32 {
    counters(runner, saga, CounterType::Lore)
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

/// Pass priority until the stack is empty. Panics on any prompt: a chapter
/// ability has no choice, and each watcher target is chosen by the cast that
/// triggered it.
fn resolve_stack(runner: &mut GameRunner) {
    for _ in 0..64 {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            ref other => panic!("unexpected prompt while resolving: {other:?}"),
        }
    }
    panic!("the stack never emptied: {:?}", runner.state().waiting_for);
}

/// Pass priority (declaring no attackers and no blockers) until `holder` holds
/// priority in turn `turn`'s `phase` and `stack_ready` accepts the stack size.
/// Panics on any other prompt.
fn walk_until(
    runner: &mut GameRunner,
    turn: u32,
    phase: Phase,
    holder: PlayerId,
    stack_ready: impl Fn(usize) -> bool,
) {
    for _ in 0..400 {
        let state = runner.state();
        if state.turn_number == turn
            && state.phase == phase
            && stack_ready(state.stack.len())
            && matches!(state.waiting_for, WaitingFor::Priority { player } if player == holder)
        {
            return;
        }
        assert!(state.turn_number <= turn, "walked past turn {turn}");
        match state.waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("no attackers");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blockers");
            }
            ref other => panic!("unexpected prompt while walking to turn {turn}: {other:?}"),
        }
    }
    panic!(
        "never reached turn {turn}'s {phase:?}: {:?}",
        runner.state().waiting_for
    );
}

/// Walk to turn `turn`'s precombat main phase with an empty stack and `holder`
/// holding priority.
fn walk_to_main(runner: &mut GameRunner, turn: u32, holder: PlayerId) {
    walk_until(runner, turn, Phase::PreCombatMain, holder, |len| len == 0);
}

/// Walk to P0's end step of the current turn with an empty stack, and cast
/// `instant` there on `target`. CR 513.1: the active player receives priority
/// in the end step, before the cleanup step (CR 514.2) ends "this turn"
/// effects.
fn cast_in_end_step(runner: &mut GameRunner, instant: ObjectId, target: ObjectId) {
    let turn = runner.state().turn_number;
    assert_eq!(runner.state().active_player, P0);
    walk_until(runner, turn, Phase::End, P0, |len| len == 0);
    cast_and_resolve(runner, instant, target);
    assert_eq!(
        (runner.state().turn_number, runner.state().phase),
        (turn, Phase::End),
        "still the same turn's end step"
    );
    assert_eq!(
        zone(runner, instant),
        Zone::Graveyard,
        "reach guard: the end step instant resolved"
    );
}

/// Walk to P0's turn `turn`, where CR 714.3c adds the lore counter that
/// triggers `chapter`, and resolve that chapter ability.
fn walk_to_chapter(runner: &mut GameRunner, saga: ObjectId, turn: u32, chapter: u32) {
    // CR 117.3a: the chapter ability is on the stack when P0 first receives
    // priority in the precombat main phase.
    walk_until(runner, turn, Phase::PreCombatMain, P0, |len| len == 1);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(
        lore(runner, saga),
        chapter,
        "CR 714.3c: a lore counter as P0's precombat main phase begins"
    );
    assert_eq!(
        runner.state().stack.back().unwrap().source_id,
        saga,
        "CR 714.2b: the chapter ability triggered"
    );
    // CR 714.4: the Saga is not sacrificed while its chapter ability is on the
    // stack, even at its final chapter.
    assert_eq!(zone(runner, saga), Zone::Battlefield);
    resolve_stack(runner);
}

/// Cast Showdown of the Skalds and resolve it and its chapter I ability.
fn cast_showdown(runner: &mut GameRunner, saga: ObjectId) {
    runner
        .cast(saga)
        .payment_mode(CastPaymentMode::Auto)
        .commit();
    resolve_stack(runner);
    assert_eq!(zone(runner, saga), Zone::Battlefield);
    assert_eq!(
        lore(runner, saga),
        1,
        "CR 714.3a: it enters with a lore counter"
    );
}

/// Cast `spell` (choosing `target` for its own target and for any watcher
/// trigger it causes) and resolve the stack.
fn cast_and_resolve(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    runner.cast(spell).target_object(target).commit();
    resolve_stack(runner);
    assert_ne!(zone(runner, spell), Zone::Hand, "the spell was cast");
}

#[test]
fn chapter_one_exiles_four_cards_playable_until_the_end_of_your_next_turn() {
    let Table {
        mut runner,
        saga,
        bear,
        library,
        memnites,
        ..
    } = table();
    let first = runner.state().turn_number;
    cast_showdown(&mut runner, saga);

    // Chapter I: the top four cards are exiled; the rest stay in the library.
    for &card in &library[..4] {
        assert_eq!(zone(&runner, card), Zone::Exile, "the top four are exiled");
    }
    for &card in &library[4..] {
        assert_eq!(zone(&runner, card), Zone::Library);
    }
    let [memnite, ornithopter, mountain, forest] = library[..4] else {
        unreachable!()
    };

    // This turn: cast Memnite from exile.
    runner.cast(memnite).commit();
    resolve_stack(&mut runner);
    assert_eq!(zone(&runner, memnite), Zone::Battlefield, "cast from exile");

    // P0's next turn: the permission still holds, so play the Mountain.
    walk_to_chapter(&mut runner, saga, first + 2, 2);
    let card_id = runner.state().objects[&mountain].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: mountain,
            card_id,
        })
        .expect("play the Mountain from exile on your next turn");
    assert_eq!(zone(&runner, mountain), Zone::Battlefield);

    // The turn after that, the permission has ended (CR 611.2a): neither the
    // Forest nor Ornithopter can be played, though P0 has played no land this
    // turn and Ornithopter costs {0}.
    walk_to_chapter(&mut runner, saga, first + 4, 3);
    let card_id = runner.state().objects[&forest].card_id;
    assert!(
        runner
            .act(GameAction::PlayLand {
                object_id: forest,
                card_id,
            })
            .is_err(),
        "the Forest can no longer be played from exile"
    );
    let card_id = runner.state().objects[&ornithopter].card_id;
    assert!(
        runner
            .act(GameAction::CastSpell {
                object_id: ornithopter,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .is_err(),
        "Ornithopter can no longer be cast from exile"
    );
    assert_eq!(zone(&runner, forest), Zone::Exile);
    assert_eq!(zone(&runner, ornithopter), Zone::Exile);

    // Reach guards: only the permission is missing. P0 can still play a land
    // (the Plains drawn this turn) and cast a {0} spell (a Memnite from hand).
    let plains = library[5];
    assert_eq!(zone(&runner, plains), Zone::Hand, "drawn this turn");
    let card_id = runner.state().objects[&plains].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: plains,
            card_id,
        })
        .expect("P0 has a land drop left this turn");
    cast_and_resolve(&mut runner, memnites[0], bear);
    assert_eq!(zone(&runner, memnites[0]), Zone::Battlefield);
}

#[test]
fn chapter_two_watcher_counts_each_spell_that_turn_only() {
    let Table {
        mut runner,
        saga,
        bear,
        memnites,
        end_step_giant_growth,
        giant_growth,
        ..
    } = table();
    let first = runner.state().turn_number;
    cast_showdown(&mut runner, saga);
    cast_and_resolve(&mut runner, memnites[0], bear);
    assert_eq!(
        plus_counters(&runner, bear),
        0,
        "no watcher exists before chapter II"
    );

    walk_to_chapter(&mut runner, saga, first + 2, 2);
    assert_eq!(zone(&runner, saga), Zone::Battlefield);

    // CR 603.7b: the stated duration makes the watcher trigger on every spell
    // P0 casts this turn, not only the first.
    cast_and_resolve(&mut runner, memnites[1], bear);
    assert_eq!(plus_counters(&runner, bear), 1);
    cast_and_resolve(&mut runner, memnites[2], bear);
    assert_eq!(plus_counters(&runner, bear), 2);

    // CR 513.1 + CR 514.2: the end step comes before the cleanup step, so the
    // watcher still triggers on an instant P0 casts there.
    cast_in_end_step(&mut runner, end_step_giant_growth, bear);
    assert_eq!(
        plus_counters(&runner, bear),
        3,
        "the end step instant adds a counter"
    );

    // CR 514.2: the watcher ended in that turn's cleanup step. On the
    // opponent's turn P0 casts Giant Growth on the bear: no counter.
    walk_to_main(&mut runner, first + 3, P0);
    assert_eq!(runner.state().active_player, P1);
    cast_and_resolve(&mut runner, giant_growth, bear);
    assert_eq!(
        zone(&runner, giant_growth),
        Zone::Graveyard,
        "reach guard: Giant Growth resolved"
    );
    assert_eq!(
        plus_counters(&runner, bear),
        3,
        "a spell cast on a later turn adds no counter"
    );
    assert_eq!(
        runner.state().objects[&bear].power(Reader::Outside),
        Some(8),
        "reach guard: Giant Growth's +3/+3 applies to the 2/2 with three counters"
    );
}

#[test]
fn chapter_three_watcher_outlives_the_sacrificed_saga_and_ends_with_its_turn() {
    let Table {
        mut runner,
        saga,
        bear,
        memnites,
        end_step_giant_growth,
        giant_growth,
        ..
    } = table();
    let first = runner.state().turn_number;
    cast_showdown(&mut runner, saga);
    walk_to_chapter(&mut runner, saga, first + 2, 2);

    walk_to_chapter(&mut runner, saga, first + 4, 3);
    // CR 714.4: once chapter III has left the stack, the Saga is sacrificed.
    assert_eq!(
        zone(&runner, saga),
        Zone::Graveyard,
        "the Saga is sacrificed after chapter III"
    );

    // CR 603.7a: the chapter ability's resolution created the watcher; it is
    // not printed on the Saga, so it still triggers. Chapter II's watcher ended
    // two turns ago (CR 514.2), so the spell adds exactly one counter.
    cast_and_resolve(&mut runner, memnites[0], bear);
    assert_eq!(plus_counters(&runner, bear), 1);

    // CR 603.7b: the watcher triggers again on a second spell that turn, and
    // CR 513.1 + CR 514.2: it is still live in the end step.
    cast_in_end_step(&mut runner, end_step_giant_growth, bear);
    assert_eq!(
        plus_counters(&runner, bear),
        2,
        "the end step instant adds a second counter"
    );

    // CR 514.2: the next turn, P0's instant adds no counter.
    walk_to_main(&mut runner, first + 5, P0);
    assert_eq!(runner.state().active_player, P1);
    cast_and_resolve(&mut runner, giant_growth, bear);
    assert_eq!(
        zone(&runner, giant_growth),
        Zone::Graveyard,
        "reach guard: Giant Growth resolved"
    );
    assert_eq!(
        plus_counters(&runner, bear),
        2,
        "a spell cast on a later turn adds no counter"
    );
}

#[test]
fn an_opponents_spell_does_not_trigger_the_watcher() {
    let Table {
        mut runner,
        saga,
        bear,
        memnites,
        p1_bear,
        p1_giant_growth,
        ..
    } = table();
    let first = runner.state().turn_number;
    cast_showdown(&mut runner, saga);
    walk_to_chapter(&mut runner, saga, first + 2, 2);

    // P0 passes in their main phase with an empty stack; P1 casts Giant
    // Growth on their own bear. "Whenever you cast a spell" sees only P0's
    // casts, so no trigger asks P0 for a target.
    runner.act(GameAction::PassPriority).expect("P0 passes");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P1
    ));
    cast_and_resolve(&mut runner, p1_giant_growth, p1_bear);
    assert_eq!(
        zone(&runner, p1_giant_growth),
        Zone::Graveyard,
        "reach guard: P1's Giant Growth resolved"
    );
    assert_eq!(
        runner.state().phase,
        Phase::PreCombatMain,
        "still P0's chapter II main phase"
    );
    assert_eq!(plus_counters(&runner, bear), 0);
    assert_eq!(plus_counters(&runner, p1_bear), 0);

    // Reach guard: the watcher is live, so P0's own spell adds a counter.
    cast_and_resolve(&mut runner, memnites[0], bear);
    assert_eq!(plus_counters(&runner, bear), 1);
}
