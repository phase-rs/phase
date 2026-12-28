//! Regression for issue #3882: Ixhel, Scion of Atraxa's corrupted end-step
//! trigger must exile from opponents with three or more poison counters.
//!
//! https://github.com/phase-rs/phase/issues/3882
//!
//! Ixhel is one of the "exile the top card(s) face down … You may look at and
//! play those cards for as long as they remain exiled" class (with Predators'
//! Hour, Thought-String Analyst, Expensive Taste, Mindleecher and Outrageous
//! Robbery). Its confirmed-misparse census row is released: the parse already
//! carries the look-and-play grant with its "any color" rider, and the tests
//! below witness every clause at runtime through the real end-step trigger.
//!
//! - CR 608.2f: "each opponent who has three or more poison counters exiles"
//!   is one instruction taken on several players, so "those cards" names the
//!   union of every qualifying seat's exiled card.
//! - CR 608.2c: the look-and-play instruction follows the exile in the order
//!   written and names its result.
//! - CR 406.3 + CR 406.3a: a face-down exiled card can be examined only when
//!   instructions allow it, and the ability that exiled it may allow it to be
//!   played from exile.
//! - CR 609.4b: "spend mana as though it were mana of any color" changes only
//!   how the cost may be paid.
//! - CR 611.2a: the grant lasts as long as it states ("for as long as they
//!   remain exiled"), so it survives Ixhel leaving the battlefield.
//! - CR 400.7: a cast card leaves exile as a new object, so the grant ends.

use engine::ai_support::legal_actions;
use engine::database::CardDatabase;
use engine::game::coverage::card_face_gaps;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{CardPlayMode, CastingPermission, Duration, ManaSpendPermission};
use engine::types::actions::GameAction;
use engine::types::confirmed_misparse::ConfirmedMisparses;
use engine::types::game_state::{CastPaymentMode, GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);
const IXHEL_KEY: &str = "ixhel, scion of atraxa";

const IXHEL_ORACLE: &str = "Flying, vigilance, toxic 2\n\
Corrupted — At the beginning of your end step, each opponent who has three or more poison counters exiles the top card of their library face down. \
You may look at and play those cards for as long as they remain exiled, and you may spend mana as though it were mana of any color to cast those spells.";

fn reach_active_players_end_step(runner: &mut GameRunner) {
    runner.advance_to_end_step();
    // One priority pass per seat per step: a four-seat table needs a larger
    // bound than the two-seat drive.
    for _ in 0..128 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: vec![],
                        bands: vec![],
                    })
                    .expect("empty attack declaration should succeed");
            }
            WaitingFor::Priority { .. } if runner.state().phase == Phase::End => return,
            WaitingFor::Priority { .. } => {
                runner
                    .pass_holding_team()
                    .expect("passing the holding seat should succeed");
            }
            WaitingFor::OrderTriggers { .. } => {
                runner
                    .act(GameAction::OrderTriggers { order: vec![0] })
                    .expect("ordering triggers should succeed");
            }
            _ if runner.state().phase == Phase::End => return,
            _ => runner.pass_both_players(),
        }
    }
}

#[test]
fn ixhel_exiles_from_opponent_with_three_poison_at_end_step() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let ixhel = scenario
        .add_creature_from_oracle(P0, "Ixhel, Scion of Atraxa", 2, 5, IXHEL_ORACLE)
        .id();
    scenario.add_card_to_library_top(P1, "Opponent Top Card");

    let mut runner = scenario.build();
    runner.state_mut().players[P1.0 as usize].poison_counters = 3;

    let library_before = runner.state().players[P1.0 as usize].library.len();
    reach_active_players_end_step(&mut runner);

    let trigger_count = runner
        .state()
        .stack
        .iter()
        .filter(|entry| {
            matches!(
                &entry.kind,
                StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == ixhel
            )
        })
        .count();
    assert_eq!(
        trigger_count, 1,
        "Ixhel must trigger at beginning of controller's end step when an opponent is corrupted; stack = {:?}",
        runner.state().stack
    );

    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().players[P1.0 as usize].library.len(),
        library_before - 1,
        "corrupted opponent's top library card must be exiled"
    );
    assert_eq!(
        runner.state().exile.len(),
        1,
        "exactly one card should be exiled face down"
    );
    let exiled = runner.state().exile[0];
    assert_eq!(
        runner.state().objects[&exiled].zone,
        Zone::Exile,
        "exiled card must leave the library"
    );
    assert!(
        runner.state().objects[&exiled].face_down,
        "Ixhel's exile must be face down"
    );
}

