use crate::support::shared_card_db;

use engine::game::combat::{
    can_block_pair, complete_blocker_proposal, find_blocker_proposal, AttackTarget,
    CombatTaxPosture, MAX_PREFERRED_BLOCKER_PROPOSALS,
};
use engine::game::engine::EngineError;
use engine::game::game_object::AttachTarget;
use engine::game::perf_counters;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    ChosenAttribute, GameRestriction, ProhibitedActivity, RestrictionExpiry, RestrictionPlayerScope,
};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);
const MIRRI: &str = "Mirri, Weatherlight Duelist";
const BLOCK_CAP: &str = "can't block with more than 1 creature(s) this combat";

fn table(players: u8) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(players, 314);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn printed(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("combat fixture"),
    )
}

fn bear(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    printed(scenario, player, "Grizzly Bears", Zone::Battlefield)
}

fn lands(scenario: &mut GameScenario, player: PlayerId, color: ManaColor, count: usize) {
    for _ in 0..count {
        scenario.add_basic_land(player, color);
    }
}

fn assert_priority(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
}

fn pass_to(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..4 {
        if runner.state().waiting_for == (WaitingFor::Priority { player }) {
            return;
        }
        runner
            .pass_holding_team()
            .expect("pass to the spell's caster");
    }
    panic!("{player:?} never received priority");
}

fn declare(runner: &mut GameRunner, attacks: &[(ObjectId, AttackTarget)]) {
    let result = runner
        .declare_attackers(attacks)
        .expect("legal attack declaration");
    assert!(
        result.events.iter().any(|event| matches!(
            event, GameEvent::AttackersDeclared { attacks: actual, .. } if actual == attacks
        )),
        "{:?}",
        result.events
    );
}

fn attack(runner: &mut GameRunner, attacks: &[(ObjectId, AttackTarget)]) {
    runner.advance_to_combat();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ));
    declare(runner, attacks);
}

fn capped_players(runner: &GameRunner, mirri: ObjectId) -> Vec<PlayerId> {
    runner
        .state()
        .restrictions
        .iter()
        .filter_map(|restriction| match restriction {
            GameRestriction::ProhibitActivity {
                source,
                affected_players: RestrictionPlayerScope::SpecificPlayer(player),
                expiry: RestrictionExpiry::EndOfCombat,
                activity: ProhibitedActivity::BlockWithMoreThan { max: 1 },
            } if *source == mirri => Some(*player),
            _ => None,
        })
        .collect()
}

fn resolve_mirri(runner: &mut GameRunner, mirri: ObjectId, opponents: &[PlayerId]) {
    assert_eq!(
        runner.state().stack.len(),
        1,
        "attack queued Mirri's trigger"
    );
    assert_eq!(runner.state().stack[0].source_id, mirri);
    runner.resolve_top();
    assert_priority(runner);
    // CR 109.5 + CR 611.2a: Resolution fixes the affected seats for this combat.
    assert_eq!(capped_players(runner, mirri), opponents);
}

fn reach_blockers(runner: &mut GameRunner, defender: PlayerId, candidates: &[ObjectId]) {
    for _ in 0..8 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.pass_holding_team().expect("pass toward blockers");
    }
    let WaitingFor::DeclareBlockers {
        player,
        valid_blocker_ids,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected a blocker declaration for {defender:?}, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, defender);
    assert!(
        candidates.iter().all(|id| valid_blocker_ids.contains(id)),
        "{valid_blocker_ids:?}"
    );
}

fn reject_blocks(runner: &mut GameRunner, blocks: &[(ObjectId, ObjectId)], reason: &str) {
    let error = runner.declare_blockers(blocks).unwrap_err().to_string();
    assert!(error.contains(reason), "{error}");
}

