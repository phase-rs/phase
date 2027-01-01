//! CR 733.2c + CR 614.1: an accepted take on a board whose per-cycle `k` comes from a live
//! `CreateToken` REPLACEMENT performs each repetition, so the replacement applies once per cycle.
//! Every arm runs on the REAL 4-player `sprout_witherbloom_realistic_lands_4p` dump through the
//! production restore chokepoint and the public `GameRunner`/`apply()` boundary.

use engine::analysis::decision_template::IterationCount;
use engine::analysis::loop_check::ShortcutResponse;
use engine::game::engine::apply;
use engine::game::scenario::GameRunner;
use engine::game::zones::create_object;
use engine::types::ability::{
    ControllerRef, CopiableValues, QuantityModification, ReplacementDefinition,
};
use engine::types::actions::GameAction;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::player::PlayerId;
use engine::types::replacements::ReplacementEvent;
use engine::types::zones::Zone;

use super::sprout_inalla_realistic_offer::{drive_sprout_cast, load_realistic_dump};

const P0: PlayerId = PlayerId(0);
/// Sprout Swarm in P0's hand in the realistic 4p dump.
const SPROUT: ObjectId = ObjectId(405);
/// P0's untapped fodder Saprolings in the dump (406–410 and 412 are untapped; 411 is TAPPED).
const UNTAPPED_FODDER: [ObjectId; 6] = [
    ObjectId(406),
    ObjectId(407),
    ObjectId(408),
    ObjectId(409),
    ObjectId(410),
    ObjectId(412),
];

// ===========================================================================
// Fixture construction
// ===========================================================================

/// Graft a Doubling-Season-shaped `CreateToken` count doubler onto a NEW permanent controlled by
/// `seat`. The one-object difference between every doubled and undoubled arm below.
fn graft_doubler(state: &mut GameState, seat: PlayerId) -> ObjectId {
    let card_id = CardId(state.next_object_id);
    let host = create_object(
        state,
        card_id,
        seat,
        "Doubling Season".to_string(),
        Zone::Battlefield,
    );
    // CR 614.1a: a token-count doubler is a replacement effect that modifies the number of tokens
    // created; `token_owner_scope(You)` scopes it to its controller's tokens.
    let def = ReplacementDefinition::new(ReplacementEvent::CreateToken)
        .token_owner_scope(ControllerRef::You)
        .quantity_modification(QuantityModification::DOUBLE);
    assert_eq!(
        def.token_owner_scope,
        Some(ControllerRef::You),
        "construction precondition: the doubler is scoped to ITS OWN controller's tokens"
    );
    {
        let obj = state
            .objects
            .get_mut(&host)
            .expect("the just-created doubler host is in `objects`");
        // BOTH vectors, or the layer reset drops the definition — the shape
        // `token_copy::copy_token_count_doubling_replacement_applies` builds.
        obj.base_replacement_definitions = std::sync::Arc::new(vec![def.clone()]);
        obj.replacement_definitions = vec![def].into();
    }
    host
}

/// Count the battlefield Saprolings `who` controls (tapped or not).
fn count_saprolings(state: &GameState, who: PlayerId) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| {
            state.objects.get(id).is_some_and(|o| {
                o.controller == who && o.card_types.subtypes.iter().any(|s| s == "Saproling")
            })
        })
        .count()
}

/// The `CopiableValues` of P0's fodder class, read off the newest real board Saproling: the dump's own
/// Saprolings keep the name they were made with (CR 111.4). Used by the CONTENT assertion: the take
/// must reproduce the class, not merely raise the object count.
fn fodder_profile(state: &GameState) -> CopiableValues {
    let saproling = state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|o| o.controller == P0 && o.card_types.subtypes.iter().any(|s| s == "Saproling"))
        .max_by_key(|o| o.id)
        .expect("P0 controls a fodder Saproling");
    engine::game::printed_cards::intrinsic_copiable_values(saproling)
}

/// The take performed the period: P0 holds the performed Saprolings.
fn assert_replay_route(state: &GameState, saprolings: usize, why: &str) {
    assert_eq!(
        count_saprolings(state, P0),
        saprolings,
        "{why}: the take performs its cycles"
    );
}

// ===========================================================================
// Driving
// ===========================================================================

