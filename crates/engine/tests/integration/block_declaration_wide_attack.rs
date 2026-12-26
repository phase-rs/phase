//! CR 509.1a + CR 509.1c: declaring blocks against a wide attack when a creature
//! can block any number of attackers. Such a creature has `2^N` possible
//! declarations against `N` attackers, so nothing on the way from the prompt to the
//! settled declaration may list them. Work is asserted through the engine's
//! counters at an attacker count where listing them still finishes.
//!
//! Printed Oracle text (reminder text omitted) for every rules-bearing creature;
//! Bears and Insects are vanilla load.

use std::time::Instant;

use engine::ai_support::{legal_actions, legal_actions_for_viewer};
use engine::game::combat::AttackTarget;
use engine::game::effects::attach::attach_to;
use engine::game::engine::{apply, EngineError};
use engine::game::perf_counters;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const PALACE_GUARD: &str = "This creature can block any number of creatures.";
const TAUNTING_ELF: &str = "All creatures able to block this creature do so.";
const BRAVE_THE_SANDS: &str = "Creatures you control have vigilance.\nEach creature you control can block an additional creature each combat.";
const CAVERNS_OF_DESPAIR: &str = "No more than two creatures can attack each combat.\nNo more than two creatures can block each combat.";
const WATCHDOG: &str = "This creature blocks each combat if able.\nAs long as this creature is untapped, all creatures attacking you get -1/-0.";
const OPPRESSIVE_RAYS: &str = "Enchant creature\nEnchanted creature can't attack or block unless its controller pays {3}.\nActivated abilities of enchanted creature cost {3} more to activate.";
const GAEAS_PROTECTOR: &str = "This creature must be blocked if able.";
const GOBLIN_WAR_DRUMS: &str = "Creatures you control have menace.";
const TROMOKRATIS: &str = "Tromokratis has hexproof unless it's attacking or blocking.\nTromokratis can't be blocked unless all creatures defending player controls block it.";

/// `2^16` declarations: enough to fail the counter checks, few enough to finish.
const WIDE: usize = 16;

/// The most work a wide declaration may take, menace included: far below `2^WIDE`.
const SMALL: u64 = 1000;

fn palace_guard(sc: &mut GameScenario, player: PlayerId) -> ObjectId {
    sc.add_creature_from_oracle(player, "Palace Guard", 1, 4, PALACE_GUARD)
        .id()
}

fn bear(sc: &mut GameScenario, player: PlayerId) -> ObjectId {
    sc.add_creature(player, "Bear", 2, 2).id()
}

fn insects(sc: &mut GameScenario, count: usize) -> Vec<ObjectId> {
    (0..count)
        .map(|_| sc.add_creature(P0, "Insect", 1, 1).id())
        .collect()
}

fn taunting_elf(sc: &mut GameScenario) -> ObjectId {
    sc.add_creature_from_oracle(P0, "Taunting Elf", 0, 1, TAUNTING_ELF)
        .id()
}

/// Attack `defender` with everything in `attackers` and stop at the first block
/// declaration.
fn attack(sc: GameScenario, attackers: &[(ObjectId, PlayerId)]) -> GameRunner {
    attack_with(sc.build(), attackers)
}

fn attack_with(mut runner: GameRunner, attackers: &[(ObjectId, PlayerId)]) -> GameRunner {
    for _ in 0..64 {
        match runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => return runner,
            WaitingFor::DeclareAttackers { .. } => {
                let attacks = attackers
                    .iter()
                    .map(|&(attacker, defender)| (attacker, AttackTarget::Player(defender)))
                    .collect();
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks,
                        bands: vec![],
                    })
                    .expect("the attack is legal");
            }
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("the holder passes");
            }
            ref other => panic!("unexpected prompt {other:?}"),
        }
    }
    panic!("did not reach declare blockers");
}

fn at_main(format: FormatConfig, players: u8) -> GameScenario {
    let mut sc = GameScenario::new_with_format(format, players, 42);
    sc.at_phase(Phase::PreCombatMain);
    sc
}

fn all_at(attackers: &[ObjectId], defender: PlayerId) -> Vec<(ObjectId, PlayerId)> {
    attackers
        .iter()
        .map(|&attacker| (attacker, defender))
        .collect()
}

/// Declare `blocks` on a copy of the game, so one board can judge many of them.
fn declare(
    runner: &GameRunner,
    player: PlayerId,
    blocks: &[(ObjectId, ObjectId)],
) -> Result<(), EngineError> {
    let mut state = runner.state().clone();
    apply(
        &mut state,
        player,
        GameAction::DeclareBlockers {
            assignments: blocks.to_vec(),
        },
    )
    .map(|_| ())
}

fn blocks(blocker: ObjectId, attackers: &[ObjectId]) -> Vec<(ObjectId, ObjectId)> {
    attackers
        .iter()
        .map(|&attacker| (blocker, attacker))
        .collect()
}

