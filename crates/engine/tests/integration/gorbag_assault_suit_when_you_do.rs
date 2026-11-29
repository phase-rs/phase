//! Gorbag of Minas Morgul's optional "you may sacrifice it. When you do, choose
//! one —" under a printed sacrifice bar.
//!
//! CR 608.2d + CR 608.2k: the gate that decides whether the up-front "you may"
//! prompt opens judges only objects the resolver itself binds. Gorbag's printed
//! `Sacrifice` uses a bare `ParentTarget` with no chosen targets, and `resolve`
//! reads that through the event-identity gate
//! (`affected_event_context_target`), which binds nothing here — it never
//! substitutes the trigger's source. The gate must therefore fail open and
//! offer the option even when Assault Suit ("can't be sacrificed") is equipped
//! to Gorbag; accepting sacrifices nothing, and the
//! `AbilityCondition::WhenYouDo` refused-referent guard keeps the reflexive
//! from firing (CR 603.12: the event the reflexive keys on never occurred).
//!
//! That unbound referent is a pre-existing parser/resolver gap, present with the
//! identical parse at merge base f88cbfd663, and outside this file's scope.
//! These tests pin the engine's current, gate-aligned behavior — not the ideal
//! one: a rules-ideal engine would suppress an impossible offer, but until the
//! resolver binds the damage dealer the gate and execution must agree.
//!
//! The Ray of Command test pins the refused-referent guard on a nonzero-cost
//! printed instant: P1 steals the equipped Gorbag while Gorbag's trigger is on
//! the stack, so the referent's controller changes to a player the sacrifice
//! instruction did not address. The offer still opens (fail-open), and it is
//! the resolver's refused-referent flag plus the
//! `AbilityCondition::WhenYouDo` gate that keep the reflexive from firing.
//!
//! The Spare Dagger tests are the positive control: they load the printed card
//! (Artifact — Equipment, {1}; "Equipped creature gets +1/+0 and has 'Whenever
//! this creature attacks, you may sacrifice Spare Dagger. When you do, this
//! creature deals 1 damage to any target.' Equip {1}") and prove that a
//! PERFORMED named-referent sacrifice still fires its "When you do" reflexive.
//! The guard suppresses only refused sacrifices.
//!
//! Not asserted elsewhere: for an unbarred Gorbag the same unbound referent
//! means accepting the offer sacrifices nothing, exactly as under Assault Suit.

use super::rules::{
    run_combat, GameAction, GameRunner, GameScenario, Phase, WaitingFor, Zone, P0, P1,
};
use crate::support::shared_card_db;
use engine::game::effects::attach;
use engine::game::game_object::AttachTarget;
use engine::game::layers::evaluate_layers;
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::game_state::StackEntryKind;
use engine::types::identifiers::ObjectId;
use engine::types::mana::parse_mtgjson_mana_cost;
use engine::types::TargetRef;

/// Verbatim Scryfall Oracle text (MIR).
const RAY_OF_COMMAND: &str = "Untap target creature an opponent controls and gain control of it until end of turn. That creature gains haste until end of turn. When you lose control of the creature, tap it.";

/// P0's Gorbag of Minas Morgul, with Assault Suit equipped to it when
/// `with_suit` (both loaded from the integration card fixture, so the printed
/// types/cost/stats/abilities are the production parse).
fn gorbag_board(with_suit: bool) -> (GameRunner, ObjectId) {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island", "Island", "Island"]);
    let gorbag = scenario.add_real_card(P0, "Gorbag of Minas Morgul", Zone::Battlefield, db);
    if with_suit {
        let suit = scenario.add_real_card(P0, "Assault Suit", Zone::Battlefield, db);
        let mut runner = scenario.build();
        let _ = attach::attach_to(runner.state_mut(), suit, gorbag);
        assert_eq!(
            runner.state().objects[&suit].attached_to,
            Some(AttachTarget::Object(gorbag)),
            "Assault Suit must be equipped to Gorbag"
        );
        (runner, gorbag)
    } else {
        (scenario.build(), gorbag)
    }
}

