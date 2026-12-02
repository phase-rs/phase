//! Regression: "Extract Power" (Marvel Super Heroes Commander) must exile the
//! top card of EACH player's library, not just the controller's.
//!
//! Oracle (verbatim, verified against MTGJSON `MSC`):
//!   "Look at the top card of each player's library, then exile those cards face
//!    down. You may play them without paying their mana costs for as long as they
//!    remain exiled."
//!
//! Bug: the look-then-exile idiom ("look at the top card of each player's
//! library, then exile those cards") dropped the per-player scope. The `Dig`
//! owner recognizer (`parse_dig_library_owner`) had no "each player's library"
//! arm, so the `Dig` inherited `TargetFilter::Controller`; when the "then exile
//! those cards" continuation back-patched the `Dig` into an `Effect::ExileTop`,
//! that `ExileTop { player: Controller }` carried no `player_scope`, so at
//! runtime only the controller's top card was exiled.
//!
//! Fix (parser only): `parse_dig_library_owner` now maps "of each player's
//! library" to `TargetFilter::ScopedPlayer` (mirroring the direct-exile path's
//! `parse_library_player_suffix`), and the `ExileLookedAtCard` materialization
//! seam calls the shared `lift_distributive_exile_top_scope`, rewriting the
//! materialized `ExileTop { ScopedPlayer }` to `ExileTop { Controller }` +
//! `player_scope: All` — the exact production-proven shape of Etali / Nashi /
//! Lidless Gaze, whose `player_scope: All` fan-out (`resolve_chain_body`
//! rebinds the acting controller per player) exiles every library's top card.
//!
//! CR 401.1: each player's deck becomes their own library (one library per
//! player).
//! CR 406.3: the cards are exiled face down.

use engine::ai_support::legal_actions;
use engine::game::casting::spell_objects_available_to_cast;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{Effect, PermissionGrantee, PlayerFilter, TargetFilter};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);
const P2: PlayerId = PlayerId(2);

/// Verbatim Oracle text (MTGJSON `MSC`).
const EXTRACT_POWER: &str = "Look at the top card of each player's library, then exile those cards \
     face down. You may play them without paying their mana costs for as long as they remain exiled.";

fn zone_of(runner: &GameRunner, id: ObjectId) -> Zone {
    runner
        .state()
        .objects
        .get(&id)
        .expect("object present")
        .zone
}

/// CR 401.1: Extract Power exiles the top card of EVERY player's library.
/// Three players, each library seeded with a distinct known top card and a
/// distinct second card. After resolution every player's TOP card is in exile
/// and every player's SECOND card is untouched in the library.
///
/// DISCRIMINATING ASSERTION: `zone_of(p1_top) == Exile` and
/// `zone_of(p2_top) == Exile`. Reverting either parser edit drops
/// `player_scope`, so the `ExileTop { player: Controller }` exiles only P0's top
/// card — P1's and P2's top cards stay in the library and both assertions fail.
/// The paired positive reach-guard `zone_of(p0_top) == Exile` proves the effect
/// resolved (not a vacuous no-op).
#[test]
fn extract_power_exiles_top_card_of_each_player() {
    let mut scenario = GameScenario::new_n_player(3, 7_431);
    scenario.at_phase(Phase::PreCombatMain);

    // Seed each library: add the "second" card first, then the "top" card, so
    // the top card ends up at library[0] and the second at library[1].
    let p0_second = scenario.add_card_to_library_top(P0, "P0 Second");
    let p0_top = scenario.add_card_to_library_top(P0, "P0 Top");
    let p1_second = scenario.add_card_to_library_top(P1, "P1 Second");
    let p1_top = scenario.add_card_to_library_top(P1, "P1 Top");
    let p2_second = scenario.add_card_to_library_top(P2, "P2 Second");
    let p2_top = scenario.add_card_to_library_top(P2, "P2 Top");

    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Extract Power", false, EXTRACT_POWER)
        .id();
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("casting Extract Power (no mana cost) must be accepted");
    runner.advance_until_stack_empty();

    // Positive reach-guard: the controller's top card IS exiled — the effect
    // resolved.
    assert_eq!(
        zone_of(&runner, p0_top),
        Zone::Exile,
        "the controller's top card must be exiled"
    );
    // Multi-authority discriminators: EVERY other player's top card is exiled
    // too. These flip to Library on revert (player_scope dropped).
    assert_eq!(
        zone_of(&runner, p1_top),
        Zone::Exile,
        "P1's top card must be exiled — each player's library, not just the controller's"
    );
    assert_eq!(
        zone_of(&runner, p2_top),
        Zone::Exile,
        "P2's top card must be exiled — each player's library, not just the controller's"
    );

    // Exactly the top card of each library leaves — the second card stays.
    assert_eq!(
        zone_of(&runner, p0_second),
        Zone::Library,
        "only the TOP card is exiled — P0's second card stays in the library"
    );
    assert_eq!(
        zone_of(&runner, p1_second),
        Zone::Library,
        "only the TOP card is exiled — P1's second card stays in the library"
    );
    assert_eq!(
        zone_of(&runner, p2_second),
        Zone::Library,
        "only the TOP card is exiled — P2's second card stays in the library"
    );

    // CR 406.3: the exiled cards are exiled face down.
    for top in [p0_top, p1_top, p2_top] {
        assert!(
            runner.state().objects[&top].face_down,
            "exiled cards must be face down (CR 406.3)"
        );
    }
}