#[test]
fn ixhel_skips_opponent_below_poison_threshold() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let ixhel = scenario
        .add_creature_from_oracle(P0, "Ixhel, Scion of Atraxa", 2, 5, IXHEL_ORACLE)
        .id();
    scenario.add_card_to_library_top(P1, "Opponent Top Card");

    let mut runner = scenario.build();
    runner.state_mut().players[P1.0 as usize].poison_counters = 2;

    let library_before = runner.state().players[P1.0 as usize].library.len();
    reach_active_players_end_step(&mut runner);

    let trigger_count = runner
        .state()
        .stack
        .iter()
        .filter(|entry| {
            matches!(
                &entry.kind,
                StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == ixhel
            )
        })
        .count();
    assert_eq!(
        trigger_count, 1,
        "Ixhel's end-step trigger still fires; per-opponent poison filter applies during resolution"
    );

    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().players[P1.0 as usize].library.len(),
        library_before,
        "opponent with fewer than three poison counters must not lose a library card"
    );
    assert!(
        runner.state().exile.is_empty(),
        "no cards should be exiled when no opponent meets the corrupted threshold"
    );
}

/// A four-seat table after Ixhel's end-step trigger resolved: P1 (3 poison)
/// and P2 (5 poison) are corrupted, P3 (2 poison) is not.
struct CorruptedTable {
    runner: GameRunner,
    ixhel: ObjectId,
    p1_top: ObjectId,
    p1_second: ObjectId,
    p2_top: ObjectId,
    p3_top: ObjectId,
    own_top: ObjectId,
    swamps: [ObjectId; 2],
    /// A free "Destroy target creature." instant in P0's hand, so Ixhel can
    /// leave the battlefield through a game action.
    removal: ObjectId,
}

fn add_green_instant_to_library_top(
    scenario: &mut GameScenario,
    owner: PlayerId,
    name: &str,
) -> ObjectId {
    let mut card = scenario.add_spell_to_library_top(owner, name, true);
    card.with_mana_cost(ManaCost::Cost {
        shards: vec![ManaCostShard::Green],
        generic: 0,
    });
    card.id()
}

fn resolve_trigger_at_four_seat_table() -> CorruptedTable {
    let mut scenario = GameScenario::new_n_player(4, 3_882);
    scenario.at_phase(Phase::PreCombatMain);

    let ixhel = scenario
        .add_creature_from_oracle(P0, "Ixhel, Scion of Atraxa", 2, 5, IXHEL_ORACLE)
        .id();
    let p1_second = scenario.add_card_to_library_top(P1, "Corrupted Seat Second Card");
    let p1_top = add_green_instant_to_library_top(&mut scenario, P1, "First Corrupted Top");
    let p2_top = add_green_instant_to_library_top(&mut scenario, P2, "Second Corrupted Top");
    let p3_top = add_green_instant_to_library_top(&mut scenario, P3, "Healthy Seat Top");
    let own_top = scenario.add_card_to_library_top(P0, "Controller Own Top");
    let swamps = [
        scenario.add_basic_land(P0, ManaColor::Black),
        scenario.add_basic_land(P0, ManaColor::Black),
    ];
    // Murder's text at no cost, so the Swamps stay free for the exiled cards.
    let removal = {
        let mut card =
            scenario.add_spell_to_hand_from_oracle(P0, "Murder", true, "Destroy target creature.");
        card.with_mana_cost(ManaCost::Cost {
            shards: vec![],
            generic: 0,
        });
        card.id()
    };

    let mut runner = scenario.build();
    for (seat, poison) in [(P1, 3), (P2, 5), (P3, 2)] {
        runner.state_mut().players[seat.0 as usize].poison_counters = poison;
    }

    reach_active_players_end_step(&mut runner);
    let trigger_count = runner
        .state()
        .stack
        .iter()
        .filter(|entry| {
            matches!(
                &entry.kind,
                StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == ixhel
            )
        })
        .count();
    assert_eq!(
        trigger_count, 1,
        "reach guard: Ixhel triggers once at its controller's end step"
    );

    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the trigger resolved completely; waiting_for = {:?}",
        runner.state().waiting_for
    );

    CorruptedTable {
        runner,
        ixhel,
        p1_top,
        p1_second,
        p2_top,
        p3_top,
        own_top,
        swamps,
        removal,
    }
}