/// Gorbag attacks alone and deals combat damage to P1, which puts his printed
/// combat-damage trigger on the stack.
fn attack_with_gorbag(runner: &mut GameRunner, gorbag: ObjectId) {
    let p1_before = runner.life(P1);
    run_combat(runner, vec![gorbag], vec![]);
    assert!(
        runner.life(P1) < p1_before,
        "Gorbag must deal combat damage to P1"
    );
    assert!(
        runner.state().stack.iter().any(|entry| matches!(
            &entry.kind,
            StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == gorbag
        )),
        "Gorbag's combat-damage trigger must be on the stack: {:?}",
        runner.state().stack
    );
}

/// Drive the settled trigger answering every optional offer with "yes" and
/// failing on a reflexive mode choice. Returns whether an offer opened.
///
/// The offer's chooser is asserted to be P0 (the trigger's controller), so a
/// gate regression that judges a different player's object fails loudly.
fn drive_accepting_offer_without_reflexive(runner: &mut GameRunner) -> bool {
    let mut saw_offer = false;
    for _ in 0..60 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(player, P0, "the trigger's controller is the chooser");
                saw_offer = true;
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the optional sacrifice");
            }
            WaitingFor::AbilityModeChoice { .. } => {
                panic!("an unperformed sacrifice must not fire its 'when you do' reflexive")
            }
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes");
            }
            other => panic!("unexpected prompt driving the accepted sacrifice: {other:?}"),
        }
    }
    saw_offer
}

/// Recompute continuous effects after a raw `attach_to`; the granted attack
/// trigger lives on the equipped creature only after layer application.
fn relayer(runner: &mut GameRunner) {
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());
}

fn treasure_count(runner: &GameRunner) -> usize {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .filter(|id| {
            state.objects.get(*id).is_some_and(|obj| {
                obj.is_token && obj.card_types.subtypes.iter().any(|s| s == "Treasure")
            })
        })
        .count()
}

/// CR 608.2d + CR 608.2k + CR 701.21a: Gorbag's combat-damage `Sacrifice`
/// carries a bare `ParentTarget` with no chosen targets, and `resolve` binds
/// nothing for it (the pre-existing unbound-referent gap), so the offer must
/// open — the gate may not judge the Assault Suit-barred Gorbag the resolver
/// would never bind. Accepting sacrifices nothing; the refused-referent guard
/// keeps the reflexive from firing, so no modal choice is ever shown, nothing
/// is drawn and no Treasure is created.
#[test]
fn attacked_gorbag_under_assault_suit_accepts_but_sacrifices_nothing_and_fires_no_reflexive() {
    let (mut runner, gorbag) = gorbag_board(true);
    let hand_before = runner.state().players[0].hand.len();
    attack_with_gorbag(&mut runner, gorbag);

    let saw_offer = drive_accepting_offer_without_reflexive(&mut runner);
    assert!(
        saw_offer,
        "the bare-ParentTarget gate must fail open, so P0 is offered the sacrifice"
    );
    let s = runner.state();
    assert_eq!(
        s.objects[&gorbag].zone,
        Zone::Battlefield,
        "nothing is sacrificed: the resolver never binds the bare ParentTarget"
    );
    assert_eq!(
        s.players[0].hand.len(),
        hand_before,
        "the reflexive 'choose one' must not have offered/executed Draw a card"
    );
    assert_eq!(treasure_count(&runner), 0, "no Treasure may be created");
    assert!(s.stack.is_empty());
}