/// Run `work` and check that it neither listed a wide blocker's declarations nor
/// walked them one step at a time.
fn assert_small_work<T>(what: &str, work: impl FnOnce() -> T) -> T {
    assert_bounded_work(what, SMALL, work)
}

/// Search-step bound for one seat's `legal_actions` or `apply` on the lured
/// Two-Headed Giant boards: four times one search's 1,024-step budget. Those
/// steps run several bounded searches (the team solver, the teammate check and
/// the seat's own searches); the largest measured is 1,525 (8 Elves, two Bears
/// per seat). Listing a wide blocker's declarations would take millions.
const TEAM_STEPS: u64 = 4096;

/// [`assert_small_work`] with an explicit search-step bound.
fn assert_bounded_work<T>(what: &str, step_limit: u64, work: impl FnOnce() -> T) -> T {
    perf_counters::reset();
    let nodes_before = perf_counters::blocker_requirement_search_nodes();
    let result = work();
    let snapshot = perf_counters::snapshot();
    let listed = snapshot.block_declaration_subset_choices_built;
    let nodes = perf_counters::blocker_requirement_search_nodes() - nodes_before;
    assert!(listed < SMALL, "{what} listed {listed} declarations");
    assert!(nodes < step_limit, "{what} took {nodes} search steps");
    assert_eq!(
        snapshot.block_completion_search_exhaustions, 0,
        "{what} gave up"
    );
    result
}

/// Opening the block prompt is enough to ask for the legal actions, for a human
/// or the AI, with no block requirement in play.
#[test]
fn palace_guard_prompt_lists_no_declarations() {
    let mut sc = at_main(FormatConfig::standard(), 2);
    let attackers = insects(&mut sc, WIDE);
    let guard = palace_guard(&mut sc, P1);
    let runner = attack(sc, &all_at(&attackers, P1));

    let actions = assert_small_work("legal_actions", || legal_actions(runner.state()));
    assert!(actions.contains(&GameAction::DeclareBlockers {
        assignments: vec![(guard, attackers[WIDE - 1])],
    }));
    let viewed = assert_small_work("legal_actions_for_viewer", || {
        legal_actions_for_viewer(runner.state(), P1).0
    });
    assert!(!viewed.is_empty());
    assert_small_work("blocking everything", || {
        declare(&runner, P1, &blocks(guard, &attackers))
    })
    .expect("Palace Guard blocks all sixteen attackers");
}

/// CR 509.1c: one attacker that must be blocked, last in line behind fifteen that
/// need not be.
#[test]
fn palace_guard_must_block_the_one_taunting_elf() {
    let mut sc = at_main(FormatConfig::standard(), 2);
    let mut attackers = insects(&mut sc, WIDE - 1);
    let elf = taunting_elf(&mut sc);
    attackers.push(elf);
    let guard = palace_guard(&mut sc, P1);
    let runner = attack(sc, &all_at(&attackers, P1));

    let actions = assert_small_work("legal_actions", || legal_actions(runner.state()));
    assert!(
        actions.iter().all(|action| matches!(
            action,
            GameAction::DeclareBlockers { assignments } if assignments.contains(&(guard, elf))
        )),
        "every offered declaration blocks the Elf: {actions:?}"
    );
    // Offering no declaration at all is the stall this fix removes, so the
    // check above must not pass on an empty list: an offered block on the Elf
    // must exist and be accepted.
    let offered = actions
        .iter()
        .find_map(|action| match action {
            GameAction::DeclareBlockers { assignments } => Some(assignments.clone()),
            _ => None,
        })
        .expect("the engine offers at least one block declaration");
    assert_small_work("declaring the offered block", || {
        declare(&runner, P1, &offered)
    })
    .expect("the offered block on the Elf is accepted");
    for (blocked, legal) in [
        (vec![], false),
        (blocks(guard, &attackers[..WIDE - 1]), false),
        (blocks(guard, &[elf]), true),
        (blocks(guard, &[attackers[0], elf]), true),
        (blocks(guard, &attackers), true),
    ] {
        let verdict = assert_small_work("declaring", || declare(&runner, P1, &blocked));
        assert_eq!(verdict.is_ok(), legal, "{} blocks", blocked.len());
    }
}

/// CR 509.1c: sixteen requirements on one creature that can obey them all.
#[test]
fn palace_guard_must_block_every_taunting_elf() {
    let mut sc = at_main(FormatConfig::standard(), 2);
    let elves: Vec<ObjectId> = (0..WIDE).map(|_| taunting_elf(&mut sc)).collect();
    let guard = palace_guard(&mut sc, P1);
    let runner = attack(sc, &all_at(&elves, P1));

    assert_small_work("blocking fifteen", || {
        declare(&runner, P1, &blocks(guard, &elves[1..]))
    })
    .expect_err("the sixteenth Elf can be blocked too");
    assert_small_work("blocking sixteen", || {
        declare(&runner, P1, &blocks(guard, &elves))
    })
    .expect("all sixteen requirements are obeyed");
}

