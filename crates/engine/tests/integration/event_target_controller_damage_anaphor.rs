//! GameRunner integration regression for the "that creature's controller"
//! anaphor on ACTIVE-voice damage triggers.
//!
//! CR 120.1 is the rule this file exists to enforce: "an object that deals
//! damage is the source of that damage" — the DEALER — while the recipient is
//! the object that *receives* it. `GameEvent::DamageDealt` carries the two roles
//! in different fields (`source_id` vs `target`), and before the fix under test
//! every one of these cards read the DEALER through
//! `extract_source_from_event`. "That creature's controller" therefore resolved
//! to the attacking creature's own controller, so each card in the class
//! punished its own controller instead of its victim's.
//!
//! Every test here is deliberately **two-sided**: it asserts both that the
//! correct player was affected AND that the wrong player was not. A one-sided
//! assertion ("P1 lost life") passes on the pre-fix engine whenever the board is
//! symmetric, which is exactly the shape these regressions take.
//!
//! Coverage:
//!  1. **Flayed Nim** — `Effect::LoseLife` with a dynamic amount, exercising
//!     `TargetFilter::EventTargetController`.
//!  2. **Bellowing Fiend** — a two-clause chain that damages BOTH the
//!     recipient's controller and "you", so the pre-fix engine doubles up on one
//!     player. Inherently two-sided.
//!  3. **Maarika, Brutal Gladiator** — exercises the other new variant,
//!     `ControllerRef::EventTargetController`, through a CR 120.10 excess-damage
//!     intervening-if and a `Sacrifice` population scope.
//!  4. **Repercussion, Druid's Call, Expedited Inheritance** — the PASSIVE-voice
//!     form ("whenever a creature is dealt damage"), whose controller anaphor
//!     names the damaged creature's controller.
//!  5. **Expedited Inheritance decline** — a declined exile renews no earlier
//!     resolution's cards, which still expire at their original end of turn.
//!  6. **Repercussion and Bellowing Fiend after a blink** — the damaged object's
//!     last controller is hit, not the new object's; a control change without a
//!     zone change still reads the current controller.
//!  7. **Expedited Inheritance with no card to exile** — an empty library or a
//!     player who left the game is never offered the exile; one card still is.
//!
//! CR 120.1 + CR 120.10 + CR 109.4 + CR 510.1 + CR 608.2c + CR 608.2h.

use engine::game::combat::AttackTarget;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::CastingPermission;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const FLAYED_NIM_TEXT: &str = "Whenever this creature deals combat damage to a creature, that \
                               creature's controller loses that much life.";

const BELLOWING_FIEND_TEXT: &str = "Whenever this creature deals damage to a creature, this \
                                    creature deals 3 damage to that creature's controller and 3 \
                                    damage to you.";

const MAARIKA_TEXT: &str = "Whenever Maarika deals damage to a creature, if that creature was \
                            dealt excess damage this turn, that creature's controller sacrifices \
                            a noncreature, nonland permanent.";

/// Drive from the current state through the end of combat, answering combat
/// prompts: `attacker` attacks `defend_player`, `blocker` blocks it, and every
/// other priority window is auto-passed. Mirrors the driver in
/// `weeping_angel_combat_prevention.rs`.
fn run_combat(
    runner: &mut engine::game::scenario::GameRunner,
    attacker_player: engine::types::player::PlayerId,
    attacker: engine::types::identifiers::ObjectId,
    defend_player: engine::types::player::PlayerId,
    blocker: Option<engine::types::identifiers::ObjectId>,
) {
    let mut attacked = false;
    let mut blocked = false;

    for _ in 0..400 {
        match runner.state().phase {
            Phase::EndCombat | Phase::PostCombatMain => break,
            _ => {}
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.act(GameAction::PassPriority).is_err() {
                    break;
                }
            }
            WaitingFor::OrderTriggers { .. } => {
                if runner
                    .act(GameAction::OrderTriggers { order: vec![0] })
                    .is_err()
                {
                    break;
                }
            }
            WaitingFor::DeclareAttackers { player, .. } if !attacked => {
                attacked = true;
                let attacks = if player == attacker_player {
                    vec![(attacker, AttackTarget::Player(defend_player))]
                } else {
                    vec![]
                };
                if runner.declare_attackers(&attacks).is_err() {
                    break;
                }
            }
            WaitingFor::DeclareAttackers { .. } => {
                if runner.declare_attackers(&[]).is_err() {
                    break;
                }
            }
            WaitingFor::DeclareBlockers { .. } if !blocked => {
                blocked = true;
                let blocks = if let Some(blk) = blocker {
                    vec![(blk, attacker)]
                } else {
                    vec![]
                };
                if runner.declare_blockers(&blocks).is_err() {
                    break;
                }
            }
            WaitingFor::DeclareBlockers { .. } => {
                if runner.declare_blockers(&[]).is_err() {
                    break;
                }
            }
            _ => break,
        }
    }
}

