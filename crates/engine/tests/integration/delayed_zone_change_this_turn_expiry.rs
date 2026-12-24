//! CR 603.7b + CR 514.2 — a filter-based zone-change delayed trigger with a
//! stated "this turn" duration ends at the creating turn's cleanup (#11961,
//! phase 1).
//!
//! CR 603.7b: "A delayed triggered ability will trigger only once—the next time
//! its trigger event occurs—unless it has a stated duration, such as 'this
//! turn.'" CR 514.2: in the cleanup step "all 'until end of turn' and 'this
//! turn' effects end." So "When that creature dies this turn, …" fires on a
//! death in the creating turn and never on a later one.
//!
//! Virulent Wound ruling: "If the creature is not put into a graveyard on the
//! turn Virulent Wound resolves, its controller won't get a poison counter."
//!
//! The persistent guard keeps the other half of CR 603.7b: with no stated
//! duration the trigger waits for its event on any turn. Ugin, the Ineffable
//! ruling: "If the Spirit leaves the battlefield for any reason, you'll put the
//! exiled card into your hand, even if Ugin left the battlefield before that
//! happened."
//!
//! Phase 2 — the pronouns of these delayed triggers name the right object (CR
//! 608.2c). In "When this creature dies this turn, return it …" (Golden
//! Guardian) the bare "it" names the creature that died, the trigger's own
//! source; a source that left and came back before the ability resolved is a
//! new object (CR 400.7) and is not returned. In "When it dies this turn, …"
//! (Turn Inside Out, Desperate Measures, Melira, the Living Cure) the bare "it"
//! names the spell's or ability's single declared target.
//!
//! Golden Guardian rulings: "If Golden Guardian leaves the battlefield before
//! its activated ability has resolved, it won't be returned to the battlefield
//! when the ability resolves." and "Once Golden Guardian's activated ability
//! has resolved, it will return to the battlefield transformed if it dies for
//! any reason in that turn."
//!
//! Desperate Measures ruling: "As long as you control it, you will get to draw
//! two cards when the target creature goes to the graveyard, regardless of
//! whether it died due to having 0 toughness or something else."

use engine::game::game_object::BackFaceData;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::{CardType, CoreType};
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

// ---------------------------------------------------------------- Oracle text
// Verbatim Oracle text (MTGJSON). A paraphrase can take a different parser
// branch and go green while the real card stays broken.

const VIRULENT_WOUND: &str = "Put a -1/-1 counter on target creature. When that creature dies this turn, its controller gets a poison counter.";

const WAR_BARGE: &str = "{3}: Target creature gains islandwalk until end of turn. When this artifact leaves the battlefield this turn, destroy that creature. A creature destroyed this way can't be regenerated. (A creature with islandwalk can't be blocked as long as defending player controls an Island.)";

const SCINTILLATING_ENCORE: &str = "Target creature you control perpetually gets +2/+0. When that creature dies this turn, return it to the battlefield tapped under its owner's control.";

const UGIN_THE_INEFFABLE: &str = "Colorless spells you cast cost {2} less to cast.\n[+1]: Exile the top card of your library face down and look at it. Create a 2/2 colorless Spirit creature token. When that token leaves the battlefield, put the exiled card into your hand.\n[\u{2212}3]: Destroy target permanent that's one or more colors.";

const MURDER: &str = "Destroy target creature.";

const SHATTER: &str = "Destroy target artifact.";

const GOLDEN_GUARDIAN: &str = "Defender\n{2}: This creature fights another target creature you control. When this creature dies this turn, return it to the battlefield transformed under your control.";

const TURN_INSIDE_OUT: &str = "Target creature gets +3/+0 until end of turn. When it dies this turn, manifest dread. (Look at the top two cards of your library. Put one onto the battlefield face down as a 2/2 creature and the other into your graveyard. Turn it face up any time for its mana cost if it's a creature card.)";

const DESPERATE_MEASURES: &str = "Target creature gets +1/-1 until end of turn. When it dies under your control this turn, draw two cards.";

const MELIRA: &str = "If you would get one or more poison counters, instead you get one poison counter and you can't get additional poison counters this turn.\nExile Melira: Choose another target creature or artifact. When it's put into a graveyard this turn, return that card to the battlefield under its owner's control.";

const CLOUDSHIFT: &str =
    "Exile target creature you control, then return that card to the battlefield under your control.";

const ACT_OF_TREASON: &str = "Gain control of target creature until end of turn. Untap that creature. It gains haste until end of turn. (It can attack and {T} this turn.)";

const MIND_STONE: &str = "{T}: Add {C}.\n{1}, {T}, Sacrifice this artifact: Draw a card.";

// ---------------------------------------------------------------- Harness

fn new_scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Both players draw on the turns this file passes through.
    for i in 0..40 {
        scenario.add_card_to_library_top(P0, &format!("Filler {i}"));
        scenario.add_card_to_library_top(P1, &format!("Filler {i}"));
    }
    scenario
}

fn colorless(n: usize) -> Vec<ManaUnit> {
    (0..n)
        .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
        .collect()
}