/// CR 509.1a + CR 509.1c: creatures that block one attacker each, offered two they
/// must block. They can only split between the two, and finding that out must not
/// walk every way to split ten creatures.
#[test]
fn ordinary_blockers_share_two_taunting_elves() {
    let mut sc = at_main(FormatConfig::standard(), 2);
    let elves = [taunting_elf(&mut sc), taunting_elf(&mut sc)];
    let guard = palace_guard(&mut sc, P1);
    let bears: Vec<ObjectId> = (0..10).map(|_| bear(&mut sc, P1)).collect();
    let runner = attack(sc, &all_at(&elves, P1));

    let mut all = blocks(guard, &elves);
    all.extend(
        bears
            .iter()
            .enumerate()
            .map(|(index, &bear)| (bear, elves[index % 2])),
    );
    assert_small_work("every creature blocking", || declare(&runner, P1, &all))
        .expect("twelve requirements are obeyed");
    assert_small_work("one Bear idle", || {
        declare(&runner, P1, &all[..all.len() - 1])
    })
    .expect_err("the idle Bear could block an Elf");
}

/// CR 509.1b + CR 702.111b + CR 509.1c: menace makes a lone block illegal, so the
/// requirement to make it is not obtainable; with a Bear to help, one Elf is.
#[test]
fn menace_limits_what_taunting_elves_can_demand() {
    for (helped, required) in [(false, 0), (true, 2)] {
        let mut sc = at_main(FormatConfig::standard(), 2);
        sc.add_enchantment_from_oracle(P0, "Goblin War Drums", GOBLIN_WAR_DRUMS);
        let elves: Vec<ObjectId> = (0..WIDE).map(|_| taunting_elf(&mut sc)).collect();
        let guard = palace_guard(&mut sc, P1);
        let helper = helped.then(|| bear(&mut sc, P1));
        let runner = attack(sc, &all_at(&elves, P1));

        assert_small_work("a lone block", || {
            declare(&runner, P1, &blocks(guard, &elves[..1]))
        })
        .expect_err("a menace attacker needs two blockers");
        let nothing = assert_small_work("no block", || declare(&runner, P1, &[]));
        assert_eq!(nothing.is_ok(), required == 0);
        if let Some(helper) = helper {
            assert_small_work("the pair", || {
                declare(&runner, P1, &[(guard, elves[3]), (helper, elves[3])])
            })
            .expect("two requirements are the most obtainable");
        }
    }
}

/// CR 509.1b + CR 509.1c: Tromokratis is blocked by every creature its defender
/// controls or by none, next to fourteen attackers and an Elf.
#[test]
fn tromokratis_is_blocked_by_all_or_none() {
    let mut sc = at_main(FormatConfig::standard(), 2);
    let mut attackers = insects(&mut sc, WIDE - 2);
    let elf = taunting_elf(&mut sc);
    let tromokratis = sc
        .add_creature_from_oracle(P0, "Tromokratis", 8, 8, TROMOKRATIS)
        .id();
    attackers.extend([elf, tromokratis]);
    let guards = [palace_guard(&mut sc, P1), palace_guard(&mut sc, P1)];
    let runner = attack(sc, &all_at(&attackers, P1));

    let both_elf = vec![(guards[0], elf), (guards[1], elf)];
    let mut one_on_tromokratis = both_elf.clone();
    one_on_tromokratis.push((guards[0], tromokratis));
    let mut both_on_tromokratis = one_on_tromokratis.clone();
    both_on_tromokratis.push((guards[1], tromokratis));
    for (blocked, legal) in [
        (&both_elf, true),
        (&one_on_tromokratis, false),
        (&both_on_tromokratis, true),
    ] {
        let verdict = assert_small_work("declaring", || declare(&runner, P1, blocked));
        assert_eq!(verdict.is_ok(), legal, "{blocked:?}");
    }
}

/// CR 802.4a: with two defending players, each answers only for the attackers
/// aimed at them.
#[test]
fn each_defender_in_a_four_player_game_answers_for_their_own_attackers() {
    let mut sc = at_main(FormatConfig::free_for_all(), 4);
    let at_p1 = insects(&mut sc, WIDE);
    let mut at_p2 = insects(&mut sc, WIDE - 1);
    let elf = taunting_elf(&mut sc);
    at_p2.push(elf);
    let first = palace_guard(&mut sc, P1);
    let second = palace_guard(&mut sc, P2);
    let mut attackers = all_at(&at_p1, P1);
    attackers.extend(all_at(&at_p2, P2));
    let mut runner = attack(sc, &attackers);

    let declare_now = |runner: &mut GameRunner, player, assignments: Vec<_>| {
        apply(
            runner.state_mut(),
            player,
            GameAction::DeclareBlockers { assignments },
        )
        .map(|_| ())
    };
    assert_small_work("P1's actions", || legal_actions(runner.state()));
    declare_now(&mut runner, P1, blocks(first, &[elf])).expect_err("the Elf attacks P2");
    assert_small_work("P1 declining", || declare_now(&mut runner, P1, vec![]))
        .expect("nothing attacking P1 must be blocked");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { player, .. } if player == P2
    ));
    assert_small_work("P2's actions", || legal_actions(runner.state()));
    declare_now(&mut runner, P2, vec![]).expect_err("P2 can block the Elf");
    assert_small_work("P2 blocking", || {
        declare_now(&mut runner, P2, blocks(second, &at_p2))
    })
    .expect("P2 blocks everything aimed at them");
}

