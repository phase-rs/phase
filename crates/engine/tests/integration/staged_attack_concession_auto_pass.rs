//! CR 800.4a + CR 805.10b: staged attack shares survive departures, and a
//! teammate's turn-boundary auto-pass stages only their own empty share.
//!
//! Three heroes share one attack declaration. When a declarer leaves, their
//! staged share dies with them but the declaration goes on: the prompt
//! re-parks (or the merged attack commits when nobody still owes a share).
//! When a hero's auto-pass fires mid-declaration, it stages exactly their
//! empty share through the same completion check as a manual submission —
//! later teammates still get prompted instead of being skipped.

use engine::game::combat::AttackTarget;
use engine::game::engine::apply;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{AutoPassMode, TurnBoundary, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

/// Four seats, villain P0 against heroes P1–P3 on shared team turns.
fn hero_board() -> GameScenario {
    let mut format = FormatConfig::archenemy();
    format.archenemy_player = Some(P0);
    let mut sc = GameScenario::new_with_format(format, 4, 42);
    sc.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2, P3] {
        sc.with_library_top(player, &["Swamp"; 12]);
    }
    sc
}

/// Advance to the heroes' pre-combat main with priority in hand, driving
/// empty combats on the way.
fn advance_to_heroes_main(runner: &mut GameRunner) {
    for _ in 0..512 {
        let state = runner.state();
        if state.turn_number == 3
            && state.active_player == P1
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            assert!(state.stack.is_empty());
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass priority");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: vec![],
                        bands: vec![],
                    })
                    .expect("empty declaration");
            }
            WaitingFor::DiscardToHandSize {
                ref cards, count, ..
            } => {
                let discards: Vec<ObjectId> = cards.iter().copied().take(*count).collect();
                assert_eq!(discards.len(), *count);
                runner
                    .act(GameAction::SelectCards { cards: discards })
                    .expect("discard down");
            }
            WaitingFor::ChooseDrawStepOrder { ref candidates, .. } => {
                // CR 121.2d + CR 805.6a: order the heroes' draws, leading
                // hero first. The prompt reappears until every hero is
                // ordered.
                runner
                    .act(GameAction::ChooseDrawStepPlayer {
                        player: candidates[0],
                    })
                    .expect("order the next hero's draw");
                continue;
            }
            other => panic!("unexpected prompt while advancing: {other:?}"),
        }
    }
    panic!("never reached the heroes' pre-combat main phase");
}

/// Drive the heroes' pre-combat priority to the declare-attackers window.
fn drive_to_heroes_declare_attackers(runner: &mut GameRunner) {
    for _ in 0..64 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ) {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner
                    .pass_holding_team()
                    .expect("the holding team passes priority");
            }
            other => panic!("expected priority or declare attackers, got {other:?}"),
        }
    }
    panic!("did not reach declare attackers");
}

fn declare(
    runner: &mut GameRunner,
    actor: PlayerId,
    attacks: &[(ObjectId, AttackTarget)],
) -> Result<engine::types::ActionResult, engine::game::engine::EngineError> {
    apply(
        runner.state_mut(),
        actor,
        GameAction::DeclareAttackers {
            attacks: attacks.to_vec(),
            bands: vec![],
        },
    )
}

fn attackers_of(runner: &GameRunner) -> Vec<(ObjectId, AttackTarget)> {
    runner
        .state()
        .combat
        .as_ref()
        .expect("combat state present after the declaration")
        .attackers
        .iter()
        .map(|info| (info.object_id, info.attack_target))
        .collect()
}