/// Cast `spell` at `target` through the real cast pipeline and drain the stack,
/// returning the events emitted while the spell resolved.
fn cast_at(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) -> Vec<GameEvent> {
    let events = runner
        .cast(spell)
        .target_object(target)
        .resolve()
        .events()
        .to_vec();
    runner.advance_until_stack_empty();
    events
}

fn moved_to(events: &[GameEvent], object: ObjectId, zone: Zone) -> bool {
    events.iter().any(|e| {
        matches!(
            e,
            GameEvent::ZoneChanged { object_id, to, .. } if *object_id == object && *to == zone
        )
    })
}

/// Pass through the real turn driver to the precombat main phase of `player`'s
/// next turn. Every cleanup step in between runs (CR 514).
fn pass_to_next_precombat_main(runner: &mut GameRunner, player: PlayerId) {
    let start = runner.state().turn_number;
    for _ in 0..400 {
        let state = runner.state();
        if state.turn_number > start
            && state.active_player == player
            && state.phase == Phase::PreCombatMain
        {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("declare no attackers");
            }
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass priority");
            }
            other => panic!("unexpected prompt while passing turns: {other:?}"),
        }
    }
    panic!(
        "never reached {player:?}'s next precombat main phase (turn {}, phase {:?})",
        runner.state().turn_number,
        runner.state().phase
    );
}

/// CR 603.7b + CR 514.2: pass P0's cleanup — where a "this turn" watcher P0
/// created ends — and stop in P1's first precombat main phase, before P1's own
/// cleanup, so a watcher that outlived its turn would still be live here. P1
/// passes (CR 117.3d) so P0 holds priority and can cast an instant on P1's
/// turn.
fn pass_into_opponents_turn(runner: &mut GameRunner) {
    pass_to_next_precombat_main(runner, P1);
    runner.pass_holding_team().expect("P1 passes priority");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "P0 must hold priority in P1's main phase, got {:?}",
        runner.state().waiting_for
    );
}

// ---------------------------------------------------------------- Virulent Wound (WhenDies)

fn virulent_wound_board() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = new_scenario();
    let victim = scenario.add_creature(P1, "Centaur Courser", 3, 3).id();
    let wound = scenario
        .add_spell_to_hand_from_oracle(P0, "Virulent Wound", true, VIRULENT_WOUND)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    (scenario.build(), victim, wound, murder)
}

/// R1: a same-turn death gives the creature's controller a poison counter.
#[test]
fn virulent_wound_same_turn_death_gives_its_controller_a_poison_counter() {
    let (mut runner, victim, wound, murder) = virulent_wound_board();
    cast_at(&mut runner, wound, victim);

    let events = cast_at(&mut runner, murder, victim);
    assert!(
        moved_to(&events, victim, Zone::Graveyard),
        "reach-guard: Murder must kill the creature"
    );
    assert_eq!(runner.state().players[1].poison_counters, 1);
}

/// R2: a death on the opponent's turn gives nothing — the unfired "this turn" trigger
/// ended at the creating turn's cleanup.
#[test]
fn virulent_wound_later_turn_death_gives_nothing() {
    let (mut runner, victim, wound, murder) = virulent_wound_board();
    cast_at(&mut runner, wound, victim);
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "reach-guard: the delayed trigger must be installed"
    );

    pass_into_opponents_turn(&mut runner);
    assert!(
        runner.state().delayed_triggers.is_empty(),
        "CR 514.2: the 'this turn' trigger must end at its turn's cleanup"
    );

    let events = cast_at(&mut runner, murder, victim);
    assert!(
        moved_to(&events, victim, Zone::Graveyard),
        "reach-guard: Murder must kill the creature on P1's turn"
    );
    assert_eq!(runner.state().players[1].poison_counters, 0);
}

// ---------------------------------------------------------------- War Barge (WhenLeavesPlayFiltered)

fn war_barge_board() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = new_scenario();
    let barge = scenario
        .add_artifact_from_oracle(P0, "War Barge", WAR_BARGE)
        .id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let shatter = scenario
        .add_spell_to_hand_from_oracle(P0, "Shatter", true, SHATTER)
        .id();
    scenario.with_mana_pool(P0, colorless(3));
    let mut runner = scenario.build();
    runner.activate(barge, 0).target_object(bears).resolve();
    runner.advance_until_stack_empty();
    (runner, barge, bears, shatter)
}

/// R3: the Barge leaving the battlefield the same turn destroys the creature.
#[test]
fn war_barge_leaving_the_same_turn_destroys_that_creature() {
    let (mut runner, barge, bears, shatter) = war_barge_board();

    let events = cast_at(&mut runner, shatter, barge);
    assert!(
        moved_to(&events, barge, Zone::Graveyard),
        "reach-guard: Shatter must destroy the Barge"
    );
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
}

