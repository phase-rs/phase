// engine-citation-gate: symbol anchors only
//! DESIGN STEP 4 (CR 732.2a ∞-pile display) — REAL 4-player game acceptance test.
//!
//! Loads the user's ACTUAL live 4-player Commander game state (the turn-2 dump), captured at
//! the exact `WaitingFor::LoopShortcut` offer for the Witherbloom, the Balancer + Sprout Swarm
//! object-growth infinite. Drives the real APNAP accept path through `apply()` and asserts that
//! the take's display write snapshots the winning controller's TAPPED fodder
//! Saprolings as `GameState::unbounded_loop_pile`, that `derive_views` projects it, and that it
//! survives a serde round-trip (the user's "reloaded post-accept shows no pile" bug — now fixed
//! for POST-FIX saves).
//!
//! USER DIRECTIVE (memory: real-game fixtures, not synthetic): this fixture LOADS a real
//! 4-player complete-deck saved game-state dump and drives from it — NOT a synthetic
//! `GameScenario` (synthetic tests went green while the live 4p game failed). The dump is the
//! real game: 4 seats at 40 life, full ~91-92-card libraries, 10 permanents, and
//! `loop_detection: Interactive`. The dump was captured AT the offer,
//! which is strictly more faithful than a build-fresh reconstruction (it IS the failing moment).
//! `deck_pools` (registration metadata the accept→materialize drive never reads) is trimmed from
//! the committed fixture; the real decks remain fully present as in-play library objects.
//!
//! REVERT-PROBE (documented, non-vacuous): commenting out the `register_unbounded_loop_pile`
//! call in `write_unbounded_display` (game/engine.rs) leaves `unbounded_loop_pile`
//! empty ⇒ the positive pile assertion (1), the derived-view assertion (2), and both round-trip
//! assertions (3) all FLIP to fail. The render half (∞ vs ×N) is covered by the frontend vitest
//! (`GroupedPermanent.test.tsx`, `battlefieldGrouping.test.ts`); the MEASURED tapped count here
//! is 4, so the collapsed/staggered ∞ path is exercised, and the vitest also covers the
//! single-member branch (SHOULD-FIX #1).

use engine::analysis::decision_template::IterationCount;
use engine::analysis::loop_check::ShortcutResponse;
use engine::database::card_db::CardDatabase;
use engine::game::deck_loading::{
    create_object_from_card_face, load_and_hydrate_decks, resolve_deck_list, DeckList,
};
use engine::game::derived_views::derive_views;
use engine::game::engine::{apply, start_game_winner_plays_first};
use engine::game::layers::{flush_layers, mark_layers_full};
use engine::game::scenario::{GameRunner, GameScenario};
use engine::game::zones::{add_to_zone, create_object, remove_from_zone};
use engine::types::ability::{Effect, TriggerDefinition};
use engine::types::actions::{GameAction, MulliganChoice};
use engine::types::card_type::CoreType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{GameState, LoopDetectionMode, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use std::collections::BTreeSet;

use super::support::shared_card_db;

/// The `DerivedViews` channels both client wire goldens are lifted from, declared ONCE and
/// referenced by path from `kilo_live_offer_from_real_dump` so the two emitters cannot drift.
/// Previously each file hard-coded its own copy of these four names with only a comment coupling
/// them: `filter_map` silently DROPS a name that matches no field, and each file's drift compare
/// then reads a committed golden written by the same typo, so both sides omit the channel and
/// agree with themselves. One shared array makes an edit land on both emitters at once.
///
/// Neither frame carries all four (this file's has no `counter_display`; kilo's has no
/// `unbounded_pile`), so each non-vacuity guard asserts this set MINUS the one name its frame
/// legitimately lacks — which is what makes the union of the two guards span all four by
/// construction rather than by comment.
pub(crate) const WIRE_GOLDEN_CHANNELS: [&str; 4] = [
    "unbounded_pile",
    "unbounded_resources",
    "counter_display",
    "unbounded_families",
];

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);
const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

/// The real live game state, captured at the CR 732.2a object-growth `LoopShortcut` offer.
// Fixtures are stored gzip-compressed (18x smaller); inflate at first use.
fn gunzip_fixture(gz: &[u8]) -> String {
    use std::io::Read;
    let mut json = String::new();
    flate2::read::GzDecoder::new(gz)
        .read_to_string(&mut json)
        .expect("fixture .json.gz must inflate to UTF-8 JSON");
    // Committed pre-onset capture; onset-independent test (see record_captured_onsets).
    engine::types::game_state::record_captured_onsets_json(&json)
}

static OFFER_STATE: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    gunzip_fixture(include_bytes!(
        "../fixtures/combo_infinite_pile_4p_offer.json.gz"
    ))
});

/// The dump's offer, re-reached live: the save stands at P0's priority, and one more real Sprout
/// Swarm cycle (buyback, convoking an untapped Saproling) brings the offer with its period.
pub(crate) fn offer_state() -> GameState {
    let state: GameState = serde_json::from_str(&OFFER_STATE)
        .expect("the real 4p offer dump must deserialize into the current GameState");
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
        "the save stands at P0's priority, got {:?}",
        state.waiting_for
    );
    recast_to_offer(state)
}

/// One real Sprout Swarm cycle (buyback, convoking P0's lowest untapped Saproling), back to P0's
/// offer with its period.
fn recast_to_offer(state: GameState) -> GameState {
    let fodder = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|o| o.name == "Saproling" && o.controller == P0 && !o.tapped)
        })
        .min_by_key(|id| id.0)
        .expect("an untapped Saproling to convoke");
    let sprout = state
        .objects
        .values()
        .find(|o| o.name == "Sprout Swarm" && o.zone == Zone::Hand)
        .map(|o| o.id)
        .expect("Sprout Swarm is in P0's hand");
    let outcome = GameRunner::from_state(state)
        .cast(sprout)
        .accept_optional()
        .convoke_with(&[fodder])
        .commit()
        .resolve();
    let state = outcome.state().clone();
    assert!(
        matches!(&state.waiting_for, WaitingFor::LoopShortcut { proposer, period, .. }
            if *proposer == P0 && !period.is_empty()),
        "the live cycle re-reaches P0's offer with its period, got {:?}",
        state.waiting_for
    );
    state
}

/// The real live game state, captured at ordinary priority with Witherbloom UNTAPPED — the
/// failing-playtest configuration where the object-growth offer did NOT surface (the untapped,
/// lower-ObjectId B/G cost-reducer suppressed the CR 732.2a detection replay).
static UNTAPPED_PRECAST_STATE: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    gunzip_fixture(include_bytes!(
        "../fixtures/combo_infinite_pile_4p_untapped_precast.json.gz"
    ))
});

/// Count P0's Saprolings on the battlefield (fodder), tapped or not — the reach-guard oracle
/// for "the cast resolved and made one more Saproling".
fn count_battlefield_saprolings(state: &GameState) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| state.objects.get(id).is_some_and(|o| o.name == "Saproling"))
        .count()
}

/// P0's tapped, vanilla (no counters, no damage) Saprolings — the NON-CIRCULAR oracle for the
/// ∞ pile. Derived by a NAME + vanilla filter INDEPENDENT of the engine's content-eq authority
/// (`fodder_content_eq`), so matching it cross-checks the engine rather than itself.
fn p0_tapped_vanilla_saprolings(state: &GameState) -> BTreeSet<ObjectId> {
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            state.objects.get(id).is_some_and(|o| {
                o.controller == P0
                    && o.tapped
                    && o.name == "Saproling"
                    && o.counters.is_empty()
                    && o.damage_marked == 0
            })
        })
        .collect()
}

/// Drive the APNAP accept at the harness default of one cycle. CR 732.2c makes the
/// accepted count BINDING on the boundary collapse prompt, so any test that later submits
/// a larger N must declare that N here — use [`drive_all_accept_n`].
fn drive_all_accept(state: &mut GameState) {
    drive_all_accept_n(state, 1);
}

/// Drive the APNAP accept at `n`: P0 (the proposer) declares `Fixed(n)`, then every
/// prompted opponent accepts in turn order until the protocol closes back to ordinary
/// priority. CR 732.2c: `n` is the count the table agrees to, so it bounds the CR 500.5
/// boundary collapse prompt — a test collapsing to N must accept at ≥ N.
fn drive_all_accept_n(state: &mut GameState, n: u32) {
    apply(
        state,
        P0,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(n),
            template: None,
        },
    )
    .expect("P0 (proposer) declares the object-growth shortcut");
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