/// CR 120.1 + CR 109.4: Flayed Nim's "that creature's controller loses that much
/// life" must charge the BLOCKER's controller (P1), not Flayed Nim's own
/// controller (P0).
///
/// Discriminating: before the fix, the anaphor lowered to
/// `TargetFilter::ParentTargetController`, which — with no parent target on an
/// untargeted trigger — fell through to `extract_source_from_event`, i.e. the
/// damage DEALER. P0 lost the life instead of P1. The paired `P0` assertion is
/// what makes this regression non-vacuous: asserting only "P1 lost 3" would also
/// have held on the broken engine if both players happened to lose life.
#[test]
fn flayed_nim_combat_damage_drains_the_blockers_controller_not_its_own() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 20);
    scenario.with_life(P1, 20);

    // P0's Flayed Nim: 3 power, 4 toughness so it survives the 1/1 block and the
    // trigger resolves with the creature still on the battlefield.
    let nim = scenario
        .add_creature_from_oracle(P0, "Flayed Nim", 3, 4, FLAYED_NIM_TEXT)
        .id();
    // P1 controls a 1/1 creature that blocks. It is OWNED by P0 and controlled
    // by P1 so the fixture discriminates controller from owner: an
    // owner-based implementation of the anaphor would resolve to P0 and fail
    // the assertions below, even though CR 109.4 (not CR 108.3) governs here.
    let blocker = scenario
        .add_creature(P0, "Blocker", 1, 1)
        .controlled_by(P1)
        .id();

    let mut runner = scenario.build();
    runner.advance_to_combat();
    run_combat(&mut runner, P0, nim, P1, Some(blocker));
    runner.advance_until_stack_empty();

    let p0_life = runner
        .state()
        .players
        .iter()
        .find(|p| p.id == P0)
        .unwrap()
        .life;
    let p1_life = runner
        .state()
        .players
        .iter()
        .find(|p| p.id == P1)
        .unwrap()
        .life;

    // CR 120.1: the damage RECIPIENT is the blocker, so its controller (P1)
    // loses life equal to the 3 damage dealt.
    assert_eq!(
        p1_life, 17,
        "P1 controls the damaged blocker, so P1 must lose 3 life (CR 120.1 + CR 109.4); \
         got {p1_life}"
    );
    // Two-sided: the DEALER's controller must be untouched. Blocked combat deals
    // no damage to the defending player and the blocker deals creature damage
    // only, so P0's life total cannot legitimately move.
    assert_eq!(
        p0_life, 20,
        "P0 controls Flayed Nim (the damage SOURCE, CR 120.1) and must NOT lose life; \
         losing life here is the pre-fix dealer-controller misbinding. got {p0_life}"
    );
}