/// R4: the Barge leaving on the opponent's turn destroys nothing. The condition watches
/// the source while the payload hits the target.
#[test]
fn war_barge_leaving_on_a_later_turn_destroys_nothing() {
    let (mut runner, barge, bears, shatter) = war_barge_board();
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "reach-guard: the delayed trigger must be installed"
    );

    pass_into_opponents_turn(&mut runner);
    assert!(
        runner.state().delayed_triggers.is_empty(),
        "CR 514.2: the 'this turn' trigger must end at its turn's cleanup"
    );

    let events = cast_at(&mut runner, shatter, barge);
    assert!(
        moved_to(&events, barge, Zone::Graveyard),
        "reach-guard: Shatter must destroy the Barge on P1's turn"
    );
    assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
}

// ---------------------------------------------------------------- Scintillating Encore (WhenDies, returning payload)

fn scintillating_encore_board() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = new_scenario();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let encore = scenario
        .add_spell_to_hand_from_oracle(P0, "Scintillating Encore", true, SCINTILLATING_ENCORE)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let mut runner = scenario.build();
    cast_at(&mut runner, encore, bears);
    assert_eq!(
        runner.state().objects[&bears].power(Reader::Outside),
        Some(4),
        "reach-guard: the perpetual +2/+0 must have resolved"
    );
    (runner, bears, murder)
}

/// R5: a same-turn death returns the creature tapped under its owner's control.
#[test]
fn scintillating_encore_same_turn_death_returns_it_tapped() {
    let (mut runner, bears, murder) = scintillating_encore_board();

    let events = cast_at(&mut runner, murder, bears);
    assert!(
        moved_to(&events, bears, Zone::Graveyard),
        "reach-guard: Murder must kill the creature"
    );
    let returned = &runner.state().objects[&bears];
    assert_eq!(returned.zone, Zone::Battlefield);
    assert!(returned.tapped);
    assert_eq!(returned.controller, P0);
}

/// R6: a death on the opponent's turn returns nothing.
#[test]
fn scintillating_encore_later_turn_death_returns_nothing() {
    let (mut runner, bears, murder) = scintillating_encore_board();
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "reach-guard: the delayed trigger must be installed"
    );

    pass_into_opponents_turn(&mut runner);
    assert!(
        runner.state().delayed_triggers.is_empty(),
        "CR 514.2: the 'this turn' trigger must end at its turn's cleanup"
    );

    let events = cast_at(&mut runner, murder, bears);
    assert!(
        moved_to(&events, bears, Zone::Graveyard),
        "reach-guard: Murder must kill the creature on P1's turn"
    );
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
}

// ---------------------------------------------------------------- Persistent guard (no stated duration)

/// R7: Ugin's "When that token leaves the battlefield" states no duration, so it
/// survives every cleanup and still fires on a later turn.
#[test]
fn ugin_token_watcher_without_stated_duration_fires_on_a_later_turn() {
    let mut scenario = new_scenario();
    let ugin = scenario
        .add_planeswalker_from_oracle(P0, "Ugin, the Ineffable", "Ugin", 4, UGIN_THE_INEFFABLE)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let mut runner = scenario.build();

    runner.activate(ugin, 0).resolve();
    runner.advance_until_stack_empty();
    let state = runner.state();
    let exiled: Vec<ObjectId> = state
        .exile
        .iter()
        .copied()
        .filter(|id| state.objects[id].owner == P0)
        .collect();
    let [exiled] = exiled.as_slice() else {
        panic!("reach-guard: +1 must exile exactly one card, got {exiled:?}");
    };
    let exiled = *exiled;
    let spirit = state
        .battlefield
        .iter()
        .copied()
        .find(|id| state.objects[id].is_token)
        .expect("reach-guard: +1 must create the Spirit token");
    assert_eq!(state.delayed_triggers.len(), 1);

    pass_to_next_precombat_main(&mut runner, P0);
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "CR 603.7b: a trigger with no stated duration must survive cleanup"
    );

    let events = cast_at(&mut runner, murder, spirit);
    assert!(
        moved_to(&events, spirit, Zone::Graveyard),
        "reach-guard: Murder must kill the Spirit on the later turn"
    );
    assert!(runner.state().players[0].hand.contains(&exiled));
}

// ---------------------------------------------------------------- Phase 2 harness

/// Completion boundary: nothing is left to resolve and the game waits on an
/// ordinary priority pass, not a paused resolution.
fn assert_settled(runner: &GameRunner) {
    assert!(
        runner.state().stack.is_empty(),
        "completion: the stack must be empty"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "completion: expected a priority window, got {:?}",
        runner.state().waiting_for
    );
}

/// Pass priority until the top stack entry has resolved, and stop at the next
/// priority window — after its state-based actions and any abilities they
/// trigger are put on the stack (CR 117.5) — returning the events emitted on
/// the way. Unlike draining the stack, this leaves a trigger the resolution
/// caused on the stack for the caller to inspect.
fn resolve_top_entry(runner: &mut GameRunner) -> Vec<GameEvent> {
    let top = runner.state().stack.last().expect("an entry to resolve").id;
    let mut events = Vec::new();
    for _ in 0..8 {
        if runner.state().stack.iter().all(|entry| entry.id != top) {
            return events;
        }
        events.extend(runner.pass_holding_team().expect("pass priority"));
    }
    panic!("stack entry {top:?} never resolved");
}