/// T-E1: EACH player's exiled top card carries a free-play permission for P0
/// (CR 401.1: every seat has a library, including the caster; CR 118.9: the
/// "without paying" grant). All three Bears are offered to P0, cast free with
/// an empty pool, and consumed; P1/P2 are never offered (grantee binding).
/// Extract Power itself is the printed fixture face, cast paid ({5}{U},
/// CR 601.2h): deleting its ability from the fixture breaks the cast below.
///
/// Entry: CastSpell through the real cast pipeline. Boundary: Priority with
/// an empty stack after each granted cast resolves.
///
/// DISCRIMINATING ASSERTS: all three exiled face down (fan-out); all three
/// offered to P0; every cast succeeds with pool total 0 and lands on the
/// battlefield under P0 (a paid cast could not even be proposed); six
/// tapped Islands (the printed {5}{U} was really paid). Reach-guards: P0's
/// own cast-list contains each card (the same query that excludes P1/P2, so
/// those negatives are not vacuous).
#[test]
fn extract_power_all_player_exile_grants_p0_a_usable_cast_permission() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new_n_player(3, 7_433);
    scenario.at_phase(Phase::PreCombatMain);
    // Every seat's top card is a real nonzero-cost creature, so each free cast
    // below proves the grant (a zero-cost card would prove nothing). Each
    // library holds only its Bear, so bottom-vs-top placement is moot.
    let p0_bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    let p1_bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
    let p2_bears = scenario.add_real_card(P2, "Grizzly Bears", Zone::Library, db);
    // Six Islands pay the printed {5}{U} (CR 601.2h: "The player pays the
    // total cost").
    let islands: Vec<ObjectId> = (0..6)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
        .collect();
    let extract_power = scenario.add_real_card(P0, "Extract Power", Zone::Hand, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let card_id = runner.state().objects[&extract_power].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: extract_power,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Extract Power must be castable paid");
    runner.advance_until_stack_empty();
    ensure_p0_priority(&mut runner);

    // Paid proof: all six Islands tapped for the printed {5}{U}.
    assert_eq!(
        islands
            .iter()
            .filter(|island| runner.state().objects[island].tapped)
            .count(),
        6,
        "casting the printed Extract Power paid {{5}}{{U}}"
    );

    // All three tops exiled face down (CR 401.1 + CR 406.3): the fan-out.
    for bears in [p0_bears, p1_bears, p2_bears] {
        assert_eq!(
            zone_of(&runner, bears),
            Zone::Exile,
            "each player's top card is exiled"
        );
        assert!(
            runner.state().objects[&bears].face_down,
            "exiled face down (CR 406.3)"
        );
    }

    // Grantee binding: P0 is offered all three; P1/P2 are offered none. P0's
    // own list is the positive control for the same query.
    for bears in [p0_bears, p1_bears, p2_bears] {
        assert!(
            spell_objects_available_to_cast(runner.state(), P0).contains(&bears),
            "P0 must be offered {bears:?} (positive control)"
        );
        assert!(
            !spell_objects_available_to_cast(runner.state(), P1).contains(&bears),
            "P1 must never be offered P0's granted card"
        );
        assert!(
            !spell_objects_available_to_cast(runner.state(), P2).contains(&bears),
            "P2 must never be offered P0's granted card"
        );
        assert!(
            legal_actions(runner.state()).iter().any(|action| matches!(
                action,
                GameAction::CastSpell { object_id, .. } if *object_id == bears
            )),
            "P0 must be able to cast {bears:?} through Extract Power's tracked permission"
        );
    }

    // Each cast is free (CR 118.9): the pool stays empty throughout, each
    // Bear lands on the battlefield under P0, and nothing re-offers.
    assert_eq!(
        pool_total(&runner, P0),
        0,
        "no mana to spend: the casts must be free"
    );
    for bears in [p1_bears, p0_bears, p2_bears] {
        let card_id = runner.state().objects[&bears].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: bears,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("P0 must be able to cast the exiled Grizzly Bears for free");
        runner.advance_until_stack_empty();
        ensure_p0_priority(&mut runner);
        assert_eq!(zone_of(&runner, bears), Zone::Battlefield);
        assert_eq!(runner.state().objects[&bears].controller, P0);
        assert_eq!(pool_total(&runner, P0), 0, "still no mana spent");
        // No re-offer check here: battlefield creatures are never offered, so
        // it could not fail. Grant expiry is covered by the Klaw exile-exit
        // test instead.
    }
}