/// CR 805.10d + CR 702.111b + CR 509.1c: eight menace Elves attack a team that can
/// put only two blockers on one Elf, plus one more pair if the teammate's single
/// Bear finishes it. The first teammate must obey three requirements, and may
/// leave the second Elf for the other teammate to finish.
#[test]
fn shared_team_counts_the_one_floor_a_teammate_can_finish() {
    let mut sc = at_main(FormatConfig::two_headed_giant(), 4);
    sc.add_enchantment_from_oracle(P0, "Goblin War Drums", GOBLIN_WAR_DRUMS);
    let elves: Vec<ObjectId> = (0..8).map(|_| taunting_elf(&mut sc)).collect();
    let guard = palace_guard(&mut sc, P2);
    let helper = bear(&mut sc, P2);
    let teammate = bear(&mut sc, P3);
    let mut runner = attack(sc, &all_at(&elves, P2));

    let nodes_before = perf_counters::blocker_requirement_search_nodes();
    declare(&runner, P2, &[]).expect_err("two Elves can be blocked");
    let nodes = perf_counters::blocker_requirement_search_nodes() - nodes_before;
    assert!(nodes < 4096, "declining took {nodes} search steps");
    declare(
        &runner,
        P2,
        &[
            (guard, elves[0]),
            (guard, elves[1]),
            (guard, elves[2]),
            (helper, elves[0]),
        ],
    )
    .expect_err("P3's one Bear can't finish two Elves");
    let first = [(guard, elves[0]), (helper, elves[0]), (guard, elves[1])];
    for (player, assignments) in [(P2, first.to_vec()), (P3, vec![(teammate, elves[1])])] {
        apply(
            runner.state_mut(),
            player,
            GameAction::DeclareBlockers { assignments },
        )
        .expect("the team's combined block is legal");
    }
    let combat = runner.state().combat.as_ref().expect("combat continues");
    for elf in &elves[..2] {
        assert_eq!(combat.blocker_assignments[elf].len(), 2);
    }
}

/// CR 805.10d + CR 509.1c + CR 702.111b: four menace Taunting Elves attack the
/// team. P2's Palace Guard and two Bears, joining P3's two Bears, can put the
/// Guard and a Bear on every Elf, so P2 may neither decline to block nor block
/// with only the Guard: P2's own Bears are lured as well.
#[test]
fn shared_team_first_declaration_cannot_ignore_its_own_lured_creatures() {
    let mut sc = at_main(FormatConfig::two_headed_giant(), 4);
    sc.add_enchantment_from_oracle(P0, "Goblin War Drums", GOBLIN_WAR_DRUMS);
    let elves: Vec<ObjectId> = (0..4).map(|_| taunting_elf(&mut sc)).collect();
    let guard = palace_guard(&mut sc, P2);
    let own = [bear(&mut sc, P2), bear(&mut sc, P2)];
    let teammate = [bear(&mut sc, P3), bear(&mut sc, P3)];
    let mut runner = attack(sc, &all_at(&elves, P2));

    let none = declare(&runner, P2, &[]).expect_err("P2 can block the Elves");
    assert!(
        none.to_string().contains("block requirement(s)"),
        "expected a requirement rejection for declining, got: {none}"
    );
    let guard_only =
        declare(&runner, P2, &blocks(guard, &elves)).expect_err("P2's two Bears can still block");
    assert!(
        guard_only
            .to_string()
            .contains("must be blocked by 2 or more creatures"),
        "the Guard alone leaves every Elf one blocker short of menace, got: {guard_only}"
    );

    let mut first = blocks(guard, &elves);
    first.push((own[0], elves[0]));
    first.push((own[1], elves[1]));
    let second = [(teammate[0], elves[2]), (teammate[1], elves[3])];
    for (player, assignments) in [(P2, first), (P3, second.to_vec())] {
        apply(
            runner.state_mut(),
            player,
            GameAction::DeclareBlockers { assignments },
        )
        .expect("the team's combined block is legal");
    }
    let combat = runner.state().combat.as_ref().expect("combat continues");
    for elf in &elves {
        assert_eq!(combat.blocker_assignments[elf].len(), 2);
    }
}