fn block(runner: &mut GameRunner, blocks: &[(ObjectId, ObjectId)]) {
    let result = runner
        .declare_blockers(blocks)
        .expect("legal blocker declaration");
    assert!(
        result.events.iter().any(|event| matches!(
            event, GameEvent::BlockersDeclared { assignments, .. } if assignments == blocks
        )),
        "{:?}",
        result.events
    );
}

#[test]
fn mirri_limits_each_defender_independently() {
    let mut scenario = table(3);
    let mirri = printed(&mut scenario, P0, MIRRI, Zone::Battlefield);
    let attacker = bear(&mut scenario, P0);
    let p1 = [bear(&mut scenario, P1), bear(&mut scenario, P1)];
    let p2 = [bear(&mut scenario, P2), bear(&mut scenario, P2)];
    let mut runner = scenario.build();

    attack(
        &mut runner,
        &[
            (mirri, AttackTarget::Player(P1)),
            (attacker, AttackTarget::Player(P2)),
        ],
    );
    resolve_mirri(&mut runner, mirri, &[P1, P2]);
    for (defender, blockers, blocked) in [(P1, p1, mirri), (P2, p2, attacker)] {
        reach_blockers(&mut runner, defender, &blockers);
        // CR 509.1b: Each defender may declare one blocker even after another defender did.
        reject_blocks(
            &mut runner,
            &[(blockers[0], blocked), (blockers[1], blocked)],
            BLOCK_CAP,
        );
        block(&mut runner, &[(blockers[0], blocked)]);
    }
    assert_eq!(
        runner
            .state()
            .combat
            .as_ref()
            .unwrap()
            .blocker_to_attacker
            .len(),
        2
    );
}

#[test]
fn mirri_counts_blockers_by_controller_in_two_headed_giant() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 314);
    scenario.at_phase(Phase::PreCombatMain);
    let mirri = printed(&mut scenario, P0, MIRRI, Zone::Battlefield);
    let attacker = bear(&mut scenario, P0);
    let p2 = [bear(&mut scenario, P2), bear(&mut scenario, P2)];
    let p3 = bear(&mut scenario, P3);
    let mut runner = scenario.build();

    attack(
        &mut runner,
        &[
            (mirri, AttackTarget::Player(P2)),
            (attacker, AttackTarget::Player(P3)),
        ],
    );
    resolve_mirri(&mut runner, mirri, &[P2, P3]);
    reach_blockers(&mut runner, P2, &p2);
    // CR 805.10d + CR 509.1b: Blocking attackers aimed at different teammates
    // still spends the same seat's cap.
    reject_blocks(&mut runner, &[(p2[0], mirri), (p2[1], attacker)], BLOCK_CAP);
    block(&mut runner, &[(p2[0], mirri)]);
    reach_blockers(&mut runner, P3, &[p3]);
    block(&mut runner, &[(p3, mirri)]);
    let blockers = &runner.state().combat.as_ref().unwrap().blocker_to_attacker;
    assert_eq!(blockers[&p2[0]], [mirri]);
    assert_eq!(blockers[&p3], [mirri]);
}

#[test]
fn mirri_counts_one_brave_the_sands_blocker_once() {
    let mut scenario = table(2);
    let mirri = printed(&mut scenario, P0, MIRRI, Zone::Battlefield);
    let attacker = bear(&mut scenario, P0);
    printed(&mut scenario, P1, "Brave the Sands", Zone::Battlefield);
    let blocker = bear(&mut scenario, P1);
    let mut runner = scenario.build();

    attack(
        &mut runner,
        &[
            (mirri, AttackTarget::Player(P1)),
            (attacker, AttackTarget::Player(P1)),
        ],
    );
    resolve_mirri(&mut runner, mirri, &[P1]);
    reach_blockers(&mut runner, P1, &[blocker]);
    // CR 509.1a + CR 509.1b: Two assignments by one creature use one slot.
    block(&mut runner, &[(blocker, mirri), (blocker, attacker)]);
    let blockers = &runner.state().combat.as_ref().unwrap().blocker_to_attacker;
    assert_eq!(blockers[&blocker].len(), 2);
}