/// Hostile fixture — CR 609.3 (an effect does only as much as possible; moving
/// cards out of a library moves as many as possible): a player with an EMPTY
/// library contributes nothing and does not error. P2's library is left empty;
/// P0 and P1 each have a top card. Resolution completes cleanly and the two
/// non-empty libraries' top cards are exiled.
#[test]
fn extract_power_empty_library_resolves_without_error() {
    let mut scenario = GameScenario::new_n_player(3, 7_432);
    scenario.at_phase(Phase::PreCombatMain);

    let p0_top = scenario.add_card_to_library_top(P0, "P0 Top");
    let p1_top = scenario.add_card_to_library_top(P1, "P1 Top");
    // P2: library intentionally left empty.

    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Extract Power", false, EXTRACT_POWER)
        .id();
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("casting must be accepted even with an empty opponent library");
    runner.advance_until_stack_empty();

    assert_eq!(
        zone_of(&runner, p0_top),
        Zone::Exile,
        "the controller's top card is exiled"
    );
    assert_eq!(
        zone_of(&runner, p1_top),
        Zone::Exile,
        "the non-empty opponent's top card is exiled"
    );
    // P2's empty library is a no-op: the game did not panic and resolution
    // reached this assertion.
    assert!(
        runner
            .state()
            .players
            .iter()
            .find(|p| p.id == P2)
            .expect("P2 present")
            .library
            .is_empty(),
        "P2's library stays empty — nothing to exile, no error"
    );
}

/// Find the `ExileTop` ability in a parsed card.
fn find_exile_top(
    parsed: &engine::parser::oracle::ParsedAbilities,
) -> &engine::types::ability::AbilityDefinition {
    parsed
        .abilities
        .iter()
        .find(|a| matches!(&*a.effect, Effect::ExileTop { .. }))
        .expect("an ExileTop ability must be present")
}