/// CR 120.1 + CR 109.4: Bellowing Fiend deals 3 to the damaged creature's
/// controller AND 3 to its own controller. The two halves must land on DIFFERENT
/// players.
///
/// Discriminating by construction: before the fix both clauses resolved to P0,
/// so P0 took 6 and P1 took 0. The split assertion cannot pass on the broken
/// engine under any board symmetry.
#[test]
fn bellowing_fiend_splits_damage_between_victims_controller_and_its_own() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 20);
    scenario.with_life(P1, 20);

    // 2/5: survives the block, and its 2 combat damage is sub-lethal to the 1/3
    // blocker so the recipient is still on the battlefield when the trigger
    // resolves (the LKI path is covered by the Maarika case below).
    let fiend = scenario
        .add_creature_from_oracle(P0, "Bellowing Fiend", 2, 5, BELLOWING_FIEND_TEXT)
        .id();
    // Owned by P0, controlled by P1 — see the Flayed Nim fixture: this keeps the
    // test sensitive to a controller-vs-owner mix-up (CR 109.4 vs CR 108.3).
    let blocker = scenario
        .add_creature(P0, "Blocker", 1, 3)
        .controlled_by(P1)
        .id();

    let mut runner = scenario.build();
    runner.advance_to_combat();
    run_combat(&mut runner, P0, fiend, P1, Some(blocker));
    runner.advance_until_stack_empty();

    let p0_life = runner
        .state()
        .players
        .iter()
        .find(|p| p.id == P0)
        .unwrap()
        .life;
    let p1_life = runner
        .state()
        .players
        .iter()
        .find(|p| p.id == P1)
        .unwrap()
        .life;

    // CR 120.1: "that creature's controller" is the blocker's controller, P1.
    assert_eq!(
        p1_life, 17,
        "P1 controls the damaged creature and must take the 3 damage from \
         \"that creature's controller\" (CR 120.1); got {p1_life}"
    );
    // CR 109.5: "and 3 damage to you" is the ability's controller, P0 — exactly
    // once. 14 here would mean both clauses hit P0 (the pre-fix behaviour).
    assert_eq!(
        p0_life, 17,
        "P0 must take exactly the 3 damage from the \"and 3 damage to you\" clause \
         (CR 109.5). 14 means both clauses resolved onto the dealer's controller, \
         which is the bug under test. got {p0_life}"
    );
}

/// CR 120.10 + CR 109.4 + CR 608.2h: Maarika's excess-damage trigger makes the
/// DAMAGED creature's controller sacrifice a noncreature, nonland permanent.
///
/// This is the `ControllerRef::EventTargetController` path — the anaphor scopes a
/// `Sacrifice` population rather than naming a player outright, so it travels
/// through `TypedFilter.controller` and `sacrifice::controller_scope` instead of
/// the effect's target slot.
///
/// Also covers the CR 608.2h LKI fallback that makes this variant work at all:
/// Maarika's 7 power is lethal to the 1/1 blocker, so CR 704.5g has already put
/// the recipient into a graveyard by the time the trigger resolves, at which
/// point CR 109.4 says it no longer has a controller. Without the last-known
/// information lookup the anaphor would resolve to nobody and the sacrifice
/// would silently not happen.
#[test]
fn maarika_excess_damage_makes_the_victims_controller_sacrifice() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);

    // 7/4 — the printed P/T. 7 damage to a 1/1 is 6 excess (CR 120.10).
    let maarika = scenario
        .add_creature_from_oracle(P0, "Maarika, Brutal Gladiator", 7, 4, MAARIKA_TEXT)
        .id();
    // Owned by P0, controlled by P1. This matters most here: the creature dies
    // to the excess damage, and CR 400.3 sends it to its OWNER's graveyard
    // (P0's) while the CR 608.2h LKI snapshot holds its at-departure CONTROLLER
    // (P1). An owner-based resolution would therefore make P0 sacrifice — the
    // exact confusion the two-sided assertions below catch.
    let blocker = scenario
        .add_creature(P0, "Chump Blocker", 1, 1)
        .controlled_by(P1)
        .id();

    // Both players control exactly one noncreature, nonland permanent, so the
    // test is two-sided: only the victim's controller may lose theirs.
    let p0_artifact = scenario.add_artifact_from_oracle(P0, "P0 Trinket", "").id();
    let p1_artifact = scenario.add_artifact_from_oracle(P1, "P1 Trinket", "").id();

    let mut runner = scenario.build();
    runner.advance_to_combat();
    run_combat(&mut runner, P0, maarika, P1, Some(blocker));
    runner.advance_until_stack_empty();

    // CR 120.10 + CR 109.4: P1 CONTROLLED the creature dealt excess damage, so
    // P1 sacrifices. CR 608.2h + CR 400.3: the creature is already in P0's
    // graveyard (its OWNER's, CR 400.3) and its live `controller` has been
    // reset to that owner by `reset_for_battlefield_exit`, so this only
    // resolves correctly by reading the LKI snapshot's at-departure controller.
    // A live-first read returns P0 here and fails — which is exactly what this
    // fixture caught once owner and controller were made to diverge.
    assert_eq!(
        runner.state().objects[&p1_artifact].zone,
        Zone::Graveyard,
        "P1 controlled the creature dealt excess damage, so P1's noncreature, \
         nonland permanent must be sacrificed (CR 120.10 + CR 109.4)"
    );
    // Two-sided: Maarika's own controller keeps their permanent.
    assert_eq!(
        runner.state().objects[&p0_artifact].zone,
        Zone::Battlefield,
        "P0 controls Maarika (the damage SOURCE, CR 120.1) and must NOT sacrifice; \
         a sacrifice here is the pre-fix dealer-controller misbinding"
    );
}

