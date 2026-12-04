//! #7968 — a per-seat projection carries deck-pool contents only while that player's own
//! between-games sideboarding prompt is live (CR 100.4). Outside that prompt every pool's
//! private registration lists are blanked for every viewer, including the viewer's own. The
//! bracket estimate computed from those lists stays with the pool's owner (CR 400.2).

use std::io::Read;
use std::sync::Arc;

use engine::game::bracket_estimate::CommanderBracketTier;
use engine::game::deck_loading::{
    create_attraction_deck_card, create_contraption_deck_card, DeckEntry,
};
use engine::game::derived_views::ClientGameStateRef;
use engine::game::interaction::{bind_interaction_authority, derive_viewer_interaction};
use engine::game::turn_control;
use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};
use engine::types::card::CardFace;
use engine::types::format::FormatConfig;
use engine::types::game_state::{GameState, PersistedGameState, PlayerDeckPool, WaitingFor};
use engine::types::interaction::{
    InteractionOpportunityResponse, InteractionPresentationSurface, InteractionResponseSpec,
    InteractionSessionId,
};
use engine::types::match_config::MatchScore;
use engine::types::player::PlayerId;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);
const P2: PlayerId = PlayerId(2);
const SEATS: u8 = 4;

/// Three names that isolate the three lists `sideboard_projection` consumes: one only in
/// `registered_main`, one only in `registered_sideboard`, one in `registered_main` and
/// `current_main` both.
const MAIN_ONLY: &str = "Main Only Card";
const SIDE_ONLY: &str = "Sideboard Only Card";
const IN_BOTH: &str = "Registered And Current Card";

fn load_dump() -> GameState {
    let mut json = String::new();
    flate2::read::GzDecoder::new(
        include_bytes!("../fixtures/dina_conqueror_4p.json.gz").as_slice(),
    )
    .read_to_string(&mut json)
    .expect("fixture .json.gz inflates to UTF-8 JSON");
    let mut envelope: serde_json::Value =
        serde_json::from_str(&json).expect("dump envelope parses as JSON");
    // Committed pre-onset capture; onset-independent test (see record_captured_onsets).
    engine::types::game_state::record_captured_onsets(&mut envelope);
    serde_json::from_value::<PersistedGameState>(envelope["gameState"].clone())
        .expect("gameState deserializes through the production decoder")
        .into_game_state()
        .expect("persisted snapshot satisfies the checked restore contract")
}

fn pool_of(pools: &[PlayerDeckPool], player: PlayerId) -> &PlayerDeckPool {
    pools
        .iter()
        .find(|pool| pool.player == player)
        .expect("every seat has a deck pool")
}

fn json_len(state: &GameState) -> usize {
    serde_json::to_string(state)
        .expect("a projected state serializes")
        .len()
}

fn blank_registration_lists(pool: &mut PlayerDeckPool) {
    pool.registered_main = Arc::new(Vec::new());
    pool.registered_sideboard = Arc::new(Vec::new());
    pool.current_main = Arc::new(Vec::new());
    pool.current_sideboard = Arc::new(Vec::new());
    pool.registered_companion = Arc::new(Vec::new());
    pool.current_companion = Arc::new(Vec::new());
    pool.registered_planar_deck = Arc::new(Vec::new());
    pool.registered_scheme_deck = Arc::new(Vec::new());
    pool.current_scheme_deck = Arc::new(Vec::new());
    pool.registered_attraction_deck = Arc::default();
    pool.registered_contraption_deck = Arc::default();
}