#[test]
fn real_4p_object_growth_accept_writes_infinite_pile() {
    let mut state = offer_state();

    // Precondition: the loaded state IS the real object-growth offer, recast context intact.
    assert!(
        matches!(state.waiting_for, WaitingFor::LoopShortcut { proposer, .. } if proposer == P0),
        "fixture precondition: at the CR 732.2a LoopShortcut offer for P0, got {:?}",
        state.waiting_for
    );

    assert_eq!(
        p0_tapped_vanilla_saprolings(&state).len(),
        5,
        "P0 controls 5 tapped Saprolings at the live offer"
    );

    drive_all_accept(&mut state);

    // The non-circular oracle: the tapped vanilla Saprolings P0 controls once the take's one
    // repetition convoked one more.
    let oracle = p0_tapped_vanilla_saprolings(&state);
    assert_eq!(oracle.len(), 6, "the take convoked one more Saproling");
    let untapped = p0_untapped_saprolings(&state);
    assert!(
        !untapped.is_empty(),
        "reach: P0 controls untapped Saprolings"
    );

    // CR 732.2a: the protocol closed at its ending point — a place where a player has priority.
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "after all accept, materialize hands priority back, got {:?}",
        state.waiting_for
    );

    // (1) POSITIVE — the ∞ pile is exactly P0's tapped Saprolings (non-empty), matching the
    // independent name+vanilla oracle. This is the `register_unbounded_loop_pile` revert target.
    let pile = state
        .unbounded_loop_pile
        .get(&P0)
        .expect("accepting the object-growth loop must write P0's ∞ pile");
    assert_eq!(
        *pile, oracle,
        "the ∞ pile is exactly P0's tapped Saprolings (non-circular name+vanilla oracle)"
    );
    assert!(
        !pile.is_empty(),
        "the pile is non-empty (positive reach-guard for the negatives below)"
    );

    // (i) untapped P0 Saprolings excluded.
    for id in untapped {
        assert!(
            !pile.contains(&id),
            "untapped P0 Saproling {id:?} must not be in the ∞ pile"
        );
    }
    // (ii) non-fodder permanents excluded: Witherbloom (P0, tapped) + Exotic Orchard (P3 land).
    assert!(
        !pile.contains(&ObjectId(401)),
        "Witherbloom (non-fodder, tapped, P0) must be excluded"
    );
    // (iii) an OPPONENT's permanent (P3's Exotic Orchard) is excluded — the real board carries
    // no opponent creature, so this land is the driven-test opponent-exclusion witness.
    // Opponent tapped *fodder* exclusion (a content-equal opponent Saproling) is covered
    // discriminatingly by the resource.rs unit test `tapped_fodder_members_returns_only_...`.
    assert!(
        !pile.contains(&ObjectId(313)),
        "Exotic Orchard (opponent P3's permanent) must be excluded"
    );

    // (2) DERIVED — derive_views projects the pile (battlefield-filtered, public board state).
    let derived = derive_views(&state, Some(P0));
    let derived_set: BTreeSet<ObjectId> = derived.unbounded_pile.iter().copied().collect();

    // Cross-seam wire pin, PART 1 — compute + (optionally) REGENERATE. Provenance: every
    // key/value below is ENGINE-EMITTED (`serde_json::to_value(&derive_views(..))`). The three ∞
    // keys are lifted BY NAME from the real serialized DerivedViews so unrelated derived-view churn
    // cannot move this golden, while the field names and value encodings — the part the TS mirror
    // must match — stay engine-authored.
    //
    // The WRITE deliberately precedes every ∞ assertion in this fn, and the drift COMPARE
    // deliberately follows them: a revert probe that reds one of those assertions must still be
    // able to regenerate the client goldens with `UPDATE_WIRE_GOLDEN=1`, or the client-side half of
    // that probe (RP-1b, RP-2) is unreachable. An assert panic aborts the test.
    //
    // DETERMINISM: `counter_display` is a std `HashMap<ObjectId, ObjectCounterDisplay>`
    // (derived_views.rs) — the VALUE is a pre-partitioned row set, not a bare counter-type list —
    // but `serde_json::Map` is BTreeMap-backed (serde_json has no `preserve_order` feature in this
    // workspace — see Cargo.lock), so `to_value` re-sorts every map key. Measured byte-identical
    // across independent test processes. No normalization needed.
    let wire = serde_json::to_value(&derived).expect("derived views serialize");
    let golden: serde_json::Map<String, serde_json::Value> = WIRE_GOLDEN_CHANNELS
        .into_iter()
        .filter_map(|k| wire.get(k).map(|v| (k.to_string(), v.clone())))
        .collect();
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../client/src/test/fixtures/unbounded-token-wire.json"
    );
    if std::env::var_os("UPDATE_WIRE_GOLDEN").is_some() {
        // `client/src/test/fixtures/` may not exist yet; `fs::write` does not create parents.
        std::fs::create_dir_all(
            std::path::Path::new(path)
                .parent()
                .expect("golden has a parent"),
        )
        .expect("create the client wire-golden directory");
        std::fs::write(
            path,
            format!("{}\n", serde_json::to_string_pretty(&golden).unwrap()),
        )
        .expect("write the wire golden");
    }

    assert_eq!(
        derived_set, oracle,
        "derive_views().unbounded_pile must equal the pile set (battlefield-filtered)"
    );

    // NON-VACUITY GUARD for the key list above, and it sits HERE — below the WRITE — under this
    // emitter's own stated rule, because it reads `golden`, which is derived from `derived`.
    // `filter_map` DROPS a name that matches no `DerivedViews` field, and the drift compare below
    // then reads a committed file the same typo wrote — so both sides omit the channel and the
    // compare agrees with itself. Asserting the exact key SET turns a mistyped name into a RED.
    // `BTreeSet` so this does not depend on which container backs `serde_json::Map`.
    //
    // PER-FILE RESIDUAL, CLOSED BY THE PAIR: this frame legitimately carries no `counter_display`,
    // and a name a frame never populates is indistinguishable from a mistyped one from inside that
    // frame. `kilo_live_offer_from_real_dump`'s twin guard covers `counter_display` (and this file
    // covers the `unbounded_pile` its frame lacks). The union spans all four BY CONSTRUCTION: both
    // guards are `WIRE_GOLDEN_CHANNELS` minus the one name their own frame lacks, so a name added
    // to the shared array reds whichever frame does not carry it instead of being silently dropped.
    let channels: BTreeSet<&str> = golden.keys().map(String::as_str).collect();
    let mut expected = BTreeSet::from(WIRE_GOLDEN_CHANNELS);
    expected.remove("counter_display");
    assert_eq!(
        channels, expected,
        "the golden key list names a field `DerivedViews` does not have, or this frame stopped \
         carrying one it must: a mistyped name is dropped silently and the drift compare below \
         then agrees with itself. Check every name against `DerivedViews`."
    );

    // Cross-seam wire pin, PART 2 — the drift COMPARE (see PART 1 for why it sits here).
    let committed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("committed wire golden"))
            .unwrap();
    assert_eq!(
        serde_json::Value::Object(golden),
        committed,
        "the client's wire golden drifted from engine output — re-run with UPDATE_WIRE_GOLDEN=1"
    );

    // (3) ROUND-TRIP — the pile survives serialize → deserialize (the "reloaded post-accept
    // shows no pile" fix for POST-FIX saves) AND derive_views re-exposes it.
    let json = serde_json::to_string(&state).expect("serialize the post-accept state");
    let reloaded: GameState = serde_json::from_str(&json).expect("reload the post-accept state");
    assert_eq!(
        reloaded.unbounded_loop_pile.get(&P0),
        Some(&oracle),
        "the ∞ pile survives a serde round-trip (post-fix saves reload it)"
    );
    let reloaded_set: BTreeSet<ObjectId> = derive_views(&reloaded, Some(P0))
        .unbounded_pile
        .iter()
        .copied()
        .collect();
    assert_eq!(
        reloaded_set, oracle,
        "the reloaded post-accept state re-projects the ∞ pile through derive_views"
    );
}

// ───────────────── UNTAPPED-Witherbloom PRIMARY discriminator (real dump) ─────────────────
//
// USER DIRECTIVE (memory: combo-detector-must-fire-in-real-games / real-game-fixtures-not-
// synthetic): the acceptance bar for this fix is that a REAL 4-player game with an UNTAPPED
// green cost-reducer actually surfaces the CR 732.2a object-growth offer in live play. This
// LOADS the user's ACTUAL failed-playtest dump (turn-2, ordinary priority, Witherbloom UNTAPPED)
// and drives the REAL cast through the
// harness `apply()` path. Pre-fix (lowest-ObjectId Canonical detection replay) the offer was
// SUPPRESSED — the replay tapped the lower-id Witherbloom (a stable-partition permanent) instead
// of a fodder Saproling, drifting `loop_states_cover_modulo_fodder_growth`'s `tapped` compare.
//
// REVERT-PROBE (MEASURED, non-vacuous): reverting `resolve_pin(ConvokeTaps)` back to
// `ConvokeTapOrder::Canonical` (or deleting the `DetectionFodderFirst` sort arm in
// `select_convoke_taps`) FLIPS the final `LoopShortcut{proposer:P0}` assertion to `Priority{P0}`
// (no offer). The buyback-return + Saproling-+1 reach-guard holds in BOTH modes (the LIVE cast
// resolves identically; only the clone-drive DETECTION differs), so it proves the cast reached
// the detector — the offer assertion is therefore not vacuous.

#[test]
fn real_4p_untapped_witherbloom_sprout_swarm_offers_object_growth_loop() {
    let state: GameState = serde_json::from_str(&UNTAPPED_PRECAST_STATE)
        .expect("the real untapped-precast 4p dump must deserialize into the current GameState");

    // ── Preconditions: the loaded state IS the real failing configuration ──
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
        "fixture precondition: ordinary priority for P0 (pre-cast), got {:?}",
        state.waiting_for
    );
    assert!(
        state.pending_cast.is_none(),
        "fixture precondition: no cast is in progress yet"
    );
    let witherbloom = ObjectId(401);
    let w = state
        .objects
        .get(&witherbloom)
        .expect("Witherbloom present");
    assert_eq!(w.name, "Witherbloom, the Balancer");
    assert!(
        !w.tapped,
        "fixture precondition: Witherbloom is UNTAPPED (the bug trigger)"
    );
    assert!(
        !w.is_token,
        "fixture precondition: Witherbloom is a nontoken engine permanent"
    );
    let sprout = ObjectId(402);
    assert_eq!(
        state
            .objects
            .get(&sprout)
            .map(|o| (o.name.as_str(), o.zone)),
        Some(("Sprout Swarm", Zone::Hand)),
        "fixture precondition: Sprout Swarm is in P0's hand"
    );
    // The untapped fodder Saprolings are green tokens with HIGHER ObjectIds than Witherbloom —
    // the exact divergence condition (fodder-first must beat lowest-id to reach the fodder).
    let untapped_fodder: Vec<ObjectId> = [403u64, 404, 406].map(ObjectId).to_vec();
    for id in &untapped_fodder {
        let o = state.objects.get(id).expect("fodder Saproling present");
        assert_eq!(o.name, "Saproling", "{id:?} is a Saproling");
        assert!(
            o.is_token && !o.tapped && o.controller == P0,
            "fixture: {id:?} is an untapped P0 fodder token"
        );
        assert!(
            id.0 > witherbloom.0,
            "fixture: fodder {id:?} id must exceed Witherbloom's {witherbloom:?} (divergence condition)"
        );
    }
    let saprolings_before = count_battlefield_saprolings(&state);
    assert_eq!(
        saprolings_before, 4,
        "fixture: P0 controls 4 Saprolings before the cast (403/404/405/406)"
    );

    // ── Drive the REAL Sprout Swarm cast (accept buyback + convoke one fodder Saproling for {G}) ──
    let mut runner = GameRunner::from_state(state);
    let outcome = runner
        .cast(sprout)
        .accept_optional()
        .convoke_with(&[untapped_fodder[0]])
        .commit()
        .resolve();

    // Positive reach-guard (true in BOTH modes ⇒ the negative revert-probe is non-vacuous): the
    // live cast resolved — buyback returned Sprout Swarm to hand and made one more Saproling.
    assert_eq!(
        outcome.zone_of(sprout),
        Zone::Hand,
        "buyback must return Sprout Swarm to P0's hand (reach-guard: the cast resolved)"
    );
    assert_eq!(
        count_battlefield_saprolings(outcome.state()),
        saprolings_before + 1,
        "the first iteration created exactly one more Saproling (reach-guard: +1 fodder)"
    );

    // ── DISCRIMINATOR: the object-growth offer FIRES (revert-probe → Priority{P0}, MEASURED) ──
    assert!(
        matches!(
            outcome.final_waiting_for(),
            WaitingFor::LoopShortcut { proposer, .. } if *proposer == P0
        ),
        "untapped Witherbloom + fodder-first detection MUST surface the CR 732.2a LoopShortcut \
         offer to P0, got {:?}",
        outcome.final_waiting_for()
    );
}