/// Cast Sprout Swarm once, convoking `fodder`, and DECLINE any CR 733.2a offer the cast surfaces —
/// i.e. one REAL performed cycle. Returns the post-cycle state.
fn perform_one_cycle(state: GameState, fodder: ObjectId) -> GameState {
    let outcome = GameRunner::from_state(state)
        .cast(SPROUT)
        .accept_optional()
        .convoke_with(&[fodder])
        .commit()
        .resolve();
    let mut state = outcome.state().clone();
    if matches!(state.waiting_for, WaitingFor::LoopShortcut { .. }) {
        apply(&mut state, P0, GameAction::DeclineShortcut)
            .expect("DeclineShortcut is legal at a LoopShortcut window");
    }
    state
}

/// The realistic board driven to its CR 733.2a offer by one real buyback+convoke recast.
fn offer_state(mut state: GameState) -> GameState {
    let outcome = drive_sprout_cast(state.clone());
    state = outcome.state().clone();
    assert!(
        matches!(state.waiting_for, WaitingFor::LoopShortcut { proposer, .. } if proposer == P0),
        "reach-guard: the live recast must surface P0's CR 733.2a offer, got {:?}",
        state.waiting_for
    );
    state
}

/// Proposer declares `Fixed(n)`; every living opponent accepts (APNAP).
fn declare_and_accept_all(state: &mut GameState, n: u32) {
    apply(
        state,
        P0,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(n),
            template: None,
        },
    )
    .expect("the proposer declares the object-growth shortcut");
    while let WaitingFor::RespondToShortcut { player, .. } = state.waiting_for.clone() {
        apply(
            state,
            player,
            GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            },
        )
        .expect("each living opponent accepts");
    }
}

/// **Elision ≡ performance on a board whose `k` is REPLACEMENT-sourced.** Arm P: four REAL
/// cycles, declining each offer. Arm E: one real cycle, then accept N = 3, performed at the take.
/// Both cover 1 + 3 cycles and must land on the same board. The DISCRIMINATING
/// QUANTITY is how many times the `Times{factor: 2}` replacement applies: once per cycle in both
/// arms.
#[test]
fn doubled_board_elision_equals_performance() {
    const N: u32 = 3;

    let mut board = load_realistic_dump();
    graft_doubler(&mut board, P0);

    let start = count_saprolings(&board, P0);
    assert_eq!(start, 7, "fixture: P0 controls 7 Saprolings (406–412)");

    // ── Arm P — four real performed cycles ──
    let mut performance = board.clone();
    for fodder in UNTAPPED_FODDER.iter().take(1 + N as usize) {
        performance = perform_one_cycle(performance, *fodder);
    }
    let class = fodder_profile(&performance);
    assert_eq!(class.name, "Saproling Token");
    let performed = count_saprolings(&performance, P0);
    assert_eq!(
        performed - start,
        2 * (1 + N as usize),
        "arm P reach-guard: each REAL cycle creates one Saproling which the doubler makes two"
    );

    // ── Arm E — one real cycle, then the accepted collapse names N ──
    let mut elision = offer_state(board);
    let after_first = count_saprolings(&elision, P0);
    assert_eq!(
        after_first - start,
        2,
        "arm E reach-guard: the priming cycle is the SAME real cycle arm P performs"
    );
    let ids_before: Vec<ObjectId> = elision.battlefield.iter().copied().collect();
    declare_and_accept_all(&mut elision, N);
    assert_replay_route(
        &elision,
        performed,
        "A-3: the replacement-sourced k == 2 period must take the concrete replay",
    );
    let elided = count_saprolings(&elision, P0);

    // ── THE FIDELITY ASSERTION ──
    assert_eq!(
        elided, performed,
        "#7045: elision must equal performance. Arm P (four real cycles) = {performed}, arm E \
         (one real cycle + a collapse of N = {N}) = {elided}. A factor-of-2 excess here means the \
         doubler was applied to a count that already included it."
    );
    assert_eq!(
        elided - after_first,
        2 * N as usize,
        "the collapse of N = {N} cycles produced 2N Saprolings — the replacement applied ONCE per \
         cycle, not once per cycle AND once on the lump"
    );

    // ── CONTENT: every object the collapse produced IS the fodder class ──
    let produced: Vec<ObjectId> = elision
        .battlefield
        .iter()
        .copied()
        .filter(|id| !ids_before.contains(id))
        .collect();
    assert_eq!(
        produced.len(),
        2 * N as usize,
        "the collapse produced exactly 2N new battlefield objects"
    );
    for id in produced {
        let obj = elision
            .objects
            .get(&id)
            .expect("produced object is present");
        assert_eq!(
            obj.name, class.name,
            "produced object carries the class name"
        );
        assert_eq!(
            obj.card_types, class.card_types,
            "produced object carries the class card types (CR 707.2) — a count-only \
             implementation that raised the tally with unrelated objects fails here"
        );
    }
}
