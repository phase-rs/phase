//! "Until end of combat, you don't lose this mana as steps end." (Avatar Roku,
//! Firebender; Fire Lord Ozai, issue #9904).
//!
//! CR 106.4 + CR 500.5: unspent mana empties as each step and phase ends.
//! CR 500.5a: an "until end of combat" duration expires at the end of the combat
//! phase, so the mana is usable in every remaining step of that combat.
//! CR 500.8: an additional combat phase is a separate phase. The first combat's
//! retention expires before it begins, and the normal mana-emptying rules apply.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::pass_until_prompt;

/// Verbatim Oracle text (MTGJSON).
const ROKU: &str = "Whenever a player attacks, add six {R}. Until end of combat, you don't lose this mana as steps end.\n{R}{R}{R}: Target creature gets +3/+0 until end of turn.";

/// Verbatim Oracle text (MTGJSON).
const OZAI: &str = "Whenever Fire Lord Ozai attacks, you may sacrifice another creature. If you do, add an amount of {R} equal to the sacrificed creature's power. Until end of combat, you don't lose this mana as steps end.\n{6}: Exile the top card of each opponent's library. Until end of turn, you may play one of those cards without paying its mana cost.";

/// Verbatim Oracle text (MTGJSON).
const ZUKO: &str = "Firebending 3 (Whenever this creature attacks, add {R}{R}{R}. This mana lasts until end of combat.)\n{3}: Exile the top card of your library. You may play that card this turn.";

/// Verbatim Oracle text (MTGJSON).
const AURELIA: &str = "Flying, vigilance, haste\nWhenever Aurelia attacks for the first time each turn, untap all creatures you control. After this phase, there is an additional combat phase.";

fn precombat_main() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn add_roku(scenario: &mut GameScenario, controller: PlayerId) -> ObjectId {
    scenario
        .add_creature_from_oracle(controller, "Avatar Roku, Firebender", 6, 6, ROKU)
        .id()
}

/// Submits public actions until `done` holds: no attackers at a declaration the
/// caller did not stop at, no blockers, and otherwise a priority pass.
fn drive_until(runner: &mut GameRunner, done: impl Fn(&GameState) -> bool) {
    for _ in 0..100 {
        if done(runner.state()) {
            return;
        }
        let action = match runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            ref other => panic!("unexpected prompt while advancing the turn: {other:?}"),
        };
        runner.act(action).expect("the turn advances");
    }
    panic!(
        "the stop condition was never reached; at {:?} waiting for {:?}",
        runner.state().phase,
        runner.state().waiting_for
    );
}

/// Drives to the priority window of the next `step`.
fn drive_to_step(runner: &mut GameRunner, step: Phase) {
    drive_until(runner, |state| {
        state.phase == step && matches!(state.waiting_for, WaitingFor::Priority { .. })
    });
    assert_eq!(runner.state().phase, step);
}

/// P0 attacks P1 with `attacker` alone.
fn attack_with(runner: &mut GameRunner, attacker: ObjectId) {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("the attack is legal");
}

/// Resolves the attack trigger; the step does not change.
fn resolve_attack_triggers(runner: &mut GameRunner) {
    runner.advance_until_stack_empty();
    assert_settled(runner);
    assert_eq!(runner.state().phase, Phase::DeclareAttackers);
}

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "{:?}",
        runner.state().waiting_for
    );
}

fn red(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[usize::from(player.0)]
        .mana_pool
        .count_color(ManaType::Red)
}

fn pool_total(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[usize::from(player.0)]
        .mana_pool
        .total()
}

fn zone_of(runner: &GameRunner, object: ObjectId) -> Zone {
    runner.state().objects[&object].zone
}

fn combats_begun(runner: &GameRunner) -> u32 {
    runner
        .state()
        .steps_started_this_turn
        .count(Phase::BeginCombat)
}

/// P0's Roku has attacked and its trigger has resolved.
fn roku_attacked() -> (GameRunner, ObjectId) {
    let mut scenario = precombat_main();
    let roku = add_roku(&mut scenario, P0);
    let mut runner = scenario.build();
    attack_with(&mut runner, roku);
    // CR 605.1b: an attack trigger is not a mana ability, so it uses the stack.
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(pool_total(&runner, P0), 0);
    resolve_attack_triggers(&mut runner);
    assert_eq!(red(&runner, P0), 6);
    (runner, roku)
}

/// CR 500.5a: Roku's mana lasts through every step of the combat, while an
/// ordinary unit in the same pool is lost at the first step change (CR 106.4).
#[test]
fn roku_mana_lasts_through_each_step_of_combat() {
    let (mut runner, _) = roku_attacked();
    let _ = runner.state_mut().add_mana_to_pool(
        P0,
        ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
    );
    assert_eq!(pool_total(&runner, P0), 7);

    for step in [
        Phase::DeclareBlockers,
        Phase::CombatDamage,
        Phase::EndCombat,
    ] {
        drive_to_step(&mut runner, step);
        assert_eq!(red(&runner, P0), 6, "Roku's mana at {step:?}");
        assert_eq!(pool_total(&runner, P0), 6, "only Roku's mana at {step:?}");
    }
}