// ─────────────────────────── BUILD-FRESH acceptance ───────────────────────────
//
// Current-code reconstruction (USER DIRECTIVE — the second acceptance path). Bootstraps a
// REAL 4-player Commander game from the SAME four decks (name-resolved via the card DB, so no
// CardFace drift), drives the 4-player mulligan-KEEP, advances to P0's precombat main, debug-
// constructs the Witherbloom + Sprout Swarm object-growth board, and drives the FULL
// cast → CR 732.2a offer → APNAP accept path the load-dump test skips. Asserts the same ∞ pile
// wire (materialize → unbounded_loop_pile → derive_views → serde round-trip) on current code.

static DECKLIST_4P: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    gunzip_fixture(include_bytes!(
        "../fixtures/combo_infinite_pile_decklist_4p.json.gz"
    ))
});
const RNG_SEED: u64 = 4_133_150_290_317_995;

const SPROUT_SWARM: &str = "Sprout Swarm";
const WITHERBLOOM: &str = "Witherbloom, the Balancer";

/// Place a real DB card by name into `zone` for `player` (mirrors the mana-engine test's
/// `place_on_battlefield`; `CreateCard` needs WASM name resolution so pure `apply()` can't).
fn place_card(
    state: &mut GameState,
    player: PlayerId,
    name: &str,
    zone: Zone,
    db: &CardDatabase,
) -> ObjectId {
    let face = db
        .get_face_by_name(name)
        .unwrap_or_else(|| panic!("card '{name}' not found in the card DB"));
    let id = create_object_from_card_face(state, face, player);
    remove_from_zone(state, id, Zone::Library, player);
    add_to_zone(state, id, zone, player);
    state.objects.get_mut(&id).unwrap().zone = zone;
    id
}

/// Create one vanilla green 1/1 Saproling creature token on `owner`'s battlefield — the convoke
/// fodder. Content-equal (name + 1/1, what `object_content_eq` compares) to the Saproling the
/// Sprout Swarm recast mints, so the pile re-derive matches these; green Creature so convoke can
/// tap it and Witherbloom's affinity counts it.
fn create_saproling(state: &mut GameState, owner: PlayerId) -> ObjectId {
    let card_id = CardId(state.next_object_id);
    let id = create_object(
        state,
        card_id,
        owner,
        "Saproling".to_string(),
        Zone::Battlefield,
    );
    let o = state.objects.get_mut(&id).unwrap();
    o.power = Some(1);
    o.toughness = Some(1);
    o.base_power = Some(1);
    o.base_toughness = Some(1);
    o.color = vec![ManaColor::Green];
    o.base_color = vec![ManaColor::Green];
    o.is_token = true;
    o.card_types.core_types = vec![CoreType::Creature];
    o.card_types.subtypes = vec!["Saproling".to_string()];
    o.summoning_sick = false;
    id
}

/// Bootstrap a real 4-player Commander game from the four extracted decks and return it at P0's
/// precombat main with priority (loop detection Interactive). Panics with a specific message at
/// the first bootstrap step that fails to reach a drivable P0 main (STOP-AND-RETURN signal).
fn bootstrap_4p_game(db: &CardDatabase) -> GameState {
    let decklist: DeckList =
        serde_json::from_str(&DECKLIST_4P).expect("the 4p decklist fixture must deserialize");
    let payload = resolve_deck_list(db, &engine::database::ComboTable::default(), &decklist);
    let mut state = GameState::new(FormatConfig::commander(), 4, RNG_SEED);
    load_and_hydrate_decks(&mut state, &payload, Some(db));

    start_game_winner_plays_first(&mut state);
    assert!(
        matches!(state.waiting_for, WaitingFor::MulliganDecision { .. }),
        "start_game with real libraries must open the mulligan (got {:?})",
        state.waiting_for
    );
    // Drive 4-player mulligan KEEP — the prompt carries all living seats simultaneously.
    for pid in [P0, P1, P2, P3] {
        let _ = apply(
            &mut state,
            pid,
            GameAction::MulliganDecision {
                choice: MulliganChoice::Keep,
            },
        );
    }
    assert!(
        !matches!(state.waiting_for, WaitingFor::MulliganDecision { .. }),
        "all four seats KEEP must complete the mulligan (got {:?})",
        state.waiting_for
    );
    // Sanity: it's a real complete game — every seat has a full library and a real hand.
    for p in &state.players {
        assert!(
            !p.library.is_empty() && !p.hand.is_empty(),
            "seat {:?} must have a real library + opening hand",
            p.id
        );
    }

    // Advance to P0's precombat main with priority (the sanctioned rhys `start_main_phase`
    // direct-set — avoids multi-phase orchestration; the mulligan above proved the real start).
    state.turn_number = 2;
    state.phase = Phase::PreCombatMain;
    state.active_player = P0;
    state.priority_player = P0;
    state.waiting_for = WaitingFor::Priority { player: P0 };
    state.loop_detection = LoopDetectionMode::Interactive;
    state
}

#[test]
fn build_fresh_4p_cast_offer_accept_writes_infinite_pile() {
    let Some(db) = shared_card_db() else {
        return; // card DB unavailable in this environment — skip like the other DB-backed tests.
    };

    let state = bootstrap_4p_game(db);
    let mut runner = GameRunner::from_state(state);

    // Debug-construct the object-growth board on P0: Witherbloom (grants affinity) + four green
    // Saproling fodder + Sprout Swarm in hand. Four fodder matches the proven `sprout_swarm_
    // scenario` count so affinity fully covers {1}{G} + Buyback {3}; convoke pays the {G}.
    let _witherbloom = place_card(runner.state_mut(), P0, WITHERBLOOM, Zone::Battlefield, db);
    // Tap Witherbloom, FAITHFUL to the captured real state: in the committed turn-2 dump
    // (`combo_infinite_pile_4p_offer.json`) object 401 "Witherbloom, the Balancer" (controller 0)
    // is `tapped: true` at the exact LoopShortcut offer — the load-dump test asserts the same
    // `ObjectId(401)`. This is not arbitrary rigging: the player had already tapped it. The
    // UNTAPPED configuration (where B/G Witherbloom is the lowest-ObjectId green convoke
    // candidate) is now handled by the `DetectionFodderFirst` tap order and is covered by its
    // own real-dump discriminator `real_4p_untapped_witherbloom_sprout_swarm_offers_object_
    // growth_loop` above; here we simply reproduce the captured tapped state. Affinity counts
    // creatures "you control" (CR 702.41a) — a tapped creature is still controlled, so a tapped
    // Witherbloom still grants and self-counts for the cost reduction.
    runner
        .state_mut()
        .objects
        .get_mut(&_witherbloom)
        .unwrap()
        .tapped = true;
    let fodder: Vec<ObjectId> = (0..4)
        .map(|_| create_saproling(runner.state_mut(), P0))
        .collect();
    let sprout = place_card(runner.state_mut(), P0, SPROUT_SWARM, Zone::Hand, db);
    // The raw `create_object`/`add_to_zone` scaffolding above bypasses the ETB dirty-marking
    // that `move_to_zone` performs in real play, so `layers_dirty` is Clean and a bare
    // `flush_layers` would be a no-op. Mark full first so the flush re-evaluates layers and
    // rebuilds `static_mode_presence` — otherwise Witherbloom's affinity-granting
    // `CastWithKeyword` static is invisible to the presence-gated grant scan (CR 604.1) and
    // the {4} generic cannot be paid.
    mark_layers_full(runner.state_mut());
    flush_layers(runner.state_mut());

    // Cast Sprout Swarm paying Buyback {3} and convoke-tapping one green Saproling for the {G}.
    let outcome = runner
        .cast(sprout)
        .accept_optional()
        .convoke_with(&[fodder[0]])
        .commit()
        .resolve();
    assert!(
        matches!(
            outcome.final_waiting_for(),
            WaitingFor::LoopShortcut { proposer, .. } if *proposer == P0
        ),
        "the object-growth cast must OFFER a LoopShortcut to P0, got {:?}",
        outcome.final_waiting_for()
    );

    // Drive the APNAP accept (P0 declares; the three living opponents accept).
    drive_all_accept(runner.state_mut());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "after all accept, materialize hands priority back, got {:?}",
        runner.state().waiting_for
    );

    // The non-circular oracle: P0's tapped vanilla Saprolings AFTER the real cast (dynamic —
    // the build-fresh tapped count is whatever the single real convoke-cast produced).
    let oracle = p0_tapped_vanilla_saprolings(runner.state());
    assert!(
        !oracle.is_empty(),
        "the real convoke-cast must have left ≥1 tapped Saproling (positive reach-guard)"
    );

    // (1) POSITIVE — the ∞ pile equals P0's tapped Saprolings. `register_unbounded_loop_pile`
    // revert target.
    let pile = runner
        .state()
        .unbounded_loop_pile
        .get(&P0)
        .expect("accepting the object-growth loop must write P0's ∞ pile");
    assert_eq!(
        *pile, oracle,
        "the ∞ pile is exactly P0's tapped Saprolings (build-fresh, current code)"
    );

    // (i) every UNtapped P0 Saproling is excluded.
    let untapped_p0_saprolings: Vec<ObjectId> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            runner
                .state()
                .objects
                .get(id)
                .is_some_and(|o| o.controller == P0 && !o.tapped && o.name == "Saproling")
        })
        .collect();
    assert!(
        !untapped_p0_saprolings.is_empty()
            && untapped_p0_saprolings.iter().all(|id| !pile.contains(id)),
        "untapped P0 Saprolings must exist and all be excluded from the pile"
    );
    // (ii) the non-fodder Witherbloom is excluded.
    assert!(
        !pile.contains(&_witherbloom),
        "Witherbloom (non-fodder) must be excluded from the pile"
    );

    // (2) DERIVED — derive_views projects the pile.
    //
    // The accept also scheduled a finite `TokensCreated` collapse, but the engine DEFERS applying
    // it to the CR 500.5 boundary (advancing to the proposal's ending point, CR 732.2c), so nothing is
    // minted yet and the ∞ pile stays PROJECTED while it is merely scheduled. The scheduling does
    // not change the pile set, which is why the same `oracle` comparison now runs directly on the
    // real post-accept state.
    let derived_set: BTreeSet<ObjectId> = derive_views(runner.state(), Some(P0))
        .unbounded_pile
        .iter()
        .copied()
        .collect();
    assert_eq!(
        derived_set, oracle,
        "derive_views().unbounded_pile must equal the pile set (build-fresh)"
    );

    // (3) ROUND-TRIP — the pile survives a serde round-trip on a current-code save.
    let json = serde_json::to_string(runner.state()).expect("serialize the post-accept state");
    let reloaded: GameState = serde_json::from_str(&json).expect("reload the post-accept state");
    assert_eq!(
        reloaded.unbounded_loop_pile.get(&P0),
        Some(&oracle),
        "the ∞ pile survives a serde round-trip (build-fresh, current code)"
    );
}