/// An earlier hero's concession prunes only their share: the prompt re-parks
/// on the holder with fresh ids, and the surviving heroes finish combat.
#[test]
fn departed_heroes_share_is_pruned_and_combat_goes_on() {
    let mut sc = hero_board();
    let bear_one = sc.add_creature(P1, "Bear One", 2, 2).id();
    let bear_two = sc.add_creature(P2, "Bear Two", 2, 2).id();
    let bear_three = sc.add_creature(P3, "Bear Three", 2, 2).id();
    let mut runner = sc.build();
    runner.state_mut().archenemy = Some(P0);
    advance_to_heroes_main(&mut runner);
    drive_to_heroes_declare_attackers(&mut runner);

    declare(&mut runner, P1, &[(bear_one, AttackTarget::Player(P0))])
        .expect("the first hero's share must stage");
    apply(
        runner.state_mut(),
        P1,
        GameAction::Concede { player_id: P1 },
    )
    .expect("the staged hero concedes");
    assert!(
        !runner.state().staged_attack_declarations.contains_key(&P1),
        "the departed hero's share must be pruned"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, .. } if player == P2
        ),
        "the prompt must re-park on the holder, got {:?}",
        runner.state().waiting_for
    );
    declare(&mut runner, P2, &[(bear_two, AttackTarget::Player(P0))])
        .expect("the holder stages after the departure");
    declare(&mut runner, P3, &[(bear_three, AttackTarget::Player(P0))])
        .expect("the last hero completes the declaration");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "combat must go on, got {:?}",
        runner.state().waiting_for
    );
    let committed = attackers_of(&runner);
    assert!(
        committed.contains(&(bear_two, AttackTarget::Player(P0))),
        "the holder's creature attacks: {committed:?}"
    );
    assert!(
        committed.contains(&(bear_three, AttackTarget::Player(P0))),
        "the last hero's creature attacks: {committed:?}"
    );
}

/// The last hero's concession completes the attack: every surviving member
/// already staged, so the merged declaration commits instead of re-prompting
/// a seat that may not submit.
#[test]
fn last_heroes_concession_completes_the_attack() {
    let mut sc = hero_board();
    let bear_one = sc.add_creature(P1, "Bear One", 2, 2).id();
    let bear_two = sc.add_creature(P2, "Bear Two", 2, 2).id();
    sc.add_creature(P3, "Bear Three", 2, 2).id();
    let mut runner = sc.build();
    runner.state_mut().archenemy = Some(P0);
    advance_to_heroes_main(&mut runner);
    drive_to_heroes_declare_attackers(&mut runner);

    declare(&mut runner, P1, &[(bear_one, AttackTarget::Player(P0))])
        .expect("the first hero's share must stage");
    declare(&mut runner, P2, &[(bear_two, AttackTarget::Player(P0))])
        .expect("the second hero's share must stage");
    apply(
        runner.state_mut(),
        P3,
        GameAction::Concede { player_id: P3 },
    )
    .expect("the last hero concedes");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the merged attack must commit, got {:?}",
        runner.state().waiting_for
    );
    let committed = attackers_of(&runner);
    assert_eq!(
        committed.len(),
        2,
        "both staged shares attack: {committed:?}"
    );
    assert!(
        committed.contains(&(bear_one, AttackTarget::Player(P0))),
        "the first hero's creature attacks: {committed:?}"
    );
    assert!(
        committed.contains(&(bear_two, AttackTarget::Player(P0))),
        "the second hero's creature attacks: {committed:?}"
    );
}

/// CR 800.4a + CR 805.10b: the declaration is team-owned, so departures
/// down to one unstaged survivor still re-park on that survivor — the gate
/// is the leaver's attacking-team membership, not the survivor count. The
/// first hero holds the parked prompt; the second concedes; then the holder
/// concedes, and the third hero declares and attacks alone.
#[test]
fn sole_surviving_hero_inherits_the_parked_declaration() {
    let mut sc = hero_board();
    sc.add_creature(P1, "Bear One", 2, 2);
    sc.add_creature(P2, "Bear Two", 2, 2);
    let bear_three = sc.add_creature(P3, "Bear Three", 2, 2).id();
    let mut runner = sc.build();
    runner.state_mut().archenemy = Some(P0);
    advance_to_heroes_main(&mut runner);
    drive_to_heroes_declare_attackers(&mut runner);

    apply(
        runner.state_mut(),
        P2,
        GameAction::Concede { player_id: P2 },
    )
    .expect("the non-holder teammate concedes");
    apply(
        runner.state_mut(),
        P1,
        GameAction::Concede { player_id: P1 },
    )
    .expect("the parked holder concedes");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, .. } if player == P3
        ),
        "the declaration must re-park on the sole survivor, got {:?}",
        runner.state().waiting_for
    );
    declare(&mut runner, P3, &[(bear_three, AttackTarget::Player(P0))])
        .expect("the survivor declares");
    let committed = attackers_of(&runner);
    assert!(
        committed.contains(&(bear_three, AttackTarget::Player(P0))),
        "the survivor attacks: {committed:?}"
    );
}