#[test]
fn projection_drops_every_deck_list() {
    let state = load_dump();
    let mut seats_exercised = 0;
    for seat in 0..SEATS {
        let viewer = PlayerId(seat);
        let source = pool_of(&state.deck_pools, viewer);
        // Reach guard: a fixture that lost its pools must fail here rather than
        // satisfy every emptiness assertion below vacuously.
        assert!(!source.registered_main.is_empty());
        assert!(!source.current_main.is_empty());
        assert!(!source.registered_commander.is_empty());

        let projected = filter_state_for_viewer(&state, viewer);
        assert_eq!(projected.deck_pools.len(), state.deck_pools.len());
        for pool in projected.deck_pools.iter() {
            assert!(pool.registered_main.is_empty());
            assert!(pool.registered_sideboard.is_empty());
            assert!(pool.current_main.is_empty());
            assert!(pool.current_sideboard.is_empty());
            assert!(pool.registered_companion.is_empty());
            assert!(pool.current_companion.is_empty());
            assert!(pool.registered_planar_deck.is_empty());
            assert!(pool.registered_scheme_deck.is_empty());
            assert!(pool.current_scheme_deck.is_empty());
            // The blanking list is the private registration lists above and nothing else.
            // A commander is public information — CR 903.6 puts it face up in the command
            // zone at the start of the game — so its two lists sit outside that list
            // deliberately, as does the Oathbreaker signature-spell pair that mirrors them.
            // An over-broad blanking is red here.
            assert!(!pool.registered_commander.is_empty());
            assert!(!pool.current_commander.is_empty());
        }
        seats_exercised += 1;
    }
    assert_eq!(seats_exercised, SEATS);
}

#[test]
fn projection_sheds_the_viewers_own_pool_payload() {
    let state = load_dump();
    let mut seats_exercised = 0;
    for seat in 0..SEATS {
        let viewer = PlayerId(seat);
        let projected = filter_state_for_viewer(&state, viewer);

        // What the projection sent before this change: the same frame with the
        // viewer's own pool restored verbatim.
        let mut base_like = projected.clone();
        let own = pool_of(&state.deck_pools, viewer).clone();
        *base_like
            .deck_pools
            .iter_mut()
            .find(|pool| pool.player == viewer)
            .expect("the viewer has a pool") = own;

        let mut without_own_pool = base_like.clone();
        blank_registration_lists(
            without_own_pool
                .deck_pools
                .iter_mut()
                .find(|pool| pool.player == viewer)
                .expect("the viewer has a pool"),
        );

        let payload = json_len(&base_like) - json_len(&without_own_pool);
        let shed = json_len(&base_like) - json_len(&projected);
        assert!(
            payload > 0,
            "the fixture carries an own-pool payload to shed"
        );
        // `blank_registration_lists` clears exactly the private lists the production loop
        // clears, so `without_own_pool` is the projection: the whole payload goes, not
        // some fraction of it.
        assert_eq!(
            shed, payload,
            "seat {seat} still ships part of its own deck lists: shed {shed} of {payload}"
        );
        seats_exercised += 1;
    }
    assert_eq!(seats_exercised, SEATS);
}

fn entry(name: &str, count: u32) -> DeckEntry {
    DeckEntry {
        card: CardFace {
            name: name.to_string(),
            ..Default::default()
        },
        count,
    }
}

/// A four-seat state whose live prompt is `sideboarding`'s sideboarding step. Built rather
/// than loaded: every committed dump sits at `Priority` with an empty `registered_sideboard`,
/// so a dump-driven carve-out leg would be red at base and at tip alike.
fn sideboarding_state(sideboarding: PlayerId) -> GameState {
    let mut state = GameState::new(FormatConfig::standard(), SEATS, 7);
    state.deck_pools = (0..SEATS)
        .map(|seat| PlayerDeckPool {
            player: PlayerId(seat),
            registered_main: Arc::new(vec![entry(MAIN_ONLY, 4), entry(IN_BOTH, 2)]),
            registered_sideboard: Arc::new(vec![entry(SIDE_ONLY, 3)]),
            current_main: Arc::new(vec![entry(IN_BOTH, 2)]),
            current_sideboard: Arc::new(vec![entry(MAIN_ONLY, 4), entry(SIDE_ONLY, 3)]),
            ..Default::default()
        })
        .collect();
    state.waiting_for = WaitingFor::BetweenGamesSideboard {
        player: sideboarding,
        game_number: 2,
        score: MatchScore::default(),
        min_main_deck_size: 0,
        max_sideboard_size: Some(15),
    };
    bind_interaction_authority(
        &mut state,
        InteractionSessionId("deck-pool-projection".to_string()),
    )
    .expect("interaction authority binds");
    state
}