const BLASPHEMOUS_ACT_TEXT: &str = "This spell costs {1} less to cast for each creature on the \
                                    battlefield.\nBlasphemous Act deals 13 damage to each \
                                    creature.";

fn card_db() -> &'static engine::database::CardDatabase {
    shared_card_db().expect("the integration card fixture must load")
}

fn life(runner: &engine::game::scenario::GameRunner, player: PlayerId) -> i32 {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == player)
        .unwrap()
        .life
}

fn assert_resolved(runner: &engine::game::scenario::GameRunner) {
    assert!(runner.state().stack.is_empty(), "stack must be empty");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected Priority, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 603.2c + CR 120.3a + CR 608.2h: each Repercussion trigger damages the
/// controller of the creature dealt damage, read through LKI after it died.
#[test]
fn repercussion_damages_each_damaged_creatures_controller_not_the_dealers() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 40);
    scenario.with_life(P1, 40);

    scenario.add_real_card(P0, "Repercussion", Zone::Battlefield, card_db());
    let bears = [
        scenario.add_creature(P0, "Grizzly Bears", 2, 2).id(),
        scenario.add_creature(P1, "Grizzly Bears", 2, 2).id(),
        scenario.add_creature(P1, "Grizzly Bears", 2, 2).id(),
    ];
    let act = scenario
        .add_spell_to_hand_from_oracle(P0, "Blasphemous Act", false, BLASPHEMOUS_ACT_TEXT)
        .id();

    let mut runner = scenario.build();
    runner.cast(act).resolve();
    runner.advance_until_stack_empty();

    for bear in bears {
        assert_eq!(runner.state().objects[&bear].zone, Zone::Graveyard);
    }
    assert_resolved(&runner);
    assert_eq!(life(&runner, P0), 27, "P0 controlled one damaged creature");
    assert_eq!(life(&runner, P1), 14, "P1 controlled two damaged creatures");
}

const SHOCK_TEXT: &str = "Shock deals 2 damage to any target.";

fn tokens_controlled_by(runner: &engine::game::scenario::GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .battlefield
        .iter()
        .filter(|id| {
            let obj = &runner.state().objects[*id];
            obj.is_token && obj.controller == player
        })
        .count()
}

/// CR 111.2: Druid's Call's "its controller creates" makes the enchanted
/// creature's controller the tokens' creator, not the Aura's or Shock's.
#[test]
fn druids_call_tokens_go_to_the_enchanted_creatures_controller() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);

    let host = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let aura = scenario.add_real_card(P0, "Druid's Call", Zone::Hand, card_db());
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]); 2],
    );
    let shock = scenario
        .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK_TEXT)
        .id();

    let mut runner = scenario.build();
    runner.cast(aura).target_object(host).resolve();
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(host))
    );

    runner.cast(shock).target_object(host).resolve();
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&host].damage_marked(Reader::Outside),
        2
    );
    assert_resolved(&runner);
    assert_eq!(
        tokens_controlled_by(&runner, P1),
        2,
        "P1 creates the Squirrels"
    );
    assert_eq!(tokens_controlled_by(&runner, P0), 0, "P0 creates none");
}