fn play_from_exile_grants(state: &GameState, card: ObjectId) -> Vec<&CastingPermission> {
    state.objects[&card]
        .casting_permissions
        .iter()
        .filter(|permission| matches!(permission, CastingPermission::PlayFromExile { .. }))
        .collect()
}

/// Exactly one Ixhel grant: to its controller, lasting while the card stays
/// exiled, for playing lands as well as casting spells, with the "any color"
/// payment rider.
fn assert_single_ixhel_grant(state: &GameState, card: ObjectId, ixhel: ObjectId) {
    let grants = play_from_exile_grants(state, card);
    assert_eq!(
        grants.len(),
        1,
        "exactly one play grant on {card:?}; got {grants:?}"
    );
    assert!(
        matches!(
            grants[0],
            CastingPermission::PlayFromExile {
                granted_to: P0,
                duration: Duration::Permanent,
                mode: CardPlayMode::Play,
                mana_spend_permission: Some(ManaSpendPermission::AnyColor),
                source_id: Some(source),
                ..
            } if *source == ixhel
        ),
        "the grant is Ixhel's controller's any-color play permission; got {:?}",
        grants[0]
    );
}

fn castable(state: &GameState, card: ObjectId) -> bool {
    legal_actions(state).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == card),
    )
}

fn viewer_sees_name(state: &GameState, viewer: PlayerId, card: ObjectId, name: &str) -> bool {
    filter_state_for_viewer(state, viewer).objects[&card].name == name
}

fn cast_and_resolve(runner: &mut GameRunner, card: ObjectId) {
    let card_id = runner.state().objects[&card].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: card,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the exiled card is cast with Swamps");
    for _ in 0..20 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("PassPriority accepted");
            }
            other => panic!("unexpected prompt while the exiled card resolves: {other:?}"),
        }
    }
    panic!("the cast card did not resolve");
}

/// CR 608.2f + CR 608.2c + CR 406.3: "those cards" is the union of every
/// corrupted opponent's exiled card. Each carries exactly one grant to Ixhel's
/// controller, both are castable, and only the grantee may look at them.
#[test]
fn corrupted_opponents_cards_are_one_union_playable_and_visible_only_to_the_controller() {
    let table = resolve_trigger_at_four_seat_table();
    let state = table.runner.state();

    assert_eq!(
        state.exile.len(),
        2,
        "both corrupted seats exiled one card each; exile = {:?}",
        state.exile
    );
    for card in [table.p1_top, table.p2_top] {
        assert_eq!(state.objects[&card].zone, Zone::Exile);
        assert!(state.objects[&card].face_down, "exiled face down");
        assert_single_ixhel_grant(state, card, table.ixhel);
    }
    for card in [table.p3_top, table.p1_second, table.own_top] {
        assert_eq!(
            state.objects[&card].zone,
            Zone::Library,
            "{card:?} was never exiled"
        );
        assert!(state.objects[&card].casting_permissions.is_empty());
    }

    assert!(
        !legal_actions(state).is_empty(),
        "reach guard: the controller has legal actions at end-step priority"
    );
    assert!(
        castable(state, table.p1_top),
        "P1's exiled card is playable"
    );
    assert!(
        castable(state, table.p2_top),
        "P2's exiled card is playable: the grant binds the union, not the last seat"
    );
    assert!(
        !castable(state, table.p3_top),
        "the healthy seat's card stays put"
    );
    assert!(
        !castable(state, table.p1_second),
        "P1's second card was never exiled"
    );

    for (card, name) in [
        (table.p1_top, "First Corrupted Top"),
        (table.p2_top, "Second Corrupted Top"),
    ] {
        assert!(
            viewer_sees_name(state, P0, card, name),
            "the grantee may look at {name}"
        );
        for viewer in [P1, P2, P3] {
            assert!(
                viewer_sees_name(state, viewer, card, "Hidden Card"),
                "{viewer:?} may not look at {name}"
            );
        }
    }
}

