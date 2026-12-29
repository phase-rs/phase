//! CR 509.1a + CR 609.4: a static that lets tapped creatures block (Masako the
//! Humorless, Siege Elemental) lifts only the "must be untapped" requirement.
//! Every other blocking restriction, blocking requirement and use of tapped
//! status is unchanged.

use engine::game::combat::{validate_block_declaration_for_apply, AttackTarget, CombatRequirement};
use engine::game::functioning_abilities::static_kind_present;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::StaticModeKind;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

/// Printed name, power, toughness and Oracle text. Reminder text is omitted
/// (Serra Angel, Boggart Brute, Tromokratis): `add_creature_from_oracle` infers a
/// keyword only from a line without it.
type Card = (&'static str, i32, i32, &'static str);

const MASAKO: Card = (
    "Masako the Humorless",
    2,
    1,
    "Flash\nTapped creatures you control can block as though they were untapped.",
);
const SIEGE_ELEMENTAL: Card = (
    "Siege Elemental",
    6,
    6,
    "Trample\nUntapped creatures can't block.\nTapped creatures can block.",
);
const HILL_GIANT: Card = ("Hill Giant", 3, 3, "");
const CRAW_WURM: Card = ("Craw Wurm", 6, 4, "");
const TRAINED_ARMODON: Card = ("Trained Armodon", 3, 3, "");
const GRIZZLY_BEARS: Card = ("Grizzly Bears", 2, 2, "");
const WIND_DRAKE: Card = ("Wind Drake", 2, 2, "Flying");
const SERRA_ANGEL: Card = ("Serra Angel", 4, 4, "Flying\nVigilance");
const JUNGLE_LION: Card = ("Jungle Lion", 2, 1, "This creature can't block.");
const PRIZED_UNICORN: Card = (
    "Prized Unicorn",
    2,
    2,
    "All creatures able to block this creature do so.",
);
const WATCHDOG: Card = (
    "Watchdog",
    1,
    2,
    "This creature blocks each combat if able.\nAs long as this creature is untapped, all creatures attacking you get -1/-0.",
);
const BOGGART_BRUTE: Card = ("Boggart Brute", 3, 2, "Menace");
const TROMOKRATIS: Card = (
    "Tromokratis",
    8,
    8,
    "Tromokratis has hexproof unless it's attacking or blocking.\nTromokratis can't be blocked unless all creatures defending player controls block it.",
);

#[derive(Clone, Copy)]
enum Status {
    Tapped,
    Untapped,
}
use Status::{Tapped, Untapped};

/// Build `cards` at P0's precombat main; the ids are in `cards` order.
fn board(
    mut scenario: GameScenario,
    cards: &[(PlayerId, Card, Status)],
) -> (GameRunner, Vec<ObjectId>) {
    scenario.at_phase(Phase::PreCombatMain);
    let ids: Vec<ObjectId> = cards
        .iter()
        .map(|&(player, (name, power, toughness, text), _)| {
            scenario
                .add_creature_from_oracle(player, name, power, toughness, text)
                .id()
        })
        .collect();
    let mut runner = scenario.build();
    for (&id, (_, _, status)) in ids.iter().zip(cards) {
        runner.state_mut().objects.get_mut(&id).unwrap().tapped = matches!(status, Tapped);
    }
    (runner, ids)
}

fn duel(cards: &[(PlayerId, Card, Status)]) -> (GameRunner, Vec<ObjectId>) {
    board(GameScenario::new(), cards)
}

fn two_headed_giant(cards: &[(PlayerId, Card, Status)]) -> (GameRunner, Vec<ObjectId>) {
    board(
        GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42),
        cards,
    )
}

fn pass_until(runner: &mut GameRunner, reached: impl Fn(&WaitingFor) -> bool) {
    for _ in 0..40 {
        if reached(&runner.state().waiting_for) {
            return;
        }
        runner
            .pass_holding_team()
            .expect("the holding team passes priority");
    }
    panic!("prompt not reached: {:?}", runner.state().waiting_for);
}