#[test]
fn mirri_caps_the_maximum_ochran_assassin_block_requirement_score() {
    for attacks_with_mirri in [false, true] {
        let mut scenario = table(2);
        let mirri = printed(&mut scenario, P0, MIRRI, Zone::Battlefield);
        let assassin = printed(&mut scenario, P0, "Ochran Assassin", Zone::Battlefield);
        let blockers = [bear(&mut scenario, P1), bear(&mut scenario, P1)];
        let mut runner = scenario.build();
        let mut attacks = vec![(assassin, AttackTarget::Player(P1))];
        if attacks_with_mirri {
            attacks.push((mirri, AttackTarget::Player(P1)));
        }
        attack(&mut runner, &attacks);
        if attacks_with_mirri {
            resolve_mirri(&mut runner, mirri, &[P1]);
        }
        reach_blockers(&mut runner, P1, &blockers);
        let one = [(blockers[0], assassin)];
        let two = [(blockers[0], assassin), (blockers[1], assassin)];
        // CR 509.1c: Maximize the number of requirements obeyed among legal declarations.
        reject_blocks(&mut runner, &[], "block requirement(s)");
        if attacks_with_mirri {
            reject_blocks(&mut runner, &two, BLOCK_CAP);
            block(&mut runner, &one);
        } else {
            reject_blocks(&mut runner, &one, "block requirement(s)");
            block(&mut runner, &two);
        }
    }
}

#[test]
fn mirri_prunes_ochran_assassin_blocker_search() {
    let mut scenario = table(2);
    let mirri = printed(&mut scenario, P0, MIRRI, Zone::Battlefield);
    let assassin = printed(&mut scenario, P0, "Ochran Assassin", Zone::Battlefield);
    let blockers: [_; 8] = std::array::from_fn(|_| bear(&mut scenario, P1));
    let mut runner = scenario.build();

    attack(
        &mut runner,
        &[
            (mirri, AttackTarget::Player(P1)),
            (assassin, AttackTarget::Player(P1)),
        ],
    );
    resolve_mirri(&mut runner, mirri, &[P1]);
    reach_blockers(&mut runner, P1, &blockers);

    perf_counters::reset();
    let GameAction::DeclareBlockers { assignments } =
        complete_blocker_proposal(runner.state(), P1, &[], CombatTaxPosture::Refuse)
    else {
        panic!("expected a completed blocker proposal");
    };
    let nodes = perf_counters::blocker_requirement_search_nodes();
    // The proposal checks the empty declaration's score and searches again for a witness.
    assert!(
        (1..128).contains(&nodes),
        "blocker search visited {nodes} nodes"
    );
    // CR 509.1b + CR 509.1c: Exactly one block is legal and obeys a requirement.
    assert_eq!(assignments, [(blockers[0], assassin)]);
    block(&mut runner, &assignments);
}

#[test]
fn preferred_blocker_proposal_search_is_bounded_on_a_wide_board() {
    let mut scenario = table(2);
    printed(&mut scenario, P1, "Caverns of Despair", Zone::Battlefield);
    let attackers = [bear(&mut scenario, P0), bear(&mut scenario, P0)];
    let blockers: [_; 30] = std::array::from_fn(|_| bear(&mut scenario, P1));
    let mut runner = scenario.build();

    attack(
        &mut runner,
        &attackers.map(|attacker| (attacker, AttackTarget::Player(P1))),
    );
    reach_blockers(&mut runner, P1, &blockers);

    // CR 509.1b: Caverns of Despair allows two blockers, so the unbounded search
    // would visit 1 + 30 * 2 + C(30, 2) * 2^2 = 1,801 declarations.
    perf_counters::reset();
    let found = find_blocker_proposal(runner.state(), P1, CombatTaxPosture::Refuse, |_| false);
    assert_eq!(found, None);
    assert_eq!(
        perf_counters::preferred_blocker_search_nodes(),
        MAX_PREFERRED_BLOCKER_PROPOSALS as u64
    );
}