/// CR 805.10d + CR 509.1c + CR 702.111b: the same lure still binds P2 even when
/// P3 also has a Palace Guard that could cover every Elf.
#[test]
fn shared_team_first_declaration_cannot_ignore_its_own_lured_creatures_teammate_guard() {
    let mut sc = at_main(FormatConfig::two_headed_giant(), 4);
    sc.add_enchantment_from_oracle(P0, "Goblin War Drums", GOBLIN_WAR_DRUMS);
    let elves: Vec<ObjectId> = (0..4).map(|_| taunting_elf(&mut sc)).collect();
    let guard = palace_guard(&mut sc, P2);
    let own = [bear(&mut sc, P2), bear(&mut sc, P2)];
    let teammate_guard = palace_guard(&mut sc, P3);
    let teammate = [bear(&mut sc, P3), bear(&mut sc, P3)];
    let mut runner = attack(sc, &all_at(&elves, P2));

    let none = declare(&runner, P2, &[]).expect_err("P2 can block the Elves");
    assert!(
        none.to_string().contains("block requirement(s)"),
        "expected a requirement rejection for declining, got: {none}"
    );
    let guard_only =
        declare(&runner, P2, &blocks(guard, &elves)).expect_err("P2's two Bears can still block");
    assert!(
        guard_only.to_string().contains("block requirement(s)"),
        "expected a requirement rejection for the Guard alone, got: {guard_only}"
    );

    let mut first = blocks(guard, &elves);
    first.push((own[0], elves[0]));
    first.push((own[1], elves[1]));
    let mut second = blocks(teammate_guard, &elves);
    second.push((teammate[0], elves[2]));
    second.push((teammate[1], elves[3]));
    for (player, assignments) in [(P2, first), (P3, second)] {
        apply(
            runner.state_mut(),
            player,
            GameAction::DeclareBlockers { assignments },
        )
        .expect("the team's combined block is legal");
    }
    let combat = runner.state().combat.as_ref().expect("combat continues");
    for elf in &elves {
        assert!(
            combat.blocker_assignments[elf].len() >= 2,
            "every Elf must end with at least two blockers"
        );
    }
}

/// CR 509.1b + CR 509.1c: with room for two blockers, the two creatures that must
/// block are worth more than any Bear, however many Bears could take their place.
#[test]
fn a_cap_on_blockers_leaves_room_for_the_most_requirements() {
    let mut sc = at_main(FormatConfig::standard(), 2);
    let elves = [taunting_elf(&mut sc), taunting_elf(&mut sc)];
    sc.add_enchantment_from_oracle(P0, "Caverns of Despair", CAVERNS_OF_DESPAIR);
    sc.add_enchantment_from_oracle(P1, "Brave the Sands", BRAVE_THE_SANDS);
    let bears: Vec<ObjectId> = (0..20).map(|_| bear(&mut sc, P1)).collect();
    let dogs = [0, 1].map(|_| {
        sc.add_creature_from_oracle(P1, "Watchdog", 1, 2, WATCHDOG)
            .id()
    });
    let runner = attack(sc, &all_at(&elves, P1));

    for (pair, legal) in [
        (dogs, true),
        ([bears[0], dogs[0]], false),
        ([bears[0], bears[1]], false),
    ] {
        let blocked: Vec<_> = pair
            .iter()
            .flat_map(|&blocker| blocks(blocker, &elves))
            .collect();
        let verdict = assert_small_work("declaring", || declare(&runner, P1, &blocked));
        assert_eq!(verdict.is_ok(), legal, "{blocked:?}");
    }
}

/// CR 805.10d + CR 509.1f: a teammate's creatures that nobody can pay to block with
/// don't help, so what P2's own creatures can do together is still required.
#[test]
fn a_teammate_who_cannot_pay_does_not_hide_the_requirements() {
    let mut sc = at_main(FormatConfig::two_headed_giant(), 4);
    sc.add_enchantment_from_oracle(P0, "Goblin War Drums", GOBLIN_WAR_DRUMS);
    let elves: Vec<ObjectId> = (0..6).map(|_| taunting_elf(&mut sc)).collect();
    let guard = palace_guard(&mut sc, P2);
    let bears = [bear(&mut sc, P2), bear(&mut sc, P2)];
    let rays: Vec<(ObjectId, ObjectId)> = (0..3)
        .map(|_| {
            let host = bear(&mut sc, P3);
            let mut aura = sc.add_enchantment_from_oracle(P0, "Oppressive Rays", OPPRESSIVE_RAYS);
            aura.with_subtypes(vec!["Aura"]);
            (aura.id(), host)
        })
        .collect();
    let mut runner = sc.build();
    for (aura, host) in rays {
        attach_to(runner.state_mut(), aura, host);
        assert!(runner.state().objects[&aura].attached_to.is_some());
    }
    let runner = attack_with(runner, &all_at(&elves, P2));

    let pairs = [(guard, elves[0]), (bears[0], elves[0])];
    let both = [pairs[0], pairs[1], (guard, elves[1]), (bears[1], elves[1])];
    for (blocked, legal) in [(&both[..0], false), (&both[..2], false), (&both[..], true)] {
        let verdict = declare(&runner, P2, blocked);
        assert_eq!(verdict.is_ok(), legal, "{blocked:?}: {verdict:?}");
    }
}