/// Mons's Goblin Raiders — printed vanilla Creature — Goblin, {R}, 1/1, no
/// rules text (fixture `mons's goblin raiders`).
///
/// CR 608.2d + CR 608.2k: the trigger's damage dealer is the Goblin, while the
/// ability's source is Gorbag. The gate must not substitute Gorbag for the
/// unbound bare `ParentTarget`; with Assault Suit on Gorbag, judging him would
/// suppress an offer the resolver could not consume either way. The offer
/// still opens, accepting sacrifices nothing (same pre-existing gap), and the
/// refused-referent guard keeps the reflexive from firing.
#[test]
fn goblin_damage_with_equipped_gorbag_still_offers_and_fires_no_reflexive() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island", "Island", "Island"]);
    let gorbag = scenario.add_real_card(P0, "Gorbag of Minas Morgul", Zone::Battlefield, db);
    let suit = scenario.add_real_card(P0, "Assault Suit", Zone::Battlefield, db);
    let goblin = scenario.add_real_card(P0, "Mons's Goblin Raiders", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let _ = attach::attach_to(runner.state_mut(), suit, gorbag);
    relayer(&mut runner);
    let hand_before = runner.state().players[0].hand.len();

    let p1_before = runner.life(P1);
    run_combat(&mut runner, vec![goblin], vec![]);
    assert!(
        runner.life(P1) < p1_before,
        "the Goblin must deal combat damage to P1"
    );
    assert!(
        runner.state().stack.iter().any(|entry| matches!(
            &entry.kind,
            StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == gorbag
        )),
        "Gorbag's combat-damage trigger must be on the stack: {:?}",
        runner.state().stack
    );

    let saw_offer = drive_accepting_offer_without_reflexive(&mut runner);
    assert!(
        saw_offer,
        "the gate must not judge Gorbag in place of the unbound damage dealer, \
         so the offer still opens"
    );
    let s = runner.state();
    assert_eq!(
        s.objects[&goblin].zone,
        Zone::Battlefield,
        "nothing is sacrificed: the resolver never binds the bare ParentTarget"
    );
    assert_eq!(
        s.objects[&gorbag].zone,
        Zone::Battlefield,
        "Gorbag is neither the bound referent nor sacrificed"
    );
    assert_eq!(
        s.players[0].hand.len(),
        hand_before,
        "the reflexive 'choose one' must not have offered/executed Draw a card"
    );
    assert_eq!(treasure_count(&runner), 0, "no Treasure may be created");
    assert!(s.stack.is_empty());
}

/// Spare Dagger — printed Artifact — Equipment, {1}. Verbatim fixture text
/// (`spare dagger`; Scryfall): "Equipped creature gets +1/+0 and has 'Whenever
/// this creature attacks, you may sacrifice Spare Dagger. When you do, this
/// creature deals 1 damage to any target.' Equip {1}".
///
/// Grizzly Bears — printed Creature — Bear, {1}{G}, 2/2, no rules text
/// (fixture `grizzly bears`). A plain equipped attacker.
///
/// CR 608.2d + CR 603.12 control for the refused-referent guard: the named
/// referent Spare Dagger is not barred, so accepting the offer performs the
/// sacrifice and the "When you do" reflexive must fire (target P1, one damage).
#[test]
fn spare_dagger_performed_named_referent_sacrifice_still_fires_the_reflexive() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island", "Island"]);
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let dagger = scenario.add_real_card(P0, "Spare Dagger", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let _ = attach::attach_to(runner.state_mut(), dagger, bear);
    relayer(&mut runner);
    assert_eq!(
        runner.state().objects[&dagger].attached_to,
        Some(AttachTarget::Object(bear)),
        "Spare Dagger must be equipped to Grizzly Bears"
    );
    let life_before = runner.life(P1);

    run_combat(&mut runner, vec![bear], vec![]);

    let mut accepted = 0;
    let mut targeted = 0;
    for _ in 0..60 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(
                    player, P0,
                    "the offer is addressed to the attacker's controller"
                );
                accepted += 1;
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the Spare Dagger sacrifice");
            }
            WaitingFor::TriggerTargetSelection { player, .. } => {
                assert_eq!(player, P0);
                targeted += 1;
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(P1)),
                    })
                    .expect("the reflexive damage targets P1");
            }
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes");
            }
            other => panic!("unexpected prompt driving Spare Dagger: {other:?}"),
        }
    }

    assert_eq!(accepted, 1, "the unbarred Dagger must be offered once");
    assert_eq!(
        targeted, 1,
        "the performed sacrifice must fire its reflexive once"
    );
    let s = runner.state();
    assert_eq!(
        s.objects[&dagger].zone,
        Zone::Graveyard,
        "accepting the offer sacrifices Spare Dagger"
    );
    assert_eq!(
        s.objects[&bear].zone,
        Zone::Battlefield,
        "the equipped creature itself is not sacrificed"
    );
    assert_eq!(
        s.players[1].life,
        life_before - 1,
        "the Reflexive deals 1 damage to the chosen target"
    );
}