/// CR 500.5a: the mana pays for the pump in two later steps of the combat.
#[test]
fn roku_mana_is_spent_across_later_combat_steps() {
    let (mut runner, roku) = roku_attacked();

    for (step, mana_left, power) in [(Phase::DeclareBlockers, 3, 9), (Phase::EndCombat, 0, 12)] {
        drive_to_step(&mut runner, step);
        runner.activate(roku, 0).target_object(roku).resolve();
        assert_settled(&runner);
        assert_eq!(runner.state().phase, step);
        assert_eq!(red(&runner, P0), mana_left, "after the pump at {step:?}");
        assert_eq!(
            runner.state().objects[&roku].power(Reader::Outside),
            Some(power),
            "Roku's power at {step:?}"
        );
    }
}

/// CR 500.5 + CR 500.5a: leaving the combat phase ends the retention.
#[test]
fn roku_mana_is_lost_after_combat() {
    let (mut runner, _) = roku_attacked();
    drive_to_step(&mut runner, Phase::EndCombat);
    assert_eq!(red(&runner, P0), 6);

    drive_to_step(&mut runner, Phase::PostCombatMain);
    assert_eq!(pool_total(&runner, P0), 0);
}

/// "Whenever a player attacks": the mana goes to Roku's controller, here the
/// defending player, and follows the same combat-long duration.
#[test]
fn defending_players_roku_mana_lasts_until_end_of_combat() {
    let mut scenario = precombat_main();
    add_roku(&mut scenario, P1);
    let attacker = scenario.add_vanilla(P0, 2, 2);
    let mut runner = scenario.build();
    attack_with(&mut runner, attacker);
    resolve_attack_triggers(&mut runner);
    assert_eq!(red(&runner, P1), 6);
    assert_eq!(pool_total(&runner, P0), 0);

    drive_to_step(&mut runner, Phase::EndCombat);
    assert_eq!(red(&runner, P1), 6);
    assert_eq!(pool_total(&runner, P0), 0);

    drive_to_step(&mut runner, Phase::PostCombatMain);
    assert_eq!(pool_total(&runner, P1), 0);
}

/// CR 500.5a + CR 500.8: Aurelia's additional combat phase directly follows the
/// first, with no other phase between them, and Roku's mana does not reach it.
#[test]
fn roku_mana_does_not_reach_an_additional_combat_phase() {
    let mut scenario = precombat_main();
    add_roku(&mut scenario, P0);
    let aurelia = scenario
        .add_creature_from_oracle(P0, "Aurelia, the Warleader", 3, 4, AURELIA)
        .id();
    let mut runner = scenario.build();
    attack_with(&mut runner, aurelia);
    resolve_attack_triggers(&mut runner);

    assert_mana_stays_in_its_combat(&mut runner, 6);
}

/// CR 702.189a + CR 500.8: the same boundary for firebending, whose mana comes
/// from the keyword's own trigger rather than from a parsed sentence.
#[test]
fn firebending_mana_does_not_reach_an_additional_combat_phase() {
    let mut scenario = precombat_main();
    let zuko = scenario
        .add_creature(P0, "Zuko, Exiled Prince", 4, 3)
        .from_oracle_text_with_keywords(&["Firebending"], ZUKO)
        .id();
    let aurelia = scenario
        .add_creature_from_oracle(P0, "Aurelia, the Warleader", 3, 4, AURELIA)
        .id();
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (zuko, AttackTarget::Player(P1)),
            (aurelia, AttackTarget::Player(P1)),
        ])
        .expect("the attack is legal");
    assert_eq!(pool_total(&runner, P0), 0);
    resolve_attack_triggers(&mut runner);
    assert_eq!(red(&runner, P0), 3, "firebending 3");

    assert_mana_stays_in_its_combat(&mut runner, 3);
}

/// From the first combat of a turn with an additional one: `mana` red is still
/// there at its end of combat step and gone at the next beginning of combat.
fn assert_mana_stays_in_its_combat(runner: &mut GameRunner, mana: usize) {
    drive_to_step(runner, Phase::EndCombat);
    assert_eq!(red(runner, P0), mana);
    assert_eq!(combats_begun(runner), 1);

    drive_to_step(runner, Phase::BeginCombat);
    assert_eq!(combats_begun(runner), 2);
    assert_eq!(
        runner
            .state()
            .steps_started_this_turn
            .count(Phase::PostCombatMain),
        0,
        "no main phase came between the two combats"
    );
    assert_eq!(pool_total(runner, P0), 0);

    drive_until(runner, |state| {
        matches!(
            state.waiting_for,
            WaitingFor::DeclareAttackers { player: P0, .. }
        )
    });
    assert_eq!(combats_begun(runner), 2);
    assert_eq!(pool_total(runner, P0), 0);
}