struct ExpeditedFixture {
    runner: engine::game::scenario::GameRunner,
    expedited: engine::types::identifiers::ObjectId,
    p0_library: [engine::types::identifiers::ObjectId; 2],
    p1_library: [engine::types::identifiers::ObjectId; 3],
}

/// P0 controls Expedited Inheritance and Shocks P1's Hill Giant, then the
/// trigger resolves up to its "may" prompt.
fn shock_p1_creature_under_expedited_inheritance() -> ExpeditedFixture {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);

    let expedited =
        scenario.add_real_card(P0, "Expedited Inheritance", Zone::Battlefield, card_db());
    let host = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let p0_library = [
        scenario.add_card_to_library_top(P0, "P0 Card A"),
        scenario.add_card_to_library_top(P0, "P0 Card B"),
    ];
    let p1_library = [
        scenario.add_card_to_library_top(P1, "P1 Card A"),
        scenario.add_card_to_library_top(P1, "P1 Card B"),
        scenario.add_card_to_library_top(P1, "P1 Card C"),
    ];
    let shock = scenario
        .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK_TEXT)
        .id();

    let mut runner = scenario.build();
    runner
        .cast(shock)
        .target_object(host)
        .commit()
        .stop_at_optional()
        .resolve();
    ExpeditedFixture {
        runner,
        expedited,
        p0_library,
        p1_library,
    }
}

impl ExpeditedFixture {
    fn p1_decides(&mut self, accept: bool) {
        decide_expedited(&mut self.runner, self.expedited, P1, accept);
    }
}

/// `chooser` (the damaged creature's controller) answers Expedited
/// Inheritance's "may", and the trigger finishes resolving.
fn decide_expedited(
    runner: &mut engine::game::scenario::GameRunner,
    expedited: ObjectId,
    chooser: PlayerId,
    accept: bool,
) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, source_id, .. }
                if player == chooser && source_id == expedited
        ),
        "the damaged creature's controller decides, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept })
        .expect("the chooser answers the may");
    runner.advance_until_stack_empty();
    assert_resolved(runner);
}

/// CR 603.5 + CR 608.2d + CR 608.2c: P0 controls the trigger, but P1 (the
/// damaged creature's controller) chooses, exiles from their own library, and
/// may play those cards.
#[test]
fn expedited_inheritance_exiles_and_grants_to_the_damaged_creatures_controller() {
    let mut fixture = shock_p1_creature_under_expedited_inheritance();
    fixture.p1_decides(true);
    let ExpeditedFixture {
        runner,
        p0_library,
        p1_library,
        ..
    } = fixture;

    for card in p0_library {
        assert_eq!(runner.state().objects[&card].zone, Zone::Library);
    }
    // `add_card_to_library_top` puts each later card on top, so C and B are the top two.
    assert_eq!(runner.state().objects[&p1_library[0]].zone, Zone::Library);
    for card in &p1_library[1..] {
        let obj = &runner.state().objects[card];
        assert_eq!(obj.zone, Zone::Exile);
        assert!(
            obj.casting_permissions.iter().any(|p| matches!(
                p,
                CastingPermission::PlayFromExile { granted_to, .. } if *granted_to == P1
            )),
            "P1 may play the exiled card, got {:?}",
            obj.casting_permissions
        );
        assert!(
            !obj.casting_permissions.iter().any(|p| matches!(
                p,
                CastingPermission::PlayFromExile { granted_to, .. } if *granted_to == P0
            )),
            "P0 must not be granted the card"
        );
    }
}

/// CR 603.5 + CR 608.2d: when P1 declines, nothing is exiled and nobody is
/// granted anything.
#[test]
fn expedited_inheritance_decline_exiles_nothing() {
    let mut fixture = shock_p1_creature_under_expedited_inheritance();
    fixture.p1_decides(false);

    for card in fixture.p0_library.iter().chain(&fixture.p1_library) {
        let obj = &fixture.runner.state().objects[card];
        assert_eq!(obj.zone, Zone::Library);
        assert!(obj.casting_permissions.is_empty());
    }
}