/// `(max, total)` of a candidate's `Amount` surface, keyed by the card name its `Value`
/// surface carries. `max` is that name's `registered_main + registered_sideboard`;
/// `total` is its `current_main` count.
fn candidate_amount(
    candidates: &[engine::types::interaction::InteractionChoice],
    name: &str,
) -> (u32, Option<u32>) {
    let choice = candidates
        .iter()
        .find(|choice| {
            choice.surfaces.iter().any(|surface| {
                matches!(surface, InteractionPresentationSurface::Value { value, .. } if value == name)
            })
        })
        .unwrap_or_else(|| panic!("the prompt publishes {name} among its candidates"));
    choice
        .surfaces
        .iter()
        .find_map(|surface| match surface {
            InteractionPresentationSurface::Amount { max, total, .. } => Some((*max, *total)),
            _ => None,
        })
        .expect("every sideboard candidate carries an Amount surface")
}

#[test]
fn sideboard_prompt_keeps_only_its_own_pool() {
    let state = sideboarding_state(P1);

    let for_owner = filter_state_for_viewer(&state, P1);
    let own = pool_of(&for_owner.deck_pools, P1);
    assert!(!own.registered_main.is_empty());
    assert!(!own.registered_sideboard.is_empty());
    assert!(!own.current_main.is_empty());
    for seat in [0u8, 2, 3] {
        let other = pool_of(&for_owner.deck_pools, PlayerId(seat));
        assert!(other.registered_main.is_empty());
        assert!(other.registered_sideboard.is_empty());
        assert!(other.current_main.is_empty());
    }

    // A non-owner's projection of the same state blanks all four pools, including the
    // sideboarding player's — the leak a `waiting_for.is_sideboard()` gate would ship.
    let for_other = filter_state_for_viewer(&state, P0);
    for seat in 0..SEATS {
        let pool = pool_of(&for_other.deck_pools, PlayerId(seat));
        assert!(pool.registered_main.is_empty());
        assert!(pool.registered_sideboard.is_empty());
        assert!(pool.current_main.is_empty());
    }

    let owner_view = derive_viewer_interaction(&state, &for_owner, P1);
    assert!(owner_view.can_submit);
    let [opportunity] = owner_view.opportunities.as_slice() else {
        panic!("the sideboarding player has exactly one opportunity");
    };
    let InteractionOpportunityResponse::Schema { spec, candidates } = &opportunity.response else {
        panic!("the sideboard prompt publishes a schema response");
    };
    let InteractionResponseSpec::DeckPartition { max_main_total, .. } = spec else {
        panic!("the sideboard prompt publishes a deck partition");
    };
    assert!(*max_main_total > 0);
    // The three lists, one assertion each: `registered_main` and `registered_sideboard`
    // reach `max`, `current_main` reaches `total`.
    assert_eq!(candidate_amount(candidates, MAIN_ONLY).0, 4);
    assert_eq!(candidate_amount(candidates, SIDE_ONLY).0, 3);
    assert_eq!(candidate_amount(candidates, IN_BOTH).1, Some(2));

    let other_view = derive_viewer_interaction(&state, &for_other, P0);
    assert!(!other_view.can_submit);
    assert!(other_view.opportunities.is_empty());
}

