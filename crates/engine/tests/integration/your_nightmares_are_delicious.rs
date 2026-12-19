//! Your Nightmares Are Delicious: discard-down-to-five, then draw on few discards.
//!
//! Oracle: "When you set this scheme in motion, each opponent who has more
//! than five cards in hand discards cards equal to the difference. Then if
//! fewer than three cards were discarded this way, you draw three cards."
//!
//! CR 701.32a + CR 904.9: the set-in-motion trigger runs the discard-down.
//! CR 402.1 + CR 608.2c + CR 107.1: each over-five opponent discards
//! `Difference(HandSize, 5)`; the scope is strict GT, so exactly five
//! discards nothing. CR 608.2c + CR 701.9a: the tail gates on the published
//! discard count (`TrackedSetSize LT 3`) — zero discards still draws.
//!
//! Revert-to-red: drop the head idiom — the document gaps (scheme_face
//! asserts). Drop the tail gate — leg B draws (no-draw assertion fails).
//! Scope with GE 5 instead of GT — leg C prompts (prompt-count fails).

use engine::database::synthesis::synthesize_archenemy;
use engine::game::deck_loading::create_scheme_deck_card;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::parser::parse_oracle_text;
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::card_type::CoreType;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const YOUR_NIGHTMARES_ARE_DELICIOUS: &str = "When you set this scheme in motion, each opponent who has more than five cards in hand discards cards equal to the difference. Then if fewer than three cards were discarded this way, you draw three cards.";

const OCCULT_EPIPHANY_ORACLE: &str = "Draw X cards, then discard X cards. Create a 1/1 white Spirit creature token with flying for each card type among cards discarded this way.";

fn scheme_face(name: &str, oracle: &str) -> CardFace {
    let parsed = parse_oracle_text(oracle, name, &[], &["Scheme".to_string()], &[]);
    assert!(
        !format!("{parsed:?}").contains("Unimplemented"),
        "{name}: document is gapped"
    );
    let mut face = CardFace {
        name: name.to_string(),
        triggers: parsed.triggers,
        static_abilities: parsed.statics,
        ..Default::default()
    };
    face.card_type.core_types.push(CoreType::Scheme);
    synthesize_archenemy(&mut face);
    let gaps = engine::game::coverage::card_face_gaps(&face);
    assert!(gaps.is_empty(), "{name}: gaps: {gaps:?}");
    face
}

/// Drive to `target`, declaring no attackers/blockers through combat and
/// passing priority. Panics on any other prompt.
fn drive_to_phase(runner: &mut GameRunner, target: Phase) {
    for _ in 0..64 {
        runner.advance_to_phase(target);
        if runner.state().phase == target {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("declare no attackers");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("declare no blockers");
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            other => panic!("unexpected prompt driving to {target:?}: {other:?}"),
        }
    }
    panic!("never reached {target:?}");
}

fn hand_size(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .objects
        .values()
        .filter(|obj| obj.zone == Zone::Hand && obj.owner == player)
        .count()
}

/// Fire the scheme with `p1_hand` cards in the opponent's hand. Returns
/// (cards P0 drew off the tail, P1's hand afterwards, discard prompts seen).
fn run_nightmares(p1_hand: usize) -> (usize, usize, usize) {
    let mut format = FormatConfig::archenemy();
    format.archenemy_player = Some(P0);
    let mut scenario = GameScenario::new_with_format(format, 2, 42);
    scenario.at_phase(Phase::Draw);
    for i in 0..10 {
        scenario.add_card_to_library_top(P0, &format!("P0 Library {i}"));
        scenario.add_card_to_library_top(P1, &format!("P1 Library {i}"));
    }
    for i in 0..p1_hand {
        scenario.add_card_to_hand(P1, &format!("P1 Hand {i}"));
    }
    let mut runner = scenario.build();

    let face = scheme_face(
        "Your Nightmares Are Delicious",
        YOUR_NIGHTMARES_ARE_DELICIOUS,
    );
    let scheme = create_scheme_deck_card(runner.state_mut(), &face, P0);
    runner.state_mut().archenemy = Some(P0);
    runner.state_mut().active_player = P0;

    drive_to_phase(&mut runner, Phase::PreCombatMain);
    assert!(
        runner.state().command_zone.contains(&scheme) && !runner.state().objects[&scheme].face_down,
        "reach guard: turn 1 must set the scheme in motion"
    );
    let p0_before = hand_size(&runner, P0);

    let mut discard_prompts = 0;
    for _ in 0..64 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::DiscardChoice {
                player,
                cards,
                count,
                ..
            } => {
                assert_eq!(player, P1, "only the opponent discards down");
                discard_prompts += 1;
                runner
                    .act(GameAction::SelectCards {
                        cards: cards.into_iter().take(count).collect(),
                    })
                    .expect("discard-down choice");
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt resolving the scheme: {other:?}"),
        }
    }
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the chain must resolve back to priority with an empty stack"
    );
    (
        hand_size(&runner, P0) - p0_before,
        hand_size(&runner, P1),
        discard_prompts,
    )
}