fn play_from_exile_grants(runner: &engine::game::scenario::GameRunner, card: ObjectId) -> usize {
    runner.state().objects[&card]
        .casting_permissions
        .iter()
        .filter(|p| matches!(p, CastingPermission::PlayFromExile { .. }))
        .count()
}

fn add_mana(runner: &mut engine::game::scenario::GameRunner, player: PlayerId, mana: &[ManaType]) {
    for &color in mana {
        let _ = runner
            .state_mut()
            .add_mana_to_pool(player, ManaUnit::new(color, ObjectId(0), false, vec![]));
    }
}

/// Drive the real turn structure, declaring no attackers or blockers, until
/// `turn`'s precombat main phase has priority on an empty stack.
fn advance_to_turn_main(runner: &mut engine::game::scenario::GameRunner, turn: u32) {
    for _ in 0..400 {
        let state = runner.state();
        if state.turn_number == turn
            && state.phase == Phase::PreCombatMain
            && state.stack.is_empty()
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        match state.waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("declare no attackers");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("declare no blockers");
            }
            other => panic!("unexpected prompt while advancing to turn {turn}: {other:?}"),
        }
    }
    panic!("never reached turn {turn}'s precombat main phase");
}

/// P0 controls Expedited Inheritance and has accepted it once on its own Hill
/// Giant, so the top two cards of P0's library are exiled, each with one
/// permission; P1 has a Hill Giant and `p1_library_cards` library cards.
struct EarlierExile {
    runner: engine::game::scenario::GameRunner,
    expedited: ObjectId,
    p1_giant: ObjectId,
    p0_exiled: [ObjectId; 2],
    p1_library: Vec<ObjectId>,
    shock: ObjectId,
}

fn expedited_after_an_earlier_accept(p1_library_cards: usize) -> EarlierExile {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);

    let expedited =
        scenario.add_real_card(P0, "Expedited Inheritance", Zone::Battlefield, card_db());
    let p0_giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let p1_giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    for n in 0..3 {
        scenario.add_card_to_library_top(P0, &format!("P0 Filler {n}"));
    }
    let p0_exiled = [
        scenario.add_card_to_library_top(P0, "P0 Card A"),
        scenario.add_card_to_library_top(P0, "P0 Card B"),
    ];
    let p1_library = (0..p1_library_cards)
        .map(|n| scenario.add_card_to_library_top(P1, &format!("P1 Card {n}")))
        .collect();
    let first_shock = scenario
        .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK_TEXT)
        .id();
    let shock = scenario
        .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK_TEXT)
        .id();

    let mut runner = scenario.build();
    runner
        .cast(first_shock)
        .target_object(p0_giant)
        .commit()
        .stop_at_optional()
        .resolve();
    decide_expedited(&mut runner, expedited, P0, true);
    for card in p0_exiled {
        assert_eq!(runner.state().objects[&card].zone, Zone::Exile);
        assert_eq!(play_from_exile_grants(&runner, card), 1);
    }
    EarlierExile {
        runner,
        expedited,
        p1_giant,
        p0_exiled,
        p1_library,
        shock,
    }
}

/// CR 608.2c + CR 611.2a: P1's declined exile on P0's next turn grants nothing,
/// so P0's earlier cards keep one permission and lose it at the end of that turn.
#[test]
fn expedited_inheritance_decline_renews_no_earlier_exile() {
    let EarlierExile {
        mut runner,
        expedited,
        p1_giant,
        p0_exiled,
        p1_library,
        shock,
    } = expedited_after_an_earlier_accept(3);
    let accepted_turn = runner.state().turn_number;

    advance_to_turn_main(&mut runner, accepted_turn + 2);
    assert_eq!(runner.state().active_player, P0);
    let p1_library_before = runner.state().library_of(P1).len();
    runner
        .cast(shock)
        .target_object(p1_giant)
        .commit()
        .stop_at_optional()
        .resolve();
    decide_expedited(&mut runner, expedited, P1, false);

    assert_eq!(runner.state().library_of(P1).len(), p1_library_before);
    for card in &p1_library {
        assert!(runner.state().objects[card].casting_permissions.is_empty());
    }
    for card in p0_exiled {
        assert_eq!(
            play_from_exile_grants(&runner, card),
            1,
            "the declined exile must not grant P0's earlier card again"
        );
    }

    advance_to_turn_main(&mut runner, accepted_turn + 3);
    for card in p0_exiled {
        assert_eq!(runner.state().objects[&card].zone, Zone::Exile);
        assert_eq!(
            play_from_exile_grants(&runner, card),
            0,
            "the earlier permission ends with P0's next turn"
        );
    }
}