/// CR 509.1c + CR 702.111b: under Goblin War Drums every attacker needs two
/// blockers. Palace Guard and one Bear on each of four Taunting Elves obeys eight
/// requirements. Spending a Bear on a Gaea's Protector, attacking first, obeys
/// seven and is refused, however many Elves and Bears there are.
#[test]
fn menace_attackers_that_must_be_blocked_take_the_most_requirements() {
    for (protectors, elves, bears) in [(2, 9, 4), (3, 13, 7)] {
        let mut sc = at_main(FormatConfig::standard(), 2);
        sc.add_enchantment_from_oracle(P0, "Goblin War Drums", GOBLIN_WAR_DRUMS);
        let first: Vec<ObjectId> = (0..protectors)
            .map(|_| {
                sc.add_creature_from_oracle(P0, "Gaea's Protector", 4, 2, GAEAS_PROTECTOR)
                    .id()
            })
            .collect();
        let line: Vec<ObjectId> = (0..elves).map(|_| taunting_elf(&mut sc)).collect();
        let guard = palace_guard(&mut sc, P1);
        let own: Vec<ObjectId> = (0..bears).map(|_| bear(&mut sc, P1)).collect();
        let mut attackers = first.clone();
        attackers.extend(&line);
        let runner = attack(sc, &all_at(&attackers, P1));

        let best: Vec<_> = own
            .iter()
            .zip(&line)
            .flat_map(|(&bear, &elf)| [(guard, elf), (bear, elf)])
            .collect();
        let mut short = vec![(guard, first[0]), (own[0], first[0])];
        short.extend(best[2..].iter().copied());
        // The verdict is checked before the work it took.
        assert_small_work("judging the short block", || {
            let verdict = declare(&runner, P1, &short);
            assert!(
                verdict.is_err(),
                "{protectors} Protectors, {elves} Elves, {bears} Bears: the short block was accepted"
            );
        });
        assert_small_work("judging the best block", || declare(&runner, P1, &best))
            .expect("the best block is legal");
    }
}

struct LuredTeamBoard {
    runner: GameRunner,
    elves: Vec<ObjectId>,
    guard: ObjectId,
    own_bears: Vec<ObjectId>,
    teammate_bears: Vec<ObjectId>,
    teammate_guard: Option<ObjectId>,
}

fn lured_team_board(elves: usize, bears: usize, teammate_guard: bool) -> LuredTeamBoard {
    let mut sc = at_main(FormatConfig::two_headed_giant(), 4);
    sc.add_enchantment_from_oracle(P0, "Goblin War Drums", GOBLIN_WAR_DRUMS);
    let elves: Vec<ObjectId> = (0..elves).map(|_| taunting_elf(&mut sc)).collect();
    let guard = palace_guard(&mut sc, P2);
    let own_bears: Vec<ObjectId> = (0..bears).map(|_| bear(&mut sc, P2)).collect();
    let teammate_bears: Vec<ObjectId> = (0..bears).map(|_| bear(&mut sc, P3)).collect();
    let teammate_guard = teammate_guard.then(|| palace_guard(&mut sc, P3));
    let runner = attack(sc, &all_at(&elves, P2));
    LuredTeamBoard {
        runner,
        elves,
        guard,
        own_bears,
        teammate_bears,
        teammate_guard,
    }
}

fn lured_board_label(elves: usize, bears: usize, teammate_guard: bool) -> String {
    format!("{elves} Elves, {bears} Bears per seat, teammate Guard: {teammate_guard}")
}

#[derive(Clone, Copy)]
enum StepTiming {
    Silent,
    SmallWork,
    Measure,
}

fn timed_step<T>(board: &str, step: &str, timing: StepTiming, work: impl FnOnce() -> T) -> T {
    match timing {
        StepTiming::Silent => work(),
        StepTiming::SmallWork => assert_bounded_work(&format!("{board}: {step}"), TEAM_STEPS, work),
        StepTiming::Measure => {
            let start = Instant::now();
            let result = work();
            eprintln!("{board}: {step} took {:?}", start.elapsed());
            result
        }
    }
}

fn declare_engine_proposals(board: &mut LuredTeamBoard, board_label: &str, timing: StepTiming) {
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::DeclareBlockers { player, .. } if player == P2
        ),
        "{board_label}: expected P2 to declare blockers, got {:?}",
        board.runner.state().waiting_for
    );
    declare_engine_proposal(board, board_label, P2, timing);
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::DeclareBlockers { player, .. } if player == P3
        ),
        "{board_label}: expected P3 to declare blockers, got {:?}",
        board.runner.state().waiting_for
    );
    declare_engine_proposal(board, board_label, P3, timing);
    assert!(
        !matches!(
            board.runner.state().waiting_for,
            WaitingFor::DeclareBlockers { player, .. } if player == P2 || player == P3
        ),
        "{board_label}: still declaring blockers after P3: {:?}",
        board.runner.state().waiting_for
    );
}