#[test]
fn mirri_block_cap_survives_removal_and_expires_before_relentless_assault_combat() {
    let mut scenario = table(2);
    let mirri = printed(&mut scenario, P0, MIRRI, Zone::Battlefield);
    let attacker = printed(&mut scenario, P0, "Leatherback Baloth", Zone::Battlefield);
    let blockers = [bear(&mut scenario, P1), bear(&mut scenario, P1)];
    let murder = printed(&mut scenario, P1, "Murder", Zone::Hand);
    let assault = printed(&mut scenario, P0, "Relentless Assault", Zone::Hand);
    lands(&mut scenario, P0, ManaColor::Red, 4);
    lands(&mut scenario, P1, ManaColor::Black, 3);
    let mut runner = scenario.build();

    attack(
        &mut runner,
        &[
            (mirri, AttackTarget::Player(P1)),
            (attacker, AttackTarget::Player(P1)),
        ],
    );
    resolve_mirri(&mut runner, mirri, &[P1]);
    pass_to(&mut runner, P1);
    runner
        .cast(murder)
        .target_object(mirri)
        .resolve()
        .assert_zone(&[mirri], Zone::Graveyard);
    assert_priority(&runner);
    reach_blockers(&mut runner, P1, &blockers);
    let two = [(blockers[0], attacker), (blockers[1], attacker)];
    reject_blocks(&mut runner, &two, BLOCK_CAP);
    block(&mut runner, &[]);
    let turn = runner.state().turn_number;
    runner.combat_damage();
    runner.advance_to_phase(Phase::PostCombatMain);
    assert_eq!(runner.state().phase, Phase::PostCombatMain);

    // CR 511.2 + CR 500.8: The cap survived its source and expired with the
    // first combat. The second combat must take place in that same turn.
    assert!(capped_players(&runner, mirri).is_empty());
    runner
        .cast(assault)
        .resolve()
        .assert_zone(&[assault], Zone::Graveyard);
    assert_priority(&runner);
    assert!(!runner.state().objects[&attacker].tapped);
    attack(&mut runner, &[(attacker, AttackTarget::Player(P1))]);
    assert_eq!(runner.state().turn_number, turn);
    reach_blockers(&mut runner, P1, &blockers);
    block(&mut runner, &two);
}

#[test]
fn mirri_block_cap_keeps_original_opponents_after_control_changes() {
    let mut scenario = table(3);
    let mirri = printed(&mut scenario, P0, MIRRI, Zone::Battlefield);
    let p1_attacker = bear(&mut scenario, P0);
    let p2_attacker = bear(&mut scenario, P0);
    let p1_blocker = bear(&mut scenario, P1);
    let p2_blockers = [bear(&mut scenario, P2), bear(&mut scenario, P2)];
    let seize = printed(&mut scenario, P2, "Word of Seizing", Zone::Hand);
    lands(&mut scenario, P2, ManaColor::Red, 5);
    let mut runner = scenario.build();

    attack(
        &mut runner,
        &[
            (mirri, AttackTarget::Player(P1)),
            (p1_attacker, AttackTarget::Player(P1)),
            (p2_attacker, AttackTarget::Player(P2)),
        ],
    );
    resolve_mirri(&mut runner, mirri, &[P1, P2]);
    pass_to(&mut runner, P2);
    runner
        .cast(seize)
        .target_object(mirri)
        .resolve()
        .assert_zone(&[seize], Zone::Graveyard);
    assert_priority(&runner);
    assert_eq!(runner.state().objects[&mirri].controller, P2);
    // CR 109.5 + CR 611.2a: Mirri's new controller remains one of the capped opponents.
    assert_eq!(capped_players(&runner, mirri), [P1, P2]);
    reach_blockers(&mut runner, P1, &[p1_blocker]);
    block(&mut runner, &[(p1_blocker, p1_attacker)]);
    reach_blockers(&mut runner, P2, &p2_blockers);
    reject_blocks(
        &mut runner,
        &[(p2_blockers[0], p2_attacker), (p2_blockers[1], p2_attacker)],
        BLOCK_CAP,
    );
    block(&mut runner, &[(p2_blockers[0], p2_attacker)]);
}