/// CR 800.4a + CR 805.10b: when a departure leaves the merged declaration
/// illegal, the recovery re-parks with the failure reason — and the final
/// departure refresh must publish that reason, not erase it with a fresh
/// `None`. The first hero holds Juggernaut but stages empty; the second
/// hero's Bear stages; the third hero concedes unstaged, so the commit
/// attempt finds the must-attack requirement unmet and reopens around it.
#[test]
fn departed_hero_recovery_publishes_the_failure_reason() {
    let db = shared_card_db().expect("curated printed cards");
    let mut sc = hero_board();
    sc.add_real_card(P1, "Juggernaut", Zone::Battlefield, db);
    let bear_two = sc.add_creature(P2, "Bear Two", 2, 2).id();
    sc.add_creature(P3, "Bear Three", 2, 2);
    let mut runner = sc.build();
    runner.state_mut().archenemy = Some(P0);
    advance_to_heroes_main(&mut runner);
    drive_to_heroes_declare_attackers(&mut runner);

    declare(&mut runner, P1, &[]).expect("the must-attack hero may stage empty");
    declare(&mut runner, P2, &[(bear_two, AttackTarget::Player(P0))])
        .expect("the second hero's share must stage");
    apply(
        runner.state_mut(),
        P3,
        GameAction::Concede { player_id: P3 },
    )
    .expect("the unstaged hero concedes");
    match &runner.state().waiting_for {
        WaitingFor::DeclareAttackers {
            player,
            reopened_reason: Some(reason),
            ..
        } => {
            assert_eq!(
                *player,
                P1,
                "the recovery must re-park on the first hero, got {:?}",
                runner.state().waiting_for
            );
            assert!(
                reason.contains("attack requirement(s)"),
                "the recovery must explain the unmet requirement, got {reason:?}"
            );
        }
        other => panic!("the departure must reopen the declaration with a reason, got {other:?}"),
    }
}

/// The second hero's turn-boundary auto-pass stages exactly their empty
/// share: the third hero is still prompted and decides for themselves.
/// (Committing the first share instead would skip the third hero's attack
/// entirely.)
#[test]
fn auto_pass_stages_only_its_own_empty_share() {
    let mut sc = hero_board();
    let bear_one = sc.add_creature(P1, "Bear One", 2, 2).id();
    let bear_two = sc.add_creature(P2, "Bear Two", 2, 2).id();
    let bear_three = sc.add_creature(P3, "Bear Three", 2, 2).id();
    let mut runner = sc.build();
    runner.state_mut().archenemy = Some(P0);
    advance_to_heroes_main(&mut runner);
    drive_to_heroes_declare_attackers(&mut runner);

    // Arm the second hero's auto-pass before the first hero stages; the
    // boundary's own drive fires it after the stage lands.
    runner.state_mut().auto_pass.insert(
        P2,
        AutoPassMode::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
        },
    );
    declare(&mut runner, P1, &[(bear_one, AttackTarget::Player(P0))])
        .expect("the first hero's share must stage");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, .. } if player == P3
        ),
        "the auto-pass must hand the declaration to the third hero, got {:?}",
        runner.state().waiting_for
    );
    declare(&mut runner, P3, &[(bear_three, AttackTarget::Player(P0))])
        .expect("the third hero must still decide");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the declaration must commit, got {:?}",
        runner.state().waiting_for
    );
    let committed = attackers_of(&runner);
    assert!(
        committed.contains(&(bear_one, AttackTarget::Player(P0))),
        "the first hero's creature attacks: {committed:?}"
    );
    assert!(
        committed.contains(&(bear_three, AttackTarget::Player(P0))),
        "the third hero's creature attacks: {committed:?}"
    );
    assert!(
        !committed.iter().any(|(id, _)| *id == bear_two),
        "the auto-passing hero declined: {committed:?}"
    );
}