/// Fire Lord Ozai has attacked; its controller, who also controls two creatures
/// of different power, is being asked whether to sacrifice one.
struct OzaiOffer {
    runner: GameRunner,
    ozai: ObjectId,
    power_six: ObjectId,
    power_two: ObjectId,
    opponent_top: ObjectId,
    opponent_second: ObjectId,
}

fn ozai_offer() -> OzaiOffer {
    let mut scenario = precombat_main();
    let ozai = scenario
        .add_creature_from_oracle(P0, "Fire Lord Ozai", 4, 4, OZAI)
        .id();
    let power_six = scenario.add_vanilla(P0, 6, 6);
    let power_two = scenario.add_vanilla(P0, 2, 2);
    let opponent_second = scenario.add_card_to_library_top(P1, "Second card");
    let opponent_top = scenario.add_card_to_library_top(P1, "Top card");
    let mut runner = scenario.build();
    attack_until_sacrifice_offer(&mut runner, ozai);
    OzaiOffer {
        runner,
        ozai,
        power_six,
        power_two,
        opponent_top,
        opponent_second,
    }
}

/// Attacks with Ozai and stops at the printed "you may".
fn attack_until_sacrifice_offer(runner: &mut GameRunner, ozai: ObjectId) {
    attack_with(runner, ozai);
    pass_until_prompt(runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "the printed \"you may\" is offered: {:?}",
        runner.state().waiting_for
    );
}

/// Accepts the offer and sacrifices the 6-power creature.
fn sacrifice_power_six(offer: &mut OzaiOffer) {
    let runner = &mut offer.runner;
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the sacrifice");
    let WaitingFor::EffectZoneChoice {
        player: P0, cards, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "two creatures are eligible, so one is chosen: {:?}",
            runner.state().waiting_for
        );
    };
    // "another creature": Ozai is not a candidate.
    assert_eq!(cards.len(), 2);
    assert!(cards.contains(&offer.power_six) && cards.contains(&offer.power_two));
    runner
        .act(GameAction::SelectCards {
            cards: vec![offer.power_six],
        })
        .expect("sacrifice the 6-power creature");
    assert_settled(runner);
}

/// CR 608.2h + CR 500.5a: the amount is the sacrificed creature's power, and the
/// mana is still there after combat damage to pay for Ozai's {6} ability.
#[test]
fn ozai_sacrifice_mana_lasts_and_pays_for_its_activated_ability() {
    let mut offer = ozai_offer();
    sacrifice_power_six(&mut offer);
    let runner = &mut offer.runner;
    assert_eq!(zone_of(runner, offer.power_six), Zone::Graveyard);
    assert_eq!(zone_of(runner, offer.power_two), Zone::Battlefield);
    assert_eq!(red(runner, P0), 6);

    drive_to_step(runner, Phase::CombatDamage);
    assert_eq!(red(runner, P0), 6);

    runner.activate(offer.ozai, 0).resolve();
    assert_settled(runner);
    assert_eq!(pool_total(runner, P0), 0);
    assert_eq!(zone_of(runner, offer.opponent_top), Zone::Exile);
    assert_eq!(zone_of(runner, offer.opponent_second), Zone::Library);
}

/// CR 701.21a + CR 500.5a: with one other creature there is nothing to choose,
/// so accepting sacrifices it at once, and the mana lasts the same way.
#[test]
fn ozai_sole_creature_sacrifice_mana_lasts_into_the_next_step() {
    let mut scenario = precombat_main();
    let ozai = scenario
        .add_creature_from_oracle(P0, "Fire Lord Ozai", 4, 4, OZAI)
        .id();
    let power_six = scenario.add_vanilla(P0, 6, 6);
    let mut runner = scenario.build();
    attack_until_sacrifice_offer(&mut runner, ozai);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the sacrifice");
    assert_settled(&runner);
    assert_eq!(zone_of(&runner, power_six), Zone::Graveyard);
    assert_eq!(zone_of(&runner, ozai), Zone::Battlefield);
    assert_eq!(red(&runner, P0), 6);

    drive_to_step(&mut runner, Phase::DeclareBlockers);
    assert_eq!(red(&runner, P0), 6);
}

/// CR 118.12: "If you do" — declining the sacrifice adds no mana.
#[test]
fn ozai_declined_sacrifice_adds_no_mana() {
    let mut offer = ozai_offer();
    offer
        .runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline the sacrifice");
    assert_settled(&offer.runner);
    assert_eq!(pool_total(&offer.runner, P0), 0);
    for creature in [offer.power_six, offer.power_two] {
        assert_eq!(zone_of(&offer.runner, creature), Zone::Battlefield);
    }
}