/// CR 609.4b: the {G} card is paid with one Swamp. CR 400.7: once cast it is a
/// new object outside exile, so the grant is gone; the other card keeps its own.
#[test]
fn exiled_card_is_cast_with_any_color_and_its_grant_ends_on_leaving_exile() {
    let mut table = resolve_trigger_at_four_seat_table();
    assert!(
        castable(table.runner.state(), table.p1_top),
        "reach guard: the cast is offered"
    );

    cast_and_resolve(&mut table.runner, table.p1_top);
    let state = table.runner.state();

    assert_eq!(
        state.objects[&table.p1_top].zone,
        Zone::Graveyard,
        "the instant resolved into its owner's graveyard"
    );
    assert_eq!(
        table
            .swamps
            .iter()
            .filter(|swamp| state.objects[swamp].tapped)
            .count(),
        1,
        "exactly one Swamp paid for {{G}}"
    );
    assert!(
        play_from_exile_grants(state, table.p1_top).is_empty(),
        "the grant ends when the card leaves exile"
    );
    assert_single_ixhel_grant(state, table.p2_top, table.ixhel);
}

/// CR 611.2a: the grant lasts "for as long as they remain exiled", not while
/// Ixhel stays on the battlefield (Ixhel ruling).
#[test]
fn grant_survives_ixhel_leaving_the_battlefield() {
    let mut table = resolve_trigger_at_four_seat_table();
    assert!(castable(table.runner.state(), table.p1_top));
    assert!(viewer_sees_name(
        table.runner.state(),
        P0,
        table.p1_top,
        "First Corrupted Top"
    ));

    // CR 701.8a: a resolved destroy effect moves Ixhel to its owner's
    // graveyard through the cast and resolve pipeline.
    table
        .runner
        .cast(table.removal)
        .target_objects(&[table.ixhel])
        .resolve();
    table.runner.advance_until_stack_empty();
    let state = table.runner.state();
    assert_eq!(
        state.objects[&table.ixhel].zone,
        Zone::Graveyard,
        "reach guard: Ixhel left the battlefield"
    );
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
        "reach guard: P0 holds priority after the removal resolved; got {:?}",
        state.waiting_for
    );

    assert_single_ixhel_grant(state, table.p1_top, table.ixhel);
    assert!(
        castable(state, table.p1_top),
        "the card stays playable after Ixhel leaves"
    );
    assert!(
        viewer_sees_name(state, P0, table.p1_top, "First Corrupted Top"),
        "the controller may still look at the card"
    );
}

/// The census row is released: Ixhel's committed fixture face reports no
/// coverage gap, and the census stamp alone would bring the gap back.
#[test]
fn ixhel_census_row_is_released_and_reports_no_gap() {
    assert_eq!(ConfirmedMisparses::committed().class_of(IXHEL_KEY), None);

    let fixture = CardDatabase::from_integration_fixture_cached().unwrap();
    let mut face = fixture.get_face_by_name(IXHEL_KEY).unwrap().clone();
    assert_eq!(face.metadata.confirmed_misparse, None);
    assert!(
        card_face_gaps(&face).is_empty(),
        "gaps: {:?}",
        card_face_gaps(&face)
    );

    let restored = ConfirmedMisparses::parse(&format!(
        "face = [{{ key = \"{IXHEL_KEY}\", class = \"missing_effect\", clauses = [\"You may look at and play those cards for as long as they remain exiled,\"] }}]"
    ))
    .unwrap();
    assert_eq!(restored.stamp_all([(IXHEL_KEY, &mut face)]).marked, 1);
    assert_eq!(card_face_gaps(&face), ["Misparse:missing_effect"]);
}