fn attack_branch(runner: &GameRunner, attacks: &[(ObjectId, AttackTarget)]) {
    declare(&mut GameRunner::from_state(runner.state().clone()), attacks);
}

fn reject_attacks(runner: &GameRunner, attacks: &[(ObjectId, AttackTarget)], reason: &str) {
    let error = GameRunner::from_state(runner.state().clone())
        .declare_attackers(attacks)
        .unwrap_err()
        .to_string();
    assert!(error.contains(reason), "{error}");
}

#[test]
fn mirri_tapped_attack_cap_protects_only_its_current_controller() {
    let mut scenario = table(3);
    let mirri = printed(&mut scenario, P1, MIRRI, Zone::Battlefield);
    let walker = printed(&mut scenario, P1, "Jace Beleren", Zone::Battlefield);
    let battle = printed(&mut scenario, P0, "Invasion of Zendikar", Zone::Battlefield);
    let dominate = printed(&mut scenario, P2, "Dominate", Zone::Hand);
    lands(&mut scenario, P2, ManaColor::Blue, 6);
    let attackers = [bear(&mut scenario, P0), bear(&mut scenario, P0)];
    let mut runner = scenario.build();
    let siege = runner.state_mut().objects.get_mut(&battle).unwrap();
    siege
        .chosen_attributes
        .retain(|a| !matches!(a, ChosenAttribute::Player(_)));
    siege.chosen_attributes.push(ChosenAttribute::Player(P1));
    assert_eq!(siege.protector(), Some(P1));
    let both = |target| [(attackers[0], target), (attackers[1], target)];
    let mut untapped = GameRunner::from_state(runner.state().clone());
    untapped.advance_to_combat();
    // CR 611.3a + CR 508.1c: The static checks Mirri's current tap state.
    attack_branch(&untapped, &both(AttackTarget::Player(P1)));

    runner.state_mut().objects.get_mut(&mirri).unwrap().tapped = true;
    let mut tapped = GameRunner::from_state(runner.state().clone());
    tapped.advance_to_combat();
    let at_p1 = both(AttackTarget::Player(P1));
    reject_attacks(&tapped, &at_p1, "No more than 1 creature(s) can attack");
    attack_branch(&tapped, &at_p1[..1]);
    // CR 508.1b + CR 310.9b: Players, their planeswalkers, and their protected battles
    // are distinct attack destinations.
    for target in [
        AttackTarget::Player(P2),
        AttackTarget::Planeswalker(walker),
        AttackTarget::Battle(battle),
    ] {
        attack_branch(&tapped, &both(target));
    }

    pass_to(&mut runner, P2);
    runner
        .cast(dominate)
        .x(3)
        .target_object(mirri)
        .resolve()
        .assert_zone(&[dominate], Zone::Graveyard);
    assert_priority(&runner);
    assert_eq!(runner.state().objects[&mirri].controller, P2);
    assert!(runner.state().objects[&mirri].tapped);
    runner.advance_to_combat();
    // CR 109.5 + CR 613.1b: The protection now follows the static's new controller.
    reject_attacks(
        &runner,
        &both(AttackTarget::Player(P2)),
        "No more than 1 creature(s) can attack",
    );
    attack_branch(&runner, &at_p1);
}