#[test]
fn your_nightmares_are_delicious_draws_when_few_discarded() {
    // Six cards: discard one (< 3 total) → draw three.
    let (drawn, p1_hand, prompts) = run_nightmares(6);
    assert_eq!(prompts, 1, "the over-five opponent must discard once");
    assert_eq!(p1_hand, 5, "the opponent must discard down to five");
    assert_eq!(drawn, 3, "fewer than three discarded must draw three");
}

#[test]
fn your_nightmares_are_delicious_skips_draw_when_enough_discarded() {
    // Eight cards: discard three (not fewer than three) → no draw.
    let (drawn, p1_hand, prompts) = run_nightmares(8);
    assert_eq!(prompts, 1, "the over-five opponent must discard once");
    assert_eq!(p1_hand, 5, "the opponent must discard down to five");
    assert_eq!(drawn, 0, "three discarded must not draw");
}

#[test]
fn your_nightmares_are_delicious_draws_when_nobody_discards() {
    // Exactly five: the strict-GT scope excludes the opponent (no prompt),
    // zero discarded is fewer than three → draw three.
    let (drawn, p1_hand, prompts) = run_nightmares(5);
    assert_eq!(prompts, 0, "exactly five must not prompt");
    assert_eq!(p1_hand, 5, "the at-five hand must be untouched");
    assert_eq!(drawn, 3, "zero discarded must draw three");
}