#[test]
fn supplementary_registration_visibility_on_the_client_wire() {
    let mut state = sideboarding_state(P0);
    let fixtures = [
        (
            "Balloon Stand",
            "Arms Depot",
            "Playable Delusionary Hydra",
            "Notorious Sliver War",
        ),
        (
            "Clown Extruder",
            "Auto-Key",
            "Sassy Gremlin Blood",
            "Giant Mana Cake",
        ),
    ];
    for (seat, (attraction, contraption, chosen, reserve)) in fixtures.iter().copied().enumerate() {
        let owner = PlayerId(seat as u8);
        let attraction = entry(attraction, 1);
        let contraption = entry(contraption, 1);
        create_attraction_deck_card(&mut state, &attraction.card, owner);
        create_contraption_deck_card(&mut state, &contraption.card, owner);
        let pool = &mut state.deck_pools[seat];
        pool.registered_attraction_deck = Arc::new(vec![attraction]);
        pool.registered_contraption_deck = Arc::new(vec![contraption]);
        pool.registered_sticker_sheets = Some(Arc::new(vec![chosen.into(), reserve.into()]));
        state.players[seat].sticker_sheets = vec![chosen.into()];
    }
    state.active_player = P0;
    state.turn_decision_controller = Some(P1);
    assert_eq!(
        turn_control::authorized_submitter_for_player(&state, P0),
        P1
    );
    let prompt = state.waiting_for.clone();
    for (rules, limited) in [
        (FormatConfig::freeform(), false),
        (FormatConfig::limited(), true),
        (FormatConfig::commander_draft(), true),
    ] {
        state.format_config = rules;
        for sideboarding in [false, true] {
            state.waiting_for = if sideboarding {
                prompt.clone()
            } else {
                WaitingFor::Priority { player: P0 }
            };
            for viewer in [Some(P0), Some(P1), None, Some(PlayerId(u8::MAX))] {
                let wire = serde_json::to_value(ClientGameStateRef::wrap(&state, viewer)).unwrap();
                let encoded = wire.to_string();
                for (seat, (attraction, contraption, chosen, reserve)) in
                    fixtures.iter().copied().enumerate()
                {
                    let has_private_pool = sideboarding && viewer == Some(P0) && seat == 0;
                    let pool = &wire["state"]["deck_pools"][seat];
                    for (field, name) in [
                        ("registered_attraction_deck", attraction),
                        ("registered_contraption_deck", contraption),
                    ] {
                        assert_eq!(
                            encoded.contains(name),
                            has_private_pool,
                            "{viewer:?} {name}"
                        );
                        if has_private_pool {
                            assert_eq!(pool[field][0]["card"]["name"], name);
                        } else {
                            assert_eq!(pool[field], serde_json::json!([]));
                        }
                        assert!(!wire["state"]["objects"].to_string().contains(name));
                    }
                    assert_eq!(
                        wire["state"]["players"][seat]["sticker_sheets"],
                        serde_json::json!([chosen])
                    );
                    if !limited || has_private_pool {
                        assert_eq!(
                            pool["registered_sticker_sheets"],
                            serde_json::json!([chosen, reserve])
                        );
                    } else {
                        assert!(pool.get("registered_sticker_sheets").is_none());
                        assert!(!encoded.contains(reserve));
                    }
                }
            }
        }
    }
    for (seat, (attraction, contraption, _, reserve)) in fixtures.iter().copied().enumerate() {
        let pool = &state.deck_pools[seat];
        assert_eq!(pool.registered_attraction_deck[0].card.name, attraction);
        assert_eq!(pool.registered_contraption_deck[0].card.name, contraption);
        assert_eq!(pool.registered_sticker_sheets.as_ref().unwrap()[1], reserve);
    }
}

/// Whether `viewer`'s projection still carries `owner`'s registration lists.
fn keeps_pool_of(state: &GameState, viewer: PlayerId, owner: PlayerId) -> bool {
    !pool_of(&filter_state_for_viewer(state, viewer).deck_pools, owner)
        .registered_main
        .is_empty()
}

/// The one arm a `can_view_private_for_player` gate would add over owner-equality: the
/// prompt's pool following `turn_control::authorized_submitter_for_player` to whoever
/// controls the sideboarding seat's turn, which is the only way another seat's registered
/// 75 reaches a viewer's wire. CR 723.5b bars a controlling player from making choices the
/// tournament rules call for, and sideboarding between games is one, so the pool stops at
/// its owner and the controller never receives it.
#[test]
fn turn_controller_of_the_sideboarding_seat_is_denied_that_pool() {
    let mut state = sideboarding_state(P0);
    state.active_player = P0;
    state.turn_decision_controller = Some(P1);
    // Reach guard: owner-equality satisfies the loop below whether or not turn control is
    // live, so the delegation itself has to be pinned. If the latch this fixture sets is
    // ever tightened away, this fails rather than leaving the delegated arm unreached with
    // the test still green.
    assert_eq!(
        turn_control::authorized_submitter_for_player(&state, P0),
        P1,
        "the fixture must actually delegate P0's submissions to P1"
    );

    for seat in 0..SEATS {
        let viewer = PlayerId(seat);
        assert_eq!(
            keeps_pool_of(&state, viewer, P0),
            viewer == P0,
            "P0 sideboards under P1's turn control: only P0 keeps P0's pool — the \
             controller has no sideboarding role to serve — so seat {seat} is on the \
             wrong side of it"
        );
        // Turn control over the sideboarding seat is not a key to anyone else's pool —
        // including the controller's own, which is not the seat being prompted.
        for other in [P1, P2, PlayerId(3)] {
            assert!(
                !keeps_pool_of(&state, viewer, other),
                "seat {seat} received {other:?}'s pool, which no prompt is live for"
            );
        }
    }

    // Sibling state: turn control still live, now over a seat that is not the one being
    // prompted. Same verdict, and the pair of guards is what separates this state from the
    // one above rather than repeating it.
    state.active_player = P2;
    assert_eq!(
        turn_control::authorized_submitter_for_player(&state, P2),
        P1,
        "turn control is still live, over P2"
    );
    assert_eq!(
        turn_control::authorized_submitter_for_player(&state, P0),
        P0,
        "and it no longer reaches P0, the seat being prompted"
    );
    for seat in 0..SEATS {
        let viewer = PlayerId(seat);
        assert_eq!(
            keeps_pool_of(&state, viewer, P0),
            viewer == P0,
            "only P0 keeps P0's pool while P0 is the seat being prompted — not seat {seat}"
        );
    }
}