// ─────────────────────── Basalt Monolith + Power Artifact ───────────────────────
//
// CR 106.1b + CR 106.4: the refill tops up only the recorded mana type, and only for a player
// who keeps infinite mana; the loop's mark alone refills nothing.

static BASALT_INFINITE_COLORLESS_STATE: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| {
        gunzip_fixture(include_bytes!(
            "../fixtures/basalt_power_artifact_infinite_colorless.json.gz"
        ))
    });

#[test]
fn real_4p_basalt_power_artifact_refills_colorless_only() {
    use engine::analysis::resource::ResourceAxis;
    use engine::game::mana_payment::refill_infinite_mana;
    use engine::types::mana::ManaType;

    let mut state: GameState = serde_json::from_str(&BASALT_INFINITE_COLORLESS_STATE)
        .expect("the real Basalt+Power Artifact dump must deserialize into the current GameState");

    // Precondition: the loop detector recorded EXACTLY one mana axis — colorless — for P0.
    let p0_axes = state
        .unbounded_resources
        .get(&P0)
        .expect("P0 must be flagged unbounded in the real dump");
    assert_eq!(
        *p0_axes,
        BTreeSet::from([ResourceAxis::Mana(ManaType::Colorless)]),
        "fixture precondition: P0's only recorded mana axis is Colorless (Basalt + Power Artifact)"
    );

    let p0_idx = state
        .players
        .iter()
        .position(|p| p.id == P0)
        .expect("P0 present in the loaded state");
    state.players[p0_idx].mana_pool.clear();

    refill_infinite_mana(&mut state);
    assert!(
        state.players[p0_idx].mana_pool.is_empty(),
        "CR 106.4: a loop's mark alone does not refill the pool"
    );

    state.debug_infinite_mana.insert(P0);
    refill_infinite_mana(&mut state);

    let count_of = |color: ManaType| {
        state.players[p0_idx]
            .mana_pool
            .units()
            .filter(|u| u.color == color)
            .count()
    };
    assert_eq!(
        count_of(ManaType::Colorless),
        100,
        "colorless refilled to the cap (100) for the colorless-only loop"
    );
    for color in [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
    ] {
        assert_eq!(
            count_of(color),
            0,
            "{color:?} must NOT be fabricated — the loop produces only colorless (CR 106.1b/106.4)"
        );
    }
}

// ─────────────── PART 2: CR 732.2a boundary finite-resolution (TOKEN collapse) ───────────────
//
// USER DIRECTIVE (memory: real-game-fixtures-not-synthetic / combo-detector-must-fire-in-real-
// games): these LOAD the real 4p dumps and DRIVE the REAL production path (`apply(..PassPriority)`
// per priority holder) to the phase/step boundary. T1 is the primary token payoff; T2 is the
// matched mana NEGATIVE discriminator.

/// Every battlefield Saproling P0 controls (tapped or not) — the mint oracle.
fn p0_saproling_ids(state: &GameState) -> BTreeSet<ObjectId> {
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|o| o.controller == P0 && o.name == "Saproling")
        })
        .collect()
}

/// Drive the REAL production path — `apply(.., PassPriority)` for the actual priority
/// holder each beat — until the current phase/step ends and the `enter_phase → drain`
/// boundary runs. Returns as soon as the boundary surfaces a non-Priority prompt (e.g.
/// the LoopCollapse `PayAmountChoice`) OR the phase advances back to a Priority window
/// (the mana-negative case). Bounded so a wedged state fails loudly instead of hanging.
fn drive_priority_to_next_boundary(state: &mut GameState) {
    let start_phase = state.phase;
    for _ in 0..64 {
        let WaitingFor::Priority { player } = state.waiting_for.clone() else {
            return; // a boundary prompt (or other non-Priority wait) already surfaced
        };
        apply(state, player, GameAction::PassPriority)
            .expect("pass priority to advance toward the next phase boundary");
        if !matches!(state.waiting_for, WaitingFor::Priority { .. }) {
            return; // the phase transition surfaced a prompt
        }
        if state.phase != start_phase {
            return; // crossed a boundary with no prompt (mana-negative case)
        }
    }
    panic!("drive_priority_to_next_boundary: no phase boundary reached within 64 passes");
}

/// CR 500.5 + CR 106.4: a loop-backed (non-debug) colorless mana axis drains at the next
/// step/phase boundary and its axis is cleared, so nothing re-seeds the pool.
#[test]
fn real_4p_basalt_mana_loop_boundary_drains_and_derealizes() {
    use engine::analysis::resource::ResourceAxis;
    use engine::types::mana::ManaType;

    let mut state: GameState = serde_json::from_str(&BASALT_INFINITE_COLORLESS_STATE)
        .expect("the real Basalt+Power Artifact dump must deserialize into the current GameState");

    // Precondition: P0's only unbounded axis is the LOOP-backed Mana(Colorless), and P0 is
    // NOT debug-toggled — the discriminator that makes it drain rather than persist.
    assert_eq!(
        state.unbounded_resources.get(&P0),
        Some(&BTreeSet::from([ResourceAxis::Mana(ManaType::Colorless)])),
        "fixture precondition: P0's only unbounded axis is Mana(Colorless)"
    );
    assert!(
        !state.debug_infinite_mana.contains(&P0),
        "fixture precondition: the loop-backed axis is NOT the debug toggle"
    );

    for _ in 0..3 {
        let _ = state.add_mana_to_pool(
            P0,
            engine::types::mana::ManaUnit::new(ManaType::Colorless, ObjectId(0), false, Vec::new()),
        );
    }
    let p0_idx = state
        .players
        .iter()
        .position(|p| p.id == P0)
        .expect("P0 present in the loaded state");
    assert!(
        state.players[p0_idx]
            .mana_pool
            .count_color(ManaType::Colorless)
            > 0,
        "reach-guard: P0's colorless pool is seeded before the boundary"
    );

    drive_priority_to_next_boundary(&mut state);

    // (1) DRAIN: the loop-backed pool empties at the CR 500.5 boundary (E3 keep-gate false).
    assert_eq!(
        state.players[p0_idx]
            .mana_pool
            .count_color(ManaType::Colorless),
        0,
        "a loop-backed (non-debug) ∞-mana pool must DRAIN at the step/phase boundary (CR 500.5)"
    );
    // (2) DE-REALIZE: the Mana axis is cleared so refill cannot re-seed it (E4).
    assert_eq!(
        state.unbounded_resources.get(&P0),
        None,
        "the loop-backed ∞-mana axis must be de-realized at the boundary (E4 axis-clear)"
    );
}

// ───────────── REVISION 2: one-shot-bootstrap tapped seed + convoke=None over-fire guard ─────────────
//
// The accepted object-growth loop can be DEMONSTRATED off a one-shot: the human convoked the
// {B}{G} cost-reducer (Witherbloom) for the {G}, tapping it — it can't re-tap next cycle, so the
// sustainable period taps a created Saproling instead. At the accept beat ZERO tapped Saprolings
// exist on the live board, so `tapped_fodder_members` is ∅ → the ∞ pile rendered empty (the user's
// bug). REVISION 2 seeds a representative tapped Saproling (∞ anchor) + a CR 702.51a optional-
// convoke untapped remainder (W+1), gated on `period.taps_fodder && is_empty()` so a convoke=None
// UNTAPPED-growth loop (which the `board_covers_modulo_fodder` `>=` cover also admits with an empty
// tapped set) is NOT seeded.