fn to_attackers(runner: &mut GameRunner) {
    pass_until(runner, |w| matches!(w, WaitingFor::DeclareAttackers { .. }));
}

/// P0 attacks `defender` with `attackers`, then the block prompt opens.
fn attack(runner: &mut GameRunner, attackers: &[ObjectId], defender: PlayerId) {
    to_attackers(runner);
    let attacks: Vec<_> = attackers
        .iter()
        .map(|&id| (id, AttackTarget::Player(defender)))
        .collect();
    runner.declare_attackers(&attacks).expect("legal attack");
    pass_until(runner, |w| matches!(w, WaitingFor::DeclareBlockers { .. }));
}

/// The prompt's valid blockers, ascending.
fn offered(runner: &GameRunner) -> Vec<ObjectId> {
    let WaitingFor::DeclareBlockers {
        valid_blocker_ids, ..
    } = &runner.state().waiting_for
    else {
        panic!("expected DeclareBlockers");
    };
    let mut ids = valid_blocker_ids.clone();
    ids.sort();
    ids
}

fn judge(runner: &GameRunner, blocks: &[(ObjectId, ObjectId)]) -> Result<(), String> {
    validate_block_declaration_for_apply(runner.state(), P1, blocks)
}

/// R1 + R1b: the tapped Masako and Craw Wurm can block, and the Wurm stays tapped.
#[test]
fn tapped_creatures_block_and_stay_tapped() {
    let (mut runner, ids) = duel(&[
        (P0, HILL_GIANT, Untapped),
        (P1, MASAKO, Tapped),
        (P1, CRAW_WURM, Tapped),
        (P1, TRAINED_ARMODON, Untapped),
    ]);
    let (giant, masako, wurm) = (ids[0], ids[1], ids[2]);
    attack(&mut runner, &[giant], P1);

    assert_eq!(offered(&runner), ids[1..]);
    assert_eq!(judge(&runner, &[(masako, giant)]), Ok(()));
    runner
        .declare_blockers(&[(wurm, giant)])
        .expect("a tapped Craw Wurm can block");
    runner.combat_damage();

    let state = runner.state();
    assert_eq!(state.objects[&giant].zone, Zone::Graveyard);
    assert_eq!(state.objects[&wurm].zone, Zone::Battlefield);
    assert!(state.objects[&wurm].tapped, "blocking doesn't untap it");
    assert_eq!(runner.life(P1), 20);
}

/// R2: without Masako a tapped creature can't block.
#[test]
fn tapped_creature_cannot_block_without_permission() {
    let (mut runner, ids) = duel(&[
        (P0, HILL_GIANT, Untapped),
        (P1, CRAW_WURM, Tapped),
        (P1, TRAINED_ARMODON, Untapped),
    ]);
    let (giant, wurm, armodon) = (ids[0], ids[1], ids[2]);
    attack(&mut runner, &[giant], P1);

    assert_eq!(offered(&runner), [armodon]);
    let error = judge(&runner, &[(wurm, giant)]).unwrap_err();
    assert!(error.contains("is tapped"), "{error}");
    assert!(runner.declare_blockers(&[(wurm, giant)]).is_err());
    runner
        .declare_blockers(&[(armodon, giant)])
        .expect("an untapped creature can block");
}

/// R3: "you control" is Masako's controller, not the defending player.
#[test]
fn opponents_tapped_creatures_gain_nothing() {
    let (mut runner, ids) = duel(&[
        (P0, HILL_GIANT, Untapped),
        (P0, MASAKO, Untapped),
        (P1, CRAW_WURM, Tapped),
        (P1, TRAINED_ARMODON, Untapped),
    ]);
    let (giant, wurm, armodon) = (ids[0], ids[2], ids[3]);
    attack(&mut runner, &[giant], P1);

    assert!(static_kind_present(
        runner.state(),
        StaticModeKind::CanBlockWhileTapped
    ));
    assert_eq!(offered(&runner), [armodon]);
    let error = judge(&runner, &[(wurm, giant)]).unwrap_err();
    assert!(error.contains("is tapped"), "{error}");
    assert_eq!(judge(&runner, &[(armodon, giant)]), Ok(()));
}