/// A distinct estimate per seat, so a projection that hands one seat's estimate to another
/// fails as surely as one that leaks it.
const ESTIMATES: [CommanderBracketTier; SEATS as usize] = [
    CommanderBracketTier::Exhibition,
    CommanderBracketTier::Core,
    CommanderBracketTier::Upgraded,
    CommanderBracketTier::Optimized,
];

fn dump_with_estimates() -> GameState {
    let mut state = load_dump();
    for pool in state.deck_pools.iter_mut() {
        pool.estimated_bracket_tier = Some(ESTIMATES[pool.player.0 as usize]);
    }
    // Reach guard: the declared tier must be present for the "declarations stay public"
    // assertions below to compare anything.
    assert!(state
        .deck_pools
        .iter()
        .all(|pool| pool.bracket_tier.is_some()));
    state
}

/// The estimate is computed from the seat's complete submitted deck, so it reveals hidden
/// cards (CR 400.2): each seat's projection keeps its own estimate and no one else's, and an
/// unseated viewer receives none. The declared tier is the owner's public statement and
/// reaches every viewer unchanged.
#[test]
fn bracket_estimate_reaches_only_its_owner() {
    let state = dump_with_estimates();

    let mut seats_exercised = 0;
    for seat in 0..SEATS {
        let viewer = PlayerId(seat);
        let projected = filter_state_for_viewer(&state, viewer);
        assert_eq!(projected.deck_pools.len(), state.deck_pools.len());
        for pool in projected.deck_pools.iter() {
            let expected = (pool.player == viewer).then_some(ESTIMATES[pool.player.0 as usize]);
            assert_eq!(
                pool.estimated_bracket_tier, expected,
                "seat {seat}'s projection of {:?}'s estimate",
                pool.player
            );
            assert_eq!(
                pool.bracket_tier,
                pool_of(&state.deck_pools, pool.player).bracket_tier
            );
        }
        seats_exercised += 1;
    }
    assert_eq!(seats_exercised, SEATS);

    let unseated = filter_state_for_unseated_viewer(&state);
    assert_eq!(unseated.deck_pools.len(), state.deck_pools.len());
    for pool in unseated.deck_pools.iter() {
        assert_eq!(pool.estimated_bracket_tier, None);
        assert_eq!(
            pool.bracket_tier,
            pool_of(&state.deck_pools, pool.player).bracket_tier
        );
    }

    // The unfiltered state the AI session and saved games read keeps every estimate.
    for pool in state.deck_pools.iter() {
        assert_eq!(
            pool.estimated_bracket_tier,
            Some(ESTIMATES[pool.player.0 as usize])
        );
    }
}

/// Controlling another seat's turn lets a player act for it, not learn its deck: the
/// estimate gate is the pool's owner, like the registration lists above, so the controller
/// still receives none of the controlled seat's estimate.
#[test]
fn turn_controller_does_not_receive_the_controlled_seats_estimate() {
    let mut state = dump_with_estimates();
    state.active_player = P0;
    state.turn_decision_controller = Some(P1);
    // Reach guard: owner-equality would pass whether or not turn control is live, so the
    // delegation itself has to be pinned.
    assert_eq!(
        turn_control::authorized_submitter_for_player(&state, P0),
        P1,
        "the fixture must actually delegate P0's submissions to P1"
    );

    let projected = filter_state_for_viewer(&state, P1);
    assert_eq!(
        pool_of(&projected.deck_pools, P0).estimated_bracket_tier,
        None
    );
    assert_eq!(
        pool_of(&projected.deck_pools, P1).estimated_bracket_tier,
        Some(ESTIMATES[1])
    );
}