/// Cast `spell` at `target` through the real cast pipeline and stop at the
/// first priority window after it resolves (see [`resolve_top_entry`]).
fn cast_and_resolve_only_it(
    runner: &mut GameRunner,
    spell: ObjectId,
    target: ObjectId,
) -> Vec<GameEvent> {
    let mut events = runner
        .cast(spell)
        .target_object(target)
        .commit()
        .events()
        .to_vec();
    events.extend(resolve_top_entry(runner));
    events
}

fn face_down_on_battlefield(runner: &GameRunner) -> usize {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .filter(|id| state.objects[id].face_down)
        .count()
}

fn library_size(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].library.len()
}

// ---------------------------------------------------------------- Golden Guardian (self-departure payload)

/// Golden Guardian's back face, Gold-Forge Garrison (a Land).
fn gold_forge_garrison_back_face() -> BackFaceData {
    BackFaceData {
        is_swap_snapshot: false,
        trigger_printed_origins: Vec::new(),
        name: "Gold-Forge Garrison".to_string(),
        power: None,
        toughness: None,
        loyalty: None,
        printed_loyalty: None,
        defense: None,
        card_types: CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Land],
            subtypes: vec![],
        },
        mana_cost: ManaCost::default(),
        keywords: vec![],
        abilities: vec![],
        trigger_definitions: Default::default(),
        replacement_definitions: Default::default(),
        static_definitions: Default::default(),
        color: vec![],
        printed_ref: None,
        modal: None,
        additional_cost: None,
        strive_cost: None,
        casting_restrictions: vec![],
        casting_options: vec![],
        layout_kind: None,
        parse_warnings: vec![],
    }
}

struct GoldenGuardianBoard {
    runner: GameRunner,
    guardian: ObjectId,
    partner: ObjectId,
    murder: ObjectId,
    cloudshift: ObjectId,
    act_of_treason: ObjectId,
}

/// Golden Guardian owned by `owner`, with a P0 `partner` creature to fight,
/// an optional second P0 creature (another legal fight target), and P0's
/// instruments in hand. P0 can pay the {2} activation.
fn golden_guardian_board(
    owner: PlayerId,
    partner: (&str, i32, i32),
    bystander: Option<(&str, i32, i32)>,
) -> GoldenGuardianBoard {
    let mut scenario = new_scenario();
    let guardian = scenario
        .add_creature_from_oracle(owner, "Golden Guardian", 4, 4, GOLDEN_GUARDIAN)
        .as_artifact_creature()
        .id();
    let (name, power, toughness) = partner;
    let partner = scenario.add_creature(P0, name, power, toughness).id();
    if let Some((name, power, toughness)) = bystander {
        scenario.add_creature(P0, name, power, toughness);
    }
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let cloudshift = scenario
        .add_spell_to_hand_from_oracle(P0, "Cloudshift", true, CLOUDSHIFT)
        .id();
    let act_of_treason = scenario
        .add_spell_to_hand_from_oracle(P0, "Act of Treason", false, ACT_OF_TREASON)
        .id();
    scenario.with_mana_pool(P0, colorless(4));
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&guardian)
        .expect("Golden Guardian exists")
        .back_face = Some(gold_forge_garrison_back_face());
    GoldenGuardianBoard {
        runner,
        guardian,
        partner,
        murder,
        cloudshift,
        act_of_treason,
    }
}

/// Activate Golden Guardian's fight ability at its partner and stop at the first
/// priority window after it resolves (see [`resolve_top_entry`]), returning the
/// events emitted on the way.
fn activate_guardian(board: &mut GoldenGuardianBoard) -> Vec<GameEvent> {
    let mut events = board
        .runner
        .act(GameAction::ActivateAbility {
            source_id: board.guardian,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the fight ability")
        .events;
    // The partner is the only other creature P0 controls, so it is the fight's
    // single legal target and the ability goes straight onto the stack.
    let state = board.runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }) && state.stack.len() == 1,
        "the fight ability must wait on the stack, got {:?}",
        state.waiting_for
    );
    events.extend(resolve_top_entry(&mut board.runner));
    events
}

/// A triggered ability whose source is Golden Guardian waits on the stack — its
/// delayed "return it" trigger, the only trigger these boards give it.
fn guardian_return_on_stack(runner: &GameRunner, guardian: ObjectId) -> bool {
    runner.state().stack.iter().any(|entry| {
        matches!(
            entry.kind,
            StackEntryKind::TriggeredAbility { source_id, .. } if source_id == guardian
        )
    })
}

fn assert_returned_transformed(runner: &GameRunner, guardian: ObjectId, controller: PlayerId) {
    let returned = &runner.state().objects[&guardian];
    assert_eq!(returned.zone, Zone::Battlefield);
    assert!(returned.transformed, "it must return transformed");
    assert_eq!(returned.name, "Gold-Forge Garrison");
    assert_eq!(returned.controller, controller);
}