/// CR 608.2d + CR 603.12 decline control: refusing the same offer sacrifices
/// nothing, asks for no reflexive target, and deals no damage.
#[test]
fn spare_dagger_declined_offer_sacrifices_nothing_and_deals_no_damage() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island", "Island"]);
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let dagger = scenario.add_real_card(P0, "Spare Dagger", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let _ = attach::attach_to(runner.state_mut(), dagger, bear);
    relayer(&mut runner);
    let life_before = runner.life(P1);

    run_combat(&mut runner, vec![bear], vec![]);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, .. } if player == P0
        ),
        "the unbarred Dagger offers its sacrifice: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline the Spare Dagger sacrifice");
    runner.advance_until_stack_empty();

    let s = runner.state();
    assert_eq!(
        s.objects[&dagger].zone,
        Zone::Battlefield,
        "a declined offer sacrifices nothing"
    );
    assert_eq!(
        s.players[1].life, life_before,
        "no reflexive damage is dealt"
    );
    assert!(s.stack.is_empty());
}

/// CR 701.21a + CR 603.12: P1 steals the equipped Gorbag with Ray of Command —
/// paid at its printed {3}{U} from four untapped Islands — while Gorbag's
/// trigger is on the stack. The bare `ParentTarget` fails open, so the offer
/// still opens to the trigger's controller P0 even though the object it would
/// have named is now controlled by P1. P0's accepted offer sacrifices nothing
/// (the resolver binds no referent), so the "when you do" reflexive must not
/// fire: no modal choice, no card drawn, no Treasure.
#[test]
fn opponent_controlled_gorbag_refusal_does_not_fire_when_you_do() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island", "Island"]);
    let gorbag = scenario.add_real_card(P0, "Gorbag of Minas Morgul", Zone::Battlefield, db);
    let suit = scenario.add_real_card(P0, "Assault Suit", Zone::Battlefield, db);
    // CR 601.2g-h: the printed {3}{U} is paid from P1's four untapped Islands,
    // the auto-tap path neighbouring tests use; no cost override.
    for _ in 0..4 {
        scenario.add_real_card(P1, "Island", Zone::Battlefield, db);
    }
    let ray = scenario
        .add_spell_to_hand_from_oracle(P1, "Ray of Command", true, RAY_OF_COMMAND)
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{U}"))
        .id();
    let mut runner = scenario.build();
    let _ = attach::attach_to(runner.state_mut(), suit, gorbag);
    let hand_before = runner.state().players[0].hand.len();

    attack_with_gorbag(&mut runner, gorbag);

    // P1 gets priority above Gorbag's trigger and steals him.
    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { player } if player == P1 => break,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes");
            }
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
            }
            other => panic!("unexpected prompt before casting Ray: {other:?}"),
        }
    }
    let _ = runner.cast(ray).target_object(gorbag).commit();
    for _ in 0..12 {
        if runner.state().objects[&gorbag].controller == P1 {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes");
            }
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
            }
            other => panic!("unexpected prompt resolving Ray of Command: {other:?}"),
        }
    }
    assert_eq!(
        runner.state().objects[&gorbag].controller,
        P1,
        "Ray of Command must give P1 control of Gorbag"
    );

    let mut saw_offer = false;
    for _ in 0..60 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(player, P0, "the trigger's controller is still P0");
                saw_offer = true;
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the sacrifice");
            }
            WaitingFor::AbilityModeChoice { .. } => {
                panic!("a refused sacrifice must not fire its 'when you do' reflexive")
            }
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes");
            }
            other => panic!("unexpected prompt driving the stolen Gorbag: {other:?}"),
        }
    }
    assert!(
        saw_offer,
        "the bare ParentTarget fails open, so the offer still opens"
    );
    let s = runner.state();
    assert_eq!(
        s.objects[&gorbag].zone,
        Zone::Battlefield,
        "nothing is sacrificed: the resolver binds no referent for the stolen Gorbag"
    );
    assert_eq!(
        s.players[0].hand.len(),
        hand_before,
        "the refused sacrifice must not run the reflexive Draw a card"
    );
    assert_eq!(treasure_count(&runner), 0);
    assert!(s.stack.is_empty());
}
