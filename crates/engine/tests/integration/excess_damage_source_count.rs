use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::coverage::card_face_coverage;
use engine::game::rehydrate_game_from_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{CastingVariant, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::TargetRef;

use crate::support::shared_card_db;

fn db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture")
}

fn board(seats: u8) -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new_n_player(seats, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in 0..seats {
        scenario.with_library_top(PlayerId(seat), &["Island"; 4]);
    }
    let split = scenario.add_real_card(P0, "Indulge", Zone::Graveyard, db());
    (scenario, split)
}

fn start(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db());
    runner
}

fn mana(runner: &mut GameRunner, player: PlayerId, types: &[ManaType]) {
    for &kind in types {
        runner
            .state_mut()
            .add_mana_to_pool(player, ManaUnit::new(kind, ObjectId(0), false, vec![]));
    }
}

fn combat(
    runner: &mut GameRunner,
    attacks: &[(ObjectId, AttackTarget)],
    blocks: &[(ObjectId, ObjectId)],
) {
    runner.advance_to_combat();
    runner
        .declare_attackers(attacks)
        .expect("declare attackers");
    for _ in 0..32 {
        if matches!(
            runner.state().phase,
            Phase::EndCombat | Phase::PostCombatMain
        ) {
            return;
        }
        match runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(blocks).expect("declare blockers");
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass in combat");
            }
            ref prompt => panic!("unexpected combat prompt {prompt:?}"),
        }
    }
    panic!("combat did not finish");
}

fn hit(runner: &mut GameRunner, attackers: &[ObjectId], damage: i32) {
    let attacks: Vec<_> = attackers
        .iter()
        .map(|&attacker| (attacker, AttackTarget::Player(P1)))
        .collect();
    let life = runner.life(P1);
    combat(runner, &attacks, &[]);
    assert_eq!(runner.life(P1), life - damage, "combat damage reached P1");
}