fn assert_stays_dead(runner: &GameRunner, guardian: ObjectId) {
    let dead = &runner.state().objects[&guardian];
    assert_eq!(dead.zone, Zone::Graveyard);
    assert!(!dead.transformed);
    assert_eq!(dead.name, "Golden Guardian");
}

/// R-GG1 — ruling 3 + CR 701.14a + CR 603.7e + CR 712.14a: Golden Guardian
/// dies in its own fight and returns transformed under its controller.
#[test]
fn golden_guardian_dying_in_its_fight_returns_it_transformed() {
    let mut board = golden_guardian_board(P0, ("Axebane Stag", 6, 7), None);

    let events = activate_guardian(&mut board);
    assert!(
        moved_to(&events, board.guardian, Zone::Graveyard),
        "reach-guard: the Stag's 6 damage must kill Golden Guardian"
    );
    // CR 603.3 + CR 117.5: the trigger goes on the stack and players get
    // priority before it resolves; the death alone returns nothing.
    assert_eq!(
        board.runner.state().objects[&board.guardian].zone,
        Zone::Graveyard
    );
    assert!(
        guardian_return_on_stack(&board.runner, board.guardian),
        "the return trigger must wait on the stack, got {:?}",
        board.runner.state().stack
    );
    assert!(matches!(
        board.runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));

    resolve_top_entry(&mut board.runner);
    assert_returned_transformed(&board.runner, board.guardian, P0);
    assert!(
        board.runner.state().delayed_triggers.is_empty(),
        "the one-shot trigger is consumed"
    );
    assert_settled(&board.runner);
}

/// R-GG2 — ruling 3: a death from another cause the same turn returns it too.
/// The fight partner dying does not fire the trigger.
#[test]
fn golden_guardian_dying_to_another_cause_the_same_turn_returns_it() {
    let mut board = golden_guardian_board(P0, ("Grizzly Bears", 2, 2), None);

    let events = activate_guardian(&mut board);
    assert!(
        moved_to(&events, board.partner, Zone::Graveyard),
        "reach-guard: the fight must kill the Bears"
    );
    let guardian = &board.runner.state().objects[&board.guardian];
    assert_eq!(guardian.zone, Zone::Battlefield);
    assert!(
        !guardian.transformed,
        "another creature's death must not fire the trigger"
    );
    assert_eq!(board.runner.state().delayed_triggers.len(), 1);

    let events = cast_and_resolve_only_it(&mut board.runner, board.murder, board.guardian);
    assert!(
        moved_to(&events, board.guardian, Zone::Graveyard),
        "reach-guard: Murder must kill Golden Guardian"
    );
    // CR 603.3: the Guardian's death puts its return trigger on the stack; it
    // returns only when that trigger resolves.
    assert!(
        guardian_return_on_stack(&board.runner, board.guardian),
        "the return trigger must wait on the stack, got {:?}",
        board.runner.state().stack
    );

    resolve_top_entry(&mut board.runner);
    assert_returned_transformed(&board.runner, board.guardian, P0);
    assert!(board.runner.state().delayed_triggers.is_empty());
    assert_settled(&board.runner);
}

/// R-GG3 — CR 603.7b + CR 514.2: a death on the opponent's turn returns nothing.
#[test]
fn golden_guardian_dying_on_a_later_turn_stays_dead() {
    let mut board = golden_guardian_board(P0, ("Fortress Crab", 1, 6), None);
    activate_guardian(&mut board);
    assert_eq!(
        board.runner.state().delayed_triggers.len(),
        1,
        "reach-guard: the delayed trigger must be installed"
    );

    pass_into_opponents_turn(&mut board.runner);
    assert!(
        board.runner.state().delayed_triggers.is_empty(),
        "CR 514.2: the 'this turn' trigger must end at its turn's cleanup"
    );

    let events = cast_at(&mut board.runner, board.murder, board.guardian);
    assert!(
        moved_to(&events, board.guardian, Zone::Graveyard),
        "reach-guard: Murder must kill Golden Guardian on P1's turn"
    );
    assert_stays_dead(&board.runner, board.guardian);
    assert_settled(&board.runner);
}

/// R-GG4 — ruling 1 + CR 400.7 + CR 603.7c: Golden Guardian blinked in response
/// to its ability is a new object, so its later death returns nothing.
#[test]
fn golden_guardian_blinked_before_its_ability_resolves_is_not_returned() {
    // A second creature P0 controls makes the fight's target a real choice, so
    // the activation pauses for it and the ability sits on the stack while
    // Cloudshift responds.
    let mut board =
        golden_guardian_board(P0, ("Fortress Crab", 1, 6), Some(("Grizzly Bears", 2, 2)));
    board
        .runner
        .act(GameAction::ActivateAbility {
            source_id: board.guardian,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce the fight ability");
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "expected the fight's target prompt, got {:?}",
        board.runner.state().waiting_for
    );
    board
        .runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(board.partner)),
        })
        .expect("target the Crab");

    let events = board
        .runner
        .cast(board.cloudshift)
        .target_object(board.guardian)
        .resolve()
        .events()
        .to_vec();
    board.runner.advance_until_stack_empty();
    assert!(
        moved_to(&events, board.guardian, Zone::Exile)
            && moved_to(&events, board.guardian, Zone::Battlefield),
        "reach-guard: Cloudshift must blink Golden Guardian"
    );
    assert_eq!(
        board.runner.state().delayed_triggers.len(),
        1,
        "reach-guard: the resolved ability still installs its delayed trigger"
    );

    // A stray (no-op) return trigger still reaches the stack after the blink: #12034.
    let events = cast_at(&mut board.runner, board.murder, board.guardian);
    assert!(
        moved_to(&events, board.guardian, Zone::Graveyard),
        "reach-guard: Murder must kill the blinked Golden Guardian"
    );
    assert_stays_dead(&board.runner, board.guardian);
    assert_settled(&board.runner);
}