/// R4: CR 509.1b — flying and "can't block" still apply to a tapped blocker.
#[test]
fn other_blocking_restrictions_still_apply() {
    let (mut runner, ids) = duel(&[
        (P0, WIND_DRAKE, Untapped),
        (P0, HILL_GIANT, Untapped),
        (P1, MASAKO, Untapped),
        (P1, CRAW_WURM, Tapped),
        (P1, SERRA_ANGEL, Tapped),
        (P1, JUNGLE_LION, Tapped),
    ]);
    let (drake, giant, wurm, angel, lion) = (ids[0], ids[1], ids[3], ids[4], ids[5]);
    attack(&mut runner, &[drake, giant], P1);

    let error = judge(&runner, &[(wurm, drake)]).unwrap_err();
    assert!(!error.contains("is tapped"), "{error}");
    assert_eq!(judge(&runner, &[(angel, drake)]), Ok(()));
    assert_eq!(judge(&runner, &[(wurm, giant)]), Ok(()));
    let error = judge(&runner, &[(lion, giant)]).unwrap_err();
    assert!(error.contains("can't block"), "{error}");
}

/// R5: CR 508.1a — attackers must still be untapped.
#[test]
fn tapped_creatures_still_cannot_attack() {
    let (mut runner, ids) = duel(&[
        (P0, MASAKO, Untapped),
        (P0, CRAW_WURM, Tapped),
        (P0, HILL_GIANT, Untapped),
    ]);
    let (wurm, giant) = (ids[1], ids[2]);
    to_attackers(&mut runner);

    let WaitingFor::DeclareAttackers {
        valid_attacker_ids, ..
    } = &runner.state().waiting_for
    else {
        panic!("expected DeclareAttackers");
    };
    assert!(valid_attacker_ids.contains(&giant));
    assert!(!valid_attacker_ids.contains(&wurm));
    assert!(runner
        .declare_attackers(&[(wurm, AttackTarget::Player(P1))])
        .is_err());
    runner
        .declare_attackers(&[(giant, AttackTarget::Player(P1))])
        .expect("the untapped Hill Giant can attack");
}

/// R6: CR 509.1c — a tapped creature that is able to block must obey a lure.
#[test]
fn lure_binds_tapped_creatures_that_can_block() {
    let (mut runner, ids) = duel(&[
        (P0, PRIZED_UNICORN, Untapped),
        (P1, MASAKO, Untapped),
        (P1, CRAW_WURM, Tapped),
    ]);
    let (unicorn, masako, wurm) = (ids[0], ids[1], ids[2]);
    attack(&mut runner, &[unicorn], P1);
    assert!(judge(&runner, &[]).is_err());
    assert!(judge(&runner, &[(masako, unicorn)]).is_err());
    runner
        .declare_blockers(&[(masako, unicorn), (wurm, unicorn)])
        .expect("both creatures block");

    let (mut runner, ids) = duel(&[
        (P0, PRIZED_UNICORN, Untapped),
        (P1, TRAINED_ARMODON, Untapped),
        (P1, CRAW_WURM, Tapped),
    ]);
    attack(&mut runner, &ids[..1], P1);
    assert_eq!(judge(&runner, &[(ids[1], ids[0])]), Ok(()));
}