/// SHAPE (parser structure). Extract Power's verbatim Oracle text must parse to
/// the each-player fan-out shape: the ability carries `player_scope: All`, its
/// primary effect is `ExileTop { player: Controller, face_down: true }`, and its
/// sub-ability is the `CastFromZone` play permission.
///
/// Positive reach-guard: zero `Effect::Unimplemented` anywhere in the parse (so
/// the `player_scope` assertion can't pass vacuously on a parse failure) and the
/// `CastFromZone` sub is present.
///
/// DISCRIMINATING ASSERTION: `player_scope == Some(PlayerFilter::All)`. Reverting
/// either parser edit leaves it `None`.
///
/// Sibling non-regression: Lidless Gaze reaches Extract Power via the DIRECT
/// "exile the top card of each player's library" path (`parse_library_player_suffix`),
/// which these edits do not touch — it must still parse to the identical
/// `ExileTop { Controller }` + `player_scope: All` shape.
#[test]
fn extract_power_ability_carries_all_player_scope() {
    let parsed = parse_oracle_text(
        EXTRACT_POWER,
        "Extract Power",
        &[],
        &["Sorcery".to_string()],
        &[],
    );
    let dbg = format!("{parsed:#?}");
    assert!(
        !dbg.contains("Unimplemented"),
        "Extract Power must parse with zero Unimplemented nodes; got:\n{dbg}"
    );

    let ability = find_exile_top(&parsed);
    assert_eq!(
        ability.player_scope,
        Some(PlayerFilter::All),
        "the each-player look-then-exile ability must carry player_scope: All;\n{dbg}"
    );
    match &*ability.effect {
        Effect::ExileTop {
            player, face_down, ..
        } => {
            assert_eq!(
                *player,
                TargetFilter::Controller,
                "the lifted ExileTop rebinds the acting player to Controller (re-scoped per fan-out iteration)"
            );
            assert!(
                *face_down,
                "Extract Power exiles the cards face down (CR 406.3)"
            );
        }
        other => panic!("expected ExileTop, got {other:?}"),
    }
    // CR 406.3: the look-then-exile fold chains a conceal on the just-published
    // exiled set (rebinding the erased Dig look) ahead of the "you may play
    // them ..." permission, so the cast tail can choose among the face-down
    // cards. The permission survives nested under the conceal.
    let sub = ability
        .sub_ability
        .as_deref()
        .expect("the conceal must attach as a sub-ability");
    assert!(
        matches!(
            &*sub.effect,
            Effect::HideawayConceal {
                target: TargetFilter::TrackedSet { .. },
                grantee: Some(PermissionGrantee::ObjectExiler),
            }
        ),
        "the immediate sub-ability must be the HideawayConceal look grant; got {:?}",
        sub.effect
    );
    let play = sub
        .sub_ability
        .as_deref()
        .expect("the play permission must attach under the conceal");
    assert!(
        matches!(&*play.effect, Effect::CastFromZone { .. }),
        "the nested sub-ability must be the CastFromZone play permission; got {:?}",
        play.effect
    );

    // Sibling non-regression: the untouched direct-exile path is unchanged.
    let lidless = parse_oracle_text(
        "Exile the top card of each player's library. Until the end of your next turn, you may \
         play those cards, and mana of any type can be spent to cast those spells.\nFlashback \
         {2}{B}{R} (You may cast this card from your graveyard for its flashback cost. Then exile it.)",
        "Lidless Gaze",
        &[],
        &["Sorcery".to_string()],
        &[],
    );
    let lidless_dbg = format!("{lidless:#?}");
    let lidless_exile = find_exile_top(&lidless);
    assert_eq!(
        lidless_exile.player_scope,
        Some(PlayerFilter::All),
        "the direct-exile sibling (Lidless Gaze) must still carry player_scope: All;\n{lidless_dbg}"
    );
    assert!(
        matches!(
            &*lidless_exile.effect,
            Effect::ExileTop {
                player: TargetFilter::Controller,
                ..
            }
        ),
        "the direct-exile sibling's ExileTop must remain player: Controller;\n{lidless_dbg}"
    );
}

// ===========================================================================
// Each-player runtime verification (T-E1 above; T-E2..T-E3 below)
// ===========================================================================