/// R-GG5 — CR 603.7e + CR 109.5 + CR 110.2: a stolen Golden Guardian returns
/// under the control of the player who activated it; its owner is unchanged.
#[test]
fn stolen_golden_guardian_returns_under_its_activator() {
    let mut board = golden_guardian_board(P1, ("Axebane Stag", 6, 7), None);
    cast_at(&mut board.runner, board.act_of_treason, board.guardian);
    let stolen = &board.runner.state().objects[&board.guardian];
    assert_eq!(
        stolen.controller, P0,
        "reach-guard: Act of Treason resolved"
    );
    assert_eq!(stolen.owner, P1);

    let events = activate_guardian(&mut board);
    assert!(
        moved_to(&events, board.guardian, Zone::Graveyard),
        "reach-guard: the Stag's 6 damage must kill Golden Guardian"
    );
    board.runner.advance_until_stack_empty();
    assert_returned_transformed(&board.runner, board.guardian, P0);
    assert_eq!(board.runner.state().objects[&board.guardian].owner, P1);
    assert_settled(&board.runner);
}

// ---------------------------------------------------------------- Turn Inside Out (bare "it" = the target)

fn turn_inside_out_board() -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId, ObjectId) {
    let mut scenario = new_scenario();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Turn Inside Out", true, TURN_INSIDE_OUT)
        .id();
    let murder_bears = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let murder_giant = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    (
        scenario.build(),
        bears,
        giant,
        spell,
        murder_bears,
        murder_giant,
    )
}