/// P0's UNTAPPED battlefield Saprolings — the working-set remainder (W) plus the CR 702.51a
/// untapped remainder seed; correctly EXCLUDED from the tapped ∞ pile.
fn p0_untapped_saprolings(state: &GameState) -> BTreeSet<ObjectId> {
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|o| o.controller == P0 && !o.tapped && o.name == "Saproling")
        })
        .collect()
}

/// Activate `ability_index` on `source`, then pass priority until the stack settles empty at a
/// `Priority` window OR a `LoopShortcut` offer surfaces (mirrors the mana-engine harness).
fn low3_activate_and_settle(runner: &mut GameRunner, source: ObjectId, ability_index: usize) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("activation is legal");
    for _ in 0..60 {
        match &runner.state().waiting_for {
            WaitingFor::LoopShortcut { .. } => break,
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            _ => {}
        }
        if runner.act(GameAction::PassPriority).is_err() {
            break;
        }
    }
}

/// CR 119.3 + CR 732.2c: a take's life gain holds a life total at `i32::MAX`. Lifedynamo is this
/// file's synthetic loop rig; the nearest printed card for its life gain is Pristine Talisman
/// ("{T}: Add {C}. You gain 1 life."). At ordinary life the take of two lands its full gain; with
/// P0 two short of the cap the total ends at `i32::MAX` and the gained-this-turn counter still moves
/// by the full gain.
#[test]
fn batched_life_collapse_holds_life_at_the_cap() {
    const COUNT: u32 = 2;
    let gained = |state: &GameState| {
        state
            .players
            .iter()
            .find(|p| p.id == P0)
            .expect("P0 is seated")
            .life_gained_this_turn
    };

    let mut free = low3_life_engine_offered(Low3BoardEtbTrigger::Absent);
    let (life_before, gained_before) = (life_of(free.state(), P0), gained(free.state()));
    low3_accept(&mut free, COUNT);
    let gain = life_of(free.state(), P0) - life_before;
    assert!(
        gain >= 2,
        "reach-guard: the take of {COUNT} gains enough to cross the cap below, got {gain}"
    );
    assert_eq!(
        i64::from(gained(free.state()) - gained_before),
        i64::from(gain),
        "the gained-this-turn counter moves by the gain"
    );

    let mut capped = low3_life_engine_offered(Low3BoardEtbTrigger::Absent);
    capped
        .state_mut()
        .players
        .iter_mut()
        .find(|p| p.id == P0)
        .expect("P0 is seated")
        .life = i32::MAX - 2;
    let capped_gained_before = gained(capped.state());
    low3_accept(&mut capped, COUNT);
    assert_eq!(
        life_of(capped.state(), P0),
        i32::MAX,
        "CR 119.3: the gain lands held at the cap"
    );
    assert_eq!(
        i64::from(gained(capped.state()) - capped_gained_before),
        i64::from(gain),
        "the gained-this-turn counter moves by the rules amount at the cap"
    );
    assert!(
        matches!(capped.state().waiting_for, WaitingFor::Priority { .. }),
        "the take ends at Priority, got {:?}",
        capped.state().waiting_for
    );
}

/// Which FUNCTIONING board trigger (if any) [`low3_life_engine_offered`] installs before the loop
/// is driven — the one-object difference between this rig's arms.
///
/// `Present` is the hostile arm for the `token_profile.is_some()` conjunct of `life_etb_sourced`
/// (engine.rs): it makes `board_has_functioning_etb_trigger` TRUE while the loop stays mana-only,
/// so the conjunct is the ONLY thing still holding the route on the batched arm.
///
/// `CastPresent` is the hostile arm for `cast_sourced`, the one route disjunct with NO axis-shaped
/// conjunct. It makes `board_has_functioning_cast_trigger` TRUE, which flips this same mana+life
/// loop onto the `Replay` route, so the take performs the period. One arm rather than a parallel
/// enum: the question is "which board graft", and the arms are leaf-level variants of it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Low3BoardEtbTrigger {
    Absent,
    Present,
    CastPresent,
}

/// A minimal functioning battlefield-entry life trigger (the Prosperous Innkeeper shape, built
/// directly because this fixture is synthetic and loads no card pool). Its EFFECT is deliberately
/// `GainLife`: that is the production shape that double-pays when a `Tokens` collapse mints real
/// CR 603.6a entries, and it is NOT a life OBSERVER — `life_growth_is_observed` keys on
/// `TriggerEventKey::LifeChanged` / `ReplacementEvent::GainLife`, never on `EnterBattlefield` — so
/// installing it cannot flip `life_observed` and mask what this arm is measuring.
fn low3_board_etb_life_trigger() -> TriggerDefinition {
    use engine::types::ability::{AbilityDefinition, AbilityKind, QuantityExpr, TargetFilter};
    use engine::types::triggers::TriggerMode;

    let mut def = TriggerDefinition::new(TriggerMode::ChangesZone);
    def.destination = Some(Zone::Battlefield);
    def.trigger_zones = vec![Zone::Battlefield];
    def.execute = Some(Box::new(AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::GainLife {
            amount: QuantityExpr::Fixed { value: 1 },
            player: TargetFilter::Controller,
        },
    )));
    def.description =
        Some("Whenever another creature you control enters, you gain 1 life.".to_string());
    def
}

/// Build the LOW-3 mana+life engine, optionally graft a functioning board ETB trigger, and drive one
/// certified period to the surfaced offer.
fn low3_life_engine_offered(etb: Low3BoardEtbTrigger) -> GameRunner {
    use engine::game::mana_abilities::is_mana_ability;
    use engine::types::ability::TapStateChange;

    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let engine_id = scenario
        .add_creature_from_oracle(
            P0,
            "Lifedynamo",
            2,
            2,
            "{T}: Add {C}.\n{0}: You gain 1 life.\n{0}: Untap Lifedynamo.",
        )
        .id();
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    if etb == Low3BoardEtbTrigger::Present {
        // Grafted BEFORE the drive so the board is identical every cycle (a permanent that never
        // changes cannot perturb the modulo-resources loop cover), and so the predicate the accept
        // reads is the one this board really has. Nothing enters the battlefield during the
        // mana+life period, so the trigger never actually fires — `board_has_functioning_etb_trigger`
        // is a board-shape question, not a fired-this-cycle one.
        let host = create_life_gainer(runner.state_mut(), P0, "Grafted Innkeeper");
        graft_trigger(runner.state_mut(), host, low3_board_etb_life_trigger());
        // Reach-guard: the graft must survive the layer rebuild and be ACTIVE (CR 113.6) on a
        // battlefield permanent. Without this the arm would pass VACUOUSLY — a dropped graft leaves
        // `board_has_functioning_etb_trigger` false, which is the `Absent` arm wearing a new name.
        let state = runner.state();
        let host_obj = &state.objects[&host];
        assert!(
            engine::game::functioning_abilities::active_trigger_definitions(state, host_obj).any(
                |active| active.definition.destination == Some(Zone::Battlefield)
                    && active.definition.mode == engine::types::triggers::TriggerMode::ChangesZone
            ),
            "reach-guard: the grafted battlefield-entry trigger must be ACTIVE on the host"
        );
    }
    if etb == Low3BoardEtbTrigger::CastPresent {
        // Same timing discipline as the `Present` arm: grafted BEFORE the drive so the board is
        // identical every cycle and the predicate the accept reads is the one this board has.
        // A BARE `TriggerMode::SpellCast` def, no `valid_card` and no `execute`:
        // `board_has_functioning_cast_trigger` keys on `TriggerEventKey::SpellCast(_)` with the
        // payload DISCARDED, so the bare mode is exactly what it must see. Nothing is cast during
        // the mana+life period, so it never fires — the predicate is a board-shape question.
        let host = create_life_gainer(runner.state_mut(), P0, "Grafted Cast Probe");
        graft_trigger(
            runner.state_mut(),
            host,
            TriggerDefinition::new(engine::types::triggers::TriggerMode::SpellCast),
        );
        // REACH-GUARD (ATTRIBUTION): the graft must survive the layer rebuild and be ACTIVE (CR
        // 113.6). This is what attributes the `Replay` route to `cast_sourced` specifically — the
        // shipped `low3_unobserved_life_growth_accept_registers_batched_life` shows this same rig
        // routes BATCHED without the graft, so with the graft active, `cast_sourced` is the only
        // disjunct that changed. Without this guard, a future change flipping the rig to `Replay`
        // through `counter_observed` / `life_observed` / `life_etb_sourced` would leave the rows
        // below green while they silently stopped testing the cast route.
        let state = runner.state();
        let host_obj = &state.objects[&host];
        assert!(
            engine::game::functioning_abilities::active_trigger_definitions(state, host_obj)
                .any(|active| active.definition.mode
                    == engine::types::triggers::TriggerMode::SpellCast),
            "reach-guard: the grafted cast trigger must be ACTIVE on the host — a dropped graft \
             leaves `board_has_functioning_cast_trigger` false, which is the `Absent` arm wearing \
             a new name"
        );
    }

    // Derive the ability indices off the layer-built object (robust to parser ordering).
    let (mana_idx, life_idx, untap_idx) = {
        let abilities = &runner.state().objects[&engine_id].abilities;
        let mana_idx = abilities
            .iter()
            .position(is_mana_ability)
            .expect("the {T}: Add {C} mana ability");
        let life_idx = abilities
            .iter()
            .position(|d| matches!(&*d.effect, Effect::GainLife { .. }))
            .expect("the {0}: You gain 1 life ability");
        let untap_idx = abilities
            .iter()
            .position(|d| {
                matches!(
                    &*d.effect,
                    Effect::SetTapState {
                        state: TapStateChange::Untap,
                        ..
                    }
                )
            })
            .expect("the {0}: Untap ability");
        (mana_idx, life_idx, untap_idx)
    };

    // Drive one period [mana, gain-life, untap], settling each beat; the offer surfaces after the
    // untap beat closes the 3-step certified period.
    low3_activate_and_settle(&mut runner, engine_id, mana_idx);
    low3_activate_and_settle(&mut runner, engine_id, life_idx);
    low3_activate_and_settle(&mut runner, engine_id, untap_idx);

    // Reach-guard: the window traced the 3-play period (a shorter one is a different loop).
    let plays = engine::game::play_trace_view(runner.state())
        .map(|view| {
            view.entries
                .into_iter()
                .filter(|entry| matches!(entry.kind, engine::game::EntryKind::Play { .. }))
                .count()
        })
        .unwrap_or(0);
    assert_eq!(
        plays, 3,
        "the window traced the 3-play [mana, gain-life, untap] period"
    );
    // Reach-guard: the CR 732.2a offer surfaced for P0.
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::LoopShortcut { proposer, .. } if proposer == P0),
        "the unobserved life engine must surface a LoopShortcut offer for P0, got {:?}",
        runner.state().waiting_for
    );
    runner
}

