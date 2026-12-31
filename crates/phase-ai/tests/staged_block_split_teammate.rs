//! CR 805.10d: an AI teammate that answers second must finish the team's one
//! combined block. Its partner's paid declaration is staged, not yet on the
//! live board, so the AI has to decide on the staged state or it offers a
//! declaration the engine must reject, and the game stops.
//!
//! 2HG seating: P0+P1 attack, P2 (human) and P3 (AI) defend. P2 blocks Boggart
//! Brute (menace) alone and pays the block tax, which is legal only because P3
//! can add the second blocker (CR 702.111b).
//!
//! Oracle text verbatim from Scryfall `cards/named`.

use std::collections::{HashMap, HashSet};

use engine::game::combat::{validate_blockers_for_player, AttackTarget};
use engine::game::effects::attach::attach_to_with_events;
use engine::game::engine::apply;
use engine::game::layers::evaluate_layers;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use phase_ai::auto_play::{run_ai_actions_bounded, AiActionsStop};
use phase_ai::config::{create_config_for_players, AiDifficulty, Platform};
use phase_ai::search::score_candidates_for_parallel_worker;
use phase_ai::session::AiSession;
use rand::rngs::SmallRng;
use rand::SeedableRng;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const BOGGART_BRUTE: &str = "Menace";
const BLOOD_PET: &str = "Sacrifice this creature: Add {B}.";
const ARCHANGEL_OF_TITHES: &str = "Flying\nAs long as this creature is untapped, creatures can't attack you or planeswalkers you control unless their controller pays {1} for each of those creatures.\nAs long as this creature is attacking, creatures can't block unless their controller pays {1} for each of those creatures.";
const OPPRESSIVE_RAYS: &str = "Enchant creature\nEnchanted creature can't attack or block unless its controller pays {3}.\nActivated abilities of enchanted creature cost {3} more to activate.";

fn team_board() -> GameScenario {
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    sc.at_phase(Phase::PreCombatMain);
    sc
}

/// Pass priority until `reached` accepts the current prompt.
fn drive_until(runner: &mut GameRunner, reached: fn(&WaitingFor) -> bool) {
    for _ in 0..40 {
        if reached(&runner.state().waiting_for) {
            return;
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "unexpected prompt: {:?}",
            runner.state().waiting_for
        );
        runner
            .pass_holding_team()
            .expect("the holding team passes priority");
    }
    panic!("the prompt was never reached");
}

/// P0's team attacks P2, P2 blocks `brute` with `blocker` alone and pays.
fn stage_partial_block(
    runner: &mut GameRunner,
    attackers: &[ObjectId],
    blocker: ObjectId,
    brute: ObjectId,
) {
    drive_until(runner, |waiting| {
        matches!(waiting, WaitingFor::DeclareAttackers { .. })
    });
    apply(
        runner.state_mut(),
        P0,
        GameAction::DeclareAttackers {
            attacks: attackers
                .iter()
                .map(|&attacker| (attacker, AttackTarget::Player(P2)))
                .collect(),
            bands: vec![],
        },
    )
    .expect("the attack is legal");
    drive_until(runner, |waiting| {
        matches!(waiting, WaitingFor::DeclareBlockers { .. })
    });
    apply(
        runner.state_mut(),
        P2,
        GameAction::DeclareBlockers {
            assignments: vec![(blocker, brute)],
        },
    )
    .expect("the partial block defers to P3");
    apply(
        runner.state_mut(),
        P2,
        GameAction::PayCombatTax { accept: true },
    )
    .expect("P2 pays the tax");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { player: P3, .. }
        ) && runner.state().payment_transaction.is_some(),
        "P2's block is staged while P3 answers"
    );
    // Reach guard: judged on the live board alone, declining looks legal.
    validate_blockers_for_player(runner.state(), P3, &[])
        .expect("the live board doesn't show P2's staged blocker");
}