fn declare_engine_proposal(
    board: &mut LuredTeamBoard,
    board_label: &str,
    player: PlayerId,
    timing: StepTiming,
) {
    let result = timed_step(
        board_label,
        &format!("{player:?} legal_actions + apply"),
        timing,
        || {
            let actions = legal_actions(board.runner.state());
            let action = actions
                .into_iter()
                .find(|action| matches!(action, GameAction::DeclareBlockers { .. }))
                .unwrap_or_else(|| {
                    panic!("{board_label}: {player:?} has no DeclareBlockers proposal")
                });
            apply(board.runner.state_mut(), player, action)
        },
    );
    result.unwrap_or_else(|error| {
        panic!("{board_label}: {player:?}'s first DeclareBlockers proposal was refused: {error}")
    });
}

/// A team block split by seat: the declaring player's half and the teammate's.
struct TeamBlock {
    own: Vec<(ObjectId, ObjectId)>,
    teammate: Vec<(ObjectId, ObjectId)>,
}

fn hand_built_team_maximum(board: &LuredTeamBoard) -> TeamBlock {
    let covered = board
        .elves
        .len()
        .min(board.own_bears.len() + board.teammate_bears.len());
    let mut own = Vec::new();
    let mut teammate = Vec::new();
    if covered > 0 {
        let mut bear_index = 0;
        for &bear_id in &board.own_bears {
            own.push((bear_id, board.elves[bear_index % covered]));
            bear_index += 1;
        }
        for &bear_id in &board.teammate_bears {
            teammate.push((bear_id, board.elves[bear_index % covered]));
            bear_index += 1;
        }
    }
    if let Some(teammate_guard) = board.teammate_guard {
        own.extend(blocks(board.guard, &board.elves));
        teammate.extend(blocks(teammate_guard, &board.elves));
    } else if covered > 0 {
        own.extend(blocks(board.guard, &board.elves[..covered]));
    }
    TeamBlock { own, teammate }
}

fn declare_hand_built_team_maximum(
    board: &mut LuredTeamBoard,
    board_label: &str,
    timing: StepTiming,
) {
    let TeamBlock { own, teammate } = hand_built_team_maximum(board);
    for (player, assignments, step) in [
        (P2, own, "P2 hand-built team maximum"),
        (P3, teammate, "P3 hand-built team maximum"),
    ] {
        let result = timed_step(board_label, step, timing, || {
            apply(
                board.runner.state_mut(),
                player,
                GameAction::DeclareBlockers { assignments },
            )
        });
        result.unwrap_or_else(|error| panic!("{board_label}: {step} was refused: {error}"));
    }
}

fn assert_lured_team_block(board: &LuredTeamBoard, board_label: &str) {
    let combat = board
        .runner
        .state()
        .combat
        .as_ref()
        .expect("the game stays in combat");
    let mut blockers = vec![board.guard];
    blockers.extend(&board.own_bears);
    blockers.extend(&board.teammate_bears);
    if let Some(guard) = board.teammate_guard {
        blockers.push(guard);
    }
    for blocker in blockers {
        assert!(
            combat
                .blocker_to_attacker
                .get(&blocker)
                .is_some_and(|attackers| !attackers.is_empty()),
            "{board_label}: creature {blocker:?} did not block any Elf"
        );
    }
    for &elf in &board.elves {
        if let Some(assigned) = combat.blocker_assignments.get(&elf) {
            assert!(
                assigned.len() >= 2,
                "{board_label}: Elf {elf:?} has only {} blocker(s): {assigned:?}",
                assigned.len()
            );
        }
    }
}