/// Accept the surfaced offer at `Fixed(n)` through the REAL APNAP pipeline.
fn low3_accept(runner: &mut GameRunner, n: u32) {
    runner
        .act(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(n),
            template: None,
        })
        .expect("P0 declares the shortcut");
    runner
        .act(GameAction::RespondToShortcut {
            response: ShortcutResponse::Accept,
        })
        .expect("the single opponent accepts");
}

/// The debug infinite-mana take's per-cycle pool walk does not grow with its count.
#[test]
fn debug_infinite_mana_take_pool_walk_is_flat_per_cycle() {
    use engine::types::actions::DebugAction;

    crate::loop_shortcut::assert_take_pool_walk_is_flat(32, |n| {
        let mut runner = low3_life_engine_offered(Low3BoardEtbTrigger::CastPresent);
        runner.state_mut().debug_mode = true;
        runner
            .act(GameAction::Debug(DebugAction::SetInfiniteMana {
                player_id: P0,
                enabled: true,
            }))
            .expect("the debug infinite-mana toggle is submittable");
        engine::game::perf_counters::reset();
        low3_accept(&mut runner, n);
        runner.state().clone()
    });
}

// ───────── CR 732.2a + CR 603.6a: an ETB-SOURCED life axis performs at the take ─────────
//
// MEASURED DEFECT (real 4p Sprout Swarm dump `.fb-dumps/witherbloom-sprout-lumaret-works-slow`,
// engine UNMODIFIED, `combofb_probe e no_spear_accept`): P0's board carried Bogwater Lumaret
// ("Whenever ~ or another creature you control enters, you gain 1 life"). The accept registered
// the BATCHED pair `[Tokens(Saproling), Life { player: P0, per_cycle_delta: 1 }]`.
// `SubmitPayAmount(50)` took P0 from 546 to 596 (the batched +50) and left 50 real token-ETB
// triggers on the stack; draining them paid the SAME life a SECOND time, ending at 646. The
// batched arithmetic is not wrong — the ROUTE is: the collapse's own `Tokens` minting re-earns an
// ETB-sourced life axis, so the accept pays twice. On the concrete replay the real ETB triggers
// are the ONLY life source, which is what the board actually does.
//
// `combo_infinite_pile_4p_offer.json.gz` is a capture of the same game with NO life gainer on the
// battlefield (MEASURED: accept ⇒ `unbounded == {TokensCreated}`, route `["Tokens"]`), so these
// tests host the engine's own parse of a REAL card from this dump's pool — Prosperous Innkeeper's
// "Whenever another creature you control enters, you gain 1 life" — on a live permanent.

/// Prosperous Innkeeper's parsed "gain 1 life" battlefield-entry trigger, taken from the real
/// object in this dump. Selected by EFFECT, never by index: the Innkeeper also carries a
/// Treasure-token ETB trigger, and picking that one silently makes every life assertion vacuous.
fn innkeeper_etb_life_trigger(state: &GameState) -> TriggerDefinition {
    state
        .objects
        .values()
        .filter(|o| o.name == "Prosperous Innkeeper")
        .flat_map(|o| o.trigger_definitions.iter_unchecked())
        .map(|entry| &entry.definition)
        .find(|def| {
            def.execute
                .as_ref()
                .is_some_and(|a| matches!(*a.effect, Effect::GainLife { .. }))
        })
        .expect("Prosperous Innkeeper's ETB life trigger is in this dump's card pool")
        .clone()
}

/// MEASURED (revert-probe round 1): this dump carries Mortality Spear, whose life-conditional
/// cost static makes `fire_time_conditions_read_projected_resource` true — so
/// `life_growth_is_observed` already routes ANY life axis on this board to the replay, and a
/// route test built on it passes with the fix reverted. Strip those statics (the honest analogue
/// of a deck without that card, and exactly what the `combofb_probe e no_spear_accept` variant
/// does on the live dump) so the ONLY thing that can flip the route is the ETB source.
fn strip_life_conditional_cost_static(state: &mut GameState) {
    let ids: Vec<ObjectId> = state
        .objects
        .values()
        .filter(|o| o.name == "Mortality Spear")
        .map(|o| o.id)
        .collect();
    assert!(
        !ids.is_empty(),
        "fixture precondition: this dump must contain the Mortality Spear whose static is stripped"
    );
    for id in ids {
        let o = state.objects.get_mut(&id).unwrap();
        o.static_definitions.clear();
        o.base_static_definitions = std::sync::Arc::new(Vec::new());
    }
    mark_layers_full(state);
    flush_layers(state);
}

/// Install `def` on `host` and rebuild layers so it FUNCTIONS in its source's zone (CR 113.6).
fn graft_trigger(state: &mut GameState, host: ObjectId, def: TriggerDefinition) {
    state
        .objects
        .get_mut(&host)
        .expect("graft host")
        .trigger_definitions
        .push(def);
    mark_layers_full(state);
    flush_layers(state);
}

/// A plain 1/1 creature permanent for `owner` to host a grafted trigger. Deliberately NOT named
/// "Saproling" so it cannot join the loop's content-equal fodder class.
fn create_life_gainer(state: &mut GameState, owner: PlayerId, name: &str) -> ObjectId {
    let card_id = CardId(state.next_object_id);
    let id = create_object(state, card_id, owner, name.to_string(), Zone::Battlefield);
    let o = state.objects.get_mut(&id).unwrap();
    o.power = Some(1);
    o.toughness = Some(1);
    o.base_power = Some(1);
    o.base_toughness = Some(1);
    o.card_types.core_types = vec![CoreType::Creature];
    o.summoning_sick = false;
    id
}

fn life_of(state: &GameState, player: PlayerId) -> i32 {
    state
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("seat is in the dump")
        .life
}

/// Resolve everything the take left on the stack — the step that EXPOSED the double-count
/// (the batched route's 50 leftover token-ETB triggers paid the life a second time on the drain).
fn drain_stack(state: &mut GameState) {
    for _ in 0..8192 {
        if state.stack.is_empty() {
            return;
        }
        let WaitingFor::Priority { player } = state.waiting_for.clone() else {
            return;
        };
        apply(state, player, GameAction::PassPriority).expect("pass priority to drain the stack");
    }
    panic!("drain_stack: the stack did not empty within 8192 passes");
}

/// Take the offer at `n`, drain the stack, and return the number of Saprolings minted — the whole production tail in one place.
fn take_at(state: &mut GameState, n: u32) -> usize {
    let saps_before = p0_saproling_ids(state).len();
    drive_all_accept_n(state, n);
    drain_stack(state);
    p0_saproling_ids(state).len() - saps_before
}

/// MIXED-CAUSE (CR 732.2a): TWO ETB life gainers on P0's board ⇒ a batched route would carry
/// `per_cycle_delta == 2`. The take must perform the period for the WHOLE axis.
///
/// This is why the fix is a ROUTE decision and not a registration-cancelling suppressor: a
/// suppressor keyed on "an ETB source exists" would drop the whole `Life` registration and
/// under-apply. Here it would pay N instead of 2N.
///
/// REVERT-PROBE (discriminating): drop the `life_etb_sourced` conjunct ⇒ the take registers
/// `["Tokens", "Life(PlayerId(0),2)"]` instead of performing.
#[test]
fn mixed_cause_life_axis_routes_to_replay() {
    const N: u32 = 5;
    let mut state = offer_state();
    strip_life_conditional_cost_static(&mut state);
    let etb_life = innkeeper_etb_life_trigger(&state);
    let first = create_life_gainer(&mut state, P0, "Grafted Innkeeper A");
    graft_trigger(&mut state, first, etb_life.clone());
    let second = create_life_gainer(&mut state, P0, "Grafted Innkeeper B");
    graft_trigger(&mut state, second, etb_life);

    let life_before = life_of(&state, P0);
    let minted = take_at(&mut state, N);

    assert_eq!(
        minted, N as usize,
        "reach-guard: the collapse minted N tokens"
    );
    // DISCRIMINATOR: BOTH gainers pay, once each, per driven cycle ⇒ 2 per cycle.
    assert_eq!(
        life_of(&state, P0) - life_before,
        N as i32 * 2,
        "per_cycle_delta == 2 is paid in full ONCE (a suppressor ⇒ N, the batched route ⇒ 4N)"
    );
}