/// R7: CR 509.1c — "blocks each combat if able" binds a tapped Watchdog only
/// when it is able to block.
#[test]
fn must_block_binds_a_tapped_creature_that_can_block() {
    for (other, bound) in [(MASAKO, true), (TRAINED_ARMODON, false)] {
        let (mut runner, ids) = duel(&[
            (P0, HILL_GIANT, Untapped),
            (P1, other, Untapped),
            (P1, WATCHDOG, Tapped),
        ]);
        let (giant, watchdog) = (ids[0], ids[2]);
        attack(&mut runner, &[giant], P1);

        let WaitingFor::DeclareBlockers {
            blocker_constraints,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("expected DeclareBlockers");
        };
        assert_eq!(
            matches!(
                blocker_constraints.get(&watchdog),
                Some(CombatRequirement::MustBlock { .. })
            ),
            bound,
            "{}",
            other.0
        );
        assert_eq!(judge(&runner, &[]).is_err(), bound, "{}", other.0);
        assert_eq!(
            runner.declare_blockers(&[(watchdog, giant)]).is_ok(),
            bound,
            "{}",
            other.0
        );
    }
}

/// R8: CR 805.10d — a teammate's tapped creature that can block counts toward
/// the two blockers menace needs.
#[test]
fn teammates_tapped_creature_can_complete_a_menace_block() {
    for (teammate, legal) in [(MASAKO, true), (GRIZZLY_BEARS, false)] {
        let (mut runner, ids) = two_headed_giant(&[
            (P0, BOGGART_BRUTE, Untapped),
            (P2, GRIZZLY_BEARS, Untapped),
            (P3, teammate, Tapped),
        ]);
        let (brute, bears, ally) = (ids[0], ids[1], ids[2]);
        attack(&mut runner, &[brute], P2);

        assert!(runner.state().objects[&brute].has_keyword(&Keyword::Menace));
        let first = runner.declare_blockers(&[(bears, brute)]);
        if legal {
            first.expect("P2 may block first");
            runner
                .declare_blockers(&[(ally, brute)])
                .expect("the tapped Masako completes the block");
        } else {
            let error = first.unwrap_err().to_string();
            assert!(error.contains("must be blocked by 2 or more"), "{error}");
        }
    }
}

/// R8b: CR 509.1b + CR 805.10d — Tromokratis attacks P3, whose only creature is
/// tapped, so it can be blocked only if that creature can block.
#[test]
fn tapped_creature_can_complete_an_all_creatures_block() {
    for (defender, legal) in [(MASAKO, true), (GRIZZLY_BEARS, false)] {
        let (mut runner, ids) = two_headed_giant(&[
            (P0, TROMOKRATIS, Untapped),
            (P2, GRIZZLY_BEARS, Untapped),
            (P3, defender, Tapped),
        ]);
        let (kraken, bears, tapped) = (ids[0], ids[1], ids[2]);
        attack(&mut runner, &[kraken], P3);

        let first = runner.declare_blockers(&[(bears, kraken)]);
        if legal {
            first.expect("P2 may block first");
            runner
                .declare_blockers(&[(tapped, kraken)])
                .expect("the tapped Masako completes the block");
        } else {
            let error = first.unwrap_err().to_string();
            assert!(error.contains("cannot block it"), "{error}");
        }
    }
}

/// R9: Siege Elemental's bare "can block" covers every player's tapped
/// creatures, while its other line stops untapped ones.
#[test]
fn siege_elemental_reverses_who_can_block() {
    let (mut runner, ids) = duel(&[
        (P0, SIEGE_ELEMENTAL, Untapped),
        (P0, HILL_GIANT, Untapped),
        (P1, CRAW_WURM, Tapped),
        (P1, TRAINED_ARMODON, Untapped),
    ]);
    let (giant, wurm, armodon) = (ids[1], ids[2], ids[3]);
    attack(&mut runner, &[giant], P1);

    let error = judge(&runner, &[(armodon, giant)]).unwrap_err();
    assert!(error.contains("can't block"), "{error}");
    runner
        .declare_blockers(&[(wurm, giant)])
        .expect("a tapped creature can block");
}