/// CR 805.10d + CR 509.1c + CR 702.111b: on the wide (12 Elves, 6 Bears)
/// Two-Headed Giant board the engine offers at least one declaration for each
/// seat and both declarations are accepted in order without hanging.
#[test]
fn lured_twelve_elf_board_offers_a_declaration() {
    let label = lured_board_label(12, 6, false);
    let mut board = lured_team_board(12, 6, false);
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::DeclareBlockers { player, .. } if player == P2
        ),
        "{label}: expected P2 to declare blockers, got {:?}",
        board.runner.state().waiting_for
    );
    let p2_actions = timed_step(&label, "P2 legal_actions", StepTiming::SmallWork, || {
        legal_actions(board.runner.state())
    });
    let p2_action = p2_actions
        .into_iter()
        .find(|action| matches!(action, GameAction::DeclareBlockers { .. }))
        .unwrap_or_else(|| panic!("{label}: P2 has no DeclareBlockers proposal"));
    let p2_result = timed_step(&label, "P2 apply", StepTiming::SmallWork, || {
        apply(board.runner.state_mut(), P2, p2_action)
    });
    p2_result.unwrap_or_else(|error| panic!("{label}: P2's declaration was refused: {error}"));
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::DeclareBlockers { player, .. } if player == P3
        ),
        "{label}: expected P3 to declare blockers, got {:?}",
        board.runner.state().waiting_for
    );
    let p3_actions = timed_step(&label, "P3 legal_actions", StepTiming::SmallWork, || {
        legal_actions(board.runner.state())
    });
    let p3_action = p3_actions
        .into_iter()
        .find(|action| matches!(action, GameAction::DeclareBlockers { .. }))
        .unwrap_or_else(|| panic!("{label}: P3 has no DeclareBlockers proposal"));
    let p3_result = timed_step(&label, "P3 apply", StepTiming::SmallWork, || {
        apply(board.runner.state_mut(), P3, p3_action)
    });
    p3_result.unwrap_or_else(|error| panic!("{label}: P3's declaration was refused: {error}"));
    assert!(
        !matches!(
            board.runner.state().waiting_for,
            WaitingFor::DeclareBlockers { player, .. } if player == P2 || player == P3
        ),
        "{label}: still declaring blockers: {:?}",
        board.runner.state().waiting_for
    );
}

/// CR 805.10d + CR 509.1c + CR 702.111b: on a Two-Headed Giant team board where
/// Goblin War Drums gives menace to N Taunting Elves, the combined block leaves
/// every covered Elf with two or more blockers and none with one. Both the
/// engine's own proposal on each seat and a hand-built team maximum are accepted
/// without a hang across wide boards, with or without a Palace Guard on the
/// teammate.
#[test]
fn lured_team_boards_accept_the_engines_own_declarations() {
    for (elves, bears) in [(4, 2), (4, 6), (4, 10), (8, 2)] {
        for teammate_guard in [false, true] {
            let label = lured_board_label(elves, bears, teammate_guard);

            let mut board = lured_team_board(elves, bears, teammate_guard);
            declare_engine_proposals(&mut board, &label, StepTiming::SmallWork);

            let mut board = lured_team_board(elves, bears, teammate_guard);
            declare_hand_built_team_maximum(&mut board, &label, StepTiming::Silent);
            assert_lured_team_block(&board, &label);
        }
    }
}

/// CR 805.10d + CR 509.1c + CR 702.111b: the same legal team maximum and engine
/// proposal acceptance on the largest boards, (8, 6) with a teammate Guard and
/// (12, 6) without.
///
/// Slow measurement run, ignored by default: run with `--ignored`.
#[test]
#[ignore = "slow measurement run; run with --ignored"]
fn lured_big_team_boards_accept_the_engines_own_declarations() {
    for (elves, bears, teammate_guard) in [(8, 6, true), (12, 6, false)] {
        let label = lured_board_label(elves, bears, teammate_guard);

        let mut board = lured_team_board(elves, bears, teammate_guard);
        // Time the strict-refusal path: the empty declaration is refused, so
        // apply recomputes the last-resort offer on this clone without
        // touching the board under test.
        let mut refused_state = board.runner.state().clone();
        let refused = timed_step(
            &label,
            "refused declaration (apply)",
            StepTiming::Measure,
            || {
                apply(
                    &mut refused_state,
                    P2,
                    GameAction::DeclareBlockers {
                        assignments: Vec::new(),
                    },
                )
            },
        );
        assert!(
            refused.is_err(),
            "{label}: the empty declaration must be refused so the refusal path is timed"
        );
        declare_engine_proposals(&mut board, &label, StepTiming::Measure);

        let mut board = lured_team_board(elves, bears, teammate_guard);
        declare_hand_built_team_maximum(&mut board, &label, StepTiming::Measure);
        assert_lured_team_block(&board, &label);
    }
}

/// CR 509.1c + CR 805.10d: on the wide (12 Elves, 6 Bears) Two-Headed Giant
/// board the production budgets find a fully validated witness, so no
/// last-resort offer exists, P2's first legal-actions declaration is accepted,
/// and the last-resort acceptance counter stays zero.
#[test]
fn wide_team_board_needs_no_last_resort_at_production_budgets() {
    use engine::game::combat::last_resort_block_offer_production_for_test;

    let mut board = lured_team_board(12, 6, false);
    perf_counters::reset();
    let offer = last_resort_block_offer_production_for_test(board.runner.state(), P2);
    assert!(
        offer.is_none(),
        "production budgets must find a fully validated witness: {offer:?}"
    );
    let actions = legal_actions(board.runner.state());
    let action = actions
        .into_iter()
        .find(|action| matches!(action, GameAction::DeclareBlockers { .. }))
        .expect("P2 has a DeclareBlockers proposal");
    apply(board.runner.state_mut(), P2, action).expect("P2's declaration is accepted");
    assert_eq!(
        perf_counters::snapshot().block_last_resort_offer_accepted,
        0,
        "the production accept path never uses the last-resort relaxation"
    );
}