/// CR 608.2c + CR 101.4 + CR 608.2e + CR 701.9a: zero discards after a prior
/// tracked-set publication. P1 is at exactly five cards when the pending
/// set-in-motion trigger resolves, so no opponent qualifies and zero cards are
/// discarded this way. Occult Epiphany cast in response for X=3 and discarded
/// through a `DiscardChoice` published a three-member tracked set; the clause
/// must publish its own empty tracked set so `TrackedSetSize < 3` draws three
/// instead of reading the stale prior size 3. A dropped-gate collector route
/// skips that clause publication and draws zero (hand 1 / library 6).
#[test]
fn your_nightmares_are_delicious_zero_discard_after_prior_tracked_set_publication_draws_three() {
    let mut format = FormatConfig::archenemy();
    format.archenemy_player = Some(P0);
    let mut scenario = GameScenario::new_with_format(format, 2, 42);
    scenario.at_phase(Phase::Draw);
    for i in 0..10 {
        scenario.add_card_to_library_top(P0, &format!("P0 Library {i}"));
        scenario.add_card_to_library_top(P1, &format!("P1 Library {i}"));
    }
    for i in 0..5 {
        scenario.add_card_to_hand(P1, &format!("P1 Hand {i}"));
    }
    let epiphany = scenario
        .add_spell_to_hand_from_oracle(P0, "Occult Epiphany", true, OCCULT_EPIPHANY_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::Blue],
            generic: 0,
        })
        .id();
    let mut runner = scenario.build();

    let face = scheme_face(
        "Your Nightmares Are Delicious",
        YOUR_NIGHTMARES_ARE_DELICIOUS,
    );
    let scheme = create_scheme_deck_card(runner.state_mut(), &face, P0);
    runner.state_mut().archenemy = Some(P0);
    runner.state_mut().active_player = P0;

    drive_to_phase(&mut runner, Phase::PreCombatMain);
    assert!(
        runner.state().command_zone.contains(&scheme) && !runner.state().objects[&scheme].face_down,
        "reach guard: turn 1 must set the scheme in motion"
    );
    assert!(
        !runner.state().stack.is_empty(),
        "reach guard: the scheme's set-in-motion trigger is pending on the stack"
    );
    assert_eq!(
        hand_size(&runner, P0),
        2,
        "P0's hand is Occult Epiphany plus the draw-step card"
    );
    let p0_hand_before_cast: Vec<ObjectId> = runner.state().players[P0.0 as usize]
        .hand
        .iter()
        .copied()
        .collect();
    assert!(
        p0_hand_before_cast.contains(&epiphany),
        "reach guard: Occult Epiphany is in P0's hand"
    );
    let draw_step_card = p0_hand_before_cast
        .iter()
        .copied()
        .find(|card| *card != epiphany)
        .expect("P0's second hand card is the draw-step card");
    let p0_library_before = runner.state().players[P0.0 as usize].library.len();
    assert_eq!(p0_library_before, 9, "one card was drawn for the turn");
    let lib: Vec<ObjectId> = runner.state().players[P0.0 as usize]
        .library
        .iter()
        .copied()
        .collect();
    assert_eq!(lib.len(), 9);
    let epiphany_draws = lib[0..3].to_vec();
    let scheme_draws = lib[3..6].to_vec();
    let p1_hand_before: Vec<ObjectId> = runner.state().players[P1.0 as usize]
        .hand
        .iter()
        .copied()
        .collect();
    assert_eq!(
        p1_hand_before.len(),
        5,
        "P1 starts the trigger at five cards"
    );
    let p1_library_before: Vec<ObjectId> = runner.state().players[P1.0 as usize]
        .library
        .iter()
        .copied()
        .collect();
    assert_eq!(p1_library_before.len(), 10);

    // Pre-seeded mana drains during the draw-step transition, so add the X=3
    // cast cost (1 Blue + 3 Colorless) after the drive while the trigger waits.
    for kind in [
        ManaType::Blue,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
    ] {
        let _ = runner
            .state_mut()
            .add_mana_to_pool(P0, ManaUnit::new(kind, ObjectId(0), false, vec![]));
    }

    runner
        .cast(epiphany)
        .x(3)
        .discard(&epiphany_draws)
        .resolve();
    for _ in 0..64 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority must succeed");
            }
            WaitingFor::DiscardChoice { .. } => {
                panic!(
                    "zero qualifying opponents must not prompt a discard after the scheme resolves"
                )
            }
            other => panic!("unexpected prompt while resolving the scheme: {other:?}"),
        }
    }
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the scheme trigger must resolve back to priority with an empty stack"
    );

    // CR 904.10: once the scheme's triggered ability leaves the stack, the
    // face-up non-ongoing scheme is turned face down and put on the bottom of
    // its owner's scheme deck (leaving the command zone).
    assert!(
        !runner.state().command_zone.contains(&scheme),
        "the resolved scheme leaves the command zone"
    );
    assert!(
        runner.state().objects[&scheme].face_down,
        "the resolved scheme is turned face down"
    );
    assert_eq!(
        runner.state().scheme_deck.back().copied(),
        Some(scheme),
        "the resolved scheme is on the bottom of the scheme deck"
    );
    let p0_hand: Vec<ObjectId> = runner.state().players[P0.0 as usize]
        .hand
        .iter()
        .copied()
        .collect();
    assert_eq!(
        p0_hand.len(),
        4,
        "P0's final hand is the draw-step card plus the three scheme draws"
    );
    assert!(
        p0_hand.contains(&draw_step_card),
        "the draw-step card is kept in hand"
    );
    for card in &scheme_draws {
        assert!(
            p0_hand.contains(card),
            "the fixed scheme tail draws {card:?}"
        );
    }
    for card in &epiphany_draws {
        assert!(
            !p0_hand.contains(card),
            "an Occult Epiphany discard must not remain in hand"
        );
    }
    let p0_library: Vec<ObjectId> = runner.state().players[P0.0 as usize]
        .library
        .iter()
        .copied()
        .collect();
    assert_eq!(
        p0_library.len(),
        p0_library_before - 6,
        "P0 drew three for Occult Epiphany (then discarded them) and three for the scheme tail"
    );
    assert_eq!(
        p0_library,
        lib[6..9].to_vec(),
        "the remaining library is the bottom three staged cards"
    );
    for (label, card) in epiphany_draws
        .iter()
        .map(|card| ("Occult Epiphany discard", *card))
        .chain(std::iter::once(("Occult Epiphany", epiphany)))
    {
        let object = &runner.state().objects[&card];
        assert_eq!(object.owner, P0, "reach guard: {label} belongs to P0");
        assert_eq!(
            object.zone,
            Zone::Graveyard,
            "reach guard: {label} is in P0's graveyard after resolution"
        );
    }
    let p1_hand: Vec<ObjectId> = runner.state().players[P1.0 as usize]
        .hand
        .iter()
        .copied()
        .collect();
    assert_eq!(p1_hand, p1_hand_before, "P1's five-card hand is untouched");
    for card in &p1_hand {
        let object = &runner.state().objects[card];
        assert_eq!(object.owner, P1, "reach guard: {card:?} belongs to P1");
        assert_eq!(
            object.zone,
            Zone::Hand,
            "P1's hand card {card:?} remains in hand"
        );
    }
    let p1_library: Vec<ObjectId> = runner.state().players[P1.0 as usize]
        .library
        .iter()
        .copied()
        .collect();
    assert_eq!(p1_library, p1_library_before, "P1's library is untouched");
    assert_eq!(
        runner
            .state()
            .objects
            .values()
            .filter(|object| object.owner == P1 && object.zone == Zone::Graveyard)
            .count(),
        0,
        "P1's graveyard is empty"
    );
}