fn pool_total(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("player present")
        .mana_pool
        .total()
}

fn can_cast(runner: &GameRunner, id: ObjectId) -> bool {
    legal_actions(runner.state())
        .iter()
        .any(|action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == id))
}

fn can_play_land(runner: &GameRunner, id: ObjectId) -> bool {
    legal_actions(runner.state())
        .iter()
        .any(|action| matches!(action, GameAction::PlayLand { object_id, .. } if *object_id == id))
}

/// `legal_actions` is scoped to the priority holder — hand priority to P0. At
/// most two passes (3 seats) with an empty stack; the phase must not move.
fn ensure_p0_priority(runner: &mut GameRunner) {
    let phase = runner.state().phase;
    for _ in 0..2 {
        if matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0) {
            break;
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "expected a priority window, got {:?}",
            runner.state().waiting_for
        );
        assert!(runner.state().stack.is_empty());
        runner
            .act(GameAction::PassPriority)
            .expect("pass toward P0");
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "P0 must hold priority, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().phase,
        phase,
        "the handoff passes advance no step"
    );
}

/// Copied from `vulcan_mind_meld_exiler_plays.rs`: advance until `player` has
/// priority in their own precombat main phase on a later turn.
fn advance_to_main_of(runner: &mut GameRunner, player: PlayerId) {
    let start_turn = runner.state().turn_number;
    for _ in 0..2000 {
        let state = runner.state();
        if state.turn_number > start_turn
            && state.active_player == player
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { player: p } if p == player)
        {
            return;
        }
        let action = match &state.waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
                continue;
            }
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            other => panic!("unexpected prompt while passing turns: {other:?}"),
        };
        runner.act(action).expect("turn passes");
    }
    panic!("did not reach {player:?}'s next main phase");
}

/// T-E2: "play" authorizes the exiled land (CR 406.3a + CR 701.18b): P1's top card is a
/// land, Extract Power exiles it face down, and P0 plays it as their land
/// drop. (Scope across seats is proved by T-E1; this proves the land mode.)
/// Extract Power is the printed fixture face, cast paid ({5}{U}, CR 601.2h).
///
/// Entry: CastSpell through the real cast pipeline. Boundary: Priority with
/// an empty stack after the land is played.
///
/// DISCRIMINATING ASSERTS: battlefield + controller P0 + land drop consumed.
/// Reach-guards: exiled face down, PreCombatMain Priority, drop unused before.
#[test]
fn extract_power_play_permission_authorizes_the_exiled_land() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new_n_player(3, 7_434);
    scenario.at_phase(Phase::PreCombatMain);
    let land = scenario.add_land_to_library_top(P1, "P1 Top Land").id();
    // P0/P2 libraries intentionally empty: only P1 contributes a card.
    // Six Islands pay the printed {5}{U} (CR 601.2h).
    let islands: Vec<ObjectId> = (0..6)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
        .collect();
    let spell = scenario.add_real_card(P0, "Extract Power", Zone::Hand, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("casting Extract Power must be accepted");
    runner.advance_until_stack_empty();
    ensure_p0_priority(&mut runner);

    // Paid proof: all six Islands tapped for the printed {5}{U}.
    assert_eq!(
        islands
            .iter()
            .filter(|island| runner.state().objects[island].tapped)
            .count(),
        6,
        "casting the printed Extract Power paid {{5}}{{U}}"
    );

    // Guards: P1's top card exiled face down; main-phase Priority; drop unused.
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(zone_of(&runner, land), Zone::Exile);
    assert!(
        runner.state().objects[&land].face_down,
        "exiled face down (CR 406.3)"
    );
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().lands_played_this_turn,
        0,
        "the normal land drop is unused"
    );

    assert!(
        can_play_land(&runner, land),
        "CR 406.3a + CR 701.18b: 'play' authorizes the exiled land"
    );
    let card_id = runner.state().objects[&land].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id,
        })
        .expect("play the exiled land");
    assert_eq!(zone_of(&runner, land), Zone::Battlefield);
    assert_eq!(runner.state().objects[&land].controller, P0);
    assert_eq!(runner.state().lands_played_this_turn, 1);
}