/// CR 732.2a + CR 109.5: an OPPONENT's controller-agnostic ETB life-gainer sits on the board
/// alongside P0's own. P0's accept must still materialize P0's FULL delta — a board-level
/// boolean suppressor ("some ETB life-gainer exists ⇒ drop the life axis") would name the wrong
/// beneficiary and silently zero P0's gain.
///
/// REVERT-PROBE (discriminating, RUN): replace the route flip with a board-level suppressor of
/// the `Life` registration ⇒ P0's Δlife collapses to 0 while P1's stays N.
#[test]
fn opponents_etb_life_gainer_does_not_suppress_your_axis() {
    const N: u32 = 5;
    let mut state = offer_state();
    strip_life_conditional_cost_static(&mut state);
    let etb_life = innkeeper_etb_life_trigger(&state);

    // P0's own gainer ("another creature YOU control enters").
    let p0_host = create_life_gainer(&mut state, P0, "Grafted Innkeeper");
    graft_trigger(&mut state, p0_host, etb_life.clone());

    // P1 gets a Soul-Warden-shaped copy: the same parsed GainLife trigger with the `You`
    // controller narrowing dropped, so P0's tokens feed P1's life too.
    let mut soul_warden = etb_life;
    soul_warden.valid_card = None;
    let p1_host = create_life_gainer(&mut state, P1, "Grafted Soul Warden");
    graft_trigger(&mut state, p1_host, soul_warden);

    let p0_before = life_of(&state, P0);
    let p1_before = life_of(&state, P1);
    let minted = take_at(&mut state, N);

    assert_eq!(
        minted, N as usize,
        "reach-guard: the collapse minted N tokens"
    );
    // DISCRIMINATOR: P0's OWN axis is materialized in full — a board-level suppressor zeroes it.
    assert_eq!(
        life_of(&state, P0) - p0_before,
        N as i32,
        "P0's own ETB life axis is paid in full despite the opponent's gainer"
    );
    // POSITIVE control: the opponent's gainer really did fire, so the assertion above is not
    // passing because nothing triggered at all.
    assert_eq!(
        life_of(&state, P1) - p1_before,
        N as i32,
        "the opponent's controller-agnostic gainer also pays once per driven cycle"
    );
}

/// R4-C1 COMBINED GATE (4a + 4b together; per-commit green is explicitly insufficient).
///
/// The same ETB life gainer as `batched_and_replay_routes_converge_on_the_same_life_total`, but
/// with `batched: true` — the "Whenever ONE OR MORE creatures you control enter, you gain 1 life"
/// shape (CR 603.2c). Collapsing at N now produces N SEPARATE same-turn token batches (one per
/// replayed cycle), so the total is right only if BOTH fixes hold:
///
/// * 4a (route): the ETB-sourced axis must be performed at the take. Reverting it registers the
///   batched `Life` instead.
/// * 4b (index): each replayed cycle's entry must carry its OWN zone-change index. Reverting it
///   leaves every entry on the `0` placeholder, so `batched_zone_change_already_collected` keys
///   all N batches to `(def, 0)` and only the FIRST fires ⇒ the trigger-count assertion fails.
///
/// Both revert-probes were RUN; observed values are in the assertion messages.
#[test]
fn combined_batched_etb_gainer_fires_once_per_replayed_cycle() {
    const N: u32 = 5;
    let mut state = offer_state();
    strip_life_conditional_cost_static(&mut state);
    let mut batched_gainer = innkeeper_etb_life_trigger(&state);
    batched_gainer.batched = true;
    let host = create_life_gainer(&mut state, P0, "Grafted Batched Innkeeper");
    graft_trigger(&mut state, host, batched_gainer);

    let life_before = life_of(&state, P0);
    let minted = take_at(&mut state, N);

    // POSITIVE reach-guard: N cycles really replayed.
    assert_eq!(minted, N as usize, "the replay minted one token per cycle");
    // DISCRIMINATOR (needs BOTH fixes): N distinct same-turn batches ⇒ N fires ⇒ +N.
    // revert 4b ⇒ all N batches collide on `(def, 0)` ⇒ +1. revert 4a ⇒ batched Life on top ⇒ >N.
    assert_eq!(
        life_of(&state, P0) - life_before,
        N as i32,
        "each replayed cycle is its OWN batch and fires once (revert 4b ⇒ 1, revert 4a ⇒ more)"
    );
}

/// NON-`GainLife` LIFE SOURCE (CR 732.2a + CR 603.6a + CR 702.15b): the Terror-of-the-Peaks
/// shape — an ETB *damage* trigger on a permanent with LIFELINK. The life axis is just as
/// ETB-sourced as Soul Warden's, but it never passes through `Effect::GainLife`: it reaches
/// `apply_life_gain` from `effects/deal_damage.rs`'s CR 702.15b lifelink leg.
///
/// This is the fixture that forced the route predicate to be AXIS-shaped rather than
/// EFFECT-shaped. An earlier form asked whether the trigger's effect chain contained an
/// `Effect::GainLife`; life reaches `apply_life_gain` from FOUR resolvers (`life.rs`,
/// `double.rs`, `exchange_life.rs`, `deal_damage.rs`), so that test answers NO here, the loop
/// keeps the batched `[Tokens, Life]` pair, and the 596-vs-646 double-apply reproduces.
///
/// REVERT-PROBE (discriminating, RUN): re-add the `Effect::GainLife` chain test as a conjunct of
/// `board_has_functioning_etb_trigger` ⇒ this board's route flips back to
/// `["Tokens", "Life(PlayerId(0),3)"]` and the assertion below fails on the labels.
#[test]
fn lifelink_etb_damage_life_axis_routes_to_replay() {
    const N: u32 = 5;
    // 3 opponents in this 4p pod × 1 damage each, all dealt by one lifelink source per entry.
    const LIFELINK_PER_CYCLE: i32 = 3;

    let mut state = offer_state();
    strip_life_conditional_cost_static(&mut state);

    // The real parsed battlefield-entry trigger CONDITION from this dump's pool, with only its
    // EFFECT swapped for the Impact-Tremors damage body. What is under test is the life SOURCE,
    // so the matcher half stays a real card's parse.
    let mut ping = innkeeper_etb_life_trigger(&state);
    ping.execute = Some(Box::new(engine::types::ability::AbilityDefinition::new(
        engine::types::ability::AbilityKind::Spell,
        Effect::DamageEachPlayer {
            amount: engine::types::ability::QuantityExpr::Fixed { value: 1 },
            player_filter: engine::types::ability::PlayerFilter::Opponent,
            damage_source: None,
        },
    )));
    let host = create_life_gainer(&mut state, P0, "Grafted Terror of the Peaks");
    // CR 702.15b: damage dealt by a source with lifelink also causes its controller to gain that
    // much life. `DamageContext::from_source` reads the EFFECTIVE keyword set, so the printed +
    // base grant here is what makes the damage leg gain life.
    {
        let o = state.objects.get_mut(&host).expect("grafted host");
        o.keywords.push(engine::types::keywords::Keyword::Lifelink);
        o.base_keywords
            .push(engine::types::keywords::Keyword::Lifelink);
    }
    graft_trigger(&mut state, host, ping);

    let p0_before = life_of(&state, P0);
    let p1_before = life_of(&state, P1);
    let minted = take_at(&mut state, N);

    assert_eq!(
        minted, N as usize,
        "reach-guard: the collapse minted N tokens"
    );
    // POSITIVE control: the damage really was dealt, so the lifelink assertion below cannot pass
    // because nothing triggered at all.
    assert_eq!(
        life_of(&state, P1) - p1_before,
        -(N as i32),
        "each replayed cycle pings every opponent once"
    );
    // DISCRIMINATOR: the lifelink life is paid ONCE across collapse+drain. The batched route pays
    // the `Life { per_cycle_delta: 3 }` at the collapse AND the N real token ETBs pay it again on
    // the drain ⇒ 2 × 3N.
    assert_eq!(
        life_of(&state, P0) - p0_before,
        N as i32 * LIFELINK_PER_CYCLE,
        "the CR 702.15b lifelink gain is paid ONCE (batched route ⇒ double)"
    );
}

/// CR 702.51a + CR 732.2a: the confirmer pays a recorded convoke with the tap set the replayed
/// board offers, so the Sprout Swarm period whose recorded convoke tapped the one-shot Witherbloom
/// confirms from its offer frame.
#[test]
fn the_confirmer_rebinds_a_recorded_convoke_to_the_replayed_board() {
    let state = {
        let mut state: GameState = serde_json::from_str(&UNTAPPED_PRECAST_STATE).expect(
            "the real untapped-precast 4p dump must deserialize into the current GameState",
        );
        state
            .objects
            .get_mut(&ObjectId(405))
            .expect("Saproling 405")
            .tapped = false;
        let witherbloom = state
            .objects
            .get_mut(&ObjectId(401))
            .expect("Witherbloom 401");
        witherbloom.color = vec![ManaColor::Green, ManaColor::Black];
        witherbloom.base_color = vec![ManaColor::Green, ManaColor::Black];
        state
    };
    let mut runner = GameRunner::from_state(state);
    let outcome = runner
        .cast(ObjectId(402))
        .accept_optional()
        .convoke_with(&[ObjectId(401)])
        .commit()
        .resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::LoopShortcut { .. }),
        "reach: the base offers at this frame"
    );
    let mut frame = runner.state().clone();
    frame.waiting_for = WaitingFor::Priority {
        player: engine::game::scenario::P0,
    };
    let verdicts = engine::game::period_confirm::confirm_for_tests(&frame);
    assert!(!verdicts.is_empty(), "reach: the trace names a span here");
    assert!(
        verdicts.iter().any(|(_, verdict)| verdict.is_ok()),
        "a span confirms with its convoke rebound: {verdicts:?}"
    );
}

/// Decoction Module: "Whenever a creature you control enters, you get {E} (an energy counter)."
/// Each Sprout Swarm cycle's Saproling gives P0 one {E}, and a take of five performs the five
/// cycles (CR 107.14 + CR 732.2c), so the energy lands at the take and no ∞ mark outlives it.
#[test]
fn an_energy_growing_loop_is_performed_at_the_take() {
    use engine::analysis::resource::ResourceAxis;

    let db = shared_card_db().expect("card db");
    let mut state: GameState =
        serde_json::from_str(&OFFER_STATE).expect("the real 4p offer dump deserializes");
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
        "{:?}",
        state.waiting_for
    );
    place_card(&mut state, P0, "Decoction Module", Zone::Battlefield, db);
    mark_layers_full(&mut state);
    flush_layers(&mut state);
    let mut state = recast_to_offer(state);
    let WaitingFor::LoopShortcut { certificate, .. } = &state.waiting_for else {
        unreachable!("recast_to_offer asserts the offer")
    };
    assert!(
        certificate.unbounded.contains(&ResourceAxis::Energy(P0))
            && certificate.unbounded.contains(&ResourceAxis::TokensCreated),
        "{:?}",
        certificate.unbounded
    );
    assert_eq!(state.players[0].energy, 1);
    assert_eq!(p0_saproling_ids(&state).len(), 9);

    drive_all_accept_n(&mut state, 5);
    assert_eq!(state.players[0].energy, 6);
    assert_eq!(p0_saproling_ids(&state).len(), 14);

    drive_priority_to_next_boundary(&mut state);
    assert!(
        !state
            .unbounded_resources
            .get(&P0)
            .is_some_and(|axes| axes.contains(&ResourceAxis::Energy(P0))),
        "{:?}",
        state.unbounded_resources.get(&P0)
    );
}