fn cast_excess(runner: &mut GameRunner, split: ObjectId, expected: usize) {
    if runner.state().active_player == P0 {
        runner.advance_to_phase(Phase::PostCombatMain);
        assert_eq!(runner.state().phase, Phase::PostCombatMain);
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(runner.state().objects[&split].zone, Zone::Graveyard);
    mana(runner, P0, &[ManaType::Red, ManaType::Colorless]);
    let outcome = runner
        .cast(split)
        .modal_face(true)
        .casting_variant(CastingVariant::Aftermath)
        .commit();
    assert_eq!(outcome.state().objects[&split].name, "Excess");
    let outcome = outcome.resolve();
    // CR 702.127a: cast from the graveyard with aftermath, it is exiled as it leaves the stack.
    outcome.assert_zone(&[split], Zone::Exile);
    assert!(outcome.state().stack.is_empty());
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    assert_eq!(
        outcome
            .state()
            .objects
            .values()
            .filter(|object| {
                object.zone == Zone::Battlefield
                    && object.controller == P0
                    && object.is_token
                    && object.name == "Treasure"
            })
            .count(),
        expected
    );
}

// CR 608.2i: a source that leaves the battlefield still counts.
#[test]
fn excess_counts_destroyed_bounced_and_surviving_attackers() {
    let (mut scenario, split) = board(2);
    let destroyed = scenario.add_vanilla(P0, 2, 2);
    let bounced = scenario.add_vanilla(P0, 2, 2);
    let survivor = scenario.add_vanilla(P0, 2, 2);
    let blade = scenario.add_real_card(P0, "Doom Blade", Zone::Hand, db());
    let unsummon = scenario.add_real_card(P0, "Unsummon", Zone::Hand, db());
    let mut runner = start(scenario);

    hit(&mut runner, &[destroyed, bounced, survivor], 6);
    mana(
        &mut runner,
        P0,
        &[ManaType::Black, ManaType::Colorless, ManaType::Blue],
    );
    runner
        .cast(blade)
        .target_object(destroyed)
        .resolve()
        .assert_zone(&[destroyed], Zone::Graveyard);
    runner
        .cast(unsummon)
        .target_object(bounced)
        .resolve()
        .assert_zone(&[bounced], Zone::Hand);
    assert_eq!(runner.state().objects[&survivor].zone, Zone::Battlefield);
    cast_excess(&mut runner, split, 3);
}

// CR 608.2i: the source is counted for its controller when damage was dealt.
#[test]
fn excess_counts_attacker_stolen_after_damage() {
    let (mut scenario, split) = board(2);
    let attacker = scenario.add_vanilla(P0, 2, 2);
    let theft = scenario.add_real_card(P1, "Ray of Command", Zone::Hand, db());
    let mut runner = start(scenario);

    hit(&mut runner, &[attacker], 2);
    mana(
        &mut runner,
        P1,
        &[
            ManaType::Blue,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1");
    runner
        .cast(theft)
        .target_object(attacker)
        .resolve()
        .assert_controls(P1, attacker);
    cast_excess(&mut runner, split, 1);
}

// CR 608.2i: gaining control after the hit does not move the damage history.
#[test]
fn excess_ignores_attacker_gained_after_damage() {
    let (mut scenario, split) = board(3);
    let p2 = PlayerId(2);
    let attacker = scenario.add_real_card(P1, "Fencing Ace", Zone::Battlefield, db());
    let theft = scenario.add_real_card(P0, "Ray of Command", Zone::Hand, db());
    let quicken = scenario.add_real_card(P0, "Quicken", Zone::Hand, db());
    let mut runner = start(scenario);

    runner.advance_to_end_step();
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    combat(&mut runner, &[(attacker, AttackTarget::Player(p2))], &[]);
    assert_eq!(runner.life(p2), 18);
    assert_eq!(runner.state().objects[&attacker].controller, P1);

    mana(
        &mut runner,
        P0,
        &[
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    let pass_to_p0 = |runner: &mut GameRunner| {
        // CR 117.3b + CR 117.3d: P1 holds priority after resolution.
        for player in [P1, p2] {
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::Priority { player: p } if p == player)
            );
            runner.act(GameAction::PassPriority).expect("pass to P0");
        }
    };
    pass_to_p0(&mut runner);
    runner
        .cast(theft)
        .target_object(attacker)
        .resolve()
        .assert_controls(P0, attacker);
    pass_to_p0(&mut runner);
    runner.cast(quicken).resolve().assert_hand_drawn(P0, 1);
    pass_to_p0(&mut runner);
    cast_excess(&mut runner, split, 0);
    assert_eq!(runner.state().active_player, P1);
}

fn double_strike(destroy_after_combat: bool) {
    let (mut scenario, split) = board(2);
    let striker = scenario.add_real_card(P0, "Fencing Ace", Zone::Battlefield, db());
    let blade = scenario.add_real_card(P0, "Doom Blade", Zone::Hand, db());
    let mut runner = start(scenario);

    // CR 510.4: both steps deal damage, but the source is the same object.
    hit(&mut runner, &[striker], 2);
    assert_eq!(
        runner
            .state()
            .damage_dealt_this_turn
            .iter()
            .filter(|hit| hit.source_id == striker
                && hit.is_combat
                && hit.target == TargetRef::Player(P1))
            .map(|hit| hit.amount)
            .collect::<Vec<_>>(),
        [1, 1]
    );
    if destroy_after_combat {
        mana(&mut runner, P0, &[ManaType::Black, ManaType::Colorless]);
        runner
            .cast(blade)
            .target_object(striker)
            .resolve()
            .assert_zone(&[striker], Zone::Graveyard);
    }
    cast_excess(&mut runner, split, 1);
}

#[test]
fn excess_counts_double_striker_once() {
    double_strike(false);
}

#[test]
fn excess_counts_dead_double_striker_once() {
    double_strike(true);
}

// CR 400.7: the two attacks come from distinct incarnations.
#[test]
fn excess_counts_returned_attacker_again() {
    let (mut scenario, split) = board(2);
    let attacker = scenario.add_vanilla(P0, 2, 2);
    scenario.add_real_card(P0, "Fervor", Zone::Battlefield, db());
    let cloudshift = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db());
    let assault = scenario.add_real_card(P0, "Relentless Assault", Zone::Hand, db());
    let mut runner = start(scenario);

    let incarnation = runner.state().objects[&attacker].incarnation;
    hit(&mut runner, &[attacker], 2);
    runner.advance_to_phase(Phase::PostCombatMain);
    mana(
        &mut runner,
        P0,
        &[
            ManaType::White,
            ManaType::Red,
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    runner
        .cast(cloudshift)
        .target_object(attacker)
        .resolve()
        .assert_zone(&[attacker], Zone::Battlefield);
    assert_ne!(runner.state().objects[&attacker].incarnation, incarnation);
    runner.cast(assault).resolve();
    hit(&mut runner, &[attacker], 2);
    cast_excess(&mut runner, split, 2);
}

// CR 400.7 + CR 608.2i: The returned Pirate is a new object for the three-source threshold.
#[test]
fn admiral_beckett_brass_counts_a_returned_pirate_as_a_new_source() {
    for blink in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let admiral = scenario.add_real_card(P0, "Admiral Beckett Brass", Zone::Battlefield, db());
        let pirate = scenario.add_real_card(P0, "Siren Stormtamer", Zone::Battlefield, db());
        let prize = scenario.add_real_card(P1, "Fencing Ace", Zone::Battlefield, db());
        scenario.add_real_card(P1, "Sol Ring", Zone::Battlefield, db());
        scenario.add_real_card(P0, "Fervor", Zone::Battlefield, db());
        let cloudshift = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db());
        let assault = scenario.add_real_card(P0, "Relentless Assault", Zone::Hand, db());
        let mut runner = start(scenario);

        hit(&mut runner, &[admiral, pirate], 5);
        runner.advance_to_phase(Phase::PostCombatMain);
        mana(
            &mut runner,
            P0,
            &[
                ManaType::White,
                ManaType::Red,
                ManaType::Red,
                ManaType::Colorless,
                ManaType::Colorless,
            ],
        );
        if blink {
            let incarnation = runner.state().objects[&pirate].incarnation;
            runner
                .cast(cloudshift)
                .target_object(pirate)
                .resolve()
                .assert_zone(&[pirate], Zone::Battlefield);
            assert_ne!(runner.state().objects[&pirate].incarnation, incarnation);
        }
        runner.cast(assault).resolve();
        hit(&mut runner, &[pirate], 2);
        runner.advance_to_end_step();
        assert_eq!(runner.state().phase, Phase::End);

        if blink {
            let WaitingFor::TriggerTargetSelection {
                player: P0,
                target_slots,
                ..
            } = &runner.state().waiting_for
            else {
                panic!("expected Admiral to offer the damaged player's permanent");
            };
            let target = TargetRef::Object(prize);
            assert!(target_slots[0].legal_targets.contains(&target));
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(target),
                })
                .expect("choose Admiral's target");
            runner.advance_until_stack_empty();
        }
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(
            runner.state().objects[&prize].controller,
            if blink { P0 } else { P1 }
        );
    }
}