#[test]
fn crawlspace_still_limits_attacks_to_its_controller() {
    let mut scenario = table(3);
    printed(&mut scenario, P1, "Crawlspace", Zone::Battlefield);
    let attackers = [
        bear(&mut scenario, P0),
        bear(&mut scenario, P0),
        bear(&mut scenario, P0),
    ];
    let mut runner = scenario.build();
    runner.advance_to_combat();
    let at_p1 = attackers.map(|attacker| (attacker, AttackTarget::Player(P1)));
    // CR 508.1c: The unconditioned sibling retains its two-attacker limit.
    reject_attacks(&runner, &at_p1, "No more than 2 creature(s) can attack");
    attack_branch(&runner, &at_p1[..2]);
    declare(
        &mut runner,
        &attackers.map(|attacker| (attacker, AttackTarget::Player(P2))),
    );
}

#[test]
fn silent_arbiter_still_shares_the_blocker_cap_across_defenders() {
    let mut scenario = table(3);
    printed(&mut scenario, P1, "Silent Arbiter", Zone::Battlefield);
    let viper = printed(&mut scenario, P0, "Broodbirth Viper", Zone::Battlefield);
    let p1_blocker = bear(&mut scenario, P1);
    let p2_blocker = bear(&mut scenario, P2);
    let mut runner = scenario.build();

    // CR 702.116a: Myriad puts a second creature into combat without declaring
    // another attacker under Silent Arbiter's attack cap.
    attack(&mut runner, &[(viper, AttackTarget::Player(P1))]);
    assert_eq!(runner.state().stack[0].source_id, viper);
    runner.resolve_top();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("create the Myriad attacker");
    assert_priority(&runner);
    let copy = runner
        .state()
        .combat
        .as_ref()
        .unwrap()
        .attackers
        .iter()
        .find(|attacker| attacker.attack_target == AttackTarget::Player(P2))
        .expect("the token attacks the second defender")
        .object_id;
    assert!(runner.state().objects[&copy].is_token);

    reach_blockers(&mut runner, P1, &[p1_blocker]);
    block(&mut runner, &[(p1_blocker, viper)]);
    reach_blockers(&mut runner, P2, &[p2_blocker]);
    // CR 509.1b: The first defender's block already fills the global cap.
    reject_blocks(
        &mut runner,
        &[(p2_blocker, copy)],
        "No more than 1 creature(s) can block",
    );
    block(&mut runner, &[]);
}

#[test]
fn vow_of_malice_and_spectral_grasp_protect_the_auras_current_controller() {
    for name in ["Vow of Malice", "Spectral Grasp"] {
        let mut scenario = table(3);
        let aura = printed(&mut scenario, P0, name, Zone::Hand);
        let seize = printed(&mut scenario, P2, "Word of Seizing", Zone::Hand);
        let enchanted = bear(&mut scenario, P1);
        let untouched = bear(&mut scenario, P1);
        let p0_walker = printed(&mut scenario, P0, "Jace Beleren", Zone::Battlefield);
        let p2_walker = printed(&mut scenario, P2, "Jace Beleren", Zone::Battlefield);
        lands(&mut scenario, P0, ManaColor::Black, 3);
        lands(&mut scenario, P0, ManaColor::White, 2);
        lands(&mut scenario, P2, ManaColor::Red, 5);
        scenario.with_library_top(P1, &["Forest"]);
        let mut runner = scenario.build();

        runner
            .cast(aura)
            .target_object(enchanted)
            .resolve()
            .assert_zone(&[aura], Zone::Battlefield);
        assert_priority(&runner);
        assert_eq!(
            runner.state().objects[&aura].attached_to,
            Some(AttachTarget::Object(enchanted))
        );
        runner.advance_to_end_step();
        assert_eq!(runner.state().phase, Phase::End);
        runner.advance_to_phase(Phase::PreCombatMain);
        assert_eq!(runner.state().phase, Phase::PreCombatMain);
        assert_eq!(runner.state().active_player, P1);
        let mut before = GameRunner::from_state(runner.state().clone());
        before.advance_to_combat();
        // CR 109.5 + CR 508.1c: The Aura's current controller and their walker are protected.
        for target in [
            AttackTarget::Player(P0),
            AttackTarget::Planeswalker(p0_walker),
        ] {
            reject_attacks(&before, &[(enchanted, target)], "attack restriction");
        }
        attack_branch(&before, &[(untouched, AttackTarget::Player(P0))]);
        attack_branch(&before, &[(enchanted, AttackTarget::Player(P2))]);

        pass_to(&mut runner, P2);
        runner
            .cast(seize)
            .target_object(aura)
            .resolve()
            .assert_zone(&[seize], Zone::Graveyard);
        assert_priority(&runner);
        assert_eq!(runner.state().objects[&aura].controller, P2);
        assert_eq!(
            runner.state().objects[&aura].attached_to,
            Some(AttachTarget::Object(enchanted))
        );
        runner.advance_to_combat();
        for target in [
            AttackTarget::Player(P2),
            AttackTarget::Planeswalker(p2_walker),
        ] {
            reject_attacks(&runner, &[(enchanted, target)], "attack restriction");
        }
        attack_branch(&runner, &[(enchanted, AttackTarget::Player(P0))]);
        attack_branch(
            &runner,
            &[(enchanted, AttackTarget::Planeswalker(p0_walker))],
        );
    }
}