/// P3 answers every prompt it owns and must leave the blocks declared with
/// `expected` blocking `brute`.
fn ai_completes_the_block(mut runner: GameRunner, brute: ObjectId, expected: &[ObjectId]) {
    let config = create_config_for_players(AiDifficulty::Medium, Platform::Native, 4);
    let session = AiSession::arc_from_game(runner.state());

    let scored = score_candidates_for_parallel_worker(runner.state(), P3, &config, Some(&session));
    assert!(!scored.is_empty(), "the worker scores P3's declaration");
    for (action, _) in &scored {
        apply(&mut runner.state().clone(), P3, action.clone())
            .unwrap_or_else(|error| panic!("scored action {action:?} is rejected: {error}"));
    }

    let run = run_ai_actions_bounded(
        runner.state_mut(),
        &HashSet::from([P3]),
        &HashMap::from([(P3, config)]),
        &mut SmallRng::seed_from_u64(7),
        &session,
        10,
    );
    assert!(
        matches!(run.stop, AiActionsStop::NoEligibleAiActor),
        "P3 must never stall, got {:?}",
        run.stop
    );
    assert!(
        runner.state().payment_transaction.is_none(),
        "the combined block is committed"
    );
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert_eq!(
        combat.blocker_assignments.get(&brute).map(Vec::as_slice),
        Some(expected)
    );
}

/// Every block P3 can make is taxed (Archangel of Tithes attacks), so the only
/// legal answer is to pay. P2's Blood Pet was sacrificed to pay for its block.
#[test]
fn ai_teammate_pays_when_only_a_taxed_block_is_legal() {
    let mut sc = team_board();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let brute = sc
        .add_creature_from_oracle(P0, "Boggart Brute", 3, 2, BOGGART_BRUTE)
        .id();
    let pet = sc
        .add_creature_from_oracle(P2, "Blood Pet", 1, 1, BLOOD_PET)
        .id();
    let bears = sc.add_creature(P3, "Grizzly Bears", 2, 2).id();
    sc.add_basic_land(P3, ManaColor::Green);
    let mut runner = sc.build();

    stage_partial_block(&mut runner, &[archangel, brute], pet, brute);
    ai_completes_the_block(runner, brute, &[bears]);
}

/// Only P2's blocker is taxed (Oppressive Rays), so P3 completes for free.
#[test]
fn ai_teammate_completes_a_staged_block_without_tax() {
    let mut sc = team_board();
    let brute = sc
        .add_creature_from_oracle(P0, "Boggart Brute", 3, 2, BOGGART_BRUTE)
        .id();
    let rays = sc
        .add_enchantment_from_oracle(P0, "Oppressive Rays", OPPRESSIVE_RAYS)
        .with_subtypes(vec!["Aura"])
        .id();
    let p2_bear = sc.add_creature(P2, "Runeclaw Bear", 2, 2).id();
    for _ in 0..3 {
        sc.add_basic_land(P2, ManaColor::Green);
    }
    let p3_bear = sc.add_creature(P3, "Grizzly Bears", 2, 2).id();
    let mut runner = sc.build();
    attach_to_with_events(runner.state_mut(), rays, p2_bear, &mut Vec::new());
    evaluate_layers(runner.state_mut());

    stage_partial_block(&mut runner, &[brute], p2_bear, brute);
    ai_completes_the_block(runner, brute, &[p2_bear, p3_bear]);
}

/// P3 has many blockers but can pay for only one. The search tries every block
/// of the other attacker first, which is never legal, so it runs out of budget
/// before it reaches the single blocker the split was granted for.
#[test]
fn ai_teammate_finds_the_affordable_block_on_a_wide_board() {
    let mut sc = team_board();
    let runeclaw = sc.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    let brute = sc
        .add_creature_from_oracle(P0, "Boggart Brute", 3, 2, BOGGART_BRUTE)
        .id();
    let archangel = sc
        .add_creature_from_oracle(P0, "Archangel of Tithes", 3, 5, ARCHANGEL_OF_TITHES)
        .id();
    let pet = sc
        .add_creature_from_oracle(P2, "Blood Pet", 1, 1, BLOOD_PET)
        .id();
    let bears: Vec<ObjectId> = (0..12)
        .map(|_| sc.add_creature(P3, "Grizzly Bears", 2, 2).id())
        .collect();
    sc.add_basic_land(P3, ManaColor::Green);
    let mut runner = sc.build();

    stage_partial_block(&mut runner, &[runeclaw, brute, archangel], pet, brute);
    ai_completes_the_block(runner, brute, &bears[..1]);
}