// ─────────── CR 732.2c: the window after a delivered take ───────────

/// The real 4p offer dump with `cards` placed for P0, re-reached at P0's offer; the placed ids.
fn window_with(cards: &[(&str, Zone)]) -> (GameState, Vec<ObjectId>) {
    let db = shared_card_db().expect("card db");
    let mut state: GameState =
        serde_json::from_str(&OFFER_STATE).expect("the real 4p offer dump deserializes");
    let ids = cards
        .iter()
        .map(|(name, zone)| place_card(&mut state, P0, name, *zone, db))
        .collect();
    (recast_to_offer(state), ids)
}

/// CR 305.1: P0 plays `land` for its turn.
fn play_land(state: &mut GameState, land: ObjectId) {
    let card_id = state.objects[&land].card_id;
    apply(
        state,
        P0,
        GameAction::PlayLand {
            object_id: land,
            card_id,
        },
    )
    .expect("P0 plays its land");
}

/// Resolves the stack through real passes, answering any other prompt with its first legal
/// action, until it is empty or the game ends.
fn drain_through_real_passes(state: &mut GameState, cap: usize) {
    for _ in 0..cap {
        if state.stack.is_empty() || matches!(state.waiting_for, WaitingFor::GameOver { .. }) {
            return;
        }
        let who = state.waiting_for.acting_player().expect("an acting player");
        let action = match &state.waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            _ => engine::ai_support::legal_actions_for_viewer(state, who)
                .0
                .into_iter()
                .next()
                .expect("a legal action"),
        };
        let actor = engine::game::turn_control::authorized_submitter_for_player(state, who);
        apply(state, actor, action).expect("the drain applies");
    }
    panic!("the stack did not drain within {cap} actions");
}

fn p0_casts(state: &GameState) -> usize {
    state
        .spells_cast_this_turn_by_player
        .get(&P0)
        .map_or(0, |spells| spells.len())
}

/// CR 732.2c: the take of 10 performs its ten Sprout Swarm casts at the accept, each making its
/// Saproling (Sprout Swarm: "Convoke / Buyback {3} / Create a 1/1 green Saproling creature
/// token."), and the window offer reports the casts it repeats.
#[test]
fn an_accepted_unbounded_take_delivers_its_count_at_the_accept() {
    use engine::analysis::resource::ResourceAxis;

    let mut state = offer_state();
    let WaitingFor::LoopShortcut {
        schema,
        certificate,
        ..
    } = &state.waiting_for
    else {
        unreachable!("offer_state asserts the offer")
    };
    assert_eq!(schema.iteration_count, IterationCount::Fixed(1000));
    assert_eq!(
        certificate.unbounded,
        vec![ResourceAxis::TokensCreated, ResourceAxis::Casts]
    );
    assert_eq!((p0_saproling_ids(&state).len(), p0_casts(&state)), (9, 6));
    drive_all_accept_n(&mut state, 10);
    assert_eq!((p0_saproling_ids(&state).len(), p0_casts(&state)), (19, 16));
    assert!(derive_views(&state, Some(P0)).unbounded_families.contains(
        &engine::game::derived_views::UnboundedFamilyView {
            player: P0,
            family: engine::game::derived_views::UnboundedFamily::Tokens,
        }
    ));
}

/// CR 702.40a: Grapeshot ("Grapeshot deals 1 damage to any target. / Storm") cast after the take
/// of 10 is copied for each of the 16 spells cast before it, so it and its copies take P1 from 40
/// to 23.
#[test]
fn grapeshot_in_the_window_counts_the_taken_casts() {
    let (mut state, ids) = window_with(&[("Mountain", Zone::Hand), ("Grapeshot", Zone::Hand)]);
    assert_eq!(state.players[1].life, 40);
    drive_all_accept_n(&mut state, 10);
    play_land(&mut state, ids[0]);
    let mut state = GameRunner::from_state(state)
        .cast(ids[1])
        .target_player(P1)
        .resolve()
        .state()
        .clone();
    drain_through_real_passes(&mut state, 200);
    assert_eq!(state.players[1].life, 23);
}

/// CR 702.108a: Monastery Swiftspear ("Haste / Prowess") gets +1/+1 for the recast and for each
/// of the take's ten casts.
#[test]
fn prowess_counts_every_taken_cast() {
    let (mut state, ids) = window_with(&[("Monastery Swiftspear", Zone::Battlefield)]);
    let swiftspear = ids[0];
    assert!(state.battlefield.contains(&swiftspear));
    assert_eq!(
        (
            state.objects[&swiftspear].power,
            state.objects[&swiftspear].toughness
        ),
        (Some(2), Some(3))
    );
    drive_all_accept_n(&mut state, 10);
    assert_eq!(
        (
            state.objects[&swiftspear].power,
            state.objects[&swiftspear].toughness
        ),
        (Some(12), Some(13))
    );
}

/// CR 732.2a + CR 500.5: after the take of 10, Fiery Cannonade ("Fiery Cannonade deals 2 damage to
/// each non-Pirate creature.") destroys P0's 19 Saprolings and Witherbloom, the Balancer (5/5)
/// survives. P0's Tokens badge stays while its pile has emptied, and the step end clears it.
#[test]
fn fiery_cannonade_in_the_window_destroys_the_taken_tokens() {
    use engine::game::derived_views::{UnboundedFamily, UnboundedFamilyView};

    let (mut state, ids) =
        window_with(&[("Mountain", Zone::Hand), ("Fiery Cannonade", Zone::Hand)]);
    drive_all_accept_n(&mut state, 10);
    assert_eq!(
        p0_saproling_ids(&state).len(),
        19,
        "reach: the take delivered"
    );
    let tokens = UnboundedFamilyView {
        player: P0,
        family: UnboundedFamily::Tokens,
    };
    assert!(derive_views(&state, Some(P0))
        .unbounded_families
        .contains(&tokens));
    play_land(&mut state, ids[0]);
    let mut state = GameRunner::from_state(state)
        .cast(ids[1])
        .resolve()
        .state()
        .clone();
    drain_through_real_passes(&mut state, 200);
    assert!(p0_saproling_ids(&state).is_empty());
    assert!(
        state
            .battlefield
            .iter()
            .any(|id| state.objects[id].name == "Witherbloom, the Balancer"),
        "Witherbloom survives"
    );
    let views = derive_views(&state, Some(P0));
    assert!(views.unbounded_pile.is_empty());
    assert!(views.unbounded_families.contains(&tokens));

    drive_priority_to_next_boundary(&mut state);
    assert!(p0_saproling_ids(&state).is_empty());
    assert!(derive_views(&state, Some(P0)).unbounded_families.is_empty());
}

/// The flood drain's release wall time; regenerate with `cargo test --profile server-release -p
/// phase-engine --features test-support --test integration -- --exact
/// combo_infinite_pile::cauldron_flood_after_the_take_drains_through_real_passes --nocapture`.
const FLOOD_DRAIN_RELEASE_SECS: f64 = 0.102;

/// CR 700.4 + CR 704.5a: after the take of 100, Fiery Cannonade ("Fiery Cannonade deals 2 damage
/// to each non-Pirate creature.") kills P0's 109 Saprolings, and Cauldron of Essence ("Whenever a
/// creature you control dies, each opponent loses 1 life and you gain 1 life.") triggers for
/// each. Through real passes the opponents fall from 40 to 0 and P0 rises to 80, and no frame of
/// the drain asks the mandatory-loop out.
#[test]
fn cauldron_flood_after_the_take_drains_through_real_passes() {
    let (mut state, ids) = window_with(&[
        ("Cauldron of Essence", Zone::Battlefield),
        ("Mountain", Zone::Hand),
        ("Fiery Cannonade", Zone::Hand),
    ]);
    drive_all_accept_n(&mut state, 100);
    assert_eq!(
        p0_saproling_ids(&state).len(),
        109,
        "reach: the take delivered"
    );
    play_land(&mut state, ids[1]);
    let mut runner = GameRunner::from_state(state);
    runner.cast(ids[2]).commit();
    let mut state = runner.state().clone();
    while state.stack.iter().any(|entry| entry.id == ids[2]) {
        let who = state.waiting_for.acting_player().expect("an acting player");
        apply(&mut state, who, GameAction::PassPriority).expect("the pass applies");
    }
    assert_eq!(
        state.stack.len(),
        109,
        "reach: a Cauldron trigger for each Saproling is on the stack"
    );
    engine::analysis::resource::reset_loop_detect_cost();
    let started = std::time::Instant::now();
    drain_through_real_passes(&mut state, 20_000);
    let drained = started.elapsed().as_secs_f64();
    println!("flood_drain_secs={drained:.3}");
    assert_eq!(
        engine::analysis::resource::loop_detect_cost().mandatory_calls,
        0
    );
    assert_eq!(state.waiting_for, WaitingFor::GameOver { winner: Some(P0) });
    assert_eq!(
        state.players.iter().map(|p| p.life).collect::<Vec<_>>(),
        vec![80, 0, 0, 0]
    );
    let scale = if cfg!(debug_assertions) { 5.2 } else { 1.0 };
    assert!(
        drained <= 10.0 * FLOOD_DRAIN_RELEASE_SECS * scale,
        "the drain took {drained:.3} s"
    );
}