#[test]
fn sphinxs_decree_preserves_each_opponents_next_turn_expiry() {
    let mut scenario = table(3);
    let decree = printed(&mut scenario, P0, "Sphinx's Decree", Zone::Hand);
    for _ in 0..2 {
        printed(&mut scenario, P0, "Plains", Zone::Battlefield);
    }
    let [p1_opts, p2_opts] = [P1, P2].map(|player| {
        printed(&mut scenario, player, "Island", Zone::Battlefield);
        for _ in 0..3 {
            printed(&mut scenario, player, "Island", Zone::Library);
        }
        [(); 2].map(|()| printed(&mut scenario, player, "Opt", Zone::Hand))
    });
    printed(&mut scenario, P0, "Plains", Zone::Library);
    let mut runner = scenario.build();
    runner
        .cast(decree)
        .resolve()
        .assert_zone(&[decree], Zone::Graveyard);
    assert_priority(&runner);

    // CR 109.5 + CR 514.2: Each pre-armed prohibition is keyed to that opponent's cleanup.
    let restrictions: Vec<_> = runner
        .state()
        .restrictions
        .iter()
        .filter_map(|restriction| match restriction {
            GameRestriction::ProhibitActivity {
                source,
                activity:
                    ProhibitedActivity::CastSpells {
                        spell_filter: Some(_),
                    },
                affected_players: RestrictionPlayerScope::SpecificPlayer(affected),
                expiry: RestrictionExpiry::UntilEndOfNextTurnOf { player },
            } if *source == decree => Some((*affected, *player)),
            _ => None,
        })
        .collect();
    assert_eq!(restrictions, [(P1, P1), (P2, P2)]);

    let resolve_opt = |runner: &mut GameRunner, player, opt| {
        pass_to(runner, player);
        let outcome = runner.cast(opt).resolve();
        outcome.assert_zone(&[opt], Zone::Graveyard);
        outcome.assert_hand_drawn(player, 1);
        assert_priority(runner);
    };

    for (opponent, opts) in [(P1, p1_opts), (P2, p2_opts)] {
        assert_eq!(runner.state().active_player, P0);
        resolve_opt(&mut runner, opponent, opts[0]);
    }

    for (opponent, opt) in [(P1, p1_opts[1]), (P2, p2_opts[1])] {
        runner.advance_to_end_step();
        assert_eq!(runner.state().phase, Phase::End);
        runner.advance_to_phase(Phase::PreCombatMain);
        assert_eq!(runner.state().phase, Phase::PreCombatMain);
        assert_eq!(runner.state().active_player, opponent);
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: opponent }
        );
        let cast = runner.act(GameAction::CastSpell {
            object_id: opt,
            card_id: runner.state().objects[&opt].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        });
        assert!(
            matches!(
                &cast,
                Err(EngineError::ActionNotAllowed(reason))
                    if reason == "A temporary effect prevents you from casting spells this turn"
            ),
            "Decree must prevent {opponent:?} from casting Opt during their own turn"
        );
        assert_eq!(runner.state().objects[&opt].zone, Zone::Hand);
    }

    resolve_opt(&mut runner, P1, p1_opts[1]);

    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P0);
    resolve_opt(&mut runner, P2, p2_opts[1]);
}