// CR 704.5d + CR 608.2i: a token that ceased to exist still dealt damage.
#[test]
fn excess_counts_attacking_token_that_died() {
    let (mut scenario, split) = board(2);
    scenario.add_real_card(P0, "Fervor", Zone::Battlefield, db());
    let raise = scenario.add_real_card(P0, "Raise the Alarm", Zone::Hand, db());
    let blade = scenario.add_real_card(P0, "Doom Blade", Zone::Hand, db());
    let mut runner = start(scenario);

    mana(&mut runner, P0, &[ManaType::White, ManaType::Colorless]);
    let token = runner
        .cast(raise)
        .resolve()
        .find_object(|object| {
            object.is_token && object.zone == Zone::Battlefield && object.name == "Soldier"
        })
        .expect("Raise the Alarm created Soldiers");
    hit(&mut runner, &[token], 1);
    mana(&mut runner, P0, &[ManaType::Black, ManaType::Colorless]);
    runner.cast(blade).target_object(token).resolve();
    assert!(!runner.state().objects.contains_key(&token));
    cast_excess(&mut runner, split, 1);
}

// CR 120.1 + CR 120.2a + CR 120.2b: require combat damage to a player.
#[test]
fn excess_ignores_damage_to_permanents_and_noncombat_damage() {
    let (mut scenario, split) = board(2);
    let unblocked = scenario.add_vanilla(P0, 2, 2);
    let blocked = scenario.add_vanilla(P0, 2, 2);
    let blocker = scenario.add_vanilla(P1, 1, 3);
    let walker = scenario.add_real_card(P1, "Narset, Parter of Veils", Zone::Battlefield, db());
    let pinger = scenario.add_real_card(P0, "Prodigal Sorcerer", Zone::Battlefield, db());
    let mut runner = start(scenario);

    combat(
        &mut runner,
        &[
            (unblocked, AttackTarget::Planeswalker(walker)),
            (blocked, AttackTarget::Player(P1)),
        ],
        &[(blocker, blocked)],
    );
    assert_eq!(runner.life(P1), 20);
    for (source, target) in [(unblocked, walker), (blocked, blocker)] {
        assert!(runner.state().damage_dealt_this_turn.iter().any(|hit| {
            hit.source_id == source
                && hit.target == TargetRef::Object(target)
                && hit.is_combat
                && hit.amount == 2
        }));
    }
    runner
        .activate(pinger, 0)
        .target_player(P1)
        .resolve()
        .assert_life_delta(P1, -1);
    cast_excess(&mut runner, split, 0);
}