/// CR 400.7 + CR 608.2h: Ephemerate returns the damaged Hill Giant as a new
/// object under P1, so Repercussion still damages P0, who last controlled the
/// creature that was dealt damage.
#[test]
fn repercussion_after_a_blink_damages_the_damaged_objects_controller() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 20);
    scenario.with_life(P1, 20);

    let repercussion = scenario.add_real_card(P0, "Repercussion", Zone::Battlefield, card_db());
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let treason = scenario.add_real_card(P0, "Act of Treason", Zone::Hand, card_db());
    let ephemerate = scenario.add_real_card(P0, "Ephemerate", Zone::Hand, card_db());
    let shock = scenario
        .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK_TEXT)
        .id();

    let mut runner = scenario.build();
    add_mana(
        &mut runner,
        P0,
        &[ManaType::Red, ManaType::Colorless, ManaType::Colorless],
    );
    runner.cast(treason).target_object(giant).resolve();
    assert_eq!(runner.state().objects[&giant].controller, P0);

    let mut shocking = runner.cast(shock).target_object(giant).commit();
    shocking.act(GameAction::PassPriority).expect("P0 passes");
    shocking.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, repercussion);

    add_mana(&mut runner, P0, &[ManaType::White]);
    runner.cast(ephemerate).target_object(giant).resolve();
    runner.advance_until_stack_empty();

    assert_resolved(&runner);
    assert_eq!(runner.state().objects[&giant].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&giant].controller, P1);
    assert_eq!(life(&runner, P0), 18, "P0 controlled the damaged creature");
    assert_eq!(
        life(&runner, P1),
        20,
        "P1 controls only the returned object"
    );
}

/// CR 608.2h: Ray of Command takes the damaged Hill Giant without a zone change,
/// so Repercussion damages its controller as the trigger resolves, P0.
#[test]
fn repercussion_after_a_control_change_damages_the_current_controller() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 20);
    scenario.with_life(P1, 20);

    let repercussion = scenario.add_real_card(P0, "Repercussion", Zone::Battlefield, card_db());
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let ray = scenario.add_real_card(P0, "Ray of Command", Zone::Hand, card_db());
    let shock = scenario
        .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK_TEXT)
        .id();

    let mut runner = scenario.build();
    let mut shocking = runner.cast(shock).target_object(giant).commit();
    shocking.act(GameAction::PassPriority).expect("P0 passes");
    shocking.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, repercussion);

    add_mana(
        &mut runner,
        P0,
        &[
            ManaType::Blue,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    let mut stealing = runner.cast(ray).target_object(giant).commit();
    stealing.act(GameAction::PassPriority).expect("P0 passes");
    stealing.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(runner.state().objects[&giant].controller, P0);
    assert_eq!(runner.state().stack.len(), 1);
    runner.advance_until_stack_empty();

    assert_resolved(&runner);
    assert_eq!(
        life(&runner, P0),
        18,
        "P0 controls the damaged creature now"
    );
    assert_eq!(life(&runner, P1), 20);
}

/// CR 400.7 + CR 608.2h: P1 blinks the Horned Turtle that Bellowing Fiend
/// damaged, returning it under its owner P0; "that creature's controller" is
/// still P1, so each player takes 3.
#[test]
fn bellowing_fiend_after_a_blink_damages_the_damaged_objects_controller() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 20);
    scenario.with_life(P1, 20);

    let fiend = scenario.add_real_card(P0, "Bellowing Fiend", Zone::Battlefield, card_db());
    let turtle = scenario
        .add_creature(P0, "Horned Turtle", 1, 4)
        .controlled_by(P1)
        .id();
    let prey = scenario.add_real_card(P0, "Prey Upon", Zone::Hand, card_db());
    let ephemerate = scenario.add_real_card(P1, "Ephemerate", Zone::Hand, card_db());

    let mut runner = scenario.build();
    add_mana(&mut runner, P0, &[ManaType::Green]);
    let mut fighting = runner.cast(prey).target_objects(&[fiend, turtle]).commit();
    fighting.act(GameAction::PassPriority).expect("P0 passes");
    fighting.act(GameAction::PassPriority).expect("P1 passes");
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, fiend);
    runner.act(GameAction::PassPriority).expect("P0 passes");

    add_mana(&mut runner, P1, &[ManaType::White]);
    runner.cast(ephemerate).target_object(turtle).resolve();
    runner.advance_until_stack_empty();

    assert_resolved(&runner);
    assert_eq!(runner.state().objects[&turtle].controller, P0);
    assert_eq!(life(&runner, P1), 17, "P1 controlled the damaged creature");
    assert_eq!(life(&runner, P0), 17, "P0 takes only \"3 damage to you\"");
}