/// R-TIO1 — CR 608.2c + CR 603.7c + CR 701.62a: "When it dies this turn"
/// watches the target. Another creature's death does nothing; the target's
/// death manifests dread.
#[test]
fn turn_inside_out_manifests_dread_when_its_target_dies() {
    let (mut runner, bears, giant, spell, murder_bears, murder_giant) = turn_inside_out_board();
    cast_at(&mut runner, spell, bears);

    let events = cast_at(&mut runner, murder_giant, giant);
    assert!(
        moved_to(&events, giant, Zone::Graveyard),
        "reach-guard: Murder must kill the Giant"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "another creature's death must not fire the trigger, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().delayed_triggers.len(), 1);
    assert_eq!(face_down_on_battlefield(&runner), 0);

    let events = cast_at(&mut runner, murder_bears, bears);
    assert!(
        moved_to(&events, bears, Zone::Graveyard),
        "reach-guard: Murder must kill the Bears"
    );
    let WaitingFor::ManifestDreadChoice { player, cards, .. } = runner.state().waiting_for.clone()
    else {
        panic!(
            "the target's death must manifest dread, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert_eq!(cards.len(), 2);
    runner
        .act(GameAction::SelectCards {
            cards: vec![cards[0]],
        })
        .expect("choose the card to manifest");
    runner.advance_until_stack_empty();

    let manifested = &runner.state().objects[&cards[0]];
    assert_eq!(manifested.zone, Zone::Battlefield);
    assert!(manifested.face_down);
    assert!(runner.state().delayed_triggers.is_empty());
    assert_settled(&runner);
}

/// R-TIO2 — CR 603.7b + CR 514.2: the target dying on the opponent's turn does nothing.
#[test]
fn turn_inside_out_target_dying_on_a_later_turn_does_nothing() {
    let (mut runner, bears, _, spell, murder_bears, _) = turn_inside_out_board();
    cast_at(&mut runner, spell, bears);
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "reach-guard: the delayed trigger must be installed"
    );

    pass_into_opponents_turn(&mut runner);
    assert!(
        runner.state().delayed_triggers.is_empty(),
        "CR 514.2: the 'this turn' trigger must end at its turn's cleanup"
    );

    let events = cast_at(&mut runner, murder_bears, bears);
    assert!(
        moved_to(&events, bears, Zone::Graveyard),
        "reach-guard: Murder must kill the Bears on P1's turn"
    );
    assert_eq!(face_down_on_battlefield(&runner), 0);
    assert_settled(&runner);
}

// ---------------------------------------------------------------- Desperate Measures ("under your control")

/// R-DM1 — ruling + CR 608.2c + CR 700.4: your target dying (here to 0
/// toughness) the same turn draws two cards.
#[test]
fn desperate_measures_draws_two_when_your_target_dies() {
    let mut scenario = new_scenario();
    let lions = scenario.add_creature(P0, "Savannah Lions", 2, 1).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Desperate Measures", true, DESPERATE_MEASURES)
        .id();
    let mut runner = scenario.build();
    let library_before = library_size(&runner, P0);

    let events = cast_at(&mut runner, spell, lions);
    assert!(
        moved_to(&events, lions, Zone::Graveyard),
        "reach-guard: -1 toughness must kill the Lions"
    );
    assert_eq!(library_size(&runner, P0), library_before - 2);
    assert!(runner.state().delayed_triggers.is_empty());
    assert_settled(&runner);
}

/// R-DM2 — ruling + CR 109.5 + CR 603.7d + CR 603.10a: an opponent's creature
/// dying under its own controller draws nothing.
#[test]
fn desperate_measures_draws_nothing_when_an_opponents_target_dies() {
    let mut scenario = new_scenario();
    let lions = scenario.add_creature(P1, "Savannah Lions", 2, 1).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Desperate Measures", true, DESPERATE_MEASURES)
        .id();
    let mut runner = scenario.build();
    let library_before = library_size(&runner, P0);

    let events = cast_at(&mut runner, spell, lions);
    assert!(
        moved_to(&events, lions, Zone::Graveyard),
        "reach-guard: -1 toughness must kill the Lions"
    );
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "reach-guard: the trigger was installed and rejected by its control predicate"
    );
    assert_eq!(library_size(&runner, P0), library_before);
    assert_settled(&runner);
}

/// R-DM3 — ruling + CR 603.10a: control at the moment of death governs. An
/// opponent's target you have since stolen draws; the same target left under
/// its owner's control does not.
#[test]
fn desperate_measures_reads_control_at_the_moment_of_death() {
    for steal in [true, false] {
        let mut scenario = new_scenario();
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Desperate Measures", true, DESPERATE_MEASURES)
            .id();
        let act_of_treason = scenario
            .add_spell_to_hand_from_oracle(P0, "Act of Treason", false, ACT_OF_TREASON)
            .id();
        let murder = scenario
            .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
            .id();
        let mut runner = scenario.build();
        cast_at(&mut runner, spell, bears);
        if steal {
            cast_at(&mut runner, act_of_treason, bears);
        }
        let expected_controller = if steal { P0 } else { P1 };
        assert_eq!(
            runner.state().objects[&bears].controller,
            expected_controller,
            "steal={steal}: reach-guard on control before the death"
        );
        let library_before = library_size(&runner, P0);

        let events = cast_at(&mut runner, murder, bears);
        assert!(
            moved_to(&events, bears, Zone::Graveyard),
            "steal={steal}: reach-guard: Murder must kill the Bears"
        );
        if steal {
            assert_eq!(library_size(&runner, P0), library_before - 2);
        } else {
            assert_eq!(library_size(&runner, P0), library_before);
            assert_eq!(
                runner.state().delayed_triggers.len(),
                1,
                "the trigger saw the death and rejected it on control"
            );
        }
        assert_settled(&runner);
    }
}

/// R-DM4 — CR 603.7b + CR 514.2: your target dying on the opponent's turn draws nothing.
#[test]
fn desperate_measures_target_dying_on_a_later_turn_draws_nothing() {
    let mut scenario = new_scenario();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Desperate Measures", true, DESPERATE_MEASURES)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let mut runner = scenario.build();
    cast_at(&mut runner, spell, bears);
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "reach-guard: the delayed trigger must be installed"
    );

    pass_into_opponents_turn(&mut runner);
    assert!(
        runner.state().delayed_triggers.is_empty(),
        "CR 514.2: the 'this turn' trigger must end at its turn's cleanup"
    );

    let library_before = library_size(&runner, P0);
    let events = cast_at(&mut runner, murder, bears);
    assert!(
        moved_to(&events, bears, Zone::Graveyard),
        "reach-guard: Murder must kill the Bears on P1's turn"
    );
    assert_eq!(library_size(&runner, P0), library_before);
    assert_settled(&runner);
}

// ---------------------------------------------------------------- Melira, the Living Cure ("it's put into a graveyard")

struct MeliraBoard {
    runner: GameRunner,
    melira: ObjectId,
    bears: ObjectId,
    giant: ObjectId,
    stone: ObjectId,
    murder: ObjectId,
    shatter: ObjectId,
    act_of_treason: ObjectId,
}

fn melira_board(bears_owner: PlayerId) -> MeliraBoard {
    let mut scenario = new_scenario();
    let melira = scenario
        .add_creature_from_oracle(P0, "Melira, the Living Cure", 3, 3, MELIRA)
        .as_legendary()
        .id();
    let bears = scenario
        .add_creature(bears_owner, "Grizzly Bears", 2, 2)
        .id();
    let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let stone = scenario
        .add_artifact_from_oracle(P0, "Mind Stone", MIND_STONE)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let shatter = scenario
        .add_spell_to_hand_from_oracle(P0, "Shatter", true, SHATTER)
        .id();
    let act_of_treason = scenario
        .add_spell_to_hand_from_oracle(P0, "Act of Treason", false, ACT_OF_TREASON)
        .id();
    MeliraBoard {
        runner: scenario.build(),
        melira,
        bears,
        giant,
        stone,
        murder,
        shatter,
        act_of_treason,
    }
}