// CR 205.1a + CR 608.2i: the recorded type counts after the creature type is lost.
#[test]
fn excess_counts_animated_land_after_it_loses_creature_type() {
    let (mut scenario, split) = board(2);
    let land = scenario.add_real_card(P0, "Mutavault", Zone::Battlefield, db());
    let aura = scenario.add_real_card(P0, "Imprisoned in the Moon", Zone::Hand, db());
    let mut runner = start(scenario);

    mana(&mut runner, P0, &[ManaType::Colorless]);
    runner.activate(land, 1).resolve();
    assert!(runner.state().objects[&land]
        .card_types
        .core_types
        .contains(&CoreType::Creature));
    hit(&mut runner, &[land], 2);
    runner.advance_to_phase(Phase::PostCombatMain);
    mana(
        &mut runner,
        P0,
        &[ManaType::Blue, ManaType::Colorless, ManaType::Colorless],
    );
    runner
        .cast(aura)
        .target_object(land)
        .resolve()
        .assert_zone(&[aura], Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&land].card_types.core_types,
        [CoreType::Land]
    );
    cast_excess(&mut runner, split, 1);
}

#[test]
fn excess_counts_attackers_that_hit_different_players() {
    let (mut scenario, split) = board(3);
    let p2 = PlayerId(2);
    let a = scenario.add_vanilla(P0, 2, 2);
    let b = scenario.add_vanilla(P0, 3, 3);
    let mut runner = start(scenario);

    combat(
        &mut runner,
        &[(a, AttackTarget::Player(P1)), (b, AttackTarget::Player(p2))],
        &[],
    );
    assert_eq!(runner.life(P1), 18);
    assert_eq!(runner.life(p2), 17);
    cast_excess(&mut runner, split, 2);
}

#[test]
fn excess_makes_no_treasures_without_a_hit() {
    let (mut scenario, split) = board(2);
    scenario.add_vanilla(P0, 2, 2);
    let mut runner = start(scenario);
    hit(&mut runner, &[], 0);
    assert!(runner.state().damage_dealt_this_turn.is_empty());
    cast_excess(&mut runner, split, 0);
}

// CR 608.2i: the count only looks back within the turn named by the effect.
#[test]
fn excess_ignores_hits_from_the_previous_turn() {
    let (mut scenario, split) = board(2);
    let attacker = scenario.add_vanilla(P0, 2, 2);
    let fortune = scenario.add_real_card(P0, "Final Fortune", Zone::Hand, db());
    let mut runner = start(scenario);
    let turn = runner.state().turn_number;

    hit(&mut runner, &[attacker], 2);
    mana(&mut runner, P0, &[ManaType::Red, ManaType::Red]);
    runner.cast(fortune).resolve();
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().turn_number, turn + 1);
    assert_eq!(runner.life(P1), 18);
    hit(&mut runner, &[], 0);
    cast_excess(&mut runner, split, 0);
}

#[test]
fn excess_is_supported() {
    let face = db().get_face_by_name("Excess").expect("Excess fixture");
    let coverage = card_face_coverage(face);
    assert!(coverage.is_supported(), "{:?}", coverage.gaps);
}