/// CR 608.2d: P1's library is empty, so the exile is never offered and the
/// following grant renews nothing.
#[test]
fn expedited_inheritance_offers_no_exile_from_an_empty_library() {
    let EarlierExile {
        mut runner,
        p1_giant,
        p0_exiled,
        shock,
        ..
    } = expedited_after_an_earlier_accept(0);
    runner
        .cast(shock)
        .target_object(p1_giant)
        .commit()
        .stop_at_optional()
        .resolve();

    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ),
        "an exile from an empty library is not an option, got {:?}",
        runner.state().waiting_for
    );
    assert_resolved(&runner);
    assert_eq!(
        runner.state().objects[&p1_giant].damage_marked(Reader::Outside),
        2
    );
    for card in p0_exiled {
        assert_eq!(play_from_exile_grants(&runner, card), 1);
    }
}

/// CR 104.3a + CR 800.4a + CR 608.2d: P1 concedes with the trigger on the
/// stack, so their library has left the game and nobody is offered the exile.
#[test]
fn expedited_inheritance_offers_no_exile_to_a_player_who_left_the_game() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);

    let expedited =
        scenario.add_real_card(P0, "Expedited Inheritance", Zone::Battlefield, card_db());
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    scenario.add_card_to_library_top(P1, "P1 Card A");
    scenario.add_card_to_library_top(P1, "P1 Card B");
    let shock = scenario
        .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK_TEXT)
        .id();

    let mut runner = scenario.build();
    let mut shocking = runner.cast(shock).target_object(giant).commit();
    for _ in 0..3 {
        shocking
            .act(GameAction::PassPriority)
            .expect("each player passes");
    }
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, expedited);

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes");
    assert!(runner.state().players[1].is_eliminated);
    runner.advance_until_stack_empty();

    assert_resolved(&runner);
    assert!(
        runner.state().objects.values().all(|obj| !obj
            .casting_permissions
            .iter()
            .any(|p| matches!(p, CastingPermission::PlayFromExile { .. }))),
        "nothing was exiled to be played"
    );
}

/// CR 609.3: with one card in P1's library the exile is still an option, and
/// accepting exiles that card for P1 to play.
#[test]
fn expedited_inheritance_offers_the_exile_with_one_card_left() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);

    let expedited =
        scenario.add_real_card(P0, "Expedited Inheritance", Zone::Battlefield, card_db());
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let only = scenario.add_card_to_library_top(P1, "P1 Only Card");
    let shock = scenario
        .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK_TEXT)
        .id();

    let mut runner = scenario.build();
    runner
        .cast(shock)
        .target_object(giant)
        .commit()
        .stop_at_optional()
        .resolve();
    decide_expedited(&mut runner, expedited, P1, true);

    assert_eq!(runner.state().objects[&only].zone, Zone::Exile);
    assert!(
        runner.state().objects[&only]
            .casting_permissions
            .iter()
            .any(|p| matches!(
                p,
                CastingPermission::PlayFromExile { granted_to, .. } if *granted_to == P1
            )),
        "P1 may play the exiled card"
    );
}