/// T-E3: the free permission lingers into the next turn while the card stays
/// exiled (CR 611.2a) — remains-exiled, not an end-of-turn window.
/// Extract Power is the printed fixture face, cast paid ({5}{U}, CR 601.2h).
///
/// Entry: CastSpell, then turn advancement to P0's next main. Boundary:
/// Priority with an empty stack after the next-turn free cast resolves.
///
/// DISCRIMINATING ASSERTS: offered and cast free next turn (pool stays 0).
/// Reach-guards: turn advanced, still exiled face down, battlefield + P0.
#[test]
fn extract_power_free_permission_lingers_into_next_turn() {
    let Some(db) = shared_card_db() else {
        return;
    };

    let mut scenario = GameScenario::new_n_player(3, 7_435);
    scenario.at_phase(Phase::PreCombatMain);
    // Draw-step insurance for the turn pass (each seat draws once).
    scenario.add_card_to_library_top(P0, "P0 Filler 1");
    scenario.add_card_to_library_top(P0, "P0 Filler 2");
    scenario.add_card_to_library_top(P1, "P1 Filler 1");
    scenario.add_card_to_library_top(P1, "P1 Filler 2");
    scenario.add_card_to_library_top(P2, "P2 Filler 1");
    scenario.add_card_to_library_top(P2, "P2 Filler 2");
    // A real nonzero-cost creature for P1's top: the free cast proves the grant.
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
    // Six Islands pay the printed {5}{U} (CR 601.2h).
    let islands: Vec<ObjectId> = (0..6)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
        .collect();
    let extract_power = scenario.add_real_card(P0, "Extract Power", Zone::Hand, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // `add_real_card` appends to the library bottom while Extract Power reads
    // the top (`library[0]`), so re-seat the Bears on top — the same two
    // operations as the private `place_on_library_top` scenario helper.
    {
        let library = &mut runner
            .state_mut()
            .players
            .iter_mut()
            .find(|p| p.id == P1)
            .expect("P1 present")
            .library;
        library.retain(|&id| id != bears);
        library.insert(0, bears);
    }
    assert_eq!(
        runner
            .state()
            .players
            .iter()
            .find(|p| p.id == P1)
            .expect("P1 present")
            .library[0],
        bears,
        "setup: the Bears are P1's top card"
    );

    let start_turn = runner.state().turn_number;
    let card_id = runner.state().objects[&extract_power].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: extract_power,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Extract Power must be castable");
    runner.advance_until_stack_empty();

    // Paid proof: all six Islands tapped for the printed {5}{U}.
    assert_eq!(
        islands
            .iter()
            .filter(|island| runner.state().objects[island].tapped)
            .count(),
        6,
        "casting the printed Extract Power paid {{5}}{{U}}"
    );

    assert_eq!(
        zone_of(&runner, bears),
        Zone::Exile,
        "P1's top card (the Bears) is exiled"
    );
    assert!(runner.state().objects[&bears].face_down);

    advance_to_main_of(&mut runner, P0);
    assert!(runner.state().turn_number > start_turn, "a later turn");
    assert_eq!(
        zone_of(&runner, bears),
        Zone::Exile,
        "still exiled next turn"
    );

    // Still offered next turn, and still free (CR 118.9): no mana anywhere.
    assert!(
        can_cast(&runner, bears),
        "CR 611.2a: the lingering free grant is still live next turn"
    );
    assert_eq!(
        pool_total(&runner, P0),
        0,
        "no mana to spend: the cast must be free"
    );
    let card_id = runner.state().objects[&bears].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: bears,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast the exiled Bears for free next turn");
    runner.advance_until_stack_empty();
    assert_eq!(zone_of(&runner, bears), Zone::Battlefield);
    assert_eq!(runner.state().objects[&bears].controller, P0);
    assert_eq!(pool_total(&runner, P0), 0, "still no mana spent");
}