const DESERT_NOMADS_ORACLE: &str =
    "Desertwalk\nPrevent all damage that would be dealt to this creature by Deserts.";

/// CR 805.10d + CR 702.14c: P0 attacks P2 with a desertwalker and P3 with a plain
/// bear, so P3 — P2's teammate — receives a live declaration of its own.
/// `desert_owner` controls the only Desert on the board. Returns the runner, P3's
/// blocking bear, and the desertwalker it is trying to block.
fn two_headed_giant_desertwalk(desert_owner: PlayerId) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 314);
    scenario.at_phase(Phase::PreCombatMain);
    // The curated fixture has no Desert Nomads, so the attacker is built from its
    // printed Oracle text, verbatim.
    let nomads = scenario
        .add_creature_from_oracle(P0, "Desert Nomads", 2, 2, DESERT_NOMADS_ORACLE)
        .id();
    let teammate_attacker = bear(&mut scenario, P0);
    let blocker = bear(&mut scenario, P3);
    printed(&mut scenario, desert_owner, "Desert", Zone::Battlefield);
    let mut runner = scenario.build();

    attack(
        &mut runner,
        &[
            (nomads, AttackTarget::Player(P2)),
            (teammate_attacker, AttackTarget::Player(P3)),
        ],
    );
    // P2 controls no creature, so `run_auto_pass_loop` auto-submits its empty
    // declaration and P3 receives the only live prompt.
    (runner, blocker, nomads)
}

/// CR 702.14c + CR 805.10e: landwalk reads the player the attacker is attacking,
/// not the controller of the creature that wants to block. Only P3 — the blocking
/// teammate — controls a Desert, so the block is legal and both gates agree.
#[test]
fn desertwalk_accepts_a_blocking_teammates_block_when_only_they_have_a_desert() {
    let (mut runner, p3_bear, nomads) = two_headed_giant_desertwalk(P3);
    assert!(
        can_block_pair(runner.state(), p3_bear, nomads),
        "pairwise gate: a Desert in the blocker's own seat must not stop a block \
         against the teammate"
    );
    reach_blockers(&mut runner, P3, &[p3_bear]);
    block(&mut runner, &[(p3_bear, nomads)]);
    let blockers = &runner.state().combat.as_ref().unwrap().blocker_to_attacker;
    assert_eq!(blockers[&p3_bear], [nomads]);
}

/// CR 702.14c + CR 805.10e: the mirror direction. Only P2 — the player the
/// desertwalker is attacking — controls a Desert, so the identical assignment is
/// illegal and both gates say so.
#[test]
fn desertwalk_rejects_the_block_when_the_attacked_player_has_a_desert() {
    let (mut runner, p3_bear, nomads) = two_headed_giant_desertwalk(P2);
    assert!(
        !can_block_pair(runner.state(), p3_bear, nomads),
        "pairwise gate: the attacked player's Desert makes the desertwalker unblockable"
    );
    // The other attacker keeps P3's blocker eligible. The submitted Nomads pair is illegal.
    reach_blockers(&mut runner, P3, &[]);
    reject_blocks(
        &mut runner,
        &[(p3_bear, nomads)],
        "landwalk: defending player controls a matching land",
    );
}