/// Activate Melira's "Exile Melira" ability (index 1: index 0 is its first
/// line) at `target` and drain the stack.
fn activate_melira(board: &mut MeliraBoard, target: ObjectId) {
    board
        .runner
        .activate(board.melira, 1)
        .target_object(target)
        .resolve();
    board.runner.advance_until_stack_empty();
    assert_eq!(
        board.runner.state().objects[&board.melira].zone,
        Zone::Exile,
        "reach-guard: exiling Melira paid the cost"
    );
    assert_eq!(
        board.runner.state().delayed_triggers.len(),
        1,
        "reach-guard: the delayed trigger must be installed"
    );
}

/// R-MEL1 — CR 608.2c + CR 700.4 + CR 400.7e + CR 110.2: the target dying the
/// same turn returns that card under its owner's control.
#[test]
fn melira_returns_its_target_when_it_dies_the_same_turn() {
    let mut board = melira_board(P0);
    let bears = board.bears;
    activate_melira(&mut board, bears);

    let events = cast_at(&mut board.runner, board.murder, board.bears);
    assert!(
        moved_to(&events, board.bears, Zone::Graveyard),
        "reach-guard: Murder must kill the Bears"
    );
    let returned = &board.runner.state().objects[&board.bears];
    assert_eq!(returned.zone, Zone::Battlefield);
    assert_eq!(returned.controller, P0);
    assert!(board.runner.state().delayed_triggers.is_empty());
    assert_settled(&board.runner);
}

/// R-MEL2 — CR 110.2: "under its owner's control" — a stolen target returns to
/// its owner.
#[test]
fn melira_returns_a_stolen_target_under_its_owner() {
    let mut board = melira_board(P1);
    cast_at(&mut board.runner, board.act_of_treason, board.bears);
    assert_eq!(
        board.runner.state().objects[&board.bears].controller,
        P0,
        "reach-guard: Act of Treason resolved"
    );
    let bears = board.bears;
    activate_melira(&mut board, bears);

    let events = cast_at(&mut board.runner, board.murder, board.bears);
    assert!(
        moved_to(&events, board.bears, Zone::Graveyard),
        "reach-guard: Murder must kill the Bears"
    );
    let returned = &board.runner.state().objects[&board.bears];
    assert_eq!(returned.zone, Zone::Battlefield);
    assert_eq!(returned.controller, P1);
    assert_settled(&board.runner);
}

/// R-MEL3 — CR 700.4: a noncreature artifact put into a graveyard returns too;
/// the trigger does not require a creature.
#[test]
fn melira_returns_an_artifact_target_put_into_a_graveyard() {
    let mut board = melira_board(P0);
    let stone = board.stone;
    activate_melira(&mut board, stone);

    let events = cast_at(&mut board.runner, board.shatter, board.stone);
    assert!(
        moved_to(&events, board.stone, Zone::Graveyard),
        "reach-guard: Shatter must destroy Mind Stone"
    );
    let returned = &board.runner.state().objects[&board.stone];
    assert_eq!(returned.zone, Zone::Battlefield);
    assert_eq!(returned.controller, P0);
    assert_settled(&board.runner);
}

/// R-MEL4 — CR 603.7b + CR 514.2: the target dying on the opponent's turn stays dead.
#[test]
fn melira_target_dying_on_a_later_turn_stays_dead() {
    let mut board = melira_board(P0);
    let bears = board.bears;
    activate_melira(&mut board, bears);

    pass_into_opponents_turn(&mut board.runner);
    assert!(
        board.runner.state().delayed_triggers.is_empty(),
        "CR 514.2: the 'this turn' trigger must end at its turn's cleanup"
    );

    let events = cast_at(&mut board.runner, board.murder, board.bears);
    assert!(
        moved_to(&events, board.bears, Zone::Graveyard),
        "reach-guard: Murder must kill the Bears on P1's turn"
    );
    assert_eq!(
        board.runner.state().objects[&board.bears].zone,
        Zone::Graveyard
    );
    assert_settled(&board.runner);
}

/// R-MEL5 — CR 603.7c: another creature dying does not fire the trigger.
#[test]
fn melira_ignores_another_creatures_death() {
    let mut board = melira_board(P0);
    let bears = board.bears;
    activate_melira(&mut board, bears);

    let events = cast_at(&mut board.runner, board.murder, board.giant);
    assert!(
        moved_to(&events, board.giant, Zone::Graveyard),
        "reach-guard: Murder must kill the Giant"
    );
    let state = board.runner.state();
    assert_eq!(state.objects[&board.giant].zone, Zone::Graveyard);
    assert_eq!(state.objects[&board.bears].zone, Zone::Battlefield);
    assert_eq!(state.delayed_triggers.len(), 1);
    assert_settled(&board.runner);
}