/// CR 800.4a + CR 805.10b: when a departing hero owns a creature another hero
/// controls (via Control Magic) and has already staged it, the creature leaves
/// the game with its owner. Departure must reconcile surviving shares against
/// the post-departure board and reopen the declaration instead of leaving the
/// stale Bear locked inside the surviving hero's share where every remaining
/// answer fails.
#[test]
fn stolen_bear_owner_concession_reopens_declaration_and_survivors_finish_combat() {
    let db = shared_card_db().expect("curated printed cards");
    let mut sc = hero_board();
    let stolen_bear = sc.add_real_card(P3, "Grizzly Bears", Zone::Battlefield, db);
    let bear_two = sc.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db);
    let control_magic = sc.add_real_card(P1, "Control Magic", Zone::Hand, db);
    for _ in 0..4 {
        sc.add_basic_land(P1, ManaColor::Blue);
    }
    let mut runner = sc.build();
    runner.state_mut().archenemy = Some(P0);
    // Reach turn 3 (heroes' main phase), then cast Control Magic on P3's Bear.
    advance_to_heroes_main(&mut runner);
    let control_card_id = runner.state().objects[&control_magic].card_id;
    apply(
        runner.state_mut(),
        P1,
        GameAction::CastSpell {
            object_id: control_magic,
            card_id: control_card_id,
            targets: vec![],
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        },
    )
    .expect("P1 begins casting Control Magic");
    runner
        .act(GameAction::SelectTargets {
            targets: vec![engine::types::ability::TargetRef::Object(stolen_bear)],
        })
        .expect("P1 targets P3's Grizzly Bears with Control Magic");
    // Pass through priority until Control Magic resolves and the stack empties.
    for _ in 0..32 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        runner
            .pass_holding_team()
            .expect("pass to resolve Control Magic");
    }
    assert!(
        runner.state().stack.is_empty(),
        "Control Magic must resolve"
    );
    assert_eq!(
        runner.state().objects[&stolen_bear].owner,
        P3,
        "CR 800.4a: P3 still owns the stolen Bear"
    );
    assert_eq!(
        runner.state().objects[&stolen_bear].controller,
        P1,
        "Control Magic gives P1 control of P3's Bear"
    );

    // Advance to the next heroes' turn (turn 5) so P1 keeps control through
    // the start of a later heroes' turn and the stolen Bear can attack.
    for _ in 0..512 {
        let state = runner.state();
        if state.turn_number == 5
            && state.active_player == P1
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass priority");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: vec![],
                        bands: vec![],
                    })
                    .expect("empty declaration");
            }
            WaitingFor::DiscardToHandSize {
                ref cards, count, ..
            } => {
                let discards: Vec<ObjectId> = cards.iter().copied().take(*count).collect();
                runner
                    .act(GameAction::SelectCards { cards: discards })
                    .expect("discard down");
            }
            WaitingFor::ChooseDrawStepOrder { ref candidates, .. } => {
                runner
                    .act(GameAction::ChooseDrawStepPlayer {
                        player: candidates[0],
                    })
                    .expect("order the next hero's draw");
            }
            other => panic!("unexpected prompt while advancing to turn 5: {other:?}"),
        }
    }
    assert_eq!(runner.state().turn_number, 5);
    assert_eq!(runner.state().objects[&stolen_bear].controller, P1);

    drive_to_heroes_declare_attackers(&mut runner);
    // P1 stages an attack with P3's stolen Bear; P2 now holds DeclareAttackers.
    declare(&mut runner, P1, &[(stolen_bear, AttackTarget::Player(P0))])
        .expect("P1 stages the stolen Bear");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { player, .. } if player == P2
        ),
        "expected P2 to hold DeclareAttackers, got {:?}",
        runner.state().waiting_for
    );

    // P3 concedes while P2 holds DeclareAttackers; CR 800.4a removes P3's Bear,
    // which must invalidate P1's surviving share and reopen the declaration.
    apply(
        runner.state_mut(),
        P3,
        GameAction::Concede { player_id: P3 },
    )
    .expect("P3 concedes");
    assert!(
        runner.state().staged_attack_declarations.is_empty(),
        "invalidated surviving share must be cleared so stale ids cannot wedge combat"
    );
    match &runner.state().waiting_for {
        WaitingFor::DeclareAttackers {
            player,
            reopened_reason: Some(reason),
            valid_attacker_ids,
            ..
        } => {
            assert_eq!(*player, P1, "reopened declaration must start on P1");
            assert!(
                !valid_attacker_ids.contains(&stolen_bear),
                "departed Bear must not be offered"
            );
            assert!(
                reason.contains("not on the battlefield"),
                "reopen reason should explain the departed attacker, got {reason:?}"
            );
        }
        other => panic!("expected reopened DeclareAttackers with reason, got {other:?}"),
    }

    // Survivors finish combat cleanly without the departed Bear.
    declare(&mut runner, P1, &[]).expect("P1 submits empty share after reopen");
    declare(&mut runner, P2, &[(bear_two, AttackTarget::Player(P0))])
        .expect("P2 completes combat with their own Bear");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "combat must advance past DeclareAttackers, got {:?}",
        runner.state().waiting_for
    );
    let committed = attackers_of(&runner);
    assert_eq!(
        committed,
        vec![(bear_two, AttackTarget::Player(P0))],
        "only P2's Bear attacks without the departed Bear"
    );
}
